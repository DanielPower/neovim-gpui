//! A quick pick over the window, like VS Code's command palette: Neovim's
//! `vim.ui.select()` (a filtered list) and `vim.ui.input()` (a text field)
//! show here instead of on the command line.

use std::ops::Range;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle, KeyDownEvent,
    ScrollStrategy, SharedString, StyledText, UniformListScrollHandle, Window, div, prelude::*, px,
    uniform_list,
};
use gui_model::protocol::PickerSpec;
use rmpv::Value;

use crate::textfield::{FieldEvent, TextField};
use crate::theme::{Chrome, UiMetrics};

/// The most rows shown before the list scrolls.
const MAX_ROWS: usize = 12;

pub enum PickerEvent {
    /// The answer for `_picked`: a 1-based item index or the text typed,
    /// or nil if cancelled.
    Done(u64, Value),
}

impl EventEmitter<PickerEvent> for PickerView {}

/// Where a filter matched an item.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Label,
    Detail,
}

pub struct PickerView {
    spec: PickerSpec,
    chrome: Chrome,
    field: Entity<TextField>,
    /// Matching items: their index and the matched character positions,
    /// in the item or (when only that matched) in its detail.
    matches: Vec<(usize, Vec<usize>, Part)>,
    selected: usize,
    ui: UiMetrics,
    scroll: UniformListScrollHandle,
    done: bool,
    _subscription: gpui::Subscription,
}

impl PickerView {
    pub fn new(
        spec: PickerSpec,
        chrome: Chrome,
        ui: UiMetrics,
        mono: Option<gpui::Font>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut f = TextField::new(false, chrome, cx);
            f.bare = true;
            // What's typed for `input()` is text to use (a name, a path), so
            // it's in the editor's font; a filter is in the UI font, like
            // the rows it matches.
            if spec.input {
                f.font = mono;
            }
            f.placeholder = if spec.input {
                SharedString::default()
            } else {
                "Type to filter".into()
            };
            if let Some(default) = &spec.default {
                f.set_text(default.clone(), cx);
            }
            f
        });
        let sub = cx.subscribe(
            &field,
            |this: &mut Self, _, event: &FieldEvent, cx| match event {
                FieldEvent::Changed(text) => {
                    this.filter(text);
                    cx.notify();
                }
                FieldEvent::Submitted(text) => {
                    let answer = if this.spec.input {
                        Value::from(text.as_str())
                    } else {
                        match this.matches.get(this.selected) {
                            Some((i, _, _)) => Value::from(*i as u64 + 1),
                            None => return,
                        }
                    };
                    this.finish(answer, cx);
                }
                FieldEvent::Cancelled => this.finish(Value::Nil, cx),
            },
        );
        let handle = field.read(cx).focus_handle.clone();
        handle.focus(window, cx);
        let mut this = PickerView {
            spec,
            chrome,
            ui,
            field,
            matches: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            done: false,
            _subscription: sub,
        };
        this.filter("");
        this
    }

    pub fn id(&self) -> u64 {
        self.spec.id
    }

    /// Close with `answer`, once.
    pub fn finish(&mut self, answer: Value, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.done, true) {
            cx.emit(PickerEvent::Done(self.spec.id, answer));
        }
    }

    fn filter(&mut self, query: &str) {
        let details = &self.spec.details;
        let mut scored: Vec<(i64, usize, Vec<usize>, Part)> = self
            .spec
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                if let Some((score, pos)) = fuzzy(query, item) {
                    return Some((score, i, pos, Part::Label));
                }
                // The detail (a folder's path) matches too, below every
                // item whose own text does.
                let detail = details.get(i).filter(|d| !d.is_empty())?;
                fuzzy(query, detail).map(|(score, pos)| (score - 1_000_000, i, pos, Part::Detail))
            })
            .collect();
        if !query.is_empty() {
            // Best first; ties keep the plugin's order.
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        }
        self.matches = scored
            .into_iter()
            .map(|(_, i, pos, part)| (i, pos, part))
            .collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.matches.is_empty() {
            return;
        }
        let n = self.matches.len() as isize;
        let to = self.selected as isize + delta;
        // A step wraps around the ends; a page stops at them.
        self.selected = if delta.abs() == 1 {
            to.rem_euclid(n)
        } else {
            to.clamp(0, n - 1)
        } as usize;
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn key_down(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        let ctrl = k.modifiers.control;
        let delta = match k.key.as_str() {
            "up" => -1,
            "down" => 1,
            "p" if ctrl => -1,
            "n" if ctrl => 1,
            "tab" if k.modifiers.shift => -1,
            "tab" => 1,
            "pageup" => -(MAX_ROWS as isize),
            "pagedown" => MAX_ROWS as isize,
            _ => return,
        };
        if !self.spec.input {
            self.move_selection(delta, cx);
        }
        cx.stop_propagation();
    }
}

