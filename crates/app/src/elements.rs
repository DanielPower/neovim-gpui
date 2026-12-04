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
use gui_model::log::{AnsiColor, LogLine};
use gui_model::protocol::{Align, Choice, Container, Element, HandlerId, Span, Style};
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
    /// The dock it's drawn in.
    pub side: gui_model::layout::Side,
    pub chrome: Chrome,
    /// The scrolling column this element is in, if any (for Markdown's
    /// `scroll_to_line`).
    pub scroller: Option<gpui::ScrollHandle>,
}

impl Ctx<'_> {
    /// The same context, inside a scrolling column.
    fn inside(&self, scroller: gpui::ScrollHandle) -> Self {
        Ctx {
            host: self.host,
            entity: self.entity.clone(),
            dock: self.dock.clone(),
            state: self.state.clone(),
            widget: self.widget,
            side: self.side,
            chrome: self.chrome,
            scroller: Some(scroller),
        }
    }
}

/// What clicking a link in Markdown does: the plugin's `on_link` if it
/// gave one; otherwise web links open in the browser, `#anchors` scroll to
/// their heading, and paths (relative to `base`) open in Neovim.
fn md_link(
    host: Entity<Host>,
    handler: Option<HandlerId>,
    base: Option<String>,
    blocks: Rc<Vec<crate::markdown::Node>>,
    ui: Option<crate::markdown::MdUi>,
) -> crate::markdown::LinkFn {
    use crate::markdown::LinkTarget;
    Rc::new(move |url: &str, _: &mut Window, cx: &mut App| {
        if let Some(handler) = handler {
            let args = Value::Map(vec![
                ("url".into(), url.into()),
                ("via".into(), "click".into()),
            ]);
            host.update(cx, |h, cx| h.fire(handler, args, cx));
            return;
        }
        match crate::markdown::link_target(url) {
            LinkTarget::Web(url) => cx.open_url(&url),
            LinkTarget::Anchor(anchor) => {
                if let (Some(line), Some(ui)) =
                    (crate::markdown::heading_line(&blocks, &anchor), &ui)
                {
                    ui.jump(u64::from(line), cx);
                }
            }
            LinkTarget::Path(path, anchor) => {
                let path =
                    crate::markdown::image_path(&path, base.as_deref().map(std::path::Path::new));
                let path = path.to_string_lossy().into_owned();
                host.update(cx, |h, cx| {
                    h.call("_open_path", vec![path.into(), anchor.into()], cx)
                });
            }
        }
    })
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

/// Text in highlight groups (or design tokens, see [`token`]). Icons and
/// dots in the spans are left out: see [`rich`].
pub fn styled(host: &Host, spans: &[Span]) -> StyledText {
    styled_on(host, spans, None)
}

/// [`styled`] on a fill other than the panel (a selected row): every
/// colour is kept readable on `bg`, at 4.5:1, and `gui.muted` is the
/// selection's own muted colour.
pub fn styled_on(host: &Host, spans: &[Span], bg: Option<Hsla>) -> StyledText {
    styled_with(host, spans, bg, false)
}

/// [`styled_on`] for a container set in the editor's font (see
/// [`any_mono`]): spans that aren't `mono` go back to the UI font. Text
/// that truncates measures itself in its container's font, so text with
/// mono spans goes in a mono container to get its ellipsis.
pub fn styled_in_mono(host: &Host, spans: &[Span], bg: Option<Hsla>) -> StyledText {
    styled_with(host, spans, bg, true)
}

/// Whether any of the spans is set in the editor's font.
pub fn any_mono(spans: &[Span]) -> bool {
    spans.iter().any(|s| s.mono && !s.is_symbol())
}

fn styled_with(host: &Host, spans: &[Span], bg: Option<Hsla>, in_mono: bool) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    let mut fonts = Vec::new();
    for span in spans.iter().filter(|s| !s.is_symbol()) {
        let start = text.len();
        text.push_str(&span.text);
        let range = start..text.len();
        let mut style = if span.hl.as_deref() == Some("gui.match") {
            // A match is a fill, like a search highlight in the editor.
            HighlightStyle {
                color: Some(host.chrome.match_fg),
                background_color: Some(host.chrome.match_bg),
                ..Default::default()
            }
        } else if let Some(c) = token(&host.chrome, span.hl.as_deref()) {
            HighlightStyle {
                color: Some(c),
                ..Default::default()
            }
        } else if let Some(style) = host.style(span.hl.as_deref()) {
            highlight(style)
        } else {
            HighlightStyle::default()
        };
        if let Some(bg) = bg
            && span.hl.as_deref() != Some("gui.match")
            && let Some(c) = style.color
        {
            style.color = Some(crate::theme::readable_either(c, bg, 4.5));
        }
        if span.strike {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: px(1.),
                color: None,
            });
        }
        if in_mono {
            if !span.mono
                && !range.is_empty()
                && let Some(ui) = &host.font
            {
                fonts.push((range.clone(), ui.family.clone()));
            }
        } else if span.mono
            && let Some(mono) = &host.mono
        {
            fonts.push((range.clone(), mono.family.clone()));
        }
        // Every span gets its own run (even unstyled), so a font override
        // covers exactly its span.
        if range.is_empty() {
            continue;
        }
        highlights.push((range, style));
    }
    let text = StyledText::new(SharedString::from(text)).with_highlights(highlights);
    if fonts.is_empty() {
        text
    } else {
        text.with_font_family_overrides(fonts)
    }
}

/// The colour of a highlight group or token's foreground.
fn fg_of(host: &Host, hl: Option<&str>, fallback: Hsla) -> Hsla {
    token(&host.chrome, hl)
        .or_else(|| host.style(hl).and_then(|s| s.fg).map(color))
        .unwrap_or(fallback)
}

/// Spans that may hold icons and status dots (badges): text runs, icons
/// and dots in a row, each in its group's colour.
/// `id` names it uniquely in the window, for the symbols' tooltips.
pub fn rich(host: &Host, spans: &[Span], fallback: Hsla, id: &str) -> AnyElement {
    rich_on(host, spans, fallback, id, None)
}

/// [`rich`] on a fill other than the panel (a selected row): text is kept
/// at 4.5:1 on `bg`, icons and dots at 3:1.
pub fn rich_on(
    host: &Host,
    spans: &[Span],
    fallback: Hsla,
    id: &str,
    bg: Option<Hsla>,
) -> AnyElement {
    if !spans.iter().any(Span::is_symbol) {
        return div().child(styled_on(host, spans, bg)).into_any_element();
    }
    let mut symbols = 0;
    let size = host.ui.small + px(2.);
    let mut row = div().flex().flex_row().items_center().gap(px(3.));
    let mut run: Vec<Span> = Vec::new();
    for span in spans {
        if !span.is_symbol() {
            run.push(span.clone());
            continue;
        }
        if !run.is_empty() {
            row = row.child(styled_on(host, &std::mem::take(&mut run), bg));
        }
        let fg = fg_of(host, span.hl.as_deref(), fallback);
        let fg = match bg {
            Some(bg) => crate::theme::readable_either(fg, bg, 3.),
            None => fg,
        };
        let symbol = match &span.icon {
            Some(name) => icon_sized(host, name, size, fg),
            None => div()
                .flex_none()
                .size(px(7.))
                .mx(px(1.))
                .rounded_full()
                .bg(fg)
                .into_any_element(),
        };
        row = row.child(match &span.tooltip {
            Some(tip) => {
                symbols += 1;
                div()
                    .id(SharedString::from(format!("{id}:{symbols}")))
                    .flex_none()
                    .child(symbol)
                    .tooltip(tooltip(tip.clone(), host.chrome))
                    .into_any_element()
            }
            None => symbol,
        });
    }
    if !run.is_empty() {
        row = row.child(styled_on(host, &run, bg));
    }
    row.into_any_element()
}

