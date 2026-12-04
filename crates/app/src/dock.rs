//! A dock: a tab bar of widgets and the selected widget's content.
//!
//! Widget tabs drag between docks (and reorder within one). Lists and trees
//! draw only their visible rows. While a dock has keyboard focus, keys go to
//! its widget: the keys the widget declared go to Lua, and lists get
//! vim-style navigation; Escape goes back to the editor.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, KeyDownEvent, ListOffset, ListState,
    MouseButton, MouseDownEvent, Pixels, Point, ScrollStrategy, SharedString,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use gui_model::layout::Side;
use gui_model::protocol::{Column, Element, HandlerId, MenuItem, Span, spans_text};
use rmpv::Value;

use crate::context_menu::{self, ContextMenu, MenuState};
use crate::elements::{Ctx, element, icon, styled, styled_on};
use crate::host::Host;
use crate::input::keystroke_to_nvim;
use crate::textfield::{FieldEvent, TextField};

mod find;
mod mode;
#[cfg(test)]
mod tests;

pub use mode::PanelMode;
pub(crate) use mode::stop_kind;
use mode::{Cmdline, CtrlO, Pending, Stop, Want};

/// What a dock asks of the window.
pub enum DockEvent {
    /// Escape, or the dock closed with the keyboard in it: give the
    /// keyboard back to the editor.
    FocusEditor,
    /// `:`: the keyboard to the editor, for the command line the dock
    /// asked Neovim to open. It comes back with
    /// [`DockView::end_cmdline`].
    Cmdline,
}

impl gpui::EventEmitter<DockEvent> for DockView {}

/// One entry of an open menu.
#[derive(Clone)]
pub struct MenuEntry {
    pub label: Vec<Span>,
    pub icon: Option<String>,
    pub disabled: bool,
    /// A key hint at the right.
    pub key: Option<String>,
    /// Shown with a check (a select's current value).
    pub checked: bool,
    /// The handler to call, and what with.
    pub fire: Option<(HandlerId, Value)>,
    /// Or a key to press in the dock (the key help's entries).
    pub press: Option<String>,
}

impl MenuEntry {
    /// A list's menu entry, called with the item's key.
    fn of_item(item: &MenuItem, key: &str) -> Self {
        MenuEntry {
            label: item.label.clone(),
            icon: item.icon.clone(),
            disabled: item.disabled,
            key: item.key.clone(),
            checked: false,
            fire: item.on_click.map(|h| (h, args_key(key))),
            press: None,
        }
    }
}

/// An open menu: a list's context menu or a select's choices.
pub struct OpenMenu {
    pub position: Point<Pixels>,
    pub entries: Vec<MenuEntry>,
    /// The entry the keyboard is on.
    pub keyboard: MenuState,
}

/// A right-click waiting for a list's `menu` function to answer.
struct PendingMenu {
    widget: String,
    key: String,
    position: Point<Pixels>,
    /// Opened from the keyboard, so its first entry is selected.
    keyboard: bool,
}

/// A list or tree's handlers, for keyboard use.
#[derive(Clone)]
pub struct ListInfo {
    model: u64,
    widget: String,
    on_open: Option<HandlerId>,
    on_select: Option<HandlerId>,
    /// Its rows' context menu (`menu`), or the function that makes one.
    menu: Vec<MenuItem>,
    menu_fn: Option<HandlerId>,
    /// A tree, whose rows expand.
    tree: bool,
}

/// A dock's view state that drawing code (including list row closures) needs.
#[derive(Default)]
pub struct DockState {
    /// Whether the dock has the keyboard (its own focus, or the cursor in a
    /// Neovim window it shows), for focused vs unfocused selections.
    pub focused: bool,
    /// Whether the keyboard is on the rows (Normal mode, not on a field),
    /// so the selected row is drawn as where the keyboard is.
    pub rows_focused: bool,
    scroll: HashMap<u64, UniformListScrollHandle>,
    /// Lists whose rows can differ in height (an item wraps), which GPUI's
    /// `list` measures, by model.
    measured: HashMap<u64, MeasuredList>,
    /// Row count at which `on_near_end` last fired, per model, so it fires
    /// once per page.
    near_end: HashMap<u64, usize>,
    pub menu: Option<OpenMenu>,
    pending_menu: Option<PendingMenu>,
    /// The list the keyboard drives: the last one clicked, else the first.
    active_list: Option<ListInfo>,
    /// Lists drawn this frame, in order.
    lists: Vec<ListInfo>,
    /// Where the keyboard is in Normal mode when it's on a toggle,
    /// checkbox, select or entry: its path, for drawing it so.
    pub keyboard_at: Option<String>,
    /// Where that stop was drawn, for a select's menu opened with the
    /// keyboard.
    pub stop_bounds: Option<gpui::Bounds<Pixels>>,
    /// Where each stop was drawn, by its element's path, while the dock
    /// has the keyboard: for hjkl, which go by the layout (#376).
    pub place_bounds: HashMap<String, gpui::Bounds<Pixels>>,
    /// Where each list's selected row was drawn, by model, for a menu
    /// opened from the keyboard.
    row_bounds: HashMap<u64, gpui::Bounds<Pixels>>,
    /// Where the dock was drawn.
    dock_bounds: Option<gpui::Bounds<Pixels>>,
    /// The last reveal scrolled to, per model (`TreeModel::reveal_seq`).
    revealed: HashMap<u64, u64>,
    /// The last scroll to the current item, per model
    /// (`TreeModel::current_seq`).
    current_scrolled: HashMap<u64, u64>,
    /// Log views: their scroll handles, and how many lines were dropped from
    /// the top when last drawn (to keep the view still as lines go).
    pub logs: HashMap<u64, (UniformListScrollHandle, u64)>,
    /// Selections in logs, by model.
    pub log_sel: HashMap<u64, crate::elements::LogSelection>,
    /// The link under the mouse in a log: model, line, link.
    pub log_hover: Option<(u64, u64, usize)>,
    /// Logs drawn this frame.
    pub logs_drawn: Vec<u64>,
    /// Parsed Markdown per text model, and the model version parsed.
    pub markdown: HashMap<u64, (u64, Rc<Vec<crate::markdown::Node>>)>,
    /// Text fields by widget and key, kept across renders.
    pub inputs: HashMap<String, Entity<TextField>>,
    /// Scroll positions of scrolling columns (and Markdown that scrolls),
    /// by element.
    pub follow: HashMap<String, gpui::ScrollHandle>,
    /// Whether this frame draws a Neovim window, which then redraws with
    /// the editor.
    pub has_view: bool,
    /// Widths of tab bars and splits from the last frame, for their layout.
    pub widths: HashMap<String, gpui::Pixels>,
    /// The split whose divider is being dragged (its ratio's key).
    pub split_drag: Option<String>,
    /// The table column being resized: its saved width's key, and the
    /// pointer's x and the column's width when the drag started.
    col_drag: Option<(String, Pixels, Pixels)>,
    /// Markdown scrolled to a source line: by element, the line and text
    /// version last scrolled for, and where its blocks were drawn.
    pub md_scroll: HashMap<String, crate::markdown::ScrollState>,
    /// What scrolls the Markdown drawn this frame, for the keyboard.
    pub md_drawn: Vec<gpui::ScrollHandle>,
    /// `Models::drops` when the per-model maps were last pruned.
    drops_seen: u64,
}

impl DockState {
    /// Forget the view state of models Lua has dropped (a chat makes a text
    /// model per message, so these would otherwise only grow).
    fn prune(&mut self, models: &gui_model::model::Models) {
        if self.drops_seen == models.drops {
            return;
        }
        self.drops_seen = models.drops;
        let live = |id: &u64| models.contains(*id);
        self.scroll.retain(|id, _| live(id));
        self.measured.retain(|id, _| live(id));
        self.near_end.retain(|id, _| live(id));
        self.revealed.retain(|id, _| live(id));
        self.current_scrolled.retain(|id, _| live(id));
        self.logs.retain(|id, _| live(id));
        self.log_sel.retain(|id, _| live(id));
        self.markdown.retain(|id, _| live(id));
    }

    /// The list the keyboard drives: the last one clicked or tabbed to
    /// (if it's drawn), else the first drawn.
    pub fn keyboard_list(&self) -> Option<&ListInfo> {
        self.active_list
            .as_ref()
            .filter(|l| self.lists.iter().any(|x| x.model == l.model))
            .or_else(|| self.lists.first())
    }
}

use crate::measured::MeasuredList;

impl DockState {
    /// Scroll a list so row `ix` is in view (`center`: in the middle).
    fn scroll_to_row(&mut self, model: u64, ix: usize, center: bool, row: Pixels) {
        if let Some(m) = self.measured.get(&model) {
            if center {
                // Rows are at least `row` tall: put about half a view of
                // them above it.
                let view = m.state.viewport_bounds().size.height;
                let above = ((view / row) / 2.).floor().max(0.) as usize;
                m.state.scroll_to(ListOffset {
                    item_ix: ix.saturating_sub(above),
                    offset_in_item: px(0.),
                });
            } else {
                m.state.scroll_to_reveal_item(ix);
            }
            return;
        }
        let strategy = if center {
            ScrollStrategy::Center
        } else {
            ScrollStrategy::Nearest
        };
        self.scroll
            .entry(model)
            .or_default()
            .scroll_to_item(ix, strategy);
    }
}

/// What a text field's events go to.
#[derive(Clone, Copy, Default)]
struct FieldHandlers {
    on_change: Option<HandlerId>,
    on_submit: Option<HandlerId>,
}

/// The name a text field goes by in [`DockState::inputs`].
pub fn input_name(widget: &str, key: &str) -> String {
    format!("{widget}\u{0}{key}")
}

/// The widget a field's [`input_name`] is in: its inverse.
pub(crate) fn widget_of(name: &str) -> &str {
    name.split('\u{0}').next().unwrap_or(name)
}

pub struct DockView {
    pub side: Side,
    host: Entity<Host>,
    pub focus_handle: FocusHandle,
    state: Rc<RefCell<DockState>>,
    field_handlers: Rc<RefCell<HashMap<String, FieldHandlers>>>,
    field_subscriptions: HashMap<String, gpui::Subscription>,
    /// The active widget's main field (its `autofocus` one), by
    /// [`input_name`]: where `/` and `widget:focus({ insert = true })` go,
    /// and where Normal mode starts the first time.
    main_field: Option<String>,
    /// What the text fields were last synced for: the active widget,
    /// `Host::trees_changed`, the colours and the editor's font.
    fields_synced: Option<(String, u64, crate::theme::Chrome, Option<gpui::Font>)>,
    /// Where the keyboard goes once the widget is drawn (`mode.rs`).
    want: Option<Want>,
    /// Where Normal mode is in each widget, by widget id: a field or the
    /// rows. A widget with none starts on its main field.
    stops: HashMap<String, Stop>,
    /// Ctrl+O in a field: the next Normal-mode key runs, then Insert mode
    /// comes back.
    ctrl_o: Option<CtrlO>,
    /// The first key of a two-key command (`gt`, `cc`, `<C-w>l`).
    pending: Pending,
    /// The key being handled is the key held down, repeating: h and l
    /// move in a field's text and a flat list's rows don't leave them on
    /// a repeat, so holding l doesn't run on past the field (#376).
    repeat: bool,
    /// The keys so far of one of the user's keys for the app's docks and
    /// panels that's more than one key long (`<Space>` of `<Space>e`),
    /// and the 'timeoutlen' timer that lets them go to the panel.
    held: Vec<String>,
    held_timer: Option<gpui::Task<()>>,
    /// The command line `:` opened, until its command has run.
    cmdline: Option<Cmdline>,
    /// The editor's [`Editor::external_redraw_key`] when this dock last
    /// drew a Neovim window.
    editor_seen: Option<u64>,
    /// The widget last told it has the keyboard (`on_focus`), if any.
    focus_reported: Option<String>,
    /// [`Host::attaches`] when `focus_reported` was told: a Neovim that
    /// attached since hasn't heard it.
    focus_attach: u64,
    /// [`Host::hides`] for `focus_reported` when it was told: hiding it
    /// since ran its `on_blur`, so Lua takes it to be unfocused.
    focus_hides: u64,
    /// `/` and its field (`find.rs`).
    find: find::FindState,
}

