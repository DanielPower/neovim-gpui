//! Buffer tab strips above each Neovim window (in the room the editor
//! makes for them, see `renderer::strips`), and the drop zones that let a dragged tab move to another window or split one.
//!
//! The tab lists live in Lua (`neovim_gpui/tabs.lua`); this draws them and
//! sends what the user does back as `_tab` calls.

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, Entity, Hsla, MouseButton, Pixels, Point,
    SharedString, div, point, prelude::*, px, size,
};
use gui_model::protocol::{BufTab, WinTabs, WinTitle};
use nvim_ui::ui::{Placement, UiState};
use rmpv::Value;
use std::time::Duration;

use crate::elements::{DragGhost, color, tooltip};
use crate::host::Host;
use crate::renderer::GridBox;
use crate::theme::Chrome;

/// A buffer tab being dragged.
#[derive(Clone)]
pub struct DraggedBufTab {
    pub win: u64,
    pub buf: u64,
    pub name: String,
    pub chrome: Chrome,
}

/// What the strips need to know about the editor.
pub struct Geometry<'a> {
    /// Where the editor drew each grid in its last frame.
    pub boxes: &'a [GridBox],
    /// How tall a strip is (zero when there's no room for them).
    pub strip: Pixels,
}

/// A Neovim window on screen and its strip, in pixels from the editor's
/// top-left: the strip is the top `strip` of it.
struct WinArea {
    x: Pixels,
    y: Pixels,
    width: Pixels,
    height: Pixels,
}

fn windows(ui: &UiState, geo: &Geometry) -> Vec<(u64, WinArea)> {
    if geo.strip <= px(0.) {
        return Vec::new();
    }
    geo.boxes
        .iter()
        .filter_map(|gb| match ui.placements.get(&gb.grid)? {
            Placement::Window { win, .. } => {
                let cells = gb.cells_size();
                Some((
                    win.0 as u64,
                    WinArea {
                        x: gb.origin.x,
                        y: gb.origin.y - geo.strip,
                        width: cells.width,
                        height: cells.height + geo.strip,
                    },
                ))
            }
            _ => None,
        })
        .collect()
}

