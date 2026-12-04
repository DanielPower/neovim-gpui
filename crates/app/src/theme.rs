//! Design tokens for the parts of the window around the editor (docks, tab
//! bars, status bar, popups): colours derived from the colorscheme, and the
//! type, spacing and size scale. See `docs/design.md` for how to use them.
//!
//! Colours come only from highlight groups whose foreground and background
//! are meant to be used together (`Normal`, `NormalFloat`, `Visual`,
//! `CursorLine`, `Search`), plus foreground-only accents (`Function`,
//! `Comment`, diagnostics, `Added`/`Changed`/`Removed`). Everything else is
//! mixed from those, and text is nudged until it's readable on its surface.
//! Groups like `TabLineSel` are not used: their foreground is only readable
//! on their own background, which the GUI doesn't draw.

use gpui::{Hsla, Pixels, Rgba, px, rgb};
use nvim_ui::ui::UiState;

/// The family name of the bundled UI font (Inter; see
/// `scripts/build-ui-font.py`).
/// The font features key hints are drawn with: the UI font's `l` with a
/// tail (Inter's `cv05`, kept in the bundled subset), so a key `l` doesn't
/// read as `I`. Labels keep the plain `l`.
pub fn key_features() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("cv05".into(), 1)]))
}

pub const UI_FAMILY: &str = "Neovim GPUI Sans";
/// The bundled UI font's styles.
pub const BUNDLED_UI_FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/NeovimGPUISans-Regular.ttf"),
    include_bytes!("../assets/fonts/NeovimGPUISans-Italic.ttf"),
    include_bytes!("../assets/fonts/NeovimGPUISans-Medium.ttf"),
    include_bytes!("../assets/fonts/NeovimGPUISans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/NeovimGPUISans-Bold.ttf"),
    include_bytes!("../assets/fonts/NeovimGPUISans-BoldItalic.ttf"),
];
/// UI text size at zoom 0, in pixels.
pub const UI_TEXT: f32 = 13.;

/// Corner radii.
pub const RADIUS_SM: Pixels = px(4.);
pub const RADIUS_ROW: Pixels = px(5.);
pub const RADIUS_POPOVER: Pixels = px(8.);
pub const RADIUS_PALETTE: Pixels = px(10.);

/// The spacing scale (docs/design.md). Prefer these over other values.
#[allow(dead_code)]
pub const SPACE_1: Pixels = px(4.);
#[allow(dead_code)]
pub const SPACE_2: Pixels = px(8.);
#[allow(dead_code)]
pub const SPACE_3: Pixels = px(12.);
#[allow(dead_code)]
pub const SPACE_4: Pixels = px(16.);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    pub dark: bool,
    /// The editor's own background: the base surface, behind everything.
    pub editor_bg: Hsla,
    pub editor_fg: Hsla,
    /// The side surface: docks, tab strips, the status bar.
    pub panel_bg: Hsla,
    pub panel_fg: Hsla,
    /// The raised surface: palettes, menus, popups, toasts, text fields.
    pub raised_bg: Hsla,
    /// Secondary text: descriptions, hints, inactive tabs. At least 4.5:1 on
    /// the side surface.
    pub muted: Hsla,
    /// Hairlines between surfaces.
    pub border: Hsla,
    /// Hairlines around raised surfaces, and focused text fields.
    pub border_strong: Hsla,
    /// Dock tab bars (the side surface).
    pub tabbar_bg: Hsla,
    pub tab_fg: Hsla,
    pub tab_active_bg: Hsla,
    pub tab_active_fg: Hsla,
    /// The focus colour: the active tab's underline, focused selections,
    /// drop indicators, the mode pill, primary buttons.
    pub accent: Hsla,
    /// Text and icons on the accent.
    pub on_accent: Hsla,
    /// The edge of a focused selection.
    pub accent_line: Hsla,
    /// Selected rows where the keyboard is.
    pub selection_bg: Hsla,
    pub selection_fg: Hsla,
    /// Selected rows elsewhere.
    pub selection_inactive_bg: Hsla,
    /// Secondary text (`muted`) on a selected row, focused or not, kept at
    /// 4.5:1 on it.
    pub selection_muted: Hsla,
    pub selection_inactive_muted: Hsla,
    pub hover_bg: Hsla,
    /// Behind the current item of a list (`model:set_current`): a tint of
    /// the accent, with an accent edge at the row's left.
    pub current_bg: Hsla,
    /// Badges, chips and inline code.
    pub badge_bg: Hsla,
    /// Behind the part of a row's text that matched a search or filter
    /// (`gui.match`), with its text colour.
    pub match_bg: Hsla,
    pub match_fg: Hsla,
    pub status_bg: Hsla,
    pub status_fg: Hsla,
    pub ok: Hsla,
    pub warn: Hsla,
    pub error: Hsla,
    pub info: Hsla,
    pub added: Hsla,
    pub changed: Hsla,
    pub removed: Hsla,
    /// Shadow under raised surfaces.
    pub shadow: Hsla,
}

