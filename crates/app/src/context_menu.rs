//! The context menus (docs/design.md, "Context menus"): a dock list's menu
//! and a select's choices, Neovim's mouse menu, a buffer tab's menu and a
//! status item's menu. They're all drawn by [`ContextMenu`], and take the
//! same keys through [`MenuState::key`]:
//!
//! - j/k, Up/Down, Ctrl+N/P and Tab/Shift+Tab move, wrapping and skipping
//!   separators and disabled entries; gg/G and Home/End go to the first
//!   and the last entry.
//! - Enter or Space picks the keyboard's entry; with none, it does nothing.
//! - Esc, Ctrl+[, Ctrl+C or q closes the menu.
//! - Any other key closes the menu and goes on to where the keyboard was
//!   when it opened.

use std::rc::Rc;

use gpui::{
    AnyElement, App, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gui_model::protocol::Span;

use crate::{host::Host, theme::Chrome};

/// The `g` a menu held back, as a keystroke, for a menu that passes keys on
/// as keystrokes.
pub fn g_keystroke() -> gpui::Keystroke {
    gpui::Keystroke::parse("g").expect("g is a keystroke")
}

/// What a key does to an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// It was the menu's, which stays open (the keyboard may have moved).
    Stay,
    /// Run this entry, and close.
    Pick(usize),
    /// Close, running nothing.
    Close,
    /// Close, and the key goes on to where the keyboard was before: after
    /// a `g` the menu held back (`after_g`), which goes first.
    Pass { after_g: bool },
}

/// What `lhs` (in Neovim's notation, `<C-n>`) does to a menu whose entries
/// the keyboard can stop on are `selectable`, with the keyboard on
/// `selected` and `pending_g` after a `g`: where the keyboard is then, and
/// what else happens.
fn key_action(
    selectable: &[bool],
    selected: Option<usize>,
    pending_g: bool,
    lhs: &str,
) -> (Option<usize>, Action) {
    let step = |forward| crate::elements::menu_step(selectable, selected, forward);
    let first = || selectable.iter().position(|&s| s).or(selected);
    let last = || selectable.iter().rposition(|&s| s).or(selected);
    match lhs {
        "j" | "<Down>" | "<C-n>" | "<Tab>" => (step(true), Action::Stay),
        "k" | "<Up>" | "<C-p>" | "<S-Tab>" => (step(false), Action::Stay),
        "g" if pending_g => (first(), Action::Stay),
        "<Home>" => (first(), Action::Stay),
        "G" | "<End>" => (last(), Action::Stay),
        "<CR>" | "<Space>" => match selected.filter(|&i| selectable.get(i) == Some(&true)) {
            Some(i) => (selected, Action::Pick(i)),
            None => (selected, Action::Stay),
        },
        "<Esc>" | "<C-[>" | "<C-c>" | "q" => (selected, Action::Close),
        _ => (selected, Action::Pass { after_g: pending_g }),
    }
}

/// A key in Neovim's notation (`<C-n>`, or the character it types), as
/// the menus read it.
pub fn lhs(k: &gpui::Keystroke) -> Option<String> {
    crate::input::keystroke_to_nvim(k, crate::input::ALT_IS_META).or_else(|| {
        k.key_char
            .clone()
            .filter(|c| !c.is_empty())
            .map(|c| crate::input::escape_text(&c))
    })
}

/// An open menu's keyboard: the entry it's on, the scroll of a menu
/// taller than the window, and, for a menu that takes the keyboard
/// ([`ContextMenu::focus`]), where it goes back to when the menu closes.
///
/// A menu that takes the keyboard opens with [`MenuState::opening`] and
/// closes with [`MenuState::closed`]. One that doesn't (the dock's, which
/// the dock has the keyboard for, and Neovim's mouse menu, which the editor
/// has it for) leaves it where it is, and passes keys on itself.
#[derive(Clone, Debug, Default)]
pub struct MenuState {
    pub selected: Option<usize>,
    pub scroll: ScrollHandle,
    /// The first key of `gg`.
    pending_g: bool,
    return_to: Option<FocusHandle>,
}

impl MenuState {
    /// A menu opening with the keyboard on `selected`, scrolled to it.
    pub fn new(selected: Option<usize>) -> Self {
        let scroll = ScrollHandle::new();
        if let Some(ix) = selected {
            scroll.scroll_to_item(ix);
        }
        MenuState {
            selected,
            scroll,
            pending_g: false,
            return_to: None,
        }
    }

