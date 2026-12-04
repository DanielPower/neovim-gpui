//! Elements that hold other content in a widget: a Neovim window
//! (`gui.buffer{}`), a tab bar (`gui.tab_view{}`) and two panes with a
//! divider (`gui.split{}`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, Bounds, CursorStyle, MouseButton, Pixels, SharedString, canvas, div, prelude::*, px,
};
use gui_model::protocol::{Container, Element, HandlerId, TabItem, TabsLayout};
use rmpv::Value;

use crate::elements::{Ctx, element, icon, styled, tooltip};

/// An external Neovim window drawn in the widget, filling the space left.
/// Clicking it gives the keyboard to Neovim, in that window.
pub fn buffer(win: Option<u64>, ctx: &Ctx, path: &str) -> AnyElement {
    let chrome = ctx.chrome;
    ctx.state.borrow_mut().has_view = true;
    let base = div()
        .id(SharedString::from(format!("{}:{path}", ctx.widget)))
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .overflow_hidden()
        .bg(chrome.editor_bg);
    // A widget the layout puts in two docks: a Neovim window can only be
    // drawn once, so only the first dock showing the widget gets it.
    if ctx.host.layout.first_shown(ctx.widget) != Some(ctx.side) {
        return base.into_any_element();
    }
    let (Some(win), Some(editor)) = (
        win.map(|w| nvim_ui::redraw::Handle(w as i64)),
        ctx.host.editor(),
    ) else {
        return base.into_any_element();
    };
    // Where the grid was drawn, for turning mouse positions into cells.
    let drawn: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();

    let mouse_down = {
        let (editor, drawn) = (editor.clone(), drawn.clone());
        move |event: &gpui::MouseDownEvent, window: &mut gpui::Window, cx: &mut gpui::App| {
            cx.stop_propagation();
            let Some(bounds) = drawn.get() else { return };
            editor.update(cx, |ed, cx| {
                if let Some(grid) = ed.external_grid(win) {
                    let cell = ed.external_cell(event.position - bounds.origin);
                    ed.grid_mouse_down(event, grid, cell, window, cx);
                }
            });
        }
    };
    let mouse_up = {
        let (editor, drawn) = (editor.clone(), drawn.clone());
        move |event: &gpui::MouseUpEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            let Some(bounds) = drawn.get() else { return };
            editor.update(cx, |ed, _| {
                if let Some(grid) = ed.external_grid(win) {
                    let cell = ed.external_cell(event.position - bounds.origin);
                    ed.grid_mouse_up(event, grid, cell);
                }
            });
        }
    };
    let mouse_move = {
        let (editor, drawn) = (editor.clone(), drawn.clone());
        move |event: &gpui::MouseMoveEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            if event.pressed_button.is_none() {
                return;
            }
            let Some(bounds) = drawn.get() else { return };
            editor.update(cx, |ed, _| {
                if let Some(grid) = ed.external_grid(win) {
                    let cell = ed.external_cell(event.position - bounds.origin);
                    ed.grid_mouse_move(event, grid, cell);
                }
            });
        }
    };
    let scroll = {
        let (editor, drawn) = (editor.clone(), drawn.clone());
        move |event: &gpui::ScrollEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            cx.stop_propagation();
            let Some(bounds) = drawn.get() else { return };
            editor.update(cx, |ed, cx| {
                if let Some(grid) = ed.external_grid(win) {
                    let (r, c) = ed.external_cell(event.position - bounds.origin);
                    ed.scroll_grid(event, grid, r.max(0) as u64, c.max(0) as u64, cx);
                }
            });
        }
    };

    let fit = editor.clone();
    let paint_editor = editor;
    let mut base = base.cursor(CursorStyle::IBeam);
    for button in crate::editor::MOUSE_BUTTONS {
        base = base
            .on_mouse_down(button, mouse_down.clone())
            .on_mouse_up(button, mouse_up.clone());
    }
    base.on_mouse_move(mouse_move)
        .on_scroll(scroll)
        .child(
            canvas(
                move |bounds, _, cx| {
                    drawn.set(Some(bounds));
                    fit.update(cx, |ed, cx| {
                        if let Some(grid) = ed.external_grid(win) {
                            ed.fit_external(grid, bounds.size, cx);
                        }
                    });
                },
                move |bounds, (), window, cx| {
                    let frame = paint_editor
                        .read(cx)
                        .external_frame(win, bounds.size, window);
                    if let Some((_, frame)) = frame {
                        let mask = gpui::ContentMask { bounds };
                        window.with_content_mask(Some(mask), |window| {
                            frame.paint(bounds.origin, window, cx)
                        });
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// What a [`Element::Tabs`] is made of.
pub struct Tabs<'a> {
    pub items: &'a [TabItem],
    pub active: Option<&'a str>,
    pub on_select: Option<HandlerId>,
    pub on_close: Option<HandlerId>,
    pub actions: &'a [Element],
    pub layout: TabsLayout,
    pub min_width: f32,
    pub body: &'a Container,
}

/// Width of the tab list when it's on the right.
const SIDE_LIST_WIDTH: Pixels = px(180.);

/// A tab bar and the body under (or beside) it. In the automatic layout the
/// tabs go down the right side once the element is at least `min_width`
/// wide, and along the top when it's narrower.
pub fn tabs(t: Tabs, ctx: &Ctx, path: &str) -> AnyElement {
    let chrome = ctx.chrome;
    let id = format!("{}:{path}", ctx.widget);
    let width = ctx.state.borrow().widths.get(&id).copied();
    let wide_enough = |w: Pixels| w >= px(t.min_width);
    let vertical = match t.layout {
        TabsLayout::Vertical => true,
        TabsLayout::Horizontal => false,
        TabsLayout::Auto => width.is_some_and(wide_enough),
    };

    let body_children: Vec<AnyElement> = t
        .body
        .children
        .iter()
        .enumerate()
        .map(|(i, child)| element(child, ctx, &format!("{path}.{i}")))
        .collect();
    let body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .children(body_children);
    let body = crate::elements::note_places(body, ctx, path, t.body.children.iter().enumerate());

    let fire = |handler: Option<HandlerId>, key: &str| {
        let host = ctx.entity.clone();
        let key = key.to_string();
        move |cx: &mut gpui::App| {
            if let Some(handler) = handler {
                let args = Value::Map(vec![("key".into(), key.clone().into())]);
                host.update(cx, |h, cx| h.fire(handler, args, cx));
            }
        }
    };

    // Where the keyboard is (design guide, "Focus and state"): the accent
    // marks the current tab only while this dock has focus.
    let focused = ctx.state.borrow().focused;
    let tab = |item: &TabItem, i: usize| -> AnyElement {
        let selected = t.active == Some(item.key.as_str());
        let select = fire(t.on_select, &item.key);
        let close = fire(t.on_close, &item.key);
        let close_middle = fire(t.on_close, &item.key);
        let mut d = div()
            .id(SharedString::from(format!("{id}:tab{i}")))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px_2()
            .h(ctx.host.ui.row)
            .min_w_0()
            .cursor_pointer()
            .text_color(chrome.tab_fg)
            .when(!selected, |d| d.hover(move |s| s.bg(chrome.hover_bg)))
            .on_click(move |_, _, cx| select(cx))
            .on_mouse_down(MouseButton::Middle, move |_, _, cx| {
                cx.stop_propagation();
                close_middle(cx)
            });
        d = if vertical {
            d.mx_1()
                .rounded(crate::theme::RADIUS_ROW)
                .when(selected && focused, |d| {
                    d.bg(chrome.selection_bg)
                        .text_color(chrome.selection_fg)
                        .border_1()
                        .border_color(chrome.accent_line)
                })
                .when(selected && !focused, |d| {
                    d.bg(chrome.selection_inactive_bg)
                        .text_color(chrome.panel_fg)
                })
        } else {
            d.flex_none()
                .h(ctx.host.ui.row + px(6.))
                .max_w(px(170.))
                .border_b_2()
                .border_color(gpui::transparent_black())
                .when(selected, |d| {
                    d.text_color(chrome.panel_fg).border_color(if focused {
                        chrome.accent
                    } else {
                        chrome.border_strong
                    })
                })
        };
        if let Some(glyph) = &item.icon {
            d = d.child(icon(ctx.host, glyph, item.icon_hl.as_deref(), chrome.muted));
        }
        d = d.child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(styled(ctx.host, &item.label)),
        );
        if t.on_close.is_some() {
            let group = SharedString::from(format!("{id}:tab{i}:group"));
            let close_group = SharedString::from(format!("{id}:tab{i}:close-group"));
            d = d.group(group.clone()).child(
                div()
                    .id(SharedString::from(format!("{id}:tab{i}:close")))
                    .group(close_group.clone())
                    .flex_none()
                    .p(px(2.))
                    .rounded(crate::theme::RADIUS_SM)
                    // Only on the selected tab and the one under the mouse.
                    .when(!selected, |d| d.invisible())
                    .group_hover(group, |s| s.visible())
                    .hover(move |s| s.bg(chrome.hover_bg).text_color(chrome.panel_fg))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        close(cx)
                    })
                    .child(crate::elements::icon_hover(
                        "x",
                        px(14.),
                        chrome.muted,
                        close_group,
                        chrome.panel_fg,
                    )),
            );
        }
        if let Some(tip) = &item.tooltip {
            d = d.tooltip(tooltip(tip.clone(), chrome));
        }
        d.into_any_element()
    };

    let actions: Vec<AnyElement> = t
        .actions
        .iter()
        .enumerate()
        .map(|(i, a)| element(a, ctx, &format!("{path}.a{i}")))
        .collect();
    let items: Vec<AnyElement> = t
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| tab(it, i))
        .collect();

    let measure = measure(ctx, &id, t.layout == TabsLayout::Auto, t.min_width);

    let root = div()
        .relative()
        .flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(measure);
    if vertical {
        let list = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(SIDE_LIST_WIDTH)
            .h_full()
            .border_l_1()
            .border_color(chrome.border)
            .bg(chrome.panel_bg)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .justify_end()
                    .gap_1()
                    .px_1()
                    .py_1()
                    .children(actions),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}:list")))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(items),
            );
        root.flex_row().child(body).child(list).into_any_element()
    } else {
        let bar = div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .w_full()
            .border_b_1()
            .border_color(chrome.border)
            .bg(chrome.panel_bg)
            .child(
                div()
                    .id(SharedString::from(format!("{id}:strip")))
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .children(items),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .gap_1()
                    .px_1()
                    .children(actions),
            );
        root.flex_col().child(bar).child(body).into_any_element()
    }
}