/// A subsequence match of `query` in `text`, ignoring case: a score
/// (higher is better) and the matched char positions, or None.
pub fn fuzzy(query: &str, text: &str) -> Option<(i64, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars.iter().flat_map(|c| c.to_lowercase()).collect();
    if lower.len() != chars.len() {
        // Lowercasing changed the length; compare as is.
        return fuzzy_in(query, &chars, &chars);
    }
    fuzzy_in(query, &chars, &lower)
}

fn fuzzy_in(query: &str, chars: &[char], lower: &[char]) -> Option<(i64, Vec<usize>)> {
    let q: Vec<char> = query.chars().flat_map(|c| c.to_lowercase()).collect();
    let mut positions = Vec::with_capacity(q.len());
    let mut score = 0i64;
    let mut at = 0;
    let mut prev: Option<usize> = None;
    for qc in q {
        if qc == ' ' {
            continue;
        }
        let found = (at..lower.len()).find(|&i| lower[i] == qc)?;
        let word_start = found == 0
            || matches!(chars[found - 1], ' ' | '/' | '_' | '-' | '.' | ':')
            || (chars[found].is_uppercase() && chars[found - 1].is_lowercase());
        score += 1;
        if prev == Some(found.wrapping_sub(1)) {
            score += 8;
        }
        if word_start {
            score += 6;
        }
        score -= (found - at).min(10) as i64 / 2;
        positions.push(found);
        prev = Some(found);
        at = found + 1;
    }
    // Shorter texts first among equals.
    score -= (chars.len() / 16) as i64;
    Some((score, positions))
}

impl Focusable for PickerView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle.clone()
    }
}

fn highlighted(text: &str, positions: &[usize], chrome: Chrome) -> StyledText {
    let mut ranges: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let offsets: Vec<(usize, char)> = text.char_indices().collect();
    for &p in positions {
        if let Some(&(start, c)) = offsets.get(p) {
            ranges.push((
                start..start + c.len_utf8(),
                HighlightStyle {
                    color: Some(chrome.accent),
                    font_weight: Some(gpui::FontWeight::BOLD),
                    ..Default::default()
                },
            ));
        }
    }
    StyledText::new(SharedString::from(text.to_string())).with_highlights(ranges)
}

