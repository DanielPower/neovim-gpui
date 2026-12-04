//! A dock's Vim-style modes. In **Insert** mode a text field has the
//! keyboard and keys type; in **Normal** mode the dock has it, on one of the
//! widget's fields or on its rows, and keys are the panel's.
//!
//! Normal mode is on a stop: a field, a list's rows, a toggle, checkbox or
//! select, or an entry of a scrolling column (the Agent panel's messages).
//! Esc in a field goes to Normal mode on that field; `i`, `a`, `I`, `A`,
//! `cc`, `S`, `c` and a motion or Enter there go back to Insert; Enter or
//! Space on a toggle presses it; j/k (and Tab, Shift+Tab off the rows) move
//! between the stops in tree order; `/` goes to the main field (the
//! `autofocus` one) in Insert mode. Row actions act only on the rows, and
//! on a field a typed character is Vim's, not a button's. In Insert mode only Vim's Insert-mode keys act, Ctrl+O runs
//! one Normal-mode key, Tab and Shift+Tab in a one-line field go to Normal
//! mode on the next or previous stop, and buttons that show their key (`show_key`, the
//! Agent panel's Alt+A and Alt+R) still work.

use gpui::{Context, Window};
use gui_model::protocol::{Element, FocusTo, Span};
use rmpv::Value;

use super::{DockView, input_name, select, via, widget_of};
use crate::input::{key_notation, keystroke_to_nvim};
use crate::textfield::CHANGE_MOTIONS;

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
    /// On a toggle, checkbox or select, by its path in the tree (as
    /// `elements::element` names it).
    Control(String),
    /// On an entry of a scrolling column, by its path.
    Entry(String),
}

/// The first key of a two-key Normal-mode command, waiting for the second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pending {
    #[default]
    None,
    /// `gt`, `gT`, `gg`.
    G,
    /// `cc` on a field.
    C,
    /// `<C-w>` and a window command.
    Wincmd,
}

/// Ctrl+O in a field, until its Normal-mode key is done.
#[derive(Clone, Debug, PartialEq)]
pub struct CtrlO {
    /// The field, by [`input_name`].
    field: String,
    /// Where Normal mode put the cursor, when Insert mode had it at the end
    /// of the line: as Vim's `i_CTRL-O`, Insert mode comes back at the end
    /// if the key didn't move it.
    eol: Option<usize>,
}

/// The command line `:` opened from a widget, while it's open.
#[derive(Clone, Debug, PartialEq)]
pub struct Cmdline {
    /// The widget `:` was typed in.
    widget: String,
    /// Typed after Ctrl+O: back to Insert mode afterwards.
    ctrl_o: Option<CtrlO>,
}

/// Whether the keyboard goes back to the widget when the command line it
/// opened closes: not if the command moved the keyboard (`:Gpui focus`, a
/// panel's command, `:wincmd`), if it isn't in the editor's command line
/// any more (a click), or if the widget doesn't show (its dock closed).
pub(super) fn cmdline_back(moved: bool, editor_has_keyboard: bool, shown: bool) -> bool {
    !moved && editor_has_keyboard && shown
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

/// One place j and k move between, in tree order.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Place {
    /// A text field, by [`input_name`].
    Field(String),
    /// A list, by its model.
    List(u64),
    /// A toggle, checkbox or select, by path.
    Control(String),
    /// An entry of a scrolling column, by path.
    Entry(String),
}

/// What a key does in Normal mode on a field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FieldAction {
    /// Insert mode, the cursor where it was (`None`), or at the end
    /// (`Some(true)`) or the start (`Some(false)`).
    Insert(Option<bool>),
    /// Clear the field, then Insert mode.
    ClearInsert,
    /// The `c` of `cc` or `cw`: wait for the next key.
    WaitC,
    /// `c` and a motion (`cw`, `c$`): change that text, then Insert mode.
    Change,
    /// Any other key after `c`: nothing.
    Cancel,
    /// To the next (`true`) or previous stop.
    Step(bool),
    /// A motion in the text, or not the field's key.
    Motion,
}

/// What a key does in Normal mode on a field, after `pending`.
pub(super) fn field_action(lhs: &str, pending: Pending) -> FieldAction {
    if pending == Pending::C {
        return match lhs {
            "c" => FieldAction::ClearInsert,
            m if CHANGE_MOTIONS.contains(&m) => FieldAction::Change,
            _ => FieldAction::Cancel,
        };
    }
    if let Some(down) = step_key(lhs) {
        return FieldAction::Step(down);
    }
    match lhs {
        "i" | "<CR>" => FieldAction::Insert(None),
        "a" | "A" => FieldAction::Insert(Some(true)),
        "I" => FieldAction::Insert(Some(false)),
        "S" => FieldAction::ClearInsert,
        "c" => FieldAction::WaitC,
        _ => FieldAction::Motion,
    }
}

/// Which of the keys a widget's elements declare act on a stop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct KeysOn {
    /// A button's, select's or checkbox's `key`, and the widget's own
    /// `keys`.
    pub controls: bool,
    /// A list's row action's `key`, on the selected row.
    pub row_actions: bool,
}

/// Which declared keys `lhs` may be on `stop`: row actions only on the
/// rows; on a field, a typed character is Vim's (an edit or a motion), so
/// only a chord or a function key (Alt+C, CTRL-S, F5) is a button's or
/// one of the widget's own `keys` (#300).
pub(super) fn keys_on(stop: &Stop, lhs: &str) -> KeysOn {
    KeysOn {
        controls: !(matches!(stop, Stop::Field(_)) && typed_char(lhs)),
        row_actions: *stop == Stop::Rows,
    }
}

