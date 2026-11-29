//! A window: the editor in the middle, docks on the left, right and bottom,
//! and the status bar along the bottom edge.
//!
//! Neovim owns everything inside the editor. The window owns the frame around
//! it: which docks show and how big they are, which widgets go where, and the
//! order of status bar items. That's saved between sessions (see
//! [`gui_model::layout`]).

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, DragMoveEvent, Entity, FontWeight, HighlightStyle, MouseButton,
    Pixels, SharedString, StyledText, Window, div, prelude::*, px,
};
use gui_model::layout::{
    Align, ConfigLayout, Layout, MIN_DOCK_SIZE, Saved, Side, StatusDefaults, layout_file,
};
use nvim_ui::SpawnConfig;
use nvim_ui::redraw::StyledChunk;
use nvim_ui::ui::UiState;
use rmpv::Value;

use crate::editor::{Editor, EditorEvent};
use crate::menu;
use crate::status;
use crate::theme::Chrome;

/// Room between the status bar's text and its edges, top and bottom.
const STATUS_PAD_Y: Pixels = px(3.);
/// The width of the grab area of a dock's edge.
const SPLITTER: Pixels = px(5.);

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

pub struct Workspace {
    editor: Entity<Editor>,
    layout: Layout,
    /// Where the layout is saved, if there's a state folder.
    layout_path: Option<PathBuf>,
    /// A dock edge was dragged and the new size isn't saved yet.
    resized: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

impl Workspace {
    pub fn new(config: SpawnConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let layout_path = layout_file();
        let saved = layout_path.as_deref().map(Saved::load).unwrap_or_default();
        let mut layout = Layout::new(saved);
        for (id, align, priority) in status::BUILTIN {
            layout.register_status(id, StatusDefaults { align, priority });
        }

        // Before layout runs, guess how much room the frame takes so the
        // first grid is the right size: the status bar, plus the docks that
        // will show (none until widgets register).
        let reserved = gpui::size(px(0.), px(20.) + STATUS_PAD_Y * 2.);
        let editor = cx.new(|cx| Editor::new(config, reserved, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&editor, window, Self::on_editor_event),
            // The status bar and dock colours follow the editor's state.
            cx.observe(&editor, |_, _, cx| cx.notify()),
        ];
        Workspace {
            editor,
            layout,
            layout_path,
            resized: false,
            _subscriptions: subscriptions,
        }
    }

    fn on_editor_event(
        &mut self,
        _: &Entity<Editor>,
        event: &EditorEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::Config(config) => {
                if let Some(layout) = map_get(config, "layout") {
                    self.layout.apply_config(ConfigLayout::from_value(layout));
                    cx.notify();
                }
            }
            EditorEvent::Ui(ops) => {
                for op in ops {
                    self.apply_op(op, cx);
                }
            }
        }
    }

    /// One operation from Neovim (see `UI_NOTIFICATION`).
    fn apply_op(&mut self, op: &Value, cx: &mut Context<Self>) {
        let kind = map_get(op, "op").and_then(Value::as_str).unwrap_or("");
        match kind {
            "dock" => {
                let side = map_get(op, "side")
                    .and_then(Value::as_str)
                    .and_then(Side::parse);
                let action = map_get(op, "action").and_then(Value::as_str);
                let Some(side) = side else {
                    log::warn!("dock op without a valid side: {op}");
                    return;
                };
                match action {
                    Some("toggle") => {
                        self.layout.toggle(side);
                    }
                    Some("open") => self.layout.set_open(side, true),
                    Some("close") => self.layout.set_open(side, false),
                    other => log::warn!("unknown dock action {other:?}"),
                }
                self.layout_changed(cx);
            }
            other => log::debug!("ignoring ui op {other:?}"),
        }
    }

    /// Save the layout and redraw.
    fn layout_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = &self.layout_path
            && let Err(err) = self.layout.saved.save(path)
        {
            log::warn!("could not save the layout to {}: {err}", path.display());
        }
        cx.notify();
    }

    fn toggle_dock(&mut self, side: Side, cx: &mut Context<Self>) {
        self.layout.toggle(side);
        self.layout_changed(cx);
    }

    /// A dock edge was dragged to `position`.
    fn drag_edge(&mut self, side: Side, position: gpui::Point<Pixels>, window: &Window, cx: &App) {
        let viewport = window.viewport_size();
        let status = self.status_height(cx);
        let size = match side {
            Side::Left => position.x,
            Side::Right => viewport.width - position.x,
            Side::Bottom => viewport.height - status - position.y,
        };
        // Leave the editor room for a few columns or rows.
        let max = match side {
            Side::Left | Side::Right => {
                let other = [Side::Left, Side::Right]
                    .into_iter()
                    .filter(|s| *s != side && self.layout.visible(*s))
                    .map(|s| px(self.layout.dock(s).size))
                    .sum::<Pixels>();
                viewport.width - other - px(160.)
            }
            Side::Bottom => viewport.height - status - px(120.),
        };
        let size = size.min(max).max(px(MIN_DOCK_SIZE));
        self.layout.set_size(side, size.into());
        self.resized = true;
    }

    fn status_height(&self, cx: &App) -> Pixels {
        self.editor.read(cx).cell_height() + STATUS_PAD_Y * 2.
    }
}

/// `map[key]` for a msgpack map with string keys.
pub fn map_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_map()?
        .iter()
        .find(|(k, _)| k.as_str() == Some(key))
        .map(|(_, v)| v)
}

/// Styled text for Neovim chunks (`[hl, text]` runs) in the given colours.
fn chunks_text(ui: &UiState, chunks: &[StyledChunk]) -> StyledText {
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
                color: Some(gpui::rgb(colors.fg).into()),
                font_weight: attrs.filter(|a| a.bold).map(|_| FontWeight::BOLD),
                ..Default::default()
            },
        ));
    }
    StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

