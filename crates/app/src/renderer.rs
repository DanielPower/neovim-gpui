//! Turns [`UiState`] into things GPUI can paint.
//!
//! Each frame we build a [`Frame`]: background rectangles and shaped text, laid out
//! in pixels relative to the editor's top-left corner. The editor view hands the
//! frame to a `canvas`, which offsets it by the canvas bounds and paints it.
//!
//! Text is shaped in runs of cells that share a highlight. Every glyph in a run is
//! forced onto the cell grid (`force_width`), so fallback fonts and ligature-less
//! glyphs can't drift out of their columns. Double-width characters get runs of
//! their own, two cells per glyph: neighbouring ones that are wide by nature
//! (see `is_wide_char`) share a run, while ones Neovim makes wide through
//! 'ambiwidth' or setcellwidths(), multi-code-point clusters and underlined or
//! struck-through text are shaped one character at a time. A merged wide run
//! whose glyphs don't land on their cells (a character no font covers shapes
//! to a narrow missing-glyph box) is redrawn one character at a time too.

use gpui::{
    App, BorderStyle, Bounds, ContentMask, Corners, Edges, Font, FontFallbacks, FontStyle,
    FontWeight, Hsla, PathBuilder, Pixels, Point, ShapedLine, SharedString, StrikethroughStyle,
    TextAlign, TextRun, TextSystem, UnderlineStyle, Window, fill, font, point, px, quad, rgb, size,
};
use nvim_ui::redraw::{CursorShape, HlAttrs, HlId};
use std::collections::HashMap;

use nvim_ui::redraw::GridId;
use nvim_ui::scroll::Drawn;
use nvim_ui::ui::{Cell, GLOBAL_GRID, Grid, Placement, UiState};

use crate::theme::{Chrome, UiMetrics};

mod blend;
mod boxdraw;
mod chrome;
mod floats;
mod hover;
mod strips;
pub use chrome::{
    HistoryRange, MessageRows, corner_bottom, notices_bottom, tab_names, tabline_height,
};
pub use hover::{Fonts, GridBox, box_at, grid_boxes, hover_metrics};
pub use strips::Strips;

/// Font family and size, from Neovim's `guifont` option or our defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct FontSettings {
    /// Preferred family first, then fallbacks.
    pub families: Vec<String>,
    pub size: Pixels,
    /// `:b` and `:i` in `guifont`: the whole editor in bold or italic.
    pub bold: bool,
    pub italic: bool,
}

const DEFAULT_FONT_SIZE: f32 = 14.0;

impl FontSettings {
    /// Parse `guifont`, e.g. `JetBrains Mono,Symbols Nerd Font:h13`. Underscores
    /// stand for spaces, as in other Neovim GUIs. Supports `:h` (size), `:b`
    /// (bold) and `:i` (italic); other options are ignored.
    pub fn from_guifont(guifont: &str) -> Option<Self> {
        let guifont = guifont.trim();
        if guifont.is_empty() || guifont == "*" {
            return None;
        }
        let mut parts = guifont.split(':');
        let families: Vec<String> = parts
            .next()?
            .split(',')
            .map(|f| f.trim().replace('_', " "))
            .filter(|f| !f.is_empty())
            .collect();
        let mut size = DEFAULT_FONT_SIZE;
        let (mut bold, mut italic) = (false, false);
        for opt in parts {
            match opt {
                "b" => bold = true,
                "i" => italic = true,
                _ => {
                    if let Some(h) = opt.strip_prefix('h')
                        && let Ok(h) = h.parse::<f32>()
                        && h > 0.0
                    {
                        size = h;
                    }
                }
            }
        }
        Some(FontSettings {
            families,
            size: px(size),
            bold,
            italic,
        })
    }

    /// Match each family against what's installed, ignoring case and spacing
    /// (`JetBrainsMono Nerd Font` and `JetBrainsMono  nerd font` are the same
    /// font to a user), and drop the ones that aren't. Neovim's default `guifont`
    /// lists several candidates, and GPUI won't fall back from a missing primary
    /// family. Returns what's left (`None` if nothing is), and the families
    /// the user should hear about: the ones missing ahead of the font that's
    /// used, or all of them if none is installed. The list is a list of
    /// candidates, so the ones after the font in use don't matter, and
    /// generic names (`monospace`) never name an installed font.
    pub fn split_installed(mut self, installed: &[String]) -> (Option<Self>, Vec<String>) {
        let mut missing = Vec::new();
        let mut families = Vec::new();
        for f in &self.families {
            match find_installed(f, installed) {
                Some(found) => families.push(found),
                None if families.is_empty() && !is_generic_family(f) => missing.push(f.clone()),
                None => {}
            }
        }
        self.families = families;
        ((!self.families.is_empty()).then_some(self), missing)
    }

    /// Whether `guifont` is Neovim's own default, which lists fonts for
    /// every machine: no one chose those, so none of them missing is news.
    pub fn is_neovim_default(guifont: &str) -> bool {
        const DEFAULTS: [&str; 4] = [
            "DejaVu Sans Mono,Courier New,monospace",
            "SF Mono,Menlo,Monaco,Courier New,monospace",
            "Source Code Pro,DejaVu Sans Mono,Courier New,monospace",
            "Cascadia Code,Cascadia Mono,Consolas,Courier New,monospace",
        ];
        DEFAULTS.contains(&guifont.trim())
    }

    /// Append installed symbol fonts as fallbacks, so Powerline separators and
    /// Nerd Font icons render even when the main font lacks them.
    ///
    /// Terminals search every installed font for a missing glyph. The platform
    /// text systems GPUI uses only search their own cascade lists (on macOS,
    /// CoreText's system fonts), which never include a user-installed Nerd Font,
    /// so we name the likely candidates explicitly. The default cascade still
    /// applies after these.
    pub fn with_symbol_fallbacks(mut self, installed: &[String]) -> Self {
        for family in symbol_fallbacks(installed) {
            if !self.families.contains(&family) {
                self.families.push(family);
            }
        }
        self
    }

    /// The platform's usual monospace fonts, filtered to what's installed.
    pub fn platform_default(installed: &[String]) -> Self {
        let candidates: &[&str] = if cfg!(target_os = "macos") {
            &["SF Mono", "Menlo", "Monaco"]
        } else if cfg!(target_os = "windows") {
            &["Cascadia Mono", "Consolas"]
        } else {
            &[
                "DejaVu Sans Mono",
                "Liberation Mono",
                "Noto Sans Mono",
                "Ubuntu Mono",
                "FreeMono",
            ]
        };
        let families: Vec<String> = candidates
            .iter()
            .filter_map(|c| find_installed(c, installed))
            .collect();
        let families = if families.is_empty() {
            vec![candidates[0].to_string()]
        } else {
            families
        };
        FontSettings {
            families,
            size: px(DEFAULT_FONT_SIZE),
            bold: false,
            italic: false,
        }
    }

    fn font(&self) -> Font {
        let mut f = font(self.families[0].clone());
        if self.bold {
            f.weight = FontWeight::BOLD;
        }
        if self.italic {
            f.style = FontStyle::Italic;
        }
        if self.families.len() > 1 {
            f.fallbacks = Some(FontFallbacks::from_fonts(self.families[1..].to_vec()));
        }
        f
    }
}

/// CSS-style generic families, which fontconfig resolves but which never
/// appear in the installed list.
fn is_generic_family(name: &str) -> bool {
    matches!(
        normalize_family(name).as_str(),
        "monospace" | "sans-serif" | "serif" | "system-ui" | "ui-monospace"
    )
}

fn normalize_family(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The installed family `name` refers to, spelled as the system spells it.
fn find_installed(name: &str, installed: &[String]) -> Option<String> {
    let wanted = normalize_family(name);
    installed
        .iter()
        .find(|f| normalize_family(f) == wanted)
        .cloned()
}

/// Installed fonts likely to hold Powerline and Nerd Font glyphs, best first:
/// the symbols-only Nerd Font, then any patched Nerd Font (the "Mono" variants
/// keep icons to one cell), then the original Powerline-patched fonts.
fn symbol_fallbacks(installed: &[String]) -> Vec<String> {
    let mut names: Vec<&String> = installed.iter().collect();
    names.sort();
    let mut out = Vec::new();
    // Add the first installed family matching `pred`; true if one was added.
    let mut take = |pred: &dyn Fn(&str) -> bool| {
        let found = names
            .iter()
            .find(|name| pred(&normalize_family(name)) && !out.contains(**name));
        if let Some(name) = found {
            out.push((*name).clone());
        }
        found.is_some()
    };
    take(&|n| n == "symbolsnerdfontmono");
    take(&|n| n == "symbolsnerdfont");
    // One patched font is enough; prefer its Mono variant.
    if !take(&|n| n.contains("nerdfontmono") || n.ends_with("nfm")) {
        take(&|n| n.contains("nerdfont") || n.ends_with("nf"));
    }
    take(&|n| n.contains("forpowerline"));
    out
}

/// Rough East Asian Wide check: characters whose glyphs are wide by nature.
///
/// Used for IME preedit text, which hasn't been through Neovim's own width
/// calculation yet, and to decide which wide cells may share a run (see
/// `mergeable_wide`). For the latter it must accept only characters whose
/// glyphs are wider than one cell: GPUI's force width takes a glyph less than
/// `force_width / 2` (one cell, at two cells per glyph) past the previous one
/// as a combining mark and leaves it in place, so a narrower glyph in a
/// merged run would be drawn at the wrong column.
fn is_wide_char(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD)
}

/// Codepoints Nerd Fonts and Powerline put their icons at: the Private Use Areas.
///
/// These have no standard meaning, so the main font or a system fallback may
/// well have *something* there (a logo, a legacy symbol), and normal font
/// fallback never reaches the Nerd Font. We shape them with the icon font
/// directly, as terminals do with their symbol maps.
pub fn is_icon_char(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFD)
}

fn is_nerd_family(name: &str) -> bool {
    let n = normalize_family(name);
    n.contains("nerdfont") || n.ends_with("nf") || n.ends_with("nfm") || n.contains("powerline")
}

/// The icon font that ships with the app: Nerd Fonts' symbols, with an empty
/// `m` added so GPUI will load it (see `scripts/build-icon-font.py`).
pub const BUNDLED_ICON_FAMILY: &str = "Neovim GPUI Symbols";
pub const BUNDLED_ICON_FONT: &[u8] =
    include_bytes!("../assets/fonts/NeovimGPUISymbols-Regular.ttf");