/// Where a tab dropped at a point would go.
#[derive(Clone, Debug, PartialEq)]
pub enum DropAction {
    /// Into a window's strip, at a 1-based position (past the end appends).
    Move { win: u64, index: usize },
    /// Beside a window, in a new split: "left", "right", "above", "below".
    Split { win: u64, dir: &'static str },
}

impl DropAction {
    /// As `_import` takes it.
    pub fn to_value(&self) -> Value {
        match self {
            DropAction::Move { win, index } => Value::Map(vec![
                ("kind".into(), "move".into()),
                ("win".into(), (*win).into()),
                ("index".into(), (*index as u64).into()),
            ]),
            DropAction::Split { win, dir } => Value::Map(vec![
                ("kind".into(), "split".into()),
                ("win".into(), (*win).into()),
                ("dir".into(), (*dir).into()),
            ]),
        }
    }
}

/// A drop target and the area to highlight for it, from the editor's
/// top-left.
#[derive(Clone, Debug, PartialEq)]
pub struct DropTarget {
    pub action: DropAction,
    pub rect: Bounds<Pixels>,
}

/// The zones of a window's body: (x, y, width, height, split direction or
/// `None` for the middle), relative to the body's top-left.
fn zones(w: Pixels, h: Pixels) -> [(Pixels, Pixels, Pixels, Pixels, Option<&'static str>); 5] {
    let edge_w = w * 0.25;
    let edge_h = h * 0.25;
    [
        (px(0.), px(0.), edge_w, h, Some("left")),
        (w - edge_w, px(0.), edge_w, h, Some("right")),
        (edge_w, px(0.), w - edge_w * 2., edge_h, Some("above")),
        (edge_w, h - edge_h, w - edge_w * 2., edge_h, Some("below")),
        (edge_w, edge_h, w - edge_w * 2., h - edge_h * 2., None),
    ]
}

/// What's under `point` (from the editor's top-left) for a tab dragged in
/// from another window.
pub fn hit_test(
    ui: &UiState,
    geo: &Geometry,
    host: &Host,
    at: Point<Pixels>,
) -> Option<DropTarget> {
    for (win, area) in windows(ui, geo) {
        let Some(tabs) = host.tabs.iter().find(|t| t.win == win) else {
            continue;
        };
        let strip = Bounds::new(point(area.x, area.y), size(area.width, geo.strip));
        if strip.contains(&at) {
            return Some(DropTarget {
                action: DropAction::Move {
                    win,
                    index: tabs.tabs.len() + 1,
                },
                rect: strip,
            });
        }
        let body_origin = point(area.x, area.y + geo.strip);
        let body = Bounds::new(body_origin, size(area.width, area.height - geo.strip));
        if !body.contains(&at) {
            continue;
        }
        for (x, y, w, h, dir) in zones(body.size.width, body.size.height) {
            let rect = Bounds::new(point(body_origin.x + x, body_origin.y + y), size(w, h));
            if rect.contains(&at) {
                let action = match dir {
                    Some(dir) => DropAction::Split { win, dir },
                    None => DropAction::Move {
                        win,
                        index: tabs.tabs.len() + 1,
                    },
                };
                return Some(DropTarget { action, rect });
            }
        }
    }
    None
}

fn call(host: &Entity<Host>, args: Vec<Value>, cx: &mut App) {
    host.update(cx, |h, cx| h.call("_tab", args, cx));
}

/// Everything drawn over the editor: a strip per window and, while a tab is
/// being dragged, the drop zones.
pub fn overlay(
    host_entity: &Entity<Host>,
    workspace: &gpui::WeakEntity<crate::workspace::Workspace>,
    menu_open: bool,
    ui: &UiState,
    geo: Geometry,
    hint: Option<&DropTarget>,
    cx: &App,
) -> AnyElement {
    let host = host_entity.read(cx);
    let chrome = host.chrome;
    let mut layer = div().absolute().top_0().left_0().size_full();
    if host.tabs.is_empty() {
        return layer.into_any_element();
    }
    let dragging = cx.has_active_drag();
    for (win, area) in windows(ui, &geo) {
        let Some(tabs) = host.tabs.iter().find(|t| t.win == win) else {
            continue;
        };
        layer = layer.child(strip(
            host_entity,
            workspace,
            menu_open,
            host,
            tabs,
            &area,
            &geo,
            host.current_win == win,
            chrome,
        ));
        if dragging && area.height > geo.strip * 2. {
            layer = layer.child(drop_zones(host_entity, win, &area, &geo, chrome));
        }
    }
    // A tab dragged from another window over this one (over the strips).
    if let Some(hint) = hint {
        layer = layer.child(
            div()
                .absolute()
                .left(hint.rect.origin.x)
                .top(hint.rect.origin.y)
                .w(hint.rect.size.width)
                .h(hint.rect.size.height)
                .bg(translucent(chrome.accent, 0.25)),
        );
    }
    layer.into_any_element()
}

/// The codicon close glyph.
const CLOSE: &str = "x";

fn translucent(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

#[allow(clippy::too_many_arguments)]
fn strip(
    host_entity: &Entity<Host>,
    workspace: &gpui::WeakEntity<crate::workspace::Workspace>,
    menu_open: bool,
    host: &Host,
    tabs: &WinTabs,
    area: &WinArea,
    geo: &Geometry,
    current: bool,
    chrome: Chrome,
) -> AnyElement {
    let win = tabs.win;
    let drop_host = host_entity.clone();
    let count = tabs.tabs.len();
    let scroll = host.tab_scroll.get(&win);
    let overflow = scroll
        .map(|h| measure_overflow(h, count))
        .unwrap_or_default();
    let mut row = div()
        .id(SharedString::from(format!("buftabs-{win}")))
        .size_full()
        .flex()
        .flex_row()
        .overflow_x_scroll()
        .when_some(scroll, |d, h| d.track_scroll(h))
        .bg(chrome.tabbar_bg)
        .text_color(chrome.tab_fg)
        .text_size(host.ui.small)
        .border_b_1()
        .border_color(chrome.border)
        .occlude()
        // Dropping past the last tab puts it at the end.
        .drag_over::<DraggedBufTab>(move |s, _, _, _| s.bg(chrome.hover_bg))
        .on_drop(move |d: &DraggedBufTab, _, cx| {
            call(
                &drop_host,
                vec![
                    "move".into(),
                    d.buf.into(),
                    d.win.into(),
                    win.into(),
                    (count + 1).into(),
                ],
                cx,
            )
        });
    for (i, tab) in tabs.tabs.iter().enumerate() {
        row = row.child(tab_element(
            host_entity,
            workspace,
            menu_open,
            host,
            win,
            i,
            tab,
            tab.buf == tabs.active,
            current,
            chrome,
        ));
    }
    if tabs.tabs.is_empty()
        && let Some(title) = &tabs.title
    {
        row = row.child(title_element(
            host_entity,
            host,
            win,
            title,
            current,
            chrome,
        ));
    }
    let mut outer = div()
        .absolute()
        .left(area.x)
        .top(area.y)
        .w(area.width)
        .h(geo.strip);
    if overflow.any() {
        // Room past the last tab, so it can scroll clear of the button.
        row = row.child(div().flex_none().w(OVERFLOW_BUTTON).h_full());
    }
    outer = outer.child(row);
    if overflow.left {
        outer = outer.child(fade(chrome, false).left_0());
    }
    if overflow.any() {
        outer = outer.child(overflow_button(
            workspace,
            menu_open,
            host,
            win,
            overflow.hidden,
            chrome,
        ));
    }
    // What the strip draws comes from the scroll's last frame: if that
    // turns out stale (a resize, a new tab), draw again.
    if let Some(handle) = scroll.cloned() {
        let workspace = workspace.clone();
        outer = outer.child(
            gpui::canvas(
                move |_, window, _| {
                    if measure_overflow(&handle, count) != overflow {
                        let workspace = workspace.clone();
                        window.on_next_frame(move |_, cx| {
                            workspace.update(cx, |_, cx| cx.notify()).ok();
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_0(),
        );
    }
    outer.into_any_element()
}

/// The width of a strip's overflow button.
const OVERFLOW_BUTTON: Pixels = px(36.);

/// Whether a strip's tabs run past its edges, from its scroll's last
/// frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Overflow {
    /// Scrolled: there are tabs off the left edge.
    left: bool,
    /// How many tabs aren't wholly in view (behind the button counts).
    hidden: usize,
}

impl Overflow {
    fn any(&self) -> bool {
        self.left || self.hidden > 0
    }
}

fn measure_overflow(handle: &gpui::ScrollHandle, count: usize) -> Overflow {
    let view = handle.bounds();
    let x = handle.offset().x;
    let max = handle.max_offset().x;
    if max <= px(1.) && x >= px(-1.) {
        return Overflow::default();
    }
    // The button covers the strip's right end.
    let right = view.right() - OVERFLOW_BUTTON;
    let hidden = (0..count)
        .filter_map(|i| handle.bounds_for_item(i))
        .filter(|b| b.left() + x < view.left() - px(1.) || b.right() + x > right + px(1.))
        .count();
    Overflow {
        left: x < px(-1.),
        hidden,
    }
}

/// A fade where tabs run under an edge of the strip.
fn fade(chrome: Chrome, right: bool) -> gpui::Div {
    let bg = chrome.tabbar_bg;
    let clear = translucent(bg, 0.);
    let (from, to) = if right { (clear, bg) } else { (bg, clear) };
    div()
        .absolute()
        .top_0()
        .bottom(px(1.))
        .w(px(24.))
        .bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(from, 0.),
            gpui::linear_color_stop(to, 1.),
        ))
}

/// The button at the right end of a strip whose tabs don't all fit: how
/// many are out of view, and a click lists them all.
fn overflow_button(
    workspace: &gpui::WeakEntity<crate::workspace::Workspace>,
    menu_open: bool,
    host: &Host,
    win: u64,
    hidden: usize,
    chrome: Chrome,
) -> AnyElement {
    let workspace = workspace.clone();
    let label = if hidden > 0 {
        format!("{hidden} more tabs")
    } else {
        "All tabs".to_string()
    };
    div()
        .absolute()
        .right_0()
        .top_0()
        .bottom(px(1.))
        .flex()
        .flex_row()
        .child(fade(chrome, true).relative().flex_none())
        .child(
            div()
                .id(SharedString::from(format!("buftabs-more-{win}")))
                .flex_none()
                .w(OVERFLOW_BUTTON)
                .h_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(2.))
                .bg(chrome.tabbar_bg)
                .text_color(chrome.tab_fg)
                .cursor_pointer()
                .hover(move |s| s.bg(chrome.hover_bg))
                .when(hidden > 0, |d| d.child(hidden.to_string()))
                .child(crate::elements::icon_view(
                    host,
                    "chevron-down",
                    chrome.tab_fg,
                ))
                .when(!menu_open, |d| d.tooltip(tooltip(label, chrome)))
                .on_mouse_down(MouseButton::Left, move |e, window, cx| {
                    cx.stop_propagation();
                    workspace
                        .update(cx, |ws, cx| ws.open_tab_list(win, e.position, window, cx))
                        .ok();
                }),
        )
        .into_any_element()
}

/// The header of a window with no tabs (the quickfix list): drawn like its
/// active tab, joined to the window and with the accent while it's the
/// current split, but with no close button, and a click only moves the
/// cursor there.
fn title_element(
    host_entity: &Entity<Host>,
    host: &Host,
    win: u64,
    title: &WinTitle,
    current: bool,
    chrome: Chrome,
) -> AnyElement {
    let fg = chrome.tab_active_fg;
    let mut el = div()
        .id(SharedString::from(format!("buftitle-{win}")))
        .relative()
        .flex()
        .flex_row()
        .flex_shrink_1()
        .min_w_0()
        .items_center()
        .gap(px(6.))
        .h_full()
        .px(px(10.))
        .border_r_1()
        .border_color(chrome.border)
        .bg(chrome.editor_bg)
        .text_color(fg)
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(-1.))
                .h(px(1.))
                .bg(chrome.editor_bg),
        )
        .when(current, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(2.))
                    .bg(chrome.accent),
            )
        });
    if let Some(icon) = &title.icon {
        let c = host
            .style(title.icon_hl.as_deref())
            .and_then(|s| s.fg)
            .map_or(fg, color);
        el = el.child(crate::elements::glyph(host, icon.clone()).text_color(c));
    }
    // In a narrow window the description gives way first.
    el = el.child(
        div()
            .min_w_0()
            .truncate()
            .child(SharedString::from(title.name.clone())),
    );
    if let Some(desc) = &title.desc {
        el = el.child(
            div()
                .min_w_0()
                .flex_shrink(100.)
                .truncate()
                .text_color(chrome.muted)
                .child(SharedString::from(desc.clone())),
        );
    }
    let click_host = host_entity.clone();
    el = el.on_click(move |_, _, cx| {
        call(&click_host, vec!["focus".into(), 0.into(), win.into()], cx)
    });
    if let Some(tip) = &title.tooltip
        && !tip.is_empty()
    {
        el = el.tooltip(tooltip(tip.clone(), chrome));
    }
    el.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn tab_element(
    host_entity: &Entity<Host>,
    workspace: &gpui::WeakEntity<crate::workspace::Workspace>,
    menu_open: bool,
    host: &Host,
    win: u64,
    index: usize,
    tab: &BufTab,
    active: bool,
    current: bool,
    chrome: Chrome,
) -> AnyElement {
    let buf = tab.buf;
    let group = SharedString::from(format!("buftab-{win}-{buf}"));
    let fg = if active {
        chrome.tab_active_fg
    } else {
        chrome.tab_fg
    };
    // The active tab takes the editor's colour so it joins its buffer;
    // the current split's active tab carries the accent along its top.
    let mut el = div()
        .id(SharedString::from(format!("buftab-{win}-{buf}")))
        .group(group.clone())
        .relative()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h_full()
        .pl(px(10.))
        .pr(px(4.))
        .border_r_1()
        .border_color(chrome.border)
        .text_color(fg)
        .cursor_pointer()
        .when(active, |d| {
            // Cover the strip's bottom edge so the tab and buffer join.
            d.bg(chrome.editor_bg).child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-1.))
                    .h(px(1.))
                    .bg(chrome.editor_bg),
            )
        })
        .when(active && current, |d| {
            d.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top_0()
                    .h(px(2.))
                    .bg(chrome.accent),
            )
        })
        .when(!active, |d| d.hover(move |s| s.bg(chrome.hover_bg)));
    if let Some(icon) = &tab.icon {
        let c = host
            .style(tab.icon_hl.as_deref())
            .and_then(|s| s.fg)
            .map_or(fg, color);
        el = el.child(crate::elements::glyph(host, icon.clone()).text_color(c));
    }
    el = el.child(
        div()
            .flex_none()
            .whitespace_nowrap()
            .child(SharedString::from(tab.name.clone())),
    );
    if let Some(desc) = &tab.desc {
        el = el.child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_color(chrome.muted)
                .child(SharedString::from(desc.clone())),
        );
    }
    // The close button: a dot while modified (pulsing while a plugin works
    // on the buffer, `'busy'`), × on hover (always on the active tab).
    let close_host = host_entity.clone();
    let close = div()
        .id(SharedString::from(format!("buftab-close-{win}-{buf}")))
        .flex_none()
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(crate::theme::RADIUS_SM)
        .hover(move |s| s.bg(chrome.hover_bg))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            call(
                &close_host,
                vec!["close".into(), buf.into(), win.into()],
                cx,
            );
        });
    // Unsaved or busy: a dot that turns into × on hover.
    let close = if tab.modified || tab.busy {
        let dot = div()
            .size(px(8.))
            .rounded_full()
            .bg(fg)
            .group_hover(group.clone(), |s| s.bg(translucent(fg, 0.)));
        let dot = if tab.busy {
            dot.with_animation(
                SharedString::from(format!("buftab-busy-{win}-{buf}")),
                Animation::new(Duration::from_millis(900)).repeat(),
                |d, t| {
                    let pulse = (t * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                    d.opacity(0.25 + 0.75 * pulse)
                },
            )
            .into_any_element()
        } else {
            dot.into_any_element()
        };
        close
            .child(dot)
            .child(div().absolute().child(crate::elements::icon_hover(
                CLOSE,
                px(14.),
                translucent(fg, 0.),
                group.clone(),
                fg,
            )))
            .relative()
    } else if active {
        close.child(crate::elements::icon_hover(
            CLOSE,
            px(14.),
            chrome.muted,
            group.clone(),
            chrome.muted,
        ))
    } else {
        close.child(crate::elements::icon_hover(
            CLOSE,
            px(14.),
            translucent(fg, 0.),
            group.clone(),
            chrome.muted,
        ))
    };
    el = el.child(close);

    let (click_host, middle_host, drop_host) = (
        host_entity.clone(),
        host_entity.clone(),
        host_entity.clone(),
    );
    let name = tab.name.clone();
    el = el
        .on_click(move |_, _, cx| {
            call(
                &click_host,
                vec!["select".into(), buf.into(), win.into()],
                cx,
            )
        })
        .on_mouse_up(MouseButton::Middle, move |_, _, cx| {
            call(
                &middle_host,
                vec!["close".into(), buf.into(), win.into()],
                cx,
            )
        })
        .on_mouse_down(MouseButton::Right, {
            let workspace = workspace.clone();
            move |e, window, cx| {
                cx.stop_propagation();
                workspace
                    .update(cx, |ws, cx| {
                        ws.open_tab_menu(buf, win, e.position, window, cx)
                    })
                    .ok();
            }
        })
        .on_drag(
            DraggedBufTab {
                win,
                buf,
                name,
                chrome,
            },
            |d, _, window, cx| cx.new(|_| DragGhost::new(d.name.clone(), d.chrome, window)),
        )
        // Dropping on a tab puts the dragged one before it.
        .drag_over::<DraggedBufTab>(move |s, _, _, _| s.border_l_2().border_color(chrome.accent))
        .on_drop(move |d: &DraggedBufTab, _, cx| {
            cx.stop_propagation();
            call(
                &drop_host,
                vec![
                    "move".into(),
                    d.buf.into(),
                    d.win.into(),
                    win.into(),
                    (index + 1).into(),
                ],
                cx,
            )
        });
    // No tooltip over the tab's own menu.
    if let Some(tip) = &tab.tooltip
        && !tip.is_empty()
        && !menu_open
    {
        el = el.tooltip(tooltip(tip.clone(), chrome));
    }
    el.into_any_element()
}