/// Measure an element each frame, into [`crate::dock::DockState::widths`]
/// under `id`; when its width crosses `min_width` (and the layout is
/// automatic), draw again, since the width is only known after layout.
fn measure(ctx: &Ctx, id: &str, auto: bool, min_width: f32) -> impl IntoElement + use<> {
    let state = ctx.state.clone();
    let dock = ctx.dock.clone();
    let id = id.to_string();
    canvas(
        move |bounds, window, _| {
            let before = state.borrow_mut().widths.insert(id, bounds.size.width);
            let flips = auto
                && before.map(|w| w >= px(min_width)) != Some(bounds.size.width >= px(min_width));
            if flips {
                window.on_next_frame(move |_, cx| {
                    dock.update(cx, |_, cx| cx.notify()).ok();
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// What a [`Element::Split`] is made of.
pub struct Split<'a> {
    pub id: &'a str,
    pub ratio: f32,
    pub layout: TabsLayout,
    pub min_width: f32,
    pub min_size: f32,
    pub body: &'a Container,
}

/// The grab area of a split's divider; the line in it is 1px.
const DIVIDER: Pixels = px(5.);

/// A split's divider being dragged: the ratio's key.
#[derive(Clone)]
struct DraggedSplit(String);

/// Drawn under the pointer while dragging a divider: nothing.
pub struct NoPreview;

impl gpui::Render for NoPreview {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Two panes and a divider between them that the user drags. Side by side
/// once the element is `min_width` wide (or always/never, by `layout`),
/// stacked otherwise. Each pane is a column filling its share, so a list in
/// it gets the pane's whole height. The dragged ratio is kept by the host
/// (saved with the layout) under the widget's and split's names.
pub fn split(s: Split, ctx: &Ctx, path: &str) -> AnyElement {
    let chrome = ctx.chrome;
    let el_id = format!("{}:{path}", ctx.widget);
    let key = gui_model::layout::split_key(ctx.widget, if s.id.is_empty() { path } else { s.id });
    let width = ctx.state.borrow().widths.get(&el_id).copied();
    let wide_enough = |w: Pixels| w >= px(s.min_width);
    let side_by_side = match s.layout {
        TabsLayout::Vertical => true,
        TabsLayout::Horizontal => false,
        TabsLayout::Auto => width.is_some_and(wide_enough),
    };
    let ratio = ctx
        .host
        .layout
        .saved
        .splits
        .get(&key)
        .copied()
        .unwrap_or(s.ratio)
        .clamp(0., 1.);
    let dragging = ctx.state.borrow().split_drag.as_deref() == Some(key.as_str());

    let pane = |i: usize, share: f32| {
        let mut d = div()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .overflow_hidden();
        // Both panes start from nothing and share what's left after the
        // divider in proportion.
        d.style().flex_grow = Some(share);
        d.style().flex_shrink = Some(1.);
        d.style().flex_basis = Some(px(0.).into());
        if let Some(child) = s.body.children.get(i) {
            d = d.child(element(child, ctx, &format!("{path}.{i}")));
            d = crate::elements::note_places(d, ctx, path, std::iter::once((i, child)));
        }
        d
    };
    let first = pane(0, ratio);
    let second = pane(1, 1. - ratio);

    let group = SharedString::from(format!("{el_id}:divider"));
    let accent = chrome.accent;
    let line = div()
        .bg(if dragging { accent } else { chrome.border })
        .group_hover(group.clone(), move |st| st.bg(accent));
    let thick = if dragging { px(2.) } else { px(1.) };
    let reset = {
        let host = ctx.entity.clone();
        let key = key.clone();
        move |e: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            if e.click_count() == 2 {
                host.update(cx, |h, cx| {
                    if h.layout.saved.splits.remove(&key).is_some() {
                        h.layout_changed(cx);
                    }
                });
            }
        }
    };
    let grab = div()
        .id(group.clone())
        .group(group)
        .flex()
        .flex_none()
        .justify_center()
        .items_center()
        .on_drag(DraggedSplit(key.clone()), |_, _, _, cx| {
            cx.new(|_| NoPreview)
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(reset);
    let divider = if side_by_side {
        grab.w(DIVIDER)
            .h_full()
            .flex_row()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(line.w(thick).h_full())
    } else {
        grab.h(DIVIDER)
            .w_full()
            .flex_col()
            .cursor(CursorStyle::ResizeUpDown)
            .child(line.h(thick).w_full())
    };

    // Dragging: the divider follows the pointer, keeping both panes at
    // least `min_size`; the new ratio is saved when the button goes up.
    let on_move = {
        let host = ctx.entity.clone();
        let state = ctx.state.clone();
        let dock = ctx.dock.clone();
        let key = key.clone();
        let min_size = s.min_size;
        move |e: &gpui::DragMoveEvent<DraggedSplit>, _: &mut gpui::Window, cx: &mut gpui::App| {
            if e.drag(cx).0 != key {
                return;
            }
            let b = e.bounds;
            let (pos, start, total) = if side_by_side {
                (e.event.position.x, b.origin.x, b.size.width)
            } else {
                (e.event.position.y, b.origin.y, b.size.height)
            };
            let total = f32::from(total - DIVIDER);
            let at = f32::from(pos - start - DIVIDER / 2.);
            let ratio = gui_model::layout::clamp_split(at / total.max(1.), total, min_size);
            state.borrow_mut().split_drag = Some(key.clone());
            host.update(cx, |h, _| {
                h.layout.saved.splits.insert(key.clone(), ratio);
            });
            dock.update(cx, |_, cx| cx.notify()).ok();
        }
    };
    // A mouse up anywhere ends the drag (it may land outside the dock).
    let end_drag = {
        let host = ctx.entity.clone();
        let state = ctx.state.clone();
        let dock = ctx.dock.clone();
        let key = key.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let (host, state, dock, key) =
                    (host.clone(), state.clone(), dock.clone(), key.clone());
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase != gpui::DispatchPhase::Capture
                        || state.borrow().split_drag.as_deref() != Some(key.as_str())
                    {
                        return;
                    }
                    state.borrow_mut().split_drag = None;
                    host.update(cx, |h, cx| h.layout_changed(cx));
                    dock.update(cx, |_, cx| cx.notify()).ok();
                });
            },
        )
        .absolute()
        .size_0()
    };

    let root = div()
        .id(SharedString::from(el_id.clone()))
        .relative()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .child(measure(
            ctx,
            &el_id,
            s.layout == TabsLayout::Auto,
            s.min_width,
        ))
        .child(end_drag)
        .on_drag_move(on_move);
    let root = if side_by_side {
        root.flex_row()
    } else {
        root.flex_col()
    };
    root.child(first)
        .child(divider)
        .child(second)
        .into_any_element()
}