/// The font to draw icons with: the first Nerd/Powerline family in the font chain
/// that the platform can load as a primary font, so icons match a Nerd Font the
/// user chose; otherwise the bundled one. (GPUI refuses fonts without an `m`,
/// which rules out an installed symbols-only Nerd Font.)
fn pick_icon_font(settings: &FontSettings, text_system: &TextSystem) -> Option<Font> {
    settings
        .families
        .iter()
        .filter(|f| is_nerd_family(f))
        .map(String::as_str)
        .chain([BUNDLED_ICON_FAMILY])
        .map(|f| font(f.to_string()))
        .find(|f| {
            let id = text_system.resolve_font(f);
            text_system
                .get_font_for_id(id)
                .is_some_and(|loaded| loaded.family == f.family)
        })
}

/// Log, once per codepoint, which font an icon ended up drawn with. Font
/// fallback problems are otherwise invisible from the outside.
fn log_icon_font(text: &str, line: &ShapedLine, window: &Window) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashSet<char>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    for run in &line.runs {
        for glyph in &run.glyphs {
            let Some(ch) = text[glyph.index..].chars().next() else {
                continue;
            };
            if !is_icon_char(ch) || !seen.lock().unwrap().insert(ch) {
                continue;
            }
            let family = window
                .text_system()
                .get_font_for_id(run.font_id)
                .map(|f| f.family.to_string())
                .unwrap_or_else(|| "a system fallback font".into());
            log::debug!(
                "U+{:04X} drawn with {family} (glyph {})",
                ch as u32,
                glyph.id.0
            );
        }
    }
}

/// How many cells of `cell` fit in `area`, at least one each way.
pub fn cells_in(area: gpui::Size<Pixels>, cell: gpui::Size<Pixels>) -> (u64, u64) {
    let cols = (area.width / cell.width).floor().max(1.0) as u64;
    let rows = (area.height / cell.height).floor().max(1.0) as u64;
    (cols, rows)
}

/// Font and cell size for the current settings.
#[derive(Debug, Clone)]
pub struct Metrics {
    pub settings: FontSettings,
    pub linespace: i64,
    pub font: Font,
    /// Font for Nerd Font / Powerline icons (Private Use Area codepoints), if a
    /// usable one is installed. See [`is_icon_char`].
    pub icon_font: Option<Font>,
    pub cell_width: Pixels,
    pub cell_height: Pixels,
}

impl Metrics {
    /// `linespace` is Neovim's extra pixels between rows. The text system
    /// is a window's or, before the window opens, the app's.
    pub fn new(settings: FontSettings, linespace: i64, text_system: &TextSystem) -> Self {
        let font = settings.font();
        let font_id = text_system.resolve_font(&font);
        let size = settings.size;
        let cell_width = text_system
            .advance(font_id, size, 'm')
            .map(|s| s.width)
            .unwrap_or(size * 0.6);
        let natural = text_system.ascent(font_id, size) + text_system.descent(font_id, size).abs();
        let cell_height = (natural + px(linespace as f32)).max(px(1.0));
        let icon_font = pick_icon_font(&settings, text_system);
        match &icon_font {
            Some(f) => log::info!("icon font: {}", f.family),
            None => {
                log::warn!("icon font: none could be loaded, icons use the main font's fallbacks")
            }
        }
        Metrics {
            settings,
            linespace,
            font,
            icon_font,
            // Whole pixels keep cell edges crisp and backgrounds seamless.
            cell_width: cell_width.round().max(px(1.0)),
            cell_height: cell_height.ceil(),
        }
    }

    /// How many cells fit in `bounds`.
    pub fn grid_size(&self, bounds: gpui::Size<Pixels>) -> (u64, u64) {
        cells_in(bounds, self.cell_size())
    }

    /// One cell's width and height.
    pub fn cell_size(&self) -> gpui::Size<Pixels> {
        gpui::size(self.cell_width, self.cell_height)
    }

    pub(crate) fn cell_origin(&self, row: f64, col: f64) -> Point<Pixels> {
        point(self.cell_width * col as f32, self.cell_height * row as f32)
    }
}

/// What a click in the tabline does. Tabs are numbered from 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabHit {
    Select(usize),
    Close(usize),
    New,
}

/// Everything to paint for one frame, relative to the editor's origin.
///
/// Items paint in order, so a float's background covers the text of the window
/// beneath it.
pub struct Frame {
    pub background: Hsla,
    items: Vec<Item>,
    line_height: Pixels,
    /// Clickable parts of the tabline, first match wins.
    pub tab_hits: Vec<(Bounds<Pixels>, TabHit)>,
    /// Message panels, for clicking them away: bounds and message serial
    /// (`None` for the hit-enter hint on its own).
    pub message_hits: Vec<(Bounds<Pixels>, Option<u64>)>,
    /// Where text input is going: the grid cursor or the command line cursor.
    /// The IME candidate window is placed here.
    pub ime_cursor: Option<Bounds<Pixels>>,
    /// Where the completion menu was drawn, in the global grid's cells, for
    /// `nvim_ui_pum_set_bounds`.
    pub pum_bounds: Option<nvim_ui::PumBounds>,
    /// Where each grid was drawn, bottom to top, for mouse hits.
    pub grid_boxes: Vec<GridBox>,
    /// Where the floating layer starts in `items`: floats and their cards,
    /// messages, the command line, the popup menu and the cursor. The
    /// editor paints what's below it, the buffer tab strips go on top, and
    /// this layer over them (see [`Frame::paint_above`]).
    above: usize,
    /// The parts of the tab strips the floating layer covers, where the
    /// strips mustn't take the mouse.
    pub strip_covers: Vec<Bounds<Pixels>>,
    /// The command-line palette is at the bottom of the editor; the next
    /// frame keeps it there unless it must move (see `Layout::cmdline_below`).
    pub cmdline_below: bool,
    /// Where Neovim placed its mouse menu (`UiState::mouse_menu`), relative
    /// to the editor's origin. Its grid isn't drawn: the editor shows the
    /// GUI's own menu here instead.
    pub mouse_menu_at: Option<Point<Pixels>>,
    /// The top of the statusline under the windows, relative to the
    /// editor's origin, or `None` without one: the plugins' notifications
    /// stay above it (see [`corner_bottom`]).
    pub statusline_top: Option<Pixels>,
    /// Where the message line is drawn (see [`Builder::message_line`]),
    /// `None` when it isn't: Neovim's toasts and the plugins'
    /// notifications stack above it where they would cover it.
    pub message_line: Option<Bounds<Pixels>>,
}

enum Item {
    Rect(Bounds<Pixels>, Hsla),
    /// A rounded, bordered panel, with a drop shadow when it's raised.
    Panel {
        bounds: Bounds<Pixels>,
        background: Hsla,
        border: Hsla,
        radius: Pixels,
        shadow: Option<Hsla>,
    },
    /// A filled rounded rectangle.
    Rounded(Bounds<Pixels>, Pixels, Hsla),
    Text(Point<Pixels>, Box<ShapedLine>),
    /// Grid text with its own line height (a hover float's smaller cells).
    CellText(Point<Pixels>, Box<ShapedLine>, Pixels),
    /// A line under a run of cells, as wide as the cells (see
    /// [`decorations`]).
    Underline(Point<Pixels>, Pixels, UnderlineStyle),
    /// A line through a run of cells, as wide as the cells.
    Strikethrough(Point<Pixels>, Pixels, StrikethroughStyle),
    /// A filled shape with fully rounded ends.
    Pill(Bounds<Pixels>, Hsla),
    /// Items painted only inside `bounds`.
    Clip(Bounds<Pixels>, Vec<Item>),
    /// A shape, in frame coordinates (see [`boxdraw`]).
    Path(Shape, Hsla),
    /// A bundled icon (see [`crate::icons`]).
    Icon(Bounds<Pixels>, &'static str, Hsla),
}

impl Item {
    /// Text and the lines under and through it, drawn over the
    /// backgrounds they sit on.
    fn is_text_layer(&self) -> bool {
        match self {
            Item::Text(..) | Item::CellText(..) | Item::Underline(..) | Item::Strikethrough(..) => {
                true
            }
            Item::Rect(..)
            | Item::Panel { .. }
            | Item::Rounded(..)
            | Item::Pill(..)
            | Item::Clip(..)
            | Item::Path(..)
            | Item::Icon(..) => false,
        }
    }
}

/// A path, kept as the steps that build it so a frame can be painted
/// again (a [`PathBuilder`] is used up by building it).
#[derive(Clone, Debug)]
pub(super) struct Shape {
    stroke: Option<Pixels>,
    steps: Vec<Step>,
}

#[derive(Clone, Debug)]
enum Step {
    Move(Point<Pixels>),
    Line(Point<Pixels>),
    Arc(Point<Pixels>, Pixels, bool, bool, Point<Pixels>),
    Polygon(Vec<Point<Pixels>>, bool),
}

impl Shape {
    pub(super) fn stroke(width: Pixels) -> Self {
        Shape {
            stroke: Some(width),
            steps: Vec::new(),
        }
    }

    pub(super) fn fill() -> Self {
        Shape {
            stroke: None,
            steps: Vec::new(),
        }
    }

    pub(super) fn move_to(&mut self, to: Point<Pixels>) {
        self.steps.push(Step::Move(to));
    }

    pub(super) fn line_to(&mut self, to: Point<Pixels>) {
        self.steps.push(Step::Line(to));
    }

    pub(super) fn arc_to(
        &mut self,
        radii: Point<Pixels>,
        rotation: Pixels,
        large: bool,
        sweep: bool,
        to: Point<Pixels>,
    ) {
        self.steps
            .push(Step::Arc(radii, rotation, large, sweep, to));
    }

    pub(super) fn add_polygon(&mut self, points: &[Point<Pixels>], closed: bool) {
        self.steps.push(Step::Polygon(points.to_vec(), closed));
    }

    fn build(&self, origin: Point<Pixels>) -> PathBuilder {
        let mut path = match self.stroke {
            Some(w) => PathBuilder::stroke(w),
            None => PathBuilder::fill(),
        };
        for step in &self.steps {
            match step {
                Step::Move(p) => path.move_to(*p + origin),
                Step::Line(p) => path.line_to(*p + origin),
                Step::Arc(radii, rot, large, sweep, to) => {
                    path.arc_to(*radii, *rot, *large, *sweep, *to + origin)
                }
                Step::Polygon(points, closed) => {
                    let points: Vec<_> = points.iter().map(|p| *p + origin).collect();
                    path.add_polygon(&points, *closed)
                }
            }
        }
        path
    }
}

impl Frame {
    /// Paint the frame; it can be painted again (see `Editor`'s held
    /// frames).
    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        paint_items(&self.items, origin, self.line_height, window, cx);
    }

