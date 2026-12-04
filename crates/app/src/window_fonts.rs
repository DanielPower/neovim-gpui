//! The fonts and UI sizes the whole window draws with.
//!
//! The editor works them out from its resolved font ('guifont'), the UI
//! settings in `g:neovim_gpui` and the zoom, whenever one of those changes,
//! and the rest of the window (the workspace, docks, tabs, status bar,
//! menus) reads the one value instead of asking the editor for each.

use gpui::{Font, Pixels, SharedString};

use crate::renderer::Metrics;
use crate::theme::{UiMetrics, UiSettings};

#[derive(Debug, Clone, PartialEq)]
pub struct WindowFonts {
    /// The proportional font for everything around the editor: tabs, docks,
    /// the status bar, popups. Icons go to the grid's icon font, and
    /// anything else it lacks to the editor's fonts.
    pub ui: Font,
    /// The editor's own (monospace) font, with the icon font the grid uses
    /// first among its fallbacks: for code and data in the UI (see
    /// docs/design.md).
    pub mono: Font,
    /// The editor's font size, zoom included.
    pub mono_size: Pixels,
    /// The family the grid draws icons in: the bundled icon font, or a Nerd
    /// Font from 'guifont'.
    pub icon_family: Option<SharedString>,
    /// UI sizes for the current zoom and density.
    pub ui_metrics: UiMetrics,
    /// The editor's cell size.
    pub cell_width: Pixels,
    pub cell_height: Pixels,
}

impl WindowFonts {
    /// The window's fonts for the editor's `metrics` (its resolved font,
    /// zoom already applied), the user's UI `settings` and the `zoom`.
    pub fn new(metrics: &Metrics, settings: &UiSettings, zoom: i32) -> Self {
        let mono = mono_font(metrics);
        let ui = ui_font(metrics, &mono, settings);
        WindowFonts {
            ui,
            mono,
            mono_size: metrics.settings.size,
            icon_family: metrics.icon_font.as_ref().map(|f| f.family.clone()),
            ui_metrics: settings.metrics(zoom),
            cell_width: metrics.cell_width,
            cell_height: metrics.cell_height,
        }
    }
}

fn mono_font(metrics: &Metrics) -> Font {
    let mut font = metrics.font.clone();
    // Plugins use Nerd Font icons freely; route them to the icon font
    // the grid uses, which the main font's fallbacks may not include.
    if let Some(icon) = &metrics.icon_font {
        let mut list = font
            .fallbacks
            .as_ref()
            .map(|f| f.fallback_list().to_vec())
            .unwrap_or_default();
        if !list.contains(&icon.family.to_string()) {
            list.insert(0, icon.family.to_string());
        }
        font.fallbacks = Some(gpui::FontFallbacks::from_fonts(list));
    }
    font
}

fn ui_font(metrics: &Metrics, mono: &Font, settings: &UiSettings) -> Font {
    let mut list = vec![];
    if let Some(icon) = &metrics.icon_font {
        list.push(icon.family.to_string());
    }
    list.push(mono.family.to_string());
    if let Some(f) = &mono.fallbacks {
        list.extend(f.fallback_list().iter().cloned());
    }
    list.dedup();
    Font {
        family: settings.family().into(),
        features: gpui::FontFeatures::default(),
        fallbacks: Some(gpui::FontFallbacks::from_fonts(list)),
        weight: gpui::FontWeight::NORMAL,
        style: gpui::FontStyle::Normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::FontSettings;
    use gpui::px;

    fn metrics(families: &[&str], icon: Option<&str>, size: f32) -> Metrics {
        let mut font = gpui::font(families[0].to_string());
        if families.len() > 1 {
            font.fallbacks = Some(gpui::FontFallbacks::from_fonts(
                families[1..].iter().map(|f| f.to_string()).collect(),
            ));
        }
        Metrics {
            settings: FontSettings {
                families: families.iter().map(|f| f.to_string()).collect(),
                size: px(size),
                bold: false,
                italic: false,
            },
            linespace: 0,
            font,
            icon_font: icon.map(|i| gpui::font(i.to_string())),
            cell_width: px(8.),
            cell_height: px(17.),
        }
    }

    fn fallbacks(font: &Font) -> Vec<String> {
        font.fallbacks
            .as_ref()
            .map(|f| f.fallback_list().to_vec())
            .unwrap_or_default()
    }

    #[test]
    fn the_icon_font_comes_first_among_the_fallbacks() {
        let m = metrics(&["Mono", "Emoji"], Some("Icons"), 15.);
        let fonts = WindowFonts::new(&m, &UiSettings::default(), 1);
        assert_eq!(fonts.mono.family.as_ref(), "Mono");
        assert_eq!(fallbacks(&fonts.mono), ["Icons", "Emoji"]);
        assert_eq!(fonts.ui.family, UiSettings::default().family());
        // As before WindowFonts: `dedup` drops only repeats side by side,
        // so the icon font is listed again after the editor's font.
        assert_eq!(fallbacks(&fonts.ui), ["Icons", "Mono", "Icons", "Emoji"]);
        assert_eq!(fonts.icon_family.as_deref(), Some("Icons"));
        assert_eq!(fonts.mono_size, px(15.));
        assert_eq!((fonts.cell_width, fonts.cell_height), (px(8.), px(17.)));
    }

    #[test]
    fn without_an_icon_font_the_fallbacks_stay() {
        let m = metrics(&["Mono"], None, 14.);
        let fonts = WindowFonts::new(&m, &UiSettings::default(), 0);
        assert_eq!(fonts.mono, m.font);
        assert_eq!(fonts.icon_family, None);
        assert_eq!(fallbacks(&fonts.ui), ["Mono"]);
    }

    #[test]
    fn ui_sizes_follow_the_zoom_and_settings() {
        let m = metrics(&["Mono"], None, 14.);
        let settings = UiSettings {
            font: Some("Sans".into()),
            size: Some(13.),
            compact: true,
            ..Default::default()
        };
        for zoom in [-3, 0, 4] {
            let fonts = WindowFonts::new(&m, &settings, zoom);
            assert_eq!(fonts.ui.family.as_ref(), "Sans");
            assert_eq!(fonts.ui_metrics, settings.metrics(zoom));
        }
    }
}
