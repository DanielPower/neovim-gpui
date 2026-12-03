//! A window: the editor in the middle, docks on the left, right and bottom,
//! and the status bar along the bottom edge.
//!
//! Neovim owns everything inside the editor. The window owns the frame around
//! it: which docks show and how big they are, which widgets go where, and the
//! order of status bar items (see [`crate::host`]).

use gpui::{
    AnyElement, App, Bounds, Context, DispatchPhase, DragMoveEvent, Entity, FontWeight,
    HighlightStyle, MouseButton, MouseUpEvent, Pixels, Point, SharedString, StyleRefinement,
    StyledText, Window, WindowHandle, canvas, div, prelude::*, px, relative,
};
use gui_model::layout::{Align, Bar, MIN_DOCK_SIZE, Side};
use gui_model::protocol::StatusSpec;
use nvim_ui::SpawnConfig;
use nvim_ui::redraw::StyledChunk;
use nvim_ui::ui::UiState;
use rmpv::Value;

use crate::buftabs::{self, DraggedBufTab, DropAction, DropTarget};
use crate::context_menu::{self, ContextMenu, MenuState};
use crate::dock::{DockEvent, DockView};
use crate::editor::{Editor, EditorEvent, Prestart};
use crate::elements::color;
use crate::host::{Host, HostEvent};
use crate::menu;
use crate::picker::{PickerEvent, PickerView};
use crate::status;
use crate::theme::Chrome;
use crate::windows;

/// The status bar's height: the design's, or taller if the editor's font
/// needs it (the ruler and search count are in it).
/// The title bar's height.
fn title_height(metrics: &crate::theme::UiMetrics) -> Pixels {
    metrics.tab_bar - px(4.)
}

fn status_height(editor: &Editor) -> Pixels {
    editor
        .ui_metrics()
        .status
        .max(editor.cell_height() + px(4.))
}
/// The width of the grab area of a dock's edge.
const SPLITTER: Pixels = px(5.);
/// The editor's minimum size in cells: docks shrink, then hide, before the
/// editor gets smaller than this.
const MIN_EDITOR_COLUMNS: f32 = 32.;
const MIN_EDITOR_ROWS: f32 = 8.;

/// The value carried while a dock edge is dragged.
#[derive(Clone, Copy)]
struct DraggedEdge(Side);

/// Drawn under the pointer while dragging a dock edge: nothing.
struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Where a dragged buffer tab would go if dropped now.
#[derive(Clone)]
enum TabDestination {
    /// Over this window: its own drop targets take it.
    Here,
    /// Over another window, onto one of its drop targets.
    Window(WindowHandle<Workspace>, DropAction),
    /// Over another window, but nowhere a tab can go.
    Nowhere,
    /// Outside every window: a new window, at this screen point.
    NewWindow(Point<Pixels>),
}

struct TabDrag {
    tab: DraggedBufTab,
    to: TabDestination,
}

pub struct Workspace {
    editor: Entity<Editor>,
    host: Entity<Host>,
    docks: [Entity<DockView>; 3],
    /// The dock whose edge is being dragged; its new size is saved when the
    /// drag ends.
    resizing: Option<Side>,
    /// The dock (by index) that had focus when Neovim asked a question;
    /// it gets focus back once answered.
    answering_for: Option<usize>,
    /// A tab exported from another window, to open once Neovim is up.
    pending_import: Option<Value>,
    /// A buffer tab of this window being dragged.
    tab_drag: Option<TabDrag>,
    /// The other window showing where our dragged tab would land.
    hinted: Option<WindowHandle<Workspace>>,
    /// Where a tab dragged from another window would land in this one.
    remote_hint: Option<DropTarget>,
    /// The quick pick showing, and what had focus before it.
    picker: Option<(
        Entity<PickerView>,
        Option<gpui::FocusHandle>,
        gpui::Subscription,
    )>,
    /// A buffer tab's right-click menu, and the focus it takes so the
    /// keyboard can work it.
    tab_menu: Option<TabMenu>,
    tab_menu_focus: gpui::FocusHandle,
    /// The focus a status item's menu takes, for the keyboard.
    status_menu_focus: gpui::FocusHandle,
    /// This workspace, for status items' handlers.
    weak: gpui::WeakEntity<Workspace>,
    _subscriptions: Vec<gpui::Subscription>,
}

/// A buffer tab's right-click menu, open at `position`, or with `list`,
/// the list of window `win`'s tabs.
#[derive(Clone)]
struct TabMenu {
    buf: u64,
    win: u64,
    position: Point<Pixels>,
    keyboard: MenuState,
    list: bool,
}

/// An entry of a tab menu: the `_tab` action it runs on `buf`.
struct TabMenuEntry {
    label: SharedString,
    hint: Option<SharedString>,
    action: &'static str,
    buf: u64,
    checked: bool,
}

/// The entries of a buffer tab's menu: a label and the `_tab` action it
/// runs, `None` for a separator.
const TAB_MENU: &[Option<(&str, &str)>] = &[
    Some(("Close", "close")),
    Some(("Close others", "close_others")),
    Some(("Close to the right", "close_right")),
    Some(("Close saved", "close_saved")),
    None,
    Some(("Split right", "split_right")),
    Some(("Split down", "split_down")),
    None,
    Some(("Copy path", "copy_path")),
    Some(("Copy relative path", "copy_relative_path")),
    Some(("Reveal in file tree", "reveal")),
];

impl Workspace {
    /// Before layout runs, how much room the window's frame takes from
    /// the grid, so the first grid is the right size: the client-side
    /// decorations, the title bar and the band of buffer tabs above
    /// Neovim's window. The status bar and docks are opt-in, and only show
    /// once the user's config has set the layout. `decorations` is `None`
    /// before the window opens (see [`crate::titlebar::frame_inset`]).
    pub fn reserved(decorations: Option<gpui::Decorations>) -> gpui::Size<Pixels> {
        let ui = crate::theme::UiMetrics::default();
        let frame = crate::titlebar::frame_inset(decorations);
        gpui::size(frame.width, frame.height + title_height(&ui) + ui.tab_bar)
    }

