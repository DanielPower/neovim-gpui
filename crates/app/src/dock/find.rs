//! `/` in a dock's list: a one-line field at the bottom of the dock whose
//! text moves the selection to the next row that has it, smart-case, and
//! `n`/`N` to step through the matches afterwards.

use gpui::{AnyElement, App, Context, Entity, Window, div, prelude::*};
use gui_model::model::Item;
use gui_model::protocol::{Span, spans_text};

use super::{DockView, ListInfo, Pending, select};
use crate::textfield::{FieldEvent, TextField};

/// A dock's find: the open field, if any, and what was last found.
#[derive(Default)]
pub(super) struct FindState {
    open: Option<Find>,
    /// The last text found with `/`, for `n` and `N`.
    pub(super) last: Option<String>,
    /// The field closed: the keyboard goes back to the dock once it's
    /// drawn, onto the rows if it found one (`Some(true)`).
    refocus: Option<bool>,
}

/// The open find field.
struct Find {
    field: Entity<TextField>,
    _subscription: gpui::Subscription,
    /// The list it searches.
    list: ListInfo,
    /// The selection before `/`, which Esc goes back to.
    origin: Option<String>,
    /// No row has the text.
    missing: bool,
    /// The field still has to be given the keyboard.
    focus: bool,
}

/// Whether `text` has `query` in it, ignoring case unless the query has
/// a capital (Vim's 'smartcase').
fn smart_contains(text: &str, query: &str) -> bool {
    if query.chars().any(char::is_uppercase) {
        text.contains(query)
    } else {
        text.to_lowercase().contains(query)
    }
}

/// Whether a row's visible text (its text, description and cells) has
/// `query` in it, smart-case.
fn row_matches(item: &Item, query: &str) -> bool {
    let has = |spans: &[Span]| smart_contains(&spans_text(spans), query);
    has(&item.text) || has(&item.desc) || item.cells.values().any(|c| has(c))
}

/// What `n`, `N` or an empty `/` say when no row has the last find.
fn no_match(text: &str) -> String {
    format!("No match: {text}")
}

/// What Enter in the find field searches for again: with the field
/// empty, the last find (Vim's `/<CR>`), from the selected row on. It
/// stays the last find.
fn repeat_on_enter<'a>(field: &str, last: Option<&'a str>) -> Option<&'a str> {
    field.is_empty().then_some(last).flatten()
}

/// The first of `len` rows, from `from` on (or back, if not `forward`),
/// for which `matches` holds, wrapping past the end. With `skip_from`
/// the search starts at the row after `from` and comes back to it last,
/// as `n` does.
fn find_row(
    len: usize,
    from: usize,
    forward: bool,
    skip_from: bool,
    matches: impl Fn(usize) -> bool,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let from = from.min(len - 1);
    let first = usize::from(skip_from);
    (first..first + len)
        .map(|step| {
            if forward {
                (from + step) % len
            } else {
                (from + 2 * len - step) % len
            }
        })
        .find(|&ix| matches(ix))
}

impl DockView {
    /// Whether the find field is open.
    pub(super) fn find_open(&self) -> bool {
        self.find.open.is_some()
    }