/// Sizes for the current zoom and density.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiMetrics {
    /// Body text.
    pub text: Pixels,
    /// Secondary text: badges, key hints, sources.
    pub small: Pixels,
    /// List and tree rows.
    pub row: Pixels,
    /// Dock tab bars and the Neovim tabline.
    pub tab_bar: Pixels,
    /// The status bar.
    pub status: Pixels,
    /// Rows in palettes and menus.
    pub popup_row: Pixels,
    /// Icons beside text.
    pub icon: Pixels,
    pub compact: bool,
}

impl UiMetrics {
    /// `size` is the UI text size in pixels; `compact` the density.
    pub fn new(size: f32, compact: bool) -> Self {
        let s = size / UI_TEXT;
        let r = |comfortable: f32, compact_px: f32| {
            px((if compact { compact_px } else { comfortable } * s).round())
        };
        UiMetrics {
            text: px(size),
            small: px((size * 0.885).max(9.)),
            row: r(24., 22.),
            tab_bar: r(36., 30.),
            status: r(26., 24.),
            popup_row: r(28., 24.),
            icon: px((size * 1.15).round()),
            compact,
        }
    }
}

impl Default for UiMetrics {
    fn default() -> Self {
        UiMetrics::new(UI_TEXT, false)
    }
}

/// What the user set in `g:neovim_gpui` for the UI's look.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UiSettings {
    /// `ui_font`: a family name; the bundled one when unset.
    pub font: Option<String>,
    /// `ui_font_size`, in pixels.
    pub size: Option<f32>,
    /// `density = "compact"`.
    pub compact: bool,
    /// `floats = false`: draw floating windows as Neovim does, without cards.
    pub plain_floats: bool,
    /// `tabs = false`: no buffer tabs, so no strips above the windows.
    pub no_tabs: bool,
}

impl UiSettings {
    pub fn from_config(config: &rmpv::Value) -> Self {
        let get = |k: &str| gui_model::protocol::get(config, k);
        UiSettings {
            font: get("ui_font")
                .and_then(rmpv::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            size: get("ui_font_size")
                .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|i| i as f64)))
                .map(|v| v as f32)
                .filter(|v| *v >= 6.),
            compact: get("density").and_then(rmpv::Value::as_str) == Some("compact"),
            plain_floats: get("floats").and_then(rmpv::Value::as_bool) == Some(false),
            no_tabs: get("tabs").and_then(rmpv::Value::as_bool) == Some(false),
        }
    }

    /// Sizes at `zoom` (points added by Cmd+= / Cmd+-).
    pub fn metrics(&self, zoom: i32) -> UiMetrics {
        let size = (self.size.unwrap_or(UI_TEXT) + zoom as f32).max(8.);
        UiMetrics::new(size, self.compact)
    }

    /// The family to ask for. "Inter", which the docs called the bundled
    /// font, names it too, so it needn't be installed (#304).
    pub fn family(&self) -> String {
        match self.font.as_deref() {
            None => UI_FAMILY.to_string(),
            Some(f) if f.eq_ignore_ascii_case("Inter") => UI_FAMILY.to_string(),
            Some(f) => f.to_string(),
        }
    }
}

fn hsla(c: u32) -> Hsla {
    rgb(c).into()
}

/// `a` moved toward `b` by `t` (0 is `a`, 1 is `b`).
pub fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b): (Rgba, Rgba) = (a.into(), b.into());
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

/// `c` with its opacity multiplied by `a`.
pub fn alpha(mut c: Hsla, a: f32) -> Hsla {
    c.a *= a;
    c
}

