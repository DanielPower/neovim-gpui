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
    AnyElement, App, Context, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    Pixels, Point, ScrollStrategy, SharedString, UniformListScrollHandle, WeakEntity, Window,
    anchored, deferred, div, prelude::*, px, uniform_list,
};
use gui_model::layout::Side;
use gui_model::protocol::{Element, HandlerId, MenuItem, spans_text};
use rmpv::Value;

use crate::elements::{Ctx, DragGhost, element, icon, styled};
use crate::host::Host;
use crate::input::keystroke_to_nvim;
use crate::textfield::{FieldEvent, TextField};

/// A widget tab being dragged.
#[derive(Clone)]
pub struct DraggedTab {
    pub id: String,
    pub title: String,
    pub chrome: crate::theme::Chrome,
}

/// What a dock asks of the window.
pub enum DockEvent {
    /// Escape: give the keyboard back to the editor.
    FocusEditor,
}

impl gpui::EventEmitter<DockEvent> for DockView {}

/// An open context menu.
struct OpenMenu {
    position: Point<Pixels>,
    key: String,
    items: Vec<MenuItem>,
}

/// A list or tree's handlers, for keyboard use.
#[derive(Clone)]
pub struct ListInfo {
    model: u64,
    on_open: Option<HandlerId>,
    on_select: Option<HandlerId>,
}

/// A dock's view state that drawing code (including list row closures) needs.
#[derive(Default)]
pub struct DockState {
    scroll: HashMap<u64, UniformListScrollHandle>,
    /// Row count at which `on_near_end` last fired, per model, so it fires
    /// once per page.
    near_end: HashMap<u64, usize>,
    menu: Option<OpenMenu>,
    /// The list the keyboard drives: the last one clicked, else the first.
    active_list: Option<ListInfo>,
    /// Lists drawn this frame, in order.
    lists: Vec<ListInfo>,
    /// The first key of a two-key sequence (`gg`).
    pending_g: bool,
    /// The last item scrolled to for each model's `reveal`, and the model
    /// version then.
    revealed: HashMap<u64, (String, u64)>,
    /// Parsed Markdown per text model, and the model version parsed.
    pub markdown: HashMap<u64, (u64, Rc<Vec<crate::markdown::Block>>)>,
    /// Text fields by widget and key, kept across renders.
    pub inputs: HashMap<String, Entity<TextField>>,
    /// Scroll positions of columns that follow their end.
    pub follow: HashMap<String, gpui::ScrollHandle>,
    /// Whether this frame draws a Neovim window, which then redraws with
    /// the editor.
    pub has_view: bool,
    /// Widths of tab bars from the last frame, for their layout.
    pub widths: HashMap<String, gpui::Pixels>,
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
        let changed = h.selection.insert(info.model, key.to_string()) != Some(key.to_string());
        if changed && let Some(handler) = info.on_select {
            h.fire(handler, args_key(key), cx);
        }
        cx.notify();
    });
}

/// How an item was opened, for `on_open`: plugins usually move focus to
/// what they opened from the keyboard but not from a click.
#[derive(Clone, Copy)]
enum Via {
    Mouse,
    Key,
}

fn open(host: &Entity<Host>, info: &ListInfo, key: &str, via: Via, cx: &mut App) {
    if let Some(handler) = info.on_open {
        let via = match via {
            Via::Mouse => "mouse",
            Via::Key => "key",
        };
        let args = Value::Map(vec![("key".into(), key.into()), ("via".into(), via.into())]);
        host.update(cx, |h, cx| h.fire(handler, args, cx));
    }
}

