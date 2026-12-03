//! The window's own title bar (client-side decorations).
//!
//! On macOS the system title bar is made transparent and we draw under the
//! traffic lights. On Linux we ask for client-side decorations: Wayland
//! compositors without server-side decorations (GNOME) and X11 with a
//! compositor give them to us, and then we draw the window controls, the
//! resize edges and the shadow ourselves. Elsewhere (X11 without a
//! compositor, KDE if it insists on server-side) the system frame stays and
//! the bar is just a toolbar under it.

use gpui::{
    AnyElement, Bounds, CursorStyle, Decorations, Hsla, MouseButton, Pixels, Point, ResizeEdge,
    Tiling, Window, WindowControlArea, canvas, div, point, prelude::*, px, transparent_black,
};

/// The width of the shadow (and resize grab area) around a window with
/// client-side decorations.
pub const SHADOW: Pixels = px(10.);
/// The hairline border of a window with client-side decorations (the
/// `border_*_1` in [`frame`]).
const BORDER: Pixels = px(1.);
/// The corner radius of a floating window with client-side decorations.
pub const ROUNDING: Pixels = px(10.);
/// Room for the macOS traffic lights.
pub const TRAFFIC_LIGHTS: Pixels = px(78.);

/// Whether this window draws its own window controls (min/max/close): on
/// Windows, where the title bar is hidden, and on Linux with client-side
/// decorations. `NEOVIM_GPUI_FAKE_CSD` forces them, for screenshots on a
/// display without a compositor.
pub fn draws_controls(window: &Window) -> bool {
    if std::env::var_os("NEOVIM_GPUI_FAKE_CSD").is_some() || cfg!(windows) {
        return true;
    }
    cfg!(any(target_os = "linux", target_os = "freebsd"))
        && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// The room [`frame`] takes from the window's content area: the shadow
/// margin and the border on each side that isn't tiled. `decorations` is
/// `None` before the window opens, when it isn't known yet: on Linux that
/// guesses a floating window with the client-side decorations we ask for
/// (GNOME, X11 with a compositor).
pub fn frame_inset(decorations: Option<Decorations>) -> gpui::Size<Pixels> {
    let floating = Tiling::default();
    let tiling = match decorations {
        Some(Decorations::Client { tiling }) => tiling,
        Some(Decorations::Server) => return gpui::size(px(0.), px(0.)),
        None if cfg!(any(target_os = "linux", target_os = "freebsd")) => floating,
        None => return gpui::size(px(0.), px(0.)),
    };
    let side = |tiled: bool| if tiled { px(0.) } else { SHADOW + BORDER };
    gpui::size(
        side(tiling.left) + side(tiling.right),
        side(tiling.top) + side(tiling.bottom),
    )
}

fn tiling(window: &Window) -> Option<Tiling> {
    match window.window_decorations() {
        Decorations::Client { tiling } => Some(tiling),
        Decorations::Server => None,
    }
}

/// Wrap the window's contents in the frame that client-side decorations
/// need: a transparent margin for the shadow that is also the resize grab
/// area, rounded corners and a hairline border. With server-side
/// decorations it's a plain full-size div.
pub fn frame(content: AnyElement, border: Hsla, window: &mut Window) -> AnyElement {
    let Some(tiling) = tiling(window) else {
        window.set_client_inset(px(0.));
        return div().size_full().child(content).into_any_element();
    };
    window.set_client_inset(SHADOW);
    let r = |a: bool, b: bool| if a || b { px(0.) } else { ROUNDING };
    let radii = gpui::Corners {
        top_left: r(tiling.top, tiling.left),
        top_right: r(tiling.top, tiling.right),
        bottom_left: r(tiling.bottom, tiling.left),
        bottom_right: r(tiling.bottom, tiling.right),
    };
    window.set_client_corner_radii(radii);
    let resizable = window.is_resizable();
    div()
        .id("window-frame")
        .size_full()
        .bg(transparent_black())
        .when(!tiling.top, |d| d.pt(SHADOW))
        .when(!tiling.bottom, |d| d.pb(SHADOW))
        .when(!tiling.left, |d| d.pl(SHADOW))
        .when(!tiling.right, |d| d.pr(SHADOW))
        .when(resizable, |d| {
            d.on_mouse_down(MouseButton::Left, move |e, window, _| {
                let size = window.window_bounds().get_bounds().size;
                if let Some(edge) = resize_edge(e.position, size, tiling) {
                    window.start_window_resize(edge);
                }
            })
            // The resize cursors over the margin.
            .child(
                canvas(
                    |_, window, _| {
                        let size = window.window_bounds().get_bounds().size;
                        window.insert_hitbox(
                            Bounds::new(point(px(0.), px(0.)), size),
                            gpui::HitboxBehavior::Normal,
                        )
                    },
                    move |_, hitbox, window, _| {
                        let size = window.window_bounds().get_bounds().size;
                        let pos = window.mouse_position();
                        if let Some(edge) = resize_edge(pos, size, tiling) {
                            window.set_cursor_style(cursor_for(edge), &hitbox);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
        })
        .child(
            div()
                .size_full()
                .overflow_hidden()
                .cursor(CursorStyle::Arrow)
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .rounded_bl(radii.bottom_left)
                .rounded_br(radii.bottom_right)
                .border_color(border)
                .when(!tiling.top, |d| d.border_t_1())
                .when(!tiling.bottom, |d| d.border_b_1())
                .when(!tiling.left, |d| d.border_l_1())
                .when(!tiling.right, |d| d.border_r_1())
                .when(!tiling.is_tiled(), |d| {
                    d.shadow(vec![
                        gpui::BoxShadow::new(px(0.), px(0.), gpui::hsla(0., 0., 0., 0.4))
                            .blur_radius(SHADOW / 2.),
                    ])
                })
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .child(content),
        )
        .into_any_element()
}

fn cursor_for(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

fn resize_edge(pos: Point<Pixels>, size: gpui::Size<Pixels>, tiling: Tiling) -> Option<ResizeEdge> {
    let corner = SHADOW * 2.;
    let edge = if pos.y < corner && pos.x < corner && !tiling.top && !tiling.left {
        ResizeEdge::TopLeft
    } else if pos.y < corner && pos.x > size.width - corner && !tiling.top && !tiling.right {
        ResizeEdge::TopRight
    } else if pos.y < SHADOW && !tiling.top {
        ResizeEdge::Top
    } else if pos.y > size.height - corner && pos.x < corner && !tiling.bottom && !tiling.left {
        ResizeEdge::BottomLeft
    } else if pos.y > size.height - corner
        && pos.x > size.width - corner
        && !tiling.bottom
        && !tiling.right
    {
        ResizeEdge::BottomRight
    } else if pos.y > size.height - SHADOW && !tiling.bottom {
        ResizeEdge::Bottom
    } else if pos.x < SHADOW && !tiling.left {
        ResizeEdge::Left
    } else if pos.x > size.width - SHADOW && !tiling.right {
        ResizeEdge::Right
    } else {
        return None;
    };
    Some(edge)
}

/// Make an element the draggable part of the title bar: drag moves the
/// window, double-click maximizes (or does what the user set on macOS).
/// Windows does all of that itself for a caption area, and doing it here too
/// would undo its double-click.
pub fn draggable<E: InteractiveElement + StatefulInteractiveElement>(el: E) -> E {
    let el = el.window_control_area(WindowControlArea::Drag);
    if cfg!(windows) {
        return el;
    }
    el.on_mouse_down(MouseButton::Left, |e, window, _| {
        if e.click_count == 2 {
            if cfg!(target_os = "macos") {
                window.titlebar_double_click();
            } else {
                window.zoom_window();
            }
        }
    })
    .on_mouse_move(|e, window, _| {
        if e.dragging() {
            window.start_window_move();
        }
    })
    .on_mouse_down(MouseButton::Right, |e, window, _| {
        window.show_window_menu(e.position);
    })
}

/// Minimize, maximize and close, for Windows and for Linux with client-side
/// decorations. On Windows the system handles the clicks (each button is a
/// non-client area, which also gives the maximize button its snap layouts),
/// and closing goes through `on_window_should_close` like any other close.
pub fn controls(
    fg: Hsla,
    hover: Hsla,
    danger: Hsla,
    on_danger: Hsla,
    height: Pixels,
) -> AnyElement {
    let button = |id: &'static str, icon: &'static str, area: WindowControlArea, red: bool| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(height + px(6.))
            .h_full()
            .text_color(fg)
            .window_control_area(area)
            .when(!red, |d| d.hover(move |s| s.bg(hover)))
            .when(red, |d| {
                d.hover(move |s| s.bg(danger).text_color(on_danger))
            })
            .child(
                gpui::svg()
                    .path(crate::icons::path(icon))
                    .size(px(14.))
                    .text_color(fg),
            )
            // On Windows, taking the press here would keep it from the
            // system, which clicks the button when the mouse comes up.
            .when(!cfg!(windows), |d| {
                d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| match area {
                        WindowControlArea::Min => window.minimize_window(),
                        WindowControlArea::Max => window.zoom_window(),
                        // Through Neovim, so unsaved changes are asked about.
                        WindowControlArea::Close => {
                            window.dispatch_action(Box::new(crate::menu::CloseWindow), cx)
                        }
                        WindowControlArea::Drag => {}
                    })
            })
    };
    div()
        .flex()
        .flex_row()
        .h_full()
        .flex_none()
        .child(button("wc-min", "minus", WindowControlArea::Min, false))
        .child(button("wc-max", "square", WindowControlArea::Max, false))
        .child(button("wc-close", "x", WindowControlArea::Close, true))
        .into_any_element()
}
