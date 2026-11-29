//! The built-in status bar items: what Neovim would show on its message line
//! (the mode, pending keys, search count and ruler), which with `ext_messages`
//! has no line of its own.

use nvim_ui::redraw::{StyledChunk, styled_plain};
use nvim_ui::ui::UiState;

/// Built-in items as `(id, align, priority)`. They can be moved and reordered
/// like any plugin's item.
pub const BUILTIN: [(&str, gui_model::layout::Align, i64); 4] = [
    ("mode", gui_model::layout::Align::Left, 0),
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

    #[test]
    fn trims_padding_and_blank_items() {
        assert!(trim(&[chunk("   ")]).is_empty());
        let t = trim(&[chunk("  1,1 "), chunk("  All  ")]);
        assert_eq!(styled_plain(&t), "1,1   All");
    }
}