/// Keys in Neovim's notation as a hint: `<CR>` is ⏎, `<C-r>` is Ctrl+R
/// (⌃R on macOS), `gt` stays `gt` and `<C-w>l` is `Ctrl+W L`. Keys typed as
/// themselves keep their case, since `s` and `S` differ.
pub fn key_label(lhs: &str) -> String {
    let mut out = String::new();
    let mut rest = lhs;
    let mut last_special = false;
    while let Some(c) = rest.chars().next() {
        // A `<...>` key, or one character typed as itself. Characters run
        // together (`gt`); a special key is set apart (`Ctrl+W l`).
        let len = match rest.find('>') {
            Some(end) if c == '<' && end > 1 => end + 1,
            _ => c.len_utf8(),
        };
        let special = len > 1;
        if !out.is_empty() && (special || last_special) {
            out.push(' ');
        }
        out.push_str(&one_key_label(&rest[..len]));
        last_special = special;
        rest = &rest[len..];
    }
    out
}

fn one_key_label(lhs: &str) -> String {
    let Some(inner) = lhs.strip_prefix('<').and_then(|k| k.strip_suffix('>')) else {
        // Typed as itself: `s` and `S` are different keys, so no capitals.
        return lhs.to_string();
    };
    if inner.eq_ignore_ascii_case("lt") {
        return "<".into();
    }
    let mut parts: Vec<&str> = inner.split('-').collect();
    let key = parts.pop().unwrap_or_default();
    // `<C-->`: the key is the dash.
    let key = if key.is_empty() && inner.ends_with('-') {
        parts.pop();
        "-"
    } else {
        key
    };
    let mac = cfg!(target_os = "macos");
    let mut out = String::new();
    for m in parts {
        out.push_str(match (m, mac) {
            ("C", true) => "⌃",
            ("C", false) => "Ctrl+",
            ("S", true) => "⇧",
            ("S", false) => "Shift+",
            ("A" | "M", true) => "⌥",
            ("A" | "M", false) => "Alt+",
            ("D", _) => "⌘",
            _ => m,
        });
    }
    out.push_str(&match key.to_ascii_lowercase().as_str() {
        "cr" | "enter" | "return" => "⏎".to_string(),
        "esc" => "⎋".to_string(),
        "tab" => "⇥".to_string(),
        "bs" => "⌫".to_string(),
        "space" => "Space".to_string(),
        "up" => "↑".to_string(),
        "down" => "↓".to_string(),
        "left" => "←".to_string(),
        "right" => "→".to_string(),
        "pageup" => "PgUp".to_string(),
        "pagedown" => "PgDn".to_string(),
        k if k.len() == 1 => key.to_uppercase(),
        _ => key.to_string(),
    });
    out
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

/// A context menu's card (docs/design.md, "Context menus"): raised, with
/// a `border_strong` hairline and the popover shadow. It takes the clicks
/// on it; add the rows with [`menu_row`] and [`menu_separator`].
pub fn menu_panel(id: &'static str, chrome: Chrome) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .p(crate::theme::SPACE_1)
        .min_w(px(180.))
        .rounded(crate::theme::RADIUS_POPOVER)
        .border_1()
        .border_color(chrome.border_strong)
        .bg(chrome.raised_bg)
        .text_color(chrome.panel_fg)
        .shadow(popover_shadow(chrome))
        // Clicks on the menu don't reach what's underneath.
        .occlude()
}

/// The most a context menu opened at `y` in a window `height` tall may
/// take: the room on the taller side of `y` (gpui's `anchored` opens it
/// upward when it doesn't fit below), less a margin from the window's
/// edge. A menu with more entries than that scrolls (`max_h`,
/// `overflow_y_scroll`).
pub fn menu_max_height(height: gpui::Pixels, y: gpui::Pixels) -> gpui::Pixels {
    let room = (height - y).max(y) - crate::theme::SPACE_2;
    room.max(px(0.))
}

/// A context menu row, `popup_row` tall: on `selection_bg` while the
/// keyboard is on it (`on`) or the pointer is over it, `muted` and inert
/// when disabled. Returns it with its text colour, for icons.
pub fn menu_row(
    id: impl Into<gpui::ElementId>,
    chrome: Chrome,
    ui: crate::theme::UiMetrics,
    on: bool,
    disabled: bool,
) -> (gpui::Stateful<gpui::Div>, Hsla) {
    let fg = if disabled {
        chrome.muted
    } else if on {
        chrome.selection_fg
    } else {
        chrome.panel_fg
    };
    let row = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(crate::theme::SPACE_2)
        .h(ui.popup_row)
        .px(crate::theme::SPACE_2)
        .rounded(crate::theme::RADIUS_ROW)
        .text_color(fg)
        .when(on, |d| d.bg(chrome.selection_bg))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(chrome.selection_bg).text_color(chrome.selection_fg))
        });
    (row, fg)
}

/// A line between groups of context menu entries: `border_strong`, as
/// `border` hardly shows on the raised surface.
pub fn menu_separator(chrome: Chrome) -> gpui::Div {
    div()
        .flex_none()
        .w_full()
        .py(crate::theme::SPACE_1)
        .px(crate::theme::SPACE_2)
        .child(div().h(px(1.)).w_full().bg(chrome.border_strong))
}

/// The entry the keyboard moves to in a menu, given which entries it can
/// stop on: the next one (`forward`) or the previous one, wrapping, or the
/// first or last when it's on none.
pub fn menu_step(selectable: &[bool], selected: Option<usize>, forward: bool) -> Option<usize> {
    let stops: Vec<usize> = (0..selectable.len()).filter(|&i| selectable[i]).collect();
    let n = stops.len();
    let at = selected.and_then(|s| stops.iter().position(|&i| i == s));
    let next = match (at, forward) {
        (_, _) if n == 0 => return None,
        (Some(p), true) => (p + 1) % n,
        (Some(p), false) => (p + n - 1) % n,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    Some(stops[next])
}

/// A tooltip: a small panel with text, and the key that does the same.
pub struct Tooltip {
    text: SharedString,
    key: Option<SharedString>,
    chrome: Chrome,
}

/// Each window's UI font and text size, for tooltips: GPUI draws a tooltip
/// as a view of its own, which inherits no font from the window.
#[derive(Default)]
struct TooltipFonts(std::collections::HashMap<gpui::WindowId, (gpui::Font, gpui::Pixels)>);

impl gpui::Global for TooltipFonts {}

/// Remember the window's UI font for its tooltips (the workspace calls this
/// as it draws).
pub fn set_tooltip_font(window: &Window, font: gpui::Font, size: gpui::Pixels, cx: &mut App) {
    let id = window.window_handle().window_id();
    let fonts = cx.default_global::<TooltipFonts>();
    if fonts.0.get(&id) != Some(&(font.clone(), size)) {
        fonts.0.insert(id, (font, size));
    }
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let chrome = self.chrome;
        let font = cx
            .try_global::<TooltipFonts>()
            .and_then(|f| f.0.get(&window.window_handle().window_id()).cloned());
        div()
            .when_some(font, |d, (font, size)| d.font(font).text_size(size))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(chrome.raised_bg)
            .text_color(chrome.panel_fg)
            .border_1()
            .border_color(chrome.border_strong)
            .shadow(popover_shadow(chrome))
            .when(!self.text.is_empty(), |d| d.child(self.text.clone()))
            .when_some(self.key.clone(), |d, key| {
                d.child(
                    div()
                        .px(px(5.))
                        .rounded(crate::theme::RADIUS_SM)
                        .bg(chrome.badge_bg)
                        .text_color(chrome.muted)
                        .font_features(crate::theme::key_features())
                        .child(key),
                )
            })
    }
}

