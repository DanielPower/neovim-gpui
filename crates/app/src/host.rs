//! The state behind the frame around the editor: the dock layout, the
//! widgets and status items plugins registered, their highlight groups and
//! data models. Fed by `neovim_gpui.ui` notifications; read by the docks and
//! the status bar.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui::{Context, Font, Pixels, WeakEntity, px};
use gui_model::layout::{Layout, Saved, Side, layout_file};
use gui_model::model::Models;
use gui_model::protocol::{Element, HandlerId, Op, StatusSpec, Style, WidgetSpec, WinTabs};
use rmpv::Value;

use crate::editor::Editor;
use crate::status;
use crate::theme::{Chrome, UiMetrics};

/// The context menu a list's `menu` function made, for the dock that asked.
/// How long a notification without buttons stays, in milliseconds.
const NOTICE_TIMEOUT_MS: u64 = 6000;

pub struct MenuReply {
    pub widget: String,
    pub key: String,
    pub items: Vec<gui_model::protocol::MenuItem>,
}

pub struct WidgetState {
    pub spec: WidgetSpec,
    pub tree: Option<Element>,
}

/// Something the window should do after the host changed.
pub enum HostEvent {
    /// Give a widget keyboard focus, in Normal mode or in one of its text
    /// fields.
    Focus(String, gui_model::protocol::FocusTo),
    /// Give the editor keyboard focus.
    FocusEditor,
    /// The command line a widget opened with `:` closed (`Op::CmdlineDone`).
    CmdlineDone { id: String, moved: bool },
    /// Show a quick pick.
    Picker(gui_model::protocol::PickerSpec),
    /// Open another window, its Neovim started in this folder.
    /// A new window in a folder; `true`: unless one is open there.
    NewWindow(Option<String>, bool),
    /// Pick a folder and open a window there.
    OpenFolder,
    /// Move this window to a folder; `true`: unsaved changes are dealt with.
    SwitchFolder(String, bool),
}

impl gpui::EventEmitter<HostEvent> for Host {}