/// `{ via = how }`, what a button's on_click gets: `"mouse"` or `"key"`.
pub fn via(how: &str) -> Value {
    Value::Map(vec![("via".into(), how.into())])
}

/// `{ key = key }`, the argument list and tree handlers get.
fn args_key(key: &str) -> Value {
    Value::Map(vec![("key".into(), key.into())])
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Select an item, telling Lua if the selection changed.
fn select(host: &Entity<Host>, info: &ListInfo, key: &str, cx: &mut App) {
    host.update(cx, |h, cx| {
        let changed = h.select(info.model, key.to_string(), cx);
        if changed && let Some(handler) = info.on_select {
            h.fire(handler, args_key(key), cx);
        }
        cx.notify();
    });
}

/// How an item was opened, for `on_open`: plugins usually move focus to
/// what they opened from the keyboard but not from a click, and a
/// destructive open can ask for a double-click.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Via {
    /// A single click (on a leaf, which opens on one).
    Click,
    /// The second click of a double-click.
    DoubleClick,
    Key,
}

impl Via {
    /// A click on a row. The first click of a double-click opens a leaf
    /// too (file trees rely on it), so a double-click on a leaf calls
    /// `on_open` twice: `"click"`, then `"double_click"`.
    fn of_clicks(count: usize) -> Via {
        if count >= 2 {
            Via::DoubleClick
        } else {
            Via::Click
        }
    }

    fn name(self) -> &'static str {
        match self {
            Via::Click => "click",
            Via::DoubleClick => "double_click",
            Via::Key => "key",
        }
    }
}

fn open(host: &Entity<Host>, info: &ListInfo, key: &str, via: Via, cx: &mut App) {
    if let Some(handler) = info.on_open {
        let via = via.name();
        let args = Value::Map(vec![("key".into(), key.into()), ("via".into(), via.into())]);
        host.update(cx, |h, cx| h.fire(handler, args, cx));
    }
}

/// Expand or collapse a tree node, loading its children if needed, and
/// tell Lua.
fn toggle(host: &Entity<Host>, model: u64, key: &str, cx: &mut App) {
    host.update(cx, |h, cx| {
        let Some(m) = h.models.trees.get_mut(&model) else {
            return;
        };
        let expanded = !m.is_expanded(key);
        let effects = m.set_expanded(key, expanded);
        if m.is_expanded(key) == expanded {
            h.call(
                "_expanded",
                vec![model.into(), key.into(), expanded.into(), "user".into()],
                cx,
            );
        }
        for k in effects.load {
            h.call("_load", vec![model.into(), k.into()], cx);
        }
        cx.notify();
    });
}

/// Open a menu at `position`.
pub fn open_menu(
    state: &Rc<RefCell<DockState>>,
    dock: &WeakEntity<DockView>,
    position: Point<Pixels>,
    entries: Vec<MenuEntry>,
    cx: &mut App,
) {
    let selected = entries.iter().position(|e| e.checked);
    state.borrow_mut().menu = Some(OpenMenu {
        position,
        entries,
        keyboard: MenuState::new(selected),
    });
    if let Some(dock) = dock.upgrade() {
        dock.update(cx, |_, cx| cx.notify());
    }
}

/// A list or tree bound to a model.
pub fn list(el: &Element, ctx: &Ctx, path: &str) -> AnyElement {
    let Element::List {
        model,
        tree,
        on_open,
        on_select,
        on_near_end,
        menu,
        menu_fn,
        row_actions,
        empty,
        grow,
        max_rows,
        columns,
        sort,
        on_sort,
        id: table_id,
        on_move,
    } = el
    else {
        return div().into_any_element();
    };
    let model = *model;
    // A table: the header goes above the rows, whatever their number.
    let table = (!columns.is_empty()).then(|| {
        let id = table_id.clone().unwrap_or_else(|| path.to_string());
        Table {
            actions: row_actions.len(),
            widths: column_widths(ctx.host, ctx.widget, &id, columns),
            columns: columns.clone(),
            id,
        }
    });
    let header = table
        .as_ref()
        .map(|t| table_header(ctx, t, sort.as_ref(), *on_sort));
    let with_header = |list: AnyElement, grows: bool| -> AnyElement {
        match header {
            Some(header) => div()
                .flex()
                .flex_col()
                .w_full()
                .min_h_0()
                .map(|d| if grows { d.flex_1() } else { d.flex_none() })
                .child(header)
                .child(list)
                .into_any_element(),
            None => list,
        }
    };
    let extra = RowExtra {
        table,
        on_move: on_move.filter(|_| !*tree),
    };
    let info = ListInfo {
        model,
        widget: ctx.widget.to_string(),
        on_open: *on_open,
        on_select: *on_select,
        menu: menu.clone(),
        menu_fn: *menu_fn,
        tree: *tree,
    };
    ctx.state.borrow_mut().lists.push(info.clone());
    let chrome = ctx.chrome;
    // A model that was never given items is empty.
    let m = ctx.host.models.trees.get(&model);
    let count = m.map_or(0, |m| m.visible_rows().len());
    if count == 0 {
        let d = div()
            .text_color(chrome.muted)
            .child(styled(ctx.host, empty));
        let fitted = max_rows.is_some();
        return with_header(
            match max_rows {
                // Fitted to its rows: the empty state takes one row, like a row.
                Some(_) => d
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(ctx.host.ui.row)
                    .px_2()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .into_any_element(),
                None => d.p_2().into_any_element(),
            },
            !fitted && *grow,
        );
    }
    let Some(m) = m else {
        return div().into_any_element();
    };
    let row_height = ctx.host.ui.row;
    let measured = if m.wraps {
        let look = crate::measured::Look {
            ui: ctx.host.ui,
            font: ctx.host.font.clone(),
            mono: ctx.host.mono.clone(),
            mono_size: ctx.host.mono_size,
            icon_family: ctx.host.icon_family.clone(),
        };
        Some(sync_measured(&mut ctx.state.borrow_mut(), model, m, look))
    } else {
        ctx.state.borrow_mut().measured.remove(&model);
        None
    };
    // Scroll to an item Lua revealed (the host selected it), once.
    if let Some(key) = &m.reveal
        && ctx.state.borrow().revealed.get(&model) != Some(&m.reveal_seq)
        && let Some(ix) = m.visible_rows().iter().position(|r| &r.key == key)
    {
        let mut state = ctx.state.borrow_mut();
        state.scroll_to_row(model, ix, true, row_height);
        state.revealed.insert(model, m.reveal_seq);
    }
    // And to the current item, when Lua asked for that.
    if m.current_seq > 0
        && ctx.state.borrow().current_scrolled.get(&model) != Some(&m.current_seq)
        && let Some(key) = &m.current
        && let Some(ix) = m.visible_rows().iter().position(|r| &r.key == key)
    {
        let mut state = ctx.state.borrow_mut();
        state.scroll_to_row(model, ix, false, row_height);
        state.current_scrolled.insert(model, m.current_seq);
    }
    let tree = *tree;
    let menu = Menu {
        items: menu.clone(),
        function: *menu_fn,
        row_actions: row_actions.clone(),
    };
    let on_near_end = *on_near_end;
    let host = ctx.entity.clone();
    let dock = ctx.dock.clone();
    let state = ctx.state.clone();
    if let Some(list_state) = measured {
        // Every row is drawn once to measure it, so the end is near when
        // the rows from the top of the view on (at least a row tall each)
        // come within 20 of it.
        let in_view = (list_state.viewport_bounds().size.height / row_height).ceil() as usize;
        let mut near_end = on_near_end.filter(|_| {
            list_state.logical_scroll_top().item_ix + in_view + 20 >= count
                && state.borrow().near_end.get(&model) != Some(&count)
        });
        let list = gpui::list(list_state.clone(), move |ix, _, cx: &mut App| {
            if let Some(handler) = near_end.take() {
                state.borrow_mut().near_end.insert(model, count);
                let host = host.clone();
                cx.defer(move |cx| host.update(cx, |h, cx| h.fire(handler, Value::Nil, cx)));
            }
            row(
                &host, &dock, &state, &info, tree, &menu, &extra, ix, row_height, cx,
            )
        })
        .w_full();
        if let Some(max) = max_rows {
            // As tall as its rows (measured, as they wrap), up to the
            // height of the first `max` of them (as last drawn; a row not
            // measured yet counts as one line).
            let cap: Pixels = (0..count.min(*max))
                .map(|i| {
                    list_state
                        .bounds_for_item(i)
                        .map_or(row_height, |b| b.size.height)
                })
                .fold(px(0.), |a, b| a + b);
            return with_header(
                list.with_sizing_behavior(gpui::ListSizingBehavior::Infer)
                    .flex_none()
                    .max_h(cap.max(row_height))
                    .into_any_element(),
                false,
            );
        }
        return if *grow {
            with_header(list.flex_1().min_h_0().into_any_element(), true)
        } else {
            with_header(
                list.h(row_height * count.min(12) as f32).into_any_element(),
                false,
            )
        };
    }
    let handle = ctx
        .state
        .borrow_mut()
        .scroll
        .entry(model)
        .or_default()
        .clone();
    let list = uniform_list(
        SharedString::from(format!("{}:{path}:list", ctx.widget)),
        count,
        move |range: std::ops::Range<usize>, _, cx: &mut App| {
            if let Some(handler) = on_near_end
                && range.end + 20 >= count
                && state.borrow().near_end.get(&model) != Some(&count)
            {
                state.borrow_mut().near_end.insert(model, count);
                let host = host.clone();
                cx.defer(move |cx| host.update(cx, |h, cx| h.fire(handler, Value::Nil, cx)));
            }
            range
                .map(|ix| {
                    row(
                        &host, &dock, &state, &info, tree, &menu, &extra, ix, row_height, cx,
                    )
                })
                .collect::<Vec<_>>()
        },
    )
    .track_scroll(&handle)
    .w_full();
    if let Some(max) = max_rows {
        with_header(
            list.flex_none()
                .h(row_height * count.min(*max) as f32)
                .into_any_element(),
            false,
        )
    } else if *grow {
        with_header(list.flex_1().min_h_0().into_any_element(), true)
    } else {
        // Not growing: as tall as its rows, up to a dozen.
        with_header(
            list.h(row_height * count.min(12) as f32).into_any_element(),
            false,
        )
    }
}

/// A count or a dot at the top right of a widget's dock tab: a small
/// pill in `badge_bg` (or its colour at 16%, as coloured badges are), or a
/// 6px dot.
fn tab_badge(host: &Host, badge: &gui_model::protocol::TabBadge, hl: Option<&str>) -> AnyElement {
    let chrome = host.chrome;
    let tok = crate::elements::token(&chrome, hl).or_else(|| {
        host.style(hl)
            .and_then(|s| s.fg)
            .map(crate::elements::color)
    });
    let at = div().absolute().top(px(5.)).right(px(2.));
    match badge {
        gui_model::protocol::TabBadge::Dot => at
            .size(px(6.))
            .rounded_full()
            .bg(tok.unwrap_or(chrome.panel_fg))
            .into_any_element(),
        gui_model::protocol::TabBadge::Count(text) => {
            let (bg, fg) = match tok {
                Some(c) => (crate::theme::alpha(c, 0.16), c),
                None => (chrome.badge_bg, chrome.panel_fg),
            };
            let h = (host.ui.small * 1.15).round();
            at.flex()
                .items_center()
                .justify_center()
                .h(h)
                .min_w(h)
                .px(px(3.))
                .rounded_full()
                .bg(bg)
                .text_color(fg)
                .text_size(host.ui.small * 0.85)
                .line_height(h)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(SharedString::from(text.clone()))
                .into_any_element()
        }
    }
}