/// WCAG relative luminance.
pub fn luminance(c: Hsla) -> f32 {
    let c: Rgba = c.into();
    let lin = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG contrast ratio between two opaque colours.
pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `fg`, moved toward white or black (away from `bg`) until it has at least
/// `min` contrast on `bg`.
pub fn readable(fg: Hsla, bg: Hsla, min: f32) -> Hsla {
    let target = if luminance(bg) < 0.4 {
        hsla(0xffffff)
    } else {
        hsla(0x000000)
    };
    let mut c = fg;
    for _ in 0..24 {
        if contrast(c, bg) >= min {
            break;
        }
        c = mix(c, target, 0.12);
    }
    c
}

/// Like [`readable`], for a mid-tone `bg` where moving away from it one way
/// can't reach `min`: then it goes the other way.
pub fn readable_either(fg: Hsla, bg: Hsla, min: f32) -> Hsla {
    let c = readable(fg, bg, min);
    if contrast(c, bg) >= min {
        return c;
    }
    let target = if luminance(bg) < 0.4 {
        hsla(0x000000)
    } else {
        hsla(0xffffff)
    };
    let mut c = fg;
    for _ in 0..24 {
        if contrast(c, bg) >= min {
            break;
        }
        c = mix(c, target, 0.12);
    }
    c
}

/// `c`, moved toward white or black (away from `other`) until the two
/// differ by at least `min` contrast, for a fill that must show on another.
fn distinct(c: Hsla, other: Hsla, min: f32) -> Hsla {
    let target = if luminance(c) >= luminance(other) {
        hsla(0xffffff)
    } else {
        hsla(0x000000)
    };
    let mut out = c;
    for _ in 0..24 {
        if contrast(out, other) >= min {
            break;
        }
        out = mix(out, target, 0.1);
    }
    out
}

/// Text for a filled background `bg` (a pill, a badge, a button): the
/// editor's background when it reads well on it, else black or white.
pub fn on_color(bg: Hsla, chrome: Chrome) -> Hsla {
    let (black, white) = (hsla(0x000000), hsla(0xffffff));
    if contrast(chrome.editor_bg, bg) >= 4.5 {
        chrome.editor_bg
    } else if contrast(black, bg) > contrast(white, bg) {
        black
    } else {
        white
    }
}

impl Chrome {
    pub fn from_ui(ui: &UiState) -> Self {
        let defaults = ui.colors(0);
        // A group's colours if the colorscheme defines it (Neovim tells us
        // about the built-in groups it uses), else None.
        let group = |name: &str| {
            let id = ui.group_hl(name);
            (id != 0).then(|| ui.colors(id))
        };
        let fg_of = |names: &[&str]| {
            names.iter().find_map(|n| {
                let id = ui.group_hl(n);
                (id != 0)
                    .then(|| ui.colors(id))
                    .filter(|c| c.fg != defaults.fg)
                    .map(|c| hsla(c.fg))
            })
        };
        let bg_of = |name: &str| {
            group(name)
                .map(|c| hsla(c.bg))
                .filter(|&c| c != hsla(defaults.bg))
        };
        Chrome::derive(Source {
            fg: hsla(defaults.fg),
            bg: hsla(defaults.bg),
            float_bg: bg_of("NormalFloat"),
            visual_bg: bg_of("Visual"),
            cursorline_bg: bg_of("CursorLine"),
            search_bg: bg_of("Search").or_else(|| bg_of("IncSearch")),
            accent: fg_of(&["Function", "Directory", "Title", "Special"]),
            comment: fg_of(&["Comment", "NonText"]),
            ok: fg_of(&["DiagnosticOk", "DiagnosticHint", "String"]),
            warn: fg_of(&["DiagnosticWarn", "WarningMsg"]),
            error: fg_of(&["DiagnosticError", "ErrorMsg"]),
            info: fg_of(&["DiagnosticInfo", "Function"]),
            added: fg_of(&["Added", "diffAdded", "GitSignsAdd", "String"]),
            changed: fg_of(&["Changed", "diffChanged", "GitSignsChange", "Type"]),
            removed: fg_of(&["Removed", "diffRemoved", "GitSignsDelete", "ErrorMsg"]),
        })
    }

    /// The tokens for a colorscheme, from the few colours we trust.
    pub fn derive(s: Source) -> Self {
        let (fg, bg) = (s.fg, s.bg);
        let dark = luminance(bg) < 0.4;
        let black = hsla(0x000000);
        let white = hsla(0xffffff);
        // The side surface: NormalFloat when it's a close neighbour of the
        // editor's background (as most schemes make it), else a small step
        // from the editor toward it, or darker/lighter.
        let panel_bg = match s.float_bg {
            Some(f) if (luminance(f) - luminance(bg)).abs() < 0.06 => f,
            Some(f) => mix(bg, f, 0.35),
            None => mix(
                bg,
                if dark { black } else { white },
                if dark { 0.18 } else { 0.35 },
            ),
        };
        let raised_bg = if dark {
            mix(bg, fg, 0.07)
        } else {
            mix(bg, white, 0.75)
        };
        let panel_fg = readable(fg, panel_bg, 7.);
        let muted = readable(
            s.comment.unwrap_or_else(|| mix(fg, panel_bg, 0.45)),
            panel_bg,
            4.5,
        );
        let accent = readable(s.accent.unwrap_or(fg), panel_bg, 3.);
        let on_accent = if contrast(bg, accent) >= 4.5 {
            bg
        } else if contrast(black, accent) > contrast(white, accent) {
            black
        } else {
            white
        };
        let visual = s.visual_bg.unwrap_or_else(|| mix(panel_bg, accent, 0.25));
        let selection_bg = mix(visual, accent, 0.12);
        // Matches: the scheme's search background, which it designed to
        // stand out from text and selections (a quarter of the way to the
        // panel, so a list full of matches isn't loud), else the
        // selection's colour pushed toward the accent. Either way it's kept
        // apart from the panel and the selection, so a match in a selected
        // row shows.
        let match_bg = s
            .search_bg
            .map(|c| mix(c, panel_bg, 0.25))
            .unwrap_or_else(|| mix(visual, accent, 0.45));
        let match_bg = distinct(distinct(match_bg, selection_bg, 1.5), panel_bg, 1.3);
        let selection_inactive_bg = s
            .cursorline_bg
            .map_or_else(|| mix(panel_bg, fg, 0.1), |c| mix(panel_bg, c, 0.85));
        // The current item: a tint of the accent, kept apart from the panel
        // (so it shows) and from the selection (so the two don't read as
        // one).
        let current_bg = distinct(
            mix(panel_bg, accent, if dark { 0.12 } else { 0.15 }),
            panel_bg,
            1.12,
        );
        // Chips and inline code: a step toward the text (from the raised
        // surface in a dark scheme, from the panel in a light one, where
        // the raised surface is lighter than the panel), kept apart from
        // the panel they sit on.
        let badge_bg = if dark {
            distinct(mix(raised_bg, fg, 0.12), panel_bg, 1.15)
        } else {
            distinct(mix(panel_bg, fg, 0.1), panel_bg, 1.15)
        };
        let signal =
            |c: Option<Hsla>, fallback: u32| readable(c.unwrap_or(hsla(fallback)), panel_bg, 3.);
        Chrome {
            dark,
            editor_bg: bg,
            editor_fg: fg,
            panel_bg,
            panel_fg,
            raised_bg,
            muted,
            border: mix(panel_bg, fg, if dark { 0.1 } else { 0.14 }),
            border_strong: mix(panel_bg, fg, if dark { 0.2 } else { 0.24 }),
            tabbar_bg: panel_bg,
            tab_fg: muted,
            tab_active_bg: bg,
            tab_active_fg: panel_fg,
            accent,
            on_accent,
            accent_line: mix(visual, accent, 0.55),
            selection_bg,
            selection_fg: readable(fg, selection_bg, 4.5),
            selection_inactive_bg,
            selection_muted: readable_either(muted, selection_bg, 4.5),
            selection_inactive_muted: readable_either(muted, selection_inactive_bg, 4.5),
            hover_bg: mix(panel_bg, fg, 0.07),
            current_bg,
            badge_bg,
            match_bg,
            match_fg: readable_either(fg, match_bg, 4.5),
            status_bg: panel_bg,
            status_fg: muted,
            ok: signal(s.ok, 0x3fb950),
            warn: signal(s.warn, 0xd29922),
            error: signal(s.error, 0xf85149),
            info: signal(s.info, 0x58a6ff),
            added: signal(s.added, 0x3fb950),
            changed: signal(s.changed, 0xd29922),
            removed: signal(s.removed, 0xf85149),
            shadow: alpha(black, if dark { 0.45 } else { 0.16 }),
        }
    }
}

/// The colorscheme colours [`Chrome`] is derived from.
#[derive(Debug, Clone, Copy)]
pub struct Source {
    pub fg: Hsla,
    pub bg: Hsla,
    pub float_bg: Option<Hsla>,
    pub visual_bg: Option<Hsla>,
    pub cursorline_bg: Option<Hsla>,
    /// `Search`'s background (or `IncSearch`'s).
    pub search_bg: Option<Hsla>,
    pub accent: Option<Hsla>,
    pub comment: Option<Hsla>,
    pub ok: Option<Hsla>,
    pub warn: Option<Hsla>,
    pub error: Option<Hsla>,
    pub info: Option<Hsla>,
    pub added: Option<Hsla>,
    pub changed: Option<Hsla>,
    pub removed: Option<Hsla>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(c: u32) -> Option<Hsla> {
        Some(hsla(c))
    }

    fn scheme(fg: u32, bg: u32, float: u32, visual: u32, accent: u32, comment: u32) -> Source {
        Source {
            fg: hsla(fg),
            bg: hsla(bg),
            float_bg: h(float),
            visual_bg: h(visual),
            cursorline_bg: None,
            search_bg: None,
            accent: h(accent),
            comment: h(comment),
            ok: None,
            warn: None,
            error: None,
            info: None,
            added: None,
            changed: None,
            removed: None,
        }
    }

    /// tokyonight (moon), tokyonight-day and Neovim's default scheme.
    fn schemes() -> Vec<Source> {
        vec![
            Source {
                search_bg: h(0x3e68d7),
                ..scheme(0xc8d3f5, 0x222436, 0x1e2030, 0x2d3f76, 0x82aaff, 0x636da6)
            },
            Source {
                search_bg: h(0x7890dd),
                ..scheme(0x3760bf, 0xe1e2e7, 0xd0d5e3, 0xb7c1e3, 0x2e7de9, 0x848cb5)
            },
            Source {
                search_bg: h(0x6b5300),
                ..scheme(0xe0e2ea, 0x14161b, 0x07080d, 0x4f5258, 0x8cf8f7, 0x9b9ea4)
            },
            // Without a Search background, the match is mixed instead.
            scheme(0xe0e2ea, 0x14161b, 0x07080d, 0x4f5258, 0x8cf8f7, 0x9b9ea4),
            // A scheme that sets almost nothing.
            Source {
                float_bg: None,
                visual_bg: None,
                accent: None,
                comment: None,
                ..scheme(0x000000, 0xffffff, 0, 0, 0, 0)
            },
        ]
    }

    #[test]
    fn text_is_readable_on_its_surface() {
        for s in schemes() {
            let c = Chrome::derive(s);
            assert!(contrast(c.panel_fg, c.panel_bg) >= 7., "{s:?}");
            assert!(contrast(c.tab_active_fg, c.tabbar_bg) >= 4.5, "{s:?}");
            assert!(contrast(c.muted, c.panel_bg) >= 4.5, "{s:?}");
            assert!(contrast(c.muted, c.tabbar_bg) >= 4.5, "{s:?}");
            assert!(contrast(c.selection_fg, c.selection_bg) >= 4.5, "{s:?}");
            assert!(contrast(c.on_accent, c.accent) >= 3., "{s:?}");
            assert!(contrast(c.accent, c.panel_bg) >= 3., "{s:?}");
            assert!(contrast(c.match_fg, c.match_bg) >= 4.5, "{s:?}");
            // Secondary text on selected rows.
            assert!(contrast(c.selection_muted, c.selection_bg) >= 4.5, "{s:?}");
            assert!(
                contrast(c.selection_inactive_muted, c.selection_inactive_bg) >= 4.5,
                "{s:?}"
            );
        }
    }

    #[test]
    #[ignore = "prints the derived match colours"]
    fn print_match_colours() {
        let hex = |c: Hsla| {
            let c: Rgba = c.into();
            format!(
                "#{:02x}{:02x}{:02x}",
                (c.r * 255.).round() as u8,
                (c.g * 255.).round() as u8,
                (c.b * 255.).round() as u8
            )
        };
        for s in schemes() {
            let c = Chrome::derive(s);
            eprintln!(
                "panel {} sel {} match {} on {} ({:.1}:1; {:.2} vs panel, {:.2} vs sel)",
                hex(c.panel_bg),
                hex(c.selection_bg),
                hex(c.match_bg),
                hex(c.match_fg),
                contrast(c.match_fg, c.match_bg),
                contrast(c.match_bg, c.panel_bg),
                contrast(c.match_bg, c.selection_bg),
            );
        }
    }

    #[test]
    #[ignore = "prints the derived row and chip colours"]
    fn print_row_colours() {
        let hex = |c: Hsla| {
            let c: Rgba = c.into();
            format!(
                "#{:02x}{:02x}{:02x}",
                (c.r * 255.).round() as u8,
                (c.g * 255.).round() as u8,
                (c.b * 255.).round() as u8
            )
        };
        for s in schemes() {
            let c = Chrome::derive(s);
            eprintln!(
                "panel {} hover {} sel {} current {} ({:.2} vs panel, {:.2} vs sel, {:.2} vs hover) badge {} ({:.2} vs panel)",
                hex(c.panel_bg),
                hex(c.hover_bg),
                hex(c.selection_bg),
                hex(c.current_bg),
                contrast(c.current_bg, c.panel_bg),
                contrast(c.current_bg, c.selection_bg),
                contrast(c.current_bg, c.hover_bg),
                hex(c.badge_bg),
                contrast(c.badge_bg, c.panel_bg),
            );
        }
    }

    #[test]
    fn the_current_row_and_chips_show_on_the_panel() {
        for s in schemes() {
            let c = Chrome::derive(s);
            assert!(contrast(c.current_bg, c.panel_bg) >= 1.12, "{s:?}");
            assert!(contrast(c.current_bg, c.selection_bg) >= 1.2, "{s:?}");
            assert!(contrast(c.panel_fg, c.current_bg) >= 4.5, "{s:?}");
            assert!(
                contrast(readable_either(c.muted, c.current_bg, 4.5), c.current_bg) >= 4.5,
                "{s:?}"
            );
            assert!(contrast(c.badge_bg, c.panel_bg) >= 1.15, "{s:?}");
            assert!(contrast(c.panel_fg, c.badge_bg) >= 4.5, "{s:?}");
        }
    }

    /// Coloured chunks (`gui.added`, `gui.error`, ...) on a selected row
    /// are passed through `readable_either` (`elements::styled_on`).
    #[test]
    fn status_colours_stay_readable_on_selected_rows() {
        for s in schemes() {
            let c = Chrome::derive(s);
            for fill in [c.selection_bg, c.selection_inactive_bg, c.current_bg] {
                for fg in [
                    c.added, c.removed, c.changed, c.ok, c.warn, c.error, c.info, c.accent,
                ] {
                    let shown = readable_either(fg, fill, 4.5);
                    assert!(contrast(shown, fill) >= 4.5, "{s:?}");
                }
            }
        }
    }

    #[test]
    fn matches_show_on_the_panel_and_in_a_selection() {
        for s in schemes() {
            let c = Chrome::derive(s);
            assert!(contrast(c.match_bg, c.panel_bg) >= 1.3, "{s:?}");
            assert!(contrast(c.match_bg, c.selection_bg) >= 1.5, "{s:?}");
            assert!(contrast(c.match_bg, c.hover_bg) >= 1.2, "{s:?}");
        }
    }

    #[test]
    fn surfaces_stay_close_to_the_editor() {
        for s in schemes() {
            let c = Chrome::derive(s);
            assert!(
                (luminance(c.panel_bg) - luminance(c.editor_bg)).abs() < 0.12,
                "{s:?}"
            );
        }
    }

    #[test]
    fn readable_moves_away_from_the_background() {
        let bg = hsla(0x1e2030);
        // tokyonight's TabLineSel foreground, which used to vanish.
        let fixed = readable(hsla(0x1b1d2b), bg, 4.5);
        assert!(contrast(fixed, bg) >= 4.5);
        assert!(luminance(fixed) > luminance(bg));
    }

    #[test]
    fn settings_from_config() {
        let v = rmpv::Value::Map(vec![
            ("ui_font".into(), "IBM Plex Sans".into()),
            ("ui_font_size".into(), 14.into()),
            ("density".into(), "compact".into()),
        ]);
        let s = UiSettings::from_config(&v);
        assert_eq!(s.family(), "IBM Plex Sans");
        let m = s.metrics(2);
        assert_eq!(m.text, px(16.));
        assert!(m.compact);
        assert_eq!(UiSettings::default().family(), UI_FAMILY);
    }

    /// "Inter" is the bundled font, installed or not (#304).
    #[test]
    fn inter_names_the_bundled_ui_font() {
        for name in ["Inter", "inter", UI_FAMILY] {
            let v = rmpv::Value::Map(vec![("ui_font".into(), name.into())]);
            assert_eq!(UiSettings::from_config(&v).family(), UI_FAMILY, "{name}");
        }
    }
}
