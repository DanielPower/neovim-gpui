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
    AnyElement, App, Context, Entity, FocusHandle, KeyDownEvent, ListAlignment, ListOffset,
    ListState, MouseButton, MouseDownEvent, Pixels, Point, ScrollStrategy, SharedString,
    UniformListScrollHandle, WeakEntity, Window, anchored, deferred, div, prelude::*, px,
    uniform_list,
};
use gui_model::layout::Side;
use gui_model::protocol::{Column, Element, HandlerId, MenuItem, Span, spans_text};
use rmpv::Value;

use crate::elements::{Ctx, element, icon, styled, styled_on};
use crate::host::Host;
use crate::input::keystroke_to_nvim;
use crate::textfield::{FieldEvent, TextField};

/// What a dock asks of the window.
pub enum DockEvent {
    /// Escape: give the keyboard back to the editor.
    FocusEditor,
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
    pub selected: Option<usize>,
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
    /// The first key of a two-key sequence (`gg`).
    pending_g: bool,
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

/// A list with rows of different heights: GPUI's measuring `list`, and
/// the model version and row keys it was last told about.
struct MeasuredList {
    state: ListState,
    version: u64,
    keys: Vec<String>,
}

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

pub struct DockView {
    pub side: Side,
    host: Entity<Host>,
    pub focus_handle: FocusHandle,
    state: Rc<RefCell<DockState>>,
    field_handlers: Rc<RefCell<HashMap<String, FieldHandlers>>>,
    field_subscriptions: HashMap<String, gpui::Subscription>,
    /// The text field that takes focus when the dock gets it.
    autofocus: Option<Entity<TextField>>,
    /// What the text fields were last synced for: the active widget,
    /// `Host::trees_changed`, the colours and the editor's font.
    fields_synced: Option<(String, u64, crate::theme::Chrome, Option<gpui::Font>)>,
    /// A text field to give the keyboard once it's drawn
    /// (`widget:focus_input(key)`), by [`input_name`].
    pub want_field: Option<String>,
    /// The keyboard left the widget's text field for its list (Down or Tab
    /// from the field, a click on a row), so `autofocus` doesn't take it
    /// back until the keyboard leaves the dock.
    pub in_list: bool,
    /// The editor's [`Editor::external_redraw_key`] when this dock last
    /// drew a Neovim window.
    editor_seen: Option<u64>,
    /// The widget last told it has the keyboard (`on_focus`), if any.
    focus_reported: Option<String>,
    /// `<C-w>` was pressed: the next key is a window command.
    pending_wincmd: bool,
    /// The `/` find field, while it's open.
    find: Option<Find>,
    /// The last text found with `/`, for `n` and `N`.
    last_find: Option<String>,
    /// The find field closed: the keyboard goes back to the dock once it's
    /// drawn.
    refocus: bool,
}

/// `/` in a dock's list: a one-line field at the bottom of the dock whose
/// text moves the selection to the next row that has it.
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
fn row_matches(item: &gui_model::model::Item, query: &str) -> bool {
    let has = |spans: &[Span]| smart_contains(&spans_text(spans), query);
    has(&item.text) || has(&item.desc) || item.cells.values().any(|c| has(c))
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
        selected,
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
        Some(sync_measured(
            &mut ctx.state.borrow_mut(),
            model,
            m,
            row_height,
        ))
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

/// Bring a measured list's state up to date with its model: the rows
/// changed height or number when the model changed. The row at the top
/// stays at the top, by key, so rows coming and going above it don't move
/// the view.
fn sync_measured(
    state: &mut DockState,
    model: u64,
    m: &gui_model::model::TreeModel,
    row_height: Pixels,
) -> ListState {
    let rows = m.visible_rows();
    let keys = || rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    let entry = state.measured.entry(model).or_insert_with(|| MeasuredList {
        // Measure every row (on each change, and when the width changes),
        // so scrolling to a row far away lands on it: unmeasured rows would
        // count as one line.
        state: ListState::new(rows.len(), ListAlignment::Top, px(200.))
            .with_uniform_item_height(row_height)
            .measure_all(),
        version: m.version,
        keys: keys(),
    });
    if entry.version != m.version {
        entry.version = m.version;
        let same =
            entry.keys.len() == rows.len() && entry.keys.iter().zip(rows).all(|(k, r)| *k == r.key);
        if same {
            entry.state.remeasure_items(0..rows.len());
        } else {
            let top = entry.state.logical_scroll_top();
            let ix = entry
                .keys
                .get(top.item_ix)
                .and_then(|k| rows.iter().position(|r| &r.key == k));
            entry
                .state
                .reset_with_uniform_height(rows.len(), row_height);
            entry.state.scroll_to(match ix {
                Some(item_ix) => ListOffset {
                    item_ix,
                    offset_in_item: top.offset_in_item,
                },
                None => ListOffset {
                    item_ix: top.item_ix.min(rows.len()),
                    offset_in_item: px(0.),
                },
            });
            entry.keys = keys();
        }
    }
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
        state.focused && state.keyboard_list().is_none_or(|l| l.model == model)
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
                // The keyboard goes to the list, even in a widget whose
                // text field usually takes it.
                dock.update(cx, |d, _| d.in_list = true);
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
        cx.observe(&host, |_, _, cx| cx.notify()).detach();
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
        // A widget with a text field to type in hands it the keyboard.
        cx.on_focus(&focus_handle, window, |this: &mut Self, window, cx| {
            if let Some(field) = this.autofocus.as_ref().filter(|_| !this.in_list) {
                let handle = field.read(cx).focus_handle.clone();
                handle.focus(window, cx);
            }
        })
        .detach();
        // Once the keyboard leaves the dock, the field gets it back next
        // time.
        cx.on_focus_out(&focus_handle, window, |this: &mut Self, _, _, _| {
            this.in_list = false;
            this.want_field = None;
        })
        .detach();
        DockView {
            side,
            host,
            focus_handle,
            state: Rc::default(),
            field_handlers: Rc::default(),
            field_subscriptions: HashMap::new(),
            autofocus: None,
            fields_synced: None,
            want_field: None,
            in_list: false,
            editor_seen: None,
            focus_reported: None,
            pending_wincmd: false,
            find: None,
            last_find: None,
            refocus: false,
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
        if now == self.focus_reported {
            return;
        }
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
    fn sync_fields(&mut self, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let Some(widget) = host.layout.active(self.side).map(str::to_string) else {
            self.autofocus = None;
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
        self.autofocus = None;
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
                    let sub = cx.subscribe(&f, move |_, _, event: &FieldEvent, cx| {
                        let h = handlers
                            .borrow()
                            .get(&sub_name)
                            .copied()
                            .unwrap_or_default();
                        let (handler, text) = match event {
                            FieldEvent::Changed(t) => (h.on_change, t),
                            FieldEvent::Submitted(t) => (h.on_submit, t),
                            FieldEvent::Cancelled => {
                                cx.emit(DockEvent::FocusEditor);
                                return;
                            }
                        };
                        if let Some(handler) = handler {
                            let text = text.clone();
                            host.update(cx, |h, cx| h.fire(handler, text.into(), cx));
                        }
                    });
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
            if autofocus && self.autofocus.is_none() {
                self.autofocus = Some(field);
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
    /// handler and argument).
    fn key_target(&self, lhs: &str, cx: &App) -> Option<KeyTarget> {
        let host = self.host.read(cx);
        let widget = host.layout.active(self.side)?;
        let w = host.widgets.get(widget)?;
        if w.spec.keys.iter().any(|key| key == lhs) {
            return Some(KeyTarget::Widget(widget.to_string()));
        }
        let keyboard = self.state.borrow().keyboard_list().map(|l| l.model);
        element_key(w.tree.as_ref()?, lhs, host, keyboard)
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

    /// A key a text field in the widget didn't use. Ctrl and Alt chords go
    /// to the widget's keys and its buttons' when it declares them (the
    /// rest of the Ctrl chords stop here, Alt ones are left to type); Down
    /// or Tab in a one-line field moves the keyboard to the widget's list.
    fn field_key(&mut self, k: &gpui::Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let m = k.modifiers;
        if (m.control || m.alt) && !m.platform {
            if let Some(lhs) = keystroke_to_nvim(k, true)
                && self.widget_key(&lhs, cx)
            {
                cx.stop_propagation();
            } else if m.control && !crate::input::is_shortcut(k) {
                cx.stop_propagation();
            }
            return;
        }
        if m.modified() || !matches!(k.key.as_str(), "down" | "tab") {
            return;
        }
        let one_line = self.state.borrow().inputs.values().any(|f| {
            let f = f.read(cx);
            f.focus_handle.is_focused(window) && !f.multiline
        });
        let has_rows = {
            let host = self.host.read(cx);
            self.state.borrow().lists.iter().any(|l| {
                host.models
                    .trees
                    .get(&l.model)
                    .is_some_and(|m| !m.visible_rows().is_empty())
            })
        };
        if !one_line || !has_rows {
            return;
        }
        cx.stop_propagation();
        self.in_list = true;
        self.focus_handle.focus(window, cx);
        // Select the keyboard's list's first row, if it has no selection.
        let list = self.state.borrow().keyboard_list().cloned();
        if let Some(list) = list {
            let first = {
                let host = self.host.read(cx);
                (!host.selection.contains_key(&list.model))
                    .then(|| {
                        host.models
                            .trees
                            .get(&list.model)
                            .and_then(|m| m.visible_rows().first().map(|r| r.key.clone()))
                    })
                    .flatten()
            };
            if let Some(key) = first {
                select(&self.host, &list, &key, cx);
            }
        }
        cx.notify();
    }

    /// Keys while the dock has focus.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        // The find field has the keyboard: it takes its own keys.
        if self
            .find
            .as_ref()
            .is_some_and(|f| f.field.read(cx).focus_handle.is_focused(window))
        {
            return;
        }
        // A text field in the widget has the keyboard.
        if !self.focus_handle.is_focused(window) {
            self.field_key(k, window, cx);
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
        cx.stop_propagation();
        if self.state.borrow().menu.is_some() {
            if self.menu_key(&lhs, cx) {
                return;
            }
            self.state.borrow_mut().menu = None;
            cx.notify();
            if lhs == "<Esc>" {
                return;
            }
        }
        self.press(&lhs, Some(k), cx);
    }

    /// A key pressed while the dock has the keyboard (and no menu is open),
    /// or picked from the key help (`k` is `None` then).
    fn press(&mut self, lhs: &str, k: Option<&gpui::Keystroke>, cx: &mut Context<Self>) {
        // The second key of `<C-w>l` or `gt`.
        if self.prefix_key(lhs, cx) {
            return;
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
        if self.dock_key(lhs, cx) {
            return;
        }
        // An app shortcut (Cmd+B) the widget didn't take: on to the
        // workspace, which hands it to Neovim's mappings.
        if k.is_some_and(crate::input::is_shortcut) {
            cx.propagate();
            return;
        }
        self.list_key(lhs, cx);
    }

    /// The second key of a dock command: `<C-w>` and a direction, `gt` and
    /// `gT`. Returns whether the key was one.
    fn prefix_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        if std::mem::take(&mut self.pending_wincmd) {
            let side = self.side;
            self.host.update(cx, |h, cx| h.wincmd(Some(side), lhs, cx));
            return true;
        }
        if self.state.borrow().pending_g && matches!(lhs, "t" | "T") {
            self.state.borrow_mut().pending_g = false;
            self.cycle_tab(lhs == "t", cx);
            return true;
        }
        false
    }

    /// Keys every dock has, after the widget's own. Returns whether the key
    /// was one.
    fn dock_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        match lhs {
            "<Esc>" => cx.emit(DockEvent::FocusEditor),
            "<C-w>" => self.pending_wincmd = true,
            // The start of `gt` (and of a list's `gg`, which the list
            // finishes).
            "g" if !self.state.borrow().pending_g => self.state.borrow_mut().pending_g = true,
            "<C-PageDown>" | "<C-Tab>" => self.cycle_tab(true, cx),
            "<C-PageUp>" | "<C-S-Tab>" => self.cycle_tab(false, cx),
            "<S-F10>" => self.row_menu(cx),
            "?" => self.key_help(cx),
            "q" => {
                let side = self.side;
                self.host.update(cx, |h, cx| h.wincmd(Some(side), "c", cx));
            }
            "/" => return self.open_find(cx),
            "n" | "N" => return self.find_next(lhs == "n", cx),
            _ => return false,
        }
        true
    }

    /// `/`: open the find field for the keyboard's list. Returns whether
    /// there's a list to find in.
    fn open_find(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(list) = self.state.borrow().keyboard_list().cloned() else {
            return false;
        };
        self.state.borrow_mut().pending_g = false;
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
        self.find = Some(Find {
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

    /// The find field's text changed: select the first row from the one
    /// selected before `/` that has it.
    fn find_typed(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut() else {
            return;
        };
        let list = find.list.clone();
        if text.is_empty() {
            find.missing = false;
            let origin = find.origin.clone();
            if let Some(key) = origin {
                self.select_row(&list, &key, cx);
            }
            cx.notify();
            return;
        }
        let origin = find.origin.clone();
        let found = {
            let host = self.host.read(cx);
            host.models.trees.get(&list.model).and_then(|m| {
                let rows = m.visible_rows();
                let from = origin
                    .as_ref()
                    .and_then(|k| rows.iter().position(|r| &r.key == k))
                    .unwrap_or(0);
                find_row(rows.len(), from, true, false, |ix| {
                    m.item(&rows[ix].key)
                        .is_some_and(|item| row_matches(item, text))
                })
                .map(|ix| rows[ix].key.clone())
            })
        };
        if let Some(find) = self.find.as_mut() {
            find.missing = found.is_none();
        }
        if let Some(key) = found {
            self.select_row(&list, &key, cx);
        }
        cx.notify();
    }

    /// Close the find field, keeping the selection (Enter) or going back
    /// to the one before `/` (Esc).
    fn close_find(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.take() else {
            return;
        };
        let text = find.field.read(cx).text.clone();
        if keep {
            if !text.is_empty() {
                self.last_find = Some(text);
            }
        } else if let Some(key) = &find.origin {
            self.select_row(&find.list, key, cx);
        }
        self.refocus = true;
        cx.notify();
    }

    /// `n` and `N` after a find: the next (or previous) row with the text,
    /// wrapping. Returns whether there was a find to repeat.
    fn find_next(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.last_find.clone() else {
            return false;
        };
        let Some(list) = self.state.borrow().keyboard_list().cloned() else {
            return false;
        };
        self.state.borrow_mut().pending_g = false;
        let found = {
            let host = self.host.read(cx);
            host.models.trees.get(&list.model).and_then(|m| {
                let rows = m.visible_rows();
                let current = host
                    .selection
                    .get(&list.model)
                    .and_then(|k| rows.iter().position(|r| &r.key == k));
                let (from, skip) = match current {
                    Some(c) => (c, true),
                    None => (0, false),
                };
                find_row(rows.len(), from, forward, skip, |ix| {
                    m.item(&rows[ix].key)
                        .is_some_and(|item| row_matches(item, &text))
                })
                .map(|ix| rows[ix].key.clone())
            })
        };
        if let Some(key) = found {
            self.select_row(&list, &key, cx);
        }
        true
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

    /// The find field, at the bottom of the dock: a muted `/` and the
    /// text, in the warning colour when no row has it.
    fn find_bar(&self, window: &Window, cx: &App) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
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
        self.in_list = false;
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
            selected,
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
            selected: None,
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
        let widget = host.layout.active(self.side);
        if let Some(w) = widget.and_then(|id| host.widgets.get(id)) {
            for (lhs, desc) in &w.spec.key_descs {
                entries.push(entry(desc, lhs, None));
            }
            // Buttons', selects' and the keyboard list's row actions' keys,
            // named by their tooltips.
            let keyboard = state.keyboard_list().map(|l| l.model);
            let mut seen: Vec<String> = entries.iter().filter_map(|e| e.key.clone()).collect();
            let mut add = |label: Option<String>, key: &str| {
                if seen.iter().any(|k| k == key) {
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
                    } if keyboard.is_none_or(|m| m == *model) => {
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
        // Then the dock's own.
        if let Some(list) = state.keyboard_list() {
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
            if !self.takes_key("/", cx) {
                entries.push(entry("Find", "/", None));
            }
            if self.last_find.is_some() && !self.takes_key("n", cx) {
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
    fn pick(&mut self, entry: MenuEntry, cx: &mut Context<Self>) {
        if let Some((handler, args)) = entry.fire {
            self.host.update(cx, |h, cx| h.fire(handler, args, cx));
        } else if let Some(lhs) = entry.press {
            match lhs.strip_prefix("<C-w>") {
                Some(dir) => {
                    let side = self.side;
                    self.host.update(cx, |h, cx| h.wincmd(Some(side), dir, cx));
                }
                None => {
                    self.state.borrow_mut().pending_g = false;
                    self.press(&lhs, None, cx);
                }
            }
        }
    }

    /// Keys while a menu is open: move, pick, close. Returns whether the key
    /// was the menu's.
    fn menu_key(&mut self, lhs: &str, cx: &mut Context<Self>) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(menu) = state.menu.as_mut() else {
            return false;
        };
        let enabled: Vec<bool> = menu.entries.iter().map(|e| !e.disabled).collect();
        match lhs {
            "j" | "<Down>" | "<C-n>" | "<Tab>" => {
                menu.selected = crate::elements::menu_step(&enabled, menu.selected, true);
            }
            "k" | "<Up>" | "<C-p>" | "<S-Tab>" => {
                menu.selected = crate::elements::menu_step(&enabled, menu.selected, false);
            }
            "<CR>" | "<Space>" => {
                let entry = menu
                    .selected
                    .and_then(|i| menu.entries.get(i))
                    .filter(|e| !e.disabled)
                    .cloned();
                state.menu = None;
                drop(state);
                if let Some(entry) = entry {
                    self.pick(entry, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Vim-style movement in the focused list or tree.
    /// With no list to move in, the keys scroll the Markdown: j/k a line,
    /// Ctrl+D/U half a page, gg/G to the top and the bottom.
    fn md_key(&mut self, lhs: &str, cx: &mut Context<Self>) {
        let Some(handle) = self.state.borrow().md_drawn.first().cloned() else {
            return;
        };
        let line = self.host.read(cx).ui.text * 1.6;
        let page = handle.bounds().size.height;
        let offset = handle.offset();
        let max = handle.max_offset().y;
        let pending_g = std::mem::take(&mut self.state.borrow_mut().pending_g);
        let y = match lhs {
            "j" | "<Down>" | "<C-e>" => offset.y - line,
            "k" | "<Up>" | "<C-y>" => offset.y + line,
            "<C-d>" => offset.y - page / 2.,
            "<C-u>" => offset.y + page / 2.,
            "<C-f>" | "<PageDown>" | "<Space>" => offset.y - page + line,
            "<C-b>" | "<PageUp>" => offset.y + page - line,
            "G" | "<End>" => -max,
            "<Home>" => px(0.),
            "g" if pending_g => px(0.),
            "g" => {
                self.state.borrow_mut().pending_g = true;
                return;
            }
            _ => return,
        };
        let y = y.min(px(0.)).max(-max);
        if y != offset.y {
            handle.set_offset(gpui::point(offset.x, y));
            cx.notify();
        }
    }

    fn list_key(&mut self, lhs: &str, cx: &mut Context<Self>) {
        if matches!(lhs, "<Tab>" | "<S-Tab>") {
            self.next_list(lhs == "<Tab>", cx);
            return;
        }
        let list = self.state.borrow().keyboard_list().cloned();
        let Some(list) = list else {
            self.md_key(lhs, cx);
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
        let pending_g = std::mem::take(&mut self.state.borrow_mut().pending_g);
        let target = match lhs {
            "j" | "<Down>" | "<C-n>" => Some(current.map_or(0, |c| (c + 1).min(last))),
            "k" | "<Up>" | "<C-p>" => Some(current.map_or(0, |c| c.saturating_sub(1))),
            "<C-d>" | "<PageDown>" => Some(current.map_or(0, |c| (c + page).min(last))),
            "<C-u>" | "<PageUp>" => Some(current.map_or(0, |c| c.saturating_sub(page))),
            "G" | "<End>" => Some(last),
            "<Home>" => Some(0),
            "g" if pending_g => Some(0),
            "g" => {
                self.state.borrow_mut().pending_g = true;
                None
            }
            _ => None,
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
        match lhs {
            "<CR>" | "o" if expandable => toggle(&host_entity, model, &key, cx),
            "<CR>" | "o" => open(&host_entity, &list, &key, Via::Key, cx),
            "<Space>" if expandable => toggle(&host_entity, model, &key, cx),
            "l" | "<Right>" if expandable && !expanded => toggle(&host_entity, model, &key, cx),
            "l" | "<Right>" if !expandable => open(&host_entity, &list, &key, Via::Key, cx),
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

    /// Tab and Shift+Tab: move the keyboard to the next (or previous) list
    /// in the widget that has rows, selecting its first row if none is, so
    /// the keyboard's place shows.
    fn next_list(&mut self, forward: bool, cx: &mut Context<Self>) {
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
        if usable.is_empty() {
            return;
        }
        let at = current.and_then(|c| usable.iter().position(|l| l.model == c));
        let n = usable.len();
        let next = match at {
            Some(i) if forward => (i + 1) % n,
            Some(i) => (i + n - 1) % n,
            None => 0,
        };
        let next = usable[next].clone();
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
    }

    fn context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.state.borrow();
        let menu = state.menu.as_ref()?;
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let ui = host.ui;
        let mut panel = crate::elements::menu_panel("context-menu", chrome).on_mouse_down_out(
            cx.listener(|this, _, _, cx| {
                this.state.borrow_mut().menu = None;
                cx.notify();
            }),
        );
        let any_icon = menu.entries.iter().any(|e| e.icon.is_some() || e.checked);
        for (i, entry) in menu.entries.iter().enumerate() {
            let picked = entry.clone();
            let disabled = entry.disabled;
            let (mut row, fg) = crate::elements::menu_row(
                ("menu-item", i),
                chrome,
                ui,
                menu.selected == Some(i),
                disabled,
            );
            if any_icon {
                let glyph = if entry.checked {
                    Some("check")
                } else {
                    entry.icon.as_deref()
                };
                row = row.child(div().w(ui.icon).flex_none().when_some(glyph, |d, g| {
                    d.child(crate::elements::icon_view(
                        host,
                        g,
                        if entry.checked { chrome.accent } else { fg },
                    ))
                }));
            }
            row = row.child(div().flex_1().child(styled(host, &entry.label)));
            if let Some(key) = &entry.key {
                row = row.child(
                    div()
                        .text_size(ui.small)
                        .text_color(chrome.muted)
                        .font_features(crate::theme::key_features())
                        .child(crate::elements::key_label(key)),
                );
            }
            if !disabled {
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    this.state.borrow_mut().menu = None;
                    this.pick(picked.clone(), cx);
                    cx.notify();
                }));
            }
            panel = panel.child(row);
        }
        if menu.entries.is_empty() {
            panel = panel.child(
                div()
                    .h(ui.popup_row)
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .text_color(chrome.muted)
                    .child("Nothing to do here"),
            );
        }
        Some(
            deferred(anchored().position(menu.position).child(panel))
                .with_priority(1)
                .into_any_element(),
        )
    }

    /// Open the menu a list's `menu` function answered with, if it's the
    /// one this dock asked for.
    fn take_menu_reply(&mut self, cx: &mut Context<Self>) {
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
        if !entries.is_empty() {
            state.menu = Some(OpenMenu {
                position,
                entries,
                selected,
            });
        }
    }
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
/// keyboard's list, `keyboard`, when there's more than one).
fn element_key(
    tree: &Element,
    lhs: &str,
    host: &Host,
    keyboard: Option<u64>,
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
            } if k == lhs => found = Some((*h, via("key"))),
            Element::List {
                model, row_actions, ..
            } if !row_actions.is_empty() && keyboard.is_none_or(|k| k == *model) => {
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
            } if k == lhs => found = Some((*h, Value::Boolean(!checked))),
            Element::Select {
                key: Some(k),
                on_change: Some(h),
                disabled: false,
                items,
                value,
                ..
            } if k == lhs && !items.is_empty() => {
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
        self.sync_fields(cx);
        self.take_menu_reply(cx);
        // The find field opened (it takes the keyboard) or closed (the
        // dock does). One that lost the keyboard some other way closes.
        if let Some(find) = self.find.as_mut()
            && std::mem::take(&mut find.focus)
        {
            let handle = find.field.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        } else if self
            .find
            .as_ref()
            .is_some_and(|f| !f.field.read(cx).focus_handle.is_focused(window))
        {
            self.close_find(true, cx);
            self.refocus = false;
        }
        if std::mem::take(&mut self.refocus) {
            self.focus_handle.focus(window, cx);
        }
        // The keyboard was in a field that's gone (the widget changed views)
        // or on the dock itself: it goes to the field that asks for it.
        let lost = focused_field
            .as_ref()
            .is_some_and(|name| !self.state.borrow().inputs.contains_key(name));
        let wanted = self
            .want_field
            .as_ref()
            .and_then(|name| self.state.borrow().inputs.get(name).cloned());
        if let Some(field) = wanted {
            // widget:focus_input(key), now that the field is drawn.
            self.want_field = None;
            self.in_list = false;
            let handle = field.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        } else if (lost || (self.focus_handle.is_focused(window) && !self.in_list))
            && let Some(field) = &self.autofocus
        {
            let handle = field.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        } else if lost {
            self.focus_handle.focus(window, cx);
        }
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
        self.state.borrow_mut().focused = focused;
        self.report_focus(focused, cx);
        let tab_bar = self.tab_bar(focused, cx);
        let menu = self.context_menu(cx);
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

#[cfg(test)]
mod tests {
    use super::*;
    use gui_model::model::{Change, Item, TreeModel};

    fn item(key: &str) -> Item {
        Item {
            key: key.into(),
            text: vec![Span::plain(key)],
            ..Default::default()
        }
    }

    /// The keys of the rows `/` finds `query` in, from `from`.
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