    /// Whether the find field has the keyboard (it takes its own keys).
    pub(super) fn find_has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.find
            .open
            .as_ref()
            .is_some_and(|f| f.field.read(cx).focus_handle.is_focused(window))
    }

    /// `/`: open the find field for the keyboard's list. Returns whether
    /// there's a list to find in.
    pub(super) fn open_find(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(list) = self.state.borrow().keyboard_list().cloned() else {
            return false;
        };
        self.pending = Pending::None;
        let host = self.host.read(cx);
        let origin = host.selection.get(&list.model).cloned();
        let (chrome, mono) = (host.chrome, host.mono.clone());
        let field = cx.new(|cx| {
            let mut f = TextField::new(false, chrome, cx);
            f.bare = true;
            f.font = mono;
            f.clear_on_submit = false;
            f
        });
        let subscription = cx.subscribe(&field, |this, _, event: &FieldEvent, cx| match event {
            FieldEvent::Changed(text) => this.find_typed(text, cx),
            FieldEvent::Submitted(_) => this.close_find(true, cx),
            FieldEvent::Cancelled => this.close_find(false, cx),
        });
        self.find.open = Some(Find {
            field,
            _subscription: subscription,
            list,
            origin,
            missing: false,
            focus: true,
        });
        cx.notify();
        true
    }

    /// The key of the first row of `list` that has `text`, from the row
    /// `from` (or the top) on, or back with `forward` false; with
    /// `skip_from`, `from` itself comes last.
    fn search(
        &self,
        list: &ListInfo,
        text: &str,
        from: Option<&str>,
        forward: bool,
        skip_from: bool,
        cx: &App,
    ) -> Option<String> {
        let m = self.host.read(cx).models.trees.get(&list.model)?;
        let rows = m.visible_rows();
        let at = from.and_then(|k| rows.iter().position(|r| r.key == k));
        find_row(
            rows.len(),
            at.unwrap_or(0),
            forward,
            skip_from && at.is_some(),
            |ix| {
                m.item(&rows[ix].key)
                    .is_some_and(|item| row_matches(item, text))
            },
        )
        .map(|ix| rows[ix].key.clone())
    }

    /// The find field's text changed: select the first row from the one
    /// selected before `/` that has it (or go back to that one when the
    /// text is empty).
    fn find_typed(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(find) = self.find.open.as_ref() else {
            return;
        };
        let (list, origin) = (find.list.clone(), find.origin.clone());
        let found = if text.is_empty() {
            origin
        } else {
            self.search(&list, text, origin.as_deref(), true, false, cx)
        };
        if let Some(find) = self.find.open.as_mut() {
            find.missing = !text.is_empty() && found.is_none();
        }
        if let Some(key) = found {
            self.select_row(&list, &key, cx);
        }
        cx.notify();
    }

    /// Close the find field, keeping the selection (Enter) or going back
    /// to the one before `/` (Esc).
    fn close_find(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.open.take() else {
            return;
        };
        let text = find.field.read(cx).text.clone();
        let mut found = false;
        if keep {
            if let Some(last) = repeat_on_enter(&text, self.find.last.as_deref()) {
                let last = last.to_owned();
                found = self.repeat_find(&find.list, &last, true, cx);
            } else if !text.is_empty() {
                found = !find.missing;
                self.find.last = Some(text);
            }
        } else if let Some(key) = &find.origin {
            self.select_row(&find.list, key, cx);
        }
        self.find.refocus = Some(found);
        cx.notify();
    }

    /// `n` and `N` after a find: the next (or previous) row with the text,
    /// wrapping, with Normal mode on the rows when there's one (from a
    /// field or a toggle too, as `/` lands there). Returns whether there
    /// was a find to repeat.
    pub(super) fn find_next(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.find.last.clone() else {
            return false;
        };
        let Some(list) = self.state.borrow().keyboard_list().cloned() else {
            return false;
        };
        self.pending = Pending::None;
        if self.repeat_find(&list, &text, forward, cx) {
            self.stop_on_rows(cx);
        }
        true
    }

    /// Select the next (or previous) row of `list` with `text` after the
    /// selected one, wrapping; with none, say so and leave the selection.
    /// Returns whether there was one.
    fn repeat_find(
        &mut self,
        list: &ListInfo,
        text: &str,
        forward: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let current = self.host.read(cx).selection.get(&list.model).cloned();
        match self.search(list, text, current.as_deref(), forward, true, cx) {
            Some(key) => {
                self.select_row(list, &key, cx);
                true
            }
            None => {
                self.host.update(cx, |h, cx| {
                    let title = h.widget_title(&list.widget);
                    h.message(title.as_deref(), &no_match(text), cx)
                });
                false
            }
        }
    }

    /// Select a row of a list and scroll it into view.
    fn select_row(&mut self, list: &ListInfo, key: &str, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        let row = host.ui.row;
        let ix = host
            .models
            .trees
            .get(&list.model)
            .and_then(|m| m.visible_rows().iter().position(|r| r.key == key));
        if let Some(ix) = ix {
            self.state
                .borrow_mut()
                .scroll_to_row(list.model, ix, false, row);
        }
        select(&self.host, list, key, cx);
    }

    /// Before drawing: give the keyboard to a field that just opened, or
    /// back to the dock when one closed. A field that lost the keyboard
    /// some other way (a click elsewhere) closes, keeping the selection.
    pub(super) fn sync_find_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(find) = self.find.open.as_mut()
            && std::mem::take(&mut find.focus)
        {
            let handle = find.field.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        } else if self.find.open.is_some() && !self.find_has_keyboard(window, cx) {
            self.close_find(true, cx);
            self.find.refocus = None;
            // The keyboard went elsewhere: Ctrl+O `/` is over.
            self.ctrl_o = None;
        }
        if let Some(found) = self.find.refocus.take() {
            self.focus_handle.focus(window, cx);
            self.end_find(found, window, cx);
        }
    }

    /// The find field, at the bottom of the dock: a muted `/` and the
    /// text, with a `warn` edge and "No match" when no row has it.
    pub(super) fn find_bar(&self, window: &Window, cx: &App) -> Option<AnyElement> {
        let find = self.find.open.as_ref()?;
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let focused = find.field.read(cx).focus_handle.is_focused(window);
        let edge = if find.missing {
            chrome.warn
        } else {
            crate::textfield::border(chrome, focused)
        };
        let prompt = div()
            .flex_none()
            .text_color(chrome.muted)
            .when_some(host.mono.clone(), |d, f| d.font(f))
            .child("/");
        let bar = crate::textfield::frame(div(), chrome, edge)
            .flex()
            .items_center()
            .gap(crate::theme::SPACE_1)
            .child(prompt)
            .child(div().flex_1().min_w_0().child(find.field.clone()))
            .when(find.missing, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(host.ui.small)
                        .text_color(chrome.warn)
                        .child("No match"),
                )
            });
        Some(
            div()
                .flex_none()
                .w_full()
                .px(crate::theme::SPACE_1)
                .pb(crate::theme::SPACE_1)
                .child(bar)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gui_model::model::{Change, TreeModel};

    fn item(key: &str) -> Item {
        Item {
            key: key.into(),
            text: vec![Span::plain(key)],
            ..Default::default()
        }
    }

    /// The key of the row `/` finds `query` in, from `from`.
    fn find(rows: &[&str], from: usize, forward: bool, skip: bool, query: &str) -> Option<String> {
        let items: Vec<Item> = rows.iter().map(|r| item(r)).collect();
        find_row(items.len(), from, forward, skip, |ix| {
            row_matches(&items[ix], query)
        })
        .map(|ix| items[ix].key.clone())
    }

    #[test]
    fn find_is_smart_case() {
        assert!(smart_contains("README.md", "readme"));
        assert!(smart_contains("README.md", "README"));
        assert!(!smart_contains("readme.md", "README"));
        assert!(!smart_contains("Readme.md", "readMe"));
        assert!(smart_contains("Straße", "straße"));
    }

    #[test]
    fn find_starts_at_the_selection_and_wraps() {
        let rows = ["main.rs", "lib.rs", "dock.rs", "Cargo.toml", "host.rs"];
        // From the selection itself, then on.
        assert_eq!(
            find(&rows, 2, true, false, ".rs").as_deref(),
            Some("dock.rs")
        );
        assert_eq!(
            find(&rows, 3, true, false, ".rs").as_deref(),
            Some("host.rs")
        );
        // Past the end, back to the top.
        assert_eq!(
            find(&rows, 4, true, false, "lib").as_deref(),
            Some("lib.rs")
        );
        assert_eq!(
            find(&rows, 0, true, false, "cargo").as_deref(),
            Some("Cargo.toml")
        );
        assert_eq!(find(&rows, 0, true, false, "Main"), None);
        assert_eq!(find(&rows, 0, true, false, "zzz"), None);
        assert_eq!(find(&[], 0, true, false, "a"), None);
    }

    #[test]
    fn n_and_shift_n_step_past_the_selection() {
        let rows = ["a.rs", "b.md", "c.rs", "d.md", "e.rs"];
        // n: the next match after the selection, wrapping.
        assert_eq!(find(&rows, 0, true, true, ".rs").as_deref(), Some("c.rs"));
        assert_eq!(find(&rows, 4, true, true, ".rs").as_deref(), Some("a.rs"));
        // N: the one before it, wrapping.
        assert_eq!(find(&rows, 2, false, true, ".rs").as_deref(), Some("a.rs"));
        assert_eq!(find(&rows, 0, false, true, ".rs").as_deref(), Some("e.rs"));
        // The only match comes back to itself.
        assert_eq!(find(&rows, 1, true, true, "b.md").as_deref(), Some("b.md"));
        assert_eq!(find(&rows, 1, false, true, "b.md").as_deref(), Some("b.md"));
    }

    #[test]
    fn n_with_no_matching_row_says_so() {
        // The rows that had the text are gone: no row, so the selection
        // stays, and the message names the text.
        let rows = ["a.rs", "b.rs"];
        assert_eq!(find(&rows, 1, true, true, "problem"), None);
        assert_eq!(find(&rows, 1, false, true, "problem"), None);
        assert_eq!(no_match("problem"), "No match: problem");
    }

    #[test]
    fn enter_in_an_empty_field_repeats_the_last_find() {
        assert_eq!(repeat_on_enter("", Some("rs")), Some("rs"));
        // Typed text is a new find; with no last find, Enter just closes.
        assert_eq!(repeat_on_enter("md", Some("rs")), None);
        assert_eq!(repeat_on_enter("", None), None);
        // It searches forward from the selected row, as `n` does.
        let rows = ["a.rs", "b.md", "c.rs", "d.md"];
        let last = repeat_on_enter("", Some(".rs")).unwrap();
        assert_eq!(find(&rows, 0, true, true, last).as_deref(), Some("c.rs"));
        assert_eq!(find(&rows, 2, true, true, last).as_deref(), Some("a.rs"));
    }

    #[test]
    fn find_reads_the_description_and_cells() {
        let mut it = item("x");
        it.desc = vec![Span::plain("src/app")];
        it.cells
            .insert("status".into(), vec![Span::plain("Failed")]);
        assert!(row_matches(&it, "app"));
        assert!(row_matches(&it, "failed"));
        assert!(!row_matches(&it, "passed"));
    }

    #[test]
    fn find_skips_rows_in_collapsed_folders() {
        let mut m = TreeModel::new();
        let folder = |key: &str, expanded: bool, children: Vec<Item>| Item {
            has_children: true,
            expanded,
            children: Some(children),
            ..item(key)
        };
        m.apply(Change::Set(vec![
            folder("closed", false, vec![item("closed/target.rs")]),
            folder("open", true, vec![item("open/target.rs")]),
        ]));
        let rows = m.rows().to_vec();
        let found = find_row(rows.len(), 0, true, false, |ix| {
            row_matches(m.item(&rows[ix].key).unwrap(), "target")
        });
        assert_eq!(
            found.map(|ix| rows[ix].key.as_str()),
            Some("open/target.rs")
        );
    }
}