    /// A menu that takes the keyboard (`own`) opening with it on
    /// `selected`. It gives the keyboard back to where it is now, or, when
    /// it replaces an open menu of its kind (`previous`), to where that
    /// one would have.
    pub fn opening(
        selected: Option<usize>,
        own: &FocusHandle,
        previous: Option<&MenuState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let return_to = match window.focused(cx) {
            Some(f) if &f == own => previous.and_then(|p| p.return_to.clone()),
            focused => focused,
        };
        own.focus(window, cx);
        MenuState {
            return_to,
            ..Self::new(selected)
        }
    }

    /// The menu that took the keyboard (`own`) closed: give it back, if
    /// the menu still has it, to where it was as the menu opened
    /// (`fallback` if nowhere), and send `pass` there, the keys that closed
    /// the menu.
    pub fn closed(
        self,
        own: &FocusHandle,
        pass: Vec<gpui::Keystroke>,
        fallback: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) {
        if own.is_focused(window) {
            self.return_to
                .as_ref()
                .unwrap_or(fallback)
                .focus(window, cx);
        }
        if !pass.is_empty() {
            // Once the update that closed the menu is over, as the keys may
            // come back to the view that drew it.
            window.defer(cx, move |window, cx| {
                for k in pass {
                    window.dispatch_keystroke(k, cx);
                }
            });
        }
    }

    /// The keys to pass on for `action`, the `Pass` of `keystroke`.
    pub fn passed(action: Action, keystroke: &gpui::Keystroke) -> Vec<gpui::Keystroke> {
        match action {
            Action::Pass { after_g: true } => vec![g_keystroke(), keystroke.clone()],
            Action::Pass { after_g: false } => vec![keystroke.clone()],
            _ => Vec::new(),
        }
    }

    /// Take a key (see the module docs), keeping the keyboard's entry in
    /// view.
    pub fn key(&mut self, selectable: &[bool], lhs: &str) -> Action {
        let pending_g = std::mem::take(&mut self.pending_g);
        if lhs == "g" && !pending_g {
            self.pending_g = true;
            return Action::Stay;
        }
        let (selected, action) = key_action(selectable, self.selected, pending_g, lhs);
        self.selected = selected;
        if action == Action::Stay
            && let Some(ix) = selected
        {
            self.scroll.scroll_to_item(ix);
        }
        action
    }
}

/// A menu entry's text.
pub enum Label {
    /// A plugin's styled spans.
    Spans(Vec<Span>),
    Text(SharedString),
}

/// What an entry shows at its right.
pub enum Hint {
    /// A key that does the same, as [`crate::elements::key_label`] shows it.
    Key(String),
    /// A note (a tab's folder).
    Text(SharedString),
}

/// One entry of a menu.
pub struct Row {
    pub label: Label,
    pub icon: Option<String>,
    /// Shown with a check in the icon column (the current choice).
    pub checked: bool,
    pub hint: Option<Hint>,
    /// Shown `muted`, and can't be picked.
    pub disabled: bool,
}

impl Row {
    pub fn text(label: impl Into<SharedString>) -> Self {
        Row {
            label: Label::Text(label.into()),
            icon: None,
            checked: false,
            hint: None,
            disabled: false,
        }
    }
}

type Listener<E> = Rc<dyn Fn(&E, &mut Window, &mut App)>;

/// A context menu at `position`: entries (`None` a separator) on a
/// [`crate::elements::menu_panel`], over everything else.
pub struct ContextMenu {
    id: &'static str,
    position: Point<Pixels>,
    rows: Vec<Option<Row>>,
    state: MenuState,
    max_h: Pixels,
    focus: Option<(FocusHandle, Listener<KeyDownEvent>)>,
    empty: Option<&'static str>,
    pick_on_right_release: bool,
    font: Option<(gpui::Font, Pixels)>,
    on_pick: Option<Listener<usize>>,
    on_dismiss: Option<Listener<MouseDownEvent>>,
}