/// Whether a key types a character (`x`, `R`, `@`, `<lt>`), with no
/// modifier but Shift.
fn typed_char(lhs: &str) -> bool {
    lhs == "<lt>" || lhs.chars().count() == 1
}

/// What a key does in Normal mode on a toggle, checkbox or select
/// (`control`), or on an entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum StopAction {
    /// Press the toggle, tick the checkbox, choose in the select (or
    /// open or close a section entry).
    Activate,
    /// To the next (`true`) or previous stop.
    Step(bool),
    /// Not the stop's key.
    Pass,
}

pub(super) fn stop_action(lhs: &str) -> StopAction {
    match (step_key(lhs), lhs) {
        (Some(down), _) => StopAction::Step(down),
        (None, "<CR>" | "<Space>") => StopAction::Activate,
        _ => StopAction::Pass,
    }
}

/// Tab and Shift+Tab in a one-line field (Insert mode): Normal mode on the
/// next (`true`) or previous stop.
pub(super) fn tab_step(lhs: &str) -> Option<bool> {
    match lhs {
        "<Tab>" => Some(true),
        "<S-Tab>" => Some(false),
        _ => None,
    }
}

/// j and k (and the arrows, and Tab and Shift+Tab): down (`true`) or up.
fn step_key(lhs: &str) -> Option<bool> {
    match lhs {
        "j" | "<Down>" | "<Tab>" => Some(true),
        "k" | "<Up>" | "<S-Tab>" => Some(false),
        _ => None,
    }
}

/// The place after (`forward`) or before `from`, if there's one.
pub(super) fn next_place<'a>(
    places: &'a [Place],
    from: &Place,
    forward: bool,
) -> Option<&'a Place> {
    let at = places.iter().position(|p| p == from)?;
    if forward {
        places.get(at + 1)
    } else {
        at.checked_sub(1).and_then(|i| places.get(i))
    }
}

/// Whether a section is shut, from its `id`, title and default.
pub(super) type Collapsed<'a> = dyn Fn(Option<&str>, &[Span], bool) -> bool + 'a;

/// The places in a widget's tree, top to bottom: its fields, lists,
/// toggles, checkboxes and selects, and each entry of a scrolling column
/// that has none of those in it. Plain buttons, a section's actions and a
/// tab bar's aren't places. `collapsed` says whether a section is shut.
pub(super) fn tree_places(tree: &Element, widget: &str, collapsed: &Collapsed) -> Vec<Place> {
    let mut out = Vec::new();
    walk(tree, "root", widget, collapsed, &mut out);
    out
}

fn walk(el: &Element, path: &str, widget: &str, collapsed: &Collapsed, out: &mut Vec<Place>) {
    let children = |out: &mut Vec<Place>, list: &[Element], entries: bool| {
        for (i, child) in list.iter().enumerate() {
            let path = format!("{path}.{i}");
            let mut inner = Vec::new();
            walk(child, &path, widget, collapsed, &mut inner);
            if entries && inner.is_empty() && !matches!(child, Element::Spacer | Element::Divider) {
                out.push(Place::Entry(path));
            } else {
                out.extend(inner);
            }
        }
    };
    match el {
        Element::Col(c) => children(out, &c.children, c.scroll),
        Element::Row(c) => children(out, &c.children, false),
        Element::Section {
            id,
            title,
            collapsed: shut,
            body,
            ..
        } => {
            if !collapsed(id.as_deref(), title, *shut) {
                children(out, &body.children, false);
            }
        }
        Element::Tabs { body, .. } | Element::Split { body, .. } => {
            children(out, &body.children, false)
        }
        Element::Input { key, .. } => out.push(Place::Field(input_name(widget, key))),
        Element::List { model, .. } => out.push(Place::List(*model)),
        Element::Button {
            toggle: true,
            on_click: Some(_),
            disabled: false,
            ..
        }
        | Element::Checkbox {
            on_change: Some(_),
            disabled: false,
            ..
        } => out.push(Place::Control(path.to_string())),
        Element::Select {
            on_change: Some(_),
            disabled: false,
            items,
            ..
        } if !items.is_empty() => out.push(Place::Control(path.to_string())),
        _ => {}
    }
}

