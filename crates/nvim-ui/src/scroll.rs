//! Smooth scrolling for windows.
//!
//! Neovim owns the viewport: it decides which buffer line is at the top and
//! sends only the rows on screen. When a window scrolls it moves the rows it
//! already sent (`grid_scroll`) and reports how far the view moved
//! (`win_viewport`'s `scroll_delta`). A frontend can then make the move look
//! continuous: draw the window's content shifted back to where it was, and
//! slide it into place over a few frames.
//!
//! [`WindowScroll`] keeps what that needs: the visual offset still to cover,
//! in rows, and the rows that scrolled out of the window, so the gap the offset
//! opens up shows the lines that were really there. Time is the frontend's:
//! it calls [`WindowScroll::advance`] each frame while [`WindowScroll::is_animating`].
//!
//! Trackpads and precise wheels go further: [`WindowScroll::nudge`] moves the
//! content with the user's fingers right away, and says how many whole rows to
//! ask Neovim for, keeping its viewport a few rows ahead so the lines coming into
//! view are already there. When Neovim's scroll arrives it lands exactly where
//! the user is, so nothing jumps.

use crate::redraw::Handle;
use crate::ui::{Cell, Grid};

/// The part of a buffer a window shows, from `win_viewport`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Viewport {
    /// First line shown, 0-based.
    pub topline: u64,
    /// Line below the last one shown, 0-based (may be past the end).
    pub botline: u64,
    pub line_count: u64,
}

impl Viewport {
    /// Lines shown, not counting filler past the end of the buffer.
    pub fn visible_lines(&self) -> u64 {
        self.botline
            .min(self.line_count)
            .saturating_sub(self.topline)
    }

    /// Whether the buffer has more lines than fit.
    pub fn is_scrollable(&self) -> bool {
        self.line_count > self.visible_lines()
    }
}

/// A `grid_scroll` of the whole window width, seen in the current batch.
#[derive(Debug, Clone)]
struct PendingScroll {
    top: usize,
    bot: usize,
    rows: i64,
    /// The rows it pushed out of the region, top to bottom.
    lost: Vec<Vec<Cell>>,
}

/// How long the slide takes to settle: the remaining distance shrinks by a
/// factor of e every `TIME_CONSTANT` seconds, so it's within a hundredth of a
/// row after about 0.25s.
const TIME_CONSTANT: f32 = 0.05;

/// How far ahead of what's shown Neovim's viewport is kept while the user
/// scrolls, so lines are already there when a fast scroll brings them into
/// view.
pub const LOOKAHEAD_ROWS: usize = 5;

/// Rows of scrollback kept beyond what the offset shows, so a change of
/// direction mid-gesture still has real lines to show.
const SPARE_ROWS: usize = 2;

#[derive(Debug, Clone, Default)]
pub struct WindowScroll {
    pub viewport: Option<Viewport>,
    /// The window shown in this grid, from `win_viewport`.
    pub win: Option<Handle>,
    /// Bumped whenever the viewport moves, so a frontend can show a
    /// scrollbar for a moment after each scroll.
    pub serial: u64,
    /// Rows at the top and bottom that don't scroll (the winbar, say).
    margin_top: usize,
    margin_bottom: usize,
    pending: Vec<PendingScroll>,
    pending_delta: i64,
    /// How far below its grid position the scrolling content is drawn, in
    /// rows. Negative means above.
    pub offset: f32,
    /// Where `offset` is heading. Zero once Neovim's viewport has caught up
    /// with the user; a fraction of a row while a trackpad holds the view
    /// between rows.
    target: f32,
    /// Rows asked of Neovim by [`WindowScroll::nudge`] that it hasn't scrolled
    /// yet (positive is down).
    requested: i64,
    /// Which way the user last scrolled: Neovim's viewport is kept
    /// ahead that way, so the lines coming into view are already there.
    heading_down: bool,
    /// The rows `[top, bot)` that scroll.
    region: (usize, usize),
    /// Lines just above the region's top row, top to bottom: rows that
    /// scrolled out of the top.
    above: Vec<Vec<Cell>>,
    /// Lines just below the region's bottom row, top to bottom.
    below: Vec<Vec<Cell>>,
    /// Sideways scrolling, for windows with 'nowrap'.
    pub h: HorizontalScroll,
    /// Settle fast: the user has started scrolling the other way.
    hurry: bool,
}

/// How fast a hurried settle goes; see [`WindowScroll::hurry`].
const HURRY_TIME_CONSTANT: f32 = 0.012;

/// Columns of lookahead for sideways scrolling, like [`LOOKAHEAD_ROWS`].
pub const LOOKAHEAD_COLS: usize = 8;

