//! The built-in status bar items: what Neovim would show on its message line
//! (the mode, pending keys, search count and ruler), which with `ext_messages`
//! has no line of its own.

use nvim_ui::redraw::{StyledChunk, styled_plain};
use nvim_ui::ui::UiState;

/// The built-in items' ids. Like any plugin's item, they show only where
/// the user's layout puts them.
pub const BUILTIN: [&str; 7] = [
    "mode", // Neovim's tab pages, when there's more than one (see `Workspace`).
    "tabpages",
    // The window's title (the current file), which the system title bar
    // would show.
    "title", // Buttons that show and hide the docks.
    "docks", "showcmd", "search", "ruler",
];

/// The text of a built-in item, empty when it has nothing to show. With
/// `ext_messages` off, Neovim's own command line row shows all of these.
pub fn builtin(ui: &UiState, id: &str) -> Vec<StyledChunk> {
    if ui.ext_messages_disabled {
        return Vec::new();
    }
    let chunks: &[StyledChunk] = match id {
        // 'showmode' (and "recording @q").
        "mode" => &ui.showmode,
        // Pending keys mean nothing while the command line has the focus.
        "showcmd" => {
            if ui.active_cmdline().is_some() {
                &[]
            } else {
                &ui.showcmd
            }
        }
        "search" => ui.search_count().map_or(&[], |m| &m.content),
        // Neovim pads the ruler to 18 columns ("84,1          12%"), which
        // in a bar only leaves a hole between the position and the percentage.
        "ruler" => return squeeze(trim(&ui.ruler)),
        _ => &[],
    };
    trim(chunks)
}

/// Runs of spaces inside the text cut to two.
fn squeeze(mut chunks: Vec<StyledChunk>) -> Vec<StyledChunk> {
    for chunk in &mut chunks {
        let mut out = String::with_capacity(chunk.text.len());
        let mut spaces = 0;
        for ch in chunk.text.chars() {
            spaces = if ch == ' ' { spaces + 1 } else { 0 };
            if spaces <= 2 {
                out.push(ch);
            }
        }
        chunk.text = out;
    }
    chunks
}

/// What kind of mode Neovim is in, for the mode pill's colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ModeKind {
    Normal,
    Insert,
    Visual,
    Replace,
    Command,
}

pub fn mode_kind(ui: &UiState) -> ModeKind {
    let m = ui.mode.as_str();
    if m.starts_with("cmdline") {
        ModeKind::Command
    } else if m.starts_with("insert") {
        ModeKind::Insert
    } else if m.starts_with("visual") || m == "select" {
        ModeKind::Visual
    } else if m.starts_with("replace") {
        ModeKind::Replace
    } else {
        ModeKind::Normal
    }
}

/// The mode pill's label (`NORMAL`, `INSERT`, `VISUAL LINE`, ...) and what
/// else 'showmode' says (`recording @q`). Neovim's own words win, since
/// they tell visual line from block; the mode name fills in when it says
/// nothing (normal mode). Both are empty when 'showmode' is off or
/// `ext_messages` is.
pub fn mode_label(ui: &UiState) -> (String, String) {
    if ui.ext_messages_disabled {
        return (String::new(), String::new());
    }
    let text = styled_plain(&ui.showmode);
    let text = text.lines().next().unwrap_or("");
    let (mut label, mut rest) = (String::new(), text.trim().to_string());
    if let Some(start) = text.find("--")
        && let Some(len) = text[start + 2..].find("--")
    {
        label = text[start + 2..start + 2 + len].trim().to_string();
        rest = format!("{}{}", &text[..start], &text[start + 4 + len..])
            .trim()
            .to_string();
    }
    // Neovim waits for a key ("Press any key to continue"): say so rather
    // than NORMAL, as its own mode() does ("r").
    let waiting = ui
        .cmdlines
        .values()
        .any(|c| c.firstc.is_empty() && c.prompt.starts_with("Press any key"));
    if label.is_empty() && waiting {
        label = "PROMPT".to_string();
    }
    if label.is_empty() {
        label = match mode_kind(ui) {
            ModeKind::Command => "COMMAND",
            ModeKind::Insert => "INSERT",
            ModeKind::Visual => "VISUAL",
            ModeKind::Replace => "REPLACE",
            ModeKind::Normal if ui.mode == "operator" => "PENDING",
            ModeKind::Normal if ui.mode.is_empty() => "",
            ModeKind::Normal => "NORMAL",
        }
        .to_string();
    }
    (label, rest)
}