/// A table's columns and their widths (`None`: the one that takes the
/// space left).
#[derive(Clone)]
struct Table {
    id: String,
    /// How many row actions the table has: room is kept for them.
    actions: usize,
    columns: Vec<Column>,
    widths: Vec<Option<Pixels>>,
}

/// What a list's rows need besides the list's own handlers.
struct RowExtra {
    table: Option<Table>,
    /// Rows drag to another place (`on_move`), in lists, not trees.
    on_move: Option<HandlerId>,
}

/// The room `n` row actions take at the end of a row.
fn actions_width(n: usize, row_height: Pixels) -> Pixels {
    (row_height - px(4.)) * n as f32 + px(2.) * n.saturating_sub(1) as f32
}

/// Space between a table's columns.
const COLUMN_GAP: f32 = 12.;
/// The narrowest a column can be dragged to.
const MIN_COLUMN: f32 = 32.;

/// Each column's width: what the user dragged it to, else its own, else
/// 120; one column (the first with `grow`, else the first without a
/// width, else the last) takes the space left instead.
fn column_widths(host: &Host, widget: &str, table: &str, cols: &[Column]) -> Vec<Option<Pixels>> {
    let grow = cols
        .iter()
        .position(|c| c.grow)
        .or_else(|| cols.iter().position(|c| c.width.is_none()))
        .unwrap_or(cols.len().saturating_sub(1));
    cols.iter()
        .enumerate()
        .map(|(i, c)| {
            (i != grow).then(|| {
                let key = gui_model::layout::column_key(widget, table, &c.key);
                px(host
                    .layout
                    .saved
                    .columns
                    .get(&key)
                    .copied()
                    .or(c.width)
                    .unwrap_or(120.))
            })
        })
        .collect()
}

/// Cells laid out in a table's columns, for its header and its rows alike
/// so they line up.
fn table_cells(widths: &[Option<Pixels>], mut cell: impl FnMut(usize) -> AnyElement) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(COLUMN_GAP))
        .overflow_hidden()
        .children(widths.iter().enumerate().map(|(i, w)| {
            let d = div().relative().h_full().flex().items_center().min_w_0();
            match w {
                Some(w) => d.w(*w).flex_none(),
                None => d.flex_1().min_w(px(MIN_COLUMN)),
            }
            .child(cell(i))
        }))
}

/// One cell's text: cut off with an ellipsis, numbers at the end.
fn cell_text(host: &Host, spans: &[Span], align_end: bool, fill: Option<gpui::Hsla>) -> AnyElement {
    let mono = crate::elements::any_mono(spans);
    div()
        .w_full()
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .when(align_end, |d| d.text_right())
        .when_some(host.mono.clone().filter(|_| mono), |d, f| d.font(f))
        .child(if mono {
            crate::elements::styled_in_mono(host, spans, fill)
        } else {
            styled_on(host, spans, fill)
        })
        .into_any_element()
}

/// A table's header: the column labels in `muted` medium weight over a
/// hairline. A click sorts (`on_sort`), with an arrow on the sorted
/// column; the edge between two columns drags to resize them (a
/// double-click puts the width back).
fn table_header(
    ctx: &Ctx,
    t: &Table,
    sort: Option<&(String, bool)>,
    on_sort: Option<HandlerId>,
) -> AnyElement {
    let chrome = ctx.chrome;
    let ui = ctx.host.ui;
    let header_id = format!("{}:{}:header", ctx.widget, t.id);
    let cells = table_cells(&t.widths, |i| {
        let col = &t.columns[i];
        let sorted = sort.filter(|(k, _)| *k == col.key).map(|(_, desc)| *desc);
        let mut label = div()
            .id(SharedString::from(format!("{header_id}:{i}")))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .w_full()
            .min_w_0()
            .h_full()
            .when(col.align_end, |d| d.justify_end())
            .child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(styled(ctx.host, &col.label)),
            )
            .when_some(sorted, |d, desc| {
                d.child(crate::elements::icon_sized(
                    ctx.host,
                    if desc { "chevron-down" } else { "chevron-up" },
                    px(12.),
                    chrome.muted,
                ))
            });
        if let Some(handler) = on_sort {
            let host = ctx.entity.clone();
            let key = col.key.clone();
            let desc = sorted == Some(false);
            label = label
                .cursor_pointer()
                .hover(move |s| s.text_color(chrome.panel_fg))
                .on_click(move |_, _, cx| {
                    let args = Value::Map(vec![
                        ("key".into(), key.as_str().into()),
                        ("desc".into(), desc.into()),
                    ]);
                    host.update(cx, |h, cx| h.fire(handler, args, cx));
                });
        }
        let mut cell = div().w_full().h_full().child(label);
        if let Some(width) = t.widths[i] {
            let save = gui_model::layout::column_key(ctx.widget, &t.id, &col.key);
            let state = ctx.state.clone();
            let host = ctx.entity.clone();
            let reset = save.clone();
            let group = SharedString::from(format!("{header_id}:{i}:grip"));
            let accent = chrome.accent;
            cell = cell.child(
                div()
                    .id(group.clone())
                    .group(group.clone())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-(COLUMN_GAP / 2. + 3.)))
                    .w(px(6.))
                    .flex()
                    .justify_center()
                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                    .child(
                        div()
                            .w(px(1.))
                            .h_full()
                            .group_hover(group, move |s| s.bg(accent)),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_drag(DraggedColumn, move |_, _, window, cx| {
                        state.borrow_mut().col_drag =
                            Some((save.clone(), window.mouse_position().x, width));
                        cx.new(|_| crate::panes::NoPreview)
                    })
                    .on_click(move |e: &gpui::ClickEvent, _, cx| {
                        if e.click_count() == 2 {
                            host.update(cx, |h, cx| {
                                if h.layout.saved.columns.remove(&reset).is_some() {
                                    h.layout_changed(cx);
                                }
                            });
                        }
                    }),
            );
        }
        cell.into_any_element()
    });
    // Resizing: the column follows the pointer; the width is saved when
    // the button goes up, wherever that is.
    let on_drag_move = {
        let (state, host, dock) = (ctx.state.clone(), ctx.entity.clone(), ctx.dock.clone());
        move |e: &gpui::DragMoveEvent<DraggedColumn>, _: &mut Window, cx: &mut App| {
            let Some((key, x, width)) = state.borrow().col_drag.clone() else {
                return;
            };
            let w = (width + (e.event.position.x - x)).max(px(MIN_COLUMN));
            host.update(cx, |h, _| {
                h.layout.saved.columns.insert(key, f32::from(w).round());
            });
            dock.update(cx, |_, cx| cx.notify()).ok();
        }
    };
    let end_drag = {
        let (state, host) = (ctx.state.clone(), ctx.entity.clone());
        gpui::canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let (state, host) = (state.clone(), host.clone());
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase != gpui::DispatchPhase::Capture || state.borrow().col_drag.is_none() {
                        return;
                    }
                    state.borrow_mut().col_drag = None;
                    host.update(cx, |h, cx| h.layout_changed(cx));
                });
            },
        )
        .absolute()
        .size_0()
    };
    div()
        .id(SharedString::from(header_id))
        .relative()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .w_full()
        .h(ui.row)
        .pl(px(8.))
        .pr(px(8.))
        .text_size(ui.small)
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(chrome.muted)
        .border_b_1()
        .border_color(chrome.border)
        .gap(px(6.))
        .child(end_drag)
        .child(cells)
        .when(t.actions > 0, |d| {
            d.child(div().flex_none().w(actions_width(t.actions, ui.row)))
        })
        .on_drag_move(on_drag_move)
        .into_any_element()
}

/// A table column's edge being dragged (what's dragged is in
/// `DockState::col_drag`).
struct DraggedColumn;

/// A list row being dragged to another place (`on_move`).
#[derive(Clone)]
struct DraggedRow {
    model: u64,
    key: String,
    ix: usize,
}

/// A measured list's state, brought up to date with its model.
fn sync_measured(
    state: &mut DockState,
    model: u64,
    m: &gui_model::model::TreeModel,
    look: crate::measured::Look,
) -> ListState {
    let entry = state
        .measured
        .entry(model)
        .or_insert_with(|| MeasuredList::new(m, look.clone()));
    entry.sync(m, &look);
    entry.state.clone()
}

/// What a key the widget declared does.
enum KeyTarget {
    /// One of the widget's `keys`.
    Widget(String),
    /// A button's, select's or row action's: its handler and argument.
    Handler(HandlerId, Value),
}

/// A list's context menu (fixed entries, or a Lua function that makes
/// them) and its row actions.
#[derive(Clone)]
struct Menu {
    items: Vec<MenuItem>,
    function: Option<HandlerId>,
    row_actions: Vec<MenuItem>,
}

/// The width of the current item's accent edge (`model:set_current`).
const CURRENT_EDGE: f32 = 3.;

