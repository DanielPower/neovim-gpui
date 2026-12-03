//! The context menus (docs/design.md, "Context menus"): a dock list's menu
//! and a select's choices, Neovim's mouse menu, a buffer tab's menu and a
//! status item's menu. They're all drawn by [`ContextMenu`], and their keys
//! go through [`MenuState::key`], which [`Keys`] tunes for each one.

use std::rc::Rc;

use gpui::{
    AnyElement, App, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use gui_model::protocol::Span;

use crate::{host::Host, theme::Chrome};

/// What Enter or Space does with nothing (that can be picked) selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unselected {
    /// Nothing: the menu stays open.
    Stay,
    /// Closes the menu.
    Close,
}

/// What a key that isn't the menu's does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OtherKey {
    /// Nothing: the menu takes it and stays open.
    Swallow,
    /// Closes the menu and goes on to what's under it.
    Pass,
}

/// How a menu takes the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
    /// Whether it takes keys at all (and shows the keyboard's entry).
    pub keyboard: bool,
    /// Ctrl+N/P and Tab/Shift+Tab move, as well as j/k and the arrows.
    pub more_moves: bool,
    /// Ctrl+C closes it, as well as Esc.
    pub ctrl_c_closes: bool,
    /// Enter or Space with nothing selected.
    pub unselected: Unselected,
    /// Any other key.
    pub other: OtherKey,
}

/// A dock's context menus, a select's choices and the key help: any other
/// key closes the menu and is the dock's.
pub const DOCK_KEYS: Keys = Keys {
    keyboard: true,
    more_moves: true,
    ctrl_c_closes: false,
    unselected: Unselected::Close,
    other: OtherKey::Pass,
};

/// Neovim's mouse menu: any other key closes it and goes to Neovim.
pub const MOUSE_KEYS: Keys = Keys {
    keyboard: true,
    more_moves: true,
    ctrl_c_closes: true,
    unselected: Unselected::Close,
    other: OtherKey::Pass,
};

/// A buffer tab's menu and the list of a split's tabs: it has the keyboard
/// to itself while open.
pub const TAB_KEYS: Keys = Keys {
    keyboard: true,
    more_moves: false,
    ctrl_c_closes: false,
    unselected: Unselected::Stay,
    other: OtherKey::Swallow,
};

/// A status item's menu: the mouse's only.
pub const STATUS_KEYS: Keys = Keys {
    keyboard: false,
    more_moves: false,
    ctrl_c_closes: false,
    unselected: Unselected::Close,
    other: OtherKey::Pass,
};

/// What a key does to an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// It was the menu's, which stays open (the keyboard may have moved).
    Stay,
    /// Run this entry, and close.
    Pick(usize),
    /// Close, running nothing.
    Close,
    /// Close, and the key goes on to what's under the menu.
    Pass,
    /// The menu doesn't take keys: it stays open, and the key goes on.
    Ignore,
}

/// What `lhs` (in Neovim's notation, `<C-n>`) does to a menu whose entries
/// the keyboard can stop on are `selectable`, with the keyboard on
/// `selected`: where the keyboard is then, and what else happens.
pub fn key_action(
    keys: &Keys,
    selectable: &[bool],
    selected: Option<usize>,
    lhs: &str,
) -> (Option<usize>, Action) {
    if !keys.keyboard {
        return (selected, Action::Ignore);
    }
    let step = |forward| crate::elements::menu_step(selectable, selected, forward);
    match lhs {
        "j" | "<Down>" => (step(true), Action::Stay),
        "k" | "<Up>" => (step(false), Action::Stay),
        "<C-n>" | "<Tab>" if keys.more_moves => (step(true), Action::Stay),
        "<C-p>" | "<S-Tab>" if keys.more_moves => (step(false), Action::Stay),
        "<CR>" | "<Space>" => match selected.filter(|&i| selectable.get(i) == Some(&true)) {
            Some(i) => (selected, Action::Pick(i)),
            None if keys.unselected == Unselected::Stay => (selected, Action::Stay),
            None => (selected, Action::Close),
        },
        "<Esc>" => (selected, Action::Close),
        "<C-c>" if keys.ctrl_c_closes => (selected, Action::Close),
        _ if keys.other == OtherKey::Swallow => (selected, Action::Stay),
        _ => (selected, Action::Pass),
    }
}

/// A key by its name alone, whatever the modifiers held with it, in
/// Neovim's notation: how the tab menu reads keys (Ctrl+J is `j`).
pub fn bare_lhs(key: &str) -> String {
    match key {
        "down" => "<Down>".into(),
        "up" => "<Up>".into(),
        "enter" => "<CR>".into(),
        "space" => "<Space>".into(),
        "escape" => "<Esc>".into(),
        "tab" => "<Tab>".into(),
        other => other.into(),
    }
}

/// An open menu's keyboard: the entry it's on, and the scroll of a menu
/// capped to the window ([`ContextMenu::cap`]).
#[derive(Clone, Debug, Default)]
pub struct MenuState {
    pub selected: Option<usize>,
    pub scroll: ScrollHandle,
}

impl MenuState {
    /// A menu opening with the keyboard on `selected`, scrolled to it.
    pub fn new(selected: Option<usize>) -> Self {
        let scroll = ScrollHandle::new();
        if let Some(ix) = selected {
            scroll.scroll_to_item(ix);
        }
        MenuState { selected, scroll }
    }