pub fn tooltip(
    text: String,
    chrome: Chrome,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    tooltip_with_key(text, None, chrome)
}

/// A tooltip with a key hint (Neovim notation) after the text.
pub fn tooltip_with_key(
    text: String,
    key: Option<&str>,
    chrome: Chrome,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = SharedString::from(text);
    let key = key.map(|k| SharedString::from(key_label(k)));
    move |_, cx| {
        cx.new(|_| Tooltip {
            text: text.clone(),
            key: key.clone(),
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
    if row && c.wrap {
        d = d.flex_wrap().min_w_0();
    }
    d = match (c.align, row) {
        // Rows of items line up on their centres unless asked otherwise.
        (Align::Start | Align::Between, true) => d.items_center(),
        // Columns stretch their children across by default, so a row in a
        // column can push things to its right edge.
        (Align::Start | Align::Between, false) => d,
        // A centred column centres the lines of its wrapped text too (an
        // empty state's sentence under its icon), and likewise at the end.
        (Align::Center, false) => d.items_center().text_center(),
        (Align::End, false) => d.items_end().text_right(),
        (Align::Center, true) => d.items_center(),
        (Align::End, true) => d.items_end(),
        (Align::Stretch, _) => d.items_stretch(),
    };
    d = match c.justify {
        Align::Start | Align::Stretch => d.justify_start(),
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
                let scrolls = c.scroll && !row;
                let id = format!("{}:{path}", ctx.widget);
                let handle = scrolls.then(|| {
                    ctx.state
                        .borrow_mut()
                        .follow
                        .entry(id.clone())
                        .or_default()
                        .clone()
                });
                let inner = handle.clone().map(|h| ctx.inside(h));
                let children: Vec<AnyElement> = c
                    .children
                    .iter()
                    .enumerate()
                    .map(|(i, child)| {
                        let path = format!("{path}.{i}");
                        let el = element(child, inner.as_ref().unwrap_or(ctx), &path);
                        if scrolls && keyboard_on(ctx, &path) {
                            keyboard_entry(el, chrome)
                        } else {
                            el
                        }
                    })
                    .collect();
                let d = surface(container(c, row), c.surface.as_deref(), chrome).children(children);
                // A scrolling column's children are where its handle says.
                let d = if scrolls {
                    d
                } else {
                    note_places(d, ctx, path, c.children.iter().enumerate())
                };
                match handle {
                    Some(handle) => {
                        let d = d.id(SharedString::from(id)).overflow_y_scroll();
                        if c.follow {
                            let at_end = handle.offset().y <= -handle.max_offset().y + px(4.);
                            if at_end {
                                handle.scroll_to_bottom();
                            }
                        }
                        d.track_scroll(&handle).into_any_element()
                    }
                    None => d.into_any_element(),
                }
            }
            Element::Text {
                spans,
                wrap,
                grow,
                mono,
                small,
                align,
                tooltip: tip,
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
                    .map(|d| match align {
                        Align::Center => d.text_center(),
                        Align::End => d.text_right(),
                        _ => d,
                    })
                    .child(text);
                let d = if *wrap {
                    d
                } else {
                    d.whitespace_nowrap().overflow_hidden().text_ellipsis()
                };
                let d = if *grow { d.flex_1() } else { d };
                match tip {
                    Some(tip) => d
                        .id(SharedString::from(format!("{}:{path}", ctx.widget)))
                        .tooltip(tooltip(tip.clone(), chrome))
                        .into_any_element(),
                    None => d.into_any_element(),
                }
            }
            Element::Icon {
                glyph,
                hl,
                tooltip: tip,
            } => {
                let el = icon(ctx.host, glyph, hl.as_deref(), chrome.panel_fg);
                match tip {
                    Some(tip) => div()
                        .id(SharedString::from(format!("{}:{path}", ctx.widget)))
                        .flex_none()
                        .child(el)
                        .tooltip(tooltip(tip.clone(), chrome))
                        .into_any_element(),
                    None => el,
                }
            }
            Element::Button {
                label,
                icon: glyph,
                tooltip: tip,
                on_click,
                disabled,
                hl,
                pressed,
                key,
                show_key,
                toggle: _,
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
                let pressed = *pressed;
                // SVG icons don't inherit the text colour, so track it.
                let mut fg = if icon_only {
                    chrome.muted
                } else {
                    chrome.panel_fg
                };
                let mut hover_fg = chrome.panel_fg;
                if pressed && !primary {
                    // A toggle that's on: the selected look, not the
                    // accent (which is for focus).
                    fg = chrome.selection_fg;
                    b = b
                        .bg(chrome.selection_bg)
                        .border_color(chrome.border_strong)
                        .text_color(fg);
                }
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
                if keyboard_on(ctx, path) {
                    // The keyboard is on this toggle (Normal mode): the
                    // accent edge, as a field with the keyboard has (the
                    // selected fill already means "on"), and a toggle
                    // that's off gets hover's fill.
                    b = b
                        .relative()
                        .border_1()
                        .border_color(chrome.accent)
                        .when(!pressed && !primary, |b| b.bg(chrome.hover_bg))
                        .child(note_stop_bounds(ctx));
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
                    // The key as a quiet hint after the label, like a
                    // menu's: on the accent, the label's colour faded.
                    if let Some(key) = key.as_deref().filter(|_| *show_key) {
                        let hint = if primary {
                            crate::theme::mix(fg, chrome.accent, 0.35)
                        } else {
                            chrome.muted
                        };
                        b = b.child(
                            div()
                                .text_size(ui.small)
                                .text_color(hint)
                                .font_features(crate::theme::key_features())
                                .child(key_label(key)),
                        );
                    }
                }
                if tip.is_some() || key.is_some() {
                    let text = tip
                        .clone()
                        .unwrap_or_else(|| gui_model::protocol::spans_text(label));
                    b = b.tooltip(tooltip_with_key(text, key.as_deref(), chrome));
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
                            } else if pressed {
                                s.bg(crate::theme::mix(chrome.selection_bg, chrome.hover_bg, 0.3))
                            } else {
                                s.bg(chrome.hover_bg).text_color(chrome.panel_fg)
                            }
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            host.update(cx, |h, cx| h.fire(handler, crate::dock::via("mouse"), cx));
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
                    .child(rich(ctx.host, text, fg, &format!("{}:{path}", ctx.widget)))
                    .into_any_element()
            }
            Element::Select {
                items,
                value,
                on_change,
                segmented,
                placeholder,
                tooltip: tip,
                disabled,
                key,
            } => select(
                ctx,
                path,
                Select {
                    items,
                    value: value.as_deref(),
                    on_change: *on_change,
                    segmented: *segmented,
                    placeholder,
                    tooltip: tip.as_deref(),
                    disabled: *disabled,
                    key: key.as_deref(),
                },
            ),
            Element::Log {
                model,
                grow,
                follow,
                empty,
            } => log_view(ctx, path, *model, *grow, *follow, empty),
            Element::Spacer => div().flex_1().into_any_element(),
            Element::Divider => div()
                .flex_none()
                .h(px(1.))
                .w_full()
                .bg(chrome.border)
                .into_any_element(),
            Element::Spinner => spinner(ctx.host.ui.icon, chrome.muted),
            Element::List { .. } => list(el, ctx, path),
            Element::Progress { value, label, hl } => progress(ctx, path, *value, label, hl),
            Element::Checkbox {
                label,
                desc,
                checked,
                on_change,
                disabled,
                tooltip: tip,
                key,
            } => checkbox(
                ctx,
                path,
                Checkbox {
                    label,
                    desc,
                    checked: *checked,
                    on_change: *on_change,
                    disabled: *disabled,
                    tooltip: tip.as_deref(),
                    key: key.as_deref(),
                },
            ),
            Element::Markdown {
                model,
                grow,
                scroll,
                scroll_to_line,
                scroll_token,
                base,
                on_link,
            } => {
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
                let id = format!("{}:{path}", ctx.widget);
                let version = ctx.host.models.texts.get(model).map_or(0, |t| t.version);
                // Its own scroll handle, or the scrolling column's it's in.
                let own = scroll.then(|| {
                    ctx.state
                        .borrow_mut()
                        .follow
                        .entry(id.clone())
                        .or_default()
                        .clone()
                });
                // Whatever scrolls it: for scroll_to_line, #anchors and
                // footnotes, and the keyboard.
                let handle = own.clone().or_else(|| ctx.scroller.clone());
                if let Some(handle) = &handle {
                    ctx.state.borrow_mut().md_drawn.push(handle.clone());
                }
                let scroll_to = handle.map(|handle| crate::markdown::ScrollTo {
                    line: *scroll_to_line,
                    token: scroll_token.unwrap_or(0),
                    version,
                    handle,
                    state: ctx.state.clone(),
                    dock: ctx.dock.clone(),
                    key: id.clone(),
                });
                let anchors = scroll_to.as_ref().map(|_| {
                    let mut state = ctx.state.borrow_mut();
                    let anchors = state
                        .md_scroll
                        .entry(id.clone())
                        .or_default()
                        .anchors
                        .clone();
                    anchors.borrow_mut().clear();
                    anchors
                });
                let ui = crate::markdown::MdUi {
                    state: ctx.state.clone(),
                    dock: ctx.dock.clone(),
                    key: id.clone(),
                };
                let on_link = md_link(
                    ctx.entity.clone(),
                    *on_link,
                    base.clone(),
                    blocks.clone(),
                    scroll_to.is_some().then(|| ui.clone()),
                );
                let style = crate::markdown::MdStyle {
                    chrome,
                    mono: ctx.host.mono.clone(),
                    text: ctx.host.ui.text,
                    small: ctx.host.ui.small,
                    icon: ctx.host.ui.icon,
                    base: base.as_ref().map(std::path::PathBuf::from),
                    anchors,
                    on_link: Some(on_link),
                    ui: Some(ui),
                };
                let content = crate::markdown::render(&blocks, &id, &style, scroll_to);
                match own {
                    Some(handle) => div()
                        .id(SharedString::from(id))
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .w_full()
                        .p(crate::theme::SPACE_2)
                        .overflow_y_scroll()
                        .track_scroll(&handle)
                        .child(content)
                        .into_any_element(),
                    None => {
                        let d = div().min_w_0().child(content);
                        if *grow { d.flex_1() } else { d }.into_any_element()
                    }
                }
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
            Element::Split {
                id,
                ratio,
                layout,
                min_width,
                min_size,
                body,
            } => crate::panes::split(
                crate::panes::Split {
                    id,
                    ratio: *ratio,
                    layout: *layout,
                    min_width: *min_width,
                    min_size: *min_size,
                    body,
                },
                ctx,
                path,
            ),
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

/// What remembers whether a section is collapsed: its `id`, else its
/// title.
pub fn section_name(id: Option<&str>, title: &[Span]) -> String {
    id.map_or_else(|| gui_model::protocol::spans_text(title), str::to_string)
}

/// Whether a section is collapsed: as the user left it, else as the
/// plugin drew it.
pub fn section_collapsed(host: &Host, widget: &str, name: &str, default: bool) -> bool {
    host.collapsed
        .get(&(widget.to_string(), name.to_string()))
        .copied()
        .unwrap_or(default)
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
    let name = section_name(id, title);
    let collapsed = section_collapsed(ctx.host, ctx.widget, &name, default_collapsed);
    let state_key = (ctx.widget.to_string(), name);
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
                .items_center()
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
            .child(note_places(
                container(body, false).flex_1().min_h_0().children(children),
                ctx,
                path,
                body.children.iter().enumerate(),
            ))
            .when(body.grow, |d| d.flex_1().min_h_0());
    } else {
        out = out.flex_none();
    }
    out.into_any_element()
}

/// A select's props.
struct Select<'a> {
    items: &'a [Choice],
    value: Option<&'a str>,
    on_change: Option<HandlerId>,
    segmented: bool,
    placeholder: &'a [Span],
    tooltip: Option<&'a str>,
    disabled: bool,
    key: Option<&'a str>,
}

/// A dropdown's menu: its choices, the current one checked.
pub fn select_entries(
    items: &[Choice],
    value: Option<&str>,
    on_change: Option<HandlerId>,
) -> Vec<crate::dock::MenuEntry> {
    items
        .iter()
        .map(|c| crate::dock::MenuEntry {
            label: c.label.clone(),
            icon: c.icon.clone(),
            disabled: false,
            key: None,
            checked: value == Some(c.value.as_str()),
            fire: on_change.map(|h| (h, c.value.clone().into())),
            press: None,
        })
        .collect()
}

/// An entry of a scrolling column the keyboard is on (Normal mode): the
/// selected row's fill behind it and an `accent` edge, reaching into the
/// column's padding, so its content doesn't move. The edge is the accent,
/// not the row's `accent_line`, since an entry that's a raised card hides
/// most of the fill.
fn keyboard_entry(el: AnyElement, chrome: Chrome) -> AnyElement {
    div()
        .relative()
        .flex()
        .flex_col()
        .child(
            div()
                .absolute()
                .top(px(-2.))
                .bottom(px(-2.))
                .left(px(-2.))
                .right(px(-2.))
                .rounded(crate::theme::RADIUS_ROW)
                .bg(chrome.selection_bg)
                .border_1()
                .border_color(chrome.accent),
        )
        .child(el)
        .into_any_element()
}

/// While the dock has the keyboard, note where each of a container's
/// children that's a stop is drawn, by its path (`{path}.{i}`), for hjkl,
/// which go by the layout (#376). Not for a scrolling column, whose
/// handle has where its children are.
pub fn note_places<'e>(
    d: gpui::Div,
    ctx: &Ctx,
    path: &str,
    children: impl Iterator<Item = (usize, &'e Element)>,
) -> gpui::Div {
    if !ctx.state.borrow().focused {
        return d;
    }
    let paths: Vec<Option<String>> = children
        .map(|(i, child)| {
            let stop = matches!(
                child,
                Element::Input { .. }
                    | Element::List { .. }
                    | Element::Button { toggle: true, .. }
                    | Element::Checkbox { .. }
                    | Element::Select { .. }
            );
            stop.then(|| format!("{path}.{i}"))
        })
        .collect();
    if paths.iter().all(Option::is_none) {
        return d;
    }
    let state = ctx.state.clone();
    d.on_children_prepainted(move |bounds, _, _| {
        let mut state = state.borrow_mut();
        for (path, bounds) in paths.iter().zip(bounds) {
            if let Some(path) = path {
                state.place_bounds.insert(path.clone(), bounds);
            }
        }
    })
}

/// Whether the keyboard is on the stop at `path` (Normal mode on a
/// toggle, checkbox, select or entry): it's drawn so, and where it's drawn
/// is noted, for a select's menu.
fn keyboard_on(ctx: &Ctx, path: &str) -> bool {
    ctx.state.borrow().keyboard_at.as_deref() == Some(path)
}

/// Note where the keyboard's stop is drawn: a child of a `relative`
/// element.
fn note_stop_bounds(ctx: &Ctx) -> impl IntoElement {
    let state = ctx.state.clone();
    gpui::canvas(
        move |bounds, _, _| state.borrow_mut().stop_bounds = Some(bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// A choice of one value: a dropdown that opens a menu of the choices, or
/// a segmented control.
fn select(ctx: &Ctx, path: &str, s: Select) -> AnyElement {
    let chrome = ctx.chrome;
    let ui = ctx.host.ui;
    let id = format!("{}:{path}", ctx.widget);
    let on_keyboard = keyboard_on(ctx, path);
    let fire = |value: String| {
        let host = ctx.entity.clone();
        let handler = s.on_change;
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            if let Some(handler) = handler {
                host.update(cx, |h, cx| h.fire(handler, value.clone().into(), cx));
            }
        }
    };
    let tip = s.tooltip.map(str::to_string);
    if s.segmented {
        let mut group = div()
            .id(SharedString::from(id.clone()))
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .h(ui.row)
            .rounded(crate::theme::RADIUS_ROW)
            .bg(chrome.badge_bg)
            .when(s.disabled, |d| d.opacity(0.45))
            // The keyboard's on it: the accent edge, in the padding's
            // place so the segments don't move.
            .when(on_keyboard, |d| {
                d.p(px(1.))
                    .border_1()
                    .border_color(chrome.accent)
                    .relative()
                    .child(note_stop_bounds(ctx))
            });
        if tip.is_some() || s.key.is_some() {
            group = group.tooltip(tooltip_with_key(tip.unwrap_or_default(), s.key, chrome));
        }
        for (i, choice) in s.items.iter().enumerate() {
            let on = s.value == Some(choice.value.as_str());
            let fg = if on { chrome.panel_fg } else { chrome.muted };
            let mut seg = div()
                .id(SharedString::from(format!("{id}:{i}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .h_full()
                .px(px(8.))
                .rounded(crate::theme::RADIUS_SM)
                .text_size(ui.small)
                .text_color(fg)
                .when(on, |d| {
                    d.bg(chrome.raised_bg)
                        .border_1()
                        .border_color(chrome.border_strong)
                        .font_weight(FontWeight::MEDIUM)
                })
                .when_some(choice.icon.as_deref(), |d, g| {
                    d.child(icon_sized(ctx.host, g, ui.small + px(2.), fg))
                })
                .when(!choice.label.is_empty(), |d| {
                    d.child(styled(ctx.host, &choice.label))
                });
            if let Some(t) = &choice.tooltip {
                seg = seg.tooltip(tooltip(t.clone(), chrome));
            }
            if !s.disabled && !on {
                seg = seg
                    .cursor_pointer()
                    .hover(move |d| d.bg(chrome.hover_bg))
                    .on_click(fire(choice.value.clone()));
            }
            group = group.child(seg);
        }
        return group.into_any_element();
    }
    // A dropdown.
    let current = s.value.and_then(|v| s.items.iter().find(|c| c.value == v));
    let label = match current {
        Some(c) => div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .when_some(c.icon.as_deref(), |d, g| {
                d.child(icon_view(ctx.host, g, chrome.panel_fg))
            })
            .child(styled(ctx.host, &c.label)),
        None => div()
            .text_color(chrome.muted)
            .child(styled(ctx.host, s.placeholder)),
    };
    let mut b = div()
        .id(SharedString::from(id))
        .flex()
        .flex_row()
        .flex_shrink(1.)
        .items_center()
        .gap(px(6.))
        .h(ui.row)
        .pl(px(10.))
        .pr(px(6.))
        // Shrinks in a narrow row, but not past a few letters.
        .min_w(px(80.))
        .rounded(crate::theme::RADIUS_SM)
        .bg(chrome.raised_bg)
        .border_1()
        .border_color(if on_keyboard {
            chrome.accent
        } else {
            chrome.border_strong
        })
        .when(on_keyboard, |b| b.relative().child(note_stop_bounds(ctx)))
        .child(
            label
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis(),
        )
        .child(icon_sized(ctx.host, CHEVRON_DOWN, px(14.), chrome.muted));
    if tip.is_some() || s.key.is_some() {
        b = b.tooltip(tooltip_with_key(tip.unwrap_or_default(), s.key, chrome));
    }
    if s.disabled {
        return b.opacity(0.45).into_any_element();
    }
    let entries = select_entries(s.items, s.value, s.on_change);
    let (state, dock) = (ctx.state.clone(), ctx.dock.clone());
    b.cursor_pointer()
        .hover(move |d| d.bg(chrome.hover_bg))
        .on_click(move |e, _, cx| {
            cx.stop_propagation();
            let at = e.position() + gpui::point(px(-8.), px(12.));
            crate::dock::open_menu(&state, &dock, at, entries.clone(), cx);
        })
        .into_any_element()
}

/// The colour of an ANSI colour in a log. The first 16 are the
/// colorscheme's terminal colours, or the design's status colours where it
/// has none.
fn ansi_color(host: &Host, c: AnsiColor) -> Hsla {
    let chrome = &host.chrome;
    match c {
        AnsiColor::Index(n) if n < 16 => {
            if let Some(Some(rgb)) = host.terminal_colors.get(n as usize) {
                return color(*rgb);
            }
            match n % 8 {
                0 => chrome.muted,
                1 => chrome.error,
                2 => chrome.ok,
                3 => chrome.warn,
                4 => chrome.info,
                5 => crate::theme::mix(chrome.error, chrome.info, 0.5),
                6 => crate::theme::mix(chrome.ok, chrome.info, 0.5),
                _ => chrome.panel_fg,
            }
        }
        AnsiColor::Index(n) if n < 232 => {
            let n = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v as u32 * 40 };
            color((level(n / 36) << 16) | (level(n / 6 % 6) << 8) | level(n % 6))
        }
        AnsiColor::Index(n) => {
            let g = 8 + (n as u32 - 232) * 10;
            color((g << 16) | (g << 8) | g)
        }
        AnsiColor::Rgb(rgb) => color(rgb),
    }
}

/// A selection in a log, by line (counting the lines dropped from the top,
/// so it stays put as they go) and byte in the line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogSelection {
    pub anchor: (u64, usize),
    pub head: (u64, usize),
    /// The mouse is down and selecting.
    pub dragging: bool,
    /// It moved since the mouse went down (so it wasn't a click).
    pub moved: bool,
    /// The log's `clears` when it was made: a cleared log drops it.
    pub clears: u64,
}

impl LogSelection {
    fn at(pos: (u64, usize), clears: u64) -> Self {
        LogSelection {
            anchor: pos,
            head: pos,
            dragging: true,
            moved: false,
            clears,
        }
    }

    /// Start and end, in order.
    pub fn ordered(&self) -> ((u64, usize), (u64, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The bytes of line `line` (of `len` bytes) it covers.
    fn on_line(&self, line: u64, len: usize) -> Option<std::ops::Range<usize>> {
        let ((l0, c0), (l1, c1)) = self.ordered();
        if self.is_empty() || line < l0 || line > l1 {
            return None;
        }
        let from = if line == l0 { c0.min(len) } else { 0 };
        // A whole line selected through its end takes a space's width, so
        // empty lines show as selected.
        let to = if line == l1 { c1.min(len) } else { len.max(1) };
        (from < to).then_some(from..to)
    }

    /// The selected text, lines joined with newlines.
    pub fn text(&self, log: &gui_model::log::LogModel) -> String {
        let ((l0, c0), (l1, c1)) = self.ordered();
        let mut out = String::new();
        for line in l0..=l1 {
            let Some(text) = line
                .checked_sub(log.dropped)
                .and_then(|ix| log.line(ix as usize))
                .map(LogLine::text)
            else {
                continue;
            };
            let from = if line == l0 { floor_char(&text, c0) } else { 0 };
            let to = if line == l1 {
                floor_char(&text, c1)
            } else {
                text.len()
            };
            if from < to {
                out.push_str(&text[from..to]);
            }
            if line != l1 {
                out.push('\n');
            }
        }
        out
    }
}

/// `ix`, or the start of the character it falls in, within `s`.
fn floor_char(s: &str, ix: usize) -> usize {
    let mut ix = ix.min(s.len());
    while !s.is_char_boundary(ix) {
        ix -= 1;
    }
    ix
}

/// One line of a log, its colours kept readable on the log's background,
/// with the selected part and the hovered link marked.
fn log_line(
    host: &Host,
    line: &LogLine,
    selected: Option<(std::ops::Range<usize>, Hsla)>,
    hovered: Option<std::ops::Range<usize>>,
) -> StyledText {
    let bg = host.chrome.editor_bg;
    let mut text = String::new();
    let mut highlights = Vec::new();
    let cuts: Vec<usize> = selected
        .iter()
        .flat_map(|(r, _)| [r.start, r.end])
        .chain(hovered.iter().flat_map(|r| [r.start, r.end]))
        .collect();
    let mut style_piece = |range: std::ops::Range<usize>, st: gui_model::log::LogStyle| {
        let mut fg = st.fg.map(|c| ansi_color(host, c));
        let mut back = st.bg.map(|c| ansi_color(host, c));
        if st.inverse {
            let f = fg.unwrap_or(host.chrome.editor_fg);
            fg = Some(back.unwrap_or(bg));
            back = Some(f);
        }
        let in_selection = selected
            .as_ref()
            .filter(|(r, _)| r.start <= range.start && range.end <= r.end)
            .map(|(_, c)| *c);
        if let Some(sel) = in_selection {
            back = Some(sel);
        }
        let surface = back.unwrap_or(bg);
        let fg = match (fg, in_selection) {
            (None, Some(_)) => Some(host.chrome.editor_fg),
            (fg, _) => fg,
        };
        let fg = fg.map(|c| crate::theme::readable(c, surface, 4.5));
        let fg = if st.dim {
            Some(crate::theme::mix(
                fg.unwrap_or(host.chrome.editor_fg),
                surface,
                0.4,
            ))
        } else {
            fg
        };
        let link = hovered
            .as_ref()
            .is_some_and(|r| r.start <= range.start && range.end <= r.end);
        if fg.is_none() && back.is_none() && !link && st == Default::default() {
            return;
        }
        highlights.push((
            range,
            HighlightStyle {
                color: fg,
                background_color: back,
                font_weight: st.bold.then_some(FontWeight::BOLD),
                font_style: st.italic.then_some(FontStyle::Italic),
                underline: (st.underline || link).then(|| UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                }),
                strikethrough: st.strikethrough.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                }),
                ..Default::default()
            },
        ));
    };
    for span in &line.spans {
        let start = text.len();
        text.push_str(&span.text);
        let end = text.len();
        let mut at = start;
        let mut inner: Vec<usize> = cuts
            .iter()
            .copied()
            .filter(|&c| c > start && c < end && text.is_char_boundary(c))
            .collect();
        inner.sort_unstable();
        inner.dedup();
        for cut in inner.into_iter().chain([end]) {
            style_piece(at..cut, span.style);
            at = cut;
        }
    }
    if text.is_empty() || selected.as_ref().is_some_and(|(r, _)| r.end > text.len()) {
        // An empty line still takes its row, and shows when it's selected.
        let at = text.len();
        text.push(' ');
        if selected.as_ref().is_some_and(|(r, _)| r.end > at) {
            style_piece(at..at + 1, Default::default());
        }
    }
    StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

/// A log: a process's output in the editor's font on the sunken surface,
/// drawing only the lines in view, staying at the end while it's there.
/// Dragging selects (copied with `y` or Ctrl/Cmd+C), and clicking a source
/// location (`src/main.rs:12:5`) opens it.
fn log_view(
    ctx: &Ctx,
    path: &str,
    model: u64,
    grow: bool,
    follow: bool,
    empty: &[Span],
) -> AnyElement {
    let chrome = ctx.chrome;
    let ui = ctx.host.ui;
    let well = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .p(px(6.))
        .bg(chrome.editor_bg)
        .text_color(chrome.editor_fg)
        .border_1()
        .border_color(chrome.border)
        .rounded(px(6.))
        .when(grow, |d| d.flex_1().min_h_0());
    let count = ctx.host.models.logs.get(&model).map_or(0, |m| m.len());
    {
        let mut state = ctx.state.borrow_mut();
        let clears = ctx.host.models.logs.get(&model).map(|m| m.clears);
        if state
            .log_sel
            .get(&model)
            .is_some_and(|s| Some(s.clears) != clears || count == 0)
        {
            state.log_sel.remove(&model);
        }
    }
    let Some(m) = ctx.host.models.logs.get(&model).filter(|_| count > 0) else {
        return well
            .text_color(chrome.muted)
            .child(styled(ctx.host, empty))
            .into_any_element();
    };
    let row_h = px((f32::from(ui.small) * 1.5).round());
    let (handle, dropped_before) = {
        let mut state = ctx.state.borrow_mut();
        state.logs_drawn.push(model);
        let entry = state
            .logs
            .entry(model)
            .or_insert_with(|| (gpui::UniformListScrollHandle::new(), m.dropped));
        let before = entry.1;
        entry.1 = m.dropped;
        (entry.0.clone(), before)
    };
    let at_end = handle.is_scrolled_to_end().unwrap_or(true);
    let selecting = ctx
        .state
        .borrow()
        .log_sel
        .get(&model)
        .is_some_and(|s| s.dragging);
    if follow && at_end && !selecting {
        handle.scroll_to_bottom();
    } else if m.dropped > dropped_before {
        // Lines went from the top: keep the ones in view still.
        let base = handle.0.borrow().base_handle.clone();
        let shift = row_h * (m.dropped - dropped_before) as f32;
        let mut offset = base.offset();
        offset.y = (offset.y + shift).min(px(0.));
        base.set_offset(offset);
    }
    let host = ctx.entity.clone();
    let state = ctx.state.clone();
    let dock = ctx.dock.clone();
    let list = gpui::uniform_list(
        SharedString::from(format!("{}:{path}:log", ctx.widget)),
        count,
        move |range: std::ops::Range<usize>, _, cx: &mut App| {
            let h = host.read(cx);
            let Some(m) = h.models.logs.get(&model) else {
                return Vec::new();
            };
            let (sel, hover, focused) = {
                let st = state.borrow();
                (st.log_sel.get(&model).copied(), st.log_hover, st.focused)
            };
            let sel_bg = if focused {
                h.chrome.selection_bg
            } else {
                h.chrome.selection_inactive_bg
            };
            range
                .filter_map(|ix| {
                    let line = m.line(ix)?;
                    let abs = m.dropped + ix as u64;
                    let text = line.text();
                    let links = gui_model::log::links(&text);
                    let hovered = hover
                        .filter(|&(mo, l, _)| mo == model && l == abs)
                        .and_then(|(_, _, i)| links.get(i))
                        .map(|l| l.range.clone());
                    let selected = sel
                        .and_then(|s| s.on_line(abs, text.len()))
                        .map(|r| (r, sel_bg));
                    let on_link = hovered.is_some();
                    let styled = log_line(h, line, selected, hovered);
                    Some(log_row(
                        styled,
                        (abs, m.clears),
                        model,
                        Rc::new(links),
                        text.len(),
                        on_link,
                        &host,
                        &state,
                        &dock,
                        row_h,
                    ))
                })
                .collect()
        },
    )
    .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained)
    .track_scroll(&handle)
    .w_full()
    .when_some(ctx.host.mono.clone(), |d, f| d.font(f))
    .text_size(ui.small);
    let list = if grow {
        list.flex_1().min_h_0()
    } else {
        list.h(row_h * count.min(12) as f32)
    };
    well.child(list).into_any_element()
}

/// A line of a log, with the mouse handling for selecting and links.
#[allow(clippy::too_many_arguments)]
fn log_row(
    text: StyledText,
    (abs, clears): (u64, u64),
    model: u64,
    links: Rc<Vec<gui_model::log::LogLink>>,
    len: usize,
    on_link: bool,
    host: &Entity<Host>,
    state: &Rc<RefCell<DockState>>,
    dock: &WeakEntity<DockView>,
    row_h: gpui::Pixels,
) -> AnyElement {
    let layout = text.layout().clone();
    let col_at = {
        let layout = layout.clone();
        move |p: gpui::Point<gpui::Pixels>| -> usize {
            let ix = match layout.index_for_position(p) {
                Ok(ix) | Err(ix) => ix,
            };
            // Past the end of the line: its end.
            if layout.bounds().size.width > px(0.) && p.x > layout.bounds().right() {
                return len;
            }
            ix.min(len)
        }
    };
    let link_at = {
        let layout = layout.clone();
        let links = links.clone();
        move |p: gpui::Point<gpui::Pixels>| -> Option<usize> {
            let ix = layout.index_for_position(p).ok()?;
            links.iter().position(|l| l.range.contains(&ix))
        }
    };
    let redraw = {
        let dock = dock.clone();
        move |cx: &mut App| {
            if let Some(dock) = dock.upgrade() {
                dock.update(cx, |_, cx| cx.notify());
            }
        }
    };
    let down = {
        let state = state.clone();
        let col_at = col_at.clone();
        let redraw = redraw.clone();
        move |e: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| {
            let col = col_at(e.position);
            {
                let mut st = state.borrow_mut();
                let sel = st
                    .log_sel
                    .entry(model)
                    .or_insert(LogSelection::at((abs, col), clears));
                if e.click_count >= 2 {
                    // A double click takes the line.
                    *sel = LogSelection {
                        anchor: (abs, 0),
                        head: (abs, len),
                        dragging: false,
                        moved: true,
                        clears,
                    };
                } else if e.modifiers.shift {
                    sel.head = (abs, col);
                    sel.dragging = true;
                    sel.moved = true;
                } else {
                    *sel = LogSelection::at((abs, col), clears);
                }
                // Selecting one log clears the others.
                st.log_sel.retain(|&m, _| m == model);
            }
            redraw(cx);
        }
    };
    let moved = {
        let state = state.clone();
        let redraw = redraw.clone();
        let link_at = link_at.clone();
        move |e: &gpui::MouseMoveEvent, _: &mut Window, cx: &mut App| {
            let mut changed = false;
            {
                let mut st = state.borrow_mut();
                if let Some(sel) = st.log_sel.get_mut(&model).filter(|s| s.dragging) {
                    if e.pressed_button == Some(gpui::MouseButton::Left) {
                        let head = (abs, col_at(e.position));
                        if sel.head != head {
                            sel.head = head;
                            sel.moved = true;
                            changed = true;
                        }
                    } else {
                        sel.dragging = false;
                    }
                }
                let hover = link_at(e.position).map(|i| (model, abs, i));
                if st.log_hover != hover {
                    st.log_hover = hover;
                    changed = true;
                }
            }
            if changed {
                redraw(cx);
            }
        }
    };
    let up = {
        let state = state.clone();
        let host = host.clone();
        let redraw = redraw.clone();
        move |e: &gpui::MouseUpEvent, _: &mut Window, cx: &mut App| {
            let clicked = {
                let mut st = state.borrow_mut();
                match st.log_sel.get_mut(&model) {
                    Some(sel) => {
                        let click = sel.dragging && !sel.moved;
                        sel.dragging = false;
                        click
                    }
                    None => false,
                }
            };
            if clicked
                && !e.modifiers.shift
                && let Some(link) = link_at(e.position).and_then(|i| links.get(i))
            {
                let mut args = vec![
                    ("path".into(), link.path.clone().into()),
                    ("line".into(), link.line.into()),
                ];
                if let Some(col) = link.col {
                    args.push(("col".into(), col.into()));
                }
                let args = Value::Map(args);
                host.update(cx, |h, cx| h.call("_link", vec![model.into(), args], cx));
            }
            redraw(cx);
        }
    };
    let left = {
        let state = state.clone();
        move |hovered: &bool, _: &mut Window, cx: &mut App| {
            if !hovered {
                let mut st = state.borrow_mut();
                if st.log_hover.is_some_and(|(m, l, _)| m == model && l == abs) {
                    st.log_hover = None;
                    drop(st);
                    redraw(cx);
                }
            }
        }
    };
    div()
        .id(SharedString::from(format!("log-{model}-{abs}")))
        .h(row_h)
        .min_w_full()
        .whitespace_nowrap()
        .map(|d| {
            if on_link {
                d.cursor_pointer()
            } else {
                d.cursor_text()
            }
        })
        .on_mouse_down(gpui::MouseButton::Left, down)
        .on_mouse_move(moved)
        .on_mouse_up(gpui::MouseButton::Left, up)
        .on_hover(left)
        .child(text)
        .into_any_element()
}

/// A small pulsing dot, for work in progress.
/// A bar that fills as work gets done: a 4px track in `badge_bg` with the
/// done part in the accent (like a busy row's spinner), or a moving
/// segment when how much is done isn't known. A label goes above it, with
/// the percent at the right.
fn progress(
    ctx: &Ctx,
    path: &str,
    value: Option<f32>,
    label: &[Span],
    hl: &Option<String>,
) -> AnyElement {
    let chrome = ctx.chrome;
    let ui = ctx.host.ui;
    let fill = token(&chrome, hl.as_deref())
        .or_else(|| ctx.host.style(hl.as_deref()).and_then(|s| s.fg).map(color))
        .unwrap_or(chrome.accent);
    let track = div()
        .relative()
        .h(px(4.))
        .w_full()
        .flex_none()
        .rounded_full()
        .bg(chrome.badge_bg)
        .overflow_hidden();
    let bar = match value {
        Some(v) => track.child(div().h_full().w(gpui::relative(v)).rounded_full().bg(fill)),
        None => track.child(
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(gpui::relative(0.3))
                .rounded_full()
                .bg(fill)
                // Capped always, not only in Low Power mode: a bar sliding
                // past doesn't need more than 30 fps, and it can run for a
                // long time.
                .with_animation(
                    SharedString::from(format!("{}:{path}:progress", ctx.widget)),
                    Animation::new(Duration::from_millis(1400))
                        .repeat()
                        .with_max_fps(crate::animation::CAPPED_FPS),
                    |d, t| d.left(gpui::relative(-0.3 + 1.3 * t)),
                ),
        ),
    };
    if label.is_empty() {
        return bar.into_any_element();
    }
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(styled(ctx.host, label)),
                )
                .when_some(value, |d, v| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(ui.small)
                            .text_color(chrome.muted)
                            .child(format!("{}%", (v * 100.).round() as i32)),
                    )
                }),
        )
        .child(bar)
        .into_any_element()
}

struct Checkbox<'a> {
    label: &'a [Span],
    desc: &'a [Span],
    checked: bool,
    on_change: Option<HandlerId>,
    disabled: bool,
    tooltip: Option<&'a str>,
    key: Option<&'a str>,
}

