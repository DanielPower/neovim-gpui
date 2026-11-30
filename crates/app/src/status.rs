//! The built-in status bar items: what Neovim would show on its message line
//! (the mode, pending keys, search count and ruler), which with `ext_messages`
//! has no line of its own.

use nvim_ui::redraw::{StyledChunk, styled_plain};
use nvim_ui::ui::UiState;

/// Built-in items as `(id, align, priority)`. They can be moved and reordered
/// like any plugin's item.
pub const BUILTIN: [(&str, gui_model::layout::Align, i64); 7] = [
    ("mode", gui_model::layout::Align::Left, 0),
    // Neovim's tab pages, when there's more than one (see `Workspace`).
    ("layouts", gui_model::layout::Align::TopLeft, 10),
    // The window's title (the current file), which the system title bar
    // would show.
    ("title", gui_model::layout::Align::TopCenter, 0),
    // Buttons that show and hide the docks.
    ("docks", gui_model::layout::Align::TopRight, 0),
    ("showcmd", gui_model::layout::Align::Right, 30),
    ("search", gui_model::layout::Align::Right, 20),
    ("ruler", gui_model::layout::Align::Right, 10),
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
        // Pending keys mean nothing while the command line has the focus, and
        // Neovim leaves the key that dismissed a hit-enter prompt in showcmd
        // when that key brings up another prompt.
        "showcmd" => {
            let at_prompt = ui.messages.iter().any(|m| m.kind == "return_prompt");
            if ui.active_cmdline().is_some() || at_prompt {
                &[]
            } else {
                &ui.showcmd
            }
        }
        "search" => ui.search_count().map_or(&[], |m| &m.content),
        "ruler" => &ui.ruler,
        _ => &[],
    };
    trim(chunks)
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
    }

    #[test]
    fn trims_padding_and_blank_items() {
        assert!(trim(&[chunk("   ")]).is_empty());
        let t = trim(&[chunk("  1,1 "), chunk("  All  ")]);
        assert_eq!(styled_plain(&t), "1,1   All");
    }
}
