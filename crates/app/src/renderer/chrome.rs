//! The parts of Neovim's UI that we draw ourselves instead of Neovim drawing
//! them into a grid: the tabline (`ext_tabline`), command line (`ext_cmdline`),
//! completion menu (`ext_popupmenu`) and messages (`ext_messages`).
//!
//! They follow docs/design.md: raised panels with the design's tokens
//! ([`Chrome`]), labels in the UI font, and Neovim's own text (what you type,
//! completion words, message output) in the editor's font, laid out in cells
//! and keeping its highlight colours.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Bounds, FontWeight, Hsla, Pixels, Point, SharedString, TextRun, point, px, size};
use nvim_ui::redraw::{HlId, StyledChunk, styled_plain};
use nvim_ui::ui::{Cell, GLOBAL_GRID, MessageText, Placement, PopupmenuAnchor, UiState};

use super::{Builder, Item, TabHit, color, is_wide_char};
use crate::theme::{
    RADIUS_PALETTE, RADIUS_POPOVER, RADIUS_ROW, RADIUS_SM, SPACE_1, UiMetrics, alpha, mix,
};

/// Space between a panel's border and its text.
const PAD_X: Pixels = px(12.);
const PAD_Y: Pixels = px(8.);
/// Gap between stacked panels and the window edges.
const MARGIN: Pixels = px(12.);
/// Bundled Lucide icons (see `crate::icons`).
const ICON_ERROR: &str = "circle-x";
const ICON_WARNING: &str = "triangle-alert";
const ICON_QUESTION: &str = "circle-help";
const ICON_FILE: &str = "file";
const ICON_FOLDER: &str = "folder";
const ICON_CLOSE: &str = "x";
const ICON_ADD: &str = "plus";

/// Where the stack of chrome in the editor's bottom-right corner (Neovim's
/// toasts, plugins' notifications) starts, as a y: `MARGIN` above `edge`
/// (the editor's bottom), or `SPACE_1` above `statusline` when that's
/// higher. `statusline` is the top of the statusline under the windows (the
/// global one, or the bottom window's), `None` without one: it stays
/// readable, with a plugin's position, filetype and encoding at its right
/// end.
pub fn corner_bottom(edge: Pixels, statusline: Option<Pixels>) -> Pixels {
    let y = edge - MARGIN;
    statusline.map_or(y, |top| y.min(top - SPACE_1))
}

/// Where the plugins' notifications end: `corner` (see [`corner_bottom`]),
/// or just above the message line `line` when their cards, `inset` tall at
/// the right of an editor `width` wide, would cover it (#263).
pub fn notices_bottom(
    corner: Pixels,
    width: Pixels,
    inset: Pixels,
    line: Option<Bounds<Pixels>>,
) -> Pixels {
    let reach = crate::notices::WIDTH;
    let cards = Bounds::new(
        point(width - MARGIN - reach, corner - inset),
        size(reach, inset),
    );
    match line {
        Some(line) if inset > px(0.) && cards.intersects(&line) => corner.min(line.top() - SPACE_1),
        _ => corner,
    }
}

/// Whether the tabline should show, following 'showtabline'.
pub fn tabline_visible(ui: &UiState) -> bool {
    let Some(tabline) = &ui.tabline else {
        return false;
    };
    match ui.option_i64("showtabline").unwrap_or(1) {
        0 => false,
        2 => true,
        _ => tabline.tabs.len() > 1,
    }
}

/// The tabline is a tab strip like the docks': as tall as theirs, or taller
/// if the editor's font needs it.
pub fn tabline_height(ui: &UiState, cell_height: Pixels, uim: UiMetrics) -> Pixels {
    if tabline_visible(ui) {
        uim.tab_bar.max(cell_height + px(8.))
    } else {
        px(0.)
    }
}

/// Prompts longer than this go above the input line rather than in its
/// label chip.
const CHIP_MAX: usize = 28;

/// What the command line's label says for `firstc` (and an `input()`
/// prompt that fits in the chip).
fn cmdline_label(firstc: &str, prompt: &str) -> String {
    let prompt = prompt.trim().trim_end_matches(':').trim();
    if !prompt.is_empty() {
        if prompt.chars().count() > CHIP_MAX {
            return "Input".to_string();
        }
        return prompt.to_string();
    }
    match firstc {
        ":" => "Command",
        "/" => "Search",
        "?" => "Search back",
        "=" => "Expression",
        ">" => "Debug",
        "@" | "-" => "Input",
        _ => "",
    }
    .to_string()
}

/// What the command-line palette shows for a prompt: the lines before its
/// last (shown above the input line), the question above the input line,
/// the label's chip, and the choices' key hints.
#[derive(Debug, Default, PartialEq)]
struct PromptParts {
    above: String,
    question: String,
    label: String,
    choices: Vec<Choice>,
}

/// Split a prompt into what the palette shows (#340). An `input()` prompt
/// can have newlines (`"Delete these?\n a.txt\n(y/n): "`): the lines before
/// the last go above the input line, laid out like a confirm question, and
/// only the last is the label, question or choices, which are shaped as one
/// line and so must have no newline.
fn prompt_parts(firstc: &str, prompt: &str) -> PromptParts {
    let (above, last) = match prompt.rfind('\n') {
        Some(i) => (prompt[..i].trim_end_matches('\r'), &prompt[i + 1..]),
        None => ("", prompt),
    };
    let (question, choices) = match prompt_choices(last) {
        Some(qc) => qc,
        None if last.trim().chars().count() > CHIP_MAX => (last.trim().to_string(), Vec::new()),
        None => (String::new(), Vec::new()),
    };
    let label = if choices.is_empty() {
        cmdline_label(firstc, last)
    } else {
        "Confirm".to_string()
    };
    PromptParts {
        above: above.to_string(),
        question,
        label,
        choices,
    }
}

/// A prompt that asks for one key, split into its question and choices:
/// `replace with X? (y)es/(n)o/...` from `:s///c`, or `[Y]es, (N)o: ` from
/// `confirm()`. Returns the question (maybe empty) and each choice's key and
/// name; None for any other prompt.
fn prompt_choices(prompt: &str) -> Option<(String, Vec<Choice>)> {
    let prompt = prompt.trim();
    let (question, tail) = match prompt.rfind("? ") {
        Some(i) => (prompt[..=i].trim(), &prompt[i + 2..]),
        None => ("", prompt),
    };
    let tail = tail.trim().trim_end_matches(':').trim_end();
    let tokens: Vec<&str> = if tail.contains('/') {
        tail.split('/').collect()
    } else {
        tail.split(", ").collect()
    };
    let choices: Option<Vec<Choice>> = tokens.iter().map(|t| choice(t)).collect();
    // One choice is a prompt only as `confirm()`'s default (`[O]k: `).
    let choices = choices.filter(|c| c.len() >= 2 || c.first().is_some_and(|c| c.default))?;
    Some((question.to_string(), choices))
}

/// One choice of a prompt: `(y)es`, `[Y]es` (the default), `scroll up(^E)`.
#[derive(Debug, Clone, PartialEq)]
struct Choice {
    key: String,
    name: String,
    default: bool,
}

fn choice(token: &str) -> Option<Choice> {
    let token = token.trim();
    let (open, close, default) = if let Some(i) = token.find('[') {
        (i, token[i..].find(']')? + i, true)
    } else {
        let i = token.find('(')?;
        (i, token[i..].find(')')? + i, false)
    };
    let key = &token[open + 1..close];
    if key.is_empty() || key.chars().count() > 2 {
        return None;
    }
    let (before, after) = (&token[..open], &token[close + 1..]);
    // `(y)es` names the choice with its key; `up(^E)` doesn't.
    let name = if key.chars().all(char::is_alphanumeric) {
        format!("{before}{key}{after}")
    } else {
        format!("{before}{after}")
    };
    let name = name.trim().to_string();
    if name.is_empty() || name.contains(['(', ')', '[', ']', '?']) {
        return None;
    }
    Some(Choice {
        key: key.to_string(),
        name,
        default,
    })
}

/// Whether the palette goes at the bottom of the editor this frame, given
/// where it was (`was_below`), how much each place would cover, and the
/// spot to keep clear. It moves only when it would cover the spot where it
/// is and not at the other end, so it doesn't jump back and forth.
fn palette_below(
    was_below: bool,
    top: Bounds<Pixels>,
    bottom: Bounds<Pixels>,
    spot: Option<Bounds<Pixels>>,
) -> bool {
    let covers = |b: Bounds<Pixels>| spot.is_some_and(|s| b.intersects(&s));
    let (here, there) = if was_below {
        (bottom, top)
    } else {
        (top, bottom)
    };
    if covers(here) && !covers(there) {
        !was_below
    } else {
        was_below
    }
}

/// An icon for an LSP completion kind, and the highlight group its colour
/// comes from. None for kinds we don't know (Vim's own `v`, `f`, ...).
fn kind_icon(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind.trim() {
        "Function" | "Method" | "Constructor" => ("square-function", "Function"),
        "Variable" => ("variable", "Identifier"),
        "Field" => ("tag", "Identifier"),
        "Property" => ("wrench", "Identifier"),
        "Class" => ("box", "Type"),
        "Struct" => ("box", "Type"),
        "Interface" => ("component", "Type"),
        "Enum" => ("list", "Type"),
        "TypeParameter" => ("type", "Type"),
        "EnumMember" => ("list", "Constant"),
        "Constant" => ("hash", "Constant"),
        "Value" | "Unit" => ("hash", "Constant"),
        "Module" => ("package", "Special"),
        "Keyword" => ("key", "Keyword"),
        "Operator" => ("sigma", "Operator"),
        "Snippet" => ("scissors", "Special"),
        "Text" => ("text", "Comment"),
        "File" => (ICON_FILE, "Directory"),
        "Folder" => (ICON_FOLDER, "Directory"),
        "Reference" => ("link", "Special"),
        "Event" => ("zap", "Special"),
        "Color" => ("palette", "Special"),
        _ => return None,
    })
}

/// Whether completion items look like paths (`:e src/<Tab>`), so the
/// menu shows file and folder icons.
fn looks_like_paths(words: &[&str]) -> bool {
    !words.is_empty()
        && words
            .iter()
            .all(|w| w.ends_with('/') || w.contains('/') || w.contains('.'))
}

/// Names for tabs: the file name, with its parent folder added where two tabs
/// would otherwise look the same.
pub fn tab_names<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let paths: Vec<&str> = paths.collect();
    let base = |p: &str| -> String {
        match p.rsplit(['/', '\\']).next() {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => "[No Name]".to_string(),
        }
    };
    let with_parent = |p: &str| -> String {
        let mut parts = p.rsplit(['/', '\\']).filter(|s| !s.is_empty());
        match (parts.next(), parts.next()) {
            (Some(file), Some(dir)) => format!("{dir}/{file}"),
            _ => base(p),
        }
    };
    let bases: Vec<String> = paths.iter().map(|p| base(p)).collect();
    paths
        .iter()
        .zip(&bases)
        .map(|(p, b)| {
            let clash = bases.iter().filter(|o| *o == b).count() > 1
                && paths.iter().filter(|o| *o == p).count()
                    < bases.iter().filter(|o| *o == b).count();
            if clash { with_parent(p) } else { b.clone() }
        })
        .collect()
}

/// Combining marks and joiners attach to the previous cell rather than taking
/// their own.
fn is_zero_width(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0x20D0..=0x20FF)
}

/// Lay out highlighted text as rows of cells, wrapping at `width` (and at
/// newlines).
///
/// If `mark` is a byte offset into the text, returns the cell it lands on, for
/// placing a cursor.
fn layout_cells(
    chunks: &[StyledChunk],
    width: usize,
    mark: Option<usize>,
) -> (Vec<Vec<Cell>>, Option<(usize, usize)>) {
    layout_cells_in(chunks, width, mark, false)
}

/// [`layout_cells`] for prose (messages, prompts): a word that doesn't fit
/// goes to the next row whole, unless it would leave less than half a row
/// behind (a long path, a URL), which still breaks where the row ends.
fn layout_words(chunks: &[StyledChunk], width: usize) -> Vec<Vec<Cell>> {
    layout_cells_in(chunks, width, None, true).0
}

fn layout_cells_in(
    chunks: &[StyledChunk],
    width: usize,
    mark: Option<usize>,
    words: bool,
) -> (Vec<Vec<Cell>>, Option<(usize, usize)>) {
    let width = width.max(2);
    let mut rows: Vec<Vec<Cell>> = vec![Vec::new()];
    let mut byte = 0;
    let mut marked = None;
    for chunk in chunks {
        let hl = chunk.hl;
        for c in chunk.text.chars() {
            if mark == Some(byte) {
                marked = Some((rows.len() - 1, rows.last().unwrap().len()));
            }
            byte += c.len_utf8();
            let row = rows.last_mut().unwrap();
            match c {
                '\n' => rows.push(Vec::new()),
                '\r' => {}
                '\t' => {
                    let to = (row.len() / 8 + 1) * 8;
                    while row.len() < to.min(width) {
                        row.push(Cell {
                            text: " ".into(),
                            hl,
                        });
                    }
                }
                c if is_zero_width(c) && !row.is_empty() => {
                    let last = row.last_mut().unwrap();
                    last.text = format!("{}{c}", last.text).into();
                }
                ' ' if words && row.len() >= width => {
                    // A space at the edge just ends the row.
                    rows.push(Vec::new());
                }
                c => {
                    let cells = if is_wide_char(c) { 2 } else { 1 };
                    if row.len() + cells > width {
                        let carry = match row.iter().rposition(|cell| cell.text == " ") {
                            Some(space) if words && space + 1 >= width / 2 => {
                                row.split_off(space + 1)
                            }
                            _ => Vec::new(),
                        };
                        rows.push(carry);
                    }
                    let row = rows.last_mut().unwrap();
                    row.push(Cell {
                        text: c.encode_utf8(&mut [0; 4]).into(),
                        hl,
                    });
                    if cells == 2 {
                        row.push(Cell {
                            text: Default::default(),
                            hl,
                        });
                    }
                }
            }
            // Prose waits for the next character to know where to break.
            if !words && rows.last().unwrap().len() >= width {
                rows.push(Vec::new());
            }
        }
    }
    if mark.is_some_and(|m| m >= byte) && marked.is_none() {
        let last = rows.len() - 1;
        marked = Some((last, rows[last].len()));
    }
    // Drop a trailing empty row left by wrapping exactly at the edge, unless
    // the cursor sits on it.
    if rows.len() > 1
        && rows.last().unwrap().is_empty()
        && marked.map(|m| m.0) != Some(rows.len() - 1)
    {
        rows.pop();
    }
    (rows, marked)
}

