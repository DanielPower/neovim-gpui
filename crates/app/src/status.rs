//! The built-in status bar items: what Neovim would show on its message line
//! (the mode, pending keys, search count and ruler), which with `ext_messages`
//! has no line of its own.

use nvim_ui::redraw::{StyledChunk, styled_plain};
use nvim_ui::ui::UiState;

/// The built-in items' ids. Like any plugin's item, they show only where
/// the user's layout puts them, except that the mode, pending keys and
/// search count fall back to the bottom of the editor ([`Unlisted`]).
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

/// The mode pill's colour.
pub fn mode_color(kind: ModeKind, chrome: &crate::theme::Chrome) -> gpui::Hsla {
    match kind {
        ModeKind::Insert => chrome.ok,
        ModeKind::Visual => chrome.warn,
        ModeKind::Replace => chrome.error,
        ModeKind::Command => chrome.info,
        ModeKind::Normal => chrome.accent,
    }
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
    let (mut label, rest) = split_showmode(ui);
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

/// 'showmode' split into the mode (`VISUAL LINE`, from "-- VISUAL LINE --")
/// and the rest (`recording @q`), each empty when Neovim doesn't say it.
fn split_showmode(ui: &UiState) -> (String, String) {
    let text = styled_plain(&ui.showmode);
    let text = text.lines().next().unwrap_or("");
    if let Some(start) = text.find("--")
        && let Some(len) = text[start + 2..].find("--")
    {
        let label = text[start + 2..start + 2 + len].trim().to_string();
        let rest = format!("{}{}", &text[..start], &text[start + 4 + len..]);
        return (label, rest.trim().to_string());
    }
    (String::new(), text.trim().to_string())
}

/// Which of Neovim's message line pieces the layout has no item for. Those
/// show at the bottom of the editor instead ([`message_line`]), where
/// Neovim's own message line would have them, so a window with no layout
/// (or no status bar) still says "recording @q" (#222). A piece the layout
/// lists shows only in its item.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Unlisted {
    /// `mode`: 'showmode' and "recording @q".
    pub mode: bool,
    /// `showcmd`: pending keys.
    pub showcmd: bool,
    /// `search`: the search count.
    pub search: bool,
}

impl Unlisted {
    /// The pieces whose item `listed` says isn't in the layout (in either
    /// bar).
    pub fn of(listed: impl Fn(&str) -> bool) -> Self {
        Unlisted {
            mode: !listed("mode"),
            showcmd: !listed("showcmd"),
            search: !listed("search"),
        }
    }
}

/// What the editor shows at its bottom for the pieces the layout has no
/// item for: Neovim's own words, so nothing a plain Neovim wouldn't show.
/// Neovim leaves out what 'showmode', 'showcmd' and 'shortmess' S turn
/// off; 'noshowmode' still says "recording @q", as its message line does.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MessageLine {
    /// The mode, as the pill says it (`INSERT`), empty in Normal mode.
    pub mode: String,
    pub kind: Option<ModeKind>,
    /// What else 'showmode' says (`recording @q`).
    pub rest: String,
    /// Pending keys.
    pub showcmd: String,
    /// The search count, `[3/12]`.
    pub search: String,
}

impl MessageLine {
    pub fn is_empty(&self) -> bool {
        self.mode.is_empty()
            && self.rest.is_empty()
            && self.showcmd.is_empty()
            && self.search.is_empty()
    }
}

/// The message line for the pieces in `unlisted`; empty with `ext_messages`
/// off, when Neovim draws them itself. While a panel has the keyboard
/// (`panel`), the mode is the panel's, as the mode item says it
/// ([`mode_pill`]).
pub fn message_line(ui: &UiState, unlisted: Unlisted, panel: Option<ModeKind>) -> MessageLine {
    let mut line = MessageLine::default();
    if ui.ext_messages_disabled {
        return line;
    }
    if unlisted.mode {
        (line.mode, line.rest) = split_showmode(ui);
        if let Some(kind) = panel {
            line.mode = panel_label(kind).to_string();
            line.kind = Some(kind);
        } else if !line.mode.is_empty() {
            line.kind = Some(mode_kind(ui));
        }
    }
    let plain = |id| styled_plain(&builtin(ui, id));
    if unlisted.showcmd {
        line.showcmd = plain("showcmd");
    }
    if unlisted.search {
        // Neovim pads the count out to the right of the pattern.
        line.search = styled_plain(&squeeze(builtin(ui, "search")));
    }
    line
}

/// The mode pill's label, its rest and its kind: a panel's own mode
/// (`NORMAL` or `INSERT`, in Neovim's words) while it has the keyboard,
/// else Neovim's ([`mode_label`]).
pub fn mode_pill(ui: &UiState, panel: Option<ModeKind>) -> (String, String, ModeKind) {
    match panel {
        Some(kind) if !ui.ext_messages_disabled => {
            (panel_label(kind).to_string(), String::new(), kind)
        }
        _ => {
            let (label, rest) = mode_label(ui);
            (label, rest, mode_kind(ui))
        }
    }
}

