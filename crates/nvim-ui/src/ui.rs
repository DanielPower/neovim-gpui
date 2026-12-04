//! The UI state Neovim describes through redraw events.
//!
//! [`UiState::apply`] folds [`RedrawEvent`]s into grids, highlights, window
//! placements and cursor state. It knows nothing about pixels or fonts; a
//! frontend reads it after each `flush` and draws it however it likes.

use std::collections::HashMap;

use rmpv::Value;

use crate::redraw::{
    BufferInfo, CursorShape, GridId, Handle, HlAttrs, HlId, ModeInfo, PopupmenuItem, RedrawEvent,
    StyledChunk, StyledText, TabInfo,
};
use crate::scroll::{Viewport, WindowScroll};
use smol_str::SmolStr;

/// The global grid. With `ext_multigrid` it holds what isn't part of a window:
/// statuslines, window separators, and the tabline when Neovim draws it.
pub const GLOBAL_GRID: GridId = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// One grapheme cluster. Empty for the right half of a double-width
    /// character. Inline (no allocation) for anything a cell holds in
    /// practice, so copying cells on redraw and scroll is cheap.
    pub text: SmolStr,
    pub hl: HlId,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            text: SmolStr::new_static(" "),
            hl: 0,
        }
    }
}

impl Cell {
    /// True for the placeholder cell Neovim sends after a double-width character.
    pub fn is_continuation(&self) -> bool {
        self.text.is_empty()
    }
}

#[derive(Debug, Clone, Default)]
pub struct Grid {
    pub width: usize,
    pub height: usize,
    cells: Vec<Cell>,
    /// Per row: whether its text goes on in the next row (`grid_line`'s
    /// `wrap`), one buffer line wrapped over both.
    wraps: Vec<bool>,
}

impl Grid {
    fn new(width: usize, height: usize) -> Self {
        Grid {
            width,
            height,
            cells: vec![Cell::default(); width * height],
            wraps: vec![false; height],
        }
    }

    /// Whether `row`'s text wraps into the next row: both show one buffer
    /// line.
    pub fn wraps(&self, row: usize) -> bool {
        self.wraps.get(row).copied().unwrap_or(false)
    }

    pub fn row(&self, row: usize) -> &[Cell] {
        &self.cells[row * self.width..(row + 1) * self.width]
    }

    pub fn rows(&self) -> impl Iterator<Item = &[Cell]> {
        (0..self.height).map(|r| self.row(r))
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        (row < self.height && col < self.width).then(|| &self.cells[row * self.width + col])
    }

    /// The text of one row, for tests and debugging.
    pub fn row_text(&self, row: usize) -> String {
        self.row(row).iter().map(|c| c.text.as_str()).collect()
    }

    fn resize(&mut self, width: usize, height: usize) {
        // Neovim redraws whatever it needs after a resize; keeping the overlapping
        // region just avoids a flash of blank cells before it does.
        let mut next = Grid::new(width, height);
        for row in 0..height.min(self.height) {
            for col in 0..width.min(self.width) {
                next.cells[row * width + col] = self.cells[row * self.width + col].clone();
            }
            next.wraps[row] = self.wraps[row] && width == self.width;
        }
        *self = next;
    }

    fn clear(&mut self) {
        self.cells.fill(Cell::default());
        self.wraps.fill(false);
    }

    fn put_line(
        &mut self,
        row: usize,
        col_start: usize,
        cells: &[crate::redraw::GridLineCell],
        wrap: bool,
    ) {
        if row >= self.height {
            return;
        }
        let mut col = col_start;
        // The flag means something only for a line drawn to the last column.
        let end = col_start + cells.iter().map(|c| c.repeat as usize).sum::<usize>();
        if end >= self.width {
            self.wraps[row] = wrap;
        }
        for cell in cells {
            for _ in 0..cell.repeat {
                if col >= self.width {
                    return;
                }
                self.cells[row * self.width + col] = Cell {
                    text: cell.text.clone(),
                    hl: cell.hl_id,
                };
                col += 1;
            }
        }
    }

    /// `grid_scroll`: move the region `[top, bot) x [left, right)` up by `rows`
    /// (down if negative). Rows that scroll in are left as they were; Neovim
    /// follows up with `grid_line` events for them.
    fn scroll(&mut self, top: usize, bot: usize, left: usize, right: usize, rows: i64) {
        let (bot, right) = (bot.min(self.height), right.min(self.width));
        if top >= bot || left >= right || rows == 0 {
            return;
        }
        let shift = rows.unsigned_abs() as usize;
        if shift >= bot - top {
            return;
        }
        let copy_row = |grid: &mut Grid, dst: usize, src: usize| {
            for col in left..right {
                grid.cells[dst * grid.width + col] = grid.cells[src * grid.width + col].clone();
            }
            // Part of a row (a window beside another on the global grid)
            // moves without its flag, which belongs to the whole row.
            grid.wraps[dst] = left == 0 && right == grid.width && grid.wraps[src];
        };
        if rows > 0 {
            for dst in top..bot - shift {
                copy_row(self, dst, dst + shift);
            }
        } else {
            for dst in (top + shift..bot).rev() {
                copy_row(self, dst, dst - shift);
            }
        }
    }
}

/// Where a grid is shown, in cells of the global grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placement {
    /// A regular window in the layout.
    Window { win: Handle, row: u64, col: u64 },
    /// A floating window, already resolved to a top-left position.
    Float {
        win: Handle,
        row: f64,
        col: f64,
        zindex: u64,
        /// Order among floats of the same z-index (see `compindex`).
        compindex: u64,
        /// Which corner Neovim anchored it by: the bottom (`S*`) and/or right
        /// (`*E`) edge. A float drawn smaller than its cells keeps that edge
        /// where Neovim put it.
        anchor_bottom: bool,
        anchor_right: bool,
        /// The grid it's placed relative to (the global grid for
        /// `relative = "editor"`), so the GUI can move it with that window.
        anchor_grid: GridId,
    },
    /// The message area (`msg_set_pos`), spanning the full width from `row`.
    Messages { row: u64, zindex: u64 },
    /// An external window (`nvim_open_win(..., { external = true })`): the
    /// GUI shows it outside the editor, in a dock. Not on the global grid.
    External { win: Handle },
}

impl Placement {
    pub fn is_external(&self) -> bool {
        matches!(self, Placement::External { .. })
    }

    pub fn zindex(&self) -> u64 {
        match self {
            Placement::Window { .. } | Placement::External { .. } => 0,
            Placement::Float { zindex, .. } | Placement::Messages { zindex, .. } => *zindex,
        }
    }

    /// Neovim's compositor order among placements of equal z-index.
    pub fn compindex(&self) -> u64 {
        match self {
            Placement::Float { compindex, .. } => *compindex,
            _ => 0,
        }
    }

    pub fn origin(&self) -> (f64, f64) {
        match *self {
            Placement::Window { row, col, .. } => (row as f64, col as f64),
            Placement::Float { row, col, .. } => (row, col),
            Placement::Messages { row, .. } => (row as f64, 0.0),
            Placement::External { .. } => (0.0, 0.0),
        }
    }
}

/// A border between windows, named by the direction it runs: a vertical one
/// sits between side-by-side windows and drags left and right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Border {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorPos {
    pub grid: GridId,
    pub row: u64,
    pub col: u64,
}

/// Default foreground/background/special colors (`default_colors_set`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultColors {
    pub fg: u32,
    pub bg: u32,
    pub sp: u32,
}

impl Default for DefaultColors {
    /// Neovim's own default scheme (dark), so whatever is drawn before
    /// Neovim says, or when it can't start, looks like it.
    fn default() -> Self {
        DefaultColors {
            fg: 0xe0e2ea,
            bg: 0x14161b,
            sp: 0xff0000,
        }
    }
}

/// Colors for one cell after applying defaults and `reverse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedColors {
    pub fg: u32,
    pub bg: u32,
    pub sp: u32,
}

/// What a frontend needs to draw the cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CursorStyle {
    pub shape: CursorShape,
    /// Fraction of the cell covered for horizontal and vertical shapes (0.0 to 1.0).
    pub fraction: f32,
    /// Highlight for the cursor; 0 means "invert the cell under it".
    pub hl: HlId,
    pub blink: Option<CursorBlink>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorBlink {
    pub wait_ms: u64,
    pub on_ms: u64,
    pub off_ms: u64,
}

impl CursorBlink {
    /// Whether the cursor shows `since` the last cursor activity, and how long
    /// until that changes. Like Vim: on for `blinkwait`, then off for
    /// `blinkoff` and on for `blinkon`, repeating.
    pub fn phase(&self, since: std::time::Duration) -> (bool, std::time::Duration) {
        use std::time::Duration;
        let t = since.as_millis() as u64;
        if t < self.wait_ms {
            return (true, Duration::from_millis(self.wait_ms - t));
        }
        let cycle = self.on_ms + self.off_ms;
        let into = (t - self.wait_ms) % cycle;
        if into < self.off_ms {
            (false, Duration::from_millis(self.off_ms - into))
        } else {
            (true, Duration::from_millis(cycle - into))
        }
    }
}

/// When a blinking cursor's blink last restarted. Like Neovim, the blink
/// restarts when the cursor moves, changes grid or shape (a mode change or
/// a new 'guicursor'), or a key is pressed, not on every redraw: a message
/// that ticks while the cursor sits still keeps it blinking.
#[derive(Debug, Clone)]
pub struct BlinkClock {
    since: std::time::Instant,
    /// The cursor as it was at the last flush.
    last: Option<(Option<CursorPos>, usize, CursorStyle)>,
}

impl BlinkClock {
    pub fn new(now: std::time::Instant) -> Self {
        BlinkClock {
            since: now,
            last: None,
        }
    }

    /// When the blink last restarted, which `CursorBlink::phase` counts from.
    pub fn since(&self) -> std::time::Instant {
        self.since
    }

    /// Restart the blink, for a key press or the window taking focus.
    pub fn restart(&mut self, now: std::time::Instant) {
        self.since = now;
    }

    /// After a flush: restart the blink if the cursor moved or changed
    /// shape since the last one. Returns whether it restarted.
    pub fn flushed(&mut self, ui: &UiState, now: std::time::Instant) -> bool {
        let current = Some((ui.cursor, ui.mode_idx, ui.cursor_style()));
        if self.last == current {
            return false;
        }
        self.last = current;
        self.since = now;
        true
    }
}

/// One level of the external command line (`ext_cmdline`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cmdline {
    pub content: StyledText,
    /// Cursor position, a byte offset into the content.
    pub pos: usize,
    /// `:`, `/`, `?`, ... for built-in command lines.
    pub firstc: String,
    /// An `input()` prompt.
    pub prompt: String,
    pub indent: usize,
    /// Pending special character (after `<C-v>` and the like), and whether it
    /// shifts the text after the cursor instead of covering it.
    pub special: Option<(String, bool)>,
}