pub struct Host {
    pub layout: Layout,
    layout_path: Option<PathBuf>,
    /// Tests without an editor: the calls to the Lua runtime, for the test
    /// to make.
    #[cfg(test)]
    pub test_calls: std::cell::RefCell<Vec<(String, Vec<Value>)>>,
    pub widgets: HashMap<String, WidgetState>,
    pub status: HashMap<String, StatusSpec>,
    pub theme: HashMap<String, Style>,
    pub models: Models,
    /// Goes up whenever a widget or its element tree changes, so views can
    /// skip work that depends only on the trees.
    pub trees_changed: u64,
    /// Colours and fonts for the frame, from the editor.
    pub chrome: Chrome,
    /// The UI font, and its size (`ui.text`).
    pub font: Option<Font>,
    pub font_size: Pixels,
    /// The editor's font, for code and data in widgets.
    pub mono: Option<Font>,
    pub mono_size: Pixels,
    /// The family icons are drawn in (see [`crate::elements::glyph`]).
    pub icon_family: Option<gpui::SharedString>,
    /// Sizes for the current zoom and density.
    pub ui: UiMetrics,
    pub line_height: Pixels,
    /// Selected item of each list or tree, by model id.
    pub selection: HashMap<u64, String>,
    /// A status item's right-click menu while it's open: where, its
    /// entries, and its keyboard.
    pub status_menu: Option<(
        gpui::Point<gpui::Pixels>,
        Vec<gui_model::protocol::MenuItem>,
        crate::context_menu::MenuState,
    )>,
    /// Buffer tabs of the windows on screen, and the current window.
    pub tabs: Vec<WinTabs>,
    pub current_win: u64,
    /// Scroll state of each window's strip, so that its active tab can be
    /// brought into view when it changes.
    pub tab_scroll: HashMap<u64, crate::buftabs::TabScroll>,
    /// Names tab pages were given (`t:neovim_gpui_label`), by handle.
    pub tab_labels: HashMap<i64, String>,
    /// What the buffer tabs call each tab page otherwise, by handle.
    pub tab_page_names: HashMap<i64, String>,
    /// Sections the user collapsed or expanded, by widget and title.
    pub collapsed: HashMap<(String, String), bool>,
    /// The colorscheme's terminal colours (`g:terminal_color_0` to 15),
    /// for ANSI colours in logs.
    pub terminal_colors: Vec<Option<u32>>,
    /// Plugins' notifications (`gui.notify`), oldest first.
    pub notices: Vec<gui_model::protocol::Notice>,
    /// Bumped on every notification shown, so a timer only closes the one
    /// it was set for (not one that replaced it).
    notice_seq: u64,
    notice_shown: HashMap<u64, u64>,
    /// The last menu a `menu` function answered with.
    pub menu_reply: Option<MenuReply>,
    /// Keys mapped to the docks' and widgets' commands, by action
    /// (`toggle-left`, `focus-file-tree`): see `Op::Shortcuts`.
    pub shortcuts: HashMap<String, String>,
    /// Every key mapped to them, which a panel runs, in the notation
    /// `input::key_notation` gives: see `Op::Shortcuts`.
    pub mapped_keys: Vec<String>,
    /// Every Ctrl or Alt chord with a Normal-mode mapping, as
    /// `input::key_notation` gives: see `Op::Shortcuts`.
    pub mapped_chords: HashSet<String>,
    /// 'timeoutlen', or `None` with 'notimeout': see `Op::Shortcuts`.
    pub timeoutlen: Option<u64>,
    editor: WeakEntity<Editor>,
    /// Widgets last reported visible to Lua.
    visible: HashSet<String>,
    /// How many times Neovim has attached: a dock that reported focus
    /// before the last attach reports it again (see [`Host::attached`]).
    pub attaches: u64,
    /// How many times each widget has been reported hidden: Lua runs
    /// `on_blur` when a widget with the keyboard is hidden, so a dock that
    /// reported focus in it before reports it again (#336).
    pub hides: HashMap<String, u64>,
}

impl Host {
    pub fn new(editor: WeakEntity<Editor>, chrome: Chrome) -> Self {
        Self::with_layout_file(editor, chrome, layout_file())
    }

    /// A host that keeps its layout in `layout_path` (`None`: nowhere, for
    /// tests).
    pub fn with_layout_file(
        editor: WeakEntity<Editor>,
        chrome: Chrome,
        layout_path: Option<PathBuf>,
    ) -> Self {
        let saved = layout_path.as_deref().map(Saved::load).unwrap_or_default();
        let mut layout = Layout::new(saved);
        for id in status::BUILTIN {
            layout.register_status(id);
        }
        Host {
            layout,
            layout_path,
            widgets: HashMap::new(),
            status: HashMap::new(),
            theme: HashMap::new(),
            trees_changed: 0,
            models: Models::default(),
            chrome,
            font: None,
            font_size: px(crate::theme::UI_TEXT),
            mono: None,
            mono_size: px(14.),
            icon_family: None,
            ui: UiMetrics::default(),
            line_height: px(17.),
            selection: HashMap::new(),
            status_menu: None,
            collapsed: HashMap::new(),
            menu_reply: None,
            shortcuts: HashMap::new(),
            mapped_keys: Vec::new(),
            mapped_chords: HashSet::new(),
            timeoutlen: Some(1000),
            notices: Vec::new(),
            notice_seq: 0,
            notice_shown: HashMap::new(),
            terminal_colors: Vec::new(),
            tabs: Vec::new(),
            current_win: 0,
            tab_scroll: HashMap::new(),
            tab_labels: HashMap::new(),
            tab_page_names: HashMap::new(),
            editor,
            visible: HashSet::new(),
            attaches: 0,
            hides: HashMap::new(),
            #[cfg(test)]
            test_calls: Default::default(),
        }
    }