/// How many rows [`layout_words`] starts for this text, without laying it
/// out: the same steps, keeping only the row's length and where its spaces
/// are. Unlike it, counts the empty row a final newline opens.
fn count_rows(text: impl Iterator<Item = char>, width: usize) -> usize {
    let mut rows = 1;
    let mut len = 0;
    // The cells of the row that hold just a space.
    let mut spaces: Vec<usize> = Vec::new();
    for c in text {
        match c {
            '\n' => {
                rows += 1;
                len = 0;
                spaces.clear();
            }
            '\r' => {}
            '\t' => {
                let to = ((len / 8 + 1) * 8).min(width);
                spaces.extend(len..to.max(len));
                len = len.max(to);
            }
            c if is_zero_width(c) && len > 0 => {
                // It joins the last cell, which isn't just a space any more.
                if spaces.last() == Some(&(len - 1)) {
                    spaces.pop();
                }
            }
            ' ' if len >= width => {
                rows += 1;
                len = 0;
                spaces.clear();
            }
            c => {
                let cells = if is_wide_char(c) { 2 } else { 1 };
                if len + cells > width {
                    rows += 1;
                    // What follows the last space moves down with the word.
                    len = match spaces.last() {
                        Some(&space) if space + 1 >= width / 2 => len - (space + 1),
                        _ => 0,
                    };
                    spaces.clear();
                }
                if c == ' ' {
                    spaces.push(len);
                }
                len += cells;
            }
        }
    }
    rows
}

/// The last `max_rows` rows of [`layout_words`], and how many rows it has
/// in all, laying out only the lines those rows come from. A command's
/// output can be one message of megabytes, drawn every frame.
///
/// Counting all the rows scans the whole text, so it's done only with
/// `count`; otherwise the total is `None`.
fn layout_tail(
    chunks: &[StyledChunk],
    width: usize,
    max_rows: usize,
    count: bool,
) -> (Vec<Vec<Cell>>, Option<usize>) {
    let width = width.max(2);
    // The text between two positions, as (chunk, byte) with `to` excluded.
    let text = |from: (usize, usize), to: (usize, usize)| {
        chunks[from.0..]
            .iter()
            .enumerate()
            .take_while(move |(i, _)| from.0 + i <= to.0)
            .flat_map(move |(i, chunk)| {
                let i = from.0 + i;
                let start = if i == from.0 { from.1 } else { 0 };
                let end = if i == to.0 { to.1 } else { chunk.text.len() };
                chunk.text[start..end].chars()
            })
    };
    let end = (chunks.len(), 0);
    // A newline always starts a fresh row, so what follows one lays out the
    // same on its own. Go back a line at a time, counting the rows after
    // `from`, until they're enough.
    let mut from = (0, 0);
    let mut after = end;
    let mut counted = 1;
    let newlines = chunks
        .iter()
        .enumerate()
        .rev()
        .flat_map(|(i, c)| c.text.rmatch_indices('\n').map(move |(b, _)| (i, b + 1)));
    for start in newlines {
        // From here up to and including the newline that began `after`.
        counted += count_rows(text(start, after), width) - 1;
        after = start;
        if counted > max_rows {
            from = start;
            break;
        }
    }
    let tail: Vec<StyledChunk> = chunks[from.0..]
        .iter()
        .enumerate()
        .map(|(i, c)| StyledChunk {
            hl: c.hl,
            text: if i == 0 {
                c.text[from.1..].to_owned()
            } else {
                c.text.clone()
            },
        })
        .collect();
    let mut rows = layout_words(&tail, width);
    // The rows before `from`: those up to the newline before it, but for
    // the one that newline opens.
    let total = count.then(|| rows.len() + count_rows(text((0, 0), from), width) - 1);
    rows.drain(..rows.len().saturating_sub(max_rows));
    (rows, total)
}

/// Messages' last rows and row counts, kept between frames: counting a
/// command's output of megabytes, or wrapping one line of a megabyte, takes
/// milliseconds, and it doesn't change while the toast or `:messages`
/// shows. Holds the messages laid out in the last frame.
#[derive(Clone, Default)]
pub struct MessageRows(Rc<RefCell<Frames>>);

#[derive(Default)]
struct Frames {
    /// Laid out in the last frame, to take this frame's from.
    last: Tails,
    /// Laid out in this frame.
    now: Tails,
    /// How far the `:messages` panel could scroll in the last frame.
    history: HistoryRange,
}

/// How far the `:messages` panel can scroll, for the editor to keep its
/// scroll in range: the rows above its last page, and a page's rows.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct HistoryRange {
    pub max_scroll: usize,
    pub page: usize,
}

/// What the `:messages` panel shows: a page of rows, and how many rows of
/// the entries are above and below it.
#[derive(Debug)]
struct HistoryView {
    rows: Vec<Vec<Cell>>,
    above: usize,
    below: usize,
    /// Whether it doesn't all fit, so a row is given to the note.
    cut: bool,
}

/// Messages' last rows and row counts, by what they were laid out from.
type Tails = HashMap<TailKey, (Vec<Vec<Cell>>, Option<usize>)>;

/// Which message is laid out.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum RowsOf {
    /// A toast, by its serial.
    Toast(u64),
    /// An entry of `:messages`, by the history's serial and its index.
    History { show: u64, entry: usize },
}

/// What a message's layout depends on. Output appended to a message keeps
/// its serial but changes its text's version; a message that replaces
/// another, or one from a Neovim started again (whose serials and
/// `:messages` counts start over), has a version no text had before. So
/// the same version is always the same text.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct TailKey {
    of: RowsOf,
    /// [`MessageText::version`].
    version: u64,
    width: usize,
    max_rows: usize,
}

impl TailKey {
    fn new(of: RowsOf, content: &MessageText, width: usize, max_rows: usize) -> Self {
        TailKey {
            of,
            version: content.version(),
            width,
            max_rows,
        }
    }
}

impl MessageRows {
    /// Start a frame: what the last frame laid out is kept only while this
    /// one lays it out again.
    pub(super) fn begin(&self) {
        let mut frames = self.0.borrow_mut();
        frames.last = std::mem::take(&mut frames.now);
        frames.history = HistoryRange::default();
    }

    /// How far the `:messages` panel could scroll in the last frame (none
    /// when it wasn't shown).
    pub fn history_range(&self) -> HistoryRange {
        self.0.borrow().history
    }

    /// The rows of `:messages` `entries` the panel shows, at most
    /// `max_rows` of them, ending `scroll` rows up from the end (kept in
    /// range). Only the entries in view are laid out, and only from the
    /// lines those rows come from; the others are just counted, once per
    /// time it's shown. Each entry is laid out for the whole panel, so
    /// what's kept for it doesn't depend on its neighbours.
    fn history_view(
        &self,
        show: u64,
        entries: &[(String, MessageText)],
        cols: usize,
        max_rows: usize,
        scroll: usize,
    ) -> HistoryView {
        let of = |entry| RowsOf::History { show, entry };
        // Counted with no rows kept: a key no page's layout has.
        let totals: Vec<usize> = entries
            .iter()
            .enumerate()
            .map(|(i, (_, c))| self.layout(of(i), c, cols, 0, true).1.unwrap_or(0))
            .collect();
        let total: usize = totals.iter().sum();
        // A row less for the note when it doesn't all fit.
        let cut = total > max_rows;
        let page = if cut { max_rows - 1 } else { max_rows };
        let max_scroll = total.saturating_sub(page);
        let scroll = scroll.min(max_scroll);
        self.0.borrow_mut().history = HistoryRange { max_scroll, page };
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        // Rows of the entries after this one.
        let mut after = 0;
        for (entry, (_, content)) in entries.iter().enumerate().rev() {
            if after >= scroll + page {
                break;
            }
            let t = totals[entry];
            // This entry's rows in view, counted up from its end.
            let lo = scroll.max(after) - after;
            let hi = (scroll + page).min(after + t).saturating_sub(after);
            after += t;
            if lo >= hi {
                continue;
            }
            let (mut part, _) = self.layout(of(entry), content, cols, hi, false);
            part.truncate(part.len().saturating_sub(lo));
            part.append(&mut rows);
            rows = part;
        }
        HistoryView {
            above: total.saturating_sub(scroll + rows.len()),
            below: scroll,
            rows,
            cut,
        }
    }

    /// [`layout_tail`], from the last frame when it was laid out then, and
    /// kept for the next frame.
    fn layout(
        &self,
        of: RowsOf,
        content: &MessageText,
        width: usize,
        max_rows: usize,
        count: bool,
    ) -> (Vec<Vec<Cell>>, Option<usize>) {
        let key = TailKey::new(of, content, width, max_rows);
        let mut frames = self.0.borrow_mut();
        let laid = frames
            .last
            .remove(&key)
            .unwrap_or_else(|| layout_tail(content, width, max_rows, count));
        frames.now.insert(key, laid.clone());
        laid
    }
}