impl ContextMenu {
    pub fn new(
        id: &'static str,
        position: Point<Pixels>,
        rows: Vec<Option<Row>>,
        state: &MenuState,
        window_height: Pixels,
    ) -> Self {
        ContextMenu {
            id,
            position,
            rows,
            state: state.clone(),
            // A menu taller than the window scrolls.
            max_h: crate::elements::menu_max_height(window_height, position.y),
            focus: None,
            empty: None,
            pick_on_right_release: false,
            font: None,
            on_pick: None,
            on_dismiss: None,
        }
    }

    /// Give it the keyboard while open, with `on_key` taking its keys.
    pub fn focus(
        mut self,
        focus: &FocusHandle,
        on_key: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.focus = Some((focus.clone(), Rc::new(on_key)));
        self
    }

    /// What it says with no entries.
    pub fn empty(mut self, text: &'static str) -> Self {
        self.empty = Some(text);
        self
    }

    /// Letting go of the right button on an entry picks it (the right
    /// press opened the menu), as in Neovim.
    pub fn pick_on_right_release(mut self) -> Self {
        self.pick_on_right_release = true;
        self
    }

    /// Set it in the UI font, where what's around it isn't (the editor).
    pub fn font(mut self, font: gpui::Font, size: Pixels) -> Self {
        self.font = Some((font, size));
        self
    }

    /// A click on an entry, with its index.
    pub fn on_pick(mut self, f: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_pick = Some(Rc::new(f));
        self
    }

