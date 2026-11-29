//! Colours for the parts of the window around the editor (docks, tab bars,
//! status bar), taken from the colorscheme's built-in UI highlight groups so
//! they match it with no setup.

use gpui::{Hsla, Rgba, rgb};
use nvim_ui::ui::UiState;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    /// The editor's own background, for the area behind everything.
    pub editor_bg: Hsla,
    /// Dock panels.
    pub panel_bg: Hsla,
    pub panel_fg: Hsla,
    /// Less important text: descriptions, hints, inactive tabs.
    pub muted: Hsla,
    /// Lines between docks and the editor.
    pub border: Hsla,
    /// Dock tab bars.
    pub tabbar_bg: Hsla,
    pub tab_fg: Hsla,
    pub tab_active_bg: Hsla,
    pub tab_active_fg: Hsla,
    /// The selected tab's underline, drop indicators, focus rings.
    pub accent: Hsla,
    /// Selected rows in lists and hovered buttons.
    pub selection_bg: Hsla,
    pub selection_fg: Hsla,
    pub hover_bg: Hsla,
    pub status_bg: Hsla,
    pub status_fg: Hsla,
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

impl Chrome {
    pub fn from_ui(ui: &UiState) -> Self {
        let defaults = ui.colors(0);
        let editor_bg = hsla(defaults.bg);
        let editor_fg = hsla(defaults.fg);
        // A group's colours if the colorscheme defines it (Neovim tells us
        // about the built-in groups it uses), else None.
        let group = |name: &str| {
            let id = ui.group_hl(name);
            (id != 0).then(|| ui.colors(id))
        };
        let float = group("NormalFloat").unwrap_or(defaults);
        let panel_bg = hsla(float.bg);
        let panel_fg = hsla(float.fg);
        let muted = mix(panel_fg, panel_bg, 0.45);
        let border = group("WinSeparator").or_else(|| group("VertSplit")).map_or(
            mix(editor_fg, editor_bg, 0.75),
            |c| {
                // Softer than a split line, since it runs the window's length.
                mix(hsla(c.fg), editor_bg, 0.55)
            },
        );
        let tab = group("TabLine").unwrap_or(float);
        let fill = group("TabLineFill").unwrap_or(tab);
        let sel = group("TabLineSel").unwrap_or(float);
        let accent = group("PmenuSel")
            .map(|c| hsla(c.bg))
            .filter(|c| *c != panel_bg)
            .unwrap_or(mix(panel_fg, panel_bg, 0.3));
        // Visual, like a selection in the editor: usually a quiet background
        // that keeps the text and icon colours readable.
        let selection = group("Visual").or_else(|| group("PmenuSel"));
        // Not StatusLine: items keep Neovim's colours (ModeMsg, the ruler),
        // which are meant to be read on the editor background.
        let status = group("MsgArea").unwrap_or(defaults);
        Chrome {
            editor_bg,
            panel_bg,
            panel_fg,
            muted,
            border,
            tabbar_bg: hsla(fill.bg),
            tab_fg: mix(hsla(tab.fg), hsla(tab.bg), 0.2),
            tab_active_bg: panel_bg,
            tab_active_fg: hsla(sel.fg),
            accent,
            selection_bg: selection.map_or(mix(panel_fg, panel_bg, 0.8), |c| hsla(c.bg)),
            selection_fg: selection
                .map(|c| hsla(c.fg))
                .filter(|&fg| fg != editor_fg)
                .unwrap_or(panel_fg),
            hover_bg: mix(panel_fg, panel_bg, 0.9),
            status_bg: hsla(status.bg),
            status_fg: hsla(status.fg),
        }
    }
}