/// Smooth sideways scrolling.
///
/// Neovim has no `grid_scroll` for columns: a sideways scroll redraws every
/// line. So the grid as it was before a batch is kept while a scroll we asked
/// for is outstanding, and at the end of the batch the shift is found by
/// comparing the two. The columns that scrolled out are kept per row, like
/// [`WindowScroll`]'s rows, to fill the gap while the content slides.
#[derive(Debug, Clone, Default)]
pub struct HorizontalScroll {
    /// How far right of its grid position the text is drawn, in columns.
    pub offset: f32,
    target: f32,
    /// Columns asked of Neovim not yet seen in the grid (positive scrolls
    /// right, toward the ends of lines).
    requested: i64,
    heading_right: bool,
    hurry: bool,
    /// Where the text starts, after the number, sign and fold columns,
    /// which don't scroll sideways.
    pub textoff: usize,
    /// The grid before this batch changed it, while a request is outstanding.
    before: Option<Vec<Vec<Cell>>>,
    /// Per row: columns just left of the text area, left to right.
    left: Vec<Vec<Cell>>,
    /// Per row: columns just right of the grid, left to right.
    right: Vec<Vec<Cell>>,
}

/// What to draw for a window that's mid sideways scroll.
pub struct ShiftedRows {
    /// The rows that scroll; others are drawn as they are.
    pub region: (usize, usize),
    pub textoff: usize,
    /// Per row of the region: the text, and the column (fractional, possibly
    /// left of `textoff`) its first cell is drawn at. Clip it to the text area.
    pub rows: Vec<(usize, Vec<Cell>, f32)>,
}

impl HorizontalScroll {
    pub fn is_animating(&self) -> bool {
        self.offset != self.target
    }

    pub fn is_shifted(&self) -> bool {
        self.offset != 0.0
    }

    /// Nothing shifted, moving or asked for.
    pub fn is_idle(&self) -> bool {
        !self.is_shifted() && !self.is_animating() && self.requested == 0
    }

    /// Settle quickly from now on, until idle.
    pub fn hurry(&mut self) {
        self.hurry = true;
    }

    fn advance(&mut self, dt: f32) {
        if !self.is_animating() {
            return;
        }
        let tau = if self.hurry {
            HURRY_TIME_CONSTANT
        } else {
            TIME_CONSTANT
        };
        let gap = self.offset - self.target;
        self.offset = self.target + gap * (-dt / tau).exp();
        if (self.offset - self.target).abs() < 0.01 {
            self.offset = self.target;
        }
        self.trim();
    }

    pub fn stop(&mut self) {
        *self = HorizontalScroll {
            textoff: self.textoff,
            ..Default::default()
        };
    }

    /// The user scrolled `cols` columns right (negative: left). Like
    /// [`WindowScroll::nudge`]; `width` is the window's.
    pub fn nudge(&mut self, cols: f32, immediate: bool, width: usize) -> i64 {
        if cols == 0.0 {
            return 0;
        }
        self.target -= cols;
        if immediate {
            self.offset -= cols;
        }
        self.heading_right = cols > 0.0;
        let ahead = self.target + self.requested as f32;
        let look = LOOKAHEAD_COLS.min(width.saturating_sub(self.textoff) / 2) as f32;
        let request = if self.heading_right {
            (look - ahead).ceil().max(0.0) as i64
        } else {
            (-look - ahead).floor().min(0.0) as i64
        };
        self.requested += request;
        self.trim();
        request
    }

    /// Like [`WindowScroll::request_done`]. Also takes the window's text
    /// offset, which Neovim reports along with the scroll.
    pub fn request_done(&mut self, requested: i64, done: i64, textoff: usize) {
        if textoff != self.textoff {
            // First word of it, or the number column changed width: columns
            // kept so far were cut at the wrong place.
            self.textoff = textoff;
            self.left.clear();
            self.right.clear();
        }
        let missing = requested - done;
        if missing == 0 {
            return;
        }
        self.requested -= missing;
        if self.requested.signum() == requested.signum().saturating_neg() {
            self.requested = 0;
        }
        let limit = -(self.requested as f32);
        self.target = if missing > 0 {
            self.target.max(limit)
        } else {
            self.target.min(limit)
        };
        if self.requested == 0 {
            self.before = None;
        }
    }

    /// Like [`WindowScroll::settle`].
    pub fn settle(&mut self) -> i64 {
        let ahead = self.target + self.requested as f32;
        let request = -ahead.round() as i64;
        self.requested += request;
        self.target = -(self.requested as f32);
        request
    }