    pub fn editor(&self) -> Option<gpui::Entity<Editor>> {
        self.editor.upgrade()
    }

    /// Call a function of the Lua runtime (`_event`, `_visible`, ...).
    pub fn call(&self, function: &str, args: Vec<Value>, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.upgrade() {
            editor.read(cx).call_runtime(function, args);
        } else {
            #[cfg(test)]
            self.test_calls
                .borrow_mut()
                .push((function.to_string(), args));
        }
    }

    /// Show a short warning from the app in Neovim's messages, as
    /// "<source>: <text>" (`require("neovim_gpui").message`). `source` is
    /// the panel's title, or `None` for the app itself ("neovim-gpui").
    pub fn message(&self, source: Option<&str>, text: &str, cx: &mut Context<Self>) {
        let source = source.map_or(Value::Nil, Value::from);
        self.call("_message", vec![source, text.into()], cx);
    }

    /// A widget's title as its tab shows it, for messages from its panel;
    /// `None` when it has none.
    pub fn widget_title(&self, widget: &str) -> Option<String> {
        let w = self.widgets.get(widget)?;
        let title = gui_model::protocol::spans_text(&w.spec.title);
        (!title.trim().is_empty()).then_some(title)
    }

    /// Tell Lua a handler fired.
    pub fn fire(&self, handler: HandlerId, args: Value, cx: &mut Context<Self>) {
        self.call("_event", vec![handler.into(), args], cx);
    }

    /// Select an item of a list or tree, telling Lua (`model:selected()`)
    /// if that changed it. Returns whether it did.
    pub fn select(&mut self, model: u64, key: String, cx: &mut Context<Self>) -> bool {
        if self.selection.get(&model) == Some(&key) {
            return false;
        }
        self.call("_selected", vec![model.into(), key.as_str().into()], cx);
        self.selection.insert(model, key);
        true
    }

    pub fn style(&self, hl: Option<&str>) -> Option<&Style> {
        self.theme.get(hl?)
    }

    /// Forget everything the last Neovim told us (widgets, status items,
    /// models, tabs, notifications), keeping the layout: after `:restart`,
    /// the new Neovim's config gives it again, and its plugins register
    /// their widgets again.
    pub fn reset_session(&mut self, cx: &mut Context<Self>) {
        for id in self.widgets.keys() {
            self.layout.unregister_widget(id);
        }
        for id in self.status.keys() {
            self.layout.unregister_status(id);
        }
        self.widgets.clear();
        self.status.clear();
        self.theme.clear();
        self.models = Models::default();
        self.selection.clear();
        self.status_menu = None;
        self.menu_reply = None;
        self.notices.clear();
        self.notice_shown.clear();
        self.tabs.clear();
        self.current_win = 0;
        self.tab_scroll.clear();
        self.tab_labels.clear();
        self.tab_page_names.clear();
        self.visible.clear();
        cx.notify();
    }

    /// Neovim attached, its Lua set up: Lua takes a window that attaches
    /// to have no widget shown or focused yet (#313), even when it's the
    /// Neovim a failed `:connect` went back to, whose widgets the docks
    /// still show. Tell it again what is shown, and have the docks tell it
    /// again which widget has the keyboard.
    pub fn attached(&mut self, cx: &mut Context<Self>) {
        self.attaches += 1;
        self.visible.clear();
        self.report_visibility(cx);
        cx.notify();
    }