#[allow(clippy::too_many_arguments)]
fn row(
    host_entity: &Entity<Host>,
    dock: &WeakEntity<DockView>,
    state: &Rc<RefCell<DockState>>,
    info: &ListInfo,
    tree: bool,
    menu: &Menu,
    extra: &RowExtra,
    ix: usize,
    row_height: Pixels,
    cx: &App,
) -> AnyElement {
    let host = host_entity.read(cx);
    let chrome = host.chrome;
    let model = info.model;
    let Some(m) = host.models.trees.get(&model) else {
        return div().into_any_element();
    };
    let Some(row) = m.visible_rows().get(ix).cloned() else {
        return div().into_any_element();
    };
    let Some(item) = m.item(&row.key) else {
        return div().into_any_element();
    };
    let selected = host.selection.get(&model) == Some(&row.key);
    let current = m.current.as_ref() == Some(&row.key);
    let expandable = tree && item.has_children;
    let expanded = m.is_expanded(&row.key);
    let loading = m.is_loading(&row.key);
    let key = row.key.clone();

    // With more than one list (a split), only the keyboard's list shows a
    // focused selection, so the keyboard's place is clear.
    let focused = {
        let state = state.borrow();
        state.rows_focused && state.keyboard_list().is_none_or(|l| l.model == model)
    };
    // On a selected row, text is kept readable on the selection's fill:
    // `desc` and muted chunks especially.
    let (fill, muted) = match (selected, focused) {
        (true, true) => (Some(chrome.selection_bg), chrome.selection_muted),
        (true, false) => (
            Some(chrome.selection_inactive_bg),
            chrome.selection_inactive_muted,
        ),
        (false, _) if current => (
            Some(chrome.current_bg),
            crate::theme::readable_either(chrome.muted, chrome.current_bg, 4.5),
        ),
        (false, _) => (None, chrome.muted),
    };
    // Rows sit 4px in from the dock's edges so selections read as rounded
    // shapes; each level of a tree indents 12px, with a guide line.
    const INDENT: f32 = 12.;
    let base_pad = if tree { 4. } else { 8. };
    // The current item's mark is a thick accent edge on the row's left,
    // part of its rounded shape; a focused selection has a hairline all
    // round. The padding gives back what the edges take, so the text
    // doesn't move as a row becomes selected or current.
    let edge = if selected && focused { 1. } else { 0. };
    let left_edge = if current { CURRENT_EDGE } else { edge };
    // A wrapping row grows with its text: lines of `line` height, padded
    // so the first sits where a one-line row's text would, with the icon,
    // chevron, actions and badge beside it.
    let wrap = item.wrap;
    let line = (host.ui.text * 1.25).round();
    let lead = move |e: AnyElement| -> AnyElement {
        if wrap {
            div()
                .flex_none()
                .h(line)
                .flex()
                .items_center()
                .child(e)
                .into_any_element()
        } else {
            e
        }
    };
    let mut el = div()
        .id(SharedString::from(format!("row-{model}-{key}")))
        .relative()
        .flex()
        .flex_row()
        .gap(px(6.))
        .w_full()
        .pl(px(base_pad + INDENT * row.depth as f32 - left_edge))
        .pr(px(8. - edge))
        .rounded(crate::theme::RADIUS_ROW)
        .overflow_hidden()
        .cursor_pointer()
        .map(|d| {
            if wrap {
                d.items_start()
                    .min_h(row_height)
                    .py(((row_height - line) / 2.).max(px(2.)))
                    .line_height(line)
            } else {
                d.items_center().h(row_height).whitespace_nowrap()
            }
        })
        .when(selected && focused, |d| {
            d.bg(chrome.selection_bg)
                .text_color(chrome.selection_fg)
                .border_1()
                .border_color(chrome.accent_line)
        })
        .when(selected && !focused, |d| d.bg(chrome.selection_inactive_bg))
        // Remember where the selected row is, for a menu opened with the
        // keyboard.
        .when(selected, |d| {
            let state = state.clone();
            d.child(
                gpui::canvas(
                    move |bounds, _, _| {
                        state.borrow_mut().row_bounds.insert(model, bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
        })
        .when(!selected && !current, |d| {
            d.hover(move |s| s.bg(chrome.hover_bg))
        })
        // The current item (the symbol under the cursor, the paused
        // frame): an accent tint and a thick accent edge at the row's
        // left, inside its rounded shape. It's apart from the selection
        // (a fill and a hairline, where the keyboard is) and from hover,
        // and shows with either.
        .when(current, |d| {
            d.border_l(px(CURRENT_EDGE)).border_color(chrome.accent)
        })
        .when(current && !selected, |d| {
            let hover = crate::theme::mix(chrome.current_bg, chrome.panel_fg, 0.06);
            d.bg(chrome.current_bg).hover(move |s| s.bg(hover))
        });
    if tree {
        for depth in 0..row.depth {
            el = el.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(base_pad + 7.5 + INDENT * depth as f32 - left_edge))
                    .w(px(1.))
                    .bg(chrome.border),
            );
        }
        let chevron = if expanded {
            crate::elements::CHEVRON_DOWN
        } else {
            crate::elements::CHEVRON_RIGHT
        };
        el = el.child(lead(
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .when(loading, |d| d.opacity(0.5))
                .when(expandable, |d| {
                    d.child(crate::elements::icon_sized(
                        host,
                        chevron,
                        px(14.),
                        chrome.muted,
                    ))
                })
                .into_any_element(),
        ));
    }
    // A spinner while it's busy, in the icon's place.
    let icon_el = if item.busy {
        Some(
            div()
                .w(host.ui.icon)
                .flex_none()
                .flex()
                .justify_center()
                .child(crate::elements::spinner(host.ui.icon, chrome.accent))
                .into_any_element(),
        )
    } else {
        item.icon
            .as_ref()
            .map(|glyph| icon(host, glyph, item.icon_hl.as_deref(), chrome.panel_fg))
    };
    if let Some(t) = &extra.table {
        // A table's row: its cells in the columns, the icon in the first.
        let mut icon_el = icon_el;
        el = el.child(table_cells(&t.widths, |i| {
            let col = &t.columns[i];
            let spans = item.cells.get(&col.key).cloned().unwrap_or_default();
            let text = cell_text(host, &spans, col.align_end, fill);
            match icon_el.take().filter(|_| i == 0) {
                Some(icon) => div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .min_w_0()
                    .child(icon)
                    .child(text)
                    .into_any_element(),
                None => text,
            }
        }));
    } else {
        if let Some(icon) = icon_el {
            el = el.child(lead(icon));
        }
        // `mono` sets the item's own text in the editor's font; its desc stays
        // in the UI font.
        let text: Vec<Span> = if item.mono {
            item.text
                .iter()
                .map(|s| Span {
                    mono: true,
                    ..s.clone()
                })
                .collect()
        } else {
            item.text.clone()
        };
        if wrap {
            // One paragraph: the text, then the desc in muted, wrapping
            // together.
            let mut spans = text;
            if !item.desc.is_empty() {
                spans.push(Span::plain("  "));
                spans.extend(item.desc.iter().map(|s| Span {
                    hl: s.hl.clone().or_else(|| Some("gui.muted".into())),
                    ..s.clone()
                }));
            }
            el = el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(styled_on(host, &spans, fill)),
            );
        } else {
            // The label shrinks (with an ellipsis) only once the description,
            // which takes the space left over, is gone. Truncation measures
            // the text in its container's font, so mono text goes in a mono
            // container to be cut with an ellipsis in the right place.
            let mono = crate::elements::any_mono(&text);
            el = el.child(
                div()
                    .flex_shrink(1.)
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .when_some(host.mono.clone().filter(|_| mono), |d, f| d.font(f))
                    .child(if mono {
                        crate::elements::styled_in_mono(host, &text, fill)
                    } else {
                        styled_on(host, &text, fill)
                    }),
            );
        }
        el = if wrap {
            el
        } else if item.desc.is_empty() {
            el.child(div().flex_1())
        } else {
            el.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(muted)
                    .map(|d| {
                        if crate::elements::any_mono(&item.desc)
                            && let Some(f) = host.mono.clone()
                        {
                            d.font(f)
                                .child(crate::elements::styled_in_mono(host, &item.desc, fill))
                        } else {
                            d.child(styled_on(host, &item.desc, fill))
                        }
                    }),
            )
        };
    }
    // Row actions: icon buttons on the hovered and the selected row.
    let actions: Vec<&MenuItem> = menu
        .row_actions
        .iter()
        .filter(|a| action_applies(a, item))
        .collect();
    if !actions.is_empty() {
        let group = SharedString::from(format!("row-{model}-{key}"));
        let mut bar = div()
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(2.))
            .when(!selected, |d| {
                d.invisible().group_hover(group.clone(), |s| s.visible())
            });
        for (i, action) in actions.into_iter().enumerate() {
            let glyph = action.icon.clone().unwrap_or_else(|| "circle".into());
            let fg = if selected && focused {
                chrome.selection_fg
            } else {
                chrome.muted
            };
            let tip = spans_text(&action.label);
            let mut b = div()
                .id(SharedString::from(format!("row-{model}-{key}-action{i}")))
                .flex()
                .items_center()
                .justify_center()
                .size(row_height - px(4.))
                .rounded(crate::theme::RADIUS_SM)
                .child(crate::elements::icon_sized(host, &glyph, px(14.), fg))
                .tooltip(crate::elements::tooltip_with_key(
                    tip,
                    action.key.as_deref(),
                    chrome,
                ));
            if action.disabled {
                b = b.opacity(0.45);
            } else if let Some(handler) = action.on_click {
                let (host, key) = (host_entity.clone(), key.clone());
                b = b
                    .cursor_pointer()
                    .hover(move |s| s.bg(chrome.hover_bg))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        host.update(cx, |h, cx| h.fire(handler, args_key(&key), cx));
                    });
            }
            bar = bar.child(b);
        }
        el = match &extra.table {
            // A table keeps room for all its actions at the end of every
            // row (and its header), so the columns line up.
            Some(t) => el.group(group).child(
                div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    .w(actions_width(t.actions, row_height))
                    .child(bar),
            ),
            None => el.group(group).child(lead(bar.into_any_element())),
        };
    }
    if !item.badge.is_empty() && extra.table.is_none() {
        // Badges are short codes (git status letters, counts): monospace.
        // They can hold icons and status dots too.
        el = el.child(lead(
            div()
                .flex_none()
                .when_some(host.mono.clone(), |d, f| d.font(f))
                .text_size(host.ui.small)
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(crate::elements::rich_on(
                    host,
                    &item.badge,
                    chrome.panel_fg,
                    &format!("row-{model}-{key}-badge"),
                    fill,
                ))
                .into_any_element(),
        ));
    }
    if let Some(tip) = &item.tooltip {
        el = el.tooltip(crate::elements::tooltip(tip.clone(), chrome));
    }
    {
        let (host, dock, state, info, key) = (
            host_entity.clone(),
            dock.clone(),
            state.clone(),
            info.clone(),
            key.clone(),
        );
        el = el.on_click(move |e: &gpui::ClickEvent, window, cx| {
            if let Some(dock) = dock.upgrade() {
                // The keyboard goes to the rows, in Normal mode.
                dock.update(cx, |d, cx| d.stop_on_rows(cx));
                let handle = dock.read(cx).focus_handle.clone();
                handle.focus(window, cx);
            }
            state.borrow_mut().active_list = Some(info.clone());
            select(&host, &info, &key, cx);
            if expandable && e.click_count() < 2 {
                toggle(&host, model, &key, cx);
            } else {
                open(&host, &info, &key, Via::of_clicks(e.click_count()), cx);
            }
        });
    }
    if let Some(handler) = extra.on_move {
        // Dragging a row to another: it takes that row's place, so the
        // line shows on the side it goes in on.
        let accent = chrome.accent;
        let label = spans_text(&item.text);
        let host = host_entity.clone();
        let target = key.clone();
        el = el
            .on_drag(
                DraggedRow {
                    model,
                    key: key.clone(),
                    ix,
                },
                move |_, _, window, cx| {
                    cx.new(|_| crate::elements::DragGhost::new(label.clone(), chrome, window))
                },
            )
            .drag_over::<DraggedRow>(move |s, d, _, _| {
                if d.model != model || d.ix == ix {
                    s
                } else if d.ix < ix {
                    s.border_b_2().border_color(accent)
                } else {
                    s.border_t_2().border_color(accent)
                }
            })
            .on_drop(move |d: &DraggedRow, _, cx| {
                if d.model != model || d.ix == ix {
                    return;
                }
                let args = Value::Map(vec![
                    ("key".into(), d.key.as_str().into()),
                    ("index".into(), (ix as u64 + 1).into()),
                    ("target".into(), target.as_str().into()),
                ]);
                host.update(cx, |h, cx| h.fire(handler, args, cx));
            });
    }
    if !menu.items.is_empty() || menu.function.is_some() {
        let (host, dock, state, info, menu) = (
            host_entity.clone(),
            dock.clone(),
            state.clone(),
            info.clone(),
            menu.clone(),
        );
        el = el.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
            select(&host, &info, &key, cx);
            if let Some(function) = menu.function {
                // Ask Lua for this item's menu; it opens when the answer
                // comes (see DockView::render).
                state.borrow_mut().pending_menu = Some(PendingMenu {
                    widget: info.widget.clone(),
                    key: key.clone(),
                    position: e.position,
                    keyboard: false,
                });
                host.update(cx, |h, cx| {
                    h.menu_reply = None;
                    h.fire(function, args_key(&key), cx);
                });
                return;
            }
            let entries = menu
                .items
                .iter()
                .map(|i| MenuEntry::of_item(i, &key))
                .collect();
            open_menu(&state, &dock, e.position, entries, cx);
        });
    }
    el.into_any_element()
}