impl Builder<'_> {
    fn hl(&self, group: &str) -> HlId {
        self.ui.group_hl(group)
    }

    /// Bottom edge of the grid area.
    fn area_bottom(&self) -> Pixels {
        self.offset.y + self.m.cell_height * self.rows as f32
    }

    fn area_right(&self) -> Pixels {
        self.m.cell_width * self.cols as f32
    }

    /// Shape `text` in the UI font. Returns the line and its width.
    pub(super) fn ui_line(
        &self,
        text: &str,
        fg: Hsla,
        size: Pixels,
        weight: FontWeight,
    ) -> (gpui::ShapedLine, Pixels) {
        self.ui_line_in(self.ui_font.clone(), text, fg, size, weight)
    }

    /// [`Self::ui_line`] for a key hint (`theme::key_features`).
    fn key_line(
        &self,
        text: &str,
        fg: Hsla,
        size: Pixels,
        weight: FontWeight,
    ) -> (gpui::ShapedLine, Pixels) {
        let mut font = self.ui_font.clone();
        font.features = crate::theme::key_features();
        self.ui_line_in(font, text, fg, size, weight)
    }

    fn ui_line_in(
        &self,
        mut font: gpui::Font,
        text: &str,
        fg: Hsla,
        size: Pixels,
        weight: FontWeight,
    ) -> (gpui::ShapedLine, Pixels) {
        // GPUI shapes one line: a newline here would be drawn as nothing,
        // and debug builds assert.
        debug_assert!(!text.contains('\n'), "a UI line with a newline: {text:?}");
        font.weight = weight;
        // Icons go to the icon font by name, not through the UI font's
        // fallbacks, which can't reach the bundled font on macOS.
        let mut runs: Vec<TextRun> = Vec::new();
        for (i, ch) in text.char_indices() {
            let f = match &self.m.icon_font {
                Some(icon) if super::is_icon_char(ch) => icon,
                _ => &font,
            };
            match runs.last_mut() {
                Some(run) if run.font == *f => run.len += ch.len_utf8(),
                _ => {
                    debug_assert_eq!(runs.iter().map(|r| r.len).sum::<usize>(), i);
                    runs.push(TextRun {
                        len: ch.len_utf8(),
                        font: f.clone(),
                        color: fg,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    })
                }
            }
        }
        let line = self.window.text_system().shape_line(
            SharedString::from(text.to_string()),
            size,
            &runs,
            None,
        );
        let width = line.width;
        (line, width)
    }

    /// A bundled icon `size` big at `x`, vertically centred in a box
    /// `height` tall at `top`. Returns its width.
    fn icon(
        &mut self,
        name: &'static str,
        color: Hsla,
        size: Pixels,
        x: Pixels,
        top: Pixels,
        height: Pixels,
    ) -> Pixels {
        let bounds = Bounds::new(point(x, top + (height - size) / 2.), gpui::size(size, size));
        self.frame.items.push(Item::Icon(bounds, name, color));
        size
    }

    /// UI text, vertically centred in a box `height` tall at `top`. Returns
    /// its width.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ui_text(
        &mut self,
        text: &str,
        fg: Hsla,
        size: Pixels,
        weight: FontWeight,
        x: Pixels,
        top: Pixels,
        height: Pixels,
    ) -> Pixels {
        let (line, width) = self.ui_line(text, fg, size, weight);
        let y = top + (height - self.m.cell_height) / 2.;
        self.frame
            .items
            .push(Item::Text(point(x, y), Box::new(line)));
        width
    }

    /// Monospace text (Neovim's, highlight colours kept), unconstrained by
    /// the cell grid, vertically centred like [`Self::ui_text`].
    fn mono_text(
        &mut self,
        text: &str,
        fg: Hsla,
        x: Pixels,
        top: Pixels,
        height: Pixels,
    ) -> Pixels {
        let (line, width) = self.mono_line(text, fg);
        let y = top + (height - self.m.cell_height) / 2.;
        self.frame
            .items
            .push(Item::Text(point(x, y), Box::new(line)));
        width
    }

    /// Shape `text` in the editor's font. Returns the line and its width.
    fn mono_line(&self, text: &str, fg: Hsla) -> (gpui::ShapedLine, Pixels) {
        let run = TextRun {
            len: text.len(),
            font: self.m.font.clone(),
            color: fg,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(
            SharedString::from(text.to_string()),
            self.m.settings.size,
            &[run],
            None,
        );
        let width = line.width;
        (line, width)
    }

    /// A raised panel: palettes, menus, toasts.
    fn raised(&mut self, bounds: Bounds<Pixels>, radius: Pixels) {
        self.raised_with(bounds, radius, 1.);
    }

    /// A raised panel `opacity` opaque: a translucent one has no shadow,
    /// which would darken what shows through it.
    fn raised_with(&mut self, bounds: Bounds<Pixels>, radius: Pixels, opacity: f32) {
        self.frame.items.push(Item::Panel {
            bounds,
            background: alpha(self.chrome.raised_bg, opacity),
            border: alpha(self.chrome.border_strong, opacity),
            radius,
            shadow: (opacity >= 1.).then_some(self.chrome.shadow),
        });
    }

    /// How opaque the completion menu is: 'pumblend' makes it translucent,
    /// as Neovim blends its own menu with what's under it.
    fn pum_opacity(&self) -> f32 {
        let blend = self.ui.option_i64("pumblend").unwrap_or(0).clamp(0, 100);
        (100 - blend) as f32 / 100.
    }

    /// Rows of cells (Neovim's text) at `origin`, with their highlight
    /// backgrounds, except where they're the panel's own.
    fn cells(&mut self, rows: &[Vec<Cell>], origin: Point<Pixels>) {
        for (r, row) in rows.iter().enumerate() {
            self.row_backgrounds(row, origin + point(px(0.), self.m.cell_height * r as f32));
        }
        for (r, row) in rows.iter().enumerate() {
            self.row_text(row, origin + point(px(0.), self.m.cell_height * r as f32));
        }
    }

    /// The tabline: a strip like the docks' tab bars, with a tab per tabpage
    /// (its number and file name), a dot for unsaved changes that turns into
    /// a close button on hover (the current tab always shows it), and a
    /// button for a new tab. When the tabs don't fit, the strip slides to
    /// keep the current tab in view.
    pub(super) fn tabline(&mut self, height: Pixels, hover: Option<Point<Pixels>>) {
        let Some(tabline) = &self.ui.tabline else {
            return;
        };
        let c = self.chrome;
        let text_size = self.uim.text;
        let small = self.uim.small;
        let width = self.area_right().max(self.full_width).max(px(1.));
        let bar = Bounds::new(point(px(0.), px(0.)), size(width, height));
        self.frame.rect(bar, c.tabbar_bg);
        self.frame.rect(
            Bounds::new(point(px(0.), height - px(1.)), size(width, px(1.))),
            c.border,
        );

        let names = tab_names(tabline.tabs.iter().map(|t| t.name.as_str()));
        let close_w = px(20.);
        // Each tab: number, name, then the dot or close button.
        let shaped: Vec<(String, Pixels, Pixels)> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let name: String = name.chars().take(40).collect();
                let num = format!("{}", i + 1);
                let (_, nw) = self.ui_line(&num, c.muted, small, FontWeight::NORMAL);
                let (_, tw) = self.ui_line(&name, c.panel_fg, text_size, FontWeight::NORMAL);
                (name, nw, tw)
            })
            .collect();
        let widths: Vec<Pixels> = shaped
            .iter()
            .map(|(_, nw, tw)| px(12.) + *nw + px(8.) + *tw + px(6.) + close_w + px(6.))
            .collect();
        let new_w = height;
        let total: Pixels = widths.iter().fold(px(0.), |a, w| a + *w);
        let room = (width - new_w).max(px(0.));
        let current = tabline
            .tabs
            .iter()
            .position(|t| t.tab == tabline.current_tab)
            .unwrap_or(0);
        let current_end = widths[..=current.min(widths.len().saturating_sub(1))]
            .iter()
            .fold(px(0.), |a, w| a + *w);
        let shift = if total > room {
            (current_end - room).max(px(0.))
        } else {
            px(0.)
        };

        let outer = std::mem::take(&mut self.frame.items);
        let mut x = -shift;
        for (i, tab) in tabline.tabs.iter().enumerate() {
            let is_current = tab.tab == tabline.current_tab;
            let w = widths[i];
            let bounds = Bounds::new(point(x, px(0.)), size(w, height));
            let hovered = hover.is_some_and(|p| bounds.contains(&p) && p.x < room);
            let modified = self.ui.modified_tabs.contains(&tab.tab.0);
            if is_current {
                // Joins the editor below, with the accent along its top.
                self.frame
                    .rect(Bounds::new(bounds.origin, size(w, height)), c.editor_bg);
                self.frame
                    .rect(Bounds::new(bounds.origin, size(w, px(2.))), c.accent);
            } else if hovered {
                self.frame.rect(
                    Bounds::new(bounds.origin, size(w, height - px(1.))),
                    c.hover_bg,
                );
            }
            self.frame.rect(
                Bounds::new(point(x + w - px(1.), px(0.)), size(px(1.), height - px(1.))),
                c.border,
            );
            let (name, nw, _) = &shaped[i];
            let fg = if is_current { c.panel_fg } else { c.muted };
            let mut tx = x + px(12.);
            self.ui_text(
                &format!("{}", i + 1),
                c.muted,
                small,
                FontWeight::NORMAL,
                tx,
                px(0.),
                height,
            );
            tx += *nw + px(8.);
            self.ui_text(name, fg, text_size, FontWeight::NORMAL, tx, px(0.), height);
            let close = point(x + w - close_w - px(6.), (height - close_w) / 2.);
            let close_bounds = Bounds::new(close, size(close_w, close_w));
            if hovered || (is_current && !modified) {
                if hover.is_some_and(|p| close_bounds.contains(&p)) {
                    self.frame
                        .items
                        .push(Item::Rounded(close_bounds, RADIUS_SM, c.hover_bg));
                }
                let is = px(14.);
                self.icon(
                    ICON_CLOSE,
                    c.muted,
                    is,
                    close.x + (close_w - is) / 2.,
                    px(0.),
                    height,
                );
            } else if modified {
                let d = px(8.);
                self.frame.items.push(Item::Rounded(
                    Bounds::new(
                        point(close.x + (close_w - d) / 2., (height - d) / 2.),
                        size(d, d),
                    ),
                    d / 2.,
                    fg,
                ));
            }
            if x < room {
                let visible = |b: Bounds<Pixels>| {
                    let right = (b.origin.x + b.size.width).min(room);
                    let left = b.origin.x.max(px(0.));
                    Bounds::new(
                        point(left, b.origin.y),
                        size((right - left).max(px(0.)), b.size.height),
                    )
                };
                // The close button first, so it wins over the tab under it.
                // It's live even before the hover redraw shows it.
                self.frame
                    .tab_hits
                    .push((visible(close_bounds), TabHit::Close(i + 1)));
                self.frame
                    .tab_hits
                    .push((visible(bounds), TabHit::Select(i + 1)));
            }
            x += w;
        }
        let tabs = std::mem::replace(&mut self.frame.items, outer);
        self.frame.items.push(Item::Clip(
            Bounds::new(point(px(0.), px(0.)), size(room, height)),
            tabs,
        ));

        // The new tab button, after the tabs (or at the right edge when they
        // overflow).
        let new_x = (total - shift).min(room);
        let new_bounds = Bounds::new(point(new_x, px(0.)), size(new_w, height));
        if hover.is_some_and(|p| new_bounds.contains(&p)) {
            let inner = px(24.);
            self.frame.items.push(Item::Rounded(
                Bounds::new(
                    point(new_x + (new_w - inner) / 2., (height - inner) / 2.),
                    size(inner, inner),
                ),
                RADIUS_SM,
                c.hover_bg,
            ));
        }
        let is = px(14.);
        self.icon(
            ICON_ADD,
            c.muted,
            is,
            new_x + (new_w - is) / 2.,
            px(0.),
            height,
        );
        self.frame.tab_hits.push((new_bounds, TabHit::New));
    }

    /// The command line, as a palette near the top of the editor (or at its
    /// bottom, when the top would cover the cursor or the current match): a
    /// label for what it's for (`Command`, `Search`, an `input()` prompt),
    /// then what's typed, in the editor's font. A long prompt or a
    /// question goes above that line, and a prompt's choices are key hints
    /// under it. Returns the palette's bounds, for the completion menu.
    pub(super) fn cmdline(&mut self, was_below: bool) -> Option<CmdlineAnchor> {
        let ui = self.ui;
        let cmdline = ui.active_cmdline()?;
        let c = self.chrome;

        // What the prompt asks, shown above the input line, and its choices.
        let PromptParts {
            above,
            question,
            label,
            choices,
        } = prompt_parts(&cmdline.firstc, &cmdline.prompt);

        let mut chunks: Vec<StyledChunk> = Vec::new();
        let indent = " ".repeat(cmdline.indent);
        // A firstc we have no name for stays in the text, as Neovim shows it.
        let prefix = if label.is_empty() {
            format!("{}{indent}", cmdline.firstc)
        } else {
            indent
        };
        chunks.push(StyledChunk {
            hl: 0,
            text: prefix.clone(),
        });
        let mut content = cmdline.content.clone();
        if let Some((ch, shift)) = &cmdline.special {
            insert_special(&mut content, cmdline.pos, ch, *shift);
        }
        chunks.extend(content);
        let cursor_byte = prefix.len() + cmdline.pos;

        // Width: at least 560px, up to the area less margins.
        let max_w = (self.area_right() - MARGIN * 4.).max(px(200.));
        let (label_line, label_w) = if label.is_empty() {
            (None, px(0.))
        } else {
            let (l, w) = self.ui_line(&label, c.panel_fg, self.uim.small, FontWeight::SEMIBOLD);
            (Some(l), w + px(14.))
        };
        let text_x0 = PAD_X
            + if label_line.is_some() {
                label_w + px(10.)
            } else {
                px(0.)
            };
        let max_cols = (((max_w - text_x0 - PAD_X) / self.m.cell_width).floor() as usize).max(10);
        // A confirm question goes with its answer, above the prompt, and so
        // do the lines of a prompt before its last.
        let confirm = self.ui.messages.iter().filter(|m| m.is_confirm());
        let above = (!above.is_empty()).then(|| vec![StyledChunk { hl: 0, text: above }]);
        let block: Vec<Vec<Cell>> = confirm
            .map(|m| &m.content[..])
            .chain(self.ui.cmdline_block.iter().map(Vec::as_slice))
            .chain(above.as_deref())
            .flat_map(|line| layout_words(line, max_cols))
            .collect();
        let (lines, cursor) = layout_cells(&chunks, max_cols, Some(cursor_byte));
        let content_cols = block
            .iter()
            .chain(&lines)
            .map(|r| r.len())
            .max()
            .unwrap_or(0)
            + 1;
        let question_line = (!question.is_empty()).then(|| {
            let max = max_w - PAD_X * 2.;
            self.ui_line_fitting(&question, c.panel_fg, self.uim.text, max)
        });
        let hints = self.choice_hints(&choices);
        let width = (text_x0 + self.m.cell_width * content_cols as f32 + PAD_X)
            .max(
                question_line
                    .as_ref()
                    .map_or(px(0.), |(_, w)| *w + PAD_X * 2.),
            )
            .max(hints.as_ref().map_or(px(0.), |h| h.width + PAD_X * 2.))
            .max(px(560.))
            .min(max_w);
        let ch = self.m.cell_height;
        let input_h = (ch * lines.len() as f32 + px(20.)).max(self.uim.popup_row + px(14.));
        let block_h = if block.is_empty() {
            px(0.)
        } else {
            ch * block.len() as f32 + PAD_Y * 2.
        };
        let question_h = if question_line.is_some() {
            self.uim.popup_row + PAD_Y / 2.
        } else {
            px(0.)
        };
        let hints_h = if hints.is_some() { px(28.) } else { px(0.) };
        let height = block_h + question_h + input_h + hints_h;
        let x = ((self.area_right() - width) / 2.).max(MARGIN);

        // At the top, or at the bottom when the top would cover the cursor
        // (or the current match) and the bottom wouldn't.
        let gap = px(40.).min(self.m.cell_height * 3.);
        let top_y = self.offset.y + gap;
        let bottom_y = (self.area_bottom() - gap - height).max(top_y);
        let list_h = |b: &Self, y: Pixels, below: bool| b.wildmenu_size(y, height, below).1;
        let top_extent = Bounds::new(
            point(x, top_y),
            size(width, height + list_h(self, top_y, false)),
        );
        let bottom_list = list_h(self, bottom_y, true);
        let bottom_extent = Bounds::new(
            point(x, bottom_y - bottom_list),
            size(width, height + bottom_list),
        );
        let below = palette_below(was_below, top_extent, bottom_extent, self.cmdline_spot());
        let y = if below { bottom_y } else { top_y };
        let bounds = Bounds::new(point(x, y), size(width, height));
        self.raised(bounds, RADIUS_PALETTE);

        let mut row_y = y;
        if !block.is_empty() {
            self.cells(&block, point(x + PAD_X, row_y + PAD_Y));
            row_y += block_h;
            self.frame
                .rect(Bounds::new(point(x, row_y), size(width, px(1.))), c.border);
        }
        if let Some((line, _)) = question_line {
            let ty = row_y + PAD_Y + (self.uim.popup_row - self.m.cell_height) / 2.;
            self.frame
                .items
                .push(Item::Text(point(x + PAD_X, ty), Box::new(line)));
            row_y += question_h;
        }
        let input_top = row_y;
        if let Some(line) = label_line {
            let chip_h = px(22.).min(input_h - px(8.));
            let chip = Bounds::new(
                point(x + PAD_X, input_top + (input_h - chip_h) / 2.),
                size(label_w, chip_h),
            );
            self.frame
                .items
                .push(Item::Rounded(chip, RADIUS_SM, c.badge_bg));
            let ty = input_top + (input_h - self.m.cell_height) / 2.;
            self.frame.items.push(Item::Text(
                point(chip.origin.x + px(7.), ty),
                Box::new(line),
            ));
        }
        let text_origin = point(
            x + text_x0,
            input_top + (input_h - ch * lines.len() as f32) / 2.,
        );
        self.cells(&lines, text_origin);
        if let Some(hints) = hints {
            let top = input_top + input_h;
            self.frame
                .rect(Bounds::new(point(x, top), size(width, px(1.))), c.border);
            self.draw_choice_hints(hints, point(x + PAD_X, top), hints_h);
        }

        // A thin bar cursor, like in insert mode.
        let (cr, cc) = cursor.unwrap_or((0, 0));
        let cursor_origin = text_origin + point(self.m.cell_width * cc as f32, ch * cr as f32);
        let bar = Bounds::new(cursor_origin, gpui::size(px(2.), ch));
        self.frame.rect(bar, c.accent);
        self.frame.ime_cursor = Some(Bounds::new(
            cursor_origin,
            gpui::size(self.m.cell_width, ch),
        ));
        self.frame.cmdline_below = below;
        Some(CmdlineAnchor { bounds, below })
    }

    /// What the command-line palette mustn't cover: the current match while
    /// searching (or asking about a `:s///c` substitution), which Neovim
    /// highlights with `IncSearch`, or else the cursor's cell.
    fn cmdline_spot(&self) -> Option<Bounds<Pixels>> {
        let inc = self.ui.group_hl("IncSearch");
        let mut spot: Option<Bounds<Pixels>> = None;
        if inc != 0 {
            let want = self.ui.colors(inc);
            let is_match = |hl: HlId| {
                hl == inc
                    || (hl != 0 && want.bg != self.ui.default_colors.bg && {
                        let got = self.ui.colors(hl);
                        got.bg == want.bg && got.fg == want.fg
                    })
            };
            for gb in &self.boxes {
                let Some(grid) = self.ui.grids.get(&gb.grid) else {
                    continue;
                };
                for (r, row) in grid.rows().enumerate() {
                    for (col, cell) in row.iter().enumerate() {
                        if !is_match(cell.hl) {
                            continue;
                        }
                        let vr = self.ui.visual_row(gb.grid, r);
                        let vc = self.ui.visual_col(gb.grid, r, col);
                        let cell = Bounds::new(gb.at(vr, vc), size(gb.cell_width, gb.cell_height));
                        spot = Some(spot.map_or(cell, |s| s.union(&cell)));
                    }
                }
            }
        }
        spot.or_else(|| {
            let (gb, origin) = self.cursor_box()?;
            Some(Bounds::new(origin, size(gb.cell_width, gb.cell_height)))
        })
    }

    /// Shape a line of UI text, cut short with an ellipsis to fit `max`.
    fn ui_line_fitting(
        &self,
        text: &str,
        fg: Hsla,
        size: Pixels,
        max: Pixels,
    ) -> (gpui::ShapedLine, Pixels) {
        let (line, w) = self.ui_line(text, fg, size, FontWeight::NORMAL);
        if w <= max {
            return (line, w);
        }
        let chars: Vec<char> = text.chars().collect();
        let mut n = chars.len();
        while n > 1 {
            n -= 1;
            let cut: String = chars[..n].iter().collect::<String>() + "\u{2026}";
            let (line, w) = self.ui_line(&cut, fg, size, FontWeight::NORMAL);
            if w <= max {
                return (line, w);
            }
        }
        (line, w)
    }

    /// Key hints for a prompt's choices: each key in a chip, then its name.
    fn choice_hints(&self, choices: &[Choice]) -> Option<ChoiceHints> {
        if choices.is_empty() {
            return None;
        }
        let c = self.chrome;
        let small = self.uim.small;
        let mut items = Vec::new();
        let mut width = px(0.);
        for (i, choice) in choices.iter().enumerate() {
            let (key, kw) = self.key_line(&choice.key, c.panel_fg, small, FontWeight::SEMIBOLD);
            let fg = if choice.default { c.panel_fg } else { c.muted };
            let (name, nw) = self.ui_line(&choice.name, fg, small, FontWeight::NORMAL);
            let chip_w = kw.max(px(8.)) + px(10.);
            if i > 0 {
                width += px(14.);
            }
            width += chip_w + px(6.) + nw;
            items.push((key, kw, chip_w, name, nw));
        }
        Some(ChoiceHints { items, width })
    }

    fn draw_choice_hints(&mut self, hints: ChoiceHints, origin: Point<Pixels>, height: Pixels) {
        let c = self.chrome;
        let chip_h = px(18.);
        let text_y = origin.y + (height - self.m.cell_height) / 2.;
        let mut x = origin.x;
        for (key, kw, chip_w, name, nw) in hints.items {
            let chip = Bounds::new(
                point(x, origin.y + (height - chip_h) / 2.),
                size(chip_w, chip_h),
            );
            self.frame
                .items
                .push(Item::Rounded(chip, RADIUS_SM, c.badge_bg));
            self.frame.items.push(Item::Text(
                point(x + (chip_w - kw) / 2., text_y),
                Box::new(key),
            ));
            x += chip_w + px(6.);
            self.frame
                .items
                .push(Item::Text(point(x, text_y), Box::new(name)));
            x += nw + px(14.);
        }
    }

    /// The completion menu. For the command line, a list under its palette;
    /// in the editor, below the completed word (or above, if there's no
    /// room), with a kind icon per item.
    pub(super) fn popupmenu(&mut self, cmdline: Option<CmdlineAnchor>) {
        let Some(pum) = &self.ui.popupmenu else {
            return;
        };
        if pum.items.is_empty() {
            return;
        }
        match (pum.anchor, cmdline) {
            (PopupmenuAnchor::Cmdline { .. }, Some(anchor)) => self.wildmenu(anchor),
            (PopupmenuAnchor::Grid { grid, row, col }, _) => {
                // Where the grid's cells were drawn (smaller in a hover).
                let at = match self.grid_box(grid) {
                    Some(gb) => Some(gb.at(row as f32, col as f32)),
                    None => self
                        .ui
                        .grid_origin(grid)
                        .map(|(r0, c0)| self.at(r0 + row as f64, c0 + col as f64)),
                };
                if let Some(at) = at {
                    self.completion(at);
                }
            }
            _ => {}
        }
    }

    /// Note where the menu is for Neovim: the cells of the global grid it
    /// covers, rounded outward (the menu's rows and fonts don't follow the
    /// cell grid), so the docs float Neovim is told to put beside it doesn't
    /// overlap it.
    fn report_pum(&mut self, bounds: Bounds<Pixels>) {
        let Some(gb) = self.grid_box(GLOBAL_GRID) else {
            return;
        };
        let (rows, cols) = (gb.rows as i64, gb.cols as i64);
        if rows == 0 || cols == 0 {
            return;
        }
        let (r0, c0) = gb.cell_at(bounds.origin);
        // The cell holding the menu's last pixel.
        let last = bounds.bottom_right() - point(px(0.5), px(0.5));
        let (r1, c1) = gb.cell_at(last);
        let (r0, c0) = (r0.clamp(0, rows - 1), c0.clamp(0, cols - 1));
        let (r1, c1) = (r1.clamp(r0, rows - 1), c1.clamp(c0, cols - 1));
        self.frame.pum_bounds = Some(nvim_ui::PumBounds {
            width: (c1 - c0 + 1) as u32,
            height: (r1 - r0 + 1) as u32,
            row: r0 as u32,
            col: c0 as u32,
        });
    }

    /// Visible rows of the menu and the first one, keeping the selection in
    /// view.
    fn pum_window(&self, room: usize) -> (usize, usize) {
        let Some(pum) = &self.ui.popupmenu else {
            return (0, 0);
        };
        let limit = match self.ui.option_i64("pumheight") {
            Some(h) if h > 0 => h as usize,
            _ => 12,
        };
        let visible = pum.items.len().min(limit).min(room.max(1));
        let first = match pum.selected {
            Some(s) if s >= visible => s + 1 - visible,
            _ => 0,
        };
        (visible, first)
    }

    /// A thin scrollbar along a menu's right edge, when it has more items
    /// than show.
    fn menu_scrollbar(&mut self, list: Bounds<Pixels>, visible: usize, first: usize, total: usize) {
        if total <= visible {
            return;
        }
        let track = list.size.height;
        let thumb_h = (track * (visible as f32 / total as f32)).max(px(16.));
        let thumb_y = (track - thumb_h) * (first as f32 / (total - visible) as f32);
        let bounds = Bounds::new(
            point(
                list.origin.x + list.size.width - px(5.),
                list.origin.y + thumb_y,
            ),
            size(px(3.), thumb_h),
        );
        self.frame
            .items
            .push(Item::Pill(bounds, alpha(self.chrome.panel_fg, 0.3)));
    }

    fn wild_row_h(&self) -> Pixels {
        self.uim.popup_row.max(self.m.cell_height + px(6.))
    }

    /// How many completion rows fit beside a palette at `y`, `height` tall:
    /// under it, or above it when it's at the bottom.
    fn wild_room(&self, y: Pixels, height: Pixels, below: bool) -> usize {
        let space = if below {
            y - px(4.) - self.offset.y - MARGIN
        } else {
            self.area_bottom() - (y + height + px(4.)) - MARGIN
        };
        ((space / self.wild_row_h()).floor() as usize).saturating_sub(1)
    }

    /// Where the command-line completion list goes beside a palette at `y`,
    /// `height` tall, and how much room it takes with its gap (zero when
    /// there's no list).
    fn wildmenu_size(&self, y: Pixels, height: Pixels, below: bool) -> (Pixels, Pixels) {
        let shown = self.ui.popupmenu.as_ref().is_some_and(|p| {
            !p.items.is_empty() && matches!(p.anchor, PopupmenuAnchor::Cmdline { .. })
        });
        if !shown {
            return (y + height, px(0.));
        }
        let (visible, _) = self.pum_window(self.wild_room(y, height, below));
        let list_h = self.wild_row_h() * visible as f32 + px(8.);
        let top = if below {
            y - px(4.) - list_h
        } else {
            y + height + px(4.)
        };
        (top, list_h + px(4.))
    }

    /// Command-line completion: rows under the palette, its width.
    fn wildmenu(&mut self, anchor: CmdlineAnchor) {
        let ui = self.ui;
        let Some(pum) = &ui.popupmenu else {
            return;
        };
        let c = self.chrome;
        let row_h = self.wild_row_h();
        let (top, _) = self.wildmenu_size(
            anchor.bounds.origin.y,
            anchor.bounds.size.height,
            anchor.below,
        );
        let (visible, first) = self.pum_window(self.wild_room(
            anchor.bounds.origin.y,
            anchor.bounds.size.height,
            anchor.below,
        ));
        let x = anchor.bounds.origin.x;
        let width = anchor.bounds.size.width;
        let height = row_h * visible as f32 + px(8.);
        let bounds = Bounds::new(point(x, top), size(width, height));
        let opacity = self.pum_opacity();
        self.raised_with(bounds, RADIUS_POPOVER, opacity);
        self.report_pum(bounds);
        let words: Vec<&str> = pum.items.iter().map(|i| i.word.as_str()).collect();
        let paths = looks_like_paths(&words);
        for (i, item) in pum.items.iter().enumerate().skip(first).take(visible) {
            let selected = pum.selected == Some(i);
            let ry = top + px(4.) + row_h * (i - first) as f32;
            let row = Bounds::new(point(x + px(4.), ry), size(width - px(8.), row_h));
            if selected {
                self.frame.items.push(Item::Rounded(
                    row,
                    RADIUS_ROW,
                    alpha(c.selection_bg, opacity),
                ));
            }
            let fg = if selected { c.selection_fg } else { c.panel_fg };
            let mut tx = x + PAD_X;
            if paths {
                let (glyph, col) = if item.word.ends_with('/') {
                    (ICON_FOLDER, c.accent)
                } else {
                    (ICON_FILE, c.muted)
                };
                tx += self.icon(glyph, col, self.uim.icon, tx, ry, row_h) + px(8.);
            }
            let w = self.mono_text(&item.word, fg, tx, ry, row_h);
            if !item.menu.is_empty() {
                let (line, mw) =
                    self.ui_line(&item.menu, c.muted, self.uim.small, FontWeight::NORMAL);
                let mx = (x + width - PAD_X - mw).max(tx + w + px(16.));
                self.frame.items.push(Item::Text(
                    point(mx, ry + (row_h - self.m.cell_height) / 2.),
                    Box::new(line),
                ));
            }
        }
        let list = Bounds::new(
            point(x, top + px(4.)),
            size(width - px(2.), height - px(8.)),
        );
        self.menu_scrollbar(list, visible, first, pum.items.len());
    }

    /// Completion in the editor: kind icon, the word in the editor's font,
    /// and the kind or menu text on the right.
    fn completion(&mut self, anchor: Point<Pixels>) {
        let ui = self.ui;
        let Some(pum) = &ui.popupmenu else {
            return;
        };
        let c = self.chrome;
        let cell_h = self.m.cell_height;
        let row_h = (cell_h + px(6.)).max(self.uim.row);
        let below = ((self.area_bottom() - (anchor.y + cell_h)) / row_h).floor() as usize;
        let above = ((anchor.y - self.offset.y) / row_h).floor() as usize;
        let (visible, first) = self.pum_window(below.max(above).saturating_sub(1));
        let place_below = below.saturating_sub(1) >= visible || below >= above;

        let icon_w = px(18.);
        let has_icons = pum.items.iter().any(|i| kind_icon(&i.kind).is_some());
        let lead = px(6.) + if has_icons { icon_w + px(8.) } else { px(2.) };
        let word_w = pum
            .items
            .iter()
            .map(|i| i.word.chars().take(48).count())
            .max()
            .unwrap_or(0) as f32
            * self.m.cell_width;
        // Kind text only where there's no icon for it (`[LSP]`, Vim's `v`).
        let extra = |i: &nvim_ui::redraw::PopupmenuItem| -> String {
            let kind = if kind_icon(&i.kind).is_some() {
                ""
            } else {
                i.kind.trim()
            };
            [kind, i.menu.trim()]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("  ")
                .chars()
                .take(40)
                .collect()
        };
        // Shaping every item's text each frame costs too much with hundreds
        // of items: shape only the longest few by characters, which in a
        // proportional font is close enough to find the widest.
        let mut extras: Vec<String> = pum.items.iter().map(extra).collect();
        extras.sort_unstable_by_key(|e| std::cmp::Reverse(e.chars().count()));
        let extra_w = extras
            .iter()
            .take(8)
            .filter(|e| !e.is_empty())
            .map(|e| {
                self.ui_line(e, c.muted, self.uim.small, FontWeight::NORMAL)
                    .1
                    + px(16.)
            })
            .fold(px(0.), |a, b| a.max(b));
        let width = (px(4.) + lead + word_w + extra_w + px(14.))
            .max(px(160.))
            .min(self.area_right() - MARGIN * 2.);
        let height = row_h * visible as f32 + px(8.);
        // Line the words up with the completed word.
        let mut x = anchor.x - px(4.) - lead;
        x = x.min(self.area_right() - width - MARGIN).max(px(0.));
        let y = if place_below {
            anchor.y + cell_h + px(2.)
        } else {
            anchor.y - height - px(2.)
        };
        let bounds = Bounds::new(point(x, y), size(width, height));
        let opacity = self.pum_opacity();
        self.raised_with(bounds, RADIUS_POPOVER, opacity);
        self.report_pum(bounds);
        for (i, item) in pum.items.iter().enumerate().skip(first).take(visible) {
            let selected = pum.selected == Some(i);
            let ry = y + px(4.) + row_h * (i - first) as f32;
            let row = Bounds::new(point(x + px(4.), ry), size(width - px(8.), row_h));
            if selected {
                self.frame.items.push(Item::Rounded(
                    row,
                    RADIUS_ROW,
                    alpha(c.selection_bg, opacity),
                ));
            }
            let fg = if selected { c.selection_fg } else { c.panel_fg };
            if let Some((glyph, group)) = kind_icon(&item.kind) {
                let id = self.hl(group);
                let kc = if id != 0 && self.ui.colors(id).fg != self.ui.default_colors.fg {
                    crate::theme::readable(color(self.ui.colors(id).fg), c.raised_bg, 3.)
                } else {
                    c.muted
                };
                let badge = Bounds::new(
                    point(x + px(10.), ry + (row_h - icon_w) / 2.),
                    size(icon_w, icon_w),
                );
                self.frame
                    .items
                    .push(Item::Rounded(badge, RADIUS_SM, alpha(kc, 0.16)));
                let is = (icon_w - px(4.)).min(self.uim.icon);
                self.icon(
                    glyph,
                    kc,
                    is,
                    badge.origin.x + (icon_w - is) / 2.,
                    badge.origin.y,
                    icon_w,
                );
            }
            let word: String = item.word.chars().take(48).collect();
            let tx = x + px(4.) + lead;
            let w = self.mono_text(&word, fg, tx, ry, row_h);
            let e = extra(item);
            if !e.is_empty() {
                let (line, ew) = self.ui_line(&e, c.muted, self.uim.small, FontWeight::NORMAL);
                let ex = (x + width - px(12.) - ew).max(tx + w + px(12.));
                self.frame.items.push(Item::Text(
                    point(ex, ry + (row_h - cell_h) / 2.),
                    Box::new(line),
                ));
            }
        }
        let list = Bounds::new(point(x, y + px(4.)), size(width - px(2.), height - px(8.)));
        self.menu_scrollbar(list, visible, first, pum.items.len());
    }

    /// The top of the statusline under the windows (the global one, or the
    /// bottom window's), where the global grid draws it (below the buffer
    /// tab strips), or `None` without one (see [`UiState::bottom_rows`]).
    pub(super) fn bottom_statusline(&self) -> Option<Pixels> {
        let (below, message) = self.ui.bottom_rows();
        if below <= message {
            return None;
        }
        let rows = self.ui.grids.get(&GLOBAL_GRID)?.height;
        let gb = self.grid_box(GLOBAL_GRID)?;
        Some(gb.at((rows - below) as f32, 0.).y)
    }

    /// Messages, as toasts stacked in the bottom-right corner, newest at the
    /// bottom: a severity icon for errors, warnings and questions, Neovim's
    /// text in the editor's font, and a count when repeated.
    pub(super) fn messages(&mut self) {
        let ui = self.ui;
        if ui.messages.is_empty() {
            return;
        }
        let c = self.chrome;
        let max_w = (self.area_right() * 0.6).clamp(px(240.), px(720.));
        let max_cols =
            ((max_w / self.m.cell_width).floor() as usize).min(self.cols.saturating_sub(8).max(10));
        // Above the plugins' notifications.
        let line = self.frame.message_line;
        let corner = corner_bottom(self.area_bottom(), self.bottom_statusline());
        let mut y = notices_bottom(corner, self.full_width, self.messages_inset, line)
            - self.messages_inset;
        let in_cmdline = ui.active_cmdline().is_some();

        let shown: Vec<_> = ui
            .messages
            .iter()
            .rev()
            // A confirm question is drawn in the command line panel, and the
            // search count in the status row.
            .filter(|m| !(in_cmdline && m.is_confirm()) && !m.is_search_count())
            .collect();
        let ch = self.m.cell_height;
        if shown.is_empty() {
            // Only the search count, shown in the status bar.
            return;
        }
        for message in shown {
            // Keep huge outputs (`:ls`, `:set all`) to their last lines, and
            // say how much was left out.
            let max_rows = (self.rows / 2).max(3);
            let (mut rows, total) = self.message_rows.layout(
                RowsOf::Toast(message.serial),
                &message.content,
                max_cols,
                max_rows,
                true,
            );
            let total = total.unwrap_or(0);
            let mut hidden = 0;
            if total > max_rows {
                hidden = total - max_rows + 1;
                // A row less, for the note.
                rows.drain(..rows.len() + 1 - max_rows);
            }
            let (icon, icon_color) = if message.is_error() {
                (Some(ICON_ERROR), c.error)
            } else if message.is_warning() {
                (Some(ICON_WARNING), c.warn)
            } else if message.is_confirm() {
                (Some(ICON_QUESTION), c.accent)
            } else {
                (None, c.muted)
            };
            let icon_w = if icon.is_some() { px(24.) } else { px(0.) };
            let count = (message.count > 1).then(|| format!("\u{00d7}{}", message.count));
            let count_w = count.as_ref().map_or(px(0.), |t| {
                self.ui_line(t, c.panel_fg, self.uim.small, FontWeight::MEDIUM)
                    .1
                    + px(22.)
            });
            let note = (hidden > 0).then(|| truncation_note(hidden));
            let extra_lines = note.is_some() as usize;
            let line_h = self.uim.small + px(8.);
            let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
            let mut text_w = self.m.cell_width * cols as f32;
            // The note is a line of its own: room for it too.
            if let Some(note) = &note {
                let w = self
                    .ui_line(note, c.muted, self.uim.small, FontWeight::NORMAL)
                    .1;
                text_w = text_w.max(w);
            }
            let width = (PAD_X * 2. + icon_w + text_w + count_w).max(px(160.));
            let height = PAD_Y * 2. + ch * rows.len() as f32 + line_h * extra_lines as f32 + px(2.);
            let x = (self.area_right() - width - MARGIN).max(px(0.));
            // Above the message line where it would cover it (#263).
            if let Some(line) = line
                && Bounds::new(point(x, y - height), size(width, height)).intersects(&line)
            {
                y = y.min(line.top() - SPACE_1);
            }
            if y - height < self.offset.y {
                break;
            }
            y -= height;
            let origin = point(x, y);
            let bounds = Bounds::new(origin, size(width, height));
            self.raised(bounds, RADIUS_POPOVER);
            let mut ty = y + PAD_Y + px(1.);
            if let Some(glyph) = icon {
                self.icon(glyph, icon_color, self.uim.icon, x + PAD_X, ty, ch);
            }
            let tx = x + PAD_X + icon_w;
            if let Some(note) = &note {
                self.ui_text(
                    note,
                    c.muted,
                    self.uim.small,
                    FontWeight::NORMAL,
                    tx,
                    ty,
                    line_h,
                );
                ty += line_h;
            }
            self.cells(&rows, point(tx, ty));
            ty += ch * rows.len() as f32;
            if let Some(count) = &count {
                let (line, w) = self.ui_line(count, c.panel_fg, self.uim.small, FontWeight::MEDIUM);
                let pill_h = px(18.);
                let pill = Bounds::new(
                    point(
                        x + width - PAD_X - w - px(12.),
                        y + PAD_Y + (ch - pill_h) / 2. + px(1.),
                    ),
                    size(w + px(12.), pill_h),
                );
                self.frame.items.push(Item::Pill(pill, c.badge_bg));
                self.frame.items.push(Item::Text(
                    point(pill.origin.x + px(6.), pill.origin.y + (pill_h - ch) / 2.),
                    Box::new(line),
                ));
            }
            self.frame.message_hits.push((bounds, Some(message.serial)));
            y -= px(8.);
        }
    }

    /// The mode, pending keys and search count that the layout has no
    /// status item for, where Neovim's message line would show them. With
    /// 'cmdheight' 1 or more that's Neovim's empty message row, flat on the
    /// editor's background. With 'cmdheight' 0 it's a raised strip one row
    /// tall at the bottom left, in the last row above the bottom statusline
    /// (never over it), over the windows rather than taking a row from
    /// them; while the cursor is on that row, at any column, it moves to
    /// the bottom right of a row above, so it never hides the cursor or the
    /// line being edited. Wherever the toasts and the plugins'
    /// notifications would cover it, they stack above it
    /// ([`Builder::messages`], [`notices_bottom`]). The mode is a pill in its colour, as in
    /// the status bar, and recording gets its red dot. Clicks go through to
    /// the text under it.
    pub(super) fn message_line(&mut self) {
        let line = &self.message_line;
        if line.is_empty() {
            return;
        }
        let (mode, kind, rest) = (line.mode.clone(), line.kind, line.rest.clone());
        let (showcmd, search) = (line.showcmd.clone(), line.search.clone());
        let c = self.chrome;
        let ch = self.m.cell_height;
        let (small, text) = (self.uim.small, self.uim.text);
        let gap = px(10.);
        let pill_h = px(18.);
        let pill_pad = px(7.);
        let dot = px(7.);
        let recording = rest.starts_with("recording");
        // Shape first, for the strip's width.
        let mode = (!mode.is_empty()).then(|| {
            let bg = kind.map_or(c.accent, |k| crate::status::mode_color(k, &c));
            let fg = crate::theme::on_color(bg, c);
            let (shaped, w) = self.ui_line(&mode, fg, small, FontWeight::SEMIBOLD);
            (shaped, w + pill_pad * 2., bg)
        });
        let rest = (!rest.is_empty()).then(|| {
            let (shaped, w) = self.ui_line(&rest, c.panel_fg, text, FontWeight::NORMAL);
            let lead = if recording { dot + px(5.) } else { px(0.) };
            (shaped, lead + w)
        });
        let showcmd = (!showcmd.is_empty()).then(|| self.mono_line(&showcmd, c.panel_fg));
        let search = (!search.is_empty()).then(|| self.mono_line(&search, c.muted));
        let widths: Vec<Pixels> = [
            mode.as_ref().map(|m| m.1),
            rest.as_ref().map(|r| r.1),
            showcmd.as_ref().map(|s| s.1),
            search.as_ref().map(|s| s.1),
        ]
        .into_iter()
        .flatten()
        .collect();
        let content = widths.iter().fold(px(0.), |a, w| a + *w) + gap * (widths.len() - 1) as f32;
        let (_, message_rows) = self.ui.bottom_rows();
        let (top, mut tx) = if message_rows > 0 {
            // 'cmdheight' leaves Neovim's message area empty: the strip's
            // text goes in its last row, on the editor's background as
            // Neovim would draw it, a column in. It covers nothing there,
            // the cursor included. The global grid's box counts the buffer
            // tab strips above the row.
            let top = self
                .ui
                .grids
                .get(&GLOBAL_GRID)
                .zip(self.grid_box(GLOBAL_GRID))
                .map_or(self.area_bottom() - ch, |(g, gb)| {
                    gb.at(g.height.saturating_sub(1) as f32, 0.).y
                });
            if top < self.offset.y || content + self.m.cell_width > self.area_right() {
                return;
            }
            self.frame.message_line = Some(Bounds::new(
                point(self.m.cell_width, top),
                size(content, ch),
            ));
            (top, self.m.cell_width)
        } else {
            // One of the global grid's rows tall, so it never straddles two:
            // the last row above the statusline under the windows (or the
            // grid's last row without one), over the windows' text.
            let height = ch;
            let width = content + PAD_X * 2.;
            let (below, _) = self.ui.bottom_rows();
            let Some((global, gb)) = self
                .ui
                .grids
                .get(&GLOBAL_GRID)
                .zip(self.grid_box(GLOBAL_GRID).copied())
            else {
                return;
            };
            let Some(last) = global.height.checked_sub(below + 1) else {
                return;
            };
            let row_y = |row: usize| gb.at(row as f32, 0.).y;
            // The cursor's buffer line, from its first screen row to its
            // last when it wraps: the line being edited.
            let editing = self.cursor_line();
            // The floats' cards, whose text the strip would hide.
            let floats: Vec<Bounds<Pixels>> = self
                .boxes
                .iter()
                .filter(|b| {
                    matches!(
                        self.ui.placements.get(&b.grid),
                        Some(Placement::Float { .. })
                    )
                })
                .map(|b| {
                    let cells = size(b.cell_width * b.cols as f32, b.cell_height * b.rows as f32);
                    b.panel
                        .unwrap_or_else(|| Bounds::new(b.origin, cells).dilate(super::floats::PAD))
                })
                .collect();
            // Whether a strip at (`x`, `y`) is in the way: on a row of the
            // cursor's line, at any column (over the cursor or the line being
            // edited), or over a float.
            let blocked = |x: Pixels, y: Pixels| {
                let strip = Bounds::new(point(x, y), size(width, height));
                editing.is_some_and(|(top, bottom)| top < y + height && bottom > y)
                    || floats.iter().any(|f| f.intersects(&strip))
            };
            let mut x = MARGIN;
            let mut y = row_y(last);
            if blocked(x, y) {
                // To the bottom right, on the lowest row off the cursor's
                // line and the floats and above the plugins' notifications,
                // like the toasts.
                let corner = corner_bottom(self.area_bottom(), self.bottom_statusline());
                let floor = if self.messages_inset > px(0.) {
                    corner - self.messages_inset
                } else {
                    y + height
                };
                let right = self.area_right() - MARGIN - width;
                let row = (0..last)
                    .rev()
                    .find(|&r| row_y(r) + height <= floor && !blocked(right, row_y(r)));
                if let Some(row) = row {
                    (x, y) = (right, row_y(row));
                }
            }
            if y < self.offset.y || x < px(0.) || x + width > self.area_right() {
                return;
            }
            let strip = Bounds::new(point(x, y), size(width, height));
            self.frame.message_line = Some(strip);
            self.raised(strip, RADIUS_POPOVER);
            (y, x + PAD_X)
        };
        let pill_h = pill_h.min(ch);
        let baseline = top + (ch - self.m.cell_height) / 2.;
        if let Some((shaped, w, bg)) = mode {
            let pill = Bounds::new(point(tx, top + (ch - pill_h) / 2.), size(w, pill_h));
            self.frame.items.push(Item::Rounded(pill, RADIUS_SM, bg));
            self.frame
                .items
                .push(Item::Text(point(tx + pill_pad, baseline), Box::new(shaped)));
            tx += w + gap;
        }
        if let Some((shaped, w)) = rest {
            let mut rx = tx;
            if recording {
                let d = Bounds::new(point(rx, top + (ch - dot) / 2.), size(dot, dot));
                self.frame.items.push(Item::Rounded(d, dot / 2., c.error));
                rx += dot + px(5.);
            }
            self.frame
                .items
                .push(Item::Text(point(rx, baseline), Box::new(shaped)));
            tx += w + gap;
        }
        for (shaped, w) in [showcmd, search].into_iter().flatten() {
            self.frame
                .items
                .push(Item::Text(point(tx, baseline), Box::new(shaped)));
            tx += w + gap;
        }
    }

    /// `:messages` output, in a large panel in the middle of the window,
    /// under a title. Output longer than the panel starts at its end and
    /// scrolls (the editor moves `message_history_scroll`), with a note
    /// over it saying how much is above or below.
    pub(super) fn message_history(&mut self) {
        let Some(entries) = &self.ui.message_history else {
            return;
        };
        let c = self.chrome;
        let cols = self.cols.saturating_sub(8).clamp(10, 120);
        let max_rows = (self.rows * 7 / 10).max(3);
        let view = self.message_rows.history_view(
            self.ui.message_history_serial,
            entries,
            cols,
            max_rows,
            self.ui.message_history_scroll,
        );
        let mut rows = view.rows;
        if rows.is_empty() {
            rows.push(Vec::new());
        }
        let note = view.cut.then(|| history_note(view.above, view.below));
        let note_h = if note.is_some() {
            self.uim.small + px(8.)
        } else {
            px(0.)
        };
        let title_h = self.uim.popup_row + px(8.);
        let width = self.m.cell_width * cols as f32 + PAD_X * 2.;
        let height = title_h + note_h + self.m.cell_height * rows.len() as f32 + PAD_Y * 2.;
        let x = ((self.area_right() - width) / 2.).max(px(0.));
        let y = self.offset.y + ((self.area_bottom() - self.offset.y - height) / 2.).max(px(0.));
        self.raised(
            Bounds::new(point(x, y), size(width, height)),
            RADIUS_PALETTE,
        );
        self.ui_text(
            "Messages",
            c.panel_fg,
            self.uim.text,
            FontWeight::SEMIBOLD,
            x + PAD_X,
            y,
            title_h,
        );
        self.frame.rect(
            Bounds::new(point(x, y + title_h), size(width, px(1.))),
            mix(c.border_strong, c.raised_bg, 0.3),
        );
        let mut ty = y + title_h + PAD_Y;
        if let Some(note) = &note {
            self.ui_text(
                note,
                c.muted,
                self.uim.small,
                FontWeight::NORMAL,
                x + PAD_X,
                ty,
                note_h,
            );
            ty += note_h;
        }
        self.cells(&rows, point(x + PAD_X, ty));
    }
}