/// Where the completion menu is anchored.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PopupmenuAnchor {
    /// A cell of a grid: the menu goes below (or above) it.
    Grid { grid: GridId, row: u64, col: u64 },
    /// The external command line, at this byte offset.
    Cmdline { col: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Popupmenu {
    pub items: Vec<PopupmenuItem>,
    pub selected: Option<usize>,
    pub anchor: PopupmenuAnchor,
}

/// The window handle of a float that belongs to no window: Neovim's own
/// popup menu grid.
const MENU_WIN: Handle = Handle(-1);

/// The width of the border Neovim draws around its popup menu for
/// `'pumborder'` (`pum_border_width()`): none, 1 for a shadow (right and
/// bottom), else 2 (all round).
fn pum_border_width(pumborder: &str) -> usize {
    match pumborder {
        "" | "none" => 0,
        "shadow" => 1,
        _ => 2,
    }
}

/// The `PopUp` menu's entries past the menu grid's `rows`, from all of
/// its `entries` (see [`crate::POPUP_MENU_NOTIFICATION`]), or none if
/// they aren't the menu on the grid (`:popup` showed another menu): the
/// rows must start them, separators in the same places and each row
/// showing its entry's name, or its start when Neovim cut it short (a
/// narrow screen ends the row with `>` or `…`, so the row less its last
/// character must start the name). A cut name lines up with any entry it
/// starts; that only matters if another menu's rows match the `PopUp`
/// menu's at every row, separators included.
fn menu_rest(rows: &[Option<String>], entries: &[String]) -> Vec<Option<String>> {
    let shows = |row: &Option<String>, entry: &String| match row {
        None => entry.is_empty(),
        Some(row) => {
            // Less its last character, which may be the one that says it
            // was cut.
            let start = row.char_indices().last().map_or("", |(i, _)| &row[..i]);
            !entry.is_empty() && (row == entry || entry.starts_with(start))
        }
    };
    if entries.len() <= rows.len() || !rows.iter().zip(entries).all(|(r, e)| shows(r, e)) {
        return Vec::new();
    }
    entries[rows.len()..]
        .iter()
        .map(|e| (!e.is_empty()).then(|| e.clone()))
        .collect()
}

/// Neovim's mouse menu (the `PopUp` menu `'mousemodel'` `popup` shows on a
/// right click, or any menu `:popup` shows). Even with `ext_popupmenu`
/// Neovim draws it itself, into a float grid that belongs to no window,
/// and waits for a key or click on it (`pum_show_popupmenu()`): this is
/// what that grid shows, and the entries past it, so a GUI can draw it its
/// own way and answer it with a click on the grid, keys, or `<Esc>`.
#[derive(Debug, Clone, PartialEq)]
pub struct MouseMenu {
    pub grid: GridId,
    /// The entries, one per grid row and then those past the grid, in
    /// Neovim's order; `None` is a separator. Neovim leaves out the entries
    /// that are disabled or have nothing for the current mode.
    pub items: Vec<Option<String>>,
    /// Different for each menu shown, so a GUI can tell a new one (after a
    /// right click elsewhere, say) from the one it answered.
    pub serial: u64,
    /// How many of `items` are rows of the grid; the rest are past them,
    /// where Neovim's menu, which never scrolls, has no room for them (see
    /// [`crate::POPUP_MENU_NOTIFICATION`]). A click picks an entry on the
    /// grid; one past it is picked with [`MouseMenu::pick_keys`].
    pub rows: usize,
    /// The grid row of the first entry: 1 under a `'pumborder'` border
    /// drawn all round, else 0. Entry `i` on the grid is on row `top + i`.
    pub top: u64,
}

impl MouseMenu {
    /// The input that picks entry `index` when it's past the grid's rows,
    /// where no click reaches: sent after a mouse move onto the first
    /// entry's row ([`MouseMenu::top`]), which puts Neovim's selection on entry 0, a key down for
    /// each entry after it up to `index` and Enter.
    ///
    /// The count matches what Neovim's menu stops on: Down skips
    /// separators, which `items` has where Neovim has them, and Neovim
    /// leaves disabled entries out of its menu, as `items` does. Entry 0
    /// may be a separator: the move selects it anyway (by row, unchecked),
    /// and the first Down goes on to the entry after it.
    ///
    /// The keys go through mappings, as Neovim's menu reads them with
    /// `vgetc()`. They're the keypad's, which the menu reads as Down and
    /// Enter, so that a mapping of `<Down>` or `<CR>` doesn't get in the
    /// way. A mapping of `<kDown>` or `<kEnter>` itself would; there's no
    /// key the menu reads as Down that can't be mapped.
    pub fn pick_keys(&self, index: usize) -> String {
        let downs = self
            .items
            .iter()
            .take(index + 1)
            .skip(1)
            .filter(|i| i.is_some())
            .count();
        "<kDown>".repeat(downs) + "<kEnter>"
    }
}

/// A message's text: its highlighted chunks, which only ever grow, and
/// what consumers need to know about them (size, line count, the last
/// line), kept up to date as chunks are added instead of recomputed from
/// the whole text each time. Reads go through `Deref` to the chunks;
/// changes only through [`push`](Self::push) and [`extend`](Self::extend),
/// so the counts can't go stale.
#[derive(Debug, Clone, Default)]
pub struct MessageText {
    chunks: Vec<StyledChunk>,
    /// See [`version`](Self::version). Every change to `chunks` must go
    /// through [`push`](Self::push), which bumps this: a `truncate` or
    /// `clear` added later has to bump it too, or a frontend keeps showing
    /// the old text's layout.
    version: u64,
    /// Length of the plain text in bytes.
    bytes: usize,
    /// `'\n'`s in the plain text.
    newlines: usize,
    /// Where the last line (the plain text after the last `'\n'`, all of
    /// it without one) starts: a chunk index and a byte offset into that
    /// chunk. Kept as a position rather than a copy, so one very long line
    /// isn't stored twice.
    last_line_start: (usize, usize),
    /// Length of the last line in bytes.
    last_line_len: usize,
}

impl MessageText {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: StyledChunk) {
        self.version = next_message_version();
        let text = chunk.text.as_str();
        self.bytes += text.len();
        match text.rfind('\n') {
            Some(i) => {
                self.newlines += text.matches('\n').count();
                self.last_line_start = (self.chunks.len(), i + 1);
                self.last_line_len = text.len() - (i + 1);
            }
            None => self.last_line_len += text.len(),
        }
        self.chunks.push(chunk);
    }

    /// Changes with every chunk added, to a value no other text has had: two
    /// texts with the same version have the same chunks, whichever messages
    /// they belong to (a copy keeps its version until it's added to). So a
    /// frontend can keep what it worked out from a text by its version
    /// instead of looking at the text again. Empty texts are all 0.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Length of the plain text in bytes.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many lines the plain text has, as `str::lines` counts them: a
    /// trailing newline ends the last line rather than starting another,
    /// and an empty text has none.
    pub fn lines(&self) -> usize {
        self.newlines + usize::from(self.last_line_len != 0)
    }

    /// The plain text of the last line (everything after the last
    /// newline), in the pieces the chunks hold it in.
    pub fn last_line(&self) -> impl Iterator<Item = &str> {
        let (chunk, offset) = self.last_line_start;
        self.chunks
            .get(chunk..)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(move |(i, c)| {
                if i == 0 {
                    &c.text[offset..]
                } else {
                    c.text.as_str()
                }
            })
    }

    /// The plain text, all chunks joined.
    pub fn plain(&self) -> String {
        crate::redraw::styled_plain(&self.chunks)
    }

    /// Whether the plain text is `text`, without joining the chunks: a
    /// different length answers at once, so it costs nothing on a long
    /// output that keeps growing.
    pub fn plain_eq(&self, text: &str) -> bool {
        if self.bytes != text.len() || !self.ends_with_last_line(text) {
            return false;
        }
        let mut rest = text;
        self.chunks
            .iter()
            .all(|c| match rest.strip_prefix(c.text.as_str()) {
                Some(r) => {
                    rest = r;
                    true
                }
                None => false,
            })
    }

    /// Whether `text` ends with the last line.
    fn ends_with_last_line(&self, text: &str) -> bool {
        let Some(mut rest) = text
            .len()
            .checked_sub(self.last_line_len)
            .and_then(|start| text.get(start..))
        else {
            return false;
        };
        self.last_line()
            .all(|piece| match rest.strip_prefix(piece) {
                Some(r) => {
                    rest = r;
                    true
                }
                None => false,
            })
    }
}

/// The next [`MessageText::version`]: counted across all texts, so a
/// message that replaces another, or one from a Neovim started again (whose
/// serials start over), can't share a version with it.
fn next_message_version() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Texts are equal when their chunks are; the version only tells copies of
/// the same text apart from different ones cheaply.
impl PartialEq for MessageText {
    fn eq(&self, other: &Self) -> bool {
        self.chunks == other.chunks
    }
}

impl std::ops::Deref for MessageText {
    type Target = [StyledChunk];

    fn deref(&self) -> &[StyledChunk] {
        &self.chunks
    }
}

impl Extend<StyledChunk> for MessageText {
    fn extend<I: IntoIterator<Item = StyledChunk>>(&mut self, chunks: I) {
        for chunk in chunks {
            self.push(chunk);
        }
    }
}

impl FromIterator<StyledChunk> for MessageText {
    fn from_iter<I: IntoIterator<Item = StyledChunk>>(chunks: I) -> Self {
        let mut text = Self::new();
        text.extend(chunks);
        text
    }
}

impl From<StyledText> for MessageText {
    fn from(chunks: StyledText) -> Self {
        chunks.into_iter().collect()
    }
}

/// A message shown with `ext_messages`.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub kind: String,
    pub content: MessageText,
    pub id: Option<Value>,
    /// Increases with every message, so a frontend can tell new ones apart
    /// (e.g. to time them out). A repeat of the last message gets a new one.
    pub serial: u64,
    /// How many times in a row this message was shown.
    pub count: u32,
    /// Shown by a command typed on the command line.
    pub typed: bool,
}

impl Message {
    pub fn is_error(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "emsg" | "echoerr" | "lua_error" | "rpc_error" | "shell_err"
        )
    }

    pub fn is_warning(&self) -> bool {
        self.kind == "wmsg"
    }

    /// The question of a `confirm()` or `:s///c` prompt, answered on the
    /// command line.
    /// Prompts wait for an answer, so they must stay up until Neovim clears them.
    pub fn is_confirm(&self) -> bool {
        matches!(self.kind.as_str(), "confirm" | "confirm_sub")
    }

    pub fn is_search_count(&self) -> bool {
        self.kind == "search_count"
    }

    /// What a typed command was asked to show (`:ls`, `:echo`, `:!cmd`,
    /// `:lua print()`), or anything a typed command said over several lines:
    /// it stays until the next key, as Neovim's message area keeps it,
    /// instead of timing out while it's being read.
    pub fn stays_until_key(&self) -> bool {
        self.typed
            && (matches!(
                self.kind.as_str(),
                "" | "echo"
                    | "echomsg"
                    | "list_cmd"
                    | "lua_print"
                    | "verbose"
                    | "shell_cmd"
                    | "shell_out"
                    | "shell_err"
                    | "shell_ret"
            ) || self.content.iter().any(|c| c.text.contains('\n')))
    }
}