impl DockView {
    pub fn new(
        side: Side,
        host: Entity<Host>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&host, window, |this: &mut Self, host, window, cx| {
            // However the dock closed (its shortcut, its title bar button,
            // `:Gpui toggle`, `q`, a plugin's `widget:hide()`), the keyboard
            // can't stay in it out of sight: the editor has it back. A dock
            // without it leaves it where it is.
            if !host.read(cx).layout.visible(this.side)
                && this.focus_handle.contains_focused(window, cx)
            {
                cx.emit(DockEvent::FocusEditor);
            }
            cx.notify();
        })
        .detach();
        // A Neovim window in the dock changes when Neovim redraws, not on
        // every frame the editor draws (smooth scrolling the editor, its
        // cursor blinking).
        if let Some(editor) = host.read(cx).editor() {
            cx.observe(&editor, |this: &mut Self, editor, cx| {
                if !this.state.borrow().has_view {
                    return;
                }
                let key = editor.read(cx).external_redraw_key();
                if key.is_none() || key != this.editor_seen {
                    this.editor_seen = key;
                    cx.notify();
                }
            })
            .detach();
        }
        let focus_handle = cx.focus_handle();
        // Once the keyboard leaves the dock, half-typed Normal-mode keys
        // are forgotten.
        cx.on_focus_out(&focus_handle, window, |this: &mut Self, _, _, _| {
            this.want = None;
            this.ctrl_o = None;
            this.pending = Pending::None;
            this.held.clear();
            this.held_timer = None;
        })
        .detach();
        DockView {
            side,
            host,
            focus_handle,
            state: Rc::default(),
            field_handlers: Rc::default(),
            field_subscriptions: HashMap::new(),
            main_field: None,
            fields_synced: None,
            want: None,
            stops: HashMap::new(),
            ctrl_o: None,
            pending: Pending::None,
            repeat: false,
            held: Vec::new(),
            held_timer: None,
            cmdline: None,
            editor_seen: None,
            focus_reported: None,
            focus_attach: 0,
            focus_hides: 0,
            find: Default::default(),
        }
    }

    /// Tell Lua when the keyboard comes into or leaves the active widget
    /// (`on_focus`, `on_blur`): the dock or one of its fields has focus, or
    /// the cursor is in a Neovim window the widget shows.
    fn report_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        let now = focused
            .then(|| {
                self.host
                    .read(cx)
                    .layout
                    .active(self.side)
                    .map(str::to_string)
            })
            .flatten();
        let host = self.host.read(cx);
        let hides = |id: &Option<String>| {
            id.as_ref()
                .and_then(|id| host.hides.get(id))
                .copied()
                .unwrap_or(0)
        };
        if host.attaches != self.focus_attach || hides(&self.focus_reported) != self.focus_hides {
            self.focus_attach = host.attaches;
            self.focus_reported = None;
        }
        if now == self.focus_reported {
            return;
        }
        self.focus_hides = hides(&now);
        let before = std::mem::replace(&mut self.focus_reported, now.clone());
        let host = self.host.clone();
        cx.defer(move |cx| {
            host.update(cx, |h, cx| {
                if let Some(id) = before {
                    h.call("_focused", vec![id.into(), false.into()], cx);
                }
                if let Some(id) = now {
                    h.call("_focused", vec![id.into(), true.into()], cx);
                }
            })
        });
    }

    /// Make sure the active widget's text fields exist and match its tree.
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let Some(widget) = host.layout.active(self.side).map(str::to_string) else {
            self.main_field = None;
            self.fields_synced = None;
            return;
        };
        let synced = (
            widget.clone(),
            host.trees_changed,
            chrome,
            host.mono.clone(),
        );
        if self.fields_synced.as_ref() == Some(&synced) {
            return;
        }
        self.fields_synced = Some(synced);
        let mut found = Vec::new();
        if let Some(tree) = host.widgets.get(&widget).and_then(|w| w.tree.as_ref()) {
            tree.visit(&mut |el| {
                if let Element::Input {
                    key,
                    value,
                    placeholder,
                    multiline,
                    on_change,
                    on_submit,
                    autofocus,
                    mono,
                    clear_on_submit,
                    history,
                    ..
                } = el
                {
                    found.push((
                        input_name(&widget, key),
                        value.clone(),
                        spans_text(placeholder),
                        *multiline,
                        FieldHandlers {
                            on_change: *on_change,
                            on_submit: *on_submit,
                        },
                        *autofocus,
                        (*mono, *clear_on_submit, history.clone()),
                    ));
                }
            });
        }
        self.main_field = None;
        // Fields the widget no longer has go.
        let prefix = input_name(&widget, "");
        let keep: std::collections::HashSet<String> = found.iter().map(|f| f.0.clone()).collect();
        let gone: Vec<String> = self
            .state
            .borrow()
            .inputs
            .keys()
            .filter(|k| k.starts_with(&prefix) && !keep.contains(*k))
            .cloned()
            .collect();
        for name in gone {
            self.state.borrow_mut().inputs.remove(&name);
            self.field_subscriptions.remove(&name);
            self.field_handlers.borrow_mut().remove(&name);
        }
        let mono_font = host.mono.clone();
        for (name, value, placeholder, multiline, handlers, autofocus, (mono, clear, history)) in
            found
        {
            self.field_handlers
                .borrow_mut()
                .insert(name.clone(), handlers);
            let existing = self.state.borrow().inputs.get(&name).cloned();
            let field = match existing {
                Some(f) => f,
                None => {
                    let f = cx.new(|cx| {
                        let mut f = TextField::new(multiline, chrome, cx);
                        f.pass_chords = true;
                        f
                    });
                    let handlers = self.field_handlers.clone();
                    let host = self.host.clone();
                    let sub_name = name.clone();
                    let sub = cx.subscribe_in(
                        &f,
                        window,
                        move |this, _, event: &FieldEvent, window, cx| {
                            let h = handlers
                                .borrow()
                                .get(&sub_name)
                                .copied()
                                .unwrap_or_default();
                            let (handler, text) = match event {
                                FieldEvent::Changed(t) => (h.on_change, t),
                                FieldEvent::Submitted(t) => (h.on_submit, t),
                                // Esc: Normal mode, on this field.
                                FieldEvent::Cancelled => {
                                    this.enter_normal(&sub_name, true, window, cx);
                                    return;
                                }
                            };
                            if let Some(handler) = handler {
                                let text = text.clone();
                                host.update(cx, |h, cx| h.fire(handler, text.into(), cx));
                            }
                        },
                    );
                    self.field_subscriptions.insert(name.clone(), sub);
                    self.state
                        .borrow_mut()
                        .inputs
                        .insert(name.clone(), f.clone());
                    f
                }
            };
            field.update(cx, |f, cx| {
                f.multiline = multiline;
                f.chrome = chrome;
                f.font = mono.then(|| mono_font.clone()).flatten();
                f.clear_on_submit = clear;
                f.set_history(history);
                f.placeholder = placeholder.into();
                if value != f.last_value {
                    if let Some(v) = &value {
                        f.set_text(v.clone(), cx);
                    }
                    f.last_value = value;
                }
            });
            if autofocus && self.main_field.is_none() {
                self.main_field = Some(name);
            }
        }
    }

    fn tab_bar(&self, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let ui = host.ui;
        let side = self.side;
        let ids: Vec<String> = host
            .layout
            .widgets(side)
            .into_iter()
            .map(str::to_string)
            .collect();
        let active = host.layout.active(side).map(str::to_string);
        // The active tab's underline is the accent while the dock has the
        // keyboard, and quiet otherwise.
        let underline = if focused {
            chrome.accent
        } else {
            chrome.border_strong
        };
        let mut bar = div()
            .id(SharedString::from(format!("tabbar-{}", side.name())))
            .flex()
            .flex_row()
            .flex_none()
            .items_stretch()
            .h(ui.tab_bar)
            .px(px(6.))
            .gap(px(2.))
            .bg(chrome.tabbar_bg)
            .text_color(chrome.tab_fg)
            .border_b_1()
            .border_color(chrome.border)
            .overflow_x_scroll();
        if ids.is_empty() {
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .text_color(chrome.tab_fg)
                    .child(format!("{} panel", capitalize(side.name()))),
            );
        }
        for id in ids.iter() {
            let Some(w) = host.widgets.get(id) else {
                continue;
            };
            let selected = active.as_deref() == Some(id.as_str());
            let title = spans_text(&w.spec.title);
            let (click_host, id_click) = (self.host.clone(), id.clone());
            let tab_group = SharedString::from(format!("tab-group-{id}"));
            let mut tab = div()
                .id(SharedString::from(format!("tab-{id}")))
                .group(tab_group.clone())
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .flex_none()
                .whitespace_nowrap()
                .cursor_pointer()
                .font_weight(gpui::FontWeight::MEDIUM)
                .when(selected, |t| {
                    t.text_color(chrome.tab_active_fg).child(
                        div()
                            .absolute()
                            .bottom(px(-1.))
                            .left(px(8.))
                            .right(px(8.))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(underline),
                    )
                })
                .hover(move |s| s.text_color(chrome.tab_active_fg))
                .on_click(move |_, _, cx| {
                    click_host.update(cx, |h, cx| h.activate_in(side, &id_click, cx));
                });
            // Icon-only, named in a tooltip, so more tabs fit. A widget
            // without an icon shows its title instead.
            let fg = if selected {
                chrome.tab_active_fg
            } else {
                chrome.tab_fg
            };
            tab = match &w.spec.icon {
                Some(glyph) => tab
                    .px(px(8.))
                    .tooltip(crate::elements::tooltip_with_key(
                        title.clone(),
                        host.shortcuts
                            .get(&format!("focus-{id}"))
                            .map(String::as_str),
                        chrome,
                    ))
                    .child(match crate::icons::get(glyph) {
                        Some(_) => gpui::svg()
                            .path(crate::icons::path(glyph))
                            .flex_none()
                            .size(ui.icon)
                            .text_color(fg)
                            .group_hover(tab_group, |s| s.text_color(chrome.tab_active_fg))
                            .into_any_element(),
                        None => crate::elements::glyph(host, glyph.clone())
                            .text_size(ui.icon)
                            .into_any_element(),
                    }),
                None => tab.child(title),
            };
            if let Some(badge) = &w.spec.badge {
                tab = tab.child(tab_badge(host, badge, w.spec.badge_hl.as_deref()));
            }
            bar = bar.child(tab);
        }
        bar.into_any_element()
    }

    /// What a key the widget declares does: one of its own `keys` (to
    /// Lua's `_key`), or a button's, select's or row action's `key` (its
    /// handler and argument), where Normal mode is ([`mode::keys_on`]).
    fn key_target(&self, lhs: &str, cx: &App) -> Option<KeyTarget> {
        let host = self.host.read(cx);
        let widget = host.layout.active(self.side)?;
        let w = host.widgets.get(widget)?;
        let on = mode::keys_on(&self.stop(cx), lhs);
        if on.controls && w.spec.keys.iter().any(|key| key == lhs) {
            return Some(KeyTarget::Widget(widget.to_string()));
        }
        let keyboard = self.state.borrow().keyboard_list().map(|l| l.model);
        element_key(w.tree.as_ref()?, lhs, host, keyboard, on)
            .map(|(handler, args)| KeyTarget::Handler(handler, args))
    }

    /// Whether the widget declares the key.
    fn takes_key(&self, lhs: &str, cx: &App) -> bool {
        self.key_target(lhs, cx).is_some()
    }

    /// Press a key the widget declares; returns whether it does.
    fn widget_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        match self.key_target(lhs, cx) {
            Some(KeyTarget::Widget(widget)) => {
                let lhs = lhs.to_string();
                self.host.update(cx, |h, cx| {
                    h.call("_key", vec![widget.into(), lhs.into()], cx)
                });
                true
            }
            Some(KeyTarget::Handler(handler, args)) => {
                self.host.update(cx, |h, cx| h.fire(handler, args, cx));
                true
            }
            None => false,
        }
    }

    /// Keys while the dock has focus.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        // The find field has the keyboard: it takes its own keys.
        if self.find_has_keyboard(window, cx) {
            return;
        }
        // A text field in the widget has the keyboard: Insert mode.
        if !self.focus_handle.is_focused(window) {
            self.insert_key(k, window, cx);
            return;
        }
        let plain = keystroke_to_nvim(k, false).or_else(|| {
            k.key_char
                .clone()
                .filter(|c| !c.is_empty())
                .map(|c| crate::input::escape_text(&c))
        });
        // Alt+letter is a character on macOS (Option+E types é), so it's
        // text unless the widget or a button asks for the chord (`<M-c>`).
        let meta = keystroke_to_nvim(k, true).filter(|m| plain.as_ref() != Some(m));
        let lhs = match (meta, plain) {
            (Some(m), _) if self.takes_key(&m, cx) => m,
            (_, Some(p)) => p,
            (Some(m), None) => m,
            (None, None) => return,
        };
        // A plain space comes as the character it types: here it's the
        // key, as lists, entries and toggles name it. Ctrl+[ is Esc, as in
        // Vim: every key below that matches Esc takes it too.
        let lhs = match lhs.as_str() {
            " " => "<Space>".to_string(),
            "<C-[>" => "<Esc>".to_string(),
            _ => lhs,
        };
        cx.stop_propagation();
        self.repeat = event.is_held;
        if self.state.borrow().menu.is_none() || self.menu_key(&lhs, window, cx) {
            self.press_mapped(&lhs, Some(k), window, cx);
        }
        self.repeat = false;
        // After Ctrl+O, Insert mode comes back once the key is done.
        self.end_ctrl_o(window, cx);
    }

    /// A key pressed while the dock has the keyboard (and no menu is open),
    /// or picked from the key help (`k` is `None` then).
    fn press(
        &mut self,
        lhs: &str,
        k: Option<&gpui::Keystroke>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Every key ends a two-key command, or is its second key.
        let pending = std::mem::take(&mut self.pending);
        // The second key of `<C-w>l` or `gt`.
        if self.prefix_key(lhs, pending, cx) {
            return;
        }
        // On a stop: its Normal-mode keys (a field's motions, `i`, `cc`;
        // Enter on a toggle; j/k).
        let stop = self.stop(cx);
        match &stop {
            Stop::Field(name) if self.field_normal_key(lhs, name, pending, window, cx) => return,
            Stop::Control(_) | Stop::Entry(_) if self.stop_key(lhs, &stop, cx) => return,
            _ => {}
        }
        // The widget's own keys first, then its buttons', selects' and row
        // actions'.
        if self.widget_key(lhs, cx) {
            return;
        }
        // Then copying from a log, or letting go of its selection.
        if self.log_key(lhs, cx) {
            return;
        }
        // Then the dock's own: back to the editor, switching tabs, menus,
        // the key help.
        if self.dock_key(lhs, pending, window, cx) {
            return;
        }
        // The user's keys for the app's docks and panels.
        if self.app_key(lhs, cx) {
            return;
        }
        // An app shortcut (Cmd+B) the widget didn't take: on to the
        // workspace, which hands it to Neovim's mappings.
        if k.is_some_and(crate::input::is_shortcut) {
            cx.propagate();
            return;
        }
        // A Ctrl or Alt chord the panel doesn't use, with a Normal-mode
        // mapping (`<C-h>` to `gui.wincmd("h")`): it runs as in the editor
        // (#375).
        if self.mapped_chord(lhs, cx) {
            return;
        }
        match stop {
            Stop::Rows => self.list_key(lhs, pending, cx),
            // Elsewhere, the scrolling keys still scroll what the widget
            // shows (the Agent panel's thread above its prompt).
            Stop::Field(_) | Stop::Control(_) | Stop::Entry(_) => self.md_key(lhs, pending, cx),
        }
    }

    /// The second key of a dock command: `<C-w>` and a direction, `gt` and
    /// `gT`. Returns whether the key was one.
    fn prefix_key(&mut self, lhs: &str, pending: Pending, cx: &mut Context<Self>) -> bool {
        match pending {
            Pending::Wincmd => {
                let side = self.side;
                self.host.update(cx, |h, cx| h.wincmd(Some(side), lhs, cx));
                true
            }
            Pending::G if matches!(lhs, "t" | "T") => {
                self.cycle_tab(lhs == "t", cx);
                true
            }
            _ => false,
        }
    }

    /// Keys every dock has, after the widget's own. Returns whether the key
    /// was one.
    fn dock_key(
        &mut self,
        lhs: &str,
        pending: Pending,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match lhs {
            // After Ctrl+O, as in Vim: back to Insert mode
            // ([`Self::end_ctrl_o`]).
            "<Esc>" if self.ctrl_o.is_some() => {}
            "<Esc>" => cx.emit(DockEvent::FocusEditor),
            "<C-w>" => self.pending = Pending::Wincmd,
            // The start of `gt` (and of a list's `gg`, which the list
            // finishes).
            "g" if pending != Pending::G => self.pending = Pending::G,
            "<C-PageDown>" | "<C-Tab>" => self.cycle_tab(true, cx),
            "<C-PageUp>" | "<C-S-Tab>" => self.cycle_tab(false, cx),
            "<S-F10>" => self.row_menu(cx),
            "?" => self.key_help(cx),
            ":" => self.open_cmdline(cx),
            "q" => {
                let side = self.side;
                self.host.update(cx, |h, cx| h.wincmd(Some(side), "c", cx));
            }
            // The main field, in Insert mode; with none, find a row.
            "/" => return self.slash(window, cx) || self.open_find(cx),
            "n" | "N" => return self.find_next(lhs == "n", cx),
            _ => return false,
        }
        true
    }

    /// Show the dock's next (or previous) tab, with the keyboard in it.
    fn cycle_tab(&mut self, forward: bool, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        let ids: Vec<&str> = host
            .layout
            .widgets(self.side)
            .into_iter()
            .filter(|id| host.widgets.contains_key(*id))
            .collect();
        if ids.len() < 2 {
            return;
        }
        let at = host
            .layout
            .active(self.side)
            .and_then(|a| ids.iter().position(|id| *id == a))
            .unwrap_or(0);
        let n = ids.len();
        let next = ids[if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        }]
        .to_string();
        let side = self.side;
        self.host.update(cx, |h, cx| {
            h.activate_in(side, &next, cx);
            h.call("_focus", vec![next.into()], cx);
        });
    }

    /// Shift+F10: the selected row's context menu, under the row.
    fn row_menu(&mut self, cx: &mut Context<Self>) {
        let (list, bounds) = {
            let state = self.state.borrow();
            let Some(list) = state.keyboard_list().cloned() else {
                return;
            };
            let bounds = state.row_bounds.get(&list.model).copied();
            (list, bounds)
        };
        let Some(key) = self.host.read(cx).selection.get(&list.model).cloned() else {
            return;
        };
        let Some(bounds) = bounds else {
            return;
        };
        let position = gpui::point(bounds.left() + px(16.), bounds.bottom());
        if let Some(function) = list.menu_fn {
            self.state.borrow_mut().pending_menu = Some(PendingMenu {
                widget: list.widget.clone(),
                key: key.clone(),
                position,
                keyboard: true,
            });
            self.host.update(cx, |h, cx| {
                h.menu_reply = None;
                h.fire(function, args_key(&key), cx);
            });
            return;
        }
        if list.menu.is_empty() {
            return;
        }
        let entries: Vec<MenuEntry> = list
            .menu
            .iter()
            .map(|i| MenuEntry::of_item(i, &key))
            .collect();
        let selected = entries.iter().position(|e| !e.disabled);
        self.state.borrow_mut().menu = Some(OpenMenu {
            position,
            entries,
            keyboard: MenuState::new(selected),
        });
        cx.notify();
    }

    /// `?`: a menu of the keys the dock takes now, the widget's first.
    /// Picking one presses it.
    fn key_help(&mut self, cx: &mut Context<Self>) {
        let entries = self.help_entries(cx);
        let position = {
            let state = self.state.borrow();
            state
                .dock_bounds
                .map(|b| b.origin + gpui::point(px(8.), px(8.)))
        };
        let Some(position) = position else {
            return;
        };
        // Nothing selected, so a stray Enter doesn't delete a file; j or ↓
        // goes to the first entry.
        self.state.borrow_mut().menu = Some(OpenMenu {
            position,
            entries,
            keyboard: MenuState::new(None),
        });
        cx.notify();
    }

    fn help_entries(&self, cx: &App) -> Vec<MenuEntry> {
        let host = self.host.read(cx);
        let state = self.state.borrow();
        let entry = |label: &str, key: &str, press: Option<&str>| MenuEntry {
            label: vec![Span {
                text: label.to_string(),
                ..Default::default()
            }],
            icon: None,
            disabled: false,
            key: Some(key.to_string()),
            checked: false,
            fire: None,
            press: Some(press.unwrap_or(key).to_string()),
        };
        let mut entries = Vec::new();
        let stop = self.stop(cx);
        let widget = host.layout.active(self.side);
        if let Some(w) = widget.and_then(|id| host.widgets.get(id)) {
            for (lhs, desc) in &w.spec.key_descs {
                if mode::keys_on(&stop, lhs).controls {
                    entries.push(entry(desc, lhs, None));
                }
            }
            // Buttons', selects' and the keyboard list's row actions' keys,
            // named by their tooltips: those that act where Normal mode is.
            let keyboard = state.keyboard_list().map(|l| l.model);
            let mut seen: Vec<String> = entries.iter().filter_map(|e| e.key.clone()).collect();
            let mut add = |label: Option<String>, key: &str| {
                if seen.iter().any(|k| k == key) || !mode::keys_on(&stop, key).controls {
                    return;
                }
                seen.push(key.to_string());
                entries.push(entry(label.as_deref().unwrap_or(key), key, None));
            };
            if let Some(tree) = &w.tree {
                tree.visit(&mut |el| match el {
                    Element::Button {
                        key: Some(k),
                        tooltip,
                        label,
                        disabled: false,
                        ..
                    } => add(
                        tooltip
                            .clone()
                            .or_else(|| Some(spans_text(label)).filter(|t| !t.is_empty())),
                        k,
                    ),
                    Element::Select {
                        key: Some(k),
                        tooltip,
                        disabled: false,
                        ..
                    } => add(tooltip.clone(), k),
                    Element::List {
                        model, row_actions, ..
                    } if stop == Stop::Rows && keyboard.is_none_or(|m| m == *model) => {
                        for a in row_actions {
                            if let Some(k) = &a.key {
                                add(Some(spans_text(&a.label)).filter(|t| !t.is_empty()), k);
                            }
                        }
                    }
                    _ => {}
                });
            }
        }
        // Then the dock's own: a field's in Normal mode, a toggle's, an
        // entry's, or the rows'.
        let off_rows = !matches!(stop, Stop::Rows);
        match &stop {
            Stop::Field(_) => {
                entries.push(entry("Insert mode", "i", None));
                entries.push(entry("Insert at the end", "a", None));
                entries.push(entry("Insert at the start", "I", None));
                entries.push(entry("Clear and insert", "cc", Some("S")));
                entries.push(entry("Change to a motion", "cw/ce/cb/c0/c$", Some("c")));
                entries.push(entry(
                    "Move in the text, or off its ends",
                    "h/l w/b/e 0/$",
                    Some("l"),
                ));
            }
            Stop::Control(_) => {
                entries.push(entry("Toggle or choose", "<CR>/<Space>", Some("<CR>")));
            }
            Stop::Entry(path) => {
                let section = widget
                    .and_then(|id| host.widgets.get(id))
                    .and_then(|w| w.tree.as_ref())
                    .and_then(|tree| mode::element_at(tree, path))
                    .is_some_and(|el| matches!(el, Element::Section { .. }));
                if section {
                    entries.push(entry("Expand or collapse", "<CR>", None));
                }
                entries.push(entry("Scroll half a page", "<C-d>/<C-u>", Some("<C-d>")));
                entries.push(entry("Top/bottom", "gg/G", Some("G")));
            }
            Stop::Rows => {}
        }
        if off_rows {
            // On a field h and l are the text's first (#376).
            if matches!(stop, Stop::Field(_)) {
                entries.push(entry("Stop below/above", "j/k", Some("j")));
            } else {
                entries.push(entry("Nearest stop that way", "h/j/k/l", Some("j")));
            }
            // From Insert mode too, in a one-line field.
            let typing_too = matches!(&stop, Stop::Field(name) if state
                .inputs
                .get(name)
                .is_some_and(|f| !f.read(cx).multiline));
            let label = if typing_too {
                "Next/previous stop in order, from Insert mode too"
            } else {
                "Next/previous stop in order"
            };
            entries.push(entry(label, "<Tab>/<S-Tab>", Some("<Tab>")));
        }
        let main = self.main_field.is_some() && !self.takes_key("/", cx);
        if main {
            entries.push(entry("Type in the main field", "/", None));
        } else if state.keyboard_list().is_some() && !self.takes_key("/", cx) {
            // `/` finds a row from every stop.
            entries.push(entry("Find", "/", None));
        }
        if let Some(list) = state.keyboard_list().filter(|_| !off_rows) {
            entries.push(entry("Move down", "j", None));
            entries.push(entry("Move up", "k", None));
            entries.push(entry("Open", "<CR>", None));
            if list.tree {
                entries.push(entry("Expand", "l", None));
                entries.push(entry("Collapse", "h", None));
            }
            if !list.menu.is_empty() || list.menu_fn.is_some() {
                entries.push(entry("Menu", "<S-F10>", None));
            }
            if state.lists.len() > 1 {
                entries.push(entry("Next list", "<Tab>", None));
            }
            if self.find.last.is_some() && !self.takes_key("n", cx) {
                entries.push(entry("Next/previous match", "n/N", Some("n")));
            }
        }
        let tabs = widget.map_or(0, |_| {
            host.layout
                .widgets(self.side)
                .into_iter()
                .filter(|id| host.widgets.contains_key(*id))
                .count()
        });
        if tabs > 1 {
            entries.push(entry("Next tab", "gt", Some("<C-PageDown>")));
            entries.push(entry("Previous tab", "gT", Some("<C-PageUp>")));
        }
        let toward_editor = match self.side {
            Side::Left => "<C-w>l",
            Side::Right => "<C-w>h",
            Side::Bottom => "<C-w>k",
        };
        if !self.takes_key(":", cx) {
            entries.push(entry("Command line", ":", None));
        }
        entries.push(entry("Back to the editor", "<Esc>", None));
        entries.push(entry("Editor", toward_editor, None));
        if !self.takes_key("q", cx) {
            entries.push(entry("Close the panel", "q", None));
        }
        entries.push(entry("Close the panel", "<C-w>c", None));
        entries
    }

    /// `y` or Ctrl/Cmd+C copies the selection in a log drawn now; Escape
    /// clears it. Returns whether the key was the log's.
    fn log_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        let sel = {
            let state = self.state.borrow();
            state
                .log_sel
                .iter()
                .find(|(m, s)| !s.is_empty() && state.logs_drawn.contains(m))
                .map(|(m, s)| (*m, *s))
        };
        let Some((model, sel)) = sel else {
            return false;
        };
        match lhs {
            "y" | "<C-c>" | "<D-c>" => {
                if let Some(log) = self.host.read(cx).models.logs.get(&model) {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(sel.text(log)));
                }
                true
            }
            "<Esc>" => {
                self.state.borrow_mut().log_sel.remove(&model);
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Do what a menu entry does: call its handler, or press its key.
    fn pick(&mut self, entry: MenuEntry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((handler, args)) = entry.fire {
            self.host.update(cx, |h, cx| h.fire(handler, args, cx));
        } else if let Some(lhs) = entry.press {
            match lhs.strip_prefix("<C-w>") {
                Some(dir) => {
                    let side = self.side;
                    self.host.update(cx, |h, cx| h.wincmd(Some(side), dir, cx));
                }
                None => {
                    self.pending = Pending::None;
                    self.press(&lhs, None, window, cx);
                }
            }
        }
    }

    /// Keys while a menu is open: move, pick, close
    /// (see [`context_menu`]). Returns whether the key goes on to the
    /// dock.
    fn menu_key(&mut self, lhs: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(menu) = state.menu.as_mut() else {
            return true;
        };
        let enabled: Vec<bool> = menu.entries.iter().map(|e| !e.disabled).collect();
        let action = menu.keyboard.key(&enabled, lhs);
        let entry = match action {
            context_menu::Action::Pick(i) => menu.entries.get(i).cloned(),
            _ => None,
        };
        if !matches!(action, context_menu::Action::Stay) {
            state.menu = None;
        }
        drop(state);
        cx.notify();
        if let Some(entry) = entry {
            self.pick(entry, window, cx);
        }
        match action {
            context_menu::Action::Pass { after_g } => {
                // The `g` the menu held back goes first (`gt`).
                if after_g {
                    self.press("g", None, window, cx);
                }
                true
            }
            _ => false,
        }
    }

    /// Vim-style movement in the focused list or tree.
    /// With no list to move in, the keys scroll the Markdown: j/k a line,
    /// Ctrl+D/U half a page, gg/G to the top and the bottom.
    fn md_key(&mut self, lhs: &str, pending: Pending, cx: &mut Context<Self>) {
        let Some(handle) = self.state.borrow().md_drawn.first().cloned() else {
            return;
        };
        let line = self.host.read(cx).ui.text * 1.6;
        let page = handle.bounds().size.height;
        let offset = handle.offset();
        let max = handle.max_offset().y;
        let pending_g = pending == Pending::G;
        let y = match scroll_key(lhs) {
            Some(Scroll::LineDown) => offset.y - line,
            Some(Scroll::LineUp) => offset.y + line,
            Some(Scroll::HalfDown) => offset.y - page / 2.,
            Some(Scroll::HalfUp) => offset.y + page / 2.,
            Some(Scroll::PageDown) => offset.y - page + line,
            Some(Scroll::PageUp) => offset.y + page - line,
            Some(Scroll::End) => -max,
            Some(Scroll::Top) => px(0.),
            None if lhs == "g" && pending_g => px(0.),
            None if lhs == "g" => {
                self.pending = Pending::G;
                return;
            }
            None => return,
        };
        let y = y.min(px(0.)).max(-max);
        if y != offset.y {
            handle.set_offset(gpui::point(offset.x, y));
            cx.notify();
        }
    }

    fn list_key(&mut self, lhs: &str, pending: Pending, cx: &mut Context<Self>) {
        // Tab: the panel's next list, or past the last one to the next
        // stop. Shift+Tab: the stop before, as k off the first row.
        if lhs == "<Tab>" {
            if !self.next_list(cx) {
                self.step(&Stop::Rows, mode::Move::Tab(true), cx);
            }
            return;
        }
        if lhs == "<S-Tab>" {
            self.step(&Stop::Rows, mode::Move::Tab(false), cx);
            return;
        }
        let list = self.state.borrow().keyboard_list().cloned();
        let Some(list) = list else {
            // No list. With nothing to scroll either, j and k go to the
            // widget's toggles and entries.
            let scrolls = !self.state.borrow().md_drawn.is_empty();
            if let Some(down) = matches!(lhs, "j" | "<Down>" | "k" | "<Up>")
                .then_some(matches!(lhs, "j" | "<Down>"))
                && !scrolls
                && self.step_in(down, cx)
            {
                return;
            }
            self.md_key(lhs, pending, cx);
            return;
        };
        let model = list.model;
        let host = self.host.read(cx);
        let Some(m) = host.models.trees.get(&model) else {
            return;
        };
        let rows = m.visible_rows();
        if rows.is_empty() {
            return;
        }
        let current = host
            .selection
            .get(&model)
            .and_then(|k| rows.iter().position(|r| &r.key == k));
        let last = rows.len() - 1;
        let page = 15;
        // j off the last row, k off the first: to the field or list beyond.
        let edge = match lhs {
            "j" | "<Down>" => current == Some(last),
            "k" | "<Up>" => current == Some(0),
            _ => false,
        };
        if edge
            && let Some(to) = mode::step_key(lhs)
            && self.step(&Stop::Rows, to, cx)
        {
            return;
        }
        let host = self.host.read(cx);
        let Some(m) = host.models.trees.get(&model) else {
            return;
        };
        let rows = m.visible_rows();
        let pending_g = pending == Pending::G;
        let target = match row_move(lhs) {
            Some(RowMove::Down) => Some(current.map_or(0, |c| (c + 1).min(last))),
            Some(RowMove::Up) => Some(current.map_or(0, |c| c.saturating_sub(1))),
            Some(RowMove::PageDown) => Some(current.map_or(0, |c| (c + page).min(last))),
            Some(RowMove::PageUp) => Some(current.map_or(0, |c| c.saturating_sub(page))),
            Some(RowMove::Last) => Some(last),
            Some(RowMove::First) => Some(0),
            None if lhs == "g" && pending_g => Some(0),
            None if lhs == "g" => {
                self.pending = Pending::G;
                None
            }
            None => None,
        };
        let host_entity = self.host.clone();
        if let Some(ix) = target {
            let key = rows[ix].key.clone();
            self.state
                .borrow_mut()
                .scroll_to_row(model, ix, false, host.ui.row);
            select(&host_entity, &list, &key, cx);
            return;
        }
        let Some(ix) = current else {
            return;
        };
        let key = rows[ix].key.clone();
        let expandable = m.item(&key).is_some_and(|i| i.has_children);
        let expanded = m.is_expanded(&key);
        let parent = m.parent(&key).map(str::to_string);
        // A flat list's row has no use for h and l, nor a tree's top row
        // with nothing to close for h: to the stop on that side (#376).
        let out = match lhs {
            "h" | "<Left>" => !list.tree || !(expandable && expanded) && parent.is_none(),
            "l" | "<Right>" => !list.tree,
            _ => false,
        };
        if out && let Some(to) = mode::step_key(lhs) {
            if !self.repeat {
                self.step(&Stop::Rows, to, cx);
            }
            return;
        }
        match lhs {
            "<CR>" | "o" if expandable => toggle(&host_entity, model, &key, cx),
            "<CR>" | "o" => open(&host_entity, &list, &key, Via::Key, cx),
            "<Space>" if expandable => toggle(&host_entity, model, &key, cx),
            "l" | "<Right>" if expandable && !expanded => toggle(&host_entity, model, &key, cx),
            // A tree's leaf opens on l, as in a file tree; a flat list's row
            // doesn't (#302): l there would run a task or restore a state.
            "l" | "<Right>" if !expandable && list.tree => {
                open(&host_entity, &list, &key, Via::Key, cx)
            }
            "h" | "<Left>" if expandable && expanded => toggle(&host_entity, model, &key, cx),
            "h" | "<Left>" => {
                if let Some(parent) = parent {
                    select(&host_entity, &list, &parent, cx);
                    let host = self.host.read(cx);
                    if let Some(ix) = host
                        .models
                        .trees
                        .get(&model)
                        .and_then(|m| m.visible_rows().iter().position(|r| r.key == parent))
                    {
                        self.state
                            .borrow_mut()
                            .scroll_to_row(model, ix, false, host.ui.row);
                    }
                }
            }
            _ => {}
        }
    }

    /// Tab on the rows: move the keyboard to the next list in the widget
    /// that has rows, selecting its first row if none is, so the
    /// keyboard's place shows. Returns whether there was one after this
    /// list.
    fn next_list(&mut self, cx: &mut Context<Self>) -> bool {
        let (lists, current) = {
            let state = self.state.borrow();
            let current = state.keyboard_list().map(|l| l.model);
            (state.lists.clone(), current)
        };
        let host = self.host.read(cx);
        let usable: Vec<&ListInfo> = lists
            .iter()
            .filter(|l| {
                host.models
                    .trees
                    .get(&l.model)
                    .is_some_and(|m| !m.visible_rows().is_empty())
            })
            .collect();
        let at = current.and_then(|c| usable.iter().position(|l| l.model == c));
        let Some(next) = usable.get(at.map_or(0, |i| i + 1)) else {
            return false;
        };
        let next = (*next).clone();
        let first = if host.selection.contains_key(&next.model) {
            None
        } else {
            host.models
                .trees
                .get(&next.model)
                .and_then(|m| m.visible_rows().first().map(|r| r.key.clone()))
        };
        self.state.borrow_mut().active_list = Some(next.clone());
        if let Some(key) = first {
            select(&self.host, &next, &key, cx);
        }
        cx.notify();
        true
    }

    fn context_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.state.borrow();
        let menu = state.menu.as_ref()?;
        let host = self.host.read(cx);
        let rows = menu
            .entries
            .iter()
            .map(|e| {
                Some(context_menu::Row {
                    label: context_menu::Label::Spans(e.label.clone()),
                    icon: e.icon.clone(),
                    checked: e.checked,
                    hint: e.key.clone().map(context_menu::Hint::Key),
                    disabled: e.disabled,
                })
            })
            .collect();
        let el = ContextMenu::new(
            "context-menu",
            menu.position,
            rows,
            &menu.keyboard,
            window.viewport_size().height,
        )
        .empty("Nothing to do here")
        .on_pick(cx.listener(|this, &i: &usize, window, cx| {
            let entry = this
                .state
                .borrow_mut()
                .menu
                .take()
                .and_then(|m| m.entries.get(i).cloned());
            if let Some(entry) = entry {
                this.pick(entry, window, cx);
                this.end_ctrl_o(window, cx);
            }
            cx.notify();
        }))
        .on_dismiss(cx.listener(|this, _, window, cx| {
            this.state.borrow_mut().menu = None;
            // A click closed Ctrl+O's menu: its key is done.
            this.end_ctrl_o(window, cx);
            cx.notify();
        }))
        .render(Some(host), host.chrome, host.ui);
        Some(el)
    }

    /// Open the menu a list's `menu` function answered with, if it's the
    /// one this dock asked for. An empty one ends Ctrl+O's key there.
    fn take_menu_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        let Some(reply) = &host.menu_reply else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let Some(pending) = &state.pending_menu else {
            return;
        };
        if pending.widget != reply.widget || pending.key != reply.key {
            return;
        }
        let entries: Vec<MenuEntry> = reply
            .items
            .iter()
            .map(|i| MenuEntry::of_item(i, &reply.key))
            .collect();
        let position = pending.position;
        let selected = pending
            .keyboard
            .then(|| entries.iter().position(|e| !e.disabled))
            .flatten();
        state.pending_menu = None;
        // An empty menu: nothing to show.
        if entries.is_empty() {
            drop(state);
            self.end_ctrl_o(window, cx);
            return;
        }
        state.menu = Some(OpenMenu {
            position,
            entries,
            keyboard: MenuState::new(selected),
        });
    }
}