/// The note over the `:messages` panel when it doesn't all fit: how many
/// lines are above the rows shown, or, at the top, below them (#338).
fn history_note(above: usize, below: usize) -> String {
    if above > 0 {
        format!("\u{2026} {above} earlier lines: k, Ctrl+U or the wheel")
    } else {
        format!("\u{2026} {below} later lines: j, Ctrl+D or the wheel")
    }
}

/// Where the command line palette is, for the completion menu under it.
#[derive(Debug, Clone, Copy)]
pub(super) struct CmdlineAnchor {
    pub bounds: Bounds<Pixels>,
    /// At the bottom of the editor, so the menu goes above it.
    pub below: bool,
}

/// Shaped key hints for a prompt's choices: key, its width, its chip's
/// width, name, its width. `width` is the whole row's.
struct ChoiceHints {
    items: Vec<(gpui::ShapedLine, Pixels, Pixels, gpui::ShapedLine, Pixels)>,
    width: Pixels,
}

/// Show a pending special character (after `<C-v>` etc.) at byte `pos`.
fn insert_special(content: &mut Vec<StyledChunk>, pos: usize, c: &str, shift: bool) {
    let mut text = styled_plain(content);
    let pos = pos.min(text.len());
    if !shift && let Some(next) = text[pos..].chars().next() {
        text.replace_range(pos..pos + next.len_utf8(), "");
    }
    text.insert_str(pos, c);
    *content = vec![StyledChunk { hl: 0, text }];
}