    /// `prestart` is the window's Neovim if it was started before the
    /// window opened (see [`Prestart`]).
    pub fn new(
        config: SpawnConfig,
        import: Option<Value>,
        prestart: Option<Prestart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            Editor::new(
                config,
                Self::reserved(Some(window.window_decorations())),
                prestart,
                window,
                cx,
            )
        });
        let chrome = Chrome::from_ui(editor.read(cx).ui());
        let host = cx.new(|_| Host::new(editor.downgrade(), chrome));
        let docks =
            Side::ALL.map(|side| cx.new(|cx| DockView::new(side, host.clone(), window, cx)));
        let mut subscriptions = vec![
            cx.subscribe_in(&editor, window, Self::on_editor_event),
            cx.subscribe_in(&host, window, Self::on_host_event),
            // The status bar and dock colours follow the editor's state.
            cx.observe_in(&editor, window, |this, editor, window, cx| {
                let e = editor.read(cx);
                let chrome = Chrome::from_ui(e.ui());
                let appearance = crate::host::Appearance {
                    chrome,
                    font: e.ui_font(),
                    mono: e.mono_font(),
                    mono_size: e.mono_font_size(),
                    icon_family: e.icon_family(),
                    ui: e.ui_metrics(),
                    line_height: e.cell_height(),
                };
                // Neovim wants an answer (a plugin's vim.ui.input(), a
                // confirm(), "Press any key"): typing goes to it, even if a
                // dock has focus.
                let ui = e.ui();
                let asking = !ui.cmdlines.is_empty() || ui.messages.iter().any(|m| m.is_confirm());
                let focused_dock = (0..3).find(|&i| {
                    this.docks[i]
                        .read(cx)
                        .focus_handle
                        .contains_focused(window, cx)
                });
                let editor_focused = e.focus_handle().is_focused(window);
                this.host
                    .update(cx, |h, cx| h.set_appearance(appearance, cx));
                if asking && let Some(i) = focused_dock {
                    this.answering_for = Some(i);
                    this.focus_editor(window, cx);
                } else if !asking && let Some(i) = this.answering_for.take() {
                    // Answered: back to the widget that asked.
                    if editor_focused {
                        let handle = this.docks[i].read(cx).focus_handle.clone();
                        handle.focus(window, cx);
                    }
                }
                cx.notify();
            }),
            cx.observe(&host, |_, _, cx| cx.notify()),
        ];
        for dock in &docks {
            subscriptions.push(cx.subscribe_in(dock, window, |this, _, event, window, cx| {
                match event {
                    DockEvent::FocusEditor => this.focus_editor(window, cx),
                }
            }));
        }
        Workspace {
            editor,
            host,
            docks,
            resizing: None,
            answering_for: None,
            pending_import: import,
            tab_drag: None,
            hinted: None,
            remote_hint: None,
            picker: None,
            tab_menu: None,
            tab_menu_focus: cx.focus_handle(),
            status_menu_focus: cx.focus_handle(),
            weak: cx.entity().downgrade(),
            _subscriptions: subscriptions,
        }
    }

    fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.editor.read(cx).focus_handle();
        handle.focus(window, cx);
    }

    /// Where the keyboard goes back to when a menu that takes it (`own`)
    /// closes: where it was as the menu opened, or for a menu opened over
    /// another of its kind, where it was before that one (`prev`).
    fn menu_return(
        own: &gpui::FocusHandle,
        prev: Option<gpui::FocusHandle>,
        window: &Window,
        cx: &App,
    ) -> Option<gpui::FocusHandle> {
        match window.focused(cx) {
            Some(f) if &f == own => prev,
            focused => focused,
        }
    }

    /// A menu that took the keyboard (`own`) closed: give it back to where
    /// it was when the menu opened (the editor, if nowhere), and send it
    /// `pass`, the key that closed the menu, if any.
    fn menu_closed(
        &mut self,
        own: &gpui::FocusHandle,
        return_to: Option<gpui::FocusHandle>,
        pass: Option<gpui::Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if own.is_focused(window) {
            match return_to {
                Some(to) => to.focus(window, cx),
                None => self.focus_editor(window, cx),
            }
        }
        if let Some(k) = pass {
            // Once this update is over, as the key may come back here.
            window.defer(cx, move |window, cx| {
                window.dispatch_keystroke(k, cx);
            });
        }
        cx.notify();
    }

    /// Open a buffer tab's right-click menu at `position`.
    pub fn open_tab_menu(
        &mut self,
        buf: u64,
        win: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.tab_menu.take().map(|m| m.keyboard);
        self.show_tab_menu(
            TabMenu {
                buf,
                win,
                position,
                keyboard: MenuState::new(None),
                list: false,
            },
            prev,
            window,
            cx,
        );
    }

    /// Open the list of a window's tabs (from its strip's overflow button)
    /// at `position`, with the keyboard on the active one.
    pub fn open_tab_list(
        &mut self,
        win: u64,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.tab_menu.take().map(|m| m.keyboard);
        let mut menu = TabMenu {
            buf: 0,
            win,
            position,
            keyboard: MenuState::new(None),
            list: true,
        };
        let active = self
            .host
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.win == win)
            .map(|t| t.active);
        self.tab_menu = Some(menu.clone());
        // From the top, with the keyboard's entry (the active tab) in view.
        menu.keyboard = MenuState::new(
            self.tab_menu_entries(cx)
                .iter()
                .position(|e| e.as_ref().is_some_and(|e| Some(e.buf) == active)),
        );
        self.show_tab_menu(menu, prev, window, cx);
    }

    fn show_tab_menu(
        &mut self,
        mut menu: TabMenu,
        prev: Option<MenuState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = prev.and_then(|p| p.return_to);
        menu.keyboard.return_to = Self::menu_return(&self.tab_menu_focus, prev, window, cx);
        self.tab_menu = Some(menu);
        self.tab_menu_focus.focus(window, cx);
        cx.notify();
    }

    /// The open tab menu's entries. A tab's menu leaves out what can't
    /// apply (no path to copy without a file, no reveal without the file
    /// tree); the list has one entry per tab of the window.
    fn tab_menu_entries(&self, cx: &App) -> Vec<Option<TabMenuEntry>> {
        let Some(menu) = &self.tab_menu else {
            return Vec::new();
        };
        let host = self.host.read(cx);
        let Some(tabs) = host.tabs.iter().find(|t| t.win == menu.win) else {
            return Vec::new();
        };
        if menu.list {
            return tabs
                .tabs
                .iter()
                .map(|t| {
                    Some(TabMenuEntry {
                        label: t.name.clone().into(),
                        hint: t.desc.clone().map(Into::into),
                        action: "select",
                        buf: t.buf,
                        checked: t.buf == tabs.active,
                    })
                })
                .collect();
        }
        let file = tabs
            .tabs
            .iter()
            .find(|t| t.buf == menu.buf)
            .and_then(|t| t.tooltip.as_deref())
            .is_some_and(|p| !p.is_empty());
        let tree = host.widgets.contains_key("file-tree");
        let mut out: Vec<Option<TabMenuEntry>> = Vec::new();
        for entry in TAB_MENU {
            match entry {
                Some((_, "copy_path" | "copy_relative_path")) if !file => {}
                Some((_, "reveal")) if !(file && tree) => {}
                // No separator first, last or twice.
                None if out.last().is_none_or(Option::is_none) => {}
                None => out.push(None),
                Some((label, action)) => out.push(Some(TabMenuEntry {
                    label: SharedString::new_static(label),
                    hint: None,
                    action,
                    buf: menu.buf,
                    checked: false,
                })),
            }
        }
        if out.last().is_some_and(Option::is_none) {
            out.pop();
        }
        out
    }

    /// Close the tab menu, sending `pass` on to where the keyboard goes.
    fn close_tab_menu(
        &mut self,
        pass: Option<gpui::Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let return_to = self.tab_menu.take().and_then(|m| m.keyboard.return_to);
        let own = self.tab_menu_focus.clone();
        self.menu_closed(&own, return_to, pass, window, cx);
    }

    fn run_tab_menu(
        &mut self,
        action: &str,
        buf: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = &self.tab_menu {
            let win = menu.win;
            self.host.update(cx, |h, cx| {
                h.call("_tab", vec![action.into(), buf.into(), win.into()], cx)
            });
        }
        self.close_tab_menu(None, window, cx);
    }

    /// Keys while the tab menu is open (see [`context_menu`]).
    fn tab_menu_key(
        &mut self,
        e: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = self.tab_menu_entries(cx);
        let selectable: Vec<bool> = entries.iter().map(Option::is_some).collect();
        let Some(menu) = self.tab_menu.as_mut() else {
            return;
        };
        cx.stop_propagation();
        let Some(lhs) = context_menu::lhs(&e.keystroke) else {
            return;
        };
        match menu.keyboard.key(&selectable, &lhs) {
            context_menu::Action::Pick(i) => {
                if let Some(Some(entry)) = entries.get(i) {
                    self.run_tab_menu(entry.action, entry.buf, window, cx);
                }
            }
            context_menu::Action::Close => self.close_tab_menu(None, window, cx),
            context_menu::Action::Pass => {
                self.close_tab_menu(Some(e.keystroke.clone()), window, cx)
            }
            context_menu::Action::Stay => cx.notify(),
        }
    }

    fn tab_menu_element(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.tab_menu.as_ref()?;
        let host = self.host.read(cx);
        let rows = self
            .tab_menu_entries(cx)
            .into_iter()
            .map(|entry| {
                entry.map(|e| context_menu::Row {
                    label: context_menu::Label::Text(e.label),
                    icon: None,
                    checked: e.checked,
                    hint: e.hint.map(context_menu::Hint::Text),
                    disabled: false,
                })
            })
            .collect();
        let el = ContextMenu::new(
            "tab-menu",
            menu.position,
            rows,
            &menu.keyboard,
            window.viewport_size().height,
        )
        .focus(&self.tab_menu_focus, cx.listener(Self::tab_menu_key))
        .on_pick(cx.listener(|this, &i: &usize, window, cx| {
            let entries = this.tab_menu_entries(cx);
            if let Some(Some(entry)) = entries.get(i) {
                this.run_tab_menu(entry.action, entry.buf, window, cx)
            }
        }))
        .on_dismiss(cx.listener(|this, _, window, cx| {
            let return_to = this.tab_menu.take().and_then(|m| m.keyboard.return_to);
            // A click on something that doesn't take the keyboard gives it
            // back, rather than leaving it with the closed menu.
            cx.defer_in(window, |this, window, cx| {
                if this.tab_menu.is_none() {
                    let own = this.tab_menu_focus.clone();
                    this.menu_closed(&own, return_to, None, window, cx);
                }
            });
            cx.notify();
        }))
        .render(Some(host), host.chrome, host.ui);
        Some(el)
    }

    fn on_editor_event(
        &mut self,
        _: &Entity<Editor>,
        event: &EditorEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Ui(ops) => {
                self.host.update(cx, |h, cx| h.apply_ops(ops, cx));
            }
            EditorEvent::Reattaching => {
                self.host.update(cx, |h, cx| h.reset_session(cx));
            }
            EditorEvent::Attached => {
                crate::recent::send_to(self.editor.read(cx), cx);
                if let Some(data) = self.pending_import.take() {
                    self.editor
                        .read(cx)
                        .call_runtime("_import", vec![data, Value::Nil]);
                }
            }
        }
    }

    fn on_host_event(
        &mut self,
        _: &Entity<Host>,
        event: &HostEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HostEvent::Focus(id, input) => {
                let side = self.host.read(cx).layout.side_of(id);
                if let Some(side) = side {
                    let dock = self.dock_view(side).clone();
                    let handle = dock.read(cx).focus_handle.clone();
                    // A text field goes once the dock has drawn it; the
                    // dock's own focus is the list's, not the field's.
                    dock.update(cx, |d, cx| {
                        d.want_field = input.as_ref().map(|key| crate::dock::input_name(id, key));
                        d.in_list = false;
                        cx.notify();
                    });
                    handle.focus(window, cx);
                }
            }
            HostEvent::FocusEditor => {
                // The plugin decided where focus goes after its question.
                self.answering_for = None;
                self.focus_editor(window, cx);
            }
            HostEvent::Picker(spec) => {
                // A new question replaces an open one, which is cancelled.
                let mut before = window.focused(cx);
                if let Some((old, old_before, _)) = self.picker.take() {
                    let id = old.read(cx).id();
                    self.host.update(cx, |h, cx| {
                        h.call("_picked", vec![id.into(), Value::Nil], cx)
                    });
                    before = old_before;
                }
                let (chrome, ui) = (self.host.read(cx).chrome, self.host.read(cx).ui);
                let spec = spec.clone();
                let mono = self.host.read(cx).mono.clone();
                let view = cx.new(|cx| PickerView::new(spec, chrome, ui, mono, window, cx));
                let sub =
                    cx.subscribe_in(&view, window, |this, _, event: &PickerEvent, window, cx| {
                        let (id, answer, alt) = match event {
                            PickerEvent::Done(id, answer, alt) => (id, answer, alt),
                            PickerEvent::Removed(id, item) => {
                                let args = vec![Value::from(*id), Value::from(*item)];
                                this.host
                                    .update(cx, |h, cx| h.call("_picker_removed", args, cx));
                                return;
                            }
                        };
                        let args = vec![Value::from(*id), answer.clone(), Value::from(*alt)];
                        this.host.update(cx, |h, cx| h.call("_picked", args, cx));
                        if let Some((_, before, _)) = this.picker.take() {
                            match before {
                                Some(handle) => handle.focus(window, cx),
                                None => this.focus_editor(window, cx),
                            }
                        }
                        cx.notify();
                    });
                self.picker = Some((view, before, sub));
                cx.notify();
            }
            HostEvent::NewWindow(Some(dir), true) => {
                let from = window.window_handle().downcast();
                let dir = std::path::PathBuf::from(dir);
                // Later: open_folder looks at every window, this one too.
                cx.defer(move |cx| windows::open_folder(dir, from, cx));
            }
            HostEvent::NewWindow(cwd, _) => {
                let config = windows::new_config(cwd.as_ref().map(Into::into), cx);
                let bounds = windows::cascade(Some(window.bounds()), cx);
                windows::open(config, bounds, None, cx);
            }
            HostEvent::OpenFolder => {
                windows::prompt_open_folder(window.window_handle().downcast(), cx);
            }
            HostEvent::SwitchFolder(dir, false) => {
                let dir = std::path::PathBuf::from(dir);
                if self.cwd(cx).as_ref() == Some(&dir) {
                    return;
                }
                if let Some(from) = window.window_handle().downcast() {
                    // Later: switch_folder looks at every window, this one too.
                    cx.defer(move |cx| windows::switch_folder(dir, from, cx));
                }
            }
            HostEvent::SwitchFolder(dir, true) => {
                let config = windows::new_config(Some(dir.into()), cx);
                self.editor.update(cx, |e, _| e.switch_folder(config));
            }
        }
    }

    /// Ask Lua to move this window to `dir` once unsaved changes are saved
    /// or dropped (it may ask which, or open a new window instead).
    pub fn ask_to_switch(&mut self, dir: &std::path::Path, cx: &mut Context<Self>) {
        let dir = dir.to_string_lossy().to_string();
        self.host
            .update(cx, |h, cx| h.call("_switch_folder", vec![dir.into()], cx));
    }

    /// The folder its Neovim is in, once known.
    pub fn cwd(&self, cx: &App) -> Option<std::path::PathBuf> {
        let cwd = &self.editor.read(cx).buffer_state().cwd;
        (!cwd.is_empty()).then(|| cwd.into())
    }

    /// Tell Lua the recent folders (they changed).
    pub fn send_recent_folders(&mut self, cx: &mut Context<Self>) {
        crate::recent::send_to(self.editor.read(cx), cx);
    }

    /// The platform's folder picker couldn't be shown: Neovim asks for the
    /// path instead.
    pub fn folder_picker_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.host.update(cx, |h, cx| {
            h.call("_open_folder_failed", vec![error.into()], cx)
        });
    }

    /// Where a tab dragged from another window would land at `at` (from
    /// this window's top-left), showing it.
    fn show_remote_drop(
        &mut self,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<DropAction> {
        let editor = self.editor.read(cx);
        let target = editor.bounds().and_then(|b| {
            let geo = buftabs::Geometry {
                boxes: editor.grid_boxes(),
                strip: editor.strips().height,
            };
            buftabs::hit_test(editor.ui(), &geo, self.host.read(cx), at - b.origin)
        });
        let action = target.as_ref().map(|t| t.action.clone());
        if self.remote_hint != target {
            self.remote_hint = target;
            cx.notify();
        }
        action
    }

    fn clear_remote_drop(&mut self, cx: &mut Context<Self>) {
        if self.remote_hint.take().is_some() {
            cx.notify();
        }
    }

    /// One of our tabs is being dragged, the pointer at `position`.
    fn drag_tab(
        &mut self,
        tab: DraggedBufTab,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = Bounds::new(Point::default(), window.viewport_size());
        let me = window.window_handle();
        let mut hinted = None;
        let to = if viewport.contains(&position) {
            TabDestination::Here
        } else {
            let screen = windows::content_bounds(window).origin + position;
            let mut to = TabDestination::NewWindow(screen);
            for handle in windows::workspaces(cx) {
                if *handle == me {
                    continue;
                }
                let over = handle.update(cx, |ws, window, cx| {
                    let area = windows::content_bounds(window);
                    area.contains(&screen)
                        .then(|| ws.show_remote_drop(screen - area.origin, cx))
                });
                match over {
                    Ok(Some(action)) => {
                        hinted = Some(handle);
                        to = match action {
                            Some(action) => TabDestination::Window(handle, action),
                            None => TabDestination::Nowhere,
                        };
                        break;
                    }
                    _ => continue,
                }
            }
            to
        };
        if self.hinted != hinted
            && let Some(old) = self.hinted.take()
        {
            old.update(cx, |ws, _, cx| ws.clear_remote_drop(cx)).ok();
        }
        self.hinted = hinted;
        self.tab_drag = Some(TabDrag { tab, to });
    }

    /// The mouse went up while one of our tabs was dragged: if it was over
    /// another window or outside them all, the tab goes there.
    fn end_tab_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.tab_drag.take() else {
            return;
        };
        if let Some(old) = self.hinted.take() {
            old.update(cx, |ws, _, cx| ws.clear_remote_drop(cx)).ok();
        }
        match drag.to {
            TabDestination::Here | TabDestination::Nowhere => {}
            TabDestination::Window(handle, action) => {
                self.send_tab(drag.tab.buf, Some((handle, action)), None, window, cx)
            }
            TabDestination::NewWindow(screen) => {
                let bounds = windows::bounds_at(screen, window.bounds());
                self.send_tab(drag.tab.buf, None, Some(bounds), window, cx)
            }
        }
    }

    /// Hand buffer `buf` to another window's Neovim, or a new window's.
    fn send_tab(
        &mut self,
        buf: u64,
        to: Option<(WindowHandle<Workspace>, DropAction)>,
        new_bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(nvim) = self.editor.read(cx).nvim() else {
            return;
        };
        cx.spawn_in(window, async move |_, cx| {
            let data = match nvim
                .exec_lua(
                    "return require('neovim_gpui.tabs')._export(...)",
                    vec![buf.into()],
                )
                .await
            {
                Ok(data) => data,
                Err(err) => {
                    log::warn!("could not export the tab: {err}");
                    return;
                }
            };
            if let Some(err) = map_get(&data, "error").and_then(Value::as_str) {
                nvim.echo_warning(err).ok();
                return;
            }
            // Let go first: the other Neovim can't open the file while our
            // swap file holds it.
            if let Err(err) = nvim
                .exec_lua(
                    "require('neovim_gpui.tabs')._release(...)",
                    vec![buf.into()],
                )
                .await
            {
                log::warn!("could not release the tab: {err}");
            }
            cx.update(|_, cx| match (to, new_bounds) {
                (Some((handle, action)), _) => {
                    handle
                        .update(cx, |ws, window, cx| {
                            ws.editor
                                .read(cx)
                                .call_runtime("_import", vec![data, action.to_value()]);
                            window.activate_window();
                        })
                        .ok();
                }
                (None, Some(bounds)) => {
                    let cwd = map_get(&data, "cwd")
                        .and_then(Value::as_str)
                        .map(Into::into);
                    let config = windows::new_config(cwd, cx);
                    windows::open(config, bounds, Some(data), cx);
                }
                (None, None) => {}
            })
            .ok();
        })
        .detach();
    }

    /// Quit: ask every window's Neovim to quit (each asks about its own
    /// unsaved changes).
    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, _| e.quit(window));
    }

    fn dock_view(&self, side: Side) -> &Entity<DockView> {
        match side {
            Side::Left => &self.docks[0],
            Side::Right => &self.docks[1],
            Side::Bottom => &self.docks[2],
        }
    }

    fn toggle_dock(&mut self, side: Side, cx: &mut Context<Self>) {
        self.host.update(cx, |h, cx| h.toggle_dock(side, cx));
    }

    /// A dock edge was dragged to `position`.
    fn drag_edge(
        &mut self,
        side: Side,
        position: gpui::Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = window.viewport_size();
        let status = self.status_height(cx);
        let size = match side {
            Side::Left => position.x,
            Side::Right => viewport.width - position.x,
            Side::Bottom => viewport.height - status - position.y,
        };
        // Leave the editor its minimum beside the other dock as drawn.
        let fitted = self.fitted(window, cx);
        let (min_width, min_height) = self.editor_min(cx);
        let max = match side {
            Side::Left | Side::Right => {
                let other = [Side::Left, Side::Right]
                    .into_iter()
                    .filter_map(|s| if s == side { None } else { fitted[s.index()] })
                    .map(|size| size + SPLITTER)
                    .sum::<Pixels>();
                viewport.width - other - min_width - SPLITTER
            }
            Side::Bottom => viewport.height - status - min_height - SPLITTER,
        };
        let size = size.min(max).max(px(MIN_DOCK_SIZE));
        self.host.update(cx, |h, cx| {
            h.layout.set_size(side, size.into());
            cx.notify();
        });
        if self.resizing != Some(side) {
            self.resizing = Some(side);
            cx.notify();
        }
    }

    /// The status bar's height: nothing when the layout puts nothing in it.
    fn status_height(&self, cx: &App) -> Pixels {
        if self.host.read(cx).layout.has_status_bar() {
            status_height(self.editor.read(cx))
        } else {
            px(0.)
        }
    }

    /// The title bar's height (it always shows: it has the window's
    /// controls).
    fn title_height(&self, cx: &App) -> Pixels {
        title_height(&self.editor.read(cx).ui_metrics())
    }

    /// The smallest the editor gets beside the docks.
    fn editor_min(&self, cx: &App) -> (Pixels, Pixels) {
        let e = self.editor.read(cx);
        (
            e.cell_width() * MIN_EDITOR_COLUMNS,
            e.strips().height + e.cell_height() * MIN_EDITOR_ROWS,
        )
    }

    /// The size each dock is drawn at in this window (left, right, bottom),
    /// `None` for one that isn't drawn: see [`gui_model::layout::Layout::fit`].
    fn fitted(&self, window: &Window, cx: &App) -> [Option<Pixels>; 3] {
        let viewport = window.viewport_size();
        let (min_width, min_height) = self.editor_min(cx);
        self.host
            .read(cx)
            .layout
            .fit(
                viewport.width.into(),
                (viewport.height - self.status_height(cx) - self.title_height(cx)).into(),
                (min_width.into(), min_height.into()),
                SPLITTER.into(),
            )
            .map(|size| size.map(px))
    }

    /// A dock, drawn again only when it or the host changes, not on every
    /// editor frame.
    fn dock(&self, side: Side) -> AnyElement {
        self.dock_view(side)
            .clone()
            .cached(StyleRefinement::default().size_full())
            .into_any_element()
    }

    /// A dock edge drag ended: save the new size.
    fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            self.host.update(cx, |h, cx| h.layout_changed(cx));
            cx.notify();
        }
    }

    /// Put a dock back to its default size (double-clicking its edge).
    fn reset_size(&mut self, side: Side, cx: &mut Context<Self>) {
        self.host.update(cx, |h, cx| {
            h.layout.set_size(side, side.default_size());
            h.layout_changed(cx);
        });
    }

    /// The draggable line between a dock and the editor. It lights up when
    /// hovered or dragged, so the grab area is easy to find.
    fn splitter(&self, side: Side, chrome: &Chrome, cx: &mut Context<Self>) -> AnyElement {
        let active = self.resizing == Some(side);
        let group = SharedString::from(format!("dock-edge-{}", side.name()));
        let accent = chrome.accent;
        let grab = div()
            .id(group.clone())
            .group(group.clone())
            .flex_none()
            .on_drag(DraggedEdge(side), |_, _, _, cx| cx.new(|_| NoPreview))
            // Don't let the press reach the editor underneath.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    this.reset_size(side, cx);
                }
            }));
        let line = div()
            .bg(if active { accent } else { chrome.border })
            .group_hover(group, move |s| s.bg(accent));
        let thick = if active { px(2.) } else { px(1.) };
        match side {
            Side::Left | Side::Right => grab
                .w(SPLITTER)
                .h_full()
                .cursor_col_resize()
                .flex()
                .flex_row()
                .justify_center()
                .child(line.w(thick).h_full()),
            Side::Bottom => grab
                .h(SPLITTER)
                .w_full()
                .cursor_row_resize()
                .flex()
                .flex_col()
                .justify_center()
                .child(line.h(thick).w_full()),
        }
        .into_any_element()
    }

    /// A status item's right-click menu, while it's open: the docks'
    /// context menu, at the pointer.
    fn status_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let host = self.host.read(cx);
        let (at, entries, keyboard) = host.status_menu.as_ref()?;
        let rows = entries
            .iter()
            .map(|e| {
                Some(context_menu::Row {
                    label: context_menu::Label::Spans(e.label.clone()),
                    icon: e.icon.clone(),
                    checked: false,
                    hint: e.key.clone().map(context_menu::Hint::Key),
                    disabled: e.disabled,
                })
            })
            .collect();
        let el = ContextMenu::new(
            "status-menu",
            *at,
            rows,
            keyboard,
            window.viewport_size().height,
        )
        .focus(&self.status_menu_focus, cx.listener(Self::status_menu_key))
        .on_pick(cx.listener(|this, &i: &usize, window, cx| this.run_status_menu(i, window, cx)))
        .on_dismiss(cx.listener(|this, _, window, cx| {
            let return_to = this
                .host
                .update(cx, |h, _| h.status_menu.take())
                .and_then(|(_, _, k)| k.return_to);
            // A click on something that doesn't take the keyboard gives it
            // back, rather than leaving it with the closed menu.
            cx.defer_in(window, |this, window, cx| {
                if this.host.read(cx).status_menu.is_none() {
                    let own = this.status_menu_focus.clone();
                    this.menu_closed(&own, return_to, None, window, cx);
                }
            });
            cx.notify();
        }))
        .render(Some(host), host.chrome, host.ui);
        Some(el)
    }

    /// Open a status item's menu at `at`, with the keyboard.
    fn open_status_menu(
        &mut self,
        at: Point<Pixels>,
        entries: Vec<gui_model::protocol::MenuItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let own = self.status_menu_focus.clone();
        let prev = self
            .host
            .read(cx)
            .status_menu
            .as_ref()
            .and_then(|(_, _, k)| k.return_to.clone());
        let mut keyboard = MenuState::new(None);
        keyboard.return_to = Self::menu_return(&own, prev, window, cx);
        self.host.update(cx, |h, cx| {
            h.status_menu = Some((at, entries, keyboard));
            cx.notify();
        });
        own.focus(window, cx);
    }

    /// Close the status item's menu, running entry `pick` or sending
    /// `pass` on to where the keyboard goes.
    fn close_status_menu(
        &mut self,
        pick: Option<usize>,
        pass: Option<gpui::Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let return_to = self.host.update(cx, |h, cx| {
            let (_, entries, keyboard) = h.status_menu.take()?;
            let fire = pick.and_then(|i| entries.get(i)).and_then(|e| e.on_click);
            if let Some(handler) = fire {
                h.fire(handler, Value::Nil, cx);
            }
            cx.notify();
            keyboard.return_to
        });
        let own = self.status_menu_focus.clone();
        self.menu_closed(&own, return_to, pass, window, cx);
    }

    fn run_status_menu(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_status_menu(Some(i), None, window, cx);
    }

    /// Keys while a status item's menu is open (see [`context_menu`]).
    fn status_menu_key(
        &mut self,
        e: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let Some(lhs) = context_menu::lhs(&e.keystroke) else {
            return;
        };
        let action = self.host.update(cx, |h, _| {
            let (_, entries, keyboard) = h.status_menu.as_mut()?;
            let selectable: Vec<bool> = entries.iter().map(|e| !e.disabled).collect();
            Some(keyboard.key(&selectable, &lhs))
        });
        match action {
            Some(context_menu::Action::Pick(i)) => self.run_status_menu(i, window, cx),
            Some(context_menu::Action::Close) => self.close_status_menu(None, None, window, cx),
            Some(context_menu::Action::Pass) => {
                self.close_status_menu(None, Some(e.keystroke.clone()), window, cx)
            }
            Some(context_menu::Action::Stay) => cx.notify(),
            None => {}
        }
    }

    /// One status bar item, built-in or a plugin's, or None when it has
    /// nothing to show.
    #[allow(clippy::too_many_arguments)]
    fn status_item(
        &self,
        id: &str,
        editor: &Editor,
        host: &Host,
        chrome: Chrome,
    ) -> Option<AnyElement> {
        let ui = editor.ui();
        let mono = editor.mono_font();
        let metrics = editor.ui_metrics();
        let menu = host
            .status
            .get(id)
            .map(|s| s.menu.clone())
            .unwrap_or_default();
        let (content, on_click, tooltip) = if let Some(spec) = host.status.get(id) {
            let StatusSpec {
                icon,
                icon_hl,
                text,
                on_click,
                tooltip,
                busy,
                ..
            } = spec;
            if icon.is_none() && !busy && text.iter().all(|s| s.text.is_empty() && !s.is_symbol()) {
                return None;
            }
            let mut row = div().flex().flex_row().items_center().gap(px(5.));
            if *busy {
                // Work in progress: the spinner busy rows have, in the
                // icon's place (same width, so the text doesn't move).
                row = row.child(
                    div()
                        .w(metrics.icon)
                        .flex_none()
                        .flex()
                        .justify_center()
                        .child(crate::elements::spinner(metrics.icon, chrome.accent)),
                );
            } else if let Some(icon) = icon {
                row = row.child(crate::elements::icon(
                    host,
                    icon,
                    icon_hl.as_deref(),
                    chrome.status_fg,
                ));
            }
            // Text, icons and dots, as in a badge.
            row = row.child(crate::elements::rich(
                host,
                text,
                chrome.status_fg,
                &format!("status:{id}"),
            ));
            (row.into_any_element(), *on_click, tooltip.clone())
        } else if id == "title" {
            let (title, modified) = editor.window_title()?;
            // "name — folder": the name stands out, the folder is muted and
            // gives way first when there's no room.
            let (name, rest) = match title.split_once(" — ") {
                Some((name, rest)) => (name, Some(rest)),
                None => (title, None),
            };
            let row = div()
                .flex()
                .flex_row()
                .items_center()
                .min_w_0()
                .overflow_hidden()
                .gap(px(6.))
                .text_size(metrics.text)
                .child(
                    div()
                        .flex_none()
                        .text_color(chrome.panel_fg)
                        .child(SharedString::from(name.to_string())),
                )
                .when(modified, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(chrome.muted),
                    )
                })
                .when_some(rest, |d, rest| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(chrome.muted)
                            .child(SharedString::from(rest.to_string())),
                    )
                });
            (row.into_any_element(), None, None)
        } else if id == "docks" {
            let row = self.dock_toggles(editor, host, chrome)?;
            (row, None, None)
        } else if id == "tabpages" {
            let row = self.tabpages(editor, host, chrome)?;
            (row, None, None)
        } else if id == "mode" {
            let (label, rest) = status::mode_label(ui);
            if label.is_empty() && rest.is_empty() {
                return None;
            }
            let bg = match status::mode_kind(ui) {
                status::ModeKind::Insert => chrome.ok,
                status::ModeKind::Visual => chrome.warn,
                status::ModeKind::Replace => chrome.error,
                status::ModeKind::Command => chrome.info,
                status::ModeKind::Normal => chrome.accent,
            };
            let fg = crate::theme::on_color(bg, chrome);
            let row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .when(!label.is_empty(), |d| {
                    d.child(
                        div()
                            .px(px(7.))
                            .rounded(crate::theme::RADIUS_SM)
                            .bg(bg)
                            .text_color(fg)
                            .text_size(metrics.small)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(SharedString::from(label.clone())),
                    )
                })
                .when(!rest.is_empty(), |d| {
                    // Recording a macro gets a red dot, like a recorder.
                    let recording = rest.starts_with("recording");
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .when(recording, |d| {
                                d.child(div().size(px(7.)).rounded_full().bg(chrome.error))
                            })
                            .child(SharedString::from(rest.clone())),
                    )
                });
            (row.into_any_element(), None, None)
        } else {
            let chunks = status::builtin(ui, id);
            if chunks.is_empty() {
                return None;
            }
            // The ruler, search count and pending keys are data: monospace.
            (
                div()
                    .font(mono.clone())
                    .text_size(metrics.small)
                    .child(chunks_text(ui, &chunks, chrome))
                    .into_any_element(),
                None,
                None,
            )
        };
        let mut item = div()
            .id(SharedString::from(format!("status-{id}")))
            .flex()
            // The title gives way when the bar is full; other items keep
            // their size.
            .when(id != "title", |d| d.flex_none())
            .when(id == "title", |d| d.min_w_0().overflow_hidden())
            .items_center()
            .h(metrics.status - px(6.))
            .px(px(6.))
            .rounded(crate::theme::RADIUS_SM)
            .whitespace_nowrap()
            .child(content);
        if let Some(handler) = on_click {
            let host = self.host.clone();
            item = item
                .cursor_pointer()
                .hover(move |s| s.bg(chrome.hover_bg).text_color(chrome.panel_fg))
                .on_click(move |_, _, cx| host.update(cx, |h, cx| h.fire(handler, Value::Nil, cx)));
        }
        if !menu.is_empty() {
            let this = self.weak.clone();
            item = item
                .when(on_click.is_none(), |d| {
                    d.hover(move |s| s.bg(chrome.hover_bg).text_color(chrome.panel_fg))
                })
                .on_mouse_down(MouseButton::Right, move |e, window, cx| {
                    cx.stop_propagation();
                    let (at, menu) = (e.position, menu.clone());
                    this.update(cx, |this, cx| this.open_status_menu(at, menu, window, cx))
                        .ok();
                });
        }
        if let Some(tip) = tooltip {
            item = item.tooltip(crate::elements::tooltip(tip, chrome));
        }
        Some(item.into_any_element())
    }

    /// Buttons that show and hide the left, bottom and right docks: only
    /// the docks the layout puts widgets in.
    fn dock_toggles(&self, editor: &Editor, host: &Host, chrome: Chrome) -> Option<AnyElement> {
        let metrics = editor.ui_metrics();
        let button = |side: Side, icon: &'static str, label: &'static str| {
            let on = host.layout.visible(side);
            let host_entity = self.host.clone();
            div()
                .id(SharedString::from(format!("dock-toggle-{label}")))
                .flex()
                .items_center()
                .justify_center()
                .size(metrics.status - px(6.))
                .rounded(crate::theme::RADIUS_SM)
                .cursor_pointer()
                .hover(move |s| s.bg(chrome.hover_bg))
                .tooltip(crate::elements::tooltip_with_key(
                    format!("{} the {label} dock", if on { "Hide" } else { "Show" }),
                    host.shortcuts
                        .get(&format!("toggle-{}", side.name()))
                        .map(String::as_str),
                    chrome,
                ))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    host_entity.update(cx, |h, cx| h.toggle_dock(side, cx));
                })
                .child(crate::elements::icon_sized(
                    host,
                    icon,
                    metrics.icon * 0.9,
                    if on { chrome.panel_fg } else { chrome.muted },
                ))
        };
        let buttons: Vec<_> = [
            (Side::Left, "panel-left", "left"),
            (Side::Bottom, "panel-bottom", "bottom"),
            (Side::Right, "panel-right", "right"),
        ]
        .into_iter()
        .filter(|&(side, _, _)| host.layout.has_widgets(side))
        .map(|(side, icon, label)| button(side, icon, label))
        .collect();
        if buttons.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .children(buttons)
                .into_any_element(),
        )
    }

    /// Neovim's tab pages, in the status bar or title bar: one pill each,
    /// shown only when there's more than one and buffer tabs are on (with
    /// them off, the tabline shows the tab pages). Click one to switch to
    /// it, middle-click to close it, drop a buffer tab on one to move the
    /// tab there.
    fn tabpages(&self, editor: &Editor, host: &Host, chrome: Chrome) -> Option<AnyElement> {
        let tabline = editor.ui().tabline.as_ref()?;
        if !shows_tabpages(editor.buffer_tabs(), tabline.tabs.len()) {
            return None;
        }
        let metrics = editor.ui_metrics();
        // A tab page's own label (a worktree's branch, say) wins over the
        // name the buffer tabs give it (the title of the file it shows),
        // which wins over the name of its current buffer (a tab page the
        // buffer tabs haven't named yet).
        let names = crate::renderer::tab_names(tabline.tabs.iter().map(|t| t.name.as_str()));
        let names = tabline.tabs.iter().zip(names).map(|(t, name)| {
            host.tab_labels
                .get(&t.tab.0)
                .or_else(|| host.tab_page_names.get(&t.tab.0))
                .cloned()
                .unwrap_or(name)
        });
        let mut row =
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .child(div().mr(px(3.)).child(crate::elements::icon_sized(
                    host,
                    "panels-top-left",
                    metrics.icon * 0.85,
                    chrome.muted,
                )));
        for (i, (tab, name)) in tabline.tabs.iter().zip(names).enumerate() {
            let n = i + 1;
            let current = tab.tab == tabline.current_tab;
            let (select, close, drop) =
                (self.editor.clone(), self.editor.clone(), self.host.clone());
            let label: String = name.chars().take(24).collect();
            let pill = div()
                .id(SharedString::from(format!("layout-{n}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .h(metrics.status - px(8.))
                .px(px(6.))
                .rounded(crate::theme::RADIUS_SM)
                .cursor_pointer()
                .when(current, |d| {
                    d.bg(chrome.selection_bg).text_color(chrome.selection_fg)
                })
                .when(!current, |d| {
                    d.text_color(chrome.muted)
                        .hover(move |s| s.bg(chrome.hover_bg).text_color(chrome.panel_fg))
                })
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(SharedString::from(n.to_string())),
                )
                .child(SharedString::from(label))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    select.update(cx, |e, _| e.menu_command(&format!("<Cmd>tabnext {n}<CR>")));
                })
                .on_mouse_up(MouseButton::Middle, move |_, _, cx| {
                    close.update(cx, |e, _| e.menu_command(&format!("<Cmd>tabclose {n}<CR>")));
                })
                .drag_over::<DraggedBufTab>(move |s, _, _, _| {
                    s.bg(chrome.hover_bg).border_1().border_color(chrome.accent)
                })
                .on_drop(move |d: &DraggedBufTab, _, cx| {
                    cx.stop_propagation();
                    let args = vec![
                        "to_layout".into(),
                        d.buf.into(),
                        d.win.into(),
                        (n as u64).into(),
                    ];
                    drop.update(cx, |h, cx| h.call("_tab", args, cx));
                })
                .tooltip(crate::elements::tooltip(
                    format!("Tab page {n}. Drop a tab here to move it."),
                    chrome,
                ));
            row = row.child(pill);
        }
        Some(row.into_any_element())
    }

    /// The status bar (`Bar::Bottom`) or the title bar (`Bar::Top`): the
    /// same status items in three zones each. The title bar is also where
    /// the window is dragged from, and holds the window controls when we
    /// draw our own decorations.
    fn bar(
        &self,
        bar: Bar,
        chrome: Chrome,
        editor: &Editor,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let host = self.host.read(cx);
        let metrics = editor.ui_metrics();
        let top = bar == Bar::Top;
        let [left_zone, center_zone, right_zone] = Align::of(bar);
        let zone = |align: Align| -> Vec<AnyElement> {
            host.layout
                .status(align)
                .into_iter()
                .filter_map(|id| self.status_item(id, editor, host, chrome))
                .collect()
        };
        let (left, center, right) = (zone(left_zone), zone(center_zone), zone(right_zone));
        // The free space beside the centre zone. In the title bar it's what
        // drags the window.
        let gap = |id: &'static str| {
            let gap = div().id(id).flex_1().min_w(px(8.)).h_full();
            if top {
                crate::titlebar::draggable(gap).into_any_element()
            } else {
                gap.into_any_element()
            }
        };
        let (left_gap, right_gap) = if top {
            ("title-gap-left", "title-gap-right")
        } else {
            ("status-gap-left", "status-gap-right")
        };
        let controls = top && crate::titlebar::draws_controls(window);
        let height = if top {
            self.title_height(cx)
        } else {
            status_height(editor)
        };
        let side = |id: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                // As wide as their items, sharing the space left over, so
                // the centre zone is centred while there's room and gives
                // way first when there isn't.
                .flex_grow(1.)
                .flex_basis(relative(0.))
                .h_full()
                .gap(px(2.))
        };
        let end = div()
            .id(if top { "title-end" } else { "status-end" })
            .w(px(4.))
            .h_full()
            .flex_none();
        let el = div()
            .id(if top { "title-bar" } else { "status-bar" })
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .w_full()
            .h(height)
            .overflow_hidden()
            .gap(px(2.))
            .bg(chrome.status_bg)
            .text_color(chrome.status_fg)
            .text_size(metrics.small)
            .border_color(chrome.border)
            .map(|d| {
                if !top {
                    d.border_t_1().px(px(4.))
                } else if cfg!(target_os = "macos") && !window.is_fullscreen() {
                    d.border_b_1().pl(crate::titlebar::TRAFFIC_LIGHTS)
                } else {
                    d.border_b_1().pl(px(4.))
                }
            })
            .child(
                side(if top { "title-left" } else { "status-left" })
                    .children(left)
                    .child(gap(left_gap)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_shrink(8.)
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(2.))
                    .children(center),
            )
            .child(
                side(if top { "title-right" } else { "status-right" })
                    .child(gap(right_gap))
                    .children(right),
            )
            .when(!controls, |d| d.child(end))
            .when(controls, |d| {
                d.child(crate::titlebar::controls(
                    chrome.panel_fg,
                    chrome.hover_bg,
                    chrome.error,
                    crate::theme::on_color(chrome.error, chrome),
                    height,
                ))
            });
        el.into_any_element()
    }
}

