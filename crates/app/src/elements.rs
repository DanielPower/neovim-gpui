//! Drawing a widget's element tree (see [`gui_model::protocol::Element`]) with
//! GPUI.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Entity, FontStyle, FontWeight, HighlightStyle, Hsla,
    SharedString, StrikethroughStyle, StyledText, UnderlineStyle, WeakEntity, Window, div,
    prelude::*, px, rgb,
};
use gui_model::protocol::{Align, Container, Element, Span, Style};
use rmpv::Value;

use crate::dock::{DockState, DockView, list};
use crate::host::Host;
use crate::theme::Chrome;

/// What every element needs while drawing.
pub struct Ctx<'a> {
    pub host: &'a Host,
    pub entity: Entity<Host>,
    pub dock: WeakEntity<DockView>,
    pub state: Rc<RefCell<DockState>>,
    pub widget: &'a str,
    pub chrome: Chrome,
}

pub fn color(c: u32) -> Hsla {
    rgb(c).into()
}

fn highlight(style: &Style) -> HighlightStyle {
    HighlightStyle {
        color: style.fg.map(color),
        background_color: None,
        font_weight: style.bold.then_some(FontWeight::BOLD),
        font_style: style.italic.then_some(FontStyle::Italic),
        underline: style.underline.then(|| UnderlineStyle {
            thickness: px(1.),
            color: style.sp.map(color),
            wavy: false,
        }),
        strikethrough: style.strikethrough.then(|| StrikethroughStyle {
            thickness: px(1.),
            color: None,
        }),
        ..Default::default()
    }
}

/// The colour of a design token named like a highlight group: `gui.muted`,
/// `gui.accent`, `gui.ok`, `gui.warn`, `gui.error`, `gui.info`,
/// `gui.added`, `gui.changed`, `gui.removed` (docs/design.md). Plugins use
/// these for UI text, where a colorscheme's groups (an italic `Comment`)
/// would look like code.
pub fn token(chrome: &Chrome, hl: Option<&str>) -> Option<Hsla> {
    Some(match hl?.strip_prefix("gui.")? {
        "muted" => chrome.muted,
        "accent" => chrome.accent,
        "ok" => chrome.ok,
        "warn" => chrome.warn,
        "error" => chrome.error,
        "info" => chrome.info,
        "added" => chrome.added,
        "changed" => chrome.changed,
        "removed" => chrome.removed,
        "fg" => chrome.panel_fg,
        _ => return None,
    })
}

/// Text in highlight groups (or design tokens, see [`token`]).
pub fn styled(host: &Host, spans: &[Span]) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        if let Some(c) = token(&host.chrome, span.hl.as_deref()) {
            highlights.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(c),
                    ..Default::default()
                },
            ));
        } else if let Some(style) = host.style(span.hl.as_deref()) {
            highlights.push((start..text.len(), highlight(style)));
        }
    }
    StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

/// A glyph in a highlight group's (or token's) colour.
pub fn icon(host: &Host, glyph: &str, hl: Option<&str>, fallback: Hsla) -> AnyElement {
    let fg = token(&host.chrome, hl)
        .or_else(|| host.style(hl).and_then(|s| s.fg).map(color))
        .unwrap_or(fallback);
    icon_view(host, glyph, fg)
}

/// An icon: a bundled Lucide icon by name (`"folder"`), else a glyph in
/// the icon font (a plugin's Nerd Font icon).
pub fn icon_view(host: &Host, name: &str, color: Hsla) -> AnyElement {
    icon_sized(host, name, host.ui.icon, color)
}

/// A bundled icon that changes colour while `group` is hovered.
pub fn icon_hover(
    name: &'static str,
    size: gpui::Pixels,
    color: Hsla,
    group: SharedString,
    hover: Hsla,
) -> gpui::Svg {
    gpui::svg()
        .path(crate::icons::path(name))
        .flex_none()
        .size(size)
        .text_color(color)
        .group_hover(group, move |s| s.text_color(hover))
}