/// The mode pill's label, its rest and its kind: a panel's own mode
/// (`NORMAL` or `INSERT`, in Neovim's words) while it has the keyboard,
/// else Neovim's ([`mode_label`]).
pub fn mode_pill(ui: &UiState, panel: Option<ModeKind>) -> (String, String, ModeKind) {
    match panel {
        Some(kind) if !ui.ext_messages_disabled => {
            let label = if kind == ModeKind::Insert {
                "INSERT"
            } else {
                "NORMAL"
            };
            (label.to_string(), String::new(), kind)
        }
        _ => {
            let (label, rest) = mode_label(ui);
            (label, rest, mode_kind(ui))
        }
    }
}

/// Drop the padding Neovim adds for its own fixed-width columns, and
/// anything that's only spaces.
fn trim(chunks: &[StyledChunk]) -> Vec<StyledChunk> {
    if styled_plain(chunks).trim().is_empty() {
        return Vec::new();
    }
    let mut out = chunks.to_vec();
    if let Some(first) = out.first_mut() {
        first.text = first.text.trim_start().to_string();
    }
    if let Some(last) = out.last_mut() {
        last.text = last.text.trim_end().to_string();
    }
    // Only the first line: a multi-line showmode would break the bar.
    for chunk in &mut out {
        if let Some(i) = chunk.text.find('\n') {
            chunk.text.truncate(i);
        }
    }
    out.retain(|c| !c.text.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(text: &str) -> StyledChunk {
        StyledChunk {
            hl: 0,
            text: text.into(),
        }
    }

    fn ui_with(mode: &str, showmode: &str) -> UiState {
        let mut ui = UiState::new();
        ui.mode = mode.into();
        ui.showmode = vec![chunk(showmode)];
        ui
    }

    #[test]
    fn a_panel_shows_its_own_mode() {
        // Neovim is in insert mode, but a panel has the keyboard.
        let ui = ui_with("insert", "-- INSERT --");
        assert_eq!(
            mode_pill(&ui, Some(ModeKind::Normal)),
            ("NORMAL".into(), "".into(), ModeKind::Normal)
        );
        assert_eq!(
            mode_pill(&ui, Some(ModeKind::Insert)),
            ("INSERT".into(), "".into(), ModeKind::Insert)
        );
        // Back in the editor: Neovim's own.
        assert_eq!(
            mode_pill(&ui, None),
            ("INSERT".into(), "".into(), ModeKind::Insert)
        );
    }

    #[test]
    fn mode_labels() {
        let l = |m, s| mode_label(&ui_with(m, s));
        assert_eq!(l("normal", ""), ("NORMAL".into(), "".into()));
        assert_eq!(l("insert", "-- INSERT --"), ("INSERT".into(), "".into()));
        assert_eq!(
            l("visual", "-- VISUAL LINE --"),
            ("VISUAL LINE".into(), "".into())
        );
        assert_eq!(
            l("insert", "-- INSERT --recording @q"),
            ("INSERT".into(), "recording @q".into())
        );
        assert_eq!(
            l("normal", "recording @q"),
            ("NORMAL".into(), "recording @q".into())
        );
        assert_eq!(l("cmdline_normal", ""), ("COMMAND".into(), "".into()));
        let mut ui = ui_with("normal", "");
        ui.cmdlines.insert(
            1,
            nvim_ui::ui::Cmdline {
                prompt: "Press any key to continue".into(),
                ..Default::default()
            },
        );
        assert_eq!(mode_label(&ui), ("PROMPT".into(), "".into()));
    }

    #[test]
    fn trims_padding_and_blank_items() {
        assert!(trim(&[chunk("   ")]).is_empty());
        let t = trim(&[chunk("  1,1 "), chunk("  All  ")]);
        assert_eq!(styled_plain(&t), "1,1   All");
    }

    #[test]
    fn squeezes_the_rulers_padding() {
        let t = squeeze(trim(&[chunk("  84,1          12% ")]));
        assert_eq!(styled_plain(&t), "84,1  12%");
    }
}