/// The element at a path [`tree_places`] gave.
pub(super) fn element_at<'a>(tree: &'a Element, path: &str) -> Option<&'a Element> {
    let rest = path.strip_prefix("root")?;
    let mut el = tree;
    for part in rest.split('.').skip(1) {
        let i: usize = part.parse().ok()?;
        el = match el {
            Element::Col(c) | Element::Row(c) => c.children.get(i)?,
            Element::Section { body, .. }
            | Element::Tabs { body, .. }
            | Element::Split { body, .. } => body.children.get(i)?,
            _ => return None,
        };
    }
    Some(el)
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
            Some(stop @ (Stop::Control(path) | Stop::Entry(path)))
                if self.stop_drawn(&widget, path, cx) =>
            {
                stop.clone()
            }
            _ => self
                .main_field
                .clone()
                .filter(|name| widget_of(name) == widget && inputs.contains_key(name))
                .map_or(Stop::Rows, Stop::Field),
        }
    }

    /// Whether a toggle's or an entry's path is still one in the widget's
    /// tree (it may have been redrawn without it).
    fn stop_drawn(&self, widget: &str, path: &str, cx: &gpui::App) -> bool {
        let host = self.host.read(cx);
        host.widgets
            .get(widget)
            .and_then(|w| w.tree.as_ref())
            .and_then(|tree| element_at(tree, path))
            .is_some_and(|el| !matches!(el, Element::Spacer | Element::Divider))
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

    /// Esc (or Ctrl+[, Ctrl+C) in a field: Normal mode on it, the cursor
    /// one left as Vim's Esc moves it (`back`; Ctrl+O and Tab leave it).
    pub(super) fn enter_normal(
        &mut self,
        name: &str,
        back: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(widget) = self.active_widget(cx).filter(|w| w == widget_of(name)) {
            self.stops.insert(widget, Stop::Field(name.to_string()));
        }
        if let Some(field) = self.state.borrow().inputs.get(name).cloned() {
            field.update(cx, |f, cx| f.leave_insert(back, cx));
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
                _ => None,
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

    /// A key in Normal mode on a field, after `pending`. Returns whether
    /// it's the field's.
    pub(super) fn field_normal_key(
        &mut self,
        lhs: &str,
        name: &str,
        pending: Pending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(field) = self.state.borrow().inputs.get(name).cloned() else {
            return false;
        };
        match field_action(lhs, pending) {
            FieldAction::Insert(end) => self.enter_insert(name, end, window, cx),
            FieldAction::ClearInsert => {
                field.update(cx, |f, cx| f.clear(cx));
                self.enter_insert(name, None, window, cx)
            }
            FieldAction::WaitC => {
                self.pending = Pending::C;
                true
            }
            FieldAction::Change => {
                field.update(cx, |f, cx| f.change(lhs, cx));
                self.enter_insert(name, None, window, cx)
            }
            FieldAction::Cancel => true,
            // To the stop below or above; with none, they scroll what the
            // widget shows (the Agent panel's thread, when it's empty).
            FieldAction::Step(down) => {
                if !self.step(&Stop::Field(name.to_string()), down, cx) {
                    self.md_key(lhs, pending, cx);
                }
                true
            }
            FieldAction::Motion => field.update(cx, |f, cx| f.normal_motion(lhs, cx)),
        }
    }

    /// A key in Normal mode on a toggle, checkbox, select or entry.
    /// Returns whether it's the stop's.
    pub(super) fn stop_key(&mut self, lhs: &str, stop: &Stop, cx: &mut Context<Self>) -> bool {
        let (Stop::Control(path) | Stop::Entry(path)) = stop else {
            return false;
        };
        match stop_action(lhs) {
            StopAction::Step(down) => {
                // The last entry has nothing under it: stay.
                self.step(stop, down, cx);
                true
            }
            StopAction::Activate => self.activate(path, cx),
            StopAction::Pass => false,
        }
    }

    /// Enter or Space on a stop: press the toggle, tick the checkbox,
    /// choose in the select, or open or shut a section. Returns whether
    /// there was something to do.
    fn activate(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        enum Do {
            Fire(u64, Value),
            Menu(Vec<super::MenuEntry>),
            Section(String, bool, Option<u64>),
        }
        let what = {
            let host = self.host.read(cx);
            let Some(widget) = host.layout.active(self.side) else {
                return false;
            };
            let Some(el) = host
                .widgets
                .get(widget)
                .and_then(|w| w.tree.as_ref())
                .and_then(|tree| element_at(tree, path))
            else {
                return false;
            };
            match el {
                Element::Button {
                    on_click: Some(h),
                    disabled: false,
                    ..
                } => Do::Fire(*h, via("key")),
                Element::Checkbox {
                    on_change: Some(h),
                    disabled: false,
                    checked,
                    ..
                } => Do::Fire(*h, Value::Boolean(!checked)),
                Element::Select {
                    on_change: Some(h),
                    disabled: false,
                    segmented: true,
                    items,
                    value,
                    ..
                } if !items.is_empty() => {
                    let at = value
                        .as_ref()
                        .and_then(|v| items.iter().position(|c| &c.value == v));
                    let next = at.map_or(0, |i| (i + 1) % items.len());
                    Do::Fire(*h, items[next].value.clone().into())
                }
                Element::Select {
                    on_change: Some(h),
                    disabled: false,
                    items,
                    value,
                    ..
                } => Do::Menu(crate::elements::select_entries(
                    items,
                    value.as_deref(),
                    Some(*h),
                )),
                Element::Section {
                    id,
                    title,
                    collapsed,
                    on_toggle,
                    ..
                } => {
                    let name = crate::elements::section_name(id.as_deref(), title);
                    let shut = crate::elements::section_collapsed(host, widget, &name, *collapsed);
                    Do::Section(name, !shut, *on_toggle)
                }
                _ => return false,
            }
        };
        match what {
            Do::Fire(h, args) => self.host.update(cx, |host, cx| host.fire(h, args, cx)),
            Do::Menu(entries) => {
                let Some(bounds) = self.state.borrow().stop_bounds else {
                    return false;
                };
                // As a click opens it, with its choice selected.
                let selected = entries.iter().position(|e| e.checked);
                self.state.borrow_mut().menu = Some(super::OpenMenu {
                    position: gpui::point(bounds.left(), bounds.bottom()),
                    entries,
                    keyboard: super::MenuState::new(selected),
                });
            }
            Do::Section(name, shut, on_toggle) => {
                let Some(widget) = self.active_widget(cx) else {
                    return false;
                };
                self.host.update(cx, |h, cx| {
                    h.collapsed.insert((widget, name), shut);
                    if let Some(handler) = on_toggle {
                        h.fire(handler, Value::Boolean(shut), cx);
                    }
                    cx.notify();
                });
            }
        }
        cx.notify();
        true
    }

    /// The stops j and k move between, top to bottom: the fields drawn,
    /// the lists with rows, and the toggles and entries.
    fn places(&self, cx: &gpui::App) -> Vec<Place> {
        let host = self.host.read(cx);
        let Some(widget) = host.layout.active(self.side) else {
            return Vec::new();
        };
        let Some(tree) = host.widgets.get(widget).and_then(|w| w.tree.as_ref()) else {
            return Vec::new();
        };
        let state = self.state.borrow();
        let collapsed = |id: Option<&str>, title: &[Span], default: bool| {
            let name = crate::elements::section_name(id, title);
            crate::elements::section_collapsed(host, widget, &name, default)
        };
        let mut places = tree_places(tree, widget, &collapsed);
        places.retain(|p| match p {
            Place::Field(name) => state.inputs.contains_key(name),
            Place::List(model) => {
                state.lists.iter().any(|l| l.model == *model)
                    && host
                        .models
                        .trees
                        .get(model)
                        .is_some_and(|m| !m.visible_rows().is_empty())
            }
            Place::Control(_) | Place::Entry(_) => true,
        });
        places
    }

    /// j (`forward`) or k off a stop (`from`; `Rows` is off the end of
    /// the keyboard's list): to the next or previous one. Returns whether
    /// there was one.
    pub(super) fn step(&mut self, from: &Stop, forward: bool, cx: &mut Context<Self>) -> bool {
        let places = self.places(cx);
        let from = match from {
            Stop::Field(name) => Place::Field(name.clone()),
            Stop::Rows => match self.state.borrow().keyboard_list() {
                Some(list) => Place::List(list.model),
                None => return false,
            },
            Stop::Control(path) => Place::Control(path.clone()),
            Stop::Entry(path) => Place::Entry(path.clone()),
        };
        match next_place(&places, &from, forward).cloned() {
            Some(place) => self.go_to(place, forward, cx),
            None => false,
        }
    }

    /// j or k with nothing to move in or scroll (a widget of checkboxes,
    /// no list): onto the first stop (`forward`) or the last. Returns
    /// whether there was one.
    pub(super) fn step_in(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let mut places = self.places(cx);
        let place = if forward {
            places.drain(..).next()
        } else {
            places.pop()
        };
        place.is_some_and(|p| self.go_to(p, forward, cx))
    }

    /// Normal mode onto a place, j (`forward`) or k having moved there.
    fn go_to(&mut self, place: Place, forward: bool, cx: &mut Context<Self>) -> bool {
        match place {
            Place::Field(name) => self.set_stop(Stop::Field(name), cx),
            Place::Control(path) => self.set_stop(Stop::Control(path), cx),
            Place::Entry(path) => {
                self.scroll_to_entry(&path, cx);
                self.set_stop(Stop::Entry(path), cx);
            }
            Place::List(model) => {
                let Some(list) = self
                    .state
                    .borrow()
                    .lists
                    .iter()
                    .find(|l| l.model == model)
                    .cloned()
                else {
                    return false;
                };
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
                    select(&self.host, &list, &key, cx);
                }
            }
        }
        cx.notify();
        true
    }

    /// Scroll the column an entry is in so the entry shows (its top, when
    /// it's taller than the column).
    fn scroll_to_entry(&self, path: &str, cx: &gpui::App) {
        let Some(widget) = self.active_widget(cx) else {
            return;
        };
        let Some((col, ix)) = path.rsplit_once('.') else {
            return;
        };
        let Ok(ix) = ix.parse::<usize>() else {
            return;
        };
        if let Some(handle) = self.state.borrow().follow.get(&format!("{widget}:{col}")) {
            handle.scroll_to_item(ix);
        }
    }

    /// After Ctrl+O's key: back to Insert mode, in the field Normal mode
    /// is on or the main field, unless the key took the keyboard away or
    /// is waiting for another key.
    pub(super) fn end_ctrl_o(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The find field `/` opened ends it once it closes
        // ([`Self::end_find`]). A menu Lua is still building counts as
        // open: it ends Ctrl+O when it closes, or comes back empty
        // ([`Self::take_menu_reply`]).
        let menu = {
            let state = self.state.borrow();
            state.menu.is_some() || state.pending_menu.is_some()
        };
        if self.pending != Pending::None || menu || self.find_open() {
            return;
        }
        let Some(from) = self.ctrl_o.take() else {
            return;
        };
        if !self.focus_handle.is_focused(window) {
            return;
        }
        self.back_to_insert(from, window, cx);
    }

    /// The find field closed, with the keyboard back in the dock: after
    /// Ctrl+O `/`, back to Insert mode in the field; else Normal mode on the
    /// rows if it found a row (`found`), or on the stop `/` was pressed on.
    pub(super) fn end_find(&mut self, found: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(from) = self.ctrl_o.take() {
            self.back_to_insert(from, window, cx);
        } else if found {
            self.set_stop(Stop::Rows, cx);
        }
    }

    /// After Ctrl+O: Insert mode in the field Normal mode is on, or, when
    /// the key left the fields, the field Ctrl+O left (the main field if
    /// it's gone or another panel is showing). In the field Ctrl+O left,
    /// at the end of the line if Insert mode was there and the key didn't
    /// move the cursor.
    fn back_to_insert(&mut self, from: CtrlO, window: &mut Window, cx: &mut Context<Self>) {
        let field = match self.stop(cx) {
            Stop::Field(name) => Some(name),
            // Off the fields, in the same panel (not after `gt`).
            Stop::Rows | Stop::Control(_) | Stop::Entry(_) => {
                let same = self.active_widget(cx).as_deref() == Some(widget_of(&from.field));
                (same && self.state.borrow().inputs.contains_key(&from.field))
                    .then(|| from.field.clone())
            }
        };
        let back = field.as_ref() == Some(&from.field);
        self.want = Some(match field {
            Some(name) => Want::Field(name, false),
            None => Want::Main,
        });
        let back = self.resolve_want(window, cx) && back;
        if back && let Some(at) = from.eol {
            let field = self.state.borrow().inputs.get(&from.field).cloned();
            if let Some(field) = field.filter(|f| f.read(cx).cursor() == at) {
                field.update(cx, |f, cx| f.insert_at(Some(true), cx));
            }
        }
        cx.notify();
    }

    /// `:` (Ctrl+O `:` from Insert mode): Neovim's command line, with the
    /// keyboard. Lua opens it, and says when its command has run
    /// ([`Self::end_cmdline`]).
    pub(super) fn open_cmdline(&mut self, cx: &mut Context<Self>) {
        let Some(widget) = self.active_widget(cx) else {
            return;
        };
        // Ctrl+O ends after the command, not now.
        self.cmdline = Some(Cmdline {
            widget: widget.clone(),
            ctrl_o: self.ctrl_o.take(),
        });
        self.host
            .update(cx, |h, cx| h.call("_cmdline", vec![widget.into()], cx));
        cx.emit(super::DockEvent::Cmdline);
    }

    /// The command line `:` opened from widget `id` closed, and its command
    /// has run (`moved`: it moved the keyboard). Back to the widget, on the
    /// stop it left in Normal mode, or in Insert mode after Ctrl+O `:`,
    /// unless [`cmdline_back`] says otherwise.
    pub fn end_cmdline(
        &mut self,
        id: &str,
        moved: bool,
        editor_has_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self.cmdline.take_if(|c| c.widget == id) else {
            return;
        };
        let host = self.host.read(cx);
        let shown = host.layout.visible(self.side) && host.layout.active(self.side) == Some(id);
        if !cmdline_back(moved, editor_has_keyboard, shown) {
            return;
        }
        self.focus_handle.focus(window, cx);
        if let Some(ctrl_o) = from.ctrl_o {
            self.back_to_insert(ctrl_o, window, cx);
        }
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
            let typing = self.typing_field(window, cx);
            let field = typing.and_then(|(name, _)| {
                let field = self.state.borrow().inputs.get(&name).cloned()?;
                Some((name, field))
            });
            if let Some((name, field)) = field {
                let eol = field.read(cx).at_line_end();
                self.enter_normal(&name, false, window, cx);
                self.ctrl_o = Some(CtrlO {
                    eol: eol.then(|| field.read(cx).cursor()),
                    field: name,
                });
            }
            cx.stop_propagation();
            return;
        }
        if !(m.control || m.alt || m.platform)
            && let Some(forward) = keystroke_to_nvim(k, true).as_deref().and_then(tab_step)
            && let Some((name, false)) = self.typing_field(window, cx)
        {
            self.tab_out(&name, forward, window, cx);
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

    /// The field with the keyboard (Insert mode), and whether it's of many
    /// lines.
    fn typing_field(&self, window: &Window, cx: &gpui::App) -> Option<(String, bool)> {
        self.state.borrow().inputs.iter().find_map(|(n, f)| {
            let f = f.read(cx);
            f.focus_handle
                .is_focused(window)
                .then(|| (n.clone(), f.multiline))
        })
    }

    /// Tab (`forward`) or Shift+Tab in a one-line field: Normal mode on
    /// the next or previous stop, as j and k from the field. With none,
    /// Insert mode goes on.
    fn tab_out(&mut self, name: &str, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Look before leaving Insert mode: with no stop that way, Tab does
        // nothing, and the field keeps the keyboard.
        let places = self.places(cx);
        let Some(place) = next_place(&places, &Place::Field(name.to_string()), forward).cloned()
        else {
            return;
        };
        self.enter_normal(name, false, window, cx);
        self.go_to(place, forward, cx);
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

    /// A key pressed in Normal mode, which may be part of one of the user's
    /// keys for the app's docks and panels that's more than one key long
    /// (`<Leader>e`): as in Vim, its first keys wait for the rest, for up to
    /// 'timeoutlen', and go to the panel if the rest doesn't come.
    pub(super) fn press_mapped(
        &mut self,
        lhs: &str,
        k: Option<&gpui::Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The second key of the dock's own two-key commands, and the one
        // key after Ctrl+O, are the panel's.
        if self.pending != Pending::None || self.ctrl_o.is_some() {
            self.press(lhs, k, window, cx);
            return;
        }
        self.held_timer = None;
        let mut keys = std::mem::take(&mut self.held);
        keys.push(lhs.to_string());
        match shortcut_match(&keys, &self.host.read(cx).mapped_keys) {
            ShortcutMatch::Prefix => {
                self.held = keys;
                self.hold_timer(window, cx);
                return;
            }
            ShortcutMatch::Whole if keys.len() > 1 => {
                let lhs = keys.concat();
                self.host
                    .update(cx, |h, cx| h.call("_shortcut", vec![lhs.into()], cx));
                return;
            }
            _ => {}
        }
        if keys.len() == 1 {
            self.press(lhs, k, window, cx);
            return;
        }
        self.release(keys, k, window, cx);
    }

    /// Held keys that won't go on to a longer mapping, because the next
    /// key doesn't or 'timeoutlen' is up. As in Vim, the longest of their
    /// starts that is a whole mapping runs (`<Space>` of `<Space>` and
    /// `<Space>e`); with none, the first key goes to the panel. The rest
    /// may start a mapping again. `k` is the last key's keystroke.
    fn release(
        &mut self,
        mut keys: Vec<String>,
        k: Option<&gpui::Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if keys.is_empty() {
            return;
        }
        let whole = {
            let mapped = &self.host.read(cx).mapped_keys;
            (1..=keys.len()).rev().find(|&n| {
                let lhs = key_notation(&keys[..n].concat());
                mapped.contains(&lhs)
            })
        };
        let mut rest = keys.split_off(whole.unwrap_or(1));
        let k_first = if rest.is_empty() { k } else { None };
        match whole {
            Some(_) => {
                let lhs = keys.concat();
                self.host
                    .update(cx, |h, cx| h.call("_shortcut", vec![lhs.into()], cx));
            }
            None => self.press(&keys[0], k_first, window, cx),
        }
        let last = rest.pop();
        for key in rest {
            self.press_mapped(&key, None, window, cx);
        }
        if let Some(last) = last {
            self.press_mapped(&last, k, window, cx);
        }
    }

    /// Run the held keys' mapping, or let them go to the panel, after
    /// 'timeoutlen'.
    fn hold_timer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ms) = self.host.read(cx).timeoutlen else {
            return;
        };
        self.held_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(ms))
                .await;
            this.update_in(cx, |this, window, cx| {
                this.held_timer = None;
                let keys = std::mem::take(&mut this.held);
                this.release(keys, None, window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// A key the user mapped to one of the app's docks or panels
    /// (`<Plug>(gpui-toggle-left)`, `<Plug>(gpui-focus-search)`): it runs
    /// from a panel as from the editor. Returns whether `lhs` is one.
    pub(super) fn app_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        if !self.host.read(cx).mapped_keys.contains(&key_notation(lhs)) {
            return false;
        }
        let lhs = lhs.to_string();
        self.host
            .update(cx, |h, cx| h.call("_shortcut", vec![lhs.into()], cx));
        true
    }

    /// A Ctrl or Alt chord the user mapped in Normal mode, which the panel
    /// doesn't use itself (its scrolling and list keys, [`PANEL_CHORDS`];
    /// the keys before it in [`DockView::press`] have had their turn): it
    /// runs in Neovim, as from the editor, so the user's `<C-h>` to
    /// `gui.wincmd("h")` leaves the panel (#375). Returns whether `lhs` is
    /// one.
    pub(super) fn mapped_chord(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        let lhs = key_notation(lhs);
        if PANEL_CHORDS.contains(&lhs.as_str()) || !self.host.read(cx).mapped_chords.contains(&lhs)
        {
            return false;
        }
        self.host
            .update(cx, |h, cx| h.call("_shortcut", vec![lhs.into()], cx));
        true
    }
}

/// The Ctrl chords a panel's lists and scrolling text use in Normal mode,
/// in `key_notation`'s notation: the user's mappings of them don't run
/// from a panel ([`DockView::mapped_chord`]).
pub(super) const PANEL_CHORDS: [&str; 8] = [
    "<C-e>", "<C-y>", "<C-d>", "<C-u>", "<C-f>", "<C-b>", "<C-n>", "<C-p>",
];

/// How keys typed so far go with the user's keys for the app's docks and
/// panels.
#[derive(Debug, PartialEq)]
pub(super) enum ShortcutMatch {
    /// The start of one of them, longer than the keys so far.
    Prefix,
    /// One of them, and the start of none longer.
    Whole,
    None,
}

/// How `keys`, one key each (`<Space>`, `e`), go with `shortcuts`, each a
/// whole mapping's keys in `key_notation`'s notation (`<space>e`). Matching
/// the text is enough: a key is one character or a whole `<...>` name, and
/// `<` alone is `<lt>`, so a key never matches half of a name.
pub(super) fn shortcut_match<'a>(
    keys: &[String],
    shortcuts: impl IntoIterator<Item = &'a String>,
) -> ShortcutMatch {
    let keys: Vec<String> = keys.iter().map(|k| key_notation(k)).collect();
    let mut whole = false;
    for shortcut in shortcuts {
        let mut rest = shortcut.as_str();
        let starts = keys
            .iter()
            .all(|key| match rest.strip_prefix(key.as_str()) {
                Some(after) => {
                    rest = after;
                    true
                }
                None => false,
            });
        if !starts {
            continue;
        }
        if rest.is_empty() {
            whole = true;
        } else {
            return ShortcutMatch::Prefix;
        }
    }
    if whole {
        ShortcutMatch::Whole
    } else {
        ShortcutMatch::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(t: &str, props: Vec<(&str, Value)>, children: Vec<Value>) -> Value {
        let mut m: Vec<(Value, Value)> = vec![("t".into(), t.into())];
        m.extend(props.into_iter().map(|(k, v)| (k.into(), v)));
        if !children.is_empty() {
            m.push(("c".into(), Value::Array(children)));
        }
        Value::Map(m)
    }

    fn handler(id: u64) -> Value {
        Value::Map(vec![("$fn".into(), id.into())])
    }

    fn input(key: &str) -> Value {
        el("input", vec![("key", key.into())], vec![])
    }

    fn toggle(on: bool) -> Value {
        el(
            "button",
            vec![
                ("icon", "regex".into()),
                ("pressed", on.into()),
                ("on_click", handler(1)),
            ],
            vec![],
        )
    }

    fn button() -> Value {
        el(
            "button",
            vec![("label", "Replace all".into()), ("on_click", handler(2))],
            vec![],
        )
    }

    fn places(tree: Value, collapsed: bool) -> Vec<Place> {
        tree_places(&Element::decode(&tree), "w", &|_, _, default| {
            collapsed || default
        })
    }

    fn field(key: &str) -> Place {
        Place::Field(input_name("w", key))
    }

    fn control(path: &str) -> Place {
        Place::Control(path.into())
    }

    #[test]
    fn field_keys() {
        use FieldAction::*;
        for (lhs, want) in [
            ("i", Insert(None)),
            ("<CR>", Insert(None)),
            ("a", Insert(Some(true))),
            ("A", Insert(Some(true))),
            ("I", Insert(Some(false))),
            ("S", ClearInsert),
            ("c", WaitC),
            ("j", Step(true)),
            ("<Down>", Step(true)),
            ("k", Step(false)),
            ("<Up>", Step(false)),
            ("w", Motion),
            ("$", Motion),
            ("g", Motion),
        ] {
            assert_eq!(field_action(lhs, Pending::None), want, "{lhs}");
        }
        assert_eq!(field_action("c", Pending::C), ClearInsert, "cc");
        // `gc` isn't `cc`.
        assert_eq!(field_action("c", Pending::G), WaitC);
        // `c` and a motion changes that text; any other key cancels it.
        for lhs in CHANGE_MOTIONS {
            assert_eq!(field_action(lhs, Pending::C), Change, "c{lhs}");
            // vim_change has a span for every motion field_action takes.
            assert!(crate::textfield::vim_change("ab cd", 1, lhs).is_some());
        }
        for lhs in ["x", "j", "<Tab>", "i", "<Esc>", "R"] {
            assert_eq!(field_action(lhs, Pending::C), Cancel, "c{lhs}");
        }
        // Tab and Shift+Tab go to the next or previous stop, as j and k.
        assert_eq!(field_action("<Tab>", Pending::None), Step(true));
        assert_eq!(field_action("<S-Tab>", Pending::None), Step(false));
    }

    #[test]
    fn row_actions_on_the_rows_and_typed_characters_on_a_field() {
        let field = Stop::Field("w\u{1f}q".into());
        let toggle = Stop::Control("root.0.1".into());
        let entry = Stop::Entry("root.1.0".into());
        let on = |controls, row_actions| KeysOn {
            controls,
            row_actions,
        };
        // On the rows, all of them.
        for lhs in ["x", "R", "<C-s>", "<M-c>"] {
            assert_eq!(keys_on(&Stop::Rows, lhs), on(true, true), "{lhs}");
        }
        // On a field, a typed character is Vim's; chords and function keys
        // still press buttons. Row actions never act there.
        for lhs in ["x", "r", "R", "X", "@", "p", "<lt>"] {
            assert_eq!(keys_on(&field, lhs), on(false, false), "{lhs}");
        }
        for lhs in ["<C-s>", "<M-c>", "<F5>", "<C-l>"] {
            assert_eq!(keys_on(&field, lhs), on(true, false), "{lhs}");
        }
        // On a toggle or an entry, buttons' keys but not row actions.
        for stop in [&toggle, &entry] {
            assert_eq!(keys_on(stop, "R"), on(true, false), "{stop:?}");
            assert_eq!(keys_on(stop, "<C-s>"), on(true, false), "{stop:?}");
        }
    }

    #[test]
    fn stop_keys() {
        use StopAction::*;
        for (lhs, want) in [
            ("<CR>", Activate),
            ("<Space>", Activate),
            ("<Tab>", Step(true)),
            ("<S-Tab>", Step(false)),
            ("j", Step(true)),
            ("<Down>", Step(true)),
            ("k", Step(false)),
            ("<Up>", Step(false)),
            ("<C-d>", Pass),
            ("x", Pass),
        ] {
            assert_eq!(stop_action(lhs), want, "{lhs}");
        }
    }

    #[test]
    fn tab_keys() {
        assert_eq!(tab_step("<Tab>"), Some(true));
        assert_eq!(tab_step("<S-Tab>"), Some(false));
        assert_eq!(tab_step("<C-Tab>"), None);
        assert_eq!(tab_step("j"), None);
    }

    #[test]
    fn the_keyboard_comes_back_after_the_command_line() {
        // `:echo 1<CR>`, or Esc: back to the panel.
        assert!(cmdline_back(false, true, true));
        // `:lua gui.focus_editor()`, `:Search foo`: that move wins.
        assert!(!cmdline_back(true, true, true));
        assert!(!cmdline_back(true, false, true));
        // `:Gpui toggle right` hid the panel: the editor keeps it.
        assert!(!cmdline_back(false, true, false));
        // A click took the keyboard somewhere else meanwhile.
        assert!(!cmdline_back(false, false, true));
    }

    #[test]
    fn next_and_previous_place() {
        let places = [field("q"), control("root.1"), Place::List(7)];
        assert_eq!(
            next_place(&places, &field("q"), true),
            Some(&control("root.1"))
        );
        assert_eq!(
            next_place(&places, &control("root.1"), true),
            Some(&Place::List(7))
        );
        assert_eq!(next_place(&places, &Place::List(7), true), None);
        assert_eq!(
            next_place(&places, &Place::List(7), false),
            Some(&control("root.1"))
        );
        assert_eq!(next_place(&places, &field("q"), false), None);
        // Not a place any more (redrawn without it).
        assert_eq!(next_place(&places, &field("gone"), true), None);
    }

    /// Search's layout: the query and its toggles, the replace field and its
    /// plain button, the filters, a row of plain buttons, then the results.
    #[test]
    fn toggles_are_stops_in_tree_order_and_plain_buttons_are_not() {
        let tree = el(
            "col",
            vec![],
            vec![
                el(
                    "col",
                    vec![],
                    vec![
                        el(
                            "row",
                            vec![],
                            vec![input("query"), toggle(false), toggle(true), toggle(false)],
                        ),
                        el("row", vec![], vec![input("replace"), button()]),
                        input("include"),
                        input("exclude"),
                    ],
                ),
                el("row", vec![], vec![button(), button()]),
                el("tree", vec![("model", 7.into())], vec![]),
            ],
        );
        assert_eq!(
            places(tree, false),
            [
                field("query"),
                control("root.0.0.1"),
                control("root.0.0.2"),
                control("root.0.0.3"),
                field("replace"),
                field("include"),
                field("exclude"),
                Place::List(7),
            ]
        );
    }

    #[test]
    fn checkboxes_and_selects_are_stops_unless_disabled() {
        let choice = Value::Map(vec![("value".into(), "a".into())]);
        let tree = el(
            "col",
            vec![],
            vec![
                el(
                    "checkbox",
                    vec![("label", "On".into()), ("on_change", handler(1))],
                    vec![],
                ),
                el(
                    "checkbox",
                    vec![("on_change", handler(1)), ("disabled", true.into())],
                    vec![],
                ),
                el(
                    "select",
                    vec![
                        ("items", Value::Array(vec![choice])),
                        ("on_change", handler(2)),
                    ],
                    vec![],
                ),
                // No choices, or nothing to call: nothing to do there.
                el("select", vec![("on_change", handler(2))], vec![]),
                el("checkbox", vec![("label", "Off".into())], vec![]),
                el(
                    "button",
                    vec![
                        ("pressed", false.into()),
                        ("on_click", handler(3)),
                        ("disabled", true.into()),
                    ],
                    vec![],
                ),
            ],
        );
        assert_eq!(places(tree, false), [control("root.0"), control("root.2")]);
    }

    /// The Agent panel: entries of the scrolling thread, then the prompt.
    #[test]
    fn a_scrolling_columns_entries_are_stops() {
        let thread = el(
            "col",
            vec![("scroll", true.into())],
            vec![
                el("text", vec![("text", "hi".into())], vec![]),
                el("markdown", vec![("model", 3.into())], vec![]),
                el("divider", vec![], vec![]),
                // Has buttons, but plain ones: still one entry.
                el("row", vec![], vec![button(), button()]),
                el(
                    "section",
                    vec![("title", "Thinking".into()), ("collapsed", true.into())],
                    vec![el("markdown", vec![("model", 4.into())], vec![])],
                ),
                // Has a stop of its own: that, not the entry.
                el("col", vec![], vec![input("inner")]),
            ],
        );
        let tree = el(
            "col",
            vec![],
            vec![el("row", vec![], vec![button()]), thread, input("prompt")],
        );
        let entry = |p: &str| Place::Entry(p.into());
        assert_eq!(
            places(tree, false),
            [
                entry("root.1.0"),
                entry("root.1.1"),
                entry("root.1.3"),
                entry("root.1.4"),
                field("inner"),
                field("prompt"),
            ]
        );
    }

    #[test]
    fn section_actions_and_collapsed_bodies_are_not_stops() {
        let section = el(
            "section",
            vec![
                ("title", "Changes".into()),
                ("actions", Value::Array(vec![toggle(true)])),
            ],
            vec![toggle(false), el("list", vec![("model", 9.into())], vec![])],
        );
        let tree = el("col", vec![], vec![section]);
        assert_eq!(
            places(tree.clone(), false),
            [control("root.0.0"), Place::List(9)]
        );
        assert_eq!(places(tree, true), []);
    }

    #[test]
    fn element_at_finds_what_tree_places_named() {
        let tree = Element::decode(&el(
            "col",
            vec![],
            vec![el("row", vec![], vec![input("q"), toggle(true)])],
        ));
        assert!(matches!(
            element_at(&tree, "root.0.1"),
            Some(Element::Button {
                toggle: true,
                pressed: true,
                ..
            })
        ));
        assert!(matches!(element_at(&tree, "root"), Some(Element::Col(_))));
        assert!(element_at(&tree, "root.0.5").is_none());
        assert!(element_at(&tree, "root.0.1.0").is_none());
        assert!(element_at(&tree, "other.0").is_none());
    }

    #[test]
    fn keys_so_far_against_the_users_shortcuts() {
        // As the host keeps them: keytrans()'s keys, in key_notation's.
        let shortcuts: Vec<String> = ["<Space>e", "<D-b>", "\\tb", "<Space>", "<C-N><C-W>"]
            .map(key_notation)
            .to_vec();
        let m = |keys: &[&str]| {
            let keys: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
            shortcut_match(&keys, &shortcuts)
        };
        // <Space> is a shortcut too, but waits for <Space>e, as in Vim.
        assert_eq!(m(&["<Space>"]), ShortcutMatch::Prefix);
        assert_eq!(m(&["<Space>", "e"]), ShortcutMatch::Whole);
        assert_eq!(m(&["<Space>", "x"]), ShortcutMatch::None);
        assert_eq!(m(&["<D-b>"]), ShortcutMatch::Whole);
        assert_eq!(m(&["\\"]), ShortcutMatch::Prefix);
        assert_eq!(m(&["\\", "t"]), ShortcutMatch::Prefix);
        assert_eq!(m(&["\\", "t", "b"]), ShortcutMatch::Whole);
        assert_eq!(m(&["e"]), ShortcutMatch::None);
        // keytrans() writes <C-N> for the dock's <C-n> (#369).
        assert_eq!(m(&["<C-n>"]), ShortcutMatch::Prefix);
        assert_eq!(m(&["<C-n>", "<C-w>"]), ShortcutMatch::Whole);
        // `<` is `<lt>`, never half of `<Space>`.
        assert_eq!(m(&["<lt>"]), ShortcutMatch::None);
    }
}
