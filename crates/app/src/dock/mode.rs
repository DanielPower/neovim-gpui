//! A dock's Vim-style modes. In **Insert** mode a text field has the
//! keyboard and keys type; in **Normal** mode the dock has it, on one of the
//! widget's fields or on its rows, and keys are the panel's.
//!
//! Esc in a field goes to Normal mode on that field; `i`, `a`, `I`, `A`,
//! `cc`, `S` or Enter there go back to Insert; j/k move between the fields
//! and the rows; `/` goes to the main field (the `autofocus` one) in
//! Insert mode. In Insert mode only Vim's Insert-mode keys act, Ctrl+O runs
//! one Normal-mode key, and buttons that show their key (`show_key`, the
//! Agent panel's Alt+A and Alt+R) still work.

use gpui::{Context, Window};
use gui_model::protocol::{Element, FocusTo};

use super::{DockView, ListInfo, input_name, select, via};
use crate::input::keystroke_to_nvim;

/// Which mode a dock with the keyboard is in, for the status bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PanelMode {
    Normal,
    Insert,
}

/// Where Normal mode is in a widget.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// On a text field, by [`input_name`].
    Field(String),
    /// On the rows of the keyboard's list.
    Rows,
}

/// Where the keyboard goes once the widget is drawn.
#[derive(Clone, Debug)]
pub enum Want {
    /// Insert mode in this field, by [`input_name`], with its text
    /// selected (`widget:focus_input`, so typing replaces it) or not.
    Field(String, bool),
    /// Insert mode in the main field (Normal mode if there's none).
    Main,
    /// Normal mode on the rows.
    List,
}

/// One place j and k move between: a field or a list.
enum Place {
    Field(String),
    List(ListInfo),
}

/// The widget a field's [`input_name`] is in.
pub(super) fn widget_of(name: &str) -> &str {
    name.split('\u{0}').next().unwrap_or(name)
}

impl DockView {
    /// The dock's mode, or `None` when it doesn't have the keyboard.
    pub fn mode(&self, window: &Window, cx: &gpui::App) -> Option<PanelMode> {
        if self.focus_handle.is_focused(window) {
            Some(PanelMode::Normal)
        } else if self.focus_handle.contains_focused(window, cx) {
            Some(PanelMode::Insert)
        } else {
            None
        }
    }

    /// The widget whose field has the keyboard (Insert mode), if any.
    fn typing_in(&self, window: &Window, cx: &gpui::App) -> Option<String> {
        self.state.borrow().inputs.iter().find_map(|(name, f)| {
            f.read(cx)
                .focus_handle
                .is_focused(window)
                .then(|| widget_of(name).to_string())
        })
    }

    fn active_widget(&self, cx: &gpui::App) -> Option<String> {
        self.host
            .read(cx)
            .layout
            .active(self.side)
            .map(str::to_string)
    }

    /// Where Normal mode is in the active widget: the stop it was left on,
    /// else its main field, else its rows.
    pub(super) fn stop(&self, cx: &gpui::App) -> Stop {
        let Some(widget) = self.active_widget(cx) else {
            return Stop::Rows;
        };
        let inputs = &self.state.borrow().inputs;
        match self.stops.get(&widget) {
            Some(Stop::Field(name)) if inputs.contains_key(name) => Stop::Field(name.clone()),
            Some(Stop::Rows) => Stop::Rows,
            _ => self
                .main_field
                .clone()
                .filter(|name| widget_of(name) == widget && inputs.contains_key(name))
                .map_or(Stop::Rows, Stop::Field),
        }
    }

    fn set_stop(&mut self, stop: Stop, cx: &gpui::App) {
        if let Some(widget) = self.active_widget(cx) {
            self.stops.insert(widget, stop);
        }
    }

    /// Normal mode on the rows (a click on a row).
    pub(super) fn stop_on_rows(&mut self, cx: &mut Context<Self>) {
        self.set_stop(Stop::Rows, cx);
        cx.notify();
    }