/// [`icon_view`] at a given size.
pub fn icon_sized(host: &Host, name: &str, size: gpui::Pixels, color: Hsla) -> AnyElement {
    if crate::icons::get(name).is_some() {
        gpui::svg()
            .path(crate::icons::path(name))
            .flex_none()
            .size(size)
            .text_color(color)
            .into_any_element()
    } else {
        glyph(host, name.to_string())
            .text_color(color)
            .into_any_element()
    }
}

/// Icon text, drawn in the icon font by name. Don't rely on the UI font's
/// fallbacks for icons: on macOS the fallback cascade can't see fonts the
/// app loads itself, so a bundled icon would show as a missing glyph.
pub fn glyph(host: &Host, text: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex_none()
        .when_some(host.icon_family.clone(), |d, f| d.font_family(f))
        .child(text.into())
}

/// Chevrons for trees and sections.
pub const CHEVRON_DOWN: &str = "chevron-down";
pub const CHEVRON_RIGHT: &str = "chevron-right";

/// The shadow under raised surfaces: palettes, menus, tooltips, toasts.
pub fn popover_shadow(chrome: Chrome) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: chrome.shadow,
        offset: gpui::point(px(0.), px(8.)),
        blur_radius: px(24.),
        spread_radius: px(-4.),
        inset: false,
    }]
}

/// A tooltip: a small panel with text.
pub struct Tooltip {
    text: SharedString,
    chrome: Chrome,
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(self.chrome.raised_bg)
            .text_color(self.chrome.panel_fg)
            .border_1()
            .border_color(self.chrome.border_strong)
            .shadow(popover_shadow(self.chrome))
            .child(self.text.clone())
    }
}

pub fn tooltip(
    text: String,
    chrome: Chrome,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = SharedString::from(text);
    move |_, cx| {
        cx.new(|_| Tooltip {
            text: text.clone(),
            chrome,
        })
        .into()
    }
}

/// A container's `surface`: a card, an edge, or the editor's background.
fn surface(d: gpui::Div, surface: Option<&str>, chrome: Chrome) -> gpui::Div {
    match surface {
        Some("raised") => d
            .bg(chrome.raised_bg)
            .border_1()
            .border_color(chrome.border_strong)
            .rounded(crate::theme::RADIUS_POPOVER),
        Some("outline") => d
            .border_1()
            .border_color(chrome.border_strong)
            .rounded(crate::theme::RADIUS_POPOVER),
        Some("sunken") => d
            .bg(chrome.editor_bg)
            .border_1()
            .border_color(chrome.border)
            .rounded(px(6.)),
        _ => d,
    }
}

fn container(c: &Container, row: bool) -> gpui::Div {
    let mut d = div().flex().gap(px(c.gap)).p(px(c.pad));
    d = if row { d.flex_row() } else { d.flex_col() };
    d = match (c.align, row) {
        // Rows of items line up on their centres unless asked otherwise.
        (Align::Start | Align::Between, true) => d.items_center(),
        // Columns stretch their children across by default, so a row in a
        // column can push things to its right edge.
        (Align::Start | Align::Between, false) => d,
        (Align::Center, _) => d.items_center(),
        (Align::End, _) => d.items_end(),
    };
    d = match c.justify {
        Align::Start => d.justify_start(),
        Align::Center => d.justify_center(),
        Align::End => d.justify_end(),
        Align::Between => d.justify_between(),
    };
    if c.grow {
        d = d.flex_1().min_h_0().min_w_0();
    }
    if !row {
        d = d.w_full();
    }
    d
}