/// The note over a toast cut to its last rows: how many lines were left
/// out, and where to read them. `g<` shows the last command's output again
/// in the Messages panel whatever its kind (`:!` output, `:echo`,
/// `:lua print()`, errors), while `:messages` has only what Neovim keeps in
/// its history, which leaves out `:!` and `:echo` output (#213). What a
/// typed command printed goes at the next key, so its cut toast is always
/// the last command's output; a plugin's long message is in `g<` too until
/// the next command.
fn truncation_note(hidden: usize) -> String {
    format!("\u{2026} {hidden} more lines, press g< to see them")
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvim_ui::ui::Message;

    fn keys(choices: &[Choice]) -> Vec<(&str, &str, bool)> {
        choices
            .iter()
            .map(|c| (c.key.as_str(), c.name.as_str(), c.default))
            .collect()
    }

    #[test]
    fn substitute_prompt_splits_into_question_and_keys() {
        let (q, choices) = prompt_choices(
            "replace with CRATES? (y)es/(n)o/(a)ll/(q)uit/(l)ast/scroll up(^E)/down(^Y)",
        )
        .unwrap();
        assert_eq!(q, "replace with CRATES?");
        assert_eq!(
            keys(&choices),
            [
                ("y", "yes", false),
                ("n", "no", false),
                ("a", "all", false),
                ("q", "quit", false),
                ("l", "last", false),
                ("^E", "scroll up", false),
                ("^Y", "down", false),
            ]
        );
    }

    #[test]
    fn confirm_prompt_keeps_its_default() {
        let (q, choices) = prompt_choices("[Y]es, (N)o, (C)ancel: ").unwrap();
        assert_eq!(q, "");
        assert_eq!(
            keys(&choices),
            [
                ("Y", "Yes", true),
                ("N", "No", false),
                ("C", "Cancel", false)
            ]
        );
    }

    #[test]
    fn a_lone_ok_is_a_choice() {
        let (_, choices) = prompt_choices("[O]k: ").unwrap();
        assert_eq!(keys(&choices), [("O", "Ok", true)]);
    }

    #[test]
    fn other_prompts_are_not_choices() {
        assert!(prompt_choices("A rather long prompt that goes on and on: ").is_none());
        assert!(prompt_choices("Name: ").is_none());
        assert!(prompt_choices("Delete (y)es: ").is_none());
        assert!(prompt_choices("Rename (old)/new: ").is_none());
    }

    #[test]
    fn long_prompts_leave_the_chip() {
        assert_eq!(cmdline_label("", "Name: "), "Name");
        assert_eq!(
            cmdline_label("", "A rather long prompt that goes on and on: "),
            "Input"
        );
        assert_eq!(cmdline_label("/", ""), "Search");
    }

    #[test]
    fn multi_line_prompts_show_every_line() {
        let rows = |text: &str| -> Vec<String> {
            layout_words(&[chunk(text)], 80)
                .iter()
                .map(|r| r.iter().map(|c| c.text.as_str()).collect())
                .collect()
        };
        // Short: the last line is the chip, the first goes above.
        let p = prompt_parts("", "Line one\nLine two: ");
        assert_eq!(rows(&p.above), ["Line one"]);
        assert_eq!(p.label, "Line two");
        assert_eq!(p.question, "");
        // Three lines, the last too long for the chip: it's the question.
        let p = prompt_parts(
            "",
            "First line\nSecond line\nA rather long prompt that goes on and on: ",
        );
        assert_eq!(rows(&p.above), ["First line", "Second line"]);
        assert_eq!(p.question, "A rather long prompt that goes on and on:");
        assert_eq!(p.label, "Input");
        // A long line before the last still goes above, whole.
        let long = "Delete these files from the project, which cannot be undone";
        let p = prompt_parts("", &format!("{long}\r\n a.txt\n b.txt\nSure? "));
        assert_eq!(rows(&p.above), [long, " a.txt", " b.txt"]);
        assert_eq!(p.label, "Sure?");
        // A key prompt's last line still gives choices.
        let p = prompt_parts("", "Delete a.txt?\n(y)es/(n)o: ");
        assert_eq!(rows(&p.above), ["Delete a.txt?"]);
        assert_eq!(keys(&p.choices), [("y", "yes", false), ("n", "no", false)]);
        assert_eq!(p.label, "Confirm");
        // Nothing that's shaped as one line has a newline.
        for prompt in [
            "Line one\nLine two: ",
            "a\nb\nA rather long prompt that goes on and on: ",
            "Ends with a newline\n",
            "\n\n",
        ] {
            let p = prompt_parts("@", prompt);
            for line in [&p.question, &p.label] {
                assert!(!line.contains(['\n', '\r']), "{prompt:?}: {line:?}");
            }
        }
        // One line is as before.
        let p = prompt_parts("", "Name: ");
        assert_eq!((p.above.as_str(), p.label.as_str()), ("", "Name"));
    }

    #[test]
    fn palette_moves_only_to_uncover_the_spot() {
        let b = |y: f32| Bounds::new(point(px(100.), px(y)), size(px(500.), px(50.)));
        let (top, bottom) = (b(40.), b(600.));
        let spot = |y: f32| Some(Bounds::new(point(px(300.), px(y)), size(px(8.), px(17.))));
        // Clear: stays where it was.
        assert!(!palette_below(false, top, bottom, spot(300.)));
        assert!(palette_below(true, top, bottom, spot(300.)));
        assert!(!palette_below(false, top, bottom, None));
        // Covered: moves to the other end, and back only when covered there.
        assert!(palette_below(false, top, bottom, spot(60.)));
        assert!(palette_below(true, top, bottom, spot(60.)));
        assert!(!palette_below(true, top, bottom, spot(620.)));
        // Covered at both ends (a short window): stays.
        let tall = Bounds::new(point(px(300.), px(50.)), size(px(8.), px(600.)));
        assert!(!palette_below(false, top, bottom, Some(tall)));
    }

    fn chunk(text: &str) -> StyledChunk {
        StyledChunk {
            hl: 0,
            text: text.into(),
        }
    }

    fn text(rows: &[Vec<Cell>]) -> Vec<String> {
        rows.iter()
            .map(|r| r.iter().map(|c| c.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn tab_names_add_a_folder_only_to_tell_files_apart() {
        let names = tab_names(
            [
                "/a/src/lib.rs",
                "/a/tests/lib.rs",
                "/a/README.md",
                "",
                "/a/README.md",
            ]
            .into_iter(),
        );
        assert_eq!(
            names,
            [
                "src/lib.rs",
                "tests/lib.rs",
                "README.md",
                "[No Name]",
                "README.md"
            ]
        );
    }

    #[test]
    fn wraps_at_width_and_newlines() {
        let (rows, _) = layout_cells(&[chunk("abcdef\ngh")], 4, None);
        assert_eq!(text(&rows), ["abcd", "ef", "gh"]);
    }

    #[test]
    fn prose_wraps_between_words() {
        let text = |rows: Vec<Vec<Cell>>| -> Vec<String> {
            rows.iter()
                .map(|r| r.iter().map(|c| c.text.as_str()).collect())
                .collect()
        };
        let rows = layout_words(&[chunk("Type the folder instead.")], 12);
        assert_eq!(text(rows), ["Type the ", "folder ", "instead."]);
        // A word longer than half a row still breaks at the edge.
        let rows = layout_words(&[chunk("see /a/very/long/path")], 10);
        assert_eq!(text(rows), ["see /a/ver", "y/long/pat", "h"]);
        // A space at the edge doesn't start the next row.
        let rows = layout_words(&[chunk("abcd efgh")], 4);
        assert_eq!(text(rows), ["abcd", "efgh"]);
    }

    #[test]
    fn wide_characters_take_two_cells_and_wrap_whole() {
        let (rows, _) = layout_cells(&[chunk("ab日本")], 3, None);
        assert_eq!(text(&rows), ["ab", "日", "本"]);
        assert_eq!(rows[1].len(), 2);
    }

    #[test]
    fn mark_finds_the_cursor_cell() {
        let chunks = [chunk(":"), chunk("e 日x")];
        // Byte offsets: ':'=0 'e'=1 ' '=2 '日'=3..6 'x'=6, end=7.
        assert_eq!(layout_cells(&chunks, 80, Some(6)).1, Some((0, 5)));
        assert_eq!(layout_cells(&chunks, 80, Some(7)).1, Some((0, 6)));
        // At the end of a row that wrapped, the cursor goes to the next row.
        assert_eq!(layout_cells(&[chunk("abcd")], 4, Some(4)).1, Some((1, 0)));
    }

    #[test]
    fn special_char_overwrites_or_shifts() {
        let mut c = vec![chunk("abc")];
        insert_special(&mut c, 1, "^", false);
        assert_eq!(styled_plain(&c), "a^c");
        let mut c = vec![chunk("abc")];
        insert_special(&mut c, 1, "^", true);
        assert_eq!(styled_plain(&c), "a^bc");
    }

    #[test]
    fn message_tail_matches_the_full_layout() {
        let long = "x".repeat(25);
        let texts: Vec<Vec<StyledChunk>> = vec![
            vec![],
            vec![chunk("")],
            vec![chunk("one line")],
            vec![chunk("a\nb\nc\n")],
            vec![chunk("\n\n\n\n\n\n")],
            // Lines exactly the width.
            vec![chunk(
                "0123456789\n0123456789\n0123456789\n0123456789\n0123456789",
            )],
            // Words that wrap, spaces at the edge, a long path, a mark on a space.
            vec![chunk(
                "a few words that wrap between them\nsee /a/very/long/path/to/it here",
            )],
            vec![chunk(
                "abcd efgh ij   klm \u{301}nop  \n  q r s t u v w x y z\n",
            )],
            vec![chunk(&format!("{long}\n{long}\n{long}\nend"))],
            vec![
                chunk("tab\there\n\t\t\tx\nwide 漢字漢字漢字漢字\n"),
                chunk("e\u{301}\n\u{301}x\nlast\n"),
            ],
            // Newlines at the edges of chunks, in several highlights.
            vec![
                chunk("first\n"),
                StyledChunk {
                    hl: 3,
                    text: "\nsecond".into(),
                },
                chunk("third\nfour"),
                StyledChunk {
                    hl: 5,
                    text: "th\nfif\nth\n".into(),
                },
                chunk("sixth"),
            ],
        ];
        for chunks in &texts {
            for width in [2, 3, 10, 80] {
                let full = layout_words(chunks, width);
                for max_rows in 1..=full.len() + 2 {
                    let (tail, total) = layout_tail(chunks, width, max_rows, true);
                    let want = &full[full.len().saturating_sub(max_rows)..];
                    assert_eq!(total, Some(full.len()), "{chunks:?} at {width}, {max_rows}");
                    assert_eq!(tail, want, "{chunks:?} at {width}, {max_rows}");
                    // The same rows without counting them all.
                    let (uncounted, total) = layout_tail(chunks, width, max_rows, false);
                    assert_eq!(total, None);
                    assert_eq!(uncounted, want, "{chunks:?} at {width}, {max_rows}");
                }
            }
        }
    }

    fn message(serial: u64, text: &str) -> Message {
        Message {
            kind: "shell_out".into(),
            content: vec![chunk(text)].into(),
            id: None,
            serial,
            count: 1,
            typed: true,
        }
    }

    /// [`MessageRows::layout`] for a toast, as `messages` calls it.
    fn toast(cache: &MessageRows, msg: &Message, width: usize, max_rows: usize) -> (usize, usize) {
        let (rows, total) = cache.layout(
            RowsOf::Toast(msg.serial),
            &msg.content,
            width,
            max_rows,
            true,
        );
        (rows.len(), total.unwrap())
    }

    #[test]
    fn message_rows_are_kept_while_shown() {
        let cache = MessageRows::default();
        let text = "line\n".repeat(100);
        let mut msg = message(1, &text);
        cache.begin();
        assert_eq!(toast(&cache, &msg, 20, 5), (5, 100));
        let key = TailKey::new(RowsOf::Toast(1), &msg.content, 20, 5);
        // Laid out again from the cache: poison the entry to tell.
        cache.0.borrow_mut().now.get_mut(&key).unwrap().1 = Some(7);
        cache.begin();
        assert_eq!(toast(&cache, &msg, 20, 5).1, 7);
        // Output appended under the same serial is laid out afresh.
        msg.content.push(chunk("\nmore"));
        cache.begin();
        let want = layout_words(&msg.content, 20).len();
        assert_eq!(toast(&cache, &msg, 20, 5).1, want);
        // So is another width.
        cache.begin();
        let want = layout_words(&msg.content, 3).len();
        assert_eq!(toast(&cache, &msg, 3, 5).1, want);
        // And another height.
        cache.begin();
        assert_eq!(toast(&cache, &msg, 3, 7).0, 7);
        // And another message with the same serial and length.
        let other = message(1, &"lone\n".repeat(100));
        cache.begin();
        assert_eq!(toast(&cache, &other, 20, 5).1, 100);
        // A frame keeps only what it laid out.
        assert_eq!(cache.0.borrow().now.len(), 1);
        cache.begin();
        cache.begin();
        let frames = cache.0.borrow();
        assert!(frames.now.is_empty() && frames.last.is_empty());
    }

    #[test]
    fn history_rows_are_kept_while_unchanged() {
        let cache = MessageRows::default();
        // One long line, as `:messages` shows a minified file or a progress
        // line: the case that's slow to wrap.
        let mut content: MessageText = [chunk(&"word ".repeat(400))].into_iter().collect();
        let of = RowsOf::History { show: 1, entry: 0 };
        let rows = |cache: &MessageRows, content: &MessageText, width| {
            text(&cache.layout(of, content, width, 10, false).0)
        };
        cache.begin();
        let first = rows(&cache, &content, 40);
        assert_eq!(first, text(&layout_tail(&content, 40, 10, false).0));
        // Unchanged, it's laid out from the cache: poison the entry to tell.
        let key = TailKey::new(of, &content, 40, 10);
        cache.0.borrow_mut().now.get_mut(&key).unwrap().0 = vec![Vec::new()];
        cache.begin();
        assert_eq!(rows(&cache, &content, 40), [""]);
        // A message that grows is laid out afresh.
        content.push(chunk("end"));
        cache.begin();
        let grown = rows(&cache, &content, 40);
        assert_eq!(grown, text(&layout_tail(&content, 40, 10, false).0));
        assert!(grown.last().unwrap().ends_with("end"));
        // So is another width.
        cache.begin();
        assert_eq!(
            rows(&cache, &content, 30),
            text(&layout_tail(&content, 30, 10, false).0)
        );
        // And another `:messages` with the same entry.
        let again = RowsOf::History { show: 2, entry: 0 };
        let key = TailKey::new(again, &content, 30, 10);
        cache.begin();
        cache.layout(again, &content, 30, 10, false);
        assert!(cache.0.borrow().last.len() == 1 && cache.0.borrow().now.contains_key(&key));
    }

    /// Every way a message's text changes, or another message takes its
    /// place, as `UiState` does it: the toast is laid out afresh, never
    /// from what the cache kept for the text it had before.
    #[test]
    fn message_rows_follow_every_change_to_the_messages() {
        use nvim_ui::redraw::RedrawEvent;
        let show =
            |kind: &str, t: &str, replace_last, append, id: Option<i64>| RedrawEvent::MsgShow {
                kind: kind.into(),
                content: vec![chunk(t)],
                replace_last,
                history: true,
                append,
                id: id.map(Into::into),
                trigger: String::new(),
            };
        let cache = MessageRows::default();
        // Lays out the newest message as `messages` does, checks it against
        // laying it out from scratch, and says whether it came from the
        // cache (whose entry is poisoned after each frame to tell).
        let frame = |ui: &UiState| -> bool {
            cache.begin();
            let msg = ui.messages.last().unwrap();
            let of = RowsOf::Toast(msg.serial);
            let (rows, total) = cache.layout(of, &msg.content, 20, 5, true);
            let key = TailKey::new(of, &msg.content, 20, 5);
            let hit = total == Some(usize::MAX);
            if !hit {
                assert_eq!(
                    (rows, total),
                    layout_tail(&msg.content, 20, 5, true),
                    "{msg:?}"
                );
            }
            cache.0.borrow_mut().now.get_mut(&key).unwrap().1 = Some(usize::MAX);
            hit
        };
        let mut ui = UiState::new();
        ui.apply(show("shell_out", "line 0\n", false, false, None));
        assert!(!frame(&ui));
        // Nothing changed: from the cache.
        assert!(frame(&ui));
        assert!(frame(&ui));
        // Output appended, a line at a time.
        for i in 1..20 {
            ui.apply(show("shell_out", &format!("line {i}\n"), false, true, None));
            assert!(!frame(&ui));
            assert!(frame(&ui));
        }
        ui.apply(RedrawEvent::Flush);
        // Lines of one command merged into one message.
        ui.apply(show("", "a", false, false, None));
        assert!(!frame(&ui));
        ui.apply(show("", "b", false, false, None));
        assert!(!frame(&ui));
        ui.apply(RedrawEvent::Flush);
        // Replaced by the next one, and by one with the same id.
        ui.apply(show("echo", "x", true, false, None));
        assert!(!frame(&ui));
        ui.apply(show("echo", "1/3", false, false, Some(7)));
        assert!(!frame(&ui));
        ui.apply(show("echo", "2/3", false, false, Some(7)));
        assert!(!frame(&ui));
        // Cleared, and the same text shown again.
        ui.apply(RedrawEvent::MsgClear);
        ui.apply(show("echo", "2/3", false, false, None));
        assert!(!frame(&ui));
        // Neovim started again: its serials start over, so its first
        // message has a serial the cache may still hold, with the same
        // length of text.
        let mut ui = UiState::new();
        ui.apply(show("echo", "first", false, false, None));
        assert!(!frame(&ui));
        let mut ui = UiState::new();
        ui.apply(show("echo", "fir5t", false, false, None));
        assert!(!frame(&ui));
        // And `:messages` shown again in a new Neovim: the same entry and
        // show count, another text.
        let history = |ui: &UiState| {
            cache.begin();
            let (_, content) = &ui.message_history.as_ref().unwrap()[0];
            let of = RowsOf::History {
                show: ui.message_history_serial,
                entry: 0,
            };
            text(&cache.layout(of, content, 20, 5, false).0)
        };
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::MsgHistoryShow {
            entries: vec![("echo".into(), vec![chunk("old")])],
            prev_cmd: false,
        });
        assert_eq!(history(&ui), ["old"]);
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::MsgHistoryShow {
            entries: vec![("echo".into(), vec![chunk("new")])],
            prev_cmd: false,
        });
        assert_eq!(history(&ui), ["new"]);
    }

    #[test]
    fn the_corner_starts_above_a_statusline_under_the_windows() {
        let edge = px(400.);
        // No statusline ('laststatus' 0, or 1 with one window): `MARGIN`
        // up from the bottom, as before.
        assert_eq!(corner_bottom(edge, None), edge - MARGIN);
        // A statusline in the last row: just above it.
        assert_eq!(corner_bottom(edge, Some(px(380.))), px(380.) - SPACE_1);
        // Over message rows: still just above it.
        assert_eq!(corner_bottom(edge, Some(px(340.))), px(340.) - SPACE_1);
        // Never lower than `MARGIN` up, whatever the statusline.
        assert_eq!(corner_bottom(edge, Some(px(398.))), edge - MARGIN);
    }

    /// Neovim with `setup`, attached at `cols`x`rows` and fed into a
    /// `UiState`, with "hello toast" echoed. `None` without `nvim`.
    fn echoed(setup: &str, cols: u64, rows: u64) -> Option<(UiState, nvim_ui::Neovim)> {
        use futures::executor::block_on;
        use nvim_ui::redraw::RedrawEvent;
        use std::time::{Duration, Instant};
        let config = nvim_ui::SpawnConfig {
            args: ["--clean", "-n"].map(Into::into).to_vec(),
            ..Default::default()
        };
        let (nvim, rx) = match nvim_ui::Neovim::spawn(&config) {
            Ok(pair) => pair,
            Err(err) => {
                eprintln!("skipping: {err}");
                return None;
            }
        };
        block_on(nvim.ui_attach(cols, rows, &nvim_ui::UiOptions::default())).expect("attach");
        block_on(nvim.command(setup)).expect("setup");
        block_on(nvim.command("echo 'hello toast'")).expect("echo");
        let mut ui = UiState::new();
        let mut pending: Vec<RedrawEvent> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        // Until the echo has come, and a moment more for the rest.
        let mut settle = None;
        while settle.is_none_or(|t| Instant::now() < t) {
            assert!(Instant::now() < deadline, "no message");
            match rx.try_recv() {
                Ok(n) if n.method == "redraw" => {
                    pending.extend(n.redraw);
                    if let Some(end) = pending.iter().rposition(|e| *e == RedrawEvent::Flush) {
                        let rest = pending.split_off(end + 1);
                        for e in std::mem::replace(&mut pending, rest) {
                            ui.apply(e);
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
            if settle.is_none() && !ui.messages.is_empty() {
                settle = Some(Instant::now() + Duration::from_millis(200));
            }
        }
        Some((ui, nvim))
    }

    /// A frame of `ui` as the editor lays it out at `cols`x`rows` with
    /// buffer tab strips `strip` tall (0 for none), and a few pixels to
    /// spare, under plugins' notifications `inset` tall, with message line
    /// `line`. Returns the frame, the cell height, the strips and the
    /// editor's height.
    fn frame_of(
        cx: &mut gpui::VisualTestContext,
        ui: &UiState,
        (cols, rows): (u64, u64),
        strip: Pixels,
        inset: Pixels,
        line: crate::status::MessageLine,
    ) -> (
        crate::renderer::Frame,
        Pixels,
        crate::renderer::Strips,
        Pixels,
    ) {
        cx.update(|window, _| {
            let settings = crate::renderer::FontSettings::from_guifont("monospace:h14").unwrap();
            let main = crate::renderer::Metrics::new(settings, 0, window.text_system());
            let strips = crate::renderer::Strips::new(ui, strip);
            // What's left over under the grid, as a window rarely fits it.
            let spare = main.cell_height * 0.7;
            let area = size(
                main.cell_width * cols as f32,
                main.cell_height * rows as f32 + strips.total() + spare,
            );
            let layout = crate::renderer::Layout {
                tabline_height: px(0.),
                area,
                mouse: None,
                focused: true,
                cursor_on: true,
                scrollbars: Default::default(),
                ui_font: gpui::font("Inter"),
                ui_metrics: UiMetrics::new(crate::theme::UI_TEXT, false),
                float_frames: true,
                strips,
                messages_inset: inset,
                cmdline_below: false,
                message_rows: Default::default(),
                message_line: line,
            };
            let fonts = crate::renderer::Fonts {
                main: &main,
                hover: &[],
            };
            let frame = crate::renderer::build_frame(ui, &fonts, &layout, None, window);
            (frame, main.cell_height, strips, area.height)
        })
    }

    /// #132 and #235: Neovim's toasts and the plugins' notifications sit
    /// above the statusline under the windows (the global one, or the
    /// bottom window's), not over its right end, with buffer tab strips or
    /// without, and stay where they were without a statusline.
    #[gpui::test]
    fn the_corner_leaves_the_bottom_statusline_readable(cx: &mut gpui::TestAppContext) {
        let (cols, rows) = (60, 12);
        let cx = cx.add_empty_window();
        // The statusline's row, or `None` for none.
        for (setup, status_row) in [
            ("set laststatus=3 cmdheight=0", Some(11)),
            ("set laststatus=3 cmdheight=1 | vsplit", Some(10)),
            ("set laststatus=2 cmdheight=1 | split", Some(10)),
            ("set laststatus=2 cmdheight=2", Some(9)),
            ("set laststatus=0 cmdheight=1", None),
            ("set laststatus=1 cmdheight=0", None),
        ] {
            let Some((ui, _nvim)) = echoed(setup, cols, rows) else {
                return;
            };
            assert_eq!(
                ui.bottom_rows().0 > ui.bottom_rows().1,
                status_row.is_some(),
                "{setup}: {:?}",
                ui.bottom_rows()
            );
            for strip in [px(0.), px(30.)] {
                for inset in [px(0.), px(100.)] {
                    let at = format!("{setup}, strips {strip:?}, notifications {inset:?}");
                    let (frame, ch, strips, height) =
                        frame_of(cx, &ui, (cols, rows), strip, inset, Default::default());
                    let top = status_row.map(|row| ch * row as f32 + strips.shift(row as f64));
                    assert_eq!(frame.statusline_top, top, "{at}");
                    // Where the notifications' cards end, as the editor
                    // places them (`Editor::notices_bottom`).
                    let notices = corner_bottom(height, frame.statusline_top);
                    // The toasts, above them.
                    let toasts = frame.message_hits.iter().map(|(b, _)| b.bottom());
                    let lowest =
                        toasts.fold(None, |a: Option<Pixels>, b| Some(a.map_or(b, |a| a.max(b))));
                    let lowest = lowest.unwrap_or_else(|| panic!("{at}: no toast"));
                    match top {
                        Some(top) => {
                            assert_eq!(notices, top - SPACE_1, "{at}: notifications");
                            assert!(
                                lowest <= top - SPACE_1 - inset,
                                "{at}: toast to {lowest:?}, statusline from {top:?}"
                            );
                        }
                        None => {
                            assert_eq!(notices, height - MARGIN, "{at}: notifications unmoved");
                            let edge = ch * (height / ch).floor();
                            assert_eq!(lowest, edge - MARGIN - inset, "{at}: toasts unmoved");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_truncation_note_points_at_g_less_than() {
        assert_eq!(
            truncation_note(101),
            "\u{2026} 101 more lines, press g< to see them"
        );
    }

    /// #338: the `:messages` panel starts at the end of long output, says
    /// how much is above, and scrolls through all of it, across entries.
    #[test]
    fn the_history_panel_scrolls_through_all_of_its_rows() {
        let cache = MessageRows::default();
        let lines = |from: usize, to: usize| -> MessageText {
            let text: Vec<String> = (from..=to).map(|i| i.to_string()).collect();
            vec![chunk(&text.join("\n"))].into()
        };
        // An earlier message, then output of 60 lines.
        let entries = vec![
            ("echo".to_owned(), vec![chunk("first")].into()),
            ("lua_print".to_owned(), lines(1, 60)),
        ];
        let view = |scroll| {
            cache.begin();
            cache.history_view(1, &entries, 40, 16, scroll)
        };
        let nums = |v: &HistoryView| text(&v.rows);
        let range =
            |a: usize, b: usize| -> Vec<String> { (a..=b).map(|i| i.to_string()).collect() };
        // At the end: the last 15 rows (one goes to the note), and 46 above.
        let end = view(0);
        assert!(end.cut);
        assert_eq!(nums(&end), range(46, 60));
        assert_eq!((end.above, end.below), (46, 0));
        assert_eq!(
            history_note(end.above, end.below),
            "\u{2026} 46 earlier lines: k, Ctrl+U or the wheel"
        );
        assert_eq!(
            cache.history_range(),
            HistoryRange {
                max_scroll: 46,
                page: 15
            }
        );
        // Scrolled up 10.
        let up = view(10);
        assert_eq!(nums(&up), range(36, 50));
        assert_eq!((up.above, up.below), (36, 10));
        // At the top, across both entries: the first message, then 1-14.
        let top = view(46);
        let mut expected = vec!["first".to_owned()];
        expected.extend(range(1, 14));
        assert_eq!(nums(&top), expected);
        assert_eq!((top.above, top.below), (0, 46));
        assert_eq!(
            history_note(top.above, top.below),
            "\u{2026} 46 later lines: j, Ctrl+D or the wheel"
        );
        // Past the top: kept at it.
        assert_eq!(nums(&view(1000)), expected);
        // What fits shows whole, with no note and nothing to scroll.
        let short = vec![("echo".to_owned(), lines(1, 5))];
        cache.begin();
        let all = cache.history_view(2, &short, 40, 16, 3);
        assert!(!all.cut);
        assert_eq!(nums(&all), range(1, 5));
        assert_eq!(cache.history_range().max_scroll, 0);
    }

    /// #246: with 'cmdheight' 1 or more the message line's text sits in
    /// Neovim's last message row, the global grid's last row, buffer tab
    /// strips or not.
    #[gpui::test]
    fn the_message_line_sits_in_the_message_row(cx: &mut gpui::TestAppContext) {
        let (cols, rows) = (60, 12);
        let cx = cx.add_empty_window();
        let line = crate::status::MessageLine {
            mode: "INSERT".into(),
            ..Default::default()
        };
        for setup in ["set cmdheight=1", "set cmdheight=2"] {
            let Some((ui, _nvim)) = echoed(setup, cols, rows) else {
                return;
            };
            assert!(ui.bottom_rows().1 > 0, "{setup}: no message rows");
            for strip in [px(0.), px(30.)] {
                let at = format!("{setup}, strips {strip:?}");
                let (frame, ch, strips, _) =
                    frame_of(cx, &ui, (cols, rows), strip, px(0.), line.clone());
                let last = rows as f64 - 1.;
                let row = frame
                    .grid_boxes
                    .iter()
                    .find(|b| b.grid == GLOBAL_GRID)
                    .unwrap_or_else(|| panic!("{at}: no global grid"))
                    .at(last as f32, 0.)
                    .y;
                assert_eq!(row, ch * last as f32 + strips.shift(last), "{at}");
                let mode = frame.items.iter().find_map(|item| match item {
                    crate::renderer::Item::Text(at, shaped) if shaped.text == "INSERT" => Some(*at),
                    _ => None,
                });
                let mode = mode.unwrap_or_else(|| panic!("{at}: no message line"));
                assert_eq!(mode.y, row, "{at}: message line off Neovim's row");
            }
        }
    }

    /// #255: with 'cmdheight' 0 the strip sits within one text row, the
    /// last one above the statusline, and moves off that row to the
    /// bottom right whenever the cursor is on it, at any column, so it
    /// never hides the cursor or the line being edited. Elsewhere it stays.
    /// #273: with 'wrap', that is every row of the cursor's buffer line.
    #[gpui::test]
    fn the_message_strip_keeps_off_the_cursor_row(cx: &mut gpui::TestAppContext) {
        let (cols, rows) = (60, 12);
        let cx = cx.add_empty_window();
        let line = crate::status::MessageLine {
            mode: "INSERT".into(),
            ..Default::default()
        };
        let fill = "call setline(1, map(range(40), 'repeat(\"x\", 50)'))";
        // A short first line, then lines of two rows each: the last two
        // rows above the statusline (9 and 10) show one buffer line.
        let wrapped = "call setline(1, ['x'] + map(range(40), 'repeat(\"x\", 100)'))";
        // With 'cmdheight' 0 the window's statusline is the global grid's
        // last row, and `L` puts the cursor in the row above it, the
        // strip's. Column 1 is left of the strip and column 40 right of it.
        // The rows of the cursor's line, when it wraps, come last.
        for (setup, keys, moves, wraps) in [
            (fill, "normal! L0", true, None),
            (fill, "normal! L40|", true, None),
            (fill, "normal! gg", false, None),
            (fill, "normal! Lk0", false, None),
            // On the line's first row, over the start of its second.
            (wrapped, "normal! L0", true, Some(9..11)),
            // On its second row, the first filled to the right edge.
            (wrapped, "normal! L$", true, Some(9..11)),
            // Typed at the end of it, redrawing only what changed.
            (wrapped, "normal! L$ayy", true, Some(9..11)),
            (wrapped, "normal! Lk", false, Some(7..9)),
        ] {
            let nowrap = if wraps.is_none() { "nowrap" } else { "wrap" };
            let setup = format!("set cmdheight=0 {nowrap} | {setup} | {keys}");
            let Some((ui, _nvim)) = echoed(&setup, cols, rows) else {
                return;
            };
            for (strip, inset) in [(px(0.), px(0.)), (px(30.), px(0.)), (px(0.), px(50.))] {
                let at = format!("{keys}, strips {strip:?}, notifications {inset:?}");
                let (frame, ch, _, height) =
                    frame_of(cx, &ui, (cols, rows), strip, inset, line.clone());
                let status = frame
                    .statusline_top
                    .unwrap_or_else(|| panic!("{at}: no statusline"));
                let panel = frame
                    .items
                    .iter()
                    .find_map(|item| match item {
                        crate::renderer::Item::Panel { bounds, .. } => Some(*bounds),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{at}: no strip"));
                let global = frame
                    .grid_boxes
                    .iter()
                    .find(|b| b.grid == GLOBAL_GRID)
                    .unwrap_or_else(|| panic!("{at}: no global grid"));
                let cursor = ui.cursor.expect("cursor");
                let cb = frame
                    .grid_boxes
                    .iter()
                    .find(|b| b.grid == cursor.grid)
                    .expect("cursor's grid");
                let span = wraps.clone().unwrap_or(cursor.row..cursor.row + 1);
                assert!(
                    span.contains(&cursor.row),
                    "{at}: cursor on row {}",
                    cursor.row
                );
                let line_rows = cb.at(span.start as f32, 0.).y..cb.at(span.end as f32, 0.).y;
                // Within one of the global grid's rows.
                let row = (0..rows as usize)
                    .map(|r| global.at(r as f32, 0.).y)
                    .find(|&y| y <= panel.top() && panel.bottom() <= y + ch);
                assert!(row.is_some(), "{at}: strip {panel:?} straddles rows");
                assert!(panel.bottom() <= status, "{at}: strip over the statusline");
                assert!(
                    panel.bottom() <= line_rows.start || panel.top() >= line_rows.end,
                    "{at}: strip {panel:?} on the cursor's line {line_rows:?}"
                );
                let left = panel.left() < global.at(0., 10.).x;
                assert_eq!(!left, moves, "{at}: strip at {panel:?}");
                if moves && inset > px(0.) {
                    let notices = corner_bottom(height, Some(status)) - inset;
                    assert!(panel.bottom() <= notices, "{at}: strip over notifications");
                }
                if !moves {
                    assert_eq!(panel.bottom(), status, "{at}: strip not in the last row");
                }
            }
        }
    }

    /// #274: with 'cmdheight' 0 the strip never covers a float over the
    /// bottom rows (a picker at the bottom, say): it moves off as it does
    /// for the cursor's line.
    #[gpui::test]
    fn the_message_strip_keeps_off_floats(cx: &mut gpui::TestAppContext) {
        let (cols, rows) = (60, 12);
        let cx = cx.add_empty_window();
        let line = crate::status::MessageLine {
            mode: "INSERT".into(),
            ..Default::default()
        };
        // Three rows above the statusline, and as wide as the strip's
        // bottom-left spot or the whole editor.
        for width in [20, cols] {
            let setup = format!(
                "set cmdheight=0 laststatus=2 | \
                 let b = nvim_create_buf(v:false, v:true) | \
                 call nvim_buf_set_lines(b, 0, -1, v:false, ['aaa', 'bbb', 'ccc']) | \
                 call nvim_open_win(b, v:false, #{{relative: 'editor', \
                     row: &lines - 4, col: 0, width: {width}, height: 3}})"
            );
            let Some((ui, _nvim)) = echoed(&setup, cols, rows) else {
                return;
            };
            let float = ui
                .placements
                .iter()
                .find_map(|(g, p)| matches!(p, Placement::Float { .. }).then_some(*g))
                .expect("a float");
            for inset in [px(0.), px(50.)] {
                let at = format!("float {width} wide, notifications {inset:?}");
                let (frame, ..) = frame_of(cx, &ui, (cols, rows), px(0.), inset, line.clone());
                // The float has a card of its own: the strip is the line's.
                let panel = frame
                    .message_line
                    .unwrap_or_else(|| panic!("{at}: no strip"));
                let fb = frame
                    .grid_boxes
                    .iter()
                    .find(|b| b.grid == float)
                    .unwrap_or_else(|| panic!("{at}: float not drawn"));
                // With its card's padding.
                let card = Bounds::new(
                    fb.origin,
                    size(
                        fb.cell_width * fb.cols as f32,
                        fb.cell_height * fb.rows as f32,
                    ),
                )
                .dilate(super::super::floats::PAD);
                assert!(
                    !panel.intersects(&card),
                    "{at}: strip {panel:?} over the float {card:?}"
                );
            }
        }
    }

    /// #263: Neovim's toasts and the plugins' notifications never cover the
    /// message line, in a narrow editor where they reach it from the
    /// right: with 'cmdheight' 0 (the strip at the bottom left) and with
    /// 'cmdheight' 1 and no statusline (the text in Neovim's message row).
    #[gpui::test]
    fn toasts_stack_above_the_message_line(cx: &mut gpui::TestAppContext) {
        let (cols, rows) = (46, 12);
        let cx = cx.add_empty_window();
        let line = crate::status::MessageLine {
            mode: "INSERT".into(),
            rest: "recording @q".into(),
            search: "/pattern  [3/12]".into(),
            ..Default::default()
        };
        for setup in [
            "set laststatus=3 cmdheight=0",
            "set laststatus=2 cmdheight=0",
            "set laststatus=0 cmdheight=1",
            "set laststatus=2 cmdheight=1",
        ] {
            let Some((ui, _nvim)) = echoed(setup, cols, rows) else {
                return;
            };
            for inset in [px(0.), px(60.)] {
                let at = format!("{setup}, notifications {inset:?}");
                let (frame, _, _, height) =
                    frame_of(cx, &ui, (cols, rows), px(0.), inset, line.clone());
                let line_box = frame
                    .message_line
                    .unwrap_or_else(|| panic!("{at}: no message line"));
                // The cards, as the workspace places them
                // (`Editor::notices_bottom`).
                if inset > px(0.) {
                    let width = frame
                        .grid_boxes
                        .iter()
                        .find(|b| b.grid == GLOBAL_GRID)
                        .map(|b| b.cell_width * b.cols as f32)
                        .expect("global grid");
                    let corner = corner_bottom(height, frame.statusline_top);
                    let bottom = notices_bottom(corner, width, inset, frame.message_line);
                    let cards = Bounds::new(
                        point(width - MARGIN - crate::notices::WIDTH, bottom - inset),
                        size(crate::notices::WIDTH, inset),
                    );
                    assert!(
                        !cards.intersects(&line_box),
                        "{at}: cards {cards:?} over the message line {line_box:?}"
                    );
                }
                for (toast, _) in &frame.message_hits {
                    assert!(
                        !toast.intersects(&line_box),
                        "{at}: toast {toast:?} over the message line {line_box:?}"
                    );
                }
                assert!(!frame.message_hits.is_empty(), "{at}: no toast");
            }
        }
    }
}