    /// The plugin gives the widget the keyboard (`widget:focus()` and
    /// friends): Normal mode, or Insert mode in a field once it's drawn.
    pub fn take_focus(
        &mut self,
        id: &str,
        to: FocusTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match to {
            // A widget that already has the keyboard keeps it where it is
            // (Insert mode too, and Insert mode still waiting for the
            // widget to be drawn: after Ctrl+O gt, the new tab is told it
            // has the keyboard, and says so).
            FocusTo::Normal if self.typing_in(window, cx).as_deref() == Some(id) => return,
            FocusTo::Normal => {}
            FocusTo::List => self.want = Some(Want::List),
            FocusTo::Main => self.want = Some(Want::Main),
            FocusTo::Field(key) => self.want = Some(Want::Field(input_name(id, &key), true)),
        }
        self.focus_handle.focus(window, cx);
        self.resolve_want(window, cx);
        cx.notify();
    }

    /// Esc (or Ctrl+[, Ctrl+C) in a field: Normal mode on it.
    pub(super) fn enter_normal(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(widget) = self.active_widget(cx).filter(|w| w == widget_of(name)) {
            self.stops.insert(widget, Stop::Field(name.to_string()));
        }
        if let Some(field) = self.state.borrow().inputs.get(name).cloned() {
            field.update(cx, |f, cx| f.leave_insert(cx));
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Insert mode in a field, the cursor where it was (`end` `None`) or
    /// at the start or end of its line.
    fn enter_insert(
        &mut self,
        name: &str,
        end: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(field) = self.state.borrow().inputs.get(name).cloned() else {
            return false;
        };
        self.set_stop(Stop::Field(name.to_string()), cx);
        field.update(cx, |f, cx| f.insert_at(end, cx));
        let handle = field.read(cx).focus_handle.clone();
        handle.focus(window, cx);
        cx.notify();
        true
    }

    /// Do what `want` asks, if the widget it's for is drawn. Returns
    /// whether it's done.
    fn resolve_want(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(want) = self.want.clone() else {
            return true;
        };
        let Some(widget) = self.active_widget(cx) else {
            return false;
        };
        // The fields aren't synced with this widget's tree yet: wait for
        // render.
        let trees = self.host.read(cx).trees_changed;
        if self
            .fields_synced
            .as_ref()
            .is_none_or(|s| s.0 != widget || s.1 != trees)
        {
            return false;
        }
        let done = match want {
            Want::Field(name, select) => {
                let done = self.enter_insert(&name, None, window, cx);
                if done && select {
                    self.select_field(&name, cx);
                }
                done
            }
            Want::Main => match self.main_field.clone() {
                Some(name) => self.enter_insert(&name, None, window, cx),
                // No main field: Normal mode.
                None => true,
            },
            Want::List => {
                self.set_stop(Stop::Rows, cx);
                true
            }
        };
        if done {
            self.want = None;
        }
        done
    }

    /// Each frame: remember the field Insert mode is in, give the keyboard
    /// where it's wanted, and draw the field Normal mode is on.
    pub(super) fn sync_mode(
        &mut self,
        focused_field: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = self.mode(window, cx);
        if let Some(name) = &focused_field {
            if self.state.borrow().inputs.contains_key(name) {
                if self.active_widget(cx).as_deref() == Some(widget_of(name)) {
                    self.set_stop(Stop::Field(name.clone()), cx);
                }
            } else {
                // The field typed in is gone. Its widget drew a new one
                // (Search's query, after :Search text): Insert mode goes on
                // in its main field. Another tab is showing: Normal mode.
                let same = self.active_widget(cx).as_deref() == Some(widget_of(name));
                self.want = (same && self.main_field.is_some()).then_some(Want::Main);
                self.focus_handle.focus(window, cx);
            }
        }
        self.resolve_want(window, cx);
        // The keyboard moved while the window draws, after the status bar
        // was drawn with the mode from before: draw once more.
        if self.mode(window, cx) != mode {
            cx.defer_in(window, |_, window, _| window.refresh());
        }
        let on = (self.focus_handle.is_focused(window))
            .then(|| match self.stop(cx) {
                Stop::Field(name) => Some(name),
                Stop::Rows => None,
            })
            .flatten();
        let inputs: Vec<_> = self
            .state
            .borrow()
            .inputs
            .iter()
            .map(|(n, f)| (on.as_deref() == Some(n.as_str()), f.clone()))
            .collect();
        for (normal, field) in inputs {
            if field.read(cx).normal != normal {
                field.update(cx, |f, cx| {
                    f.normal = normal;
                    cx.notify();
                });
            }
        }
    }

    /// `/`: Insert mode in the main field, its text selected so typing
    /// replaces it. Returns whether the widget has one.
    pub(super) fn slash(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(name) = self.main_field.clone() else {
            return false;
        };
        if !self.enter_insert(&name, Some(true), window, cx) {
            return false;
        }
        self.select_field(&name, cx);
        true
    }

    /// Select a field's text, so typing replaces it.
    fn select_field(&self, name: &str, cx: &mut Context<Self>) {
        if let Some(field) = self.state.borrow().inputs.get(name).cloned() {
            field.update(cx, |f, cx| f.select_all(cx));
        }
    }

    /// A key in Normal mode on a field. Returns whether it's the field's.
    pub(super) fn field_normal_key(
        &mut self,
        lhs: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(field) = self.state.borrow().inputs.get(name).cloned() else {
            return false;
        };
        let pending_c = std::mem::take(&mut self.pending_c);
        match lhs {
            "i" | "<CR>" => self.enter_insert(name, None, window, cx),
            "a" | "A" => self.enter_insert(name, Some(true), window, cx),
            "I" => self.enter_insert(name, Some(false), window, cx),
            "S" => {
                field.update(cx, |f, cx| f.clear(cx));
                self.enter_insert(name, None, window, cx)
            }
            "c" if pending_c => {
                field.update(cx, |f, cx| f.clear(cx));
                self.enter_insert(name, None, window, cx)
            }
            "c" => {
                self.pending_c = true;
                true
            }
            // To the field or list below or above; with none, they scroll
            // what the widget shows (the Agent panel's thread).
            "j" | "<Down>" | "k" | "<Up>" => {
                let down = matches!(lhs, "j" | "<Down>");
                if !self.step(&Stop::Field(name.to_string()), down, cx) {
                    self.md_key(lhs, cx);
                }
                true
            }
            _ => field.update(cx, |f, cx| f.normal_motion(lhs, cx)),
        }
    }

    /// The fields and lists j and k move between, top to bottom.
    fn places(&self, cx: &gpui::App) -> Vec<Place> {
        let host = self.host.read(cx);
        let Some(widget) = host.layout.active(self.side) else {
            return Vec::new();
        };
        let Some(tree) = host.widgets.get(widget).and_then(|w| w.tree.as_ref()) else {
            return Vec::new();
        };
        let state = self.state.borrow();
        let mut places = Vec::new();
        tree.visit(&mut |el| match el {
            Element::Input { key, .. } => {
                let name = input_name(widget, key);
                if state.inputs.contains_key(&name) {
                    places.push(Place::Field(name));
                }
            }
            Element::List { model, .. } => {
                let drawn = state.lists.iter().find(|l| l.model == *model);
                let has_rows = host
                    .models
                    .trees
                    .get(model)
                    .is_some_and(|m| !m.visible_rows().is_empty());
                if let Some(list) = drawn.filter(|_| has_rows) {
                    places.push(Place::List(list.clone()));
                }
            }
            _ => {}
        });
        places
    }

    /// j (`forward`) or k off a field, or off the end of a list's rows
    /// (`from` is `Rows`, the keyboard's list): to the next or previous
    /// field or list. Returns whether there was one.
    pub(super) fn step(&mut self, from: &Stop, forward: bool, cx: &mut Context<Self>) -> bool {
        let places = self.places(cx);
        let keyboard = self.state.borrow().keyboard_list().map(|l| l.model);
        let at = places.iter().position(|p| match (p, from) {
            (Place::Field(n), Stop::Field(f)) => n == f,
            (Place::List(l), Stop::Rows) => Some(l.model) == keyboard,
            _ => false,
        });
        let Some(at) = at else {
            return false;
        };
        let next = if forward {
            places.get(at + 1)
        } else {
            at.checked_sub(1).and_then(|i| places.get(i))
        };
        match next {
            Some(Place::Field(name)) => {
                self.set_stop(Stop::Field(name.clone()), cx);
            }
            Some(Place::List(list)) => {
                self.set_stop(Stop::Rows, cx);
                self.state.borrow_mut().active_list = Some(list.clone());
                // Onto its selected row, or the first (last, going up).
                let host = self.host.read(cx);
                let row = (!host.selection.contains_key(&list.model))
                    .then(|| {
                        let rows = host.models.trees.get(&list.model)?.visible_rows();
                        let row = if forward { rows.first() } else { rows.last() };
                        row.map(|r| r.key.clone())
                    })
                    .flatten();
                if let Some(key) = row {
                    select(&self.host, list, &key, cx);
                }
            }
            None => return false,
        }
        cx.notify();
        true
    }

    /// After Ctrl+O's key: back to Insert mode, in the field Normal mode
    /// is on or the main field, unless the key took the keyboard away or
    /// is waiting for another key.
    pub(super) fn end_ctrl_o(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ctrl_o {
            return;
        }
        let waiting = self.pending_wincmd
            || self.pending_c
            || self.state.borrow().pending_g
            || self.state.borrow().menu.is_some();
        if waiting {
            return;
        }
        self.ctrl_o = false;
        if !self.focus_handle.is_focused(window) || self.find_open() {
            return;
        }
        self.want = Some(match self.stop(cx) {
            Stop::Field(name) => Want::Field(name, false),
            Stop::Rows => Want::Main,
        });
        self.resolve_want(window, cx);
        cx.notify();
    }

    /// A key a text field didn't use (Insert mode). Only Vim's Insert-mode
    /// keys act there, so the panel's keys don't: Ctrl+O runs one
    /// Normal-mode key, a button that shows its key still works, and the
    /// user's keys for the app's docks and panels and the app's shortcuts
    /// go on. Other Ctrl chords stop here; Alt ones are left to type.
    pub(super) fn insert_key(
        &mut self,
        k: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let m = k.modifiers;
        if m.control && !m.alt && !m.shift && !m.platform && k.key == "o" {
            let name = self.state.borrow().inputs.iter().find_map(|(n, f)| {
                f.read(cx)
                    .focus_handle
                    .is_focused(window)
                    .then(|| n.clone())
            });
            if let Some(name) = name {
                self.enter_normal(&name, window, cx);
                self.ctrl_o = true;
            }
            cx.stop_propagation();
            return;
        }
        if !(m.control || m.alt) || m.platform {
            return;
        }
        let lhs = keystroke_to_nvim(k, true);
        if let Some(lhs) = &lhs
            && (self.shown_key(lhs, cx) || self.app_key(lhs, cx))
        {
            cx.stop_propagation();
            return;
        }
        if m.control && !crate::input::is_shortcut(k) {
            cx.stop_propagation();
        }
    }

    /// A button that shows its key beside its label (`show_key`), which
    /// works from the widget's fields too: press it. Returns whether
    /// there's one for `lhs`.
    fn shown_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        let handler = {
            let host = self.host.read(cx);
            let Some(tree) = host
                .layout
                .active(self.side)
                .and_then(|id| host.widgets.get(id))
                .and_then(|w| w.tree.as_ref())
            else {
                return false;
            };
            let mut found = None;
            tree.visit(&mut |el| {
                if let Element::Button {
                    key: Some(k),
                    on_click: Some(h),
                    disabled: false,
                    show_key: true,
                    ..
                } = el
                    && k == lhs
                    && found.is_none()
                {
                    found = Some(*h);
                }
            });
            found
        };
        let Some(handler) = handler else {
            return false;
        };
        self.host
            .update(cx, |h, cx| h.fire(handler, via("key"), cx));
        true
    }

    /// A key the user mapped to one of the app's docks or panels
    /// (`<Plug>(gpui-toggle-left)`, `<Plug>(gpui-focus-search)`): it runs
    /// from a panel as from the editor. Returns whether `lhs` is one.
    pub(super) fn app_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        if !self.host.read(cx).shortcuts.values().any(|k| k == lhs) {
            return false;
        }
        let lhs = lhs.to_string();
        self.host
            .update(cx, |h, cx| h.call("_shortcut", vec![lhs.into()], cx));
        true
    }
}