/// How far a key moves a list's selection ([`DockView::list_key`]).
#[derive(Debug, Clone, Copy, PartialEq)]
enum RowMove {
    Down,
    Up,
    PageDown,
    PageUp,
    Last,
    First,
}

/// The selection move a key makes on a list's rows (`gg` aside, which
/// takes two keys).
fn row_move(lhs: &str) -> Option<RowMove> {
    Some(match lhs {
        "j" | "<Down>" | "<C-n>" => RowMove::Down,
        "k" | "<Up>" | "<C-p>" => RowMove::Up,
        "<C-d>" | "<PageDown>" => RowMove::PageDown,
        "<C-u>" | "<PageUp>" => RowMove::PageUp,
        "G" | "<End>" => RowMove::Last,
        "<Home>" => RowMove::First,
        _ => return None,
    })
}

/// How far a key scrolls what a widget shows ([`DockView::md_key`]).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Scroll {
    LineDown,
    LineUp,
    HalfDown,
    HalfUp,
    PageDown,
    PageUp,
    End,
    Top,
}

/// The scroll a key makes in what a widget shows (`gg` aside).
fn scroll_key(lhs: &str) -> Option<Scroll> {
    Some(match lhs {
        "j" | "<Down>" | "<C-e>" => Scroll::LineDown,
        "k" | "<Up>" | "<C-y>" => Scroll::LineUp,
        "<C-d>" => Scroll::HalfDown,
        "<C-u>" => Scroll::HalfUp,
        "<C-f>" | "<PageDown>" | "<Space>" => Scroll::PageDown,
        "<C-b>" | "<PageUp>" => Scroll::PageUp,
        "G" | "<End>" => Scroll::End,
        "<Home>" => Scroll::Top,
        _ => return None,
    })
}