/// A checkbox: a 14px box and its label (and a quieter description under
/// it), all of it the click target. Checked is the selected look, like a
/// toggle button that's on, not the accent.
fn checkbox(ctx: &Ctx, path: &str, c: Checkbox) -> AnyElement {
    let chrome = ctx.chrome;
    let ui = ctx.host.ui;
    let line = (ui.text * 1.25).round();
    // The keyboard's on it (Normal mode): the selected row's look.
    let on_keyboard = keyboard_on(ctx, path);
    let mut b = div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1();
    b = if c.checked {
        b.bg(chrome.selection_bg)
            .border_color(if on_keyboard {
                chrome.selection_fg
            } else {
                chrome.selection_bg
            })
            .child(icon_sized(ctx.host, "check", px(12.), chrome.selection_fg))
    } else {
        b.bg(chrome.raised_bg).border_color(chrome.border_strong)
    };
    let mut row = div()
        .id(SharedString::from(format!("{}:{path}", ctx.widget)))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.))
        .px(px(4.))
        .py(px(3.))
        .rounded(crate::theme::RADIUS_ROW)
        .line_height(line)
        .when(on_keyboard, |d| {
            // The edge takes the padding's place, so the text stays put.
            d.px(px(3.))
                .py(px(2.))
                .bg(chrome.selection_bg)
                .text_color(chrome.selection_fg)
                .border_1()
                .border_color(chrome.accent_line)
                .relative()
                .child(note_stop_bounds(ctx))
        })
        .child(div().h(line).flex().items_center().flex_none().child(b))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(styled(ctx.host, c.label))
                .when(!c.desc.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(ui.small)
                            .text_color(chrome.muted)
                            .child(styled(ctx.host, c.desc)),
                    )
                }),
        );
    if c.tooltip.is_some() || c.key.is_some() {
        let text = c
            .tooltip
            .map(str::to_string)
            .unwrap_or_else(|| gui_model::protocol::spans_text(c.label));
        row = row.tooltip(tooltip_with_key(text, c.key, chrome));
    }
    if c.disabled {
        row = row.opacity(0.45);
    } else if let Some(handler) = c.on_change {
        let host = ctx.entity.clone();
        let next = !c.checked;
        row = row
            .cursor_pointer()
            .hover(move |s| s.bg(chrome.hover_bg))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                host.update(cx, |h, cx| h.fire(handler, Value::Boolean(next), cx));
            });
    }
    row.into_any_element()
}