/// Expand or collapse a tree node, loading its children if needed.
fn toggle(host: &Entity<Host>, model: u64, key: &str, cx: &mut App) {
    host.update(cx, |h, cx| {
        let Some(m) = h.models.trees.get_mut(&model) else {
            return;
        };
        let expanded = !m.is_expanded(key);
        let effects = m.set_expanded(key, expanded);
        for k in effects.load {
            h.call("_load", vec![model.into(), k.into()], cx);
        }
        cx.notify();
    });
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
        empty,
        grow,
    } = el
    else {
        return div().into_any_element();
    };
    let model = *model;
    let info = ListInfo {
        model,
        on_open: *on_open,
        on_select: *on_select,
    };
    ctx.state.borrow_mut().lists.push(info.clone());
    let chrome = ctx.chrome;
    let Some(m) = ctx.host.models.trees.get(&model) else {
        return div().into_any_element();
    };
    let count = m.visible_rows().len();
    if count == 0 {
        return div()
            .p_2()
            .text_color(chrome.muted)
            .child(styled(ctx.host, empty))
            .into_any_element();
    }
    let handle = ctx
        .state
        .borrow_mut()
        .scroll
        .entry(model)
        .or_default()
        .clone();
    // Scroll to an item Lua revealed (the host selected it), once.
    if let Some(key) = &m.reveal
        && ctx.state.borrow().revealed.get(&model) != Some(&(key.clone(), m.version))
        && let Some(ix) = m.visible_rows().iter().position(|r| &r.key == key)
    {
        handle.scroll_to_item(ix, ScrollStrategy::Center);
        ctx.state
            .borrow_mut()
            .revealed
            .insert(model, (key.clone(), m.version));
    }
    let tree = *tree;
    let menu = menu.clone();
    let on_near_end = *on_near_end;
    let line_height = ctx.host.line_height;
    let host = ctx.entity.clone();
    let dock = ctx.dock.clone();
    let state = ctx.state.clone();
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
                        &host,
                        &dock,
                        &state,
                        &info,
                        tree,
                        &menu,
                        ix,
                        line_height,
                        cx,
                    )
                })
                .collect::<Vec<_>>()
        },
    )
    .track_scroll(&handle)
    .w_full();
    if *grow {
        list.flex_1().min_h_0().into_any_element()
    } else {
        // Not growing: as tall as its rows, up to a dozen.
        list.h((line_height + px(4.)) * count.min(12) as f32)
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn row(
    host_entity: &Entity<Host>,
    dock: &WeakEntity<DockView>,
    state: &Rc<RefCell<DockState>>,
    info: &ListInfo,
    tree: bool,
    menu: &[MenuItem],
    ix: usize,
    line_height: Pixels,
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
    let expandable = tree && item.has_children;
    let expanded = m.is_expanded(&row.key);
    let loading = m.is_loading(&row.key);
    let key = row.key.clone();

    let mut el = div()
        .id(SharedString::from(format!("row-{model}-{key}")))
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .h(line_height + px(4.))
        .w_full()
        .pl(px(6. + 12. * row.depth as f32))
        .pr_2()
        .whitespace_nowrap()
        .overflow_hidden()
        .cursor_pointer()
        .when(selected, |d| {
            d.bg(chrome.selection_bg).text_color(chrome.selection_fg)
        })
        .when(!selected, |d| d.hover(move |s| s.bg(chrome.hover_bg)));
    if tree {
        let chevron = if !expandable {
            " "
        } else if expanded {
            "\u{f0d7}"
        } else {
            "\u{f0da}"
        };
        el = el.child(
            div()
                .w(px(10.))
                .flex_none()
                .text_color(chrome.muted)
                .when(loading, |d| d.opacity(0.5))
                .child(chevron),
        );
    }
    if let Some(glyph) = &item.icon {
        el = el.child(icon(host, glyph, item.icon_hl.as_deref(), chrome.panel_fg));
    }
    el = el.child(
        div()
            .flex_none()
            .max_w_full()
            .overflow_hidden()
            .text_ellipsis()
            .child(styled(host, &item.text)),
    );
    el = if item.desc.is_empty() {
        el.child(div().flex_1())
    } else {
        el.child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(chrome.muted)
                .child(styled(host, &item.desc)),
        )
    };
    if !item.badge.is_empty() {
        el = el.child(div().flex_none().child(styled(host, &item.badge)));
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
                let handle = dock.read(cx).focus_handle.clone();
                handle.focus(window, cx);
            }
            state.borrow_mut().active_list = Some(info.clone());
            select(&host, &info, &key, cx);
            if expandable && e.click_count() < 2 {
                toggle(&host, model, &key, cx);
            } else {
                open(&host, &info, &key, Via::Mouse, cx);
            }
        });
    }
    if !menu.is_empty() {
        let (host, dock, state, info, items) = (
            host_entity.clone(),
            dock.clone(),
            state.clone(),
            info.clone(),
            menu.to_vec(),
        );
        el = el.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
            select(&host, &info, &key, cx);
            state.borrow_mut().menu = Some(OpenMenu {
                position: e.position,
                key: key.clone(),
                items: items.clone(),
            });
            if let Some(dock) = dock.upgrade() {
                dock.update(cx, |_, cx| cx.notify());
            }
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
        // A Neovim window in the dock changes with every redraw.
        if let Some(editor) = host.read(cx).editor() {
            cx.observe(&editor, |this: &mut Self, _, cx| {
                if this.state.borrow().has_view {
                    cx.notify();
                }
            })
            .detach();
        }
        let focus_handle = cx.focus_handle();
        // A widget with a text field to type in hands it the keyboard.
        cx.on_focus(&focus_handle, window, |this: &mut Self, window, cx| {
            if let Some(field) = &this.autofocus {
                let handle = field.read(cx).focus_handle.clone();
                handle.focus(window, cx);
            }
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
        }
    }

    /// Make sure the active widget's text fields exist and match its tree.
    fn sync_fields(&mut self, cx: &mut Context<Self>) {
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let Some(widget) = host.layout.active(self.side).map(str::to_string) else {
            self.autofocus = None;
            return;
        };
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
        for (name, value, placeholder, multiline, handlers, autofocus) in found {
            self.field_handlers
                .borrow_mut()
                .insert(name.clone(), handlers);
            let existing = self.state.borrow().inputs.get(&name).cloned();
            let field = match existing {
                Some(f) => f,
                None => {
                    let f = cx.new(|cx| TextField::new(multiline, chrome, cx));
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

    fn tab_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let side = self.side;
        let ids: Vec<String> = host
            .layout
            .widgets(side)
            .into_iter()
            .map(str::to_string)
            .collect();
        let active = host.layout.active(side).map(str::to_string);
        let mut bar = div()
            .id(SharedString::from(format!("tabbar-{}", side.name())))
            .flex()
            .flex_row()
            .flex_none()
            .items_end()
            .h(host.line_height + px(12.))
            .px_1()
            .gap_1()
            .bg(chrome.tabbar_bg)
            .text_color(chrome.tab_fg)
            .border_b_1()
            .border_color(chrome.border)
            .overflow_x_scroll();
        if ids.is_empty() {
            bar = bar.child(
                div()
                    .px_2()
                    .pb(px(5.))
                    .text_color(chrome.tab_active_fg)
                    .child(format!("{} panel", capitalize(side.name()))),
            );
        }
        for (index, id) in ids.iter().enumerate() {
            let Some(w) = host.widgets.get(id) else {
                continue;
            };
            let selected = active.as_deref() == Some(id.as_str());
            let title = spans_text(&w.spec.title);
            let (click_host, drop_host, id_click) =
                (self.host.clone(), self.host.clone(), id.clone());
            let dragged = DraggedTab {
                id: id.clone(),
                title: title.clone(),
                chrome,
            };
            let mut tab = div()
                .id(SharedString::from(format!("tab-{id}")))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(4.))
                .flex_none()
                .cursor_pointer()
                .border_b_2()
                .border_color(gpui::transparent_black())
                .when(selected, |t| {
                    t.text_color(chrome.tab_active_fg)
                        .border_color(chrome.accent)
                })
                .hover(move |s| s.text_color(chrome.tab_active_fg))
                .on_click(move |_, _, cx| {
                    click_host.update(cx, |h, cx| h.activate(&id_click, cx));
                })
                .on_drag(dragged, |tab, _, window, cx| {
                    cx.new(|_| DragGhost::new(tab.title.clone(), tab.chrome, window))
                })
                .drag_over::<DraggedTab>(move |s, _, _, _| s.bg(chrome.hover_bg))
                .on_drop(move |tab: &DraggedTab, _, cx| {
                    let tab = tab.id.clone();
                    drop_host.update(cx, |h, cx| h.move_widget(&tab, side, index, cx));
                });
            if let Some(glyph) = &w.spec.icon {
                tab = tab.child(SharedString::from(glyph.clone()));
            }
            bar = bar.child(tab.child(title));
        }
        // The empty rest of the bar: drop to put a tab last.
        let drop_host = self.host.clone();
        let count = ids.len();
        bar.child(
            div()
                .id("tabbar-rest")
                .flex_1()
                .h_full()
                .drag_over::<DraggedTab>(move |s, _, _, _| s.bg(chrome.hover_bg))
                .on_drop(move |tab: &DraggedTab, _, cx| {
                    let tab = tab.id.clone();
                    drop_host.update(cx, |h, cx| h.move_widget(&tab, side, count, cx));
                }),
        )
        .into_any_element()
    }

    /// Keys while the dock has focus.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A text field in the widget has the keyboard.
        if !self.focus_handle.is_focused(window) {
            return;
        }
        let k = &event.keystroke;
        let Some(lhs) = keystroke_to_nvim(k, false).or_else(|| {
            k.key_char
                .clone()
                .filter(|c| !c.is_empty())
                .map(|c| crate::input::escape_text(&c))
        }) else {
            return;
        };
        cx.stop_propagation();
        if self.state.borrow_mut().menu.take().is_some() {
            cx.notify();
            if lhs == "<Esc>" {
                return;
            }
        }
        // The widget's own keys first.
        let host = self.host.read(cx);
        if let Some(widget) = host.layout.active(self.side)
            && host
                .widgets
                .get(widget)
                .is_some_and(|w| w.spec.keys.iter().any(|key| key == &lhs))
        {
            let widget = widget.to_string();
            self.host.update(cx, |h, cx| {
                h.call("_key", vec![widget.into(), lhs.into()], cx)
            });
            return;
        }
        if lhs == "<Esc>" {
            cx.emit(DockEvent::FocusEditor);
            return;
        }
        self.list_key(&lhs, cx);
    }

    /// Vim-style movement in the focused list or tree.
    fn list_key(&mut self, lhs: &str, cx: &mut Context<Self>) {
        let list = {
            let state = self.state.borrow();
            state
                .active_list
                .clone()
                .filter(|l| state.lists.iter().any(|x| x.model == l.model))
                .or_else(|| state.lists.first().cloned())
        };
        let Some(list) = list else {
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
                .scroll
                .entry(model)
                .or_default()
                .scroll_to_item(ix, ScrollStrategy::Nearest);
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
                    if let Some(ix) = self
                        .host
                        .read(cx)
                        .models
                        .trees
                        .get(&model)
                        .and_then(|m| m.visible_rows().iter().position(|r| r.key == parent))
                    {
                        self.state
                            .borrow_mut()
                            .scroll
                            .entry(model)
                            .or_default()
                            .scroll_to_item(ix, ScrollStrategy::Nearest);
                    }
                }
            }
            _ => {}
        }
    }

    fn context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.state.borrow();
        let menu = state.menu.as_ref()?;
        let host = self.host.read(cx);
        let chrome = host.chrome;
        let mut panel = div()
            .id("context-menu")
            .flex()
            .flex_col()
            .py_1()
            .min_w(px(160.))
            .rounded_md()
            .border_1()
            .border_color(chrome.border)
            .bg(chrome.panel_bg)
            .text_color(chrome.panel_fg)
            .shadow_md()
            // Clicks on the menu don't reach what's underneath.
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.state.borrow_mut().menu = None;
                cx.notify();
            }));
        for (i, item) in menu.items.iter().enumerate() {
            let handler = item.on_click;
            let key = menu.key.clone();
            panel = panel.child(
                div()
                    .id(("menu-item", i))
                    .px_3()
                    .py(px(2.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(chrome.selection_bg).text_color(chrome.selection_fg))
                    .child(styled(host, &item.label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.borrow_mut().menu = None;
                        if let Some(handler) = handler {
                            let key = key.clone();
                            this.host
                                .update(cx, |h, cx| h.fire(handler, args_key(&key), cx));
                        }
                        cx.notify();
                    })),
            );
        }
        Some(
            deferred(anchored().position(menu.position).child(panel))
                .with_priority(1)
                .into_any_element(),
        )
    }
}