    /// Paint the windows (and the tabline): everything below the tab
    /// strips.
    pub fn paint_below(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let above = self.above.min(self.items.len());
        paint_items(&self.items[..above], origin, self.line_height, window, cx);
    }

    /// Paint the floating layer, which goes over the tab strips as it goes
    /// over the windows.
    pub fn paint_above(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let above = self.above.min(self.items.len());
        paint_items(&self.items[above..], origin, self.line_height, window, cx);
    }

    /// Where the floating layer covers the strips at `strips` (bounds
    /// relative to the frame's origin).
    fn covering(&self, strips: &[Bounds<Pixels>]) -> Vec<Bounds<Pixels>> {
        let mut covers: Vec<Bounds<Pixels>> = Vec::new();
        if strips.is_empty() {
            return covers;
        }
        for item in &self.items[self.above.min(self.items.len())..] {
            let bounds = match item {
                // A picker's dimming of what's behind it doesn't hide the
                // strips; they still work.
                Item::Rect(_, c) if c.a < 0.5 => continue,
                // Text alone (an emoji cluster's), clipped only at its sides.
                Item::Clip(_, items) if items.iter().all(Item::is_text_layer) => {
                    continue;
                }
                Item::Rect(b, _)
                | Item::Rounded(b, _, _)
                | Item::Pill(b, _)
                | Item::Clip(b, _)
                | Item::Icon(b, _, _) => *b,
                Item::Panel { bounds, .. } => *bounds,
                // Inside the backgrounds above.
                Item::Path(..) => continue,
                item => {
                    debug_assert!(item.is_text_layer());
                    continue;
                }
            };
            for strip in strips {
                let cover = bounds.intersect(strip);
                if cover.size.width <= px(0.) || cover.size.height <= px(0.) {
                    continue;
                }
                let inside = |c: &Bounds<Pixels>| {
                    c.contains(&cover.origin)
                        && c.contains(&(cover.bottom_right() - point(px(0.01), px(0.01))))
                };
                if !covers.iter().any(inside) {
                    covers.push(cover);
                }
            }
        }
        covers
    }

    fn rect(&mut self, bounds: Bounds<Pixels>, color: Hsla) {
        self.items.push(Item::Rect(bounds, color));
    }
}

fn paint_items(
    items: &[Item],
    origin: Point<Pixels>,
    line_height: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    for item in items {
        match item {
            Item::Rect(bounds, color) => window.paint_quad(fill(*bounds + origin, *color)),
            Item::Panel {
                bounds,
                background,
                border,
                radius,
                shadow,
            } => {
                if let Some(shadow) = *shadow {
                    window.paint_drop_shadows(
                        *bounds + origin,
                        Corners::all(*radius),
                        &[gpui::BoxShadow {
                            color: shadow,
                            offset: point(px(0.), px(8.)),
                            blur_radius: px(24.),
                            spread_radius: px(-4.),
                            inset: false,
                        }],
                    );
                }
                window.paint_quad(quad(
                    *bounds + origin,
                    Corners::all(*radius),
                    *background,
                    Edges::all(px(1.)),
                    *border,
                    BorderStyle::Solid,
                ))
            }
            Item::Rounded(bounds, radius, color) => {
                window.paint_quad(fill(*bounds + origin, *color).corner_radii(*radius))
            }
            Item::Icon(bounds, name, color) => {
                if let Err(err) = window.paint_svg(
                    *bounds + origin,
                    crate::icons::path(name),
                    crate::icons::get(name),
                    gpui::TransformationMatrix::unit(),
                    *color,
                    cx,
                ) {
                    log::warn!("icon {name}: {err:#}");
                }
            }
            Item::Pill(bounds, color) => {
                let radius = bounds.size.width.min(bounds.size.height) / 2.;
                window.paint_quad(fill(*bounds + origin, *color).corner_radii(radius))
            }
            Item::Clip(bounds, items) => {
                let mask = ContentMask {
                    bounds: *bounds + origin,
                };
                window.with_content_mask(Some(mask), |window| {
                    paint_items(items, origin, line_height, window, cx)
                });
            }
            Item::Path(shape, color) => match shape.build(origin).build() {
                Ok(path) => window.paint_path(path, *color),
                Err(err) => log::warn!("failed to build a path: {err}"),
            },
            Item::CellText(pos, line, line_height) => {
                if let Err(err) = line.paint(
                    origin + *pos,
                    *line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("failed to paint text: {err}");
                }
            }
            Item::Underline(pos, width, style) => {
                window.paint_underline(origin + *pos, *width, style);
            }
            Item::Strikethrough(pos, width, style) => {
                window.paint_strikethrough(origin + *pos, *width, style);
            }
            Item::Text(pos, line) => {
                if let Err(err) = line.paint(
                    origin + *pos,
                    line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                ) {
                    log::warn!("failed to paint text: {err}");
                }
            }
        }
    }
}

/// A mid-scroll row's prefix and text without the border cells at each
/// end (when `inset`), and the column the prefix then starts at.
fn inset_parts<'r>(
    row: &'r nvim_ui::scroll::DrawnRow<'_>,
    inset: bool,
) -> (&'r [Cell], &'r [Cell], f32) {
    let (mut prefix, mut text, mut lead) = (row.prefix, &row.text[..], 0.);
    if inset {
        if !prefix.is_empty() {
            prefix = &prefix[1..];
            lead = 1.;
        } else if !text.is_empty() {
            text = &text[1..];
        }
        text = &text[..text.len().saturating_sub(1)];
    }
    (prefix, text, lead)
}

/// Whether a global-grid cell is under one of `windows` (see
/// `Builder::window_cells`).
fn covers(windows: &[(u64, u64, u64, u64)], r: u64, c: u64) -> bool {
    windows
        .iter()
        .any(|&(row, col, w, h)| r >= row && r < row + h && c >= col && c < col + w)
}

fn is_box_cell(cell: &Cell) -> bool {
    let mut chars = cell.text.chars();
    chars.next().is_some_and(boxdraw::is_drawn) && chars.next().is_none()
}

fn color(c: u32) -> Hsla {
    rgb(c).into()
}

struct Builder<'a> {
    ui: &'a UiState,
    /// The font metrics of what's being drawn: the editor's, or a hover
    /// float's while drawing one.
    m: &'a Metrics,
    /// Where each grid is, bottom to top.
    boxes: Vec<GridBox>,
    /// Room made for the buffer tab strips.
    strips: Strips,
    window: &'a Window,
    /// Design tokens, the UI font and sizes, for the parts we draw
    /// ourselves (command line, completion menu, messages, tabline).
    chrome: Chrome,
    ui_font: Font,
    uim: UiMetrics,
    frame: Frame,
    /// Top-left of the grid area (below the tabline).
    offset: Point<Pixels>,
    /// Size of the grid area, in cells.
    cols: usize,
    rows: usize,
    /// Width of the whole window, for bars that span it.
    full_width: Pixels,
    /// See [`Layout::messages_inset`].
    messages_inset: Pixels,
    /// See [`Layout::message_rows`].
    message_rows: MessageRows,
    /// See [`Layout::message_line`].
    message_line: crate::status::MessageLine,
    /// While drawing a blended float (see [`blend`]): its place in `boxes`,
    /// above the grids it's mixed with.
    blend_below: Option<usize>,
}

/// How the editor is laid out this frame.
pub struct Layout {
    /// Height of the tabline, or zero when it's hidden.
    pub tabline_height: Pixels,
    /// Size of the grid area in pixels.
    pub area: gpui::Size<Pixels>,
    /// Where the mouse is, for hover effects.
    pub mouse: Option<Point<Pixels>>,
    /// Whether the window has keyboard focus; the cursor is hollow without.
    pub focused: bool,
    /// False during the off phase of a blinking cursor.
    pub cursor_on: bool,
    /// Opacity of each window's scrollbar; windows not listed have none showing.
    pub scrollbars: HashMap<GridId, f32>,
    /// The UI font and sizes, for the command line, menus and messages.
    pub ui_font: Font,
    pub ui_metrics: UiMetrics,
    /// Draw floats as cards (`floats = false` turns it off).
    pub float_frames: bool,
    /// Room for the buffer tab strips above the windows.
    pub strips: Strips,
    /// Room the plugins' notifications take at the bottom right, above
    /// which Neovim's messages stack.
    pub messages_inset: Pixels,
    /// Whether the last frame put the command-line palette at the bottom of
    /// the editor, where it stays while it doesn't cover the cursor.
    pub cmdline_below: bool,
    /// The toasts' and `:messages` layouts from the last frame (kept by the
    /// editor).
    pub message_rows: MessageRows,
    /// The mode, pending keys and search count the layout has no status
    /// item for, shown at the bottom left (see [`crate::status::message_line`]).
    pub message_line: crate::status::MessageLine,
}