    /// A `grid_line` is about to change `grid`.
    pub(crate) fn before_line(&mut self, grid: &Grid) {
        if self.requested != 0 && self.before.is_none() {
            self.before = Some(grid.rows().map(<[Cell]>::to_vec).collect());
        }
    }

    /// End of a batch: if it scrolled sideways, find by how much.
    pub(crate) fn flush(&mut self, grid: &Grid, region: (usize, usize)) {
        let Some(before) = self.before.take() else {
            return;
        };
        let Some(shift) = self.detect_shift(&before, grid, region) else {
            // Something else redrew the window; the next batch that changes it
            // is compared afresh.
            return;
        };
        let n = shift.unsigned_abs() as usize;
        self.offset += shift as f32;
        self.target += shift as f32;
        self.requested -= shift;
        let (textoff, width) = (self.textoff, grid.width);
        let rows = before.len();
        self.left.resize(rows, Vec::new());
        self.right.resize(rows, Vec::new());
        for (r, row) in before.iter().enumerate() {
            if shift > 0 {
                self.left[r].extend_from_slice(&row[textoff..textoff + n]);
                let drop = n.min(self.right[r].len());
                self.right[r].drain(..drop);
            } else {
                let mut lost = row[width - n..].to_vec();
                lost.append(&mut self.right[r]);
                self.right[r] = lost;
                let keep = self.left[r].len().saturating_sub(n);
                self.left[r].truncate(keep);
            }
        }
        if self.requested != 0 {
            self.before = Some(grid.rows().map(<[Cell]>::to_vec).collect());
        }
        self.trim();
    }

    /// The sideways shift (positive: scrolled right) that turns `before`
    /// into `grid` for most rows with text, among the shifts asked for.
    fn detect_shift(
        &self,
        before: &[Vec<Cell>],
        grid: &Grid,
        region: (usize, usize),
    ) -> Option<i64> {
        let (textoff, width) = (self.textoff, grid.width);
        if before.len() != grid.height || textoff >= width {
            return None;
        }
        let text_rows: Vec<usize> = (region.0..region.1.min(grid.height))
            .filter(|&r| {
                let row = &before[r][textoff..];
                row.iter().any(|c| *c != row[0])
            })
            .collect();
        if text_rows.is_empty() {
            return None;
        }
        let max = self.requested.unsigned_abs() as usize;
        let sign = self.requested.signum();
        (1..=max.min(width - textoff - 1))
            .map(|n| {
                let matches = text_rows
                    .iter()
                    .filter(|&&r| {
                        let (old, new) = (&before[r], grid.row(r));
                        if sign > 0 {
                            new[textoff..width - n] == old[textoff + n..width]
                        } else {
                            new[textoff + n..width] == old[textoff..width - n]
                        }
                    })
                    .count();
                (n, matches)
            })
            .filter(|&(_, m)| m * 2 > text_rows.len())
            .max_by_key(|&(_, m)| m)
            .map(|(n, _)| n as i64 * sign)
    }

    fn trim(&mut self) {
        let reach = |o: f32| o.max(0.0).ceil() as usize + SPARE_ROWS;
        let keep_left = reach(self.offset.max(self.target));
        for cols in &mut self.left {
            if cols.len() > keep_left {
                cols.drain(..cols.len() - keep_left);
            }
        }
        let keep_right = reach(-self.offset.min(self.target));
        for cols in &mut self.right {
            cols.truncate(keep_right);
        }
        if self.is_idle() {
            self.left.clear();
            self.right.clear();
            self.before = None;
            self.hurry = false;
        }
    }

    /// The rows to draw while shifted.
    pub fn rows(&self, grid: &Grid, region: (usize, usize)) -> Option<ShiftedRows> {
        if !self.is_shifted() || self.textoff >= grid.width {
            return None;
        }
        let empty = Vec::new();
        let rows = (region.0..region.1.min(grid.height))
            .map(|r| {
                let left = self.left.get(r).unwrap_or(&empty);
                let right = self.right.get(r).unwrap_or(&empty);
                let mut cells = left.clone();
                cells.extend_from_slice(&grid.row(r)[self.textoff..]);
                cells.extend_from_slice(right);
                let start = self.textoff as f32 - left.len() as f32 + self.offset;
                (r, cells, start)
            })
            .collect();
        Some(ShiftedRows {
            region,
            textoff: self.textoff,
            rows,
        })
    }
}