    /// A click anywhere off the menu.
    pub fn on_dismiss(
        mut self,
        f: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Rc::new(f));
        self
    }

    /// Draw it. `host` draws plugins' styled labels and icons; a menu with
    /// neither can go without.
    pub fn render(
        self,
        host: Option<&Host>,
        chrome: Chrome,
        ui: crate::theme::UiMetrics,
    ) -> AnyElement {
        let mut panel = crate::elements::menu_panel(self.id, chrome);
        if let Some((font, size)) = self.font {
            panel = panel.font(font).text_size(size);
        }
        // Its children are the entries, so the keyboard's entry is
        // scrolled to by index.
        panel = panel
            .max_h(self.max_h)
            .overflow_y_scroll()
            .track_scroll(&self.state.scroll);
        if let Some((focus, on_key)) = self.focus {
            panel = panel
                .track_focus(&focus)
                .on_key_down(move |e, window, cx| on_key(e, window, cx));
        }
        if let Some(f) = self.on_dismiss {
            panel = panel.on_mouse_down_out(move |e, window, cx| f(e, window, cx));
        }
        let any_icon = self
            .rows
            .iter()
            .flatten()
            .any(|r| r.icon.is_some() || r.checked);
        let empty = self.rows.is_empty();
        for (i, row) in self.rows.into_iter().enumerate() {
            let Some(row) = row else {
                panel = panel.child(crate::elements::menu_separator(chrome));
                continue;
            };
            let on = self.state.selected == Some(i);
            let (mut el, fg) =
                crate::elements::menu_row((self.id, i), chrome, ui, on, row.disabled);
            // Rows keep their height in a menu that scrolls.
            el = el.flex_none();
            if any_icon && let Some(host) = host {
                let glyph = if row.checked {
                    Some("check")
                } else {
                    row.icon.as_deref()
                };
                let color = if row.checked { chrome.accent } else { fg };
                el = el.child(div().w(ui.icon).flex_none().when_some(glyph, |d, g| {
                    d.child(crate::elements::icon_view(host, g, color))
                }));
            }
            let label = div().flex_1().whitespace_nowrap();
            el = el.child(match (row.label, host) {
                (Label::Spans(spans), Some(host)) => {
                    label.child(crate::elements::styled(host, &spans))
                }
                (Label::Spans(spans), None) => {
                    label.child(spans.iter().map(|s| s.text.as_str()).collect::<String>())
                }
                (Label::Text(text), _) => label.child(text),
            });
            match row.hint {
                Some(Hint::Key(key)) => {
                    el = el.child(
                        div()
                            .text_size(ui.small)
                            .text_color(chrome.muted)
                            .font_features(crate::theme::key_features())
                            .child(crate::elements::key_label(&key)),
                    );
                }
                Some(Hint::Text(text)) => {
                    el = el.child(
                        div()
                            .text_size(ui.small)
                            .text_color(chrome.muted)
                            .whitespace_nowrap()
                            .child(text),
                    );
                }
                None => {}
            }
            if !row.disabled
                && let Some(pick) = &self.on_pick
            {
                let f = pick.clone();
                el = el.on_click(move |_, window, cx| f(&i, window, cx));
                if self.pick_on_right_release {
                    let f = pick.clone();
                    el = el.on_mouse_up(MouseButton::Right, move |_, window, cx| f(&i, window, cx));
                }
            }
            panel = panel.child(el);
        }
        if empty && let Some(text) = self.empty {
            panel = panel.child(
                div()
                    .h(ui.popup_row)
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .text_color(chrome.muted)
                    .child(text),
            );
        }
        gpui::deferred(gpui::anchored().position(self.position).child(panel))
            .with_priority(1)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open, separator, Copy (disabled), Paste, Rename.
    const ROWS: [bool; 5] = [true, false, false, true, true];

    fn keys(selected: Option<usize>, lhs: &[&str]) -> (Option<usize>, Vec<Action>) {
        let mut state = MenuState::new(selected);
        let actions = lhs.iter().map(|k| state.key(&ROWS, k)).collect();
        (state.selected, actions)
    }

    #[test]
    fn moves_wrap_and_skip_what_cant_be_picked() {
        for lhs in ["j", "<Down>", "<C-n>", "<Tab>"] {
            assert_eq!(
                keys(Some(0), &[lhs]),
                (Some(3), vec![Action::Stay]),
                "{lhs}"
            );
            assert_eq!(
                keys(Some(4), &[lhs]),
                (Some(0), vec![Action::Stay]),
                "{lhs}"
            );
            assert_eq!(keys(None, &[lhs]), (Some(0), vec![Action::Stay]), "{lhs}");
        }
        for lhs in ["k", "<Up>", "<C-p>", "<S-Tab>"] {
            assert_eq!(
                keys(Some(3), &[lhs]),
                (Some(0), vec![Action::Stay]),
                "{lhs}"
            );
            assert_eq!(
                keys(Some(0), &[lhs]),
                (Some(4), vec![Action::Stay]),
                "{lhs}"
            );
            assert_eq!(keys(None, &[lhs]), (Some(4), vec![Action::Stay]), "{lhs}");
        }
    }

    #[test]
    fn first_and_last() {
        let stay = vec![Action::Stay];
        assert_eq!(keys(Some(3), &["<Home>"]), (Some(0), stay.clone()));
        assert_eq!(keys(None, &["<End>"]), (Some(4), stay.clone()));
        assert_eq!(keys(Some(0), &["G"]), (Some(4), stay));
        assert_eq!(keys(Some(4), &["g", "g"]), (Some(0), vec![Action::Stay; 2]));
        // A g then another key: the key as itself.
        assert_eq!(
            keys(Some(4), &["g", "j"]),
            (Some(0), vec![Action::Stay, Action::Stay])
        );
        // A g then a key that goes on: the g goes on first (`gt`).
        assert_eq!(
            keys(Some(4), &["g", "t"]).1,
            vec![Action::Stay, Action::Pass { after_g: true }]
        );
        assert_eq!(
            MenuState::passed(Action::Pass { after_g: true }, &g_keystroke()).len(),
            2
        );
    }

    #[test]
    fn enter_or_space_picks_the_keyboard_entry() {
        assert_eq!(keys(Some(3), &["<CR>"]).1, vec![Action::Pick(3)]);
        assert_eq!(keys(Some(3), &["<Space>"]).1, vec![Action::Pick(3)]);
        // Nothing selected, or an entry that can't be picked: it stays open.
        assert_eq!(keys(None, &["<CR>"]), (None, vec![Action::Stay]));
        assert_eq!(keys(Some(2), &["<Space>"]), (Some(2), vec![Action::Stay]));
    }

    #[test]
    fn esc_ctrl_c_or_q_close_and_other_keys_go_on() {
        for lhs in ["<Esc>", "<C-[>", "<C-c>", "q"] {
            assert_eq!(keys(Some(0), &[lhs]).1, vec![Action::Close], "{lhs}");
        }
        for lhs in ["x", "a", "<C-j>", "<M-k>", "<F2>", ":"] {
            assert_eq!(
                keys(Some(0), &[lhs]),
                (Some(0), vec![Action::Pass { after_g: false }]),
                "{lhs}"
            );
        }
    }
}