/// Whether a list's or the scrolling text's keys use `lhs`, wherever the
/// keyboard is in the panel: the user's mappings of such a chord don't run
/// from it ([`DockView::mapped_chord`]).
fn list_or_scroll_key(lhs: &str) -> bool {
    row_move(lhs).is_some() || scroll_key(lhs).is_some()
}

/// Whether a list's row action is shown for an item: the item names the
/// actions it has, or has them all.
fn action_applies(action: &MenuItem, item: &gui_model::model::Item) -> bool {
    match (&item.actions, &action.id) {
        (None, _) => true,
        (Some(ids), Some(id)) => ids.contains(id),
        (Some(_), None) => false,
    }
}

/// The handler (and its argument) for a key a widget's button or select
/// declared with `key`, or a list's row action on its selected row (in the
/// keyboard's list, `keyboard`, when there's more than one), as far as
/// `on` lets them act.
fn element_key(
    tree: &Element,
    lhs: &str,
    host: &Host,
    keyboard: Option<u64>,
    on: mode::KeysOn,
) -> Option<(HandlerId, Value)> {
    let mut found = None;
    tree.visit(&mut |el| {
        if found.is_some() {
            return;
        }
        match el {
            Element::Button {
                key: Some(k),
                on_click: Some(h),
                disabled: false,
                ..
            } if on.controls && k == lhs => found = Some((*h, via("key"))),
            Element::List {
                model, row_actions, ..
            } if on.row_actions
                && !row_actions.is_empty()
                && keyboard.is_none_or(|k| k == *model) =>
            {
                let Some(selected) = host.selection.get(model) else {
                    return;
                };
                let Some(item) = host.models.trees.get(model).and_then(|m| m.item(selected)) else {
                    return;
                };
                found = row_actions
                    .iter()
                    .find(|a| {
                        a.key.as_deref() == Some(lhs) && !a.disabled && action_applies(a, item)
                    })
                    .and_then(|a| a.on_click)
                    .map(|h| (h, args_key(selected)));
            }
            Element::Checkbox {
                key: Some(k),
                on_change: Some(h),
                disabled: false,
                checked,
                ..
            } if on.controls && k == lhs => found = Some((*h, Value::Boolean(!checked))),
            Element::Select {
                key: Some(k),
                on_change: Some(h),
                disabled: false,
                items,
                value,
                ..
            } if on.controls && k == lhs && !items.is_empty() => {
                let at = value
                    .as_ref()
                    .and_then(|v| items.iter().position(|c| &c.value == v));
                let next = at.map_or(0, |i| (i + 1) % items.len());
                found = Some((*h, items[next].value.clone().into()));
            }
            _ => {}
        }
    });
    found
}