    pub fn apply_ops(&mut self, ops: &[Value], cx: &mut Context<Self>) {
        let mut layout_changed = false;
        for raw in ops {
            let Some(op) = Op::decode(raw) else {
                log::warn!("ignoring a malformed ui op: {raw}");
                continue;
            };
            match op {
                Op::Theme(groups) => self.theme.extend(groups),
                Op::TerminalColors(colors) => self.terminal_colors = colors,
                Op::Widget(spec) => {
                    self.trees_changed += 1;
                    self.layout.register_widget(&spec.id);
                    let id = spec.id.clone();
                    let tree = self.widgets.remove(&id).and_then(|w| w.tree);
                    self.widgets.insert(id, WidgetState { spec, tree });
                    layout_changed = true;
                }
                Op::Unwidget(id) => {
                    self.trees_changed += 1;
                    self.widgets.remove(&id);
                    self.layout.unregister_widget(&id);
                    self.visible.remove(&id);
                    layout_changed = true;
                }
                Op::Tree {
                    id,
                    tree,
                    generation,
                } => {
                    self.trees_changed += 1;
                    if let Some(w) = self.widgets.get_mut(&id) {
                        w.tree = Some(tree);
                    }
                    // Events from here on name this tree's handlers, so
                    // Lua can let go of older ones.
                    if let Some(generation) = generation {
                        self.call("_applied", vec![id.into(), generation.into()], cx);
                    }
                }
                Op::Show(id) => {
                    self.layout.activate(&id);
                    layout_changed = true;
                }
                Op::Hide(id) => {
                    if let Some(side) = self.layout.side_of(&id)
                        && self.layout.active(side) == Some(id.as_str())
                        && self.layout.visible(side)
                    {
                        self.layout.set_open(side, false);
                        layout_changed = true;
                    }
                }
                Op::Focus { id, to } => {
                    self.layout.activate(&id);
                    layout_changed = true;
                    cx.emit(HostEvent::Focus(id, to));
                }
                Op::Tabs {
                    current,
                    wins,
                    labels,
                    names,
                } => {
                    self.current_win = current;
                    // Bring a strip's active tab into view when it changes
                    // (`:bnext`, a newly opened file at the end of a long
                    // strip), but leave the strip where the user scrolled
                    // it otherwise.
                    let mut scroll = HashMap::new();
                    for w in &wins {
                        let handle = self.tab_scroll.remove(&w.win).unwrap_or_default();
                        let before = self.tabs.iter().find(|t| t.win == w.win).map(|t| t.active);
                        if before != Some(w.active)
                            && let Some(ix) = w.tabs.iter().position(|t| t.buf == w.active)
                        {
                            handle.reveal(ix);
                        }
                        scroll.insert(w.win, handle);
                    }
                    self.tab_scroll = scroll;
                    self.tabs = wins;
                    self.tab_labels = labels;
                    self.tab_page_names = names;
                }
                Op::FocusEditor => cx.emit(HostEvent::FocusEditor),
                Op::CmdlineDone { id, moved } => cx.emit(HostEvent::CmdlineDone { id, moved }),
                Op::Wincmd { dir, widget } => {
                    let from = match widget {
                        // A Neovim window a widget shows: the dock showing it.
                        Some(id) => Side::ALL.into_iter().find(|&s| {
                            self.layout.visible(s) && self.layout.active(s) == Some(id.as_str())
                        }),
                        None => None,
                    };
                    self.wincmd(from, &dir, cx);
                }
                Op::FocusDock(side) => {
                    if self.layout.has_widgets(side) {
                        self.layout.set_open(side, true);
                        layout_changed = true;
                        if let Some(id) = self.layout.active(side).map(str::to_string) {
                            self.call("_focus", vec![id.into()], cx);
                        }
                    }
                }
                Op::Shortcuts {
                    keys,
                    mapped,
                    chords,
                    timeoutlen,
                } => {
                    self.shortcuts = keys;
                    self.mapped_keys = mapped
                        .iter()
                        .map(|k| crate::input::key_notation(k))
                        .collect();
                    self.mapped_chords = chords
                        .iter()
                        .map(|k| crate::input::key_notation(k))
                        .collect();
                    self.timeoutlen = timeoutlen;
                }
                Op::Picker(spec) => cx.emit(HostEvent::Picker(spec)),
                Op::NewWindow { cwd, reuse } => cx.emit(HostEvent::NewWindow(cwd, reuse)),
                Op::OpenFolder => cx.emit(HostEvent::OpenFolder),
                Op::ForgetRecentFolder(path) => crate::recent::forget(&path, cx),
                Op::SwitchFolder { cwd, confirmed } => {
                    cx.emit(HostEvent::SwitchFolder(cwd, confirmed))
                }
                Op::Status(spec) => {
                    self.layout.register_status(&spec.id);
                    self.status.insert(spec.id.clone(), spec);
                }
                Op::Unstatus(id) => {
                    self.status.remove(&id);
                    self.layout.unregister_status(&id);
                }
                Op::Dock { action, side } => {
                    match action.as_str() {
                        "toggle" => {
                            self.layout.toggle(side);
                        }
                        "open" => self.layout.set_open(side, true),
                        "close" => self.layout.set_open(side, false),
                        other => log::warn!("unknown dock action {other:?}"),
                    }
                    layout_changed = true;
                }
                Op::Layout(composition) => {
                    self.layout.set_composition(composition);
                    layout_changed = true;
                }
                Op::Model(op) => {
                    let model = op.model;
                    let effects = self.models.apply(op);
                    for key in effects.load {
                        self.call("_load", vec![model.into(), key.into()], cx);
                    }
                    for (key, expanded) in effects.expanded {
                        self.call(
                            "_expanded",
                            vec![model.into(), key.into(), expanded.into(), "reveal".into()],
                            cx,
                        );
                    }
                    if let Some(key) = effects.reveal {
                        self.select(model, key, cx);
                    }
                }
                Op::Notify(notice) => self.notify(notice, cx),
                Op::Unnotify(id) => self.close_notice(id, cx),
                Op::Menu { widget, key, items } => {
                    self.menu_reply = Some(MenuReply { widget, key, items });
                }
                Op::Unknown(name) => log::debug!("ignoring ui op {name:?}"),
            }
        }
        if layout_changed {
            self.layout_changed(cx);
        } else {
            cx.notify();
        }
    }