impl Workspace {
    fn dock(&self, side: Side, chrome: &Chrome, cx: &mut Context<Self>) -> AnyElement {
        let size = px(self.layout.dock(side).size);
        let widgets = self.layout.widgets(side);
        let mut tabbar = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.))
            .px_2()
            .gap_2()
            .bg(chrome.tabbar_bg)
            .text_color(chrome.tab_fg)
            .border_b_1()
            .border_color(chrome.border);
        let body = if widgets.is_empty() {
            tabbar = tabbar.child(
                div()
                    .text_color(chrome.tab_active_fg)
                    .child(format!("{} panel", capitalize(side.name()))),
            );
            div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .text_color(chrome.muted)
                .child("Nothing here yet.")
                .child(
                    "Plugins add panels with require(\"neovim_gpui\").widget(), and you can drag any panel's tab here.",
                )
                .into_any_element()
        } else {
            let active = self.layout.active(side);
            for id in &widgets {
                let selected = Some(*id) == active;
                tabbar = tabbar.child(
                    div()
                        .when(selected, |d| d.text_color(chrome.tab_active_fg))
                        .child(id.to_string()),
                );
            }
            div().into_any_element()
        };
        let panel = div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(chrome.panel_bg)
            .text_color(chrome.panel_fg)
            .child(tabbar)
            .child(div().flex_1().min_h_0().child(body));
        let panel = match side {
            Side::Left | Side::Right => panel.w(size).h_full().flex_none(),
            Side::Bottom => panel.h(size).w_full().flex_none(),
        };
        let _ = cx;
        panel.into_any_element()
    }

    /// The draggable line between a dock and the editor.
    fn splitter(&self, side: Side, chrome: &Chrome) -> AnyElement {
        let grab = div()
            .id(SharedString::from(format!("dock-edge-{}", side.name())))
            .flex_none()
            .on_drag(DraggedEdge(side), |_, _, _, cx| cx.new(|_| NoPreview))
            // Don't let the press reach the editor underneath.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let line = div().bg(chrome.border);
        match side {
            Side::Left | Side::Right => grab
                .w(SPLITTER)
                .h_full()
                .cursor_col_resize()
                .flex()
                .flex_row()
                .justify_center()
                .child(line.w(px(1.)).h_full()),
            Side::Bottom => grab
                .h(SPLITTER)
                .w_full()
                .cursor_row_resize()
                .flex()
                .flex_col()
                .justify_center()
                .child(line.h(px(1.)).w_full()),
        }
        .into_any_element()
    }

    fn status_bar(&self, chrome: &Chrome, ui: &UiState, height: Pixels) -> AnyElement {
        let item = |id: &str| -> Option<AnyElement> {
            let chunks = status::builtin(ui, id);
            if chunks.is_empty() {
                return None;
            }
            Some(
                div()
                    .id(SharedString::from(format!("status-{id}")))
                    .flex_none()
                    .whitespace_nowrap()
                    .child(chunks_text(ui, &chunks))
                    .into_any_element(),
            )
        };
        let left: Vec<AnyElement> = self
            .layout
            .status(Align::Left)
            .into_iter()
            .filter_map(item)
            .collect();
        let right: Vec<AnyElement> = self
            .layout
            .status(Align::Right)
            .into_iter()
            .filter_map(item)
            .collect();
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .w_full()
            .overflow_hidden()
            .h(height)
            .py(STATUS_PAD_Y)
            .px_3()
            .gap_4()
            .bg(chrome.status_bg)
            .text_color(chrome.status_fg)
            .border_t_1()
            .border_color(chrome.border)
            .children(left)
            .child(div().flex_1())
            .children(right)
            .into_any_element()
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editor = self.editor.read(cx);
        let chrome = Chrome::from_ui(editor.ui());
        let font = editor.ui_font();
        let font_size = editor.ui_font_size();
        let status_bar = self.status_bar(
            &chrome,
            editor.ui(),
            editor.cell_height() + STATUS_PAD_Y * 2.,
        );

        let show = |side| self.layout.visible(side);
        let mut middle = div().flex().flex_col().flex_1().min_w_0().h_full().child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(self.editor.clone()),
        );
        if show(Side::Bottom) {
            middle = middle
                .child(self.splitter(Side::Bottom, &chrome))
                .child(self.dock(Side::Bottom, &chrome, cx));
        }
        let mut row = div().flex().flex_row().flex_1().min_h_0().w_full();
        if show(Side::Left) {
            row = row
                .child(self.dock(Side::Left, &chrome, cx))
                .child(self.splitter(Side::Left, &chrome));
        }
        row = row.child(middle);
        if show(Side::Right) {
            row = row
                .child(self.splitter(Side::Right, &chrome))
                .child(self.dock(Side::Right, &chrome, cx));
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(chrome.editor_bg)
            .font(font)
            .text_size(font_size)
            .on_drag_move(
                cx.listener(|this, e: &DragMoveEvent<DraggedEdge>, window, cx| {
                    let side = e.drag(cx).0;
                    this.drag_edge(side, e.event.position, window, cx);
                    cx.notify();
                }),
            )
            // Save the new size once the drag ends.
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.resized) {
                        this.layout_changed(cx);
                    }
                }),
            )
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
            .child(row)
            .child(status_bar)
    }
}

/// Open a new window running its own Neovim.
pub fn open_window(config: SpawnConfig, cx: &mut App) {
    let bounds = gpui::Bounds::centered(None, gpui::size(px(1100.), px(700.)), cx);
    cx.open_window(
        gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            app_id: Some("neovim-gpui".into()),
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Workspace::new(config, window, cx)),
    )
    .expect("failed to open window");
}
