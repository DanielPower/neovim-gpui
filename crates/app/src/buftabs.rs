//! Buffer tab strips over each Neovim window's winbar row, and the drop
//! zones that let a dragged tab move to another window or split one.
//!
//! The tab lists live in Lua (`neovim_gpui/tabs.lua`); this draws them and
//! sends what the user does back as `_tab` calls.

use gpui::{
    AnyElement, App, Context, Entity, Hsla, MouseButton, Pixels, SharedString, Window, div,
    prelude::*, px,
};
use gui_model::protocol::{BufTab, WinTabs};
use nvim_ui::ui::{Placement, UiState};
use rmpv::Value;

use crate::elements::{color, tooltip};
use crate::host::Host;
use crate::theme::Chrome;

/// A buffer tab being dragged.
#[derive(Clone)]
pub struct DraggedBufTab {
    pub win: u64,
    pub buf: u64,
    pub name: String,
    pub chrome: Chrome,
}

impl Render for DraggedBufTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .rounded_sm()
            .bg(self.chrome.panel_bg)
            .text_color(self.chrome.panel_fg)
            .border_1()
            .border_color(self.chrome.accent)
            .child(self.name.clone())
    }
}

/// What the strips need to know about the editor.
pub struct Geometry {
    pub cell_width: Pixels,
    pub cell_height: Pixels,
    /// The top of the global grid, below the tabline.
    pub top: Pixels,
}

/// A Neovim window on screen, in pixels from the editor's top-left.
struct WinArea {
    x: Pixels,
    y: Pixels,
    width: Pixels,
    height: Pixels,
}

fn windows(ui: &UiState, geo: &Geometry) -> Vec<(u64, WinArea)> {
    ui.placements
        .iter()
        .filter_map(|(grid, p)| match *p {
            Placement::Window { win, row, col } => {
                let g = ui.grids.get(grid)?;
                Some((
                    win.0 as u64,
                    WinArea {
                        x: geo.cell_width * col as f32,
                        y: geo.top + geo.cell_height * row as f32,
                        width: geo.cell_width * g.width as f32,
                        height: geo.cell_height * g.height as f32,
                    },
                ))
            }
            _ => None,
        })
        .collect()
}

fn call(host: &Entity<Host>, args: Vec<Value>, cx: &mut App) {
    host.update(cx, |h, cx| h.call("_tab", args, cx));
}

/// Everything drawn over the editor: a strip per window and, while a tab is
/// being dragged, the drop zones.
pub fn overlay(
    host_entity: &Entity<Host>,
    ui: &UiState,
    geo: Geometry,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let host = host_entity.read(cx);
    let chrome = host.chrome;
    let mut layer = div().absolute().top_0().left_0().size_full();
    if host.tabs.is_empty() {
        return layer.into_any_element();
    }
    let dragging = cx.has_active_drag();
    let _ = window;
    for (win, area) in windows(ui, &geo) {
        let Some(tabs) = host.tabs.iter().find(|t| t.win == win) else {
            continue;
        };
        layer = layer.child(strip(
            host_entity,
            host,
            tabs,
            &area,
            &geo,
            host.current_win == win,
            chrome,
        ));
        if dragging && area.height > geo.cell_height * 2. {
            layer = layer.child(drop_zones(host_entity, win, &area, &geo, chrome));
        }
    }
    layer.into_any_element()
}

fn translucent(c: Hsla, a: f32) -> Hsla {
    Hsla { a, ..c }
}