    /// Show a plugin's notification. One without buttons goes after a few
    /// seconds; one with buttons stays until it's answered or closed, unless
    /// it gave a timeout.
    fn notify(&mut self, notice: gui_model::protocol::Notice, cx: &mut Context<Self>) {
        let id = notice.id;
        let timeout = notice
            .timeout
            .or_else(|| notice.actions.is_empty().then_some(NOTICE_TIMEOUT_MS));
        match self.notices.iter_mut().find(|n| n.id == id) {
            Some(old) => *old = notice,
            None => self.notices.push(notice),
        }
        self.notice_seq += 1;
        let seq = self.notice_seq;
        self.notice_shown.insert(id, seq);
        if let Some(ms) = timeout.filter(|&ms| ms > 0) {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(ms))
                    .await;
                this.update(cx, |h, cx| {
                    if h.notice_shown.get(&id) == Some(&seq) {
                        h.close_notice(id, cx)
                    }
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Take a notification down, and tell Lua so it can let go of its
    /// handlers.
    pub fn close_notice(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.notices.len();
        self.notices.retain(|n| n.id != id);
        self.notice_shown.remove(&id);
        if self.notices.len() != before {
            self.call("_unnotify", vec![id.into()], cx);
            cx.notify();
        }
    }

    /// Save the layout, tell Lua which widgets are showing, and redraw.
    pub fn layout_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = &self.layout_path
            && let Err(err) = self.layout.saved.save(path)
        {
            log::warn!("could not save the layout to {}: {err}", path.display());
        }
        self.report_visibility(cx);
        cx.notify();
    }

    /// The widgets whose tab is in view: the active one of each dock that's
    /// drawn. An open dock the window has no room for isn't (#337).
    fn shown(&self) -> HashSet<String> {
        Side::ALL
            .into_iter()
            .filter(|&side| self.layout.drawn(side))
            .filter_map(|side| self.layout.active(side).map(str::to_string))
            .collect()
    }

    /// Whether the widgets in view changed since Lua last heard: the window
    /// was resized and squeezed a dock out, or made room for it again.
    pub fn visibility_changed(&self) -> bool {
        self.shown() != self.visible
    }

    /// `on_show` / `on_hide` for widgets whose tab came into or out of view.
    pub fn report_visibility(&mut self, cx: &mut Context<Self>) {
        let now = self.shown();
        let shown: Vec<String> = now.difference(&self.visible).cloned().collect();
        let hidden: Vec<String> = self.visible.difference(&now).cloned().collect();
        for id in hidden {
            *self.hides.entry(id.clone()).or_default() += 1;
            self.call("_visible", vec![id.into(), false.into()], cx);
        }
        for id in shown {
            self.call("_visible", vec![id.into(), true.into()], cx);
        }
        self.visible = now;
    }

    pub fn toggle_dock(&mut self, side: Side, cx: &mut Context<Self>) {
        self.layout.toggle(side);
        self.layout_changed(cx);
    }

    /// `<C-w>` and a direction, from the editor (`from` is `None`, and
    /// Neovim has no window that way) or from a dock: move the keyboard to
    /// the dock that way, or back to the editor. `c` and `q` close the dock.
    /// The docks sit left and right of the editor, and the bottom dock
    /// under it, between them.
    pub fn wincmd(&mut self, from: Option<Side>, dir: &str, cx: &mut Context<Self>) {
        let dir = wincmd_dir(dir);
        let to = match (from, dir) {
            (None, "h") => Some(Side::Left),
            (None, "l") => Some(Side::Right),
            (None, "j") => Some(Side::Bottom),
            (None, _) => return,
            (Some(Side::Bottom), "h") => Some(Side::Left),
            (Some(Side::Bottom), "l") => Some(Side::Right),
            (Some(Side::Left), "l")
            | (Some(Side::Right), "h")
            | (Some(Side::Bottom), "k")
            | (Some(_), "w" | "W" | "p" | "t" | "b") => None,
            (Some(side), "c" | "q") => {
                self.layout.set_open(side, false);
                self.layout_changed(cx);
                None
            }
            (Some(_), _) => return,
        };
        match to {
            Some(side) => {
                if self.layout.visible(side)
                    && let Some(id) = self.layout.active(side).map(str::to_string)
                {
                    self.call("_focus", vec![id.into()], cx);
                }
            }
            None => self.call("_to_editor", vec![], cx),
        }
    }

    /// Select a widget's tab in one dock (a widget may be in two).
    pub fn activate_in(&mut self, side: Side, id: &str, cx: &mut Context<Self>) {
        self.layout.activate_in(side, id);
        self.layout_changed(cx);
    }

    /// Update the frame's colours, fonts and sizes from the editor,
    /// redrawing only if they changed.
    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        let same = self.font.as_ref() == Some(&appearance.font)
            && self.mono.as_ref() == Some(&appearance.mono)
            && self.mono_size == appearance.mono_size
            && self.icon_family == appearance.icon_family
            && self.ui == appearance.ui
            && self.line_height == appearance.line_height
            && self.chrome == appearance.chrome;
        if !same {
            self.chrome = appearance.chrome;
            self.font = Some(appearance.font);
            self.mono = Some(appearance.mono);
            self.mono_size = appearance.mono_size;
            self.icon_family = appearance.icon_family;
            self.font_size = appearance.ui.text;
            self.ui = appearance.ui;
            self.line_height = appearance.line_height;
            cx.notify();
        }
    }
}

/// How the frame looks: see [`Host::set_appearance`].
pub struct Appearance {
    pub chrome: Chrome,
    /// The UI font.
    pub font: Font,
    /// The editor's font, for code and data.
    pub mono: Font,
    pub mono_size: Pixels,
    /// The icon font's family, when there is one.
    pub icon_family: Option<gpui::SharedString>,
    pub ui: UiMetrics,
    /// The editor's cell height.
    pub line_height: Pixels,
}

/// A `<C-w>` command's letter, from any of its spellings: `<C-h>` and
/// `<Left>` are `h`, `<C-w>` is `w`.
fn wincmd_dir(lhs: &str) -> &str {
    match lhs {
        "<C-h>" | "<Left>" | "<BS>" => "h",
        "<C-j>" | "<Down>" => "j",
        "<C-k>" | "<Up>" => "k",
        "<C-l>" | "<Right>" => "l",
        "<C-w>" => "w",
        "<C-p>" => "p",
        "<C-c>" => "c",
        "<C-q>" => "q",
        "<C-t>" => "t",
        "<C-b>" => "b",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext, WeakEntity};
    use gui_model::layout::{Composition, Side};
    use rmpv::Value;

    use super::Host;

    /// The `_visible` calls the host made since the last look, as
    /// (widget, visible).
    fn visible_calls(host: &gpui::Entity<Host>, cx: &mut TestAppContext) -> Vec<(String, bool)> {
        cx.read(|cx| std::mem::take(&mut *host.read(cx).test_calls.borrow_mut()))
            .into_iter()
            .filter(|(f, _)| f == "_visible")
            .map(|(_, args)| {
                (
                    args[0].as_str().unwrap().to_string(),
                    args[1] == Value::from(true),
                )
            })
            .collect()
    }

    // #337: a dock that's open but squeezed out of a narrow window isn't
    // drawn, so its widget isn't visible (no on_show), and `:Panel toggle`
    // shows it instead of closing it unseen.
    #[gpui::test]
    fn a_squeezed_out_dock_is_not_visible(cx: &mut TestAppContext) {
        let host = cx.new(|_| {
            let chrome = crate::theme::Chrome::from_ui(&nvim_ui::ui::UiState::new());
            Host::with_layout_file(WeakEntity::new_invalid(), chrome, None)
        });
        cx.update(|cx| {
            host.update(cx, |h, cx| {
                h.layout.set_composition(Composition {
                    docks: [vec!["a".into()], vec!["b".into()], Vec::new()],
                    ..Default::default()
                });
                h.layout.register_widget("a");
                h.layout.register_widget("b");
                // A window with room for one side dock: the one opened
                // last, the right.
                h.layout.fit(500., 400., (300., 200.), 5.);
                h.layout.set_open(Side::Left, true);
                h.layout.set_open(Side::Right, true);
                h.layout_changed(cx);
            })
        });
        assert_eq!(visible_calls(&host, cx), [("b".to_string(), true)]);
        // The window grows: the left one comes in.
        cx.update(|cx| {
            host.update(cx, |h, cx| {
                h.layout.fit(1280., 800., (300., 200.), 5.);
                assert!(h.visibility_changed());
                h.report_visibility(cx);
                assert!(!h.visibility_changed());
            })
        });
        assert_eq!(visible_calls(&host, cx), [("a".to_string(), true)]);
        // And shrinks again: it goes.
        cx.update(|cx| {
            host.update(cx, |h, cx| {
                h.layout.fit(500., 400., (300., 200.), 5.);
                h.report_visibility(cx);
            })
        });
        assert_eq!(visible_calls(&host, cx), [("a".to_string(), false)]);
        // Showing it (as `:Panel toggle` does for a widget that isn't
        // visible) brings it in, and the right one makes way.
        let show = Value::Map(vec![
            ("op".into(), "show".into()),
            ("id".into(), "a".into()),
        ]);
        cx.update(|cx| host.update(cx, |h, cx| h.apply_ops(&[show], cx)));
        let mut calls = visible_calls(&host, cx);
        calls.sort();
        assert_eq!(calls, [("a".to_string(), true), ("b".to_string(), false)]);
    }
}