/// Build the frame for the current UI state.
///
/// `preedit` is uncommitted IME text, drawn over the cursor until the input
/// method commits it.
pub fn build_frame(
    ui: &UiState,
    fonts: &Fonts,
    layout: &Layout,
    preedit: Option<&str>,
    window: &Window,
) -> Frame {
    let metrics = fonts.main;
    let (cols, rows) = metrics.grid_size(layout.area);
    let offset = point(px(0.), layout.tabline_height);
    let mut boxes = grid_boxes(ui, fonts, offset, layout.area, &layout.strips);
    // The mouse menu's grid is left out: neither drawn nor hit.
    let mouse_menu_at = ui.mouse_menu_grid().and_then(|grid| {
        let at = boxes.iter().position(|b| b.grid == grid)?;
        Some(boxes.remove(at).origin)
    });
    let mut b = Builder {
        ui,
        m: metrics,
        boxes,
        strips: layout.strips,
        window,
        chrome: Chrome::from_ui(ui),
        ui_font: layout.ui_font.clone(),
        uim: layout.ui_metrics,
        frame: Frame {
            background: color(ui.default_colors.bg),
            items: Vec::new(),
            line_height: metrics.cell_height,
            tab_hits: Vec::new(),
            message_hits: Vec::new(),
            ime_cursor: None,
            pum_bounds: None,
            grid_boxes: Vec::new(),
            above: 0,
            strip_covers: Vec::new(),
            cmdline_below: false,
            mouse_menu_at,
            statusline_top: None,
            message_line: None,
        },
        offset,
        cols: cols as usize,
        rows: rows as usize,
        full_width: layout.area.width,
        messages_inset: layout.messages_inset,
        message_rows: layout.message_rows.clone(),
        message_line: layout.message_line.clone(),
        blend_below: None,
    };
    if layout.tabline_height > px(0.) {
        b.tabline(layout.tabline_height, layout.mouse);
    }
    let cell = size(metrics.cell_width, metrics.cell_height);
    let frames = if layout.float_frames {
        let list = floats::floats(ui, &b.boxes);
        floats::plan(&list, cell, ui.cursor.as_ref().map(|c| c.grid))
    } else {
        floats::Frames::default()
    };
    let mut drawn_cards = vec![false; frames.cards.len()];
    let mut above = None;
    for (index, gb) in b.boxes.clone().into_iter().enumerate() {
        let grid_id = gb.grid;
        let grid = &ui.grids[&grid_id];
        b.blend_below = gb.blended.then_some(index);
        let origin = gb.origin;
        // Windows come first; the rest float over them and the strips.
        if above.is_none()
            && grid_id != GLOBAL_GRID
            && !matches!(ui.placements.get(&grid_id), Some(Placement::Window { .. }))
        {
            above = Some(b.frame.items.len());
        }
        if let Some(&card) = frames.card_of.get(&grid_id)
            && !drawn_cards[card]
        {
            drawn_cards[card] = true;
            b.card(&frames.cards[card]);
        }
        // A hover float's text in its own, smaller font.
        b.m = fonts.for_scale(gb.scale);
        match frames.rings.get(&grid_id) {
            Some(ring) if ring.blank => {}
            Some(_) => b.grid_framed(grid_id, grid, origin, true),
            None => b.grid(grid_id, grid, origin),
        }
        if grid_id == GLOBAL_GRID {
            b.strip_bands();
        }
        if !frames.rings.get(&grid_id).is_some_and(|r| r.blank)
            && let Some(&alpha) = layout.scrollbars.get(&grid_id)
        {
            b.scrollbar(grid_id, grid, origin, alpha);
        }
        b.m = metrics;
        b.blend_below = None;
    }
    b.frame.above = above.unwrap_or(b.frame.items.len());
    // Only what this frame lays out stays cached.
    b.message_rows.begin();
    b.message_line();
    b.frame.statusline_top = b.bottom_statusline();
    b.messages();
    let cmdline_anchor = b.cmdline(layout.cmdline_below);
    b.popupmenu(cmdline_anchor);
    b.message_history();

    let cursor = b.cursor_box();
    if cmdline_anchor.is_none() {
        b.frame.ime_cursor =
            cursor.map(|(gb, origin)| Bounds::new(origin, size(gb.cell_width, gb.cell_height)));
    }
    match preedit {
        Some(text) if !text.is_empty() => {
            // In the cursor's grid's font.
            b.m = fonts.for_scale(cursor.and_then(|(gb, _)| gb.scale));
            b.preedit(text);
            b.m = metrics;
        }
        _ if !ui.busy && cmdline_anchor.is_none() && (layout.cursor_on || !layout.focused) => {
            if let Some((gb, origin)) = cursor {
                b.m = fonts.for_scale(gb.scale);
                b.cursor_at(origin, layout.focused);
                b.m = metrics;
            }
        }
        _ => {}
    }
    b.frame.strip_covers = b.frame.covering(&b.strip_rects());
    b.frame.grid_boxes = std::mem::take(&mut b.boxes);
    b.frame
}

/// Build the frame for one external window's grid, shown in a dock: the
/// grid at the frame's origin, and the cursor when it's in this window.
pub fn build_grid_frame(
    ui: &UiState,
    metrics: &Metrics,
    grid_id: GridId,
    layout: &Layout,
    window: &Window,
) -> Option<Frame> {
    let grid = ui.grids.get(&grid_id)?;
    let mut b = Builder {
        ui,
        m: metrics,
        boxes: Vec::new(),
        strips: Strips::none(),
        window,
        chrome: Chrome::from_ui(ui),
        ui_font: layout.ui_font.clone(),
        uim: layout.ui_metrics,
        frame: Frame {
            background: color(ui.default_colors.bg),
            items: Vec::new(),
            line_height: metrics.cell_height,
            tab_hits: Vec::new(),
            message_hits: Vec::new(),
            ime_cursor: None,
            pum_bounds: None,
            grid_boxes: Vec::new(),
            above: 0,
            strip_covers: Vec::new(),
            cmdline_below: false,
            mouse_menu_at: None,
            statusline_top: None,
            message_line: None,
        },
        offset: point(px(0.), px(0.)),
        cols: grid.width,
        rows: grid.height,
        full_width: layout.area.width,
        messages_inset: layout.messages_inset,
        message_rows: layout.message_rows.clone(),
        message_line: layout.message_line.clone(),
        blend_below: None,
    };
    let origin = point(px(0.), px(0.));
    b.grid(grid_id, grid, origin);
    if let Some(&alpha) = layout.scrollbars.get(&grid_id) {
        b.scrollbar(grid_id, grid, origin, alpha);
    }
    if let Some(pos) = ui.cursor_in_external(grid_id) {
        b.frame.ime_cursor = Some(Bounds::new(
            b.at(pos.0, pos.1),
            size(metrics.cell_width, metrics.cell_height),
        ));
        if !ui.busy && ui.active_cmdline().is_none() && (layout.cursor_on || !layout.focused) {
            let origin = b.at(pos.0, pos.1);
            b.cursor_at(origin, layout.focused);
        }
    }
    Some(b.frame)
}