/// What to draw for a window that may be mid-scroll.
pub struct ScrollRows<'a> {
    /// Rows that stay put, with their row index.
    pub fixed: Vec<(usize, &'a [Cell])>,
    /// The rows `[top, bot)` that scroll: content is drawn clipped to them.
    pub region: (usize, usize),
    /// Rows in the region with the (fractional) row they're drawn at.
    pub moving: Vec<(f32, &'a [Cell])>,
}

impl WindowScroll {
    /// Whether the offset is still moving and needs frames.
    pub fn is_animating(&self) -> bool {
        self.offset != self.target || self.h.is_animating()
    }

    /// The rows that scroll, `[top, bot)`.
    pub fn region(&self) -> (usize, usize) {
        self.region
    }

    /// Whether the content is drawn away from its grid position.
    pub fn is_shifted(&self) -> bool {
        self.offset != 0.0
    }

    /// Step the animation by `dt` seconds.
    pub fn advance(&mut self, dt: f32) {
        self.h.advance(dt);
        if self.offset == self.target {
            return;
        }
        let tau = if self.hurry {
            HURRY_TIME_CONSTANT
        } else {
            TIME_CONSTANT
        };
        let gap = self.offset - self.target;
        self.offset = self.target + gap * (-dt / tau).exp();
        if (self.offset - self.target).abs() < 0.01 {
            self.offset = self.target;
        }
        self.trim();
    }

    /// Nothing shifted, moving or asked for vertically.
    pub fn vertical_idle(&self) -> bool {
        self.offset == 0.0 && self.target == 0.0 && self.requested == 0
    }

    /// Settle vertically fast from now on, until idle: the user has started
    /// scrolling sideways, which has to wait until rows kept from before are
    /// out of view.
    pub fn hurry(&mut self) {
        self.hurry = true;
    }

    /// Jump to the end of any animation.
    pub fn stop(&mut self) {
        self.h.stop();
        self.offset = 0.0;
        self.target = 0.0;
        self.requested = 0;
        self.above.clear();
        self.below.clear();
    }

    /// The user scrolled by `rows` (positive is down, toward the end of the
    /// buffer). With `immediate` (trackpads, precise wheels) the content
    /// follows exactly; otherwise it slides there.
    ///
    /// Returns how many rows to ask Neovim to scroll now, so that its viewport
    /// stays [`LOOKAHEAD_ROWS`] or more ahead of what's shown. Report the outcome with
    /// [`WindowScroll::request_done`].
    pub fn nudge(&mut self, rows: f32, immediate: bool) -> i64 {
        if rows == 0.0 {
            return 0;
        }
        self.target -= rows;
        if immediate {
            self.offset -= rows;
        }
        self.heading_down = rows > 0.0;
        // Where the target will be once Neovim has done what's been asked.
        let ahead = self.target + self.requested as f32;
        // Half a window at most: a jump bigger than the window is redrawn
        // rather than scrolled, which leaves nothing to slide.
        let look = LOOKAHEAD_ROWS.min((self.region.1 - self.region.0) / 2) as f32;
        let request = if self.heading_down {
            (look - ahead).ceil().max(0.0) as i64
        } else {
            (-look - ahead).floor().min(0.0) as i64
        };
        self.requested += request;
        self.trim();
        request
    }

    /// Neovim scrolled `done` of the `requested` rows from [`nudge`] or
    /// [`settle`]. Short means it hit the top or bottom of the buffer: if
    /// the user has gone past that, the content springs back.
    ///
    /// [`nudge`]: WindowScroll::nudge
    /// [`settle`]: WindowScroll::settle
    pub fn request_done(&mut self, requested: i64, done: i64) {
        let missing = requested - done;
        if missing == 0 {
            return;
        }
        self.requested -= missing;
        if self.requested.signum() == requested.signum().saturating_neg() {
            self.requested = 0; // Reset in between; nothing left to wait for.
        }
        // Neovim's viewport can't go further, so neither can what's shown.
        let limit = -(self.requested as f32);
        self.target = if missing > 0 {
            self.target.max(limit)
        } else {
            self.target.min(limit)
        };
    }

    /// The gesture is over: bring Neovim's viewport back from its lookahead
    /// to the nearest row to what's shown, and line the content up with it.
    /// Returns the rows to ask Neovim for, as [`WindowScroll::nudge`] does.
    pub fn settle(&mut self) -> i64 {
        let ahead = self.target + self.requested as f32;
        let request = -ahead.round() as i64;
        self.requested += request;
        self.target = -(self.requested as f32);
        request
    }

    pub(crate) fn set_margins(&mut self, top: u64, bottom: u64) {
        self.margin_top = top as usize;
        self.margin_bottom = bottom as usize;
    }

    pub(crate) fn set_viewport(&mut self, win: Handle, viewport: Viewport, scroll_delta: i64) {
        if self.viewport.is_some_and(|v| v.topline != viewport.topline) || scroll_delta != 0 {
            self.serial += 1;
        }
        self.win = Some(win);
        self.viewport = Some(viewport);
        self.pending_delta += scroll_delta;
    }

    /// Note a `grid_scroll` before it's applied to `grid`.
    pub(crate) fn grid_scrolled(
        &mut self,
        grid: &Grid,
        (top, bot, left, right): (usize, usize, usize, usize),
        rows: i64,
    ) {
        let bot = bot.min(grid.height);
        let shift = rows.unsigned_abs() as usize;
        if left != 0 || right < grid.width || rows == 0 || top >= bot || shift >= bot - top {
            // Not a whole-window move, so not a viewport scroll; nothing
            // continuous to show.
            self.pending.clear();
            self.pending_delta = 0;
            self.stop();
            return;
        }
        let lost_rows = if rows > 0 {
            top..top + shift
        } else {
            bot - shift..bot
        };
        let lost = lost_rows.map(|r| grid.row(r).to_vec()).collect();
        self.pending.push(PendingScroll {
            top,
            bot,
            rows,
            lost,
        });
    }

    /// End of a redraw batch: start (or extend) the slide if the batch scrolled
    /// the viewport.
    pub(crate) fn flush(&mut self, grid_height: usize) {
        let region = (
            self.margin_top,
            grid_height.saturating_sub(self.margin_bottom),
        );
        if region != self.region {
            self.stop();
            self.region = region;
        }
        let pending = std::mem::take(&mut self.pending);
        let delta = std::mem::take(&mut self.pending_delta);
        if delta != 0 {
            // Columns kept from before a vertical scroll belong to other lines.
            self.h.stop();
        }
        if delta == 0 {
            // Lines inserted or deleted (`dd`, `o`): Neovim moves rows but the
            // view didn't scroll.
            if !pending.is_empty() {
                self.stop();
            }
            return;
        }
        let whole_region = !pending.is_empty()
            && pending
                .iter()
                .all(|p| (p.top, p.bot.min(grid_height)) == region);
        if !whole_region {
            // A jump too far to move rows (Neovim redrew it all), or something
            // mixed in with the scroll: don't animate what we can't show.
            self.stop();
            return;
        }
        for p in pending {
            let shift = p.rows.unsigned_abs() as usize;
            self.offset += p.rows as f32;
            // Rows we asked for land where the user already is; any others
            // (`<C-d>`, a search) slide in.
            let answered = if p.rows.signum() == self.requested.signum() {
                p.rows.abs().min(self.requested.abs()) * p.rows.signum()
            } else {
                0
            };
            self.requested -= answered;
            self.target += answered as f32;
            // Keep `above` and `below` the lines right next to the region.
            if p.rows > 0 {
                self.above.extend(p.lost);
                self.below.drain(..shift.min(self.below.len()));
            } else {
                let mut lost = p.lost;
                lost.append(&mut self.below);
                self.below = lost;
                self.above.truncate(self.above.len().saturating_sub(shift));
            }
        }
        // Never slide more than a window's worth (plus the lookahead).
        let height = (region.1 - region.0 + LOOKAHEAD_ROWS + 1) as f32;
        self.offset = self.offset.clamp(-height, height);
        self.target = self.target.clamp(-height, height);
        self.trim();
    }

    /// Drop rows that the offset can no longer bring into view.
    fn trim(&mut self) {
        let reach = |o: f32| o.max(0.0).ceil() as usize + SPARE_ROWS;
        let keep_above = reach(self.offset.max(self.target));
        if self.above.len() > keep_above {
            self.above.drain(..self.above.len() - keep_above);
        }
        self.below.truncate(reach(-self.offset.min(self.target)));
        if self.vertical_idle() {
            self.above.clear();
            self.below.clear();
            self.hurry = false;
        }
    }

    /// The rows to draw for `grid` and where.
    pub fn rows<'a>(&'a self, grid: &'a Grid) -> ScrollRows<'a> {
        if !self.is_shifted() {
            return ScrollRows {
                fixed: grid.rows().enumerate().collect(),
                region: (0, 0),
                moving: Vec::new(),
            };
        }
        let (top, bot) = (self.region.0, self.region.1.min(grid.height));
        let fixed = grid
            .rows()
            .enumerate()
            .filter(|(r, _)| *r < top || *r >= bot)
            .collect();
        let visible = |y: f32| y > top as f32 - 1.0 && y < bot as f32;
        let mut moving = Vec::new();
        let n = self.above.len();
        for (i, row) in self.above.iter().enumerate() {
            let y = top as f32 - (n - i) as f32 + self.offset;
            if visible(y) {
                moving.push((y, row.as_slice()));
            }
        }
        for r in top..bot {
            let y = r as f32 + self.offset;
            if visible(y) {
                moving.push((y, grid.row(r)));
            }
        }
        for (i, row) in self.below.iter().enumerate() {
            let y = (bot + i) as f32 + self.offset;
            if visible(y) {
                moving.push((y, row.as_slice()));
            }
        }
        ScrollRows {
            fixed,
            region: (top, bot),
            moving,
        }
    }

    /// Where a row of the scrolling region is drawn right now.
    pub fn visual_row(&self, row: usize) -> f32 {
        if self.is_shifted() && (self.region.0..self.region.1).contains(&row) {
            row as f32 + self.offset
        } else {
            row as f32
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::redraw::{GridLineCell, RedrawEvent};
    use crate::ui::UiState;

    const GRID: u64 = 2;

    fn line(row: u64, text: &str) -> RedrawEvent {
        RedrawEvent::GridLine {
            grid: GRID,
            row,
            col_start: 0,
            cells: vec![GridLineCell {
                text: text.into(),
                hl_id: 0,
                repeat: 1,
            }],
            wrap: false,
        }
    }

    fn viewport(topline: u64, scroll_delta: i64) -> RedrawEvent {
        RedrawEvent::WinViewport {
            grid: GRID,
            win: crate::redraw::Handle(1000),
            topline,
            botline: topline + 4,
            curline: topline,
            curcol: 0,
            line_count: 100,
            scroll_delta,
        }
    }

    fn scroll(top: u64, bot: u64, rows: i64) -> RedrawEvent {
        RedrawEvent::GridScroll {
            grid: GRID,
            top,
            bot,
            left: 0,
            right: 1,
            rows,
            cols: 0,
        }
    }

    /// A 1x4 window showing lines "a".."d".
    fn setup() -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: GRID,
            width: 1,
            height: 4,
        });
        for (r, t) in ["a", "b", "c", "d"].iter().enumerate() {
            ui.apply(line(r as u64, t));
        }
        ui.apply(viewport(0, 0));
        ui.apply(RedrawEvent::Flush);
        ui
    }

    fn drawn(ui: &UiState) -> Vec<(f32, String)> {
        let rows = ui.scroll[&GRID].rows(&ui.grids[&GRID]);
        rows.moving
            .iter()
            .map(|(y, cells)| (*y, cells[0].text.clone()))
            .collect()
    }

    #[test]
    fn scrolling_down_slides_old_rows_out_the_top() {
        let mut ui = setup();
        ui.apply(scroll(0, 4, 2));
        ui.apply(line(2, "e"));
        ui.apply(line(3, "f"));
        ui.apply(viewport(2, 2));
        ui.apply(RedrawEvent::Flush);
        assert!(ui.is_scrolling());
        // The content is drawn back where it was, with the rows that left on top.
        assert_eq!(
            drawn(&ui),
            [
                (0.0, "a".into()),
                (1.0, "b".into()),
                (2.0, "c".into()),
                (3.0, "d".into()),
            ]
        );
        // Then it slides up into place.
        ui.advance_scroll(0.05);
        let offset = ui.scroll[&GRID].offset;
        assert!(offset > 0.0 && offset < 1.0, "offset {offset}");
        assert_eq!(drawn(&ui).last().unwrap().1, "f");
        ui.advance_scroll(1.0);
        assert!(!ui.is_scrolling());
        assert!(drawn(&ui).is_empty());
    }

    #[test]
    fn scrolling_up_brings_rows_from_below() {
        let mut ui = setup();
        ui.apply(scroll(0, 4, -1));
        ui.apply(line(0, "z"));
        ui.apply(viewport(0, -1));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.scroll[&GRID].offset, -1.0);
        let d = drawn(&ui);
        // "z" starts fully hidden above; "d", which scrolled out, is still shown.
        assert_eq!(d.first().unwrap(), &(0.0, "a".into()));
        assert_eq!(d.last().unwrap(), &(3.0, "d".into()));
    }

    #[test]
    fn inserting_lines_does_not_animate() {
        // `O` on line 2: rows move down, but the view didn't scroll.
        let mut ui = setup();
        ui.apply(scroll(1, 4, -1));
        ui.apply(line(1, "new"));
        ui.apply(viewport(0, 0));
        ui.apply(RedrawEvent::Flush);
        assert!(!ui.is_scrolling());
    }

    #[test]
    fn winbar_stays_put() {
        let mut ui = setup();
        ui.apply(RedrawEvent::WinViewportMargins {
            grid: GRID,
            win: crate::redraw::Handle(1000),
            top: 1,
            bottom: 0,
            left: 0,
            right: 0,
        });
        ui.apply(scroll(1, 4, 1));
        ui.apply(line(3, "e"));
        ui.apply(viewport(1, 1));
        ui.apply(RedrawEvent::Flush);
        let rows = ui.scroll[&GRID].rows(&ui.grids[&GRID]);
        assert_eq!(rows.region, (1, 4));
        assert_eq!(rows.fixed.len(), 1);
        assert_eq!(rows.fixed[0].0, 0);
        // The cursor row moves with the content.
        assert_eq!(ui.visual_row(GRID, 2), 3.0);
        assert_eq!(ui.visual_row(GRID, 0), 0.0);
    }

    /// A 1x20 window showing lines "0".."19" of a long buffer.
    fn setup_tall() -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: GRID,
            width: 1,
            height: 20,
        });
        for r in 0..20 {
            ui.apply(line(r, &r.to_string()));
        }
        ui.apply(viewport(0, 0));
        ui.apply(RedrawEvent::Flush);
        ui
    }

    /// Neovim scrolls the tall window by `rows`, from topline `from`.
    fn neovim_scrolls(ui: &mut UiState, from: u64, rows: i64) {
        ui.apply(RedrawEvent::GridScroll {
            grid: GRID,
            top: 0,
            bot: 20,
            left: 0,
            right: 1,
            rows,
            cols: 0,
        });
        let to = (from as i64 + rows) as u64;
        let fresh: Vec<u64> = if rows > 0 {
            (20 - rows as u64..20).collect()
        } else {
            (0..(-rows) as u64).collect()
        };
        for r in fresh {
            ui.apply(line(r, &(to + r).to_string()));
        }
        ui.apply(viewport(to, rows));
        ui.apply(RedrawEvent::Flush);
    }

    #[test]
    fn trackpad_moves_the_view_by_fractions_with_neovim_ahead() {
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        // A third of a row down: shown at once, and Neovim asked to get
        // five rows ahead of that.
        assert_eq!(s.nudge(0.3, true), 6);
        assert!((s.offset + 0.3).abs() < 1e-6);
        assert!(!s.is_animating());
        // More of the same doesn't need more rows yet.
        assert_eq!(s.nudge(0.3, true), 0);

        // Neovim's scroll lands exactly where the user is: no jump, no slide.
        neovim_scrolls(&mut ui, 0, 6);
        let s = &ui.scroll[&GRID];
        assert!((s.offset - 5.4).abs() < 1e-5, "offset {}", s.offset);
        assert!(!s.is_animating());
        // What's shown is lines 0 to 20, moved up 0.6 of a row: line 20,
        // which Neovim has only because it's ahead, peeks in at the bottom.
        let d = drawn(&ui);
        assert_eq!(d[0].1, "0");
        assert!((d[0].0 + 0.6).abs() < 1e-5);
        assert_eq!(d.last().unwrap().1, "20");

        // When the gesture ends, Neovim comes back to the nearest row (line
        // 1 at the top) and the content lines up with it.
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.settle(), -5);
        s.request_done(-5, -5);
        neovim_scrolls(&mut ui, 6, -5);
        ui.advance_scroll(1.0);
        assert_eq!(ui.scroll[&GRID].offset, 0.0);
        assert_eq!(ui.grids[&GRID].row_text(0), "1");
    }

    #[test]
    fn changing_direction_asks_for_the_lookahead_the_other_way() {
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(1.5, true), 7);
        // Back up 0.8: shown 0.7 rows down, so Neovim (7 down) should go to
        // five rows ahead the other way: 5 up from 0.7, rounded out.
        assert_eq!(s.nudge(-0.8, true), -12);
    }

    #[test]
    fn hitting_the_top_springs_back() {
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(-0.4, true), -6);
        assert!((s.offset - 0.4).abs() < 1e-6);
        // Neovim couldn't scroll: already at the top.
        s.request_done(-6, 0);
        assert!(s.is_animating());
        ui.advance_scroll(1.0);
        assert_eq!(ui.scroll[&GRID].offset, 0.0);
    }

    #[test]
    fn running_out_of_lookahead_keeps_the_view() {
        // Three rows from the end: Neovim only gets three of the six rows
        // asked for, but the user hasn't gone past the end, so nothing moves.
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        s.nudge(0.5, true);
        s.request_done(6, 3);
        assert!(!s.is_animating());
        assert!((s.offset + 0.5).abs() < 1e-6);
    }

    #[test]
    fn keyboard_scrolls_still_slide() {
        let mut ui = setup_tall();
        let request = ui.scroll.get_mut(&GRID).unwrap().nudge(0.5, true);
        // Our rows arrive along with two more from, say, `<C-e>`s.
        neovim_scrolls(&mut ui, 0, request + 2);
        let s = &ui.scroll[&GRID];
        assert!(s.is_animating());
        assert!((s.offset - (request as f32 + 1.5)).abs() < 1e-5);
    }

    /// A 12x3 window with a 2-column number column and long lines, scrolled
    /// `leftcol` columns right.
    fn wide_lines(ui: &mut UiState, leftcol: usize) {
        let text = [
            "abcdefghijklmnopqrstuvwxyz",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
            "0123456789!@#$%^&*()_+-=[]",
        ];
        for (r, t) in text.iter().enumerate() {
            let mut cells = vec![
                GridLineCell {
                    text: format!("{}", r + 1),
                    hl_id: 1,
                    repeat: 1,
                },
                GridLineCell {
                    text: " ".into(),
                    hl_id: 1,
                    repeat: 1,
                },
            ];
            cells.extend(t.chars().skip(leftcol).take(10).map(|c| GridLineCell {
                text: c.to_string(),
                hl_id: 0,
                repeat: 1,
            }));
            ui.apply(RedrawEvent::GridLine {
                grid: GRID,
                row: r as u64,
                col_start: 0,
                cells,
                wrap: false,
            });
        }
        ui.apply(RedrawEvent::Flush);
    }

    fn setup_wide() -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: GRID,
            width: 12,
            height: 3,
        });
        ui.apply(viewport(0, 0));
        wide_lines(&mut ui, 0);
        ui.scroll.get_mut(&GRID).unwrap().h.textoff = 2;
        ui
    }

    fn shifted_text(ui: &UiState, row: usize) -> (String, f32) {
        let s = &ui.scroll[&GRID];
        let rows = s.h.rows(&ui.grids[&GRID], s.region()).expect("shifted");
        let (_, cells, x) = &rows.rows[row];
        (cells.iter().map(|c| c.text.as_str()).collect(), *x)
    }

    #[test]
    fn sideways_scroll_is_found_and_slides_with_the_fingers() {
        let mut ui = setup_wide();
        let s = &mut ui.scroll.get_mut(&GRID).unwrap().h;
        // Half a column right: shown at once; Neovim asked for five columns
        // ahead (half the 10-column text area).
        assert_eq!(s.nudge(0.5, true, 12), 6);
        assert_eq!(shifted_text(&ui, 0), ("abcdefghij".into(), 1.5));

        // Neovim redraws every line, six columns on.
        wide_lines(&mut ui, 6);
        let h = &ui.scroll[&GRID].h;
        assert!((h.offset - 5.5).abs() < 1e-6, "offset {}", h.offset);
        assert!(!h.is_animating());
        // Same text in the same place: the columns that scrolled out fill in
        // on the left, drawn from column 2 - 6 + 5.5.
        assert_eq!(shifted_text(&ui, 0), ("abcdefghijklmnop".into(), 1.5));
        assert_eq!(shifted_text(&ui, 1).0, "ABCDEFGHIJKLMNOP");
        // The cursor in the text moves with it; in the number column it doesn't.
        assert_eq!(ui.visual_col(GRID, 0, 4), 9.5);
        assert_eq!(ui.visual_col(GRID, 0, 1), 1.0);

        // Settling brings Neovim back to the nearest column and lines up.
        let s = &mut ui.scroll.get_mut(&GRID).unwrap().h;
        assert_eq!(s.settle(), -6);
        wide_lines(&mut ui, 0);
        ui.advance_scroll(1.0);
        assert!(!ui.scroll[&GRID].h.is_shifted());
    }

    #[test]
    fn unrelated_redraws_are_not_mistaken_for_a_sideways_scroll() {
        let mut ui = setup_wide();
        ui.scroll.get_mut(&GRID).unwrap().h.nudge(0.5, true, 12);
        // Only one line changes (say, typed text): not a shift.
        ui.apply(RedrawEvent::GridLine {
            grid: GRID,
            row: 0,
            col_start: 2,
            cells: vec![GridLineCell {
                text: "X".into(),
                hl_id: 0,
                repeat: 1,
            }],
            wrap: false,
        });
        ui.apply(RedrawEvent::Flush);
        assert!((ui.scroll[&GRID].h.offset + 0.5).abs() < 1e-6);
    }

    #[test]
    fn nowhere_to_scroll_sideways_springs_back() {
        let mut ui = setup_wide();
        let s = &mut ui.scroll.get_mut(&GRID).unwrap().h;
        assert_eq!(s.nudge(-0.5, true, 12), -6);
        s.request_done(-6, 0, 2);
        ui.advance_scroll(1.0);
        assert!(!ui.scroll[&GRID].h.is_shifted());
    }
}