impl Render for DockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        {
            let mut state = self.state.borrow_mut();
            state.lists.clear();
            state.logs_drawn.clear();
            state.md_drawn.clear();
            state.has_view = false;
            state.prune(&self.host.read(cx).models);
        }
        let focused_field = self.state.borrow().inputs.iter().find_map(|(name, f)| {
            f.read(cx)
                .focus_handle
                .is_focused(window)
                .then(|| name.clone())
        });
        self.sync_fields(window, cx);
        self.take_menu_reply(window, cx);
        self.sync_find_focus(window, cx);
        self.sync_mode(focused_field, window, cx);
        let focused = self.focus_handle.contains_focused(window, cx) || {
            // Or the cursor is in a Neovim window this dock shows (a
            // terminal): the editor has the keyboard, but it types here.
            let host = self.host.read(cx);
            host.layout
                .active(self.side)
                .and_then(|id| host.widgets.get(id))
                .and_then(|w| w.tree.as_ref())
                .is_some_and(|tree| {
                    let mut found = false;
                    tree.visit(&mut |el| {
                        if let Element::Buffer { win: Some(w) } = el
                            && *w == host.current_win
                        {
                            found = true;
                        }
                    });
                    found
                })
        };
        let rows_focused = focused && self.mode(window, cx) != Some(PanelMode::Insert) && {
            // In Normal mode on a field, the rows' selection is quiet.
            !self.focus_handle.is_focused(window) || self.stop(cx) == Stop::Rows
        };
        // A toggle or entry the keyboard is on, drawn so.
        let keyboard_at = match self.stop(cx) {
            Stop::Control(path) | Stop::Entry(path) if self.focus_handle.is_focused(window) => {
                Some(path)
            }
            _ => None,
        };
        {
            let mut state = self.state.borrow_mut();
            state.focused = focused;
            state.rows_focused = rows_focused;
            state.stop_bounds = None;
            state.place_bounds.clear();
            state.keyboard_at = keyboard_at;
        }
        self.report_focus(focused, cx);
        let tab_bar = self.tab_bar(focused, cx);
        let menu = self.context_menu(window, cx);
        let find_bar = self.find_bar(window, cx);
        let dock = cx.weak_entity();
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let side = self.side;
        let active = host.layout.active(side);
        let tree = active
            .and_then(|id| host.widgets.get(id))
            .and_then(|w| w.tree.as_ref());
        let body: AnyElement = match (active, tree) {
            (Some(id), Some(tree)) => {
                let ctx = Ctx {
                    host,
                    entity: self.host.clone(),
                    dock,
                    state: self.state.clone(),
                    widget: id,
                    side,
                    chrome,
                    scroller: None,
                };
                element(tree, &ctx, "root")
            }
            _ => div().into_any_element(),
        };
        div()
            .id(SharedString::from(format!("dock-{}", side.name())))
            .key_context("NeovimGpuiDock")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(chrome.panel_bg)
            .text_color(chrome.panel_fg)
            .when_some(host.font.clone(), |d, f| d.font(f))
            .text_size(host.ui.text)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.focus_handle.focus(window, cx)),
            )
            .child(tab_bar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(px(4.))
                    .child(body),
            )
            .children(find_bar)
            .child({
                // Where the dock is, for the key help.
                let state = self.state.clone();
                gpui::canvas(
                    move |bounds, _, _| state.borrow_mut().dock_bounds = Some(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            })
            .children(menu)
    }
}