#[allow(clippy::too_many_arguments)]
fn strip(
    host_entity: &Entity<Host>,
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
    let mut row = div()
        .id(SharedString::from(format!("buftabs-{win}")))
        .absolute()
        .left(area.x)
        .top(area.y)
        .w(area.width)
        .h(geo.cell_height)
        .flex()
        .flex_row()
        .overflow_x_scroll()
        .bg(chrome.tabbar_bg)
        .text_color(chrome.tab_fg)
        // Neovim's winbar is under here: clicks stop at the strip.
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
            host,
            win,
            i,
            tab,
            tab.buf == tabs.active,
            current,
            geo,
            chrome,
        ));
    }
    row.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn tab_element(
    host_entity: &Entity<Host>,
    host: &Host,
    win: u64,
    index: usize,
    tab: &BufTab,
    active: bool,
    current: bool,
    geo: &Geometry,
    chrome: Chrome,
) -> AnyElement {
    let buf = tab.buf;
    let group = SharedString::from(format!("buftab-{win}-{buf}"));
    let fg = if active {
        chrome.tab_active_fg
    } else {
        chrome.tab_fg
    };
    let mut el = div()
        .id(SharedString::from(format!("buftab-{win}-{buf}")))
        .group(group.clone())
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(geo.cell_width * 0.5)
        .h_full()
        .pl(geo.cell_width)
        .pr(geo.cell_width * 0.5)
        .border_r_1()
        .border_color(chrome.border)
        .text_color(fg)
        .cursor_pointer()
        .when(active, |d| d.bg(chrome.editor_bg))
        .when(active && current, |d| {
            d.border_t_1().border_color(chrome.accent)
        })
        .when(!active, |d| d.hover(move |s| s.bg(chrome.hover_bg)));
    if let Some(icon) = &tab.icon {
        let c = host
            .style(tab.icon_hl.as_deref())
            .and_then(|s| s.fg)
            .map_or(fg, color);
        el = el.child(
            div()
                .flex_none()
                .text_color(c)
                .child(SharedString::from(icon.clone())),
        );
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
    // The close button: a dot while modified, × on hover (always on the
    // active tab).
    let close_host = host_entity.clone();
    let close = div()
        .id(SharedString::from(format!("buftab-close-{win}-{buf}")))
        .flex_none()
        .w(geo.cell_width * 2.)
        .flex()
        .justify_center()
        .rounded_sm()
        .hover(move |s| s.bg(chrome.hover_bg))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            call(
                &close_host,
                vec!["close".into(), buf.into(), win.into()],
                cx,
            );
        });
    let close = if tab.modified {
        close
            .child("\u{25cf}")
            .group_hover(group.clone(), |s| s.text_color(fg))
    } else if active {
        close.child("\u{00d7}")
    } else {
        close
            .child("\u{00d7}")
            .text_color(translucent(fg, 0.))
            .group_hover(group.clone(), |s| s.text_color(fg))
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
        .on_drag(
            DraggedBufTab {
                win,
                buf,
                name,
                chrome,
            },
            |d, _, _, cx| cx.new(|_| d.clone()),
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
    if let Some(tip) = &tab.tooltip
        && !tip.is_empty()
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
    let top = area.y + geo.cell_height;
    let height = area.height - geo.cell_height;
    let (w, h) = (area.width, height);
    let edge_w = w * 0.25;
    let edge_h = h * 0.25;
    // (name, x, y, width, height, split direction or None to move)
    #[allow(clippy::type_complexity)]
    let zones: [(&str, Pixels, Pixels, Pixels, Pixels, Option<&str>); 5] = [
        ("left", px(0.), px(0.), edge_w, h, Some("left")),
        ("right", w - edge_w, px(0.), edge_w, h, Some("right")),
        (
            "top",
            edge_w,
            px(0.),
            w - edge_w * 2.,
            edge_h,
            Some("above"),
        ),
        (
            "bottom",
            edge_w,
            h - edge_h,
            w - edge_w * 2.,
            edge_h,
            Some("below"),
        ),
        (
            "middle",
            edge_w,
            edge_h,
            w - edge_w * 2.,
            h - edge_h * 2.,
            None,
        ),
    ];
    let mut layer = div().absolute().left(area.x).top(top).w(w).h(h);
    for (name, x, y, zw, zh, dir) in zones {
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