impl Builder<'_> {
    /// Pixel position of a global-grid cell.
    fn at(&self, row: f64, col: f64) -> Point<Pixels> {
        self.offset + self.m.cell_origin(row, col)
    }

    fn grid(&mut self, grid_id: GridId, grid: &Grid, origin: Point<Pixels>) {
        self.grid_framed(grid_id, grid, origin, false)
    }

    /// Draw a grid; with `inset`, all but its outermost cells (a border the
    /// GUI replaces with a card, see [`floats`]).
    fn grid_framed(&mut self, grid_id: GridId, grid: &Grid, origin: Point<Pixels>, inset: bool) {
        let m = self.m;
        let (w, h) = (grid.width, grid.height);
        // Cells to leave out at each edge, and where the rest starts.
        let skip = inset as usize;
        let inner = origin + point(m.cell_width * skip as f32, m.cell_height * skip as f32);
        let cols = |row: &[Cell]| -> std::ops::Range<usize> {
            skip.min(row.len())..row.len().saturating_sub(skip).max(skip.min(row.len()))
        };
        // Windows and floats are opaque: cover whatever is beneath them.
        // A blended float is mixed with it instead (see [`blend`]).
        if grid_id != GLOBAL_GRID && self.blend_below.is_none() {
            let bounds = Bounds::new(
                inner,
                size(
                    m.cell_width * w.saturating_sub(2 * skip) as f32,
                    m.cell_height * h.saturating_sub(2 * skip) as f32,
                ),
            );
            self.frame.rect(bounds, color(self.ui.default_colors.bg));
        }
        let rows = match self.ui.scroll.get(&grid_id) {
            Some(scroll) => scroll.draw(grid),
            None => Drawn {
                fixed: grid.rows().enumerate().collect(),
                region: (0, 0),
                textoff: 0,
                moving: Vec::new(),
            },
        };
        // Global-grid rows (separators, statuslines) move down with the
        // windows beside them, below the tab strips (see [`strips`]).
        let strips = if grid_id == GLOBAL_GRID {
            self.strips
        } else {
            Strips::none()
        };
        let row_origin =
            |y: f32| origin + point(px(0.), m.cell_height * y + strips.shift(y.floor() as f64));

        // Mid-scroll rows slide by fractions of a row (clipped to the region
        // that scrolls, so they don't spill over the winbar or statusline),
        // and their text by fractions of a column (clipped to the text area,
        // so the number, sign and fold columns stay put).
        if !rows.moving.is_empty() {
            let (top, bot) = rows.region;
            let height = m.cell_height * (bot - top) as f32;
            let x0 = m.cell_width * rows.textoff as f32;
            let region = Bounds::new(
                row_origin(top as f32),
                size(m.cell_width * grid.width as f32, height),
            );
            let text_area = Bounds::new(
                row_origin(top as f32) + point(x0, px(0.)),
                size(
                    m.cell_width * grid.width.saturating_sub(rows.textoff) as f32,
                    height,
                ),
            );
            let at = |y: f32, x: f32| row_origin(y) + point(m.cell_width * x, px(0.));
            let outer = std::mem::take(&mut self.frame.items);
            // With a border, its left cell leads the prefix (or the text,
            // without one) and its right cell ends the text.
            let parts = |row| inset_parts(row, inset);
            for row in &rows.moving {
                let (prefix, _, lead) = parts(row);
                self.row_backgrounds(prefix, at(row.y, lead));
            }
            for row in &rows.moving {
                let (prefix, _, lead) = parts(row);
                self.row_text(prefix, at(row.y, lead));
            }
            let prefixes = std::mem::take(&mut self.frame.items);
            for row in &rows.moving {
                let (_, text, _) = parts(row);
                let x = row.x
                    + if inset && row.prefix.is_empty() {
                        1.
                    } else {
                        0.
                    };
                self.row_backgrounds(text, at(row.y, x));
            }
            for row in &rows.moving {
                let (_, text, _) = parts(row);
                let x = row.x
                    + if inset && row.prefix.is_empty() {
                        1.
                    } else {
                        0.
                    };
                self.row_text(text, at(row.y, x));
            }
            let text = std::mem::replace(&mut self.frame.items, outer);
            self.frame.items.push(Item::Clip(region, prefixes));
            self.frame.items.push(Item::Clip(text_area, text));
        }

        // All backgrounds first, so one row's background can't clip the descenders
        // or underlines of the row above.
        let shift = point(m.cell_width * skip as f32, px(0.));
        let fixed: Vec<(usize, &[Cell])> = rows
            .fixed
            .iter()
            .filter(|(r, _)| !inset || (*r >= skip && *r + skip < h))
            .map(|&(r, row)| (r, &row[cols(row)]))
            .collect();
        // With strips, the global grid's rows move by different amounts than
        // the windows over them, so what Neovim left beneath a window could
        // show beside it: draw only the cells no window covers.
        let fixed: Vec<(usize, usize, &[Cell])> = if strips.count() > 0 {
            let windows = self.window_cells();
            fixed
                .iter()
                .flat_map(|&(r, row)| {
                    let mut runs = Vec::new();
                    let mut start = None;
                    for c in 0..=row.len() {
                        let open = c < row.len() && !covers(&windows, r as u64, c as u64);
                        match (open, start) {
                            (true, None) => start = Some(c),
                            (false, Some(s)) => {
                                runs.push((r, s, &row[s..c]));
                                start = None;
                            }
                            _ => {}
                        }
                    }
                    runs
                })
                .collect()
        } else {
            fixed.iter().map(|&(r, row)| (r, 0, row)).collect()
        };
        let at_col = |c: usize| point(m.cell_width * c as f32, px(0.));
        for &(r, c, row) in &fixed {
            self.row_backgrounds(row, row_origin(r as f32) + shift + at_col(c));
        }
        for &(r, c, row) in &fixed {
            self.row_text(row, row_origin(r as f32) + shift + at_col(c));
        }
    }

    /// The cells each window covers on the global grid: (row, col, width,
    /// height).
    fn window_cells(&self) -> Vec<(u64, u64, u64, u64)> {
        self.ui
            .placements
            .iter()
            .filter_map(|(grid, p)| match *p {
                Placement::Window { row, col, .. } => {
                    let g = self.ui.grids.get(grid)?;
                    Some((row, col, g.width as u64, g.height as u64))
                }
                _ => None,
            })
            .collect()
    }

    /// A thin overlay scrollbar on the right edge of a window, shown for a
    /// moment after it scrolls.
    fn scrollbar(&mut self, grid_id: GridId, grid: &Grid, origin: Point<Pixels>, alpha: f32) {
        let Some(scroll) = self.ui.scroll.get(&grid_id) else {
            return;
        };
        let Some(viewport) = scroll.viewport.filter(|v| v.is_scrollable()) else {
            return;
        };
        let m = self.m;
        let track_h = m.cell_height * grid.height as f32;
        let total = viewport.line_count as f32;
        // Follow the slide, so the thumb moves as smoothly as the text.
        let top = (viewport.topline as f32 - scroll.offset).max(0.0);
        let thumb_h = (track_h * (viewport.visible_lines() as f32 / total)).max(m.cell_height * 2.);
        let thumb_y = ((track_h - thumb_h) * (top / (total - viewport.visible_lines() as f32)))
            .clamp(px(0.), track_h - thumb_h);
        let width = px(6.);
        let x = m.cell_width * grid.width as f32 - width - px(2.);
        let mut thumb = color(self.ui.default_colors.fg);
        thumb.a = 0.35 * alpha;
        let bounds = Bounds::new(origin + point(x, thumb_y), size(width, thumb_h));
        self.frame.items.push(Item::Pill(bounds, thumb));
    }

    fn row_backgrounds(&mut self, row: &[Cell], origin: Point<Pixels>) {
        if let Some(below) = self.blend_below {
            return self.row_backgrounds_blended(row, origin, below);
        }
        let default_bg = self.ui.default_colors.bg;
        let mut start = 0;
        while start < row.len() {
            let bg = self.ui.colors(row[start].hl).bg;
            let mut end = start + 1;
            // Most neighbours share the highlight, which saves the lookup.
            while end < row.len()
                && (row[end].hl == row[end - 1].hl || self.ui.colors(row[end].hl).bg == bg)
            {
                end += 1;
            }
            if bg != default_bg {
                let x = self.m.cell_width * start as f32;
                let bounds = Bounds::new(
                    origin + point(x, px(0.)),
                    size(self.m.cell_width * (end - start) as f32, self.m.cell_height),
                );
                self.frame.rect(bounds, color(bg));
            }
            start = end;
        }
    }

    fn row_text(&mut self, row: &[Cell], origin: Point<Pixels>) {
        let icon_font = self.m.icon_font.is_some();
        let ui = self.ui;
        let pieces = row_pieces(
            row,
            |cell| is_icon_cell(icon_font, cell),
            |hl| ui.attrs(hl).is_some_and(is_decorated),
        );
        for piece in pieces {
            match piece {
                RowPiece::Box(col) => {
                    let cell = &row[col];
                    if !self.draw_box(cell, origin, col) {
                        let pos = origin + point(self.m.cell_width * col as f32, px(0.));
                        self.push_text(cell.text.to_string(), cell.hl, pos, 1, 1, None);
                    }
                }
                RowPiece::Text(run) if run.wide && is_cluster(&run.text) => {
                    self.push_wide_run(run, origin);
                }
                RowPiece::Text(run) => {
                    let pos = origin + point(self.m.cell_width * run.col as f32, px(0.));
                    let width_cells = if run.wide { 2 } else { 1 };
                    self.push_text(run.text, run.hl, pos, width_cells, run.cells, None);
                }
            }
        }
    }

    /// Where each window's tab strip goes: the band above it.
    fn strip_rects(&self) -> Vec<Bounds<Pixels>> {
        let height = self.strips.height;
        if self.strips.count() == 0 {
            return Vec::new();
        }
        self.boxes
            .iter()
            .filter(|gb| {
                matches!(
                    self.ui.placements.get(&gb.grid),
                    Some(Placement::Window { .. })
                )
            })
            .map(|gb| {
                Bounds::new(
                    point(gb.origin.x, gb.origin.y - height),
                    size(gb.cell_width * gb.cols as f32, height),
                )
            })
            .collect()
    }

    /// The tab strips' backgrounds above each window (the tabs themselves
    /// are drawn over them, see [`crate::buftabs`]), and window separators
    /// carried up between strips side by side.
    fn strip_bands(&mut self) {
        let height = self.strips.height;
        if self.strips.count() == 0 {
            return;
        }
        let border = self.chrome.border;
        let bg = self.chrome.tabbar_bg;
        for strip in self.strip_rects() {
            self.frame.rect(strip, bg);
            self.frame.rect(
                Bounds::new(
                    point(strip.origin.x, strip.bottom() - px(1.)),
                    size(strip.size.width, px(1.)),
                ),
                border,
            );
        }
        let Some(global) = self.ui.grids.get(&GLOBAL_GRID) else {
            return;
        };
        let Some(origin) = self
            .boxes
            .iter()
            .find(|b| b.grid == GLOBAL_GRID)
            .map(|b| b.origin)
        else {
            return;
        };
        let m = self.m;
        // Neovim leaves old separators in the global grid under windows
        // that have since grown over them: only carry up the ones showing.
        let windows = self.window_cells();
        let covered = |r: u64, c: u64| covers(&windows, r, c);
        for &band in self.strips.rows() {
            let Some(row) = global.rows().nth(band as usize) else {
                continue;
            };
            let y = origin.y + m.cell_height * band as f32 + self.strips.shift(band as f64);
            for (col, cell) in row.iter().enumerate() {
                if covered(band as u64, col as u64) {
                    continue;
                }
                let line = match cell.text.as_str() {
                    "│" | "├" | "┤" | "┼" | "┬" | "┌" | "┐" => '│',
                    "┃" => '┃',
                    "║" => '║',
                    _ => continue,
                };
                let colors = self.ui.colors(cell.hl);
                let bounds = Bounds::new(
                    point(origin.x + m.cell_width * col as f32, y - height),
                    size(m.cell_width, height),
                );
                self.frame.rect(bounds, color(colors.bg));
                boxdraw::draw(line, bounds, color(colors.fg), &mut self.frame.items);
            }
        }
    }

    fn draw_box(&mut self, cell: &Cell, origin: Point<Pixels>, col: usize) -> bool {
        if !is_box_cell(cell) {
            return false;
        }
        let c = cell.text.chars().next().unwrap_or(' ');
        let bounds = Bounds::new(
            origin + point(self.m.cell_width * col as f32, px(0.)),
            size(self.m.cell_width, self.m.cell_height),
        );
        let fg = color(self.ui.colors(cell.hl).fg);
        boxdraw::draw(c, bounds, fg, &mut self.frame.items)
    }

    /// A run of several wide characters, shaped as one line when each glyph
    /// lands on its own pair of cells, and one character at a time when
    /// not: a character no font covers shapes to the missing-glyph box,
    /// narrower than a cell, which force width would bunch up (#52). A
    /// cell of several code points is never split: see `push_cluster`.
    fn push_wide_run(&mut self, run: RowRun, origin: Point<Pixels>) {
        let pos = origin + point(self.m.cell_width * run.col as f32, px(0.));
        if run.cluster {
            self.push_cluster(run.text, run.hl, pos, None);
            return;
        }
        let (hl, cells) = (run.hl, run.cells);
        let Some(line) = self.shape_text(run.text, hl, 2, None) else {
            return;
        };
        let glyphs = line
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| (g.index, g.position.x)));
        if glyphs_on_grid(&line.text, glyphs, self.m.cell_width * 2.) {
            self.push_line(line, hl, pos, cells, None);
            return;
        }
        for (i, ch) in line.text.chars().enumerate() {
            let col = run.col + 2 * i;
            let pos = origin + point(self.m.cell_width * col as f32, px(0.));
            self.push_text(ch.to_string(), hl, pos, 2, 2, None);
        }
    }

    /// One wide cell holding several code points (a skin-tone modifier, a
    /// ZWJ sequence, a flag, a variation selector, combining marks): shaped
    /// whole, so font fallback can find a font with the whole sequence, and
    /// clipped to its two columns, so a font without it, which shapes it to
    /// several glyphs, can't draw over the cells beside it (#144).
    fn push_cluster(
        &mut self,
        text: String,
        hl: HlId,
        pos: Point<Pixels>,
        fg_override: Option<u32>,
    ) {
        if let Some(line) = self.shape_text(text, hl, 2, fg_override) {
            let (w, h) = (self.m.cell_width * 2., self.m.cell_height);
            let (ascent, descent) = (line.ascent, line.descent);
            let text = Item::CellText(pos, Box::new(line), h);
            // Clipped only at the sides: a colour emoji may rise above a
            // tight line, as a lone one beside it does.
            let clip = Bounds::new(pos - point(px(0.), h), size(w, h * 3.));
            self.frame.items.push(Item::Clip(clip, vec![text]));
            self.decorate(hl, pos, 2, fg_override, ascent, descent);
        }
    }

    /// Shape `text` in highlight `hl`, one glyph per `width_cells` cells,
    /// and draw it at `pos` over `cells` cells.
    fn push_text(
        &mut self,
        text: String,
        hl: HlId,
        pos: Point<Pixels>,
        width_cells: usize,
        cells: usize,
        fg_override: Option<u32>,
    ) {
        if let Some(line) = self.shape_text(text, hl, width_cells, fg_override) {
            self.push_line(line, hl, pos, cells, fg_override);
        }
    }

    /// Draw `line`, shaped in highlight `hl`, at `pos` over `cells` cells,
    /// with the highlight's underline and strikethrough.
    fn push_line(
        &mut self,
        line: ShapedLine,
        hl: HlId,
        pos: Point<Pixels>,
        cells: usize,
        fg_override: Option<u32>,
    ) {
        let (ascent, descent) = (line.ascent, line.descent);
        self.frame
            .items
            .push(Item::CellText(pos, Box::new(line), self.m.cell_height));
        self.decorate(hl, pos, cells, fg_override, ascent, descent);
    }

    /// The underline and strikethrough of `cells` cells at `pos` in
    /// highlight `hl`, if it has them, for text of this ascent and descent.
    fn decorate(
        &mut self,
        hl: HlId,
        pos: Point<Pixels>,
        cells: usize,
        fg_override: Option<u32>,
        ascent: Pixels,
        descent: Pixels,
    ) {
        let Some(attrs) = self.ui.attrs(hl).filter(|a| is_decorated(a)) else {
            return;
        };
        let colors = self.ui.colors(hl);
        let fg = fg_override.unwrap_or(colors.fg);
        let lines = decorations(
            attrs,
            color(colors.sp),
            color(fg),
            Bounds::new(
                pos,
                size(self.m.cell_width * cells as f32, self.m.cell_height),
            ),
            ascent,
            descent,
        );
        self.frame.items.extend(lines.into_iter().flatten());
    }

    /// `text` shaped in highlight `hl`, one glyph per `width_cells` cells;
    /// `None` when there's nothing to draw.
    fn shape_text(
        &mut self,
        text: String,
        hl: HlId,
        width_cells: usize,
        fg_override: Option<u32>,
    ) -> Option<ShapedLine> {
        let attrs = self.ui.attrs(hl);
        let decorated = attrs.is_some_and(is_decorated);
        if !decorated && text.chars().all(|c| c == ' ') {
            return None;
        }
        let colors = self.ui.colors(hl);
        let fg = fg_override.unwrap_or(colors.fg);

        let icon = text.chars().next().is_some_and(is_icon_char);
        let mut f = match (&self.m.icon_font, icon) {
            (Some(icon_font), true) => icon_font.clone(),
            _ => self.m.font.clone(),
        };
        if attrs.is_some_and(|a| a.bold) {
            f.weight = FontWeight::BOLD;
        }
        if attrs.is_some_and(|a| a.italic) {
            f.style = FontStyle::Italic;
        }
        // Underlines and strikethrough are drawn from the cells: see
        // `decorations`.
        let run = TextRun {
            len: text.len(),
            font: f,
            color: color(fg),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(
            SharedString::from(text),
            self.m.settings.size,
            &[run],
            Some(self.m.cell_width * width_cells as f32),
        );
        if icon {
            log_icon_font(&line.text, &line, self.window);
        }
        Some(line)
    }

    /// IME composition text at the cursor: underlined, on an opaque background,
    /// one cell per character (two for wide ones).
    fn preedit(&mut self, text: &str) {
        let Some(cursor) = self.frame.ime_cursor else {
            return;
        };
        let m = self.m;
        let mut x = cursor.origin;
        let colors = self.ui.colors(0);
        for ch in text.chars() {
            let cells = if is_wide_char(ch) { 2 } else { 1 };
            let bounds = Bounds::new(x, size(m.cell_width * cells as f32, m.cell_height));
            self.frame.rect(bounds, color(colors.bg));
            let run = TextRun {
                len: ch.len_utf8(),
                font: m.font.clone(),
                color: color(colors.fg),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = self.window.text_system().shape_line(
                SharedString::from(ch.to_string()),
                m.settings.size,
                &[run],
                Some(m.cell_width * cells as f32),
            );
            let underlined = HlAttrs {
                underline: true,
                ..HlAttrs::default()
            };
            let fg = color(colors.fg);
            let [line_under, _] =
                decorations(&underlined, fg, fg, bounds, line.ascent, line.descent);
            self.frame
                .items
                .push(Item::CellText(x, Box::new(line), m.cell_height));
            self.frame.items.extend(line_under);
            x.x += m.cell_width * cells as f32;
        }
    }

    /// The cursor's grid, and where its cell is drawn (riding along with a
    /// smooth scroll).
    fn cursor_box(&self) -> Option<(GridBox, Point<Pixels>)> {
        let cursor = self.ui.cursor?;
        let gb = *self.grid_box(cursor.grid)?;
        let row = self.ui.visual_row(cursor.grid, cursor.row as usize);
        let col = self
            .ui
            .visual_col(cursor.grid, cursor.row as usize, cursor.col as usize);
        Some((gb, gb.at(row, col)))
    }

    /// The top and bottom of the cursor's buffer line where it's drawn:
    /// every screen row of it when it wraps.
    fn cursor_line(&self) -> Option<(Pixels, Pixels)> {
        let cursor = self.ui.cursor?;
        let grid = self.ui.grids.get(&cursor.grid)?;
        let gb = self.grid_box(cursor.grid)?;
        let row = cursor.row as usize;
        let mut first = row;
        while first > 0 && grid.wraps(first - 1) {
            first -= 1;
        }
        let mut last = row;
        while last + 1 < grid.height && grid.wraps(last) {
            last += 1;
        }
        let y = |r: usize| gb.at(self.ui.visual_row(cursor.grid, r), 0.).y;
        Some((y(first), y(last) + gb.cell_height))
    }

    fn grid_box(&self, grid: GridId) -> Option<&GridBox> {
        self.boxes.iter().find(|b| b.grid == grid)
    }

    /// Draw the cursor with its cell at `origin`, in `self.m`'s cell size.
    fn cursor_at(&mut self, origin: Point<Pixels>, focused: bool) {
        let ui = self.ui;
        let Some(cursor) = ui.cursor else { return };
        let Some(grid) = ui.grids.get(&cursor.grid) else {
            return;
        };
        let Some(cell) = grid.cell(cursor.row as usize, cursor.col as usize) else {
            return;
        };
        let wide = grid
            .cell(cursor.row as usize, cursor.col as usize + 1)
            .is_some_and(Cell::is_continuation);

        let style = ui.cursor_style();
        let cell_colors = ui.colors(cell.hl);
        // A cursor highlight without its own colors means "invert the cell".
        let (cursor_bg, cursor_fg) = match ui.attrs(style.hl) {
            Some(a) if style.hl != 0 && (a.background.is_some() || a.foreground.is_some()) => {
                let c = ui.colors(style.hl);
                (c.bg, c.fg)
            }
            _ => (cell_colors.fg, cell_colors.bg),
        };

        let m = self.m;
        let cell_w = m.cell_width * if wide { 2.0 } else { 1.0 };
        if !focused {
            // A hollow block, as GUIs draw a cursor that isn't taking keys.
            let t = px(1.);
            let (w, h) = (cell_w, m.cell_height);
            let c = color(cursor_bg);
            self.frame.rect(Bounds::new(origin, size(w, t)), c);
            self.frame
                .rect(Bounds::new(origin + point(px(0.), h - t), size(w, t)), c);
            self.frame.rect(Bounds::new(origin, size(t, h)), c);
            self.frame
                .rect(Bounds::new(origin + point(w - t, px(0.)), size(t, h)), c);
            return;
        }
        let bounds = match style.shape {
            CursorShape::Block => Bounds::new(origin, size(cell_w, m.cell_height)),
            CursorShape::Vertical => Bounds::new(
                origin,
                size((cell_w * style.fraction).max(px(1.0)), m.cell_height),
            ),
            CursorShape::Horizontal => {
                let h = (m.cell_height * style.fraction).max(px(1.0));
                Bounds::new(origin + point(px(0.), m.cell_height - h), size(cell_w, h))
            }
        };
        self.frame.rect(bounds, color(cursor_bg));

        // Redraw the character on top of a block cursor in the contrasting color.
        if style.shape == CursorShape::Block && wide && is_cluster(&cell.text) {
            self.push_cluster(cell.text.to_string(), cell.hl, origin, Some(cursor_fg));
        } else if style.shape == CursorShape::Block {
            let cells = if wide { 2 } else { 1 };
            self.push_text(
                cell.text.to_string(),
                cell.hl,
                origin,
                cells,
                cells,
                Some(cursor_fg),
            );
        }
    }
}

/// Whether a cell is drawn in the icon font (when there is one).
fn is_icon_cell(icon_font: bool, cell: &Cell) -> bool {
    icon_font && cell.text.chars().next().is_some_and(is_icon_char)
}

/// Whether text in these attributes has a line drawn under or through it.
fn is_decorated(a: &HlAttrs) -> bool {
    a.underline || a.undercurl || a.underdouble || a.underdotted || a.underdashed || a.strikethrough
}

/// The lines under and through a run of cells covering `cells`, for text
/// of this ascent and descent: `sp` for underlines, `fg` for strikethrough.
///
/// GPUI's text painting would end them at the shaped text's natural
/// advance, which force width doesn't change: in a font whose advance is
/// wider than the cell they ran past their cells, over the next text and
/// across a split's edge (#199). They are drawn here at GPUI's heights but
/// exactly as wide as the cells.
fn decorations(
    a: &HlAttrs,
    sp: Hsla,
    fg: Hsla,
    cells: Bounds<Pixels>,
    ascent: Pixels,
    descent: Pixels,
) -> [Option<Item>; 2] {
    let (origin, width, height) = (cells.origin, cells.size.width, cells.size.height);
    let under = a.underline || a.undercurl || a.underdouble || a.underdotted || a.underdashed;
    let underline = under.then(|| {
        let y = gpui::underline_y_offset(height, ascent, descent);
        let style = UnderlineStyle {
            thickness: px(1.0),
            color: Some(sp),
            // GPUI draws straight or wavy lines; double, dotted and dashed
            // underlines fall back to a straight one for now.
            wavy: a.undercurl,
        };
        Item::Underline(origin + point(px(0.), y), width, style)
    });
    let strikethrough = a.strikethrough.then(|| {
        let padding_top = (height - ascent - descent) / 2.;
        // GPUI's `paint_line` (gpui/src/text_system/line.rs) puts its
        // strikethrough here; it has no exported helper as it does for the
        // underline, so check this when GPUI is bumped.
        let y = (ascent * 0.5 + padding_top + ascent) * 0.5;
        let style = StrikethroughStyle {
            thickness: px(1.0),
            color: Some(fg),
        };
        Item::Strikethrough(origin + point(px(0.), y), width, style)
    });
    [underline, strikethrough]
}

/// A wide cell that can share a run with its neighbours, each glyph forced
/// to two cells: one code point that is wide by nature (CJK, Hangul,
/// fullwidth forms, emoji).
///
/// GPUI's force width takes a glyph less than a cell past the last one as a
/// combining mark and leaves it where it is, so a character Neovim makes
/// wide only through 'ambiwidth' or setcellwidths() (Greek, Cyrillic, ①, a
/// Nerd Font Mono icon), whose glyph is narrower, is shaped on its own.
/// So are clusters of several code points (a variation selector, a ZWJ
/// sequence, combining marks), which may shape to more than one glyph.
fn mergeable_wide(cell: &Cell) -> bool {
    let mut chars = cell.text.chars();
    chars.next().is_some_and(is_wide_char) && chars.next().is_none()
}

/// Whether a cell's text is more than one code point.
fn is_cluster(text: &str) -> bool {
    text.chars().nth(1).is_some()
}

/// Whether every character of `text` has a glyph `pitch` past the last
/// one's, given the shaped line's glyphs as (byte index, x).
///
/// Wide runs are shaped as one line with each glyph forced to two cells,
/// but force width leaves a glyph less than half the pitch past the last
/// one where it is, taking it for a combining mark. A glyph narrower than
/// a cell, such as the missing-glyph box of a character no font covers,
/// makes the next one such a glyph, so the run must be drawn cell by cell.
fn glyphs_on_grid(
    text: &str,
    glyphs: impl Iterator<Item = (usize, Pixels)>,
    pitch: Pixels,
) -> bool {
    let mut glyphs = glyphs.peekable();
    for (k, (index, _)) in text.char_indices().enumerate() {
        // Marks and extra glyphs before this character's first glyph.
        while glyphs.next_if(|&(i, _)| i < index).is_some() {}
        match glyphs.peek() {
            Some(&(i, x)) if i == index && (x - pitch * k as f32).abs() <= px(1.) => {}
            _ => return false,
        }
    }
    true
}

/// One stretch of a row's text, shaped as one line.
#[derive(Debug, PartialEq)]
struct RowRun {
    /// The column it starts at.
    col: usize,
    /// How many cells it covers.
    cells: usize,
    text: String,
    hl: HlId,
    /// Each glyph takes two cells.
    wide: bool,
    /// One wide cell of several code points, alone in its run (see
    /// `mergeable_wide`), which must be drawn whole and never split.
    cluster: bool,
}

#[derive(Debug, PartialEq)]
enum RowPiece {
    /// A box-drawing cell at this column, drawn as shapes.
    Box(usize),
    Text(RowRun),
}

/// Split a row into the runs it's drawn with: neighbouring cells with the
/// same highlight and the same font (icon or not) share a run, single-width
/// and double-width cells apart.
///
/// Wide cells share a run only without underlines or strikethrough
/// (`decorated`). That was for GPUI's own underlines, which ended at the
/// glyphs' natural width, short of the cells they're forced into; ours are
/// drawn from the cells (see `decorations`), but the rule is kept, as one
/// character at a time is never wrong.
fn row_pieces(
    row: &[Cell],
    is_icon: impl Fn(&Cell) -> bool,
    decorated: impl Fn(HlId) -> bool,
) -> Vec<RowPiece> {
    let wide_at = |col: usize| row.get(col + 1).is_some_and(Cell::is_continuation);
    let mut pieces = Vec::new();
    let mut col = 0;
    while col < row.len() {
        let cell = &row[col];
        if cell.is_continuation() {
            col += 1;
            continue;
        }
        let wide = wide_at(col);
        if !wide && is_box_cell(cell) {
            pieces.push(RowPiece::Box(col));
            col += 1;
            continue;
        }
        let icon = is_icon(cell);
        let start = col;
        let mut text = String::new();
        let cluster = wide && is_cluster(&cell.text);
        if wide {
            text.push_str(&cell.text);
            col += 2;
            // Following wide characters in the same highlight and font.
            let merge = mergeable_wide(cell) && !decorated(cell.hl);
            while merge
                && col < row.len()
                && wide_at(col)
                && row[col].hl == cell.hl
                && mergeable_wide(&row[col])
                && is_icon(&row[col]) == icon
            {
                text.push_str(&row[col].text);
                col += 2;
            }
        } else {
            // Following single-width cells in the same highlight and font.
            while col < row.len()
                && row[col].hl == cell.hl
                && !row[col].is_continuation()
                && !wide_at(col)
                && is_icon(&row[col]) == icon
                && !is_box_cell(&row[col])
            {
                text.push_str(&row[col].text);
                col += 1;
            }
        }
        pieces.push(RowPiece::Text(RowRun {
            col: start,
            cells: col - start,
            text,
            hl: cell.hl,
            wide,
            cluster,
        }));
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(spec: &[(&str, HlId)]) -> Vec<Cell> {
        // A wide character is followed by its empty continuation cell.
        let mut row = Vec::new();
        for &(text, hl) in spec {
            row.push(Cell {
                text: text.into(),
                hl,
            });
        }
        row
    }

    fn runs(row: &[Cell]) -> Vec<RowPiece> {
        // Highlight 9 is underlined.
        row_pieces(row, |c| is_icon_cell(true, c), |hl| hl == 9)
    }

    fn run(col: usize, text: &str, hl: HlId, wide: bool) -> RowPiece {
        let per_char = if wide { 2 } else { 1 };
        RowPiece::Text(RowRun {
            col,
            cells: text.chars().count() * per_char,
            text: text.to_string(),
            hl,
            wide,
            cluster: false,
        })
    }

    /// A wide cell of several code points, in a run of its own.
    fn cluster(col: usize, text: &str, hl: HlId) -> RowPiece {
        RowPiece::Text(RowRun {
            col,
            cells: 2,
            text: text.to_string(),
            hl,
            wide: true,
            cluster: true,
        })
    }

    #[test]
    fn wide_cells_with_the_same_highlight_share_a_run() {
        let row = cells(&[
            ("a", 1),
            ("b", 1),
            ("漢", 1),
            ("", 1),
            ("字", 1),
            ("", 1),
            ("中", 2),
            ("", 2),
            ("c", 2),
        ]);
        assert_eq!(
            runs(&row),
            [
                run(0, "ab", 1, false),
                run(2, "漢字", 1, true),
                run(6, "中", 2, true),
                run(8, "c", 2, false),
            ]
        );
    }

    #[test]
    fn multi_code_point_clusters_stay_alone() {
        let row = cells(&[
            ("漢", 1),
            ("", 1),
            // Emoji presentation selector.
            ("\u{2764}\u{FE0F}", 1),
            ("", 1),
            // ZWJ sequence.
            ("👩\u{200D}💻", 1),
            ("", 1),
            // Combining mark on a wide character.
            ("か\u{3099}", 1),
            ("", 1),
            ("字", 1),
            ("", 1),
            ("中", 1),
            ("", 1),
        ]);
        assert_eq!(
            runs(&row),
            [
                run(0, "漢", 1, true),
                cluster(2, "\u{2764}\u{FE0F}", 1),
                cluster(4, "👩\u{200D}💻", 1),
                cluster(6, "か\u{3099}", 1),
                run(8, "字中", 1, true),
            ]
        );
    }

    #[test]
    fn emoji_sequences_are_one_cluster_each() {
        // #144: a skin tone, a ZWJ family and two flags, each one cell of
        // several code points, between characters that still share runs.
        let row = cells(&[
            ("漢", 1),
            ("", 1),
            ("字", 1),
            ("", 1),
            ("👍\u{1F3FD}", 1),
            ("", 1),
            ("🎉", 1),
            ("", 1),
            ("👨\u{200D}👩\u{200D}👧", 1),
            ("", 1),
            ("🇨🇦", 1),
            ("", 1),
            ("🇯🇵", 1),
            ("", 1),
            ("|", 1),
        ]);
        assert_eq!(
            runs(&row),
            [
                run(0, "漢字", 1, true),
                cluster(4, "👍\u{1F3FD}", 1),
                run(6, "🎉", 1, true),
                cluster(8, "👨\u{200D}👩\u{200D}👧", 1),
                cluster(10, "🇨🇦", 1),
                cluster(12, "🇯🇵", 1),
                run(14, "|", 1, false),
            ]
        );
    }

    #[test]
    fn wide_icons_and_box_cells_split_runs() {
        // A Nerd Font icon (drawn in the icon font) between wide characters,
        // and a box-drawing cell between letters.
        let row = cells(&[
            ("漢", 1),
            ("", 1),
            ("\u{F0001}", 1),
            ("", 1),
            ("字", 1),
            ("", 1),
            ("a", 1),
            ("│", 1),
            ("b", 1),
        ]);
        assert_eq!(
            runs(&row),
            [
                run(0, "漢", 1, true),
                run(2, "\u{F0001}", 1, true),
                run(4, "字", 1, true),
                run(6, "a", 1, false),
                RowPiece::Box(7),
                run(8, "b", 1, false),
            ]
        );
    }

    #[test]
    fn characters_wide_only_by_option_stay_alone() {
        // 'ambiwidth' double (Greek, circled digits, an ellipsis) and a Nerd
        // Font Mono icon widened with setcellwidths(): their glyphs are
        // narrower than two cells, so they're shaped one by one.
        let row = cells(&[
            ("α", 1),
            ("", 1),
            ("β", 1),
            ("", 1),
            ("①", 1),
            ("", 1),
            ("…", 1),
            ("", 1),
            ("\u{E5FF}", 1),
            ("", 1),
            ("\u{E5FF}", 1),
            ("", 1),
        ]);
        assert_eq!(
            runs(&row),
            [
                run(0, "α", 1, true),
                run(2, "β", 1, true),
                run(4, "①", 1, true),
                run(6, "…", 1, true),
                run(8, "\u{E5FF}", 1, true),
                run(10, "\u{E5FF}", 1, true),
            ]
        );
    }

    #[test]
    fn underlined_wide_characters_stay_alone() {
        // Highlight 9 is underlined: GPUI would end the line short of a
        // merged run's cells.
        let row = cells(&[
            ("漢", 9),
            ("", 9),
            ("字", 9),
            ("", 9),
            ("漢", 1),
            ("", 1),
            ("字", 1),
            ("", 1),
            ("a", 9),
            ("b", 9),
        ]);
        assert_eq!(
            runs(&row),
            [
                run(0, "漢", 9, true),
                run(2, "字", 9, true),
                run(4, "漢字", 1, true),
                run(8, "ab", 9, false),
            ]
        );
    }

    #[test]
    fn a_wide_run_can_end_the_row() {
        let row = cells(&[("a", 1), ("漢", 1), ("", 1), ("字", 1), ("", 1)]);
        assert_eq!(runs(&row), [run(0, "a", 1, false), run(1, "漢字", 1, true)]);
        // Cut off before its continuation cell, the last one is drawn as
        // one cell.
        let row = cells(&[("漢", 1), ("", 1), ("字", 1)]);
        assert_eq!(runs(&row), [run(0, "漢", 1, true), run(2, "字", 1, false)]);
    }

    #[test]
    fn a_slice_can_start_on_a_continuation_cell() {
        // The right half of a wide character the slice cut through.
        let row = cells(&[("", 1), ("漢", 1), ("", 1), ("字", 1), ("", 1), ("a", 1)]);
        assert_eq!(runs(&row), [run(1, "漢字", 1, true), run(5, "a", 1, false)]);
        let row = cells(&[("", 1), ("a", 1), ("b", 1)]);
        assert_eq!(runs(&row), [run(1, "ab", 1, false)]);
    }

    #[test]
    fn guifont_parsing() {
        let f = FontSettings::from_guifont("JetBrains_Mono,Symbols Nerd Font:h13.5:b").unwrap();
        assert_eq!(f.families, ["JetBrains Mono", "Symbols Nerd Font"]);
        assert_eq!(f.size, px(13.5));
        assert!(f.bold && !f.italic);
        assert_eq!(FontSettings::from_guifont(""), None);
        assert_eq!(
            FontSettings::from_guifont("Menlo").unwrap().size,
            px(DEFAULT_FONT_SIZE)
        );
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn guifont_families_match_installed_loosely() {
        let installed = names(&["JetBrainsMono Nerd Font", "Menlo"]);
        let f = FontSettings::from_guifont("jetbrainsmono_nerd_font,Missing Font:h12")
            .unwrap()
            .split_installed(&installed)
            .0
            .unwrap();
        assert_eq!(f.families, ["JetBrainsMono Nerd Font"]);
        let missing = FontSettings::from_guifont("Missing").unwrap();
        assert!(missing.split_installed(&installed).0.is_none());
        let (found, missing) = FontSettings::from_guifont("Menlo,Nope:h12")
            .unwrap()
            .split_installed(&installed);
        assert_eq!(found.unwrap().families, ["Menlo"]);
        assert!(
            missing.is_empty(),
            "a later candidate missing is fine: {missing:?}"
        );
        // Only what's missing ahead of the font used is worth a word.
        let (found, missing) = FontSettings::from_guifont("Nope,Menlo,Gone,monospace")
            .unwrap()
            .split_installed(&installed);
        assert_eq!(found.unwrap().families, ["Menlo"]);
        assert_eq!(missing, ["Nope"]);
        let (_, missing) = FontSettings::from_guifont("Gone,monospace")
            .unwrap()
            .split_installed(&installed);
        assert_eq!(missing, ["Gone"]);
        assert!(FontSettings::is_neovim_default(
            "Source Code Pro,DejaVu Sans Mono,Courier New,monospace"
        ));
        assert!(!FontSettings::is_neovim_default("Source Code Pro"));
    }

    #[test]
    fn symbol_fonts_are_added_as_fallbacks() {
        let installed = names(&[
            "Menlo",
            "Hack Nerd Font",
            "Hack Nerd Font Mono",
            "Symbols Nerd Font Mono",
            "Symbols Nerd Font",
        ]);
        let menlo = || FontSettings {
            families: names(&["Menlo"]),
            size: px(14.),
            bold: false,
            italic: false,
        };
        assert_eq!(
            menlo().with_symbol_fallbacks(&installed).families,
            [
                "Menlo",
                "Symbols Nerd Font Mono",
                "Symbols Nerd Font",
                "Hack Nerd Font Mono"
            ]
        );
        // Nothing to add when no symbol fonts are installed.
        let plain = menlo().with_symbol_fallbacks(&names(&["Menlo", "Monaco"]));
        assert_eq!(plain.families, ["Menlo"]);
    }

    /// GPUI's `apply_force_width_to_layout`, on one run's glyph x positions.
    fn force_width(shaped: &[f32], force: f32) -> Vec<f32> {
        let (mut pos, mut last_shaped, mut last_actual) = (0, f32::NEG_INFINITY, 0.);
        shaped
            .iter()
            .map(|&x| {
                if x > last_shaped + force * 0.5 {
                    let forced = pos as f32 * force;
                    let actual = if (x - forced).abs() > 1. { forced } else { x };
                    (last_shaped, last_actual, pos) = (x, actual, pos + 1);
                    actual
                } else {
                    last_actual + (x - last_shaped)
                }
            })
            .collect()
    }

    /// Glyph positions for `text`, one glyph per character, each advancing
    /// by its entry in `advances` before force width at `pitch`.
    fn forced_glyphs(text: &str, advances: &[f32], pitch: f32) -> Vec<(usize, Pixels)> {
        let shaped: Vec<f32> = advances
            .iter()
            .scan(0., |x, a| {
                let at = *x;
                *x += a;
                Some(at)
            })
            .collect();
        text.char_indices()
            .map(|(i, _)| i)
            .zip(force_width(&shaped, pitch))
            .map(|(i, x)| (i, px(x)))
            .collect()
    }

    /// Each underline style and strikethrough, one at a time.
    fn decorated_attrs() -> Vec<HlAttrs> {
        let a = HlAttrs::default;
        vec![
            HlAttrs {
                underline: true,
                ..a()
            },
            HlAttrs {
                undercurl: true,
                ..a()
            },
            HlAttrs {
                underdouble: true,
                ..a()
            },
            HlAttrs {
                underdotted: true,
                ..a()
            },
            HlAttrs {
                underdashed: true,
                ..a()
            },
            HlAttrs {
                strikethrough: true,
                ..a()
            },
        ]
    }

    /// The horizontal extent of each line drawn for `attrs` over the cells
    /// a row's single text run covers, with `cell` px cells and the row at
    /// x = 0.
    fn decoration_spans(row: &[Cell], attrs: &HlAttrs, cell: f32) -> Vec<(Pixels, Pixels)> {
        let pieces = runs(row);
        let [RowPiece::Text(run)] = &pieces[..] else {
            panic!("expected one run: {pieces:?}");
        };
        let (cell_w, cell_h) = (px(cell), px(cell * 2.));
        let bounds = Bounds::new(
            point(cell_w * run.col as f32, px(0.)),
            size(cell_w * run.cells as f32, cell_h),
        );
        let c = Hsla::default();
        decorations(attrs, c, c, bounds, px(11.), px(3.))
            .into_iter()
            .flatten()
            .map(|item| match item {
                Item::Underline(p, w, _) | Item::Strikethrough(p, w, _) => (p.x, p.x + w),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn decorations_span_exactly_their_cells() {
        // #199: 8 px cells in a font whose glyphs advance 8.5 px. Force
        // width puts every glyph on its cell, but the shaped line is still
        // 510 px wide, and GPUI ended its underline there: 64 cells for 60.
        let text = "a".repeat(60);
        let glyphs = forced_glyphs(&text, &[8.5; 60], 8.);
        assert_eq!(glyphs[59].1, px(59. * 8.));
        let row = cells(&[("a", 9); 60]);
        for attrs in decorated_attrs() {
            let spans = decoration_spans(&row, &attrs, 8.);
            assert_eq!(spans, [(px(0.), px(480.))], "{attrs:?}");
        }
        // Both at once: two lines over the same cells.
        let both = HlAttrs {
            undercurl: true,
            strikethrough: true,
            ..HlAttrs::default()
        };
        assert_eq!(
            decoration_spans(&row, &both, 8.),
            [(px(0.), px(480.)), (px(0.), px(480.))]
        );
    }

    #[test]
    fn decorations_end_at_the_windows_right_edge() {
        // An 80-column window whose last 60 cells are underlined (as in
        // :help's ==== rules): the line stops at the window's edge, not
        // over the split border.
        let mut spec = vec![(" ", 1); 20];
        spec.extend([("=", 9); 60]);
        let row = cells(&spec);
        let row = &row[20..];
        for attrs in decorated_attrs() {
            let spans = decoration_spans(row, &attrs, 8.);
            assert_eq!(spans, [(px(0.), px(480.))], "{attrs:?}");
        }
        // Counted from the window's first column.
        let pieces = runs(&cells(&spec));
        let RowPiece::Text(last) = pieces.last().unwrap() else {
            panic!("expected text");
        };
        assert_eq!(last.col + last.cells, 80);
    }

    #[test]
    fn covered_wide_characters_stay_in_one_run() {
        // 13 px CJK glyphs in a 16 px cell pair (8 px cells): force width
        // puts each on its own pair, so the merged run is kept.
        let text = "日本語の文字";
        let glyphs = forced_glyphs(text, &[13.; 6], 16.);
        assert!(glyphs_on_grid(text, glyphs.into_iter(), px(16.)));
    }

    #[test]
    fn missing_glyph_boxes_split_the_run() {
        // #52: characters no font covers shape to the missing-glyph box,
        // 7.83 px at 13 px in DejaVu Sans Mono. Force width takes every box
        // after the first for a combining mark and bunches them up.
        let text = "\u{2A6D7}\u{2A6D8}\u{2A6D9}";
        let glyphs = forced_glyphs(text, &[7.83; 3], 16.);
        assert_eq!(glyphs[1].1, px(7.83));
        assert!(!glyphs_on_grid(text, glyphs.into_iter(), px(16.)));

        // One box among covered characters throws the rest off too.
        let text = "日\u{2A6D7}本語";
        let glyphs = forced_glyphs(text, &[13., 7.83, 13., 13.], 16.);
        assert!(!glyphs_on_grid(text, glyphs.into_iter(), px(16.)));
    }

    #[test]
    fn a_character_without_its_glyph_splits_the_run() {
        // A character shaped together with the one before it, with no
        // glyph of its own, leaves the run a cell pair short.
        let glyphs = vec![(0, px(0.)), (6, px(16.))];
        assert!(!glyphs_on_grid("日本語", glyphs.into_iter(), px(16.)));
        // Extra glyphs for one character (a mark) are fine.
        let glyphs = vec![(0, px(0.)), (0, px(4.)), (3, px(16.))];
        assert!(glyphs_on_grid("日本", glyphs.into_iter(), px(16.)));
    }
}