/// Message kinds that are a command's output, sent a line at a time.
fn is_output(kind: &str) -> bool {
    matches!(kind, "" | "list_cmd" | "lua_print" | "echomsg")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tabline {
    pub current_tab: Handle,
    pub tabs: Vec<TabInfo>,
    pub current_buffer: Option<Handle>,
    pub buffers: Vec<BufferInfo>,
}

#[derive(Debug, Default)]
pub struct UiState {
    pub grids: HashMap<GridId, Grid>,
    pub placements: HashMap<GridId, Placement>,
    pub highlights: HashMap<HlId, HlAttrs>,
    /// How many of `highlights` have a `blend` above zero: none, and a
    /// frontend can skip blending altogether.
    blending_hls: usize,
    pub default_colors: DefaultColors,
    pub cursor: Option<CursorPos>,
    pub modes: Vec<ModeInfo>,
    pub cursor_style_enabled: bool,
    pub mode: String,
    pub mode_idx: usize,
    pub busy: bool,
    /// Whether Neovim wants mouse events (`mouse_on`/`mouse_off`, from 'mouse').
    pub mouse_enabled: bool,
    pub title: Option<String>,
    pub options: HashMap<String, Value>,
    /// Highlight ids for Neovim's built-in UI groups (`Pmenu`, `TabLineSel`, ...).
    pub hl_groups: HashMap<String, HlId>,

    /// Active command lines by nesting level; the highest level is on top.
    pub cmdlines: std::collections::BTreeMap<u64, Cmdline>,
    /// Lines shown above the command line, e.g. while typing a `:function`.
    pub cmdline_block: Vec<StyledText>,
    pub popupmenu: Option<Popupmenu>,
    /// Visible messages, oldest first.
    pub messages: Vec<Message>,
    message_serial: u64,
    /// `message_serial` at the last `flush`: messages after it arrived in the
    /// batch being received.
    serial_at_flush: u64,
    pub showmode: StyledText,
    pub showcmd: StyledText,
    pub ruler: StyledText,
    /// `:messages` output, while shown.
    pub message_history: Option<Vec<(String, MessageText)>>,
    /// Different for each `:messages` shown, so a frontend can keep what it
    /// laid out from `message_history` until it changes.
    pub message_history_serial: u64,
    /// How many rows the `:messages` panel is scrolled up from its end
    /// (the frontend keeps it in range); 0 for each one shown.
    pub message_history_scroll: usize,
    pub tabline: Option<Tabline>,
    /// Tabs with unsaved changes, by handle; kept up to date by the GUI from
    /// its own notification, since `tabline_update` doesn't say.
    pub modified_tabs: Vec<i64>,
    /// Set once the user turns `ext_messages` off; Neovim then draws the
    /// mode, showcmd and messages in its own command line row.
    pub ext_messages_disabled: bool,
    /// Set once the user turns `ext_popupmenu` off; Neovim then draws the
    /// completion menu in a grid of its own too, like the mouse menu.
    pub ext_popupmenu_disabled: bool,
    /// Set once the user turns `ext_cmdline` or `ext_tabline` off.
    ext_cmdline_disabled: bool,
    ext_tabline_disabled: bool,
    /// Counts the mouse menus Neovim has shown (see [`UiState::mouse_menu`]).
    mouse_menu_serial: u64,
    /// The `PopUp` menu's entries Neovim last said it was about to show
    /// (see [`UiState::set_popup_menu`]).
    popup_menu_entries: Vec<String>,
    /// The width of the border Neovim draws around its mouse menu, from
    /// `'pumborder'` as of the last `PopUp` menu (see
    /// [`UiState::set_popup_menu`]).
    popup_menu_border: usize,
    /// Viewport and smooth-scroll state for each window grid.
    pub scroll: HashMap<GridId, WindowScroll>,
    /// Where the windows of a server we reattached to are, from
    /// [`crate::Neovim::ui_attach_shared`]: the next flush places the grids
    /// Neovim sent no `win_pos` for (see [`UiState::place_windows`]).
    pub pending_layout: Option<crate::WindowLayout>,
    /// Each window's `leftcol` and its limit, as Neovim last reported them
    /// (see [`crate::VIEW_NOTIFICATION`]).
    views: HashMap<Handle, (i64, Option<i64>)>,
    /// Floats showing hover docs (see [`crate::HOVER_NOTIFICATION`]), with
    /// the font scale to draw each at.
    pub hover_wins: HashMap<Handle, f32>,
    /// The wheel keys mapped in the current mode (see
    /// [`crate::WHEEL_NOTIFICATION`]): those go to Neovim, not the scroller.
    pub wheel_maps: crate::wheel::WheelMaps,
}

impl UiState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply one event. Returns true for `flush`, when the state is consistent and
    /// should be drawn.
    pub fn apply(&mut self, event: RedrawEvent) -> bool {
        use RedrawEvent as E;
        if self.ignores(&event) {
            return false;
        }
        match event {
            E::GridResize {
                grid,
                width,
                height,
            } => {
                let (w, h) = (width as usize, height as usize);
                self.grids
                    .entry(grid)
                    .or_insert_with(|| Grid::new(w, h))
                    .resize(w, h);
                self.stop_scroll(grid);
            }
            E::GridClear { grid } => {
                if let Some(g) = self.grids.get_mut(&grid) {
                    g.clear();
                }
                self.stop_scroll(grid);
            }
            E::GridDestroy { grid } => {
                self.grids.remove(&grid);
                if let Some(Placement::Float { win, .. }) = self.placements.remove(&grid) {
                    self.hover_wins.remove(&win);
                }
                self.scroll.remove(&grid);
            }
            E::GridLine {
                grid,
                row,
                col_start,
                cells,
                wrap,
            } => {
                if let Some(g) = self.grids.get_mut(&grid) {
                    g.put_line(row as usize, col_start as usize, &cells, wrap);
                }
            }
            E::GridScroll {
                grid,
                top,
                bot,
                left,
                right,
                rows,
                ..
            } => {
                if let Some(g) = self.grids.get_mut(&grid) {
                    let region = (top as usize, bot as usize, left as usize, right as usize);
                    self.scroll
                        .entry(grid)
                        .or_default()
                        .grid_scrolled(g, region, rows);
                    g.scroll(
                        top as usize,
                        bot as usize,
                        left as usize,
                        right as usize,
                        rows,
                    );
                }
            }
            E::GridCursorGoto { grid, row, col } => {
                self.cursor = Some(CursorPos { grid, row, col });
            }
            E::DefaultColorsSet { fg, bg, sp } => {
                let d = DefaultColors::default();
                self.default_colors = DefaultColors {
                    fg: fg.unwrap_or(d.fg),
                    bg: bg.unwrap_or(d.bg),
                    sp: sp.unwrap_or(d.sp),
                };
            }
            E::HlAttrDefine { id, attrs, .. } => {
                let blends = |a: &HlAttrs| a.blend.is_some_and(|b| b > 0);
                self.blending_hls += blends(&attrs) as usize;
                if let Some(old) = self.highlights.insert(id, attrs) {
                    self.blending_hls -= blends(&old) as usize;
                }
            }
            E::WinPos {
                grid,
                win,
                start_row,
                start_col,
                ..
            } => {
                self.placements.insert(
                    grid,
                    Placement::Window {
                        win,
                        row: start_row,
                        col: start_col,
                    },
                );
            }
            E::WinFloatPos {
                grid,
                win,
                anchor,
                anchor_grid,
                zindex,
                compindex,
                screen_pos: (row, col),
                ..
            } => {
                // A mouse menu that wasn't showing: a new one.
                if win == MENU_WIN && !self.placements.contains_key(&grid) {
                    self.mouse_menu_serial += 1;
                }
                self.placements.insert(
                    grid,
                    Placement::Float {
                        win,
                        row: row as f64,
                        col: col as f64,
                        zindex,
                        compindex,
                        anchor_bottom: anchor.starts_with('S'),
                        anchor_right: anchor.ends_with('E'),
                        anchor_grid,
                    },
                );
            }
            E::WinClose { grid } => {
                if let Some(Placement::Float { win, .. }) = self.placements.remove(&grid) {
                    self.hover_wins.remove(&win);
                }
            }
            E::WinHide { grid } => {
                self.placements.remove(&grid);
            }
            E::WinExternalPos { grid, win } => {
                self.placements.insert(grid, Placement::External { win });
            }
            E::MsgSetPos { grid, row, .. } => {
                // Above floats, as Neovim draws it (see `:help msg_set_pos`).
                self.placements
                    .insert(grid, Placement::Messages { row, zindex: 200 });
            }
            E::ModeInfoSet {
                cursor_style_enabled,
                modes,
            } => {
                self.cursor_style_enabled = cursor_style_enabled;
                self.modes = modes;
            }
            E::ModeChange { mode, mode_idx } => {
                self.mode = mode;
                self.mode_idx = mode_idx as usize;
            }
            E::MouseOn => self.mouse_enabled = true,
            E::MouseOff => self.mouse_enabled = false,
            E::BusyStart => self.busy = true,
            E::BusyStop => self.busy = false,
            E::SetTitle { title } => self.title = Some(title),
            E::OptionSet { name, value } => {
                if value.as_bool() == Some(false) {
                    self.disable_extension(&name);
                }
                self.options.insert(name, value);
            }
            E::WinViewport {
                grid,
                win,
                topline,
                botline,
                line_count,
                scroll_delta,
                ..
            } => {
                let viewport = Viewport {
                    topline,
                    botline,
                    line_count,
                };
                let scroll = self.scroll.entry(grid).or_default();
                scroll.set_viewport(win, viewport, scroll_delta);
                if !scroll.h.has_view()
                    && let Some(&(leftcol, max)) = self.views.get(&win)
                {
                    scroll.h.set_view(leftcol, max);
                }
            }
            E::WinViewportMargins {
                grid, top, bottom, ..
            } => {
                self.scroll
                    .entry(grid)
                    .or_default()
                    .set_margins(top, bottom);
            }
            E::Flush => {
                if let Some(layout) = self.pending_layout.take() {
                    self.place_windows(&layout);
                }
                self.serial_at_flush = self.message_serial;
                for (grid, scroll) in &mut self.scroll {
                    if let Some(g) = self.grids.get(grid) {
                        scroll.flush(g);
                        scroll.h.flush(g);
                    }
                }
                return true;
            }

            E::HlGroupSet { name, id } => {
                self.hl_groups.insert(name, id);
            }

            E::CmdlineShow {
                content,
                pos,
                firstc,
                prompt,
                indent,
                level,
            } => {
                self.cmdlines.insert(
                    level,
                    Cmdline {
                        content,
                        pos: pos as usize,
                        firstc,
                        prompt,
                        indent: indent as usize,
                        special: None,
                    },
                );
            }
            E::CmdlinePos { pos, level } => {
                if let Some(c) = self.cmdlines.get_mut(&level) {
                    c.pos = pos as usize;
                }
            }
            E::CmdlineSpecialChar { c, shift, level } => {
                if let Some(cmdline) = self.cmdlines.get_mut(&level) {
                    cmdline.special = Some((c, shift));
                }
            }
            E::CmdlineHide { level, .. } => {
                self.cmdlines.remove(&level);
                // The `:` that opened it can linger in showcmd after a
                // hit-enter prompt; no keys are pending once it closes.
                if self.cmdlines.is_empty() {
                    self.showcmd.clear();
                }
                // Neovim doesn't clear a confirm question once it's answered.
                self.messages.retain(|m| !m.is_confirm());
            }
            E::CmdlineBlockShow { lines } => self.cmdline_block = lines,
            E::CmdlineBlockAppend { line } => self.cmdline_block.push(line),
            E::CmdlineBlockHide => self.cmdline_block.clear(),

            E::PopupmenuShow {
                items,
                selected,
                row,
                col,
                grid,
            } => {
                let anchor = if grid < 0 {
                    PopupmenuAnchor::Cmdline { col }
                } else {
                    PopupmenuAnchor::Grid {
                        grid: grid as GridId,
                        row,
                        col,
                    }
                };
                self.popupmenu = Some(Popupmenu {
                    items,
                    selected: usize::try_from(selected).ok(),
                    anchor,
                });
            }
            E::PopupmenuSelect { selected } => {
                if let Some(p) = &mut self.popupmenu {
                    p.selected = usize::try_from(selected).ok();
                }
            }
            E::PopupmenuHide => self.popupmenu = None,

            E::MsgShow {
                kind,
                content,
                replace_last,
                append,
                id,
                trigger,
                ..
            } => {
                let typed = trigger == "typed_cmd";
                self.show_message(kind, content, replace_last, append, id, typed);
            }
            E::MsgClear => self.messages.clear(),
            E::MsgShowmode { content } => self.showmode = content,
            E::MsgShowcmd { content } => self.showcmd = content,
            E::MsgRuler { content } => self.ruler = content,
            E::MsgHistoryShow { entries, .. } => {
                self.message_history_serial += 1;
                self.message_history_scroll = 0;
                self.message_history = Some(
                    entries
                        .into_iter()
                        .map(|(kind, content)| (kind, content.into()))
                        .collect(),
                );
            }

            E::TablineUpdate {
                current_tab,
                tabs,
                current_buffer,
                buffers,
            } => {
                self.tabline = Some(Tabline {
                    current_tab,
                    tabs,
                    current_buffer,
                    buffers,
                });
            }
            _ => {}
        }
        false
    }

    fn show_message(
        &mut self,
        kind: String,
        content: StyledText,
        replace_last: bool,
        append: bool,
        id: Option<Value>,
        typed: bool,
    ) {
        match kind.as_str() {
            // `:echo ""` clears the message area.
            "empty" => {
                self.messages.clear();
                return;
            }
            // The search the user just typed, echoed back: the command line
            // panel already showed it.
            "search_cmd" => return,
            // Long-running work (`nvim_echo` with kind "progress"): the
            // runtime shows it in the status bar instead.
            "progress" => return,
            _ => {}
        }
        if append && let Some(last) = self.messages.last_mut() {
            last.content.extend(content);
            return;
        }
        let plain = crate::redraw::styled_plain(&content);
        // Neovim (0.12+) gives every message an id, a new one each time. One
        // that matches a message still shown replaces it in place (a
        // plugin's `nvim_echo` with `opts.id`, say); any other is just a
        // label, and the message merges as one without an id would.
        let same_id = id
            .as_ref()
            .and_then(|id| self.messages.iter().position(|m| m.id.as_ref() == Some(id)));
        if let Some(i) = same_id {
            if plain.trim().is_empty() {
                self.messages.remove(i);
                return;
            }
            self.message_serial += 1;
            self.messages[i] = Message {
                kind,
                content: content.into(),
                id,
                serial: self.message_serial,
                count: 1,
                typed,
            };
            return;
        }
        if plain.trim().is_empty() {
            return; // Blank lines Neovim puts before command output.
        }
        let fresh = self.message_serial > self.serial_at_flush;
        if !replace_last
            && let Some(last) = self.messages.last_mut()
            && last.kind == kind
        {
            // Lines of one command's output arrive as separate messages in
            // the same batch: show them together.
            if fresh && is_output(&kind) {
                last.content.push(StyledChunk {
                    hl: 0,
                    text: "\n".into(),
                });
                last.content.extend(content);
                // The newest id names the merged message from now on.
                if id.is_some() {
                    last.id = id;
                }
                return;
            }
            // The same message again (an error repeated by `n`, say): count
            // it, and give it a new serial so it stays up longer.
            if !fresh && last.content.plain_eq(&plain) {
                self.message_serial += 1;
                last.serial = self.message_serial;
                last.count += 1;
                if id.is_some() {
                    last.id = id;
                }
                return;
            }
        }
        self.message_serial += 1;
        let message = Message {
            kind,
            content: content.into(),
            id,
            serial: self.message_serial,
            count: 1,
            typed,
        };
        if replace_last && let Some(last) = self.messages.last_mut() {
            *last = message;
        } else {
            self.messages.push(message);
        }
    }

    fn stop_scroll(&mut self, grid: GridId) {
        if let Some(s) = self.scroll.get_mut(&grid) {
            s.stop();
        }
    }

    /// Neovim scrolled a window for us (see [`crate::SCROLLED_NOTIFICATION`]);
    /// the redraw showing it comes next.
    pub fn scrolled(&mut self, sc: crate::Scrolled) {
        if sc.sideways {
            self.views.insert(sc.win, (sc.leftcol, sc.max_leftcol));
        }
        let Some((grid, scroll)) = self.scroll.iter_mut().find(|(_, s)| s.win == Some(sc.win))
        else {
            return;
        };
        if !sc.sideways {
            scroll.request_done(sc.requested, sc.done);
            if let Some(g) = self.grids.get(grid) {
                scroll.redraw_scrolls(sc.by_rows, sc.done, g);
            }
        } else if sc.jump {
            if let Some(g) = self.grids.get(grid) {
                scroll
                    .h
                    .jumped(sc.done, sc.textoff, sc.leftcol, sc.max_leftcol, g);
            }
        } else {
            scroll.h.request_done(sc.requested, sc.done, sc.textoff);
            if sc.done != 0
                && let Some(g) = self.grids.get(grid)
            {
                scroll
                    .h
                    .expect(sc.done, sc.textoff, sc.leftcol, sc.max_leftcol, g);
            }
        }
    }

    /// Where window `win` is scrolled sideways and how far it could go (see
    /// [`crate::VIEW_NOTIFICATION`]), so scrolling stops at the edges.
    pub fn window_view(&mut self, win: Handle, leftcol: i64, max_leftcol: Option<i64>) {
        self.views.insert(win, (leftcol, max_leftcol));
        if let Some(scroll) = self.scroll.values_mut().find(|s| s.win == Some(win)) {
            scroll.h.set_view(leftcol, max_leftcol);
        }
    }

    /// Whether any window is mid-scroll and needs another frame.
    pub fn is_scrolling(&self) -> bool {
        self.scroll.values().any(WindowScroll::is_animating)
    }

    /// Step every window's scroll animation by `dt` seconds.
    pub fn advance_scroll(&mut self, dt: f32) {
        for s in self.scroll.values_mut() {
            s.advance(dt);
        }
    }

    /// Where a grid column is drawn right now, accounting for sideways scrolling.
    pub fn visual_col(&self, grid: GridId, row: usize, col: usize) -> f32 {
        match self.scroll.get(&grid) {
            Some(s)
                if s.h.is_shifted()
                    && col >= s.h.textoff
                    && (s.region().0..s.region().1).contains(&row) =>
            {
                col as f32 + s.h.offset
            }
            _ => col as f32,
        }
    }

    /// Where a grid row is drawn right now, accounting for smooth scrolling.
    pub fn visual_row(&self, grid: GridId, row: usize) -> f32 {
        self.scroll
            .get(&grid)
            .map_or(row as f32, |s| s.visual_row(row))
    }

    /// The `PopUp` menu's entries and `'pumborder'`, from a
    /// [`crate::POPUP_MENU_NOTIFICATION`], for the mouse menu to show
    /// those past its grid's rows, and to read its rows inside the border.
    /// A menu `:popup` shows sends none, so it goes by the `'pumborder'` of
    /// the last `PopUp` menu.
    pub fn set_popup_menu(&mut self, entries: Vec<String>, border: &str) {
        self.popup_menu_entries = entries;
        self.popup_menu_border = pum_border_width(border);
    }

    /// The grid of the mouse menu Neovim is showing, if any: whether one
    /// is open, without reading its entries as [`UiState::mouse_menu`] does.
    pub fn mouse_menu_grid(&self) -> Option<GridId> {
        // Without `ext_popupmenu`, the completion menu is such a grid too.
        if self.ext_popupmenu_disabled {
            return None;
        }
        self.placements
            .iter()
            .find(|(grid, p)| {
                matches!(p, Placement::Float { win, .. } if *win == MENU_WIN)
                    && self.grids.contains_key(grid)
            })
            .map(|(&grid, _)| grid)
    }

    /// The mouse menu Neovim is showing, if any (see [`MouseMenu`]).
    pub fn mouse_menu(&self) -> Option<MouseMenu> {
        let grid = self.mouse_menu_grid()?;
        let g = self.grids.get(&grid)?;
        // Neovim draws 'pumborder' into the grid: all round, or a shadow
        // on the right and at the bottom.
        let border = self.popup_menu_border;
        let (top, left) = (border / 2, border / 2);
        let bottom = g.height.saturating_sub(border - top).max(top);
        let right = g.width.saturating_sub(border - left).max(left);
        let mut items: Vec<_> = (top..bottom)
            .map(|r| {
                let text: String = g.row(r)[left..right]
                    .iter()
                    .map(|c| c.text.as_str())
                    .collect();
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_string())
            })
            .collect();
        let rows = items.len();
        items.extend(menu_rest(&items, &self.popup_menu_entries));
        Some(MouseMenu {
            grid,
            items,
            serial: self.mouse_menu_serial,
            rows,
            top: top as u64,
        })
    }

    /// Forget what an `ext_*` extension was showing once it's turned off,
    /// and ignore its events from then on: Neovim draws that part in the grid
    /// or, when a plugin asked for the extension with `vim.ui_attach` (as
    /// noice.nvim does), the plugin draws it, while Neovim still sends us
    /// the events. Call it when turning the option off, as the `option_set`
    /// that confirms it doesn't come while such a plugin keeps it on.
    pub fn disable_extension(&mut self, name: &str) {
        match name {
            "ext_cmdline" => {
                self.ext_cmdline_disabled = true;
                self.cmdlines.clear();
                self.cmdline_block.clear();
            }
            "ext_popupmenu" => {
                self.popupmenu = None;
                self.ext_popupmenu_disabled = true;
            }
            "ext_messages" => {
                self.ext_messages_disabled = true;
                self.messages.clear();
                self.showmode.clear();
                self.showcmd.clear();
                self.ruler.clear();
                self.message_history = None;
            }
            "ext_tabline" => {
                self.ext_tabline_disabled = true;
                self.tabline = None;
            }
            _ => {}
        }
    }

    /// Whether an event belongs to an extension that's been turned off (see
    /// [`UiState::disable_extension`]).
    fn ignores(&self, event: &RedrawEvent) -> bool {
        use RedrawEvent as E;
        match event {
            E::CmdlineShow { .. }
            | E::CmdlinePos { .. }
            | E::CmdlineSpecialChar { .. }
            | E::CmdlineHide { .. }
            | E::CmdlineBlockShow { .. }
            | E::CmdlineBlockAppend { .. }
            | E::CmdlineBlockHide => self.ext_cmdline_disabled,
            E::PopupmenuShow { .. } | E::PopupmenuSelect { .. } | E::PopupmenuHide => {
                self.ext_popupmenu_disabled
            }
            E::MsgShow { .. }
            | E::MsgClear
            | E::MsgShowmode { .. }
            | E::MsgShowcmd { .. }
            | E::MsgRuler { .. }
            | E::MsgHistoryShow { .. } => self.ext_messages_disabled,
            E::TablineUpdate { .. } => self.ext_tabline_disabled,
            _ => false,
        }
    }

    /// Drop a message, e.g. after a frontend timed it out. Returns whether it
    /// was still showing.
    pub fn dismiss_message(&mut self, serial: u64) -> bool {
        let before = self.messages.len();
        self.messages.retain(|m| m.serial != serial);
        self.messages.len() != before
    }

    /// Drop the messages that stay until the next key (see
    /// [`Message::stays_until_key`]). Returns whether any went.
    pub fn dismiss_typed_messages(&mut self) -> bool {
        let before = self.messages.len();
        self.messages.retain(|m| !m.stays_until_key());
        self.messages.len() != before
    }

    /// The latest search count (`[3/12]`), which goes in the status row
    /// instead of a message panel.
    pub fn search_count(&self) -> Option<&Message> {
        self.messages.iter().rev().find(|m| m.is_search_count())
    }

    /// The command line on top, if any is active.
    pub fn active_cmdline(&self) -> Option<&Cmdline> {
        self.cmdlines.values().next_back()
    }

    /// The highlight id for a built-in UI group, or the default.
    pub fn group_hl(&self, name: &str) -> HlId {
        self.hl_groups.get(name).copied().unwrap_or(0)
    }

    /// The font scale to draw `grid` at, if it's a hover float.
    pub fn hover_scale(&self, grid: GridId) -> Option<f32> {
        match self.placements.get(&grid)? {
            Placement::Float { win, .. } => self.hover_wins.get(win).copied(),
            _ => None,
        }
    }

    /// What kind of window border a global-grid cell is, worked out from the
    /// window layout rather than highlights: with `laststatus=3` the borders
    /// between stacked windows use `WinSeparator` just like side-by-side ones,
    /// and statusline plugins paint their own highlights.
    pub fn border_at(&self, row: u64, col: u64) -> Option<Border> {
        let windows: Vec<(u64, u64, u64, u64)> = self
            .placements
            .iter()
            .filter_map(|(grid, p)| match *p {
                Placement::Window { row, col, .. } => {
                    let g = self.grids.get(grid)?;
                    Some((row, col, g.height as u64, g.width as u64))
                }
                _ => None,
            })
            .collect();
        let vertical = windows
            .iter()
            .any(|&(r, c, h, w)| col == c + w && row >= r && row < r + h);
        if vertical {
            return Some(Border::Vertical);
        }
        // A statusline (or separator) row under a window, with another window
        // below it: dragging it moves the split. The bottom one is the global
        // or last statusline, where a drag would change 'cmdheight' instead.
        let horizontal = windows.iter().any(|&(r, c, h, w)| {
            row == r + h
                && col >= c
                && col <= c + w
                && windows
                    .iter()
                    .any(|&(r2, c2, _, w2)| r2 == row + 1 && c2 <= c + w && c2 + w2 >= c)
        });
        horizontal.then_some(Border::Horizontal)
    }

    /// What's at the bottom of the global grid under the windows, in rows:
    /// `(below, message)`. `below` is every row under the lowest window
    /// (its statusline, or the global one, then the message area), and
    /// `message` the last of them that are blank: Neovim's message area
    /// ('cmdheight'), which it leaves empty with `ext_messages`. A
    /// statusline always has some text, so it isn't taken for one.
    pub fn bottom_rows(&self) -> (usize, usize) {
        let Some(global) = self.grids.get(&GLOBAL_GRID) else {
            return (0, 0);
        };
        let windows_end = self
            .placements
            .iter()
            .filter_map(|(grid, p)| match *p {
                Placement::Window { row, .. } => Some(row as usize + self.grids.get(grid)?.height),
                _ => None,
            })
            .max();
        let Some(windows_end) = windows_end else {
            return (0, 0);
        };
        let below = global.height.saturating_sub(windows_end);
        let message = (windows_end..global.height)
            .rev()
            .take_while(|&row| {
                global
                    .row(row)
                    .iter()
                    .all(|c| c.text.is_empty() || c.text == " ")
            })
            .count();
        (below, message)
    }

    /// Place the grids of windows Neovim hasn't sent `win_pos` for: it sends
    /// it only for windows that moved since it last did, so after attaching
    /// to a server another UI drew, the windows are drawn and resized but
    /// never placed. A grid that has a placement, or whose window isn't
    /// listed (it's in another tab page), is left alone. Returns whether any
    /// grid was placed.
    fn place_windows(&mut self, layout: &[(Handle, u64, u64)]) -> bool {
        let mut placed = false;
        for (grid, scroll) in &self.scroll {
            let Some(win) = scroll.win else { continue };
            if self.placements.contains_key(grid) || !self.grids.contains_key(grid) {
                continue;
            }
            if let Some(&(_, row, col)) = layout.iter().find(|(w, ..)| *w == win) {
                self.placements
                    .insert(*grid, Placement::Window { win, row, col });
                placed = true;
            }
        }
        placed
    }

    /// The grid of an external window, shown in a dock.
    pub fn external_grid(&self, win: Handle) -> Option<GridId> {
        self.placements
            .iter()
            .find(|(grid, p)| **p == Placement::External { win } && self.grids.contains_key(grid))
            .map(|(grid, _)| *grid)
    }

    /// The cursor's position within an external window's grid, following a
    /// smooth scroll, when it's there.
    pub fn cursor_in_external(&self, grid: GridId) -> Option<(f64, f64)> {
        let cursor = self.cursor.filter(|c| c.grid == grid)?;
        let row = self.visual_row(grid, cursor.row as usize) as f64;
        let col = self.visual_col(grid, cursor.row as usize, cursor.col as usize) as f64;
        Some((row, col))
    }

    /// Where a grid's top-left corner is, in global-grid cells.
    pub fn grid_origin(&self, grid: GridId) -> Option<(f64, f64)> {
        if grid == GLOBAL_GRID {
            return Some((0.0, 0.0));
        }
        self.placements
            .get(&grid)
            .filter(|p| !p.is_external())
            .map(Placement::origin)
    }

    /// Grids to draw, bottom to top: the global grid, windows, then floats and the
    /// message area by z-index.
    pub fn draw_order(&self) -> Vec<(GridId, (f64, f64))> {
        let mut order: Vec<_> = self
            .placements
            .iter()
            .filter(|(grid, p)| self.grids.contains_key(grid) && !p.is_external())
            .map(|(grid, p)| (*grid, (p.zindex(), p.compindex()), p.origin()))
            .collect();
        // Neovim's own order: z-index, then its compositor index (which float
        // of equal z-index is on top: Telescope's text over its border
        // windows), then the grid so frames don't flicker.
        order.sort_by_key(|(grid, z, _)| (*z, *grid));
        let mut out = Vec::with_capacity(order.len() + 1);
        if self.grids.contains_key(&GLOBAL_GRID) {
            out.push((GLOBAL_GRID, (0.0, 0.0)));
        }
        out.extend(order.into_iter().map(|(grid, _, origin)| (grid, origin)));
        out
    }

    /// Resolve a highlight id to concrete colors.
    pub fn colors(&self, hl: HlId) -> ResolvedColors {
        let d = self.default_colors;
        let attrs = self.highlights.get(&hl);
        let mut fg = attrs.and_then(|a| a.foreground).unwrap_or(d.fg);
        let mut bg = attrs.and_then(|a| a.background).unwrap_or(d.bg);
        let sp = attrs.and_then(|a| a.special).unwrap_or(fg);
        if attrs.is_some_and(|a| a.reverse) {
            std::mem::swap(&mut fg, &mut bg);
        }
        ResolvedColors { fg, bg, sp }
    }

    pub fn attrs(&self, hl: HlId) -> Option<&HlAttrs> {
        self.highlights.get(&hl)
    }

    /// How transparent a highlight is (`blend`, which 'winblend' and
    /// 'pumblend' put on a float's or the menu's cells): 0 (opaque) to 100.
    pub fn blend(&self, hl: HlId) -> u8 {
        if self.blending_hls == 0 {
            return 0;
        }
        self.highlights.get(&hl).and_then(|a| a.blend).unwrap_or(0)
    }

    /// Whether any highlight blends (see [`UiState::blend`]).
    pub fn any_blend(&self) -> bool {
        self.blending_hls > 0
    }

    /// The cursor's look in the current mode.
    pub fn cursor_style(&self) -> CursorStyle {
        let block = CursorStyle {
            shape: CursorShape::Block,
            fraction: 1.0,
            hl: 0,
            blink: None,
        };
        if !self.cursor_style_enabled {
            return block;
        }
        let Some(info) = self.modes.get(self.mode_idx) else {
            return block;
        };
        let shape = info.cursor_shape.unwrap_or(CursorShape::Block);
        let fraction = match shape {
            CursorShape::Block => 1.0,
            _ => info.cell_percentage.unwrap_or(25).clamp(1, 100) as f32 / 100.0,
        };
        let blink = match (info.blinkwait, info.blinkon, info.blinkoff) {
            (Some(wait), Some(on), Some(off)) if on > 0 && off > 0 => Some(CursorBlink {
                wait_ms: wait,
                on_ms: on,
                off_ms: off,
            }),
            _ => None,
        };
        CursorStyle {
            shape,
            fraction,
            hl: info.attr_id.unwrap_or(0),
            blink,
        }
    }

    /// The cursor's position in global-grid cells, if its grid is visible.
    pub fn cursor_screen_pos(&self) -> Option<(f64, f64)> {
        let cursor = self.cursor?;
        let (row, col) = self.grid_origin(cursor.grid)?;
        // The cursor rides along with a smooth scroll.
        let visual_row = self.visual_row(cursor.grid, cursor.row as usize) as f64;
        let visual_col = self.visual_col(cursor.grid, cursor.row as usize, cursor.col as usize);
        Some((row + visual_row, col + visual_col as f64))
    }

    pub fn option_str(&self, name: &str) -> Option<&str> {
        self.options.get(name).and_then(Value::as_str)
    }

    pub fn option_bool(&self, name: &str) -> Option<bool> {
        self.options.get(name).and_then(Value::as_bool)
    }

    pub fn option_i64(&self, name: &str) -> Option<i64> {
        self.options.get(name).and_then(Value::as_i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redraw::GridLineCell;

    fn menu_items(items: &[Option<&str>]) -> Vec<Option<String>> {
        items.iter().map(|i| i.map(str::to_string)).collect()
    }

    #[test]
    fn mouse_menu_rest_follows_its_grid_rows() {
        let rows = menu_items(&[Some("Inspect"), None, Some("Paste")]);
        let entries = |e: &[&str]| e.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            menu_rest(&rows, &entries(&["Inspect", "", "Paste", "", "Item1"])),
            menu_items(&[None, Some("Item1")])
        );
        // A name Neovim cut short.
        let cut = menu_items(&[Some("Insp>"), None, Some("Paste")]);
        assert_eq!(
            menu_rest(&cut, &entries(&["Inspector", "", "Paste", "x"])),
            menu_items(&[Some("x")])
        );
        // Everything showed already.
        assert!(menu_rest(&rows, &entries(&["Inspect", "", "Paste"])).is_empty());
        // Another menu than `PopUp`.
        assert!(menu_rest(&rows, &entries(&["Inspect", "Paste", "", "x"])).is_empty());
        assert!(menu_rest(&rows, &entries(&["Open", "", "Paste", "x"])).is_empty());
    }

    /// With `'pumborder'` set, Neovim draws the border into the menu's grid
    /// (#272): the entries are the rows and columns inside it, so they
    /// still line up with the `PopUp` menu's entries past the grid.
    #[test]
    fn mouse_menu_reads_inside_its_pumborder() {
        let menu = |border: &str, rows: &[&str]| {
            let mut ui = UiState::new();
            let width = rows[0].chars().count() as u64;
            ui.apply(RedrawEvent::GridResize {
                grid: 4,
                width,
                height: rows.len() as u64,
            });
            for (r, text) in rows.iter().enumerate() {
                ui.apply(line(4, r as u64, 0, text));
            }
            ui.apply(RedrawEvent::WinFloatPos {
                grid: 4,
                win: MENU_WIN,
                anchor: "NW".into(),
                anchor_grid: GLOBAL_GRID,
                anchor_row: 0.,
                anchor_col: 0.,
                mouse_enabled: true,
                zindex: 250,
                compindex: 1,
                screen_pos: (0, 0),
            });
            let entries = ["Inspect", "", "Paste", "", "Item1"];
            ui.set_popup_menu(entries.map(str::to_string).to_vec(), border);
            ui.mouse_menu().unwrap()
        };
        let want = menu_items(&[Some("Inspect"), None, Some("Paste"), None, Some("Item1")]);

        let m = menu(
            "rounded",
            &[
                "╭─────────╮",
                "│ Inspect │",
                "│         │",
                "│ Paste   │",
                "╰─────────╯",
            ],
        );
        assert_eq!((m.items, m.rows, m.top), (want.clone(), 3, 1));

        // A shadow is on the right and at the bottom only.
        let m = menu(
            "shadow",
            &[" Inspect ▒", "         ▒", " Paste   ▒", " ▒▒▒▒▒▒▒▒▒"],
        );
        assert_eq!((m.items, m.rows, m.top), (want.clone(), 3, 0));

        let m = menu("", &[" Inspect ", "         ", " Paste   "]);
        assert_eq!((m.items, m.rows, m.top), (want, 3, 0));
    }

    #[test]
    fn mouse_menu_pick_keys_step_over_separators() {
        let menu = |items| MouseMenu {
            grid: 4,
            items: menu_items(items),
            serial: 1,
            rows: 1,
            top: 0,
        };
        let m = menu(&[Some("a"), None, Some("b"), Some("c"), None, Some("d")]);
        // From entry 0, Neovim's Down skips separators.
        assert_eq!(m.pick_keys(5), "<kDown>".repeat(3) + "<kEnter>");
        assert_eq!(m.pick_keys(2), "<kDown><kEnter>");
        // Even when the first entry is a separator.
        let m = menu(&[None, Some("a"), Some("b")]);
        assert_eq!(m.pick_keys(2), "<kDown><kDown><kEnter>");
    }

    fn line(grid: GridId, row: u64, col: u64, text: &str) -> RedrawEvent {
        RedrawEvent::GridLine {
            grid,
            row,
            col_start: col,
            cells: text
                .chars()
                .map(|c| GridLineCell {
                    text: c.to_string().into(),
                    hl_id: 0,
                    repeat: 1,
                })
                .collect(),
            wrap: false,
        }
    }

    #[test]
    fn cursor_blinks_after_the_wait() {
        use std::time::Duration;
        let blink = CursorBlink {
            wait_ms: 700,
            on_ms: 400,
            off_ms: 250,
        };
        let ms = Duration::from_millis;
        assert_eq!(blink.phase(ms(0)), (true, ms(700)));
        assert_eq!(blink.phase(ms(700)), (false, ms(250)));
        assert_eq!(blink.phase(ms(950)), (true, ms(400)));
        assert_eq!(blink.phase(ms(1350)), (false, ms(250)));
    }

    fn state_with_grid(width: u64, height: u64) -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width,
            height,
        });
        ui
    }

    #[test]
    fn bottom_rows_tell_the_message_area_from_the_statusline() {
        // 10 rows: a window of 7 at the top, then a statusline and two rows.
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: GLOBAL_GRID,
            width: 20,
            height: 10,
        });
        assert_eq!(ui.bottom_rows(), (0, 0), "no windows yet");
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 20,
            height: 7,
        });
        ui.apply(RedrawEvent::WinPos {
            grid: 2,
            win: Handle(1000),
            start_row: 0,
            start_col: 0,
            width: 20,
            height: 7,
        });
        ui.apply(line(GLOBAL_GRID, 7, 0, "main.rs"));
        // 'cmdheight' 2: two blank rows under the statusline.
        assert_eq!(ui.bottom_rows(), (3, 2));
        // 'cmdheight' 0 with a statusline: no message area.
        ui.apply(line(GLOBAL_GRID, 8, 0, "x"));
        ui.apply(line(GLOBAL_GRID, 9, 0, "status"));
        assert_eq!(ui.bottom_rows(), (3, 0));
        // 'laststatus' 0, 'cmdheight' 0: the window reaches the bottom.
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 20,
            height: 10,
        });
        assert_eq!(ui.bottom_rows(), (0, 0));
    }

    #[test]
    fn grid_line_writes_cells_and_repeats() {
        let mut ui = state_with_grid(6, 1);
        ui.apply(RedrawEvent::GridLine {
            grid: 2,
            row: 0,
            col_start: 1,
            cells: vec![
                GridLineCell {
                    text: "a".into(),
                    hl_id: 3,
                    repeat: 1,
                },
                GridLineCell {
                    text: "-".into(),
                    hl_id: 4,
                    repeat: 3,
                },
                // Overflow past the grid edge is dropped, not a panic.
                GridLineCell {
                    text: "x".into(),
                    hl_id: 0,
                    repeat: 5,
                },
            ],
            wrap: false,
        });
        let g = &ui.grids[&2];
        assert_eq!(g.row_text(0), " a---x");
        assert_eq!(g.cell(0, 2).unwrap().hl, 4);
    }

    /// #273: a row's `wrap` flag is kept until a line drawn to the last
    /// column says otherwise, and moves with its row when a whole row
    /// scrolls.
    #[test]
    fn wrap_flags_follow_their_rows() {
        let mut ui = state_with_grid(3, 4);
        let wrapped = |row, col, text| match line(2, row, col, text) {
            RedrawEvent::GridLine {
                grid,
                row,
                col_start,
                cells,
                ..
            } => RedrawEvent::GridLine {
                grid,
                row,
                col_start,
                cells,
                wrap: true,
            },
            _ => unreachable!(),
        };
        ui.apply(wrapped(1, 0, "aaa"));
        ui.apply(line(2, 2, 0, "aa"));
        let flags = |ui: &UiState| (0..4).map(|r| ui.grids[&2].wraps(r)).collect::<Vec<_>>();
        assert_eq!(flags(&ui), [false, true, false, false]);
        // A change short of the last column says nothing about wrapping.
        ui.apply(line(2, 1, 0, "b"));
        assert_eq!(flags(&ui), [false, true, false, false]);
        // One that reaches it does.
        ui.apply(line(2, 1, 2, "c"));
        assert_eq!(flags(&ui), [false; 4]);
        ui.apply(wrapped(2, 1, "dd"));
        ui.apply(RedrawEvent::GridScroll {
            grid: 2,
            top: 0,
            bot: 4,
            left: 0,
            right: 3,
            rows: 1,
            cols: 0,
        });
        assert_eq!(flags(&ui), [false, true, false, false]);
        // Part of a row moves without it.
        ui.apply(RedrawEvent::GridScroll {
            grid: 2,
            top: 0,
            bot: 4,
            left: 1,
            right: 3,
            rows: -1,
            cols: 0,
        });
        assert_eq!(flags(&ui), [false; 4]);
        ui.apply(wrapped(0, 0, "eee"));
        ui.apply(RedrawEvent::GridClear { grid: 2 });
        assert_eq!(flags(&ui), [false; 4]);
    }

    /// #280: a resize keeps the rows' `wrap` flags only when the width is
    /// the same: at another width each row breaks somewhere else.
    #[test]
    fn resize_keeps_wrap_flags_only_at_the_same_width() {
        let mut ui = state_with_grid(3, 4);
        let wrapped = |row| match line(2, row, 0, "aaa") {
            RedrawEvent::GridLine {
                grid,
                row,
                col_start,
                cells,
                ..
            } => RedrawEvent::GridLine {
                grid,
                row,
                col_start,
                cells,
                wrap: true,
            },
            _ => unreachable!(),
        };
        let flags = |ui: &UiState| {
            let g = &ui.grids[&2];
            (0..g.height).map(|r| g.wraps(r)).collect::<Vec<_>>()
        };
        ui.apply(wrapped(0));
        ui.apply(wrapped(2));
        // Taller, then shorter: the kept rows keep their flags.
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 3,
            height: 5,
        });
        assert_eq!(flags(&ui), [true, false, true, false, false]);
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 3,
            height: 2,
        });
        assert_eq!(flags(&ui), [true, false]);
        // Wider or narrower: none are kept.
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 4,
            height: 2,
        });
        assert_eq!(flags(&ui), [false, false]);
        ui.apply(wrapped(0));
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 2,
            height: 2,
        });
        assert_eq!(flags(&ui), [false, false]);
    }

    #[test]
    fn scroll_up_and_down_move_the_region() {
        let mut ui = state_with_grid(3, 4);
        for (r, t) in ["aaa", "bbb", "ccc", "ddd"].iter().enumerate() {
            ui.apply(line(2, r as u64, 0, t));
        }
        ui.apply(RedrawEvent::GridScroll {
            grid: 2,
            top: 0,
            bot: 4,
            left: 0,
            right: 3,
            rows: 1,
            cols: 0,
        });
        let rows: Vec<_> = (0..4).map(|r| ui.grids[&2].row_text(r)).collect();
        assert_eq!(rows, ["bbb", "ccc", "ddd", "ddd"]);

        ui.apply(RedrawEvent::GridScroll {
            grid: 2,
            top: 1,
            bot: 4,
            left: 1,
            right: 3,
            rows: -2,
            cols: 0,
        });
        let rows: Vec<_> = (0..4).map(|r| ui.grids[&2].row_text(r)).collect();
        assert_eq!(rows, ["bbb", "ccc", "ddd", "dcc"]);
    }

    #[test]
    fn resize_keeps_overlap() {
        let mut ui = state_with_grid(3, 2);
        ui.apply(line(2, 0, 0, "abc"));
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 2,
            height: 3,
        });
        let g = &ui.grids[&2];
        assert_eq!((g.width, g.height), (2, 3));
        assert_eq!(g.row_text(0), "ab");
        assert_eq!(g.row_text(2), "  ");
    }

    #[test]
    fn colors_apply_defaults_and_reverse() {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::DefaultColorsSet {
            fg: Some(0x111111),
            bg: Some(0x222222),
            sp: None,
        });
        ui.apply(RedrawEvent::HlAttrDefine {
            id: 7,
            attrs: HlAttrs {
                foreground: Some(0xff0000),
                reverse: true,
                ..Default::default()
            },
        });
        assert_eq!(
            ui.colors(0),
            ResolvedColors {
                fg: 0x111111,
                bg: 0x222222,
                sp: 0x111111
            }
        );
        assert_eq!(
            ui.colors(7),
            ResolvedColors {
                fg: 0x222222,
                bg: 0xff0000,
                sp: 0xff0000
            }
        );
    }

    #[test]
    fn floats_follow_neovims_stacking_order() {
        let mut ui = UiState::new();
        for grid in [1, 5, 6] {
            ui.apply(RedrawEvent::GridResize {
                grid,
                width: 10,
                height: 3,
            });
        }
        // Grid 6 is a border window opened after the text window, grid 5,
        // but Neovim stacks the text window on top.
        for (grid, compindex) in [(5, 2), (6, 1)] {
            ui.apply(RedrawEvent::WinFloatPos {
                grid,
                win: Handle(1000 + grid as i64),
                anchor: "NW".into(),
                anchor_grid: 1,
                anchor_row: 0.0,
                anchor_col: 0.0,
                mouse_enabled: true,
                zindex: 50,
                compindex,
                screen_pos: (0, 0),
            });
        }
        let order: Vec<_> = ui.draw_order().into_iter().map(|(g, _)| g).collect();
        assert_eq!(order, vec![1, 6, 5]);
    }

    #[test]
    fn messages_replace_append_and_clear() {
        use crate::redraw::StyledChunk;
        let text = |t: &str| {
            vec![StyledChunk {
                hl: 0,
                text: t.into(),
            }]
        };
        let show =
            |kind: &str, t: &str, replace_last, append, id: Option<i64>| RedrawEvent::MsgShow {
                kind: kind.into(),
                content: text(t),
                replace_last,
                history: true,
                append,
                id: id.map(Value::from),
                trigger: String::new(),
            };
        let mut ui = UiState::new();
        ui.apply(show("echo", "one", false, false, None));
        ui.apply(show("echo", "two", false, false, Some(7)));
        ui.apply(show("echo", "!", false, true, None));
        let plain = |ui: &UiState| -> Vec<String> {
            ui.messages
                .iter()
                .map(|m| crate::redraw::styled_plain(&m.content))
                .collect()
        };
        assert_eq!(plain(&ui), ["one", "two!"]);
        // Same id replaces in place; replace_last replaces the newest.
        ui.apply(show("echo", "2/3", false, false, Some(7)));
        assert_eq!(plain(&ui), ["one", "2/3"]);
        // Progress goes in the status bar, not here.
        ui.apply(show("progress", "indexing", false, false, Some(8)));
        assert_eq!(plain(&ui), ["one", "2/3"]);
        ui.apply(show("echo", "three", true, false, None));
        assert_eq!(plain(&ui), ["one", "three"]);
        ui.apply(RedrawEvent::MsgClear);
        assert!(ui.messages.is_empty());
    }

    fn chunk(hl: HlId, text: &str) -> StyledChunk {
        StyledChunk {
            hl,
            text: text.into(),
        }
    }

    /// What `MessageText` keeps track of, worked out from the whole text.
    fn check_counts(text: &MessageText) {
        let plain = crate::redraw::styled_plain(text);
        assert_eq!(text.bytes(), plain.len(), "{plain:?}");
        assert_eq!(text.lines(), plain.lines().count(), "{plain:?}");
        let last = plain.rsplit('\n').next().unwrap();
        assert_eq!(text.last_line().collect::<String>(), last, "{plain:?}");
        assert_eq!(text.plain(), plain);
        assert!(text.plain_eq(&plain));
    }

    #[test]
    fn message_text_counts_as_it_grows() {
        let mut text = MessageText::new();
        check_counts(&text);
        assert_eq!((text.bytes(), text.lines()), (0, 0));
        assert_eq!(text.last_line().count(), 0);
        // Lines that span chunks, newlines at the start, end and middle of
        // chunks, empty chunks, and chunks in different highlights.
        let steps = [
            (1, "Error "),
            (2, "detected"),
            (0, ""),
            (1, " while\nprocess"),
            (3, "ing"),
            (0, "\n"),
            (0, "\n"),
            (2, "a\nb\nc"),
            (2, "é"),
            (0, "\nlast line, no newline"),
        ];
        for (hl, t) in steps {
            text.push(chunk(hl, t));
            check_counts(&text);
        }
        assert_eq!(text.lines(), 7);
        assert_eq!(
            text.last_line().collect::<String>(),
            "last line, no newline"
        );
        text.push(chunk(0, "\n"));
        check_counts(&text);
        assert_eq!(text.lines(), 7);
        assert_eq!(text.last_line().collect::<String>(), "");
        // Highlights stay with their chunks.
        let hls: Vec<_> = text.iter().map(|c| c.hl).collect();
        assert_eq!(hls, [1, 2, 0, 1, 3, 0, 0, 2, 2, 0, 0]);
        // Built at once or a chunk at a time, it's the same.
        let chunks = text.to_vec();
        assert_eq!(MessageText::from(chunks.clone()), text);
        let mut extended = MessageText::from(chunks[..4].to_vec());
        extended.extend(chunks[4..].iter().cloned());
        assert_eq!(extended, text);
    }

    /// Message timeouts count lines with `MessageText::lines`, where they
    /// used to join the text and count `str::lines`: the two must agree,
    /// on the edge cases too, whichever way the text is split into chunks.
    #[test]
    fn message_text_lines_matches_str_lines() {
        for plain in [
            "",
            "\n",
            "\n\n",
            "one",
            "one\n",
            "one\ntwo",
            "one\ntwo\n",
            "one\n\ntwo\n\n",
            "\none",
            "\r",
            "\r\n",
            "one\r\ntwo\r\n",
            "one\r\ntwo",
            "one\r",
            "one\n\r",
            "a\rb\nc",
            "é\n€\n",
        ] {
            let want = plain.lines().count();
            let whole: MessageText = [chunk(0, plain)].into_iter().collect();
            assert_eq!(whole.lines(), want, "{plain:?}");
            // Split at every char boundary, and one char per chunk.
            for (i, _) in plain.char_indices() {
                let split: MessageText = [chunk(0, &plain[..i]), chunk(1, &plain[i..])]
                    .into_iter()
                    .collect();
                assert_eq!(split.lines(), want, "{plain:?} split at {i}");
            }
            let per_char: MessageText = plain
                .chars()
                .map(|c| chunk(0, c.encode_utf8(&mut [0; 4])))
                .collect();
            assert_eq!(per_char.lines(), want, "{plain:?} a char per chunk");
        }
        assert_eq!(MessageText::new().lines(), 0);
    }

    #[test]
    fn message_text_plain_eq_matches_joining_the_chunks() {
        let text: MessageText = [chunk(1, "ab\n"), chunk(2, "c"), chunk(0, "\nd")]
            .into_iter()
            .collect();
        for candidate in [
            "ab\nc\nd",
            "ab\nc\ne",
            "ab\nc\n",
            "xb\nc\nd",
            "ab\nc\ndd",
            "",
            "abc\n\nd",
        ] {
            assert_eq!(
                text.plain_eq(candidate),
                crate::redraw::styled_plain(&text) == candidate,
                "{candidate:?}"
            );
        }
        // A last line spread over chunks, starting part way into one.
        let text: MessageText = [chunk(1, "ab\ncé"), chunk(2, "f"), chunk(0, "g")]
            .into_iter()
            .collect();
        for candidate in [
            "ab\ncéfg",
            "ab\ncéfh",
            "ab\nxéfg",
            "xb\ncéfg",
            "ab\ncéf",
            "abcéfg",
        ] {
            assert_eq!(
                text.plain_eq(candidate),
                crate::redraw::styled_plain(&text) == candidate,
                "{candidate:?}"
            );
        }
        assert!(MessageText::new().plain_eq(""));
        assert!(!MessageText::new().plain_eq("x"));
    }

    /// The repeat check no longer joins the whole of the last message, but
    /// a long streamed output must still be counted, and not counted, as
    /// it was.
    #[test]
    fn repeats_of_a_long_streamed_message_are_counted_as_before() {
        let show = |kind: &str, t: &str, append| RedrawEvent::MsgShow {
            kind: kind.into(),
            content: vec![chunk(0, t)],
            replace_last: false,
            history: true,
            append,
            id: None,
            trigger: String::new(),
        };
        let mut ui = UiState::new();
        let mut expected = String::new();
        // `:!cmd` output streamed in, a batch at a time, appended to one
        // message.
        ui.apply(show("shell_out", "line 0\n", false));
        expected.push_str("line 0\n");
        for i in 1..2000 {
            let line = format!("line {i}\n");
            ui.apply(show("shell_out", &line, true));
            ui.apply(RedrawEvent::Flush);
            expected.push_str(&line);
        }
        assert_eq!(ui.messages.len(), 1);
        assert_eq!(ui.messages[0].content.lines(), 2000);
        assert!(ui.messages[0].content.plain_eq(&expected));
        // Same kind, different text, in a later batch: a new message (its
        // last line matches, but not the rest).
        ui.apply(show("shell_out", "line 1999\n", false));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 2);
        assert_eq!(ui.messages[1].count, 1);
        ui.apply(RedrawEvent::MsgClear);
        // The whole long text again: a repeat, counted.
        let mut ui = UiState::new();
        ui.apply(show("shell_out", &expected, false));
        ui.apply(RedrawEvent::Flush);
        let serial = ui.messages[0].serial;
        ui.apply(show("shell_out", &expected, false));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 1);
        assert_eq!(ui.messages[0].count, 2);
        assert!(ui.messages[0].serial > serial);
        // Same length, one byte different: not a repeat.
        let mut other = expected.clone();
        other.replace_range(3..4, "X");
        ui.apply(show("shell_out", &other, false));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 2);
        assert_eq!(ui.messages[0].count, 2);
        assert_eq!(ui.messages[1].count, 1);
    }

    /// Frontends keep a message's layout by its version, so it must change
    /// whenever the text does, and never come back to one another text had.
    #[test]
    fn message_text_version_changes_with_every_chunk() {
        let mut text = MessageText::new();
        assert_eq!(text.version(), 0);
        let mut seen = vec![text.version()];
        let mut push = |text: &mut MessageText, c| {
            text.push(c);
            assert!(text.version() > *seen.last().unwrap(), "{text:?}");
            seen.push(text.version());
        };
        push(&mut text, chunk(0, "a"));
        // Even a chunk that adds nothing to the plain text.
        push(&mut text, chunk(1, ""));
        push(&mut text, chunk(0, "\n"));
        // A copy has the same chunks and keeps the version, until either
        // is added to.
        let mut copy = text.clone();
        assert_eq!(copy.version(), text.version());
        push(&mut copy, chunk(0, "b"));
        push(&mut text, chunk(0, "b"));
        assert_eq!(copy, text);
        assert_ne!(copy.version(), text.version());
        // `extend` adds through `push`, so it changes it too.
        let before = text.version();
        text.extend([chunk(0, "c"), chunk(0, "d")]);
        assert!(text.version() > before);
        // Another text with the same chunks has its own.
        let again: MessageText = text.iter().cloned().collect();
        assert_eq!(again, text);
        assert_ne!(again.version(), text.version());

        // Every way `UiState` changes a message's text: output appended,
        // and lines of one command merged.
        let show = |kind: &str, t: &str, append| RedrawEvent::MsgShow {
            kind: kind.into(),
            content: vec![chunk(0, t)],
            replace_last: false,
            history: true,
            append,
            id: None,
            trigger: String::new(),
        };
        let mut ui = UiState::new();
        ui.apply(show("shell_out", "line 0\n", false));
        let v0 = ui.messages[0].content.version();
        ui.apply(show("shell_out", "line 1\n", true));
        let v1 = ui.messages[0].content.version();
        assert!(v1 > v0);
        ui.apply(RedrawEvent::Flush);
        ui.apply(show("", "first", false));
        let v2 = ui.messages[1].content.version();
        ui.apply(show("", "second", false));
        assert_eq!(ui.messages.len(), 2);
        assert!(ui.messages[1].content.version() > v2);
        // `:messages` entries have versions too, new for each time it's
        // shown.
        let history = |ui: &UiState| -> Vec<u64> {
            let entries = ui.message_history.as_ref().unwrap();
            entries.iter().map(|(_, c)| c.version()).collect()
        };
        let entries = vec![("echo".to_owned(), vec![chunk(0, "hi")])];
        ui.apply(RedrawEvent::MsgHistoryShow {
            entries: entries.clone(),
            prev_cmd: false,
        });
        let first = history(&ui);
        ui.apply(RedrawEvent::MsgHistoryShow {
            entries,
            prev_cmd: false,
        });
        assert!(history(&ui)[0] > first[0]);
    }

    #[test]
    fn command_output_groups_repeats_count_and_prompts_hint() {
        use crate::redraw::StyledChunk;
        let show = |kind: &str, t: &str| RedrawEvent::MsgShow {
            kind: kind.into(),
            content: vec![StyledChunk {
                hl: 0,
                text: t.into(),
            }],
            replace_last: false,
            history: true,
            append: false,
            id: None,
            trigger: String::new(),
        };
        let mut ui = UiState::new();
        // What `:version` sends: a blank line, then a message per line.
        for e in [
            show("", "\n"),
            show("", "NVIM v0.12.6"),
            show("", "Build type: Release"),
            RedrawEvent::Flush,
        ] {
            ui.apply(e);
        }
        assert_eq!(ui.messages.len(), 1);
        assert_eq!(
            crate::redraw::styled_plain(&ui.messages[0].content),
            "NVIM v0.12.6\nBuild type: Release"
        );
        ui.apply(RedrawEvent::MsgClear);
        assert!(ui.messages.is_empty());

        // The same error in two batches is one message, counted twice.
        ui.apply(show("emsg", "E35: No previous regular expression"));
        ui.apply(RedrawEvent::Flush);
        let first = ui.messages[0].serial;
        ui.apply(show("emsg", "E35: No previous regular expression"));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 1);
        assert_eq!(ui.messages[0].count, 2);
        assert!(ui.messages[0].serial > first);
    }

    /// Neovim 0.12 sends a new id with every message, as captured from a
    /// real `nvim --embed`: the ids must not stop output being joined or
    /// repeats counted (#339). Only an id that
    /// matches a message still shown replaces it.
    #[test]
    fn neovim_0_12_message_ids_still_merge() {
        let show = |kind: &str, t: &str, id: i64| RedrawEvent::MsgShow {
            kind: kind.into(),
            content: vec![chunk(0, t)],
            replace_last: false,
            history: true,
            append: false,
            id: Some(Value::from(id)),
            trigger: String::new(),
        };
        let mut ui = UiState::new();
        // `/nomatch<CR>` then `n n`: the echoed search, then the error, in
        // batches of their own, each with the next id.
        let mut id = 0;
        for _ in 0..3 {
            for kind in ["search_cmd", "emsg"] {
                id += 1;
                ui.apply(show(kind, "E486: Pattern not found: nomatch", id));
                ui.apply(RedrawEvent::Flush);
            }
        }
        assert_eq!(ui.messages.len(), 1, "{:?}", ui.messages);
        assert_eq!(ui.messages[0].count, 3);
        // `:lua for i=1,30 do print(i) end`: one batch, one id a line.
        ui.apply(RedrawEvent::MsgClear);
        for i in 1..=30 {
            id += 1;
            ui.apply(show("lua_print", &i.to_string(), id));
        }
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 1, "{:?}", ui.messages);
        assert_eq!(ui.messages[0].content.lines(), 30);
        // A blank line with an id is still dropped.
        id += 1;
        ui.apply(show("", "\n", id));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 1);
        // An id that names a shown message replaces it in place (a
        // plugin's `nvim_echo` with `opts.id`); the merged output answers
        // to its newest id.
        ui.apply(show("echo", "Loading 1/2", 100));
        ui.apply(RedrawEvent::Flush);
        ui.apply(show("echo", "Loading 2/2", 100));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 2);
        assert!(ui.messages[1].content.plain_eq("Loading 2/2"));
        ui.apply(show("echo", "replaced", id - 1));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.messages.len(), 2);
        assert!(ui.messages[0].content.plain_eq("replaced"));
        // Replaced with nothing, it goes.
        ui.apply(show("echo", "", 100));
        assert_eq!(ui.messages.len(), 1);
        // `:echo ""` (kind "empty", id -1) still clears them.
        ui.apply(show("empty", "", -1));
        assert!(ui.messages.is_empty());
    }

    #[test]
    fn cmdline_levels_stack() {
        let mut ui = UiState::new();
        let show = |level, firstc: &str| RedrawEvent::CmdlineShow {
            content: vec![],
            pos: 0,
            firstc: firstc.into(),
            prompt: String::new(),
            indent: 0,
            level,
        };
        ui.apply(show(1, ":"));
        ui.apply(show(2, "="));
        assert_eq!(ui.active_cmdline().unwrap().firstc, "=");
        ui.apply(RedrawEvent::CmdlineHide {
            level: 2,
            abort: false,
        });
        assert_eq!(ui.active_cmdline().unwrap().firstc, ":");
        ui.apply(RedrawEvent::CmdlineHide {
            level: 1,
            abort: true,
        });
        assert!(ui.active_cmdline().is_none());
    }

    #[test]
    fn a_turned_off_extension_draws_nothing() {
        // A plugin's vim.ui_attach (noice.nvim) keeps Neovim sending these
        // after we turn the extensions off, with no option_set to say so.
        let mut ui = UiState::new();
        for name in [
            "ext_cmdline",
            "ext_popupmenu",
            "ext_messages",
            "ext_tabline",
        ] {
            ui.disable_extension(name);
        }
        ui.apply(RedrawEvent::CmdlineShow {
            content: vec![],
            pos: 0,
            firstc: ":".into(),
            prompt: String::new(),
            indent: 0,
            level: 1,
        });
        ui.apply(RedrawEvent::PopupmenuShow {
            items: vec![],
            selected: -1,
            row: 0,
            col: 0,
            grid: -1,
        });
        ui.apply(RedrawEvent::MsgShow {
            kind: String::new(),
            content: vec![crate::redraw::StyledChunk {
                hl: 0,
                text: "hello".into(),
            }],
            replace_last: false,
            history: true,
            append: false,
            id: None,
            trigger: String::new(),
        });
        ui.apply(RedrawEvent::TablineUpdate {
            current_tab: Handle(1),
            tabs: vec![],
            current_buffer: None,
            buffers: vec![],
        });
        assert!(ui.active_cmdline().is_none());
        assert!(ui.popupmenu.is_none());
        assert!(ui.messages.is_empty());
        assert!(ui.tabline.is_none());
    }

    #[test]
    fn answering_a_confirm_prompt_clears_its_question() {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::MsgShow {
            kind: "confirm".into(),
            content: vec![crate::redraw::StyledChunk {
                hl: 0,
                text: "Save changes?".into(),
            }],
            replace_last: false,
            history: false,
            append: false,
            id: None,
            trigger: String::new(),
        });
        ui.apply(RedrawEvent::CmdlineShow {
            content: vec![],
            pos: 0,
            firstc: String::new(),
            prompt: "[Y]es, (N)o: ".into(),
            indent: 0,
            level: 1,
        });
        assert_eq!(ui.messages.len(), 1);
        ui.apply(RedrawEvent::CmdlineHide {
            level: 1,
            abort: false,
        });
        assert!(ui.messages.is_empty());
    }

    #[test]
    fn cursor_style_follows_mode() {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::ModeInfoSet {
            cursor_style_enabled: true,
            modes: vec![
                ModeInfo {
                    name: "normal".into(),
                    cursor_shape: Some(CursorShape::Block),
                    ..Default::default()
                },
                ModeInfo {
                    name: "insert".into(),
                    cursor_shape: Some(CursorShape::Vertical),
                    cell_percentage: Some(25),
                    attr_id: Some(9),
                    ..Default::default()
                },
            ],
        });
        ui.apply(RedrawEvent::ModeChange {
            mode: "insert".into(),
            mode_idx: 1,
        });
        let style = ui.cursor_style();
        assert_eq!(style.shape, CursorShape::Vertical);
        assert_eq!(style.fraction, 0.25);
        assert_eq!(style.hl, 9);
    }

    fn blinking_modes() -> RedrawEvent {
        let mode = |name: &str, shape| ModeInfo {
            name: name.into(),
            cursor_shape: Some(shape),
            blinkwait: Some(700),
            blinkon: Some(400),
            blinkoff: Some(250),
            ..Default::default()
        };
        RedrawEvent::ModeInfoSet {
            cursor_style_enabled: true,
            modes: vec![
                mode("normal", CursorShape::Block),
                mode("insert", CursorShape::Vertical),
            ],
        }
    }

    #[test]
    fn blink_keeps_running_while_redraws_leave_the_cursor_alone() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let mut ui = UiState::new();
        let mut clock = BlinkClock::new(start);
        ui.apply(blinking_modes());
        ui.apply(RedrawEvent::GridCursorGoto {
            grid: 1,
            row: 3,
            col: 4,
        });
        ui.apply(RedrawEvent::Flush);
        assert!(clock.flushed(&ui, start));
        // A progress message ticking at 10 Hz: Neovim repeats the cursor's
        // position in each flush, but it doesn't move.
        for tick in 1..=30 {
            ui.apply(line(1, 0, 0, &format!("{tick}%")));
            ui.apply(RedrawEvent::GridCursorGoto {
                grid: 1,
                row: 3,
                col: 4,
            });
            ui.apply(RedrawEvent::Flush);
            assert!(!clock.flushed(&ui, start + Duration::from_millis(100 * tick)));
        }
        assert_eq!(clock.since(), start);
        // So 800 ms in, past blinkwait, the cursor is in its off phase
        // instead of held on by the ticks.
        let blink = ui.cursor_style().blink.unwrap();
        let (on, _) = blink.phase((start + Duration::from_millis(800)) - clock.since());
        assert!(!on);
    }

    #[test]
    fn blink_restarts_when_the_cursor_moves_changes_mode_or_on_input() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut ui = UiState::new();
        let mut clock = BlinkClock::new(start);
        ui.apply(blinking_modes());
        ui.apply(RedrawEvent::GridCursorGoto {
            grid: 1,
            row: 3,
            col: 4,
        });
        ui.apply(RedrawEvent::Flush);
        clock.flushed(&ui, start);

        // Moves within the grid.
        ui.apply(RedrawEvent::GridCursorGoto {
            grid: 1,
            row: 3,
            col: 5,
        });
        ui.apply(RedrawEvent::Flush);
        assert!(clock.flushed(&ui, at(100)));
        assert_eq!(clock.since(), at(100));

        // Moves to another grid at the same cell.
        ui.apply(RedrawEvent::GridCursorGoto {
            grid: 2,
            row: 3,
            col: 5,
        });
        ui.apply(RedrawEvent::Flush);
        assert!(clock.flushed(&ui, at(200)));
        assert_eq!(clock.since(), at(200));

        // Changes mode, and so shape, without moving.
        ui.apply(RedrawEvent::ModeChange {
            mode: "insert".into(),
            mode_idx: 1,
        });
        ui.apply(RedrawEvent::Flush);
        assert!(clock.flushed(&ui, at(300)));
        assert_eq!(clock.since(), at(300));

        // A new 'guicursor' changes the shape in the same mode.
        ui.apply(RedrawEvent::ModeInfoSet {
            cursor_style_enabled: true,
            modes: vec![ModeInfo::default(), ModeInfo::default()],
        });
        ui.apply(RedrawEvent::Flush);
        assert!(clock.flushed(&ui, at(400)));
        assert_eq!(clock.since(), at(400));

        // A key press, with nothing redrawn yet.
        clock.restart(at(500));
        assert_eq!(clock.since(), at(500));
        ui.apply(RedrawEvent::Flush);
        assert!(!clock.flushed(&ui, at(600)));
        assert_eq!(clock.since(), at(500));
    }
}