/// Styled text for Neovim chunks (`[hl, text]` runs).
fn chunks_text(ui: &UiState, chunks: &[StyledChunk], chrome: Chrome) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for chunk in chunks {
        let start = text.len();
        text.push_str(&chunk.text);
        if chunk.hl == 0 {
            continue;
        }
        let colors = ui.colors(chunk.hl);
        let attrs = ui.attrs(chunk.hl);
        highlights.push((
            start..text.len(),
            HighlightStyle {
                // Neovim's colours are meant for the editor background; keep
                // them readable on the status bar.
                color: Some(crate::theme::readable(
                    color(colors.fg),
                    chrome.status_bg,
                    4.5,
                )),
                font_weight: attrs.filter(|a| a.bold).map(|_| FontWeight::BOLD),
                ..Default::default()
            },
        ));
    }
    StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (font, font_size) = {
            let editor = self.editor.read(cx);
            (editor.ui_font(), editor.ui_metrics().text)
        };
        crate::elements::set_tooltip_font(window, font.clone(), font_size, cx);
        let tab_menu = self.tab_menu_element(window, cx);
        let editor = self.editor.read(cx);
        let tabs = buftabs::overlay(
            &self.host,
            &cx.entity().downgrade(),
            self.tab_menu.is_some(),
            editor.ui(),
            buftabs::Geometry {
                boxes: editor.grid_boxes(),
                strip: editor.strips().height,
            },
            self.remote_hint.as_ref(),
            cx,
        );
        let chrome = Chrome::from_ui(editor.ui());
        let status_bar = self
            .host
            .read(cx)
            .layout
            .has_status_bar()
            .then(|| self.bar(Bar::Bottom, chrome, editor, window, cx));
        let title_bar = self.bar(Bar::Top, chrome, editor, window, cx);
        let fitted = self.fitted(window, cx);
        let [left, right, bottom] = fitted;
        // A dock the window is too small for keeps its place in the layout,
        // but the keyboard can't stay in it out of sight.
        let squeezed = Side::ALL.into_iter().any(|side| {
            fitted[side.index()].is_none()
                && self.host.read(cx).layout.visible(side)
                && self
                    .dock_view(side)
                    .read(cx)
                    .focus_handle
                    .contains_focused(window, cx)
        });
        if squeezed {
            cx.defer_in(window, |this, window, cx| this.focus_editor(window, cx));
        }

        let mut middle = div().flex().flex_col().flex_1().min_w_0().h_full().child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(self.editor.clone())
                .child(tabs)
                // Floats go over the strips as they do over the windows.
                .child(crate::editor::floating_layer(&self.editor))
                .children(crate::notices::overlay(
                    &self.host,
                    self.editor.read(cx).messages_inset(),
                    cx,
                )),
        );
        if let Some(bottom_size) = bottom {
            middle = middle
                .child(self.splitter(Side::Bottom, &chrome, cx))
                .child(
                    div()
                        .h(bottom_size)
                        .w_full()
                        .flex_none()
                        .child(self.dock(Side::Bottom)),
                );
        }
        let mut row = div().flex().flex_row().flex_1().min_h_0().w_full();
        if let Some(left_size) = left {
            row = row
                .child(
                    div()
                        .w(left_size)
                        .h_full()
                        .flex_none()
                        .child(self.dock(Side::Left)),
                )
                .child(self.splitter(Side::Left, &chrome, cx));
        }
        row = row.child(middle);
        if let Some(right_size) = right {
            row = row.child(self.splitter(Side::Right, &chrome, cx)).child(
                div()
                    .w(right_size)
                    .h_full()
                    .flex_none()
                    .child(self.dock(Side::Right)),
            );
        }

        // The menu bar follows the active window: toggles only for the
        // docks its layout puts widgets in.
        if window.is_window_active() {
            let layout = &self.host.read(cx).layout;
            let docks = [Side::Left, Side::Right, Side::Bottom].map(|s| layout.has_widgets(s));
            cx.defer(move |cx| menu::set_menus(docks, cx));
        }
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(chrome.editor_bg)
            .font(font)
            .text_size(font_size)
            .children(tab_menu)
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<DraggedEdge>, window, cx| {
                    let side = e.drag(cx).0;
                    this.drag_edge(side, e.event.position, window, cx);
                }),
            )
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<DraggedBufTab>, window, cx| {
                    let tab = e.drag(cx).clone();
                    this.drag_tab(tab, e.event.position, window, cx);
                }),
            )
            // A mouse up outside the window doesn't reach elements, so
            // listen to the window for it: a tab dropped elsewhere.
            .child({
                let this = cx.entity().downgrade();
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                this.update(cx, |ws, cx| {
                                    ws.end_tab_drag(window, cx);
                                    ws.end_resize(cx);
                                })
                                .ok();
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
            // Save the new size once the drag ends.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_resize(cx)),
            )
            // App shortcuts (Cmd+B) pressed in a dock, a text field or a
            // palette: they reach here when nothing there took them, and run
            // Neovim's mapping for them, as they do in the editor. The
            // editor sends its own keys to Neovim and stops them before here.
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                let editor = this.editor.read(cx);
                if editor.focus_handle().is_focused(window)
                    || !crate::input::is_shortcut(&e.keystroke)
                {
                    return;
                }
                let lhs = crate::input::keystroke_to_nvim(&e.keystroke, crate::input::ALT_IS_META);
                if let Some(lhs) = lhs {
                    editor.call_runtime("_shortcut", vec![lhs.into()]);
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|this, _: &menu::ToggleLeftDock, _, cx| {
                    this.toggle_dock(Side::Left, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &menu::ToggleRightDock, _, cx| {
                this.toggle_dock(Side::Right, cx)
            }))
            .on_action(cx.listener(|this, _: &menu::ToggleBottomDock, _, cx| {
                this.toggle_dock(Side::Bottom, cx)
            }))
            .child(title_bar)
            .child(row)
            .children(status_bar)
            .children(self.picker.as_ref().map(|(view, _, _)| view.clone()))
            .children(self.status_menu(window, cx));
        crate::titlebar::frame(content.into_any_element(), chrome.border_strong, window)
    }
}

fn map_get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_map()?
        .iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

/// Whether the `tabpages` item has anything to show: only with buffer tabs
/// on (with them off, Neovim's tabline shows the tab pages) and two or more
/// tab pages.
fn shows_tabpages(buffer_tabs: bool, tab_pages: usize) -> bool {
    buffer_tabs && tab_pages >= 2
}

#[cfg(test)]
mod tests {
    use super::shows_tabpages;
    use gui_model::layout::{Align, Layout, Saved};

    /// With no layout, the default puts `tabpages` in the title bar, and it
    /// shows once there's a second tab page.
    #[test]
    fn without_a_layout_a_second_tab_page_shows() {
        let mut l = Layout::new(Saved::default());
        for id in crate::status::BUILTIN {
            l.register_status(id);
        }
        let shown = |pages| {
            l.status(Align::TopLeft)
                .into_iter()
                .filter(|&id| id != "tabpages" || shows_tabpages(true, pages))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(2), ["tabpages"]);
        assert!(shown(1).is_empty(), "one tab page: nothing extra");
        assert!(!shows_tabpages(false, 2), "Neovim's tabline has them");
    }
}