/// The busy spinner: Lucide's `loader-circle`, turning. It turns in the
/// scene GPUI already has, so a spinner doesn't draw its view (or the
/// window: the editor's frame, the status bar) again on every frame.
pub fn spinner(size: gpui::Pixels, color: Hsla) -> AnyElement {
    gpui::svg()
        .path(crate::icons::path("loader-circle"))
        .flex_none()
        .size(size)
        .text_color(color)
        .with_timed_transformation(
            gpui::TimedTransformation::rotation(
                Duration::from_millis(900),
                gpui::Transformation::default(),
            )
            .with_max_fps(SCENE_ANIMATION_FPS),
        )
        .into_any_element()
}

/// The most frames a second the window draws while only spinners and
/// pulsing dots move.
pub const SCENE_ANIMATION_FPS: f32 = 30.;

/// A `size` dot that pulses, for something busy (a buffer tab), animated
/// in the scene like [`spinner`].
pub fn pulsing_dot(size: gpui::Pixels, color: Hsla) -> gpui::Svg {
    gpui::svg()
        .path(crate::icons::DOT)
        .flex_none()
        .size(size)
        .text_color(color)
        .with_timed_transformation(
            gpui::TimedTransformation::new(Duration::from_millis(900))
                .from(gpui::Transformation::alpha(1.))
                .to(gpui::Transformation::alpha(0.25))
                .alternate()
                .with_easing(gpui::Easing::EaseInOut)
                .with_max_fps(SCENE_ANIMATION_FPS),
        )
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

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::{key_label, menu_max_height, menu_step};

    #[test]
    fn menus_fit_the_taller_side_of_the_window() {
        // Opened near the top: the room below it.
        assert_eq!(menu_max_height(px(800.), px(40.)), px(752.));
        // Near the bottom: the room above it.
        assert_eq!(menu_max_height(px(800.), px(700.)), px(692.));
        assert_eq!(menu_max_height(px(4.), px(0.)), px(0.));
    }

    #[test]
    fn menu_keys_skip_separators_and_wrap() {
        // Inspect, separator, Paste, Select All.
        let stops = [true, false, true, true];
        assert_eq!(menu_step(&stops, None, true), Some(0));
        assert_eq!(menu_step(&stops, None, false), Some(3));
        assert_eq!(menu_step(&stops, Some(0), true), Some(2));
        assert_eq!(menu_step(&stops, Some(2), false), Some(0));
        assert_eq!(menu_step(&stops, Some(3), true), Some(0));
        assert_eq!(menu_step(&[false, false], None, true), None);
    }

    #[test]
    fn key_labels() {
        let ctrl = if cfg!(target_os = "macos") {
            "⌃"
        } else {
            "Ctrl+"
        };
        assert_eq!(key_label("s"), "s");
        assert_eq!(key_label("S"), "S");
        assert_eq!(key_label("<CR>"), "⏎");
        assert_eq!(key_label("gt"), "gt");
        assert_eq!(key_label("<C-r>"), format!("{ctrl}R"));
        assert_eq!(key_label("<C-w>l"), format!("{ctrl}W l"));
        assert_eq!(key_label("<C-->"), format!("{ctrl}-"));
        assert_eq!(key_label("<lt>"), "<");
        assert_eq!(key_label("<"), "<");
    }
}