/// A panel's mode, in Neovim's words.
fn panel_label(kind: ModeKind) -> &'static str {
    if kind == ModeKind::Insert {
        "INSERT"
    } else {
        "NORMAL"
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
    fn unlisted_pieces_go_to_the_message_line() {
        let mut ui = ui_with("insert", "-- INSERT --recording @q");
        ui.showcmd = vec![chunk("2d        ")];
        ui.messages.push(nvim_ui::ui::Message {
            kind: "search_count".into(),
            content: nvim_ui::ui::MessageText::from_iter([chunk("/include      [2/89]")]),
            id: None,
            serial: 1,
            count: 1,
            typed: false,
        });
        fn line(ui: &UiState, listed: &[&str]) -> MessageLine {
            message_line(ui, Unlisted::of(|id| listed.contains(&id)), None)
        }

        // No layout, or no status bar: all of it, as Neovim says it.
        let all = line(&ui, &[]);
        assert_eq!(
            all,
            MessageLine {
                mode: "INSERT".into(),
                kind: Some(ModeKind::Insert),
                rest: "recording @q".into(),
                showcmd: "2d".into(),
                search: "/include  [2/89]".into(),
            }
        );
        // A listed item has it, and the message line doesn't.
        let some = line(&ui, &["mode", "search", "ruler"]);
        assert_eq!((some.mode.as_str(), some.rest.as_str()), ("", ""));
        assert_eq!((some.showcmd.as_str(), some.search.as_str()), ("2d", ""));
        assert!(line(&ui, &["mode", "showcmd", "search"]).is_empty());

        // Normal mode with nothing pending says nothing ('noshowmode' too),
        // but recording still shows.
        let mut quiet = ui_with("normal", "");
        assert!(message_line(&quiet, Unlisted::of(|_| false), None).is_empty());
        quiet.showmode = vec![chunk("recording @q")];
        let rec = message_line(&quiet, Unlisted::of(|_| false), None);
        assert_eq!((rec.mode.as_str(), rec.rest.as_str()), ("", "recording @q"));
        assert_eq!(rec.kind, None);

        // A panel with the keyboard: its mode, not Neovim's (#262), and
        // recording still shows.
        let panel = message_line(&ui, Unlisted::of(|_| false), Some(ModeKind::Normal));
        assert_eq!(
            (panel.mode.as_str(), panel.kind, panel.rest.as_str()),
            ("NORMAL", Some(ModeKind::Normal), "recording @q")
        );
        let typing = message_line(&quiet, Unlisted::of(|_| false), Some(ModeKind::Insert));
        assert_eq!(
            (typing.mode.as_str(), typing.kind),
            ("INSERT", Some(ModeKind::Insert))
        );
        // The mode item has it: the message line doesn't.
        let listed = message_line(&ui, Unlisted::of(|id| id == "mode"), Some(ModeKind::Normal));
        assert_eq!(listed.mode, "");

        // Pending keys mean nothing while the command line is open.
        ui.cmdlines.insert(1, Default::default());
        assert_eq!(line(&ui, &[]).showcmd, "");

        // With `ext_messages` off Neovim draws them itself.
        ui.ext_messages_disabled = true;
        assert!(line(&ui, &[]).is_empty());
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

    /// The Lua runtime's list of built-in items (`BUILTIN_ITEMS` in
    /// options.lua), which the "Did you mean ...?" warning and
    /// :checkhealth check a bar's ids against, is [`BUILTIN`] plus the items
    /// the runtime's own Lua makes with `status_item` (#326). Those two
    /// aren't drawn by Rust, but a user's layout names them as it names
    /// built-in items, and `progress` is only made once there's progress
    /// to show, so the list must have them.
    #[test]
    fn the_lua_runtimes_builtin_items_are_these_and_its_own() {
        let runtime = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../nvim-ui/runtime/lua/neovim_gpui/"
        );
        let read = |file: &str| std::fs::read_to_string(format!("{runtime}{file}")).expect(file);
        // The items the runtime's Lua makes, and the code that makes each.
        let made_in_lua = [
            ("progress", "progress.lua", "local ITEM = \"progress\""),
            ("project", "init.lua", "M.status_item({ id = \"project\" })"),
        ];
        for (id, file, code) in made_in_lua {
            assert!(read(file).contains(code), "{file} makes the {id} item");
        }
        let options = read("options.lua");
        let list = options
            .split_once("M.BUILTIN_ITEMS = {")
            .and_then(|(_, rest)| rest.split_once('}'))
            .expect("options.lua has M.BUILTIN_ITEMS")
            .0;
        let mut lua: Vec<&str> = list
            .split(',')
            .map(|id| id.trim().trim_matches('"'))
            .filter(|id| !id.is_empty())
            .collect();
        let mut expected: Vec<&str> = BUILTIN
            .iter()
            .copied()
            .chain(made_in_lua.iter().map(|(id, ..)| *id))
            .collect();
        lua.sort_unstable();
        expected.sort_unstable();
        assert_eq!(lua, expected, "options.lua's BUILTIN_ITEMS");
    }
}