/// Draw an element. `path` names it uniquely within the widget, for element
/// ids.
pub fn element(el: &Element, ctx: &Ctx, path: &str) -> AnyElement {
    {
        let chrome = ctx.chrome;
        match el {
            Element::Col(c) | Element::Row(c) => {
                let row = matches!(el, Element::Row(_));
                let children: Vec<AnyElement> = c
                    .children
                    .iter()
                    .enumerate()
                    .map(|(i, child)| element(child, ctx, &format!("{path}.{i}")))
                    .collect();
                let d = surface(container(c, row), c.surface.as_deref(), chrome).children(children);
                if c.scroll && !row {
                    let id = format!("{}:{path}", ctx.widget);
                    let d = d.id(SharedString::from(id.clone())).overflow_y_scroll();
                    if c.follow {
                        let handle = ctx.state.borrow_mut().follow.entry(id).or_default().clone();
                        let at_end = handle.offset().y <= -handle.max_offset().y + px(4.);
                        if at_end {
                            handle.scroll_to_bottom();
                        }
                        d.track_scroll(&handle).into_any_element()
                    } else {
                        d.into_any_element()
                    }
                } else {
                    d.into_any_element()
                }
            }
            Element::Text {
                spans,
                wrap,
                grow,
                mono,
                small,
            } => {
                let text = styled(ctx.host, spans);
                let ui = ctx.host.ui;
                let d = div()
                    .min_w_0()
                    .when(*mono, |d| {
                        d.when_some(ctx.host.mono.clone(), |d, f| d.font(f))
                            .text_size(if *small { ui.small } else { ui.text })
                    })
                    .when(*small && !*mono, |d| d.text_size(ui.small))
                    .child(text);
                let d = if *wrap {
                    d
                } else {
                    d.whitespace_nowrap().overflow_hidden().text_ellipsis()
                };
                if *grow { d.flex_1() } else { d }.into_any_element()
            }
            Element::Icon { glyph, hl } => icon(ctx.host, glyph, hl.as_deref(), chrome.panel_fg),
            Element::Button {
                label,
                icon: glyph,
                tooltip: tip,
                on_click,
                disabled,
                hl,
            } => {
                let id = SharedString::from(format!("{}:{path}", ctx.widget));
                let icon_only = label.is_empty();
                let ui = ctx.host.ui;
                // Icon buttons are quiet until hovered; text buttons sit on
                // the raised surface with an edge.
                let mut b = div()
                    .id(id)
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .h(ui.row)
                    .rounded(crate::theme::RADIUS_SM)
                    .when(!icon_only, |b| {
                        b.px(px(10.))
                            .bg(chrome.raised_bg)
                            .border_1()
                            .border_color(chrome.border_strong)
                    })
                    .when(icon_only, |b| b.w(ui.row).text_color(chrome.muted));
                let primary = hl.as_deref() == Some("gui.primary");
                // SVG icons don't inherit the text colour, so track it.
                let mut fg = if icon_only {
                    chrome.muted
                } else {
                    chrome.panel_fg
                };
                let mut hover_fg = chrome.panel_fg;
                if primary {
                    fg = chrome.on_accent;
                    hover_fg = chrome.on_accent;
                    b = b
                        .bg(chrome.accent)
                        .border_color(chrome.accent)
                        .text_color(fg);
                } else if let Some(style) = ctx.host.style(hl.as_deref()) {
                    if let Some(bg) = style.bg {
                        b = b.bg(color(bg)).border_color(color(bg));
                    }
                    if let Some(c) = style.fg {
                        fg = color(c);
                        b = b.text_color(fg);
                    }
                }
                let group = SharedString::from(format!("{}:{path}:button", ctx.widget));
                b = b.group(group.clone());
                if let Some(glyph) = glyph {
                    b = b.child(if crate::icons::get(glyph).is_some() {
                        gpui::svg()
                            .path(crate::icons::path(glyph))
                            .flex_none()
                            .size(ui.icon)
                            .text_color(fg)
                            .when(!*disabled, |s| {
                                s.group_hover(group.clone(), move |s| s.text_color(hover_fg))
                            })
                            .into_any_element()
                    } else {
                        self::glyph(ctx.host, glyph.clone()).into_any_element()
                    });
                }
                if !icon_only {
                    b = b.child(styled(ctx.host, label));
                }
                if let Some(tip) = tip {
                    b = b.tooltip(tooltip(tip.clone(), chrome));
                }
                if *disabled {
                    b = b.opacity(0.45);
                } else if let Some(handler) = *on_click {
                    let host = ctx.entity.clone();
                    b = b
                        .cursor_pointer()
                        .hover(move |s| {
                            if primary {
                                s.opacity(0.88)
                            } else {
                                s.bg(chrome.hover_bg).text_color(chrome.panel_fg)
                            }
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            host.update(cx, |h, cx| h.fire(handler, Value::Nil, cx));
                        });
                }
                b.into_any_element()
            }
            Element::Section {
                id,
                title,
                collapsed,
                actions,
                on_toggle,
                body,
            } => section(
                ctx,
                path,
                id.as_deref(),
                title,
                *collapsed,
                actions,
                *on_toggle,
                body,
            ),
            Element::Badge { text, hl } => {
                let style = ctx.host.style(hl.as_deref());
                let tok = token(&chrome, hl.as_deref());
                let bg = match tok {
                    Some(c) => crate::theme::alpha(c, 0.16),
                    None => style.and_then(|s| s.bg).map_or(chrome.badge_bg, color),
                };
                let fg = tok
                    .or_else(|| style.and_then(|s| s.fg).map(color))
                    .unwrap_or(chrome.panel_fg);
                div()
                    .flex_none()
                    .px(px(6.))
                    .rounded_full()
                    .bg(bg)
                    .text_color(fg)
                    .text_size(ctx.host.ui.small)
                    .font_weight(FontWeight::MEDIUM)
                    .child(styled(ctx.host, text))
                    .into_any_element()
            }
            Element::Spacer => div().flex_1().into_any_element(),
            Element::Divider => div()
                .flex_none()
                .h(px(1.))
                .w_full()
                .bg(chrome.border)
                .into_any_element(),
            Element::Spinner => spinner(format!("{}:{path}", ctx.widget), chrome.muted),
            Element::List { .. } => list(el, ctx, path),
            Element::Markdown { model, grow } => {
                let blocks = match ctx.host.models.texts.get(model) {
                    Some(text) => {
                        let mut state = ctx.state.borrow_mut();
                        let cached = state
                            .markdown
                            .get(model)
                            .filter(|(v, _)| *v == text.version);
                        match cached {
                            Some((_, blocks)) => blocks.clone(),
                            None => {
                                let blocks = Rc::new(crate::markdown::parse(&text.text));
                                state
                                    .markdown
                                    .insert(*model, (text.version, blocks.clone()));
                                blocks
                            }
                        }
                    }
                    None => Rc::new(Vec::new()),
                };
                let style = crate::markdown::MdStyle {
                    chrome,
                    mono: ctx.host.mono.clone(),
                    text: ctx.host.ui.text,
                    small: ctx.host.ui.small,
                };
                let d = div().min_w_0().child(crate::markdown::render(
                    &blocks,
                    &format!("{}:{path}", ctx.widget),
                    &style,
                ));
                if *grow { d.flex_1() } else { d }.into_any_element()
            }
            Element::Input { key, grow, .. } => {
                let field = ctx
                    .state
                    .borrow()
                    .inputs
                    .get(&crate::dock::input_name(ctx.widget, key))
                    .cloned();
                match field {
                    Some(field) => {
                        let d = div().w_full().min_w_0().child(field);
                        if *grow { d.flex_1() } else { d }.into_any_element()
                    }
                    None => div().into_any_element(),
                }
            }
            Element::Buffer { win } => crate::panes::buffer(*win, ctx, path),
            Element::Tabs {
                items,
                active,
                on_select,
                on_close,
                actions,
                layout,
                min_width,
                body,
            } => crate::panes::tabs(
                crate::panes::Tabs {
                    items,
                    active: active.as_deref(),
                    on_select: *on_select,
                    on_close: *on_close,
                    actions,
                    layout: *layout,
                    min_width: *min_width,
                    body,
                },
                ctx,
                path,
            ),
            Element::Unknown(name) => div()
                .text_color(chrome.muted)
                .child(format!("(unknown element \"{name}\")"))
                .into_any_element(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn section(
    ctx: &Ctx,
    path: &str,
    id: Option<&str>,
    title: &[Span],
    default_collapsed: bool,
    actions: &[Element],
    on_toggle: Option<u64>,
    body: &Container,
) -> AnyElement {
    let chrome = ctx.chrome;
    let name = id.map_or_else(|| gui_model::protocol::spans_text(title), str::to_string);
    let state_key = (ctx.widget.to_string(), name);
    let collapsed = ctx
        .host
        .collapsed
        .get(&state_key)
        .copied()
        .unwrap_or(default_collapsed);
    let chevron = if collapsed {
        CHEVRON_RIGHT
    } else {
        CHEVRON_DOWN
    };
    let action_els: Vec<AnyElement> = actions
        .iter()
        .enumerate()
        .map(|(i, a)| element(a, ctx, &format!("{path}.a{i}")))
        .collect();
    let host = ctx.entity.clone();
    let header = div()
        .id(SharedString::from(format!("{}:{path}:header", ctx.widget)))
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(ctx.host.ui.row + px(4.))
        .pl(px(2.))
        .pr(px(2.))
        .w_full()
        .rounded(crate::theme::RADIUS_ROW)
        .cursor_pointer()
        .text_color(chrome.panel_fg)
        .font_weight(FontWeight::SEMIBOLD)
        .hover(move |s| s.bg(chrome.hover_bg))
        .on_click(move |_, _, cx| {
            host.update(cx, |h, cx| {
                h.collapsed.insert(state_key.clone(), !collapsed);
                if let Some(handler) = on_toggle {
                    h.fire(handler, Value::Boolean(!collapsed), cx);
                }
                cx.notify();
            })
        })
        .child(
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .child(icon_sized(ctx.host, chevron, px(14.), chrome.muted)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(styled(ctx.host, title)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap_1()
                .font_weight(FontWeight::NORMAL)
                .children(action_els),
        );
    let mut out = div().flex().flex_col().w_full().child(header);
    if !collapsed {
        let children: Vec<AnyElement> = body
            .children
            .iter()
            .enumerate()
            .map(|(i, c)| element(c, ctx, &format!("{path}.{i}")))
            .collect();
        out = out
            .child(container(body, false).flex_1().min_h_0().children(children))
            .when(body.grow, |d| d.flex_1().min_h_0());
    } else {
        out = out.flex_none();
    }
    out.into_any_element()
}

/// A small pulsing dot, for work in progress.
pub fn spinner(id: String, color: Hsla) -> AnyElement {
    div()
        .flex_none()
        .text_color(color)
        .child("\u{25cf}")
        .with_animation(
            SharedString::from(id),
            Animation::new(Duration::from_millis(900)).repeat(),
            |d, t| {
                let pulse = (t * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                d.opacity(0.25 + 0.75 * pulse)
            },
        )
        .into_any_element()
}

/// What follows the pointer while something is dragged: a label, shown only
/// in the window the drag started in (GPUI draws the drag in every window
/// that redraws, at that window's last known pointer position).
pub struct DragGhost {
    window: gpui::AnyWindowHandle,
    label: SharedString,
    chrome: Chrome,
}

impl DragGhost {
    pub fn new(label: impl Into<SharedString>, chrome: Chrome, window: &Window) -> Self {
        DragGhost {
            window: window.window_handle(),
            label: label.into(),
            chrome,
        }
    }
}

impl Render for DragGhost {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        if window.window_handle() != self.window {
            return gpui::Empty.into_any_element();
        }
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded(crate::theme::RADIUS_SM)
            .bg(self.chrome.raised_bg)
            .text_color(self.chrome.panel_fg)
            .border_1()
            .border_color(self.chrome.accent)
            .shadow(popover_shadow(self.chrome))
            .child(self.label.clone())
            .into_any_element()
    }
}