/// While a tab is dragged over a window: its edges split the window, its
/// middle takes the tab.
fn drop_zones(
    host_entity: &Entity<Host>,
    win: u64,
    area: &WinArea,
    geo: &Geometry,
    chrome: Chrome,
) -> AnyElement {
    let top = area.y + geo.strip;
    let height = area.height - geo.strip;
    let (w, h) = (area.width, height);
    let names = ["left", "right", "top", "bottom", "middle"];
    let mut layer = div().absolute().left(area.x).top(top).w(w).h(h);
    for (name, (x, y, zw, zh, dir)) in names.into_iter().zip(zones(w, h)) {
        let host = host_entity.clone();
        layer = layer.child(
            div()
                .id(SharedString::from(format!("tabzone-{win}-{name}")))
                .absolute()
                .left(x)
                .top(y)
                .w(zw)
                .h(zh)
                .drag_over::<DraggedBufTab>(move |s, _, _, _| {
                    s.bg(translucent(chrome.accent, 0.25))
                })
                .on_drop(move |d: &DraggedBufTab, _, cx| {
                    let args = match dir {
                        Some(dir) => vec![
                            "split".into(),
                            d.buf.into(),
                            d.win.into(),
                            win.into(),
                            dir.into(),
                        ],
                        // Back onto its own window: nothing to do.
                        None if d.win == win => return,
                        None => vec![
                            "move".into(),
                            d.buf.into(),
                            d.win.into(),
                            win.into(),
                            9999.into(),
                        ],
                    };
                    call(&host, args, cx);
                }),
        );
    }
    layer.into_any_element()
}