impl Render for PickerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chrome = self.chrome;
        let ui = self.ui;
        let row_h = ui.popup_row;
        let prompt = self
            .spec
            .prompt
            .as_ref()
            .map(|p| p.trim().trim_end_matches(':').trim().to_string())
            .filter(|p| !p.is_empty());
        // The palette: the prompt as a label beside what's typed, the
        // matches, and the keys that work.
        let input_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .h(row_h + px(16.))
            .px(px(12.))
            .when_some(prompt, |d, p| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(crate::theme::RADIUS_SM)
                        .bg(chrome.badge_bg)
                        .text_size(ui.small)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(SharedString::from(p)),
                )
            })
            .child(div().flex_1().min_w_0().child(self.field.clone()));
        let mut panel = div()
            .id("picker")
            .flex()
            .flex_col()
            .w(px(560.))
            .max_w_full()
            .rounded(crate::theme::RADIUS_PALETTE)
            .border_1()
            .border_color(chrome.border_strong)
            .bg(chrome.raised_bg)
            .text_color(chrome.panel_fg)
            .shadow(crate::elements::popover_shadow(chrome))
            .overflow_hidden()
            .occlude()
            .capture_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.finish(Value::Nil, cx)))
            .child(input_row);
        let footer = |hints: &[(&str, &str)], count: Option<String>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(14.))
                .h(px(28.))
                .px(px(12.))
                .border_t_1()
                .border_color(chrome.border)
                .text_size(ui.small)
                .text_color(chrome.muted)
                .children(hints.iter().map(|(key, what)| {
                    // The key in a chip, like a confirm prompt's choices.
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .px(px(5.))
                                .rounded(crate::theme::RADIUS_SM)
                                .bg(chrome.badge_bg)
                                .text_color(chrome.panel_fg)
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .font_features(crate::theme::key_features())
                                .child(SharedString::from(*key)),
                        )
                        .child(SharedString::from(*what))
                }))
                .child(div().flex_1())
                .children(count.map(SharedString::from))
        };
        if self.spec.input {
            panel = panel.child(footer(&[("\u{23ce}", "confirm"), ("Esc", "cancel")], None));
        } else {
            let count = self.matches.len();
            let total = self.spec.items.len();
            panel = panel.child(div().h(px(1.)).bg(chrome.border));
            if count == 0 {
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .h(row_h + px(8.))
                        .px(px(12.))
                        .text_color(chrome.muted)
                        .child("No matches"),
                );
            } else {
                let rows = count.min(MAX_ROWS);
                let picker = cx.entity();
                let list = uniform_list("picker-items", count, move |range, _, cx: &mut App| {
                    let this = picker.read(cx);
                    range
                        .map(|ix| {
                            let (item, positions, part) = &this.matches[ix];
                            let text = &this.spec.items[*item];
                            let detail = this.spec.details.get(*item).filter(|d| !d.is_empty());
                            let icon = this
                                .spec
                                .icons
                                .get(*item)
                                .filter(|i| crate::icons::get(i).is_some());
                            let selected = ix == this.selected;
                            let muted = if selected {
                                chrome.selection_muted
                            } else {
                                chrome.muted
                            };
                            let none = Vec::new();
                            let (label_pos, detail_pos) = match part {
                                Part::Label => (positions, &none),
                                Part::Detail => (&none, positions),
                            };
                            let picker = picker.clone();
                            div()
                                .id(("picker-item", ix))
                                .w_full()
                                .h(row_h)
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(crate::theme::RADIUS_ROW)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .cursor_pointer()
                                .when(selected, |d| {
                                    d.bg(chrome.selection_bg).text_color(chrome.selection_fg)
                                })
                                .when(!selected, |d| d.hover(move |s| s.bg(chrome.hover_bg)))
                                .when_some(icon, |d, icon| {
                                    d.child(
                                        gpui::svg()
                                            .path(crate::icons::path(icon))
                                            .flex_none()
                                            .size(ui.icon)
                                            .text_color(muted),
                                    )
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .child(highlighted(text, label_pos, chrome)),
                                )
                                .when_some(detail, |d, detail| {
                                    d.child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .text_size(ui.small)
                                            .text_color(muted)
                                            .child(highlighted(detail, detail_pos, chrome)),
                                    )
                                })
                                .on_click(move |_, _, cx| {
                                    picker.update(cx, |p, cx| {
                                        if let Some((i, _, _)) = p.matches.get(ix) {
                                            let answer = Value::from(*i as u64 + 1);
                                            p.finish(answer, cx);
                                        }
                                    })
                                })
                        })
                        .collect()
                })
                .track_scroll(&self.scroll)
                .w_full()
                .h(row_h * rows as f32);
                panel = panel.child(div().p(px(4.)).child(list));
            }
            panel = panel.child(footer(
                &[
                    ("\u{2191}\u{2193}", "move"),
                    ("\u{23ce}", "pick"),
                    ("Esc", "cancel"),
                ],
                Some(if count == total {
                    format!("{total}")
                } else {
                    format!("{count} of {total}")
                }),
            ));
        }
        // Centred near the top of the window.
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(40.))
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    use super::fuzzy;

    #[test]
    fn subsequences_match_ignoring_case() {
        assert_eq!(fuzzy("mn", "main.rs").unwrap().1, vec![0, 3]);
        assert!(fuzzy("xyz", "main.rs").is_none());
        assert_eq!(fuzzy("", "anything").unwrap().1, Vec::<usize>::new());
        assert_eq!(fuzzy("MAIN", "src/main.rs").unwrap().1, vec![4, 5, 6, 7]);
    }

    #[test]
    fn word_starts_and_runs_score_higher() {
        let score = |q, t| fuzzy(q, t).unwrap().0;
        assert!(score("save", "Save") > score("save", "dont save anyway"));
        assert!(score("cl", "Close") > score("cl", "Cancel later"));
        assert!(score("dn", "Don't save") > score("dn", "Undone"));
    }
}