    /// Take a key (see [`key_action`]), keeping the keyboard's entry in
    /// view.
    pub fn key(&mut self, keys: &Keys, selectable: &[bool], lhs: &str) -> Action {
        let (selected, action) = key_action(keys, selectable, self.selected, lhs);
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
    keyboard: bool,
    cap: Option<Pixels>,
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
        keys: &Keys,
    ) -> Self {
        ContextMenu {
            id,
            position,
            rows,
            state: state.clone(),
            keyboard: keys.keyboard,
            cap: None,
            focus: None,
            empty: None,
            pick_on_right_release: false,
            font: None,
            on_pick: None,
            on_dismiss: None,
        }
    }

    /// Cap it at the room in a window `height` tall
    /// ([`crate::elements::menu_max_height`]), scrolling the rest.
    pub fn cap(mut self, height: Pixels) -> Self {
        self.cap = Some(crate::elements::menu_max_height(height, self.position.y));
        self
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
        if let Some(max_h) = self.cap {
            // Its children are the entries, so the keyboard's entry is
            // scrolled to by index.
            panel = panel
                .max_h(max_h)
                .overflow_y_scroll()
                .track_scroll(&self.state.scroll);
        }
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
            let on = self.keyboard && self.state.selected == Some(i);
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

    /// Open, separator, Copy (disabled), Paste.
    const ROWS: [bool; 4] = [true, false, false, true];

    fn act(keys: &Keys, selected: Option<usize>, lhs: &str) -> (Option<usize>, Action) {
        key_action(keys, &ROWS, selected, lhs)
    }

    #[test]
    fn dock_menu_keys() {
        let k = &DOCK_KEYS;
        for lhs in ["j", "<Down>", "<C-n>", "<Tab>"] {
            assert_eq!(act(k, Some(0), lhs), (Some(3), Action::Stay), "{lhs}");
        }
        for lhs in ["k", "<Up>", "<C-p>", "<S-Tab>"] {
            assert_eq!(act(k, Some(0), lhs), (Some(3), Action::Stay), "{lhs}");
        }
        assert_eq!(act(k, None, "j"), (Some(0), Action::Stay));
        assert_eq!(act(k, Some(3), "<CR>"), (Some(3), Action::Pick(3)));
        assert_eq!(act(k, Some(3), "<Space>"), (Some(3), Action::Pick(3)));
        // Nothing selected, or a disabled entry: Enter closes.
        assert_eq!(act(k, None, "<CR>"), (None, Action::Close));
        assert_eq!(act(k, Some(2), "<CR>"), (Some(2), Action::Close));
        assert_eq!(act(k, Some(0), "<Esc>"), (Some(0), Action::Close));
        // Ctrl+C and the rest close it and are the dock's.
        assert_eq!(act(k, Some(0), "<C-c>"), (Some(0), Action::Pass));
        assert_eq!(act(k, Some(0), "x"), (Some(0), Action::Pass));
        assert_eq!(act(k, Some(0), "q"), (Some(0), Action::Pass));
    }

    #[test]
    fn mouse_menu_keys() {
        let k = &MOUSE_KEYS;
        assert_eq!(act(k, Some(0), "<Tab>"), (Some(3), Action::Stay));
        assert_eq!(act(k, Some(3), "<C-p>"), (Some(0), Action::Stay));
        assert_eq!(act(k, Some(0), "<CR>"), (Some(0), Action::Pick(0)));
        // Nothing selected: Enter cancels it.
        assert_eq!(act(k, None, "<CR>"), (None, Action::Close));
        assert_eq!(act(k, None, "<Esc>"), (None, Action::Close));
        assert_eq!(act(k, None, "<C-c>"), (None, Action::Close));
        // The rest cancel it and go to Neovim.
        assert_eq!(act(k, None, "x"), (None, Action::Pass));
    }

    #[test]
    fn tab_menu_keys() {
        let k = &TAB_KEYS;
        assert_eq!(act(k, Some(0), "j"), (Some(3), Action::Stay));
        assert_eq!(act(k, Some(0), "<Up>"), (Some(3), Action::Stay));
        // Ctrl+N/P and Tab don't move it; they and every other key are
        // swallowed.
        for lhs in ["<C-n>", "<C-p>", "<Tab>", "<S-Tab>", "<C-c>", "q", "x"] {
            assert_eq!(act(k, Some(0), lhs), (Some(0), Action::Stay), "{lhs}");
        }
        assert_eq!(act(k, Some(3), "<Space>"), (Some(3), Action::Pick(3)));
        // Nothing selected: Enter does nothing.
        assert_eq!(act(k, None, "<CR>"), (None, Action::Stay));
        assert_eq!(act(k, None, "<Esc>"), (None, Action::Close));
        // Keys are read by name alone (Ctrl+J is j, Shift+Tab is Tab).
        assert_eq!(bare_lhs("j"), "j");
        assert_eq!(bare_lhs("down"), "<Down>");
        assert_eq!(bare_lhs("enter"), "<CR>");
        assert_eq!(bare_lhs("space"), "<Space>");
        assert_eq!(bare_lhs("escape"), "<Esc>");
        assert_eq!(bare_lhs("tab"), "<Tab>");
    }

    #[test]
    fn status_menu_keys() {
        // No keyboard: every key goes on, and the menu stays open.
        for lhs in ["j", "<CR>", "<Esc>", "x"] {
            assert_eq!(
                act(&STATUS_KEYS, None, lhs),
                (None, Action::Ignore),
                "{lhs}"
            );
        }
    }

    #[test]
    fn keys_scroll_to_the_keyboard_entry() {
        let mut state = MenuState::new(Some(0));
        assert_eq!(state.key(&TAB_KEYS, &ROWS, "j"), Action::Stay);
        assert_eq!(state.selected, Some(3));
        assert_eq!(state.key(&TAB_KEYS, &ROWS, "<CR>"), Action::Pick(3));
    }
}