impl Render for DockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        {
            let mut state = self.state.borrow_mut();
            state.lists.clear();
            state.has_view = false;
        }
        let focused_field = self.state.borrow().inputs.iter().find_map(|(name, f)| {
            f.read(cx)
                .focus_handle
                .is_focused(window)
                .then(|| name.clone())
        });
        self.sync_fields(cx);
        // The keyboard was in a field that's gone (the widget changed views)
        // or on the dock itself: it goes to the field that asks for it.
        let lost = focused_field
            .as_ref()
            .is_some_and(|name| !self.state.borrow().inputs.contains_key(name));
        if (lost || self.focus_handle.is_focused(window))
            && let Some(field) = &self.autofocus
        {
            let handle = field.read(cx).focus_handle.clone();
            handle.focus(window, cx);
        } else if lost {
            self.focus_handle.focus(window, cx);
        }
        let tab_bar = self.tab_bar(cx);
        let menu = self.context_menu(cx);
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
                    chrome,
                };
                element(tree, &ctx, "root")
            }
            (Some(_), None) => div().into_any_element(),
            (None, _) => div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .text_color(chrome.muted)
                .child("Nothing here yet.")
                .child(
                    "Plugins add panels with require(\"neovim_gpui\").widget(), and you can drag any panel's tab here.",
                )
                .into_any_element(),
        };
        let drop_host = self.host.clone();
        let count = host.layout.widgets(side).len();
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
            .text_size(host.font_size)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.focus_handle.focus(window, cx)),
            )
            // Dropping a tab anywhere on the dock puts it last.
            .drag_over::<DraggedTab>(move |s, _, _, _| s.border_1().border_color(chrome.accent))
            .on_drop(move |tab: &DraggedTab, _, cx| {
                let tab = tab.id.clone();
                drop_host.update(cx, |h, cx| h.move_widget(&tab, side, count, cx));
            })
            .child(tab_bar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_1()
                    .child(body),
            )
            .children(menu)
    }
}
