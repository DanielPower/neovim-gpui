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

/// Text in highlight groups.
pub fn styled(host: &Host, spans: &[Span]) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        if let Some(style) = host.style(span.hl.as_deref()) {
            highlights.push((start..text.len(), highlight(style)));
        }
    }
    StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

/// A glyph in a highlight group's colour.
pub fn icon(host: &Host, glyph: &str, hl: Option<&str>, fallback: Hsla) -> AnyElement {
    let fg = host.style(hl).and_then(|s| s.fg).map_or(fallback, color);
    div()
        .flex_none()
        .text_color(fg)
        .child(SharedString::from(glyph.to_string()))
        .into_any_element()
}

/// A tooltip: a small panel with text.
pub struct Tooltip {
    text: SharedString,
    chrome: Chrome,
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(self.chrome.panel_bg)
            .text_color(self.chrome.panel_fg)
            .border_1()
            .border_color(self.chrome.border)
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
                let d = container(c, row).children(children);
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
            Element::Text { spans, wrap, grow } => {
                let text = styled(ctx.host, spans);
                let d = div().min_w_0().child(text);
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
                let mut b = div()
                    .id(id)
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .rounded_sm()
                    .when(!icon_only, |b| {
                        b.px_2().py(px(2.)).border_1().border_color(chrome.border)
                    })
                    .when(icon_only, |b| b.px_1());
                if let Some(style) = ctx.host.style(hl.as_deref()) {
                    if let Some(bg) = style.bg {
                        b = b.bg(color(bg));
                    }
                    if let Some(fg) = style.fg {
                        b = b.text_color(color(fg));
                    }
                }
                if let Some(glyph) = glyph {
                    b = b.child(SharedString::from(glyph.clone()));
                }
                if !icon_only {
                    b = b.child(styled(ctx.host, label));
                }
                if let Some(tip) = tip {
                    b = b.tooltip(tooltip(tip.clone(), chrome));
                }
                if *disabled {
                    b = b.opacity(0.5);
                } else if let Some(handler) = *on_click {
                    let host = ctx.entity.clone();
                    b = b
                        .cursor_pointer()
                        .hover(move |s| s.bg(chrome.hover_bg))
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
                let bg = style.and_then(|s| s.bg).map_or(chrome.hover_bg, color);
                let fg = style.and_then(|s| s.fg).map_or(chrome.panel_fg, color);
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded_md()
                    .bg(bg)
                    .text_color(fg)
                    .text_size(ctx.host.font_size * 0.85)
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
                let d = div().min_w_0().child(crate::markdown::render(
                    &blocks,
                    &format!("{}:{path}", ctx.widget),
                    chrome,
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
    let chevron = if collapsed { "\u{f0da}" } else { "\u{f0d7}" };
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
        .gap_1()
        .px_1()
        .w_full()
        .cursor_pointer()
        .text_color(chrome.panel_fg)
        .font_weight(FontWeight::BOLD)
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
        .child(div().w(px(12.)).flex_none().child(chevron))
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
            .px_2()
            .rounded_sm()
            .bg(self.chrome.panel_bg)
            .text_color(self.chrome.panel_fg)
            .border_1()
            .border_color(self.chrome.accent)
            .child(self.label.clone())
            .into_any_element()
    }
}
