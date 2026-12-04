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
//!
//! With 'smoothscroll' and 'wrap', Neovim scrolls by screen rows and redraws
//! the window instead of sending `grid_scroll`. The scroll helper says so
//! when it reports our scroll, just before that redraw, so the rows about to
//! leave are kept then ([`WindowScroll::redraw_scrolls`]) and the redraw is
//! treated as the move it is.

use std::borrow::Cow;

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
    lost: Vec<Line>,
}

/// Rows Neovim said it was about to scroll by redrawing the window rather
/// than with `grid_scroll` (see [`WindowScroll::redraw_scrolls`]), kept from
/// the grid before that redraw so the slide has them to show.
#[derive(Debug, Clone, Default)]
struct Redrawn {
    /// The scrolling region when they were kept.
    region: (usize, usize),
    /// Rows Neovim said it scrolled since, net (positive is down).
    rows: i64,
    /// The region's first rows, top to bottom: those a scroll down loses.
    top: Vec<Line>,
    /// Its last rows, top to bottom: those a scroll up loses.
    bottom: Vec<Line>,
}

/// A row kept after it scrolled out of the grid.
#[derive(Debug, Clone)]
struct Line {
    cells: Vec<Cell>,
    /// [`HorizontalScroll::shifted`] when it was kept: where it is sideways.
    shifted: i64,
    /// Columns kept left and right of it for a sideways scroll.
    left: Vec<Cell>,
    right: Vec<Cell>,
}

/// How long the slide takes to settle: the remaining distance shrinks by a
/// factor of e every `TIME_CONSTANT` seconds, so it's within a hundredth of a
/// row after about 0.25s.
const TIME_CONSTANT: f32 = 0.05;

/// How far ahead of what's shown Neovim's viewport is kept while the user
/// scrolls, so lines are already there when a fast scroll brings them into
/// view.
pub const LOOKAHEAD_ROWS: usize = 5;

/// Rows (or columns) of scrollback kept beyond what the offset shows, so a
/// change of direction mid-gesture has real lines to show while Neovim
/// catches up the other way.
const SPARE_ROWS: usize = 16;

/// How much of a move by `delta` (which lowers `target`) stays within
/// `[lo, hi]`. A target already outside isn't pushed further out, nor pulled in.
fn within(target: f32, delta: f32, lo: f32, hi: f32) -> f32 {
    let moved = target - delta;
    let moved = if delta > 0.0 {
        moved.max(lo.min(target))
    } else {
        moved.min(hi.max(target))
    };
    target - moved
}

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
    /// Of those, rows Neovim has said it scrolled, not yet seen in the grid.
    expect: i64,
    /// Which way the user last scrolled: Neovim's viewport is kept
    /// ahead that way, so the lines coming into view are already there.
    heading_down: bool,
    /// The rows `[top, bot)` that scroll.
    region: (usize, usize),
    /// Lines just above the region's top row, top to bottom: rows that
    /// scrolled out of the top.
    above: Vec<Line>,
    /// Lines just below the region's bottom row, top to bottom.
    below: Vec<Line>,
    /// Sideways scrolling, for windows with 'nowrap'.
    pub h: HorizontalScroll,
    /// Settle fast: the user has started scrolling the other way.
    hurry: bool,
    /// Neovim scrolls this window by screen rows, not lines ('smoothscroll'
    /// with 'wrap'), redrawing it rather than moving its rows.
    by_rows: bool,
    /// For such a window: the rows our scroll in this batch loses.
    redrawn: Option<Redrawn>,
}

/// How fast a hurried settle goes; see [`WindowScroll::hurry`].
const HURRY_TIME_CONSTANT: f32 = 0.012;

/// Columns of lookahead for sideways scrolling, like [`LOOKAHEAD_ROWS`].
pub const LOOKAHEAD_COLS: usize = 8;

/// Smooth sideways scrolling.
///
/// Neovim has no `grid_scroll` for columns: a sideways scroll redraws every
/// line. So the scroll helper tells us exactly how far `leftcol` moved, just
/// before Neovim redraws the window ([`HorizontalScroll::expect`]). The grid
/// as it was then is kept, and at the end of that redraw the columns that
/// scrolled out are kept per row, like [`WindowScroll`]'s rows, to fill the
/// gap while the content slides.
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
    /// Sliding across a jump Neovim made on its own: at the usual pace even
    /// while the user scrolls vertically, so it reads as a move.
    gliding: bool,
    /// Where the text starts, after the number, sign and fold columns,
    /// which don't scroll sideways.
    pub textoff: usize,
    /// A sideways scroll Neovim reported but hasn't finished redrawing: its
    /// shift (positive: scrolled right), the grid from before it, and the
    /// `leftcol` and its limit after it.
    expected: Option<Expected>,
    /// Columns Neovim has scrolled sideways in all (as reported), so rows
    /// kept from earlier can be drawn where they belong.
    shifted: i64,
    /// Neovim's `leftcol` for what the grid shows, when known.
    leftcol: Option<i64>,
    /// The most `leftcol` can be (`zl` stops at the cursor line's end), or
    /// `None` for no limit.
    max_leftcol: Option<i64>,
    /// Per row: columns just left of the text area, left to right.
    left: Vec<Vec<Cell>>,
    /// Per row: columns just right of the grid, left to right.
    right: Vec<Vec<Cell>>,
}

#[derive(Debug, Clone)]
struct Expected {
    shift: i64,
    /// The part of `shift` Neovim made on its own, not asked for.
    jumped: i64,
    before: Vec<Vec<Cell>>,
    leftcol: i64,
    max_leftcol: Option<i64>,
}

impl HorizontalScroll {
    pub fn is_animating(&self) -> bool {
        self.offset != self.target
    }

    pub fn is_shifted(&self) -> bool {
        self.offset != 0.0
    }

    /// Where the text is headed, in columns from its grid position.
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Nothing shifted, moving or asked for.
    pub fn is_idle(&self) -> bool {
        !self.is_shifted() && !self.is_animating() && self.requested == 0
    }

    /// Settle quickly from now on, until idle.
    pub fn hurry(&mut self) {
        if !self.gliding {
            self.hurry = true;
        }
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
        if !self.is_animating() {
            self.gliding = false;
        }
        self.trim();
    }

    pub fn stop(&mut self) {
        // Show the grid as it is; what's asked and on its way still counts.
        self.offset = 0.0;
        self.target = 0.0;
        self.gliding = false;
        self.left.clear();
        self.right.clear();
        if let Some(e) = &mut self.expected {
            // Nothing to fill in from once the view has jumped.
            e.before.clear();
        }
    }

    /// Where the window is scrolled sideways and how far it could go, as
    /// Neovim last said. Taken only while nothing is under way, when it
    /// describes what the grid shows.
    pub(crate) fn set_view(&mut self, leftcol: i64, max_leftcol: Option<i64>) {
        if self.requested == 0 && self.expected.is_none() {
            self.leftcol = Some(leftcol);
            self.max_leftcol = max_leftcol;
        }
    }

    pub(crate) fn has_view(&self) -> bool {
        self.leftcol.is_some()
    }

    /// Neovim's `leftcol` for what the grid shows, and the most it can be
    /// (`None`: no limit), when known.
    pub fn view(&self) -> Option<(i64, Option<i64>)> {
        self.leftcol.map(|l| (l, self.max_leftcol))
    }

    /// The user scrolled `cols` columns right (negative: left). Like
    /// [`WindowScroll::nudge`]; `width` is the window's.
    pub fn nudge(&mut self, cols: f32, immediate: bool, width: usize) -> i64 {
        // Stop at the left edge and where `zl` stops.
        let cols = match self.leftcol {
            Some(left) => {
                let lo = self
                    .max_leftcol
                    .map_or(f32::NEG_INFINITY, |m| (left - m) as f32);
                within(self.target, cols, lo, left as f32)
            }
            None => cols,
        };
        if cols == 0.0 {
            return 0;
        }
        self.gliding = false;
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
        let limit = -(self.requested as f32);
        self.target = if missing > 0 {
            self.target.max(limit)
        } else {
            self.target.min(limit)
        };
    }

    /// Like [`WindowScroll::settle`].
    pub fn settle(&mut self) -> i64 {
        let ahead = self.target + self.requested as f32;
        let request = -ahead.round() as i64;
        self.requested += request;
        self.target = -(self.requested as f32);
        request
    }

    /// Neovim moved the window's `leftcol` by `shift` columns and is about
    /// to redraw it; `grid` is still as it was before.
    /// `leftcol` and `max_leftcol` are as of after the scroll.
    pub(crate) fn expect(
        &mut self,
        shift: i64,
        textoff: usize,
        leftcol: i64,
        max_leftcol: Option<i64>,
        grid: &Grid,
    ) {
        self.expect_shift(shift, 0, textoff, leftcol, max_leftcol, grid);
    }

    /// Neovim moved the window's `leftcol` by `shift` on its own (to keep the
    /// cursor in view during a vertical scroll) and is about to redraw it.
    /// It slides there like a sideways scroll, just one nobody asked for.
    pub(crate) fn jumped(
        &mut self,
        shift: i64,
        textoff: usize,
        leftcol: i64,
        max_leftcol: Option<i64>,
        grid: &Grid,
    ) {
        self.expect_shift(shift, shift, textoff, leftcol, max_leftcol, grid);
    }

    fn expect_shift(
        &mut self,
        shift: i64,
        jumped: i64,
        textoff: usize,
        leftcol: i64,
        max_leftcol: Option<i64>,
        grid: &Grid,
    ) {
        if textoff != self.textoff {
            self.textoff = textoff;
            self.left.clear();
            self.right.clear();
        }
        match &mut self.expected {
            // Two before one redraw: both against the grid from before the first.
            Some(e) => {
                e.shift += shift;
                e.jumped += jumped;
                e.leftcol = leftcol;
                e.max_leftcol = max_leftcol;
            }
            None => {
                self.expected = Some(Expected {
                    shift,
                    jumped,
                    before: grid.rows().map(<[Cell]>::to_vec).collect(),
                    leftcol,
                    max_leftcol,
                });
            }
        }
    }

    /// End of a batch: finish a sideways scroll Neovim reported, if any.
    pub(crate) fn flush(&mut self, grid: &Grid) {
        let Some(Expected {
            shift,
            jumped,
            before,
            leftcol,
            max_leftcol,
        }) = self.expected.take()
        else {
            return;
        };
        self.leftcol = Some(leftcol);
        self.max_leftcol = max_leftcol;
        self.shifted += shift;
        if shift == 0 {
            return;
        }
        // What was asked for lands where the user already is; a jump starts
        // where the text was and slides to where Neovim put it.
        let asked = shift - jumped;
        self.target += asked as f32;
        self.requested -= asked;
        let (textoff, width) = (self.textoff, grid.width);
        if before.len() != grid.height
            || before.iter().any(|r| r.len() != width)
            || textoff >= width
        {
            // Resized meanwhile: nothing to fill in from.
            self.offset += asked as f32;
            self.left.clear();
            self.right.clear();
            self.trim();
            return;
        }
        self.offset += shift as f32;
        if jumped != 0 {
            self.gliding = true;
            self.hurry = false;
        }
        let n = (shift.unsigned_abs() as usize).min(width - textoff);
        self.left.resize(before.len(), Vec::new());
        self.right.resize(before.len(), Vec::new());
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
        self.trim();
    }

    /// Whether grid row `r`, just scrolled in, has text running off the
    /// side that the sideways offset would leave empty.
    fn cut_short(&self, grid: &Grid, r: usize) -> bool {
        if !self.gliding || r >= grid.height || self.textoff >= grid.width {
            return false;
        }
        let row = grid.row(r);
        let edge = if self.offset < 0.0 {
            // Drawn left of where it belongs: the end of the row is short.
            row.last()
        } else {
            row.get(self.textoff)
        };
        edge.is_some_and(|c| !c.text.trim().is_empty())
    }

    /// Neovim moved the rows of `region` up by `rows` (down if negative):
    /// move the columns kept for each with it.
    fn shift_rows(&mut self, (top, bot): (usize, usize), rows: i64) {
        for strips in [&mut self.left, &mut self.right] {
            if strips.len() < bot {
                strips.resize(bot, Vec::new());
            }
            let region = &mut strips[top..bot];
            let n = (rows.unsigned_abs() as usize).min(region.len());
            if rows > 0 {
                region.rotate_left(n);
                let len = region.len();
                region[len - n..].iter_mut().for_each(Vec::clear);
            } else {
                region.rotate_right(n);
                region[..n].iter_mut().for_each(Vec::clear);
            }
        }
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
            self.hurry = false;
        }
    }
}

/// What to draw for a window: see [`WindowScroll::draw`].
pub struct Drawn<'a> {
    /// Rows outside the scrolling region (a winbar), drawn as they are.
    pub fixed: Vec<(usize, &'a [Cell])>,
    /// The rows `[top, bot)` that scroll: draw `moving` clipped to them.
    pub region: (usize, usize),
    /// Columns (number, sign, fold) that don't scroll sideways: draw text
    /// clipped to the region right of them.
    pub textoff: usize,
    pub moving: Vec<DrawnRow<'a>>,
}

/// A row of the scrolling region, mid-scroll.
pub struct DrawnRow<'a> {
    /// The (fractional) row it's drawn at.
    pub y: f32,
    /// Its first `textoff` cells, drawn from column 0.
    pub prefix: &'a [Cell],
    /// The rest, drawn from (fractional) column `x`.
    pub text: Cow<'a, [Cell]>,
    pub x: f32,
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
        let before = self.h.offset;
        self.h.advance(dt);
        self.keep_sideways_in_room(before);
        if self.h.requested == 0 && self.h.expected.is_none() {
            // Nothing more is coming: settle for what there is.
            let (left, right) = self.sideways_room();
            let target = self.h.target;
            self.h.target = target.clamp(-right.max(0.0), left.max(0.0));
        }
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
        self.keep_in_room();
        if self.requested == 0 {
            // Nothing more is coming: settle for what there is.
            let (above, below) = (self.above.len() as f32, self.below.len() as f32);
            self.target = self.target.clamp(-below, above);
        }
        self.trim();
    }

    /// Don't draw past the rows there are (which would show an empty strip
    /// at the top or bottom): until Neovim sends more, the content waits,
    /// and catches up after.
    fn keep_in_room(&mut self) {
        let (above, below) = (self.above.len() as f32, self.below.len() as f32);
        self.offset = self.offset.clamp(-below, above);
    }

    /// The user scrolled `cols` columns right: see [`HorizontalScroll::nudge`].
    pub fn nudge_sideways(&mut self, cols: f32, immediate: bool, width: usize) -> i64 {
        let before = self.h.offset;
        let request = self.h.nudge(cols, immediate, width);
        self.keep_sideways_in_room(before);
        request
    }

    /// How far the text can be drawn from its grid position, left and right,
    /// before some row on screen has nothing to show at an edge: the columns
    /// kept beside each row, allowing for where it is sideways.
    fn sideways_room(&self) -> (f32, f32) {
        let (top, bot) = self.region;
        // Rows mostly on screen: a sliver at the edge can show a gap at its
        // end for a moment rather than hold the scroll up.
        let visible = |y: f32| y > top as f32 - 0.5 && y < bot as f32 - 0.5;
        let empty = Vec::new();
        let h = &self.h;
        let grid_rows = (top..bot)
            .filter(|&r| visible(r as f32 + self.offset))
            .map(|r| {
                let l = h.left.get(r).unwrap_or(&empty).len();
                let rt = h.right.get(r).unwrap_or(&empty).len();
                (l as i64, rt as i64, 0)
            });
        let n = self.above.len();
        let above = self.above.iter().enumerate().filter_map(|(i, l)| {
            let y = top as f32 - (n - i) as f32 + self.offset;
            visible(y).then_some(l)
        });
        let below = self.below.iter().enumerate().filter_map(|(i, l)| {
            let y = (bot + i) as f32 + self.offset;
            visible(y).then_some(l)
        });
        let kept = above.chain(below).map(|l| {
            (
                l.left.len() as i64,
                l.right.len() as i64,
                h.shifted - l.shifted,
            )
        });
        grid_rows
            .chain(kept)
            .map(|(l, r, ds)| ((l + ds) as f32, (r - ds) as f32))
            .fold((f32::INFINITY, f32::INFINITY), |(al, ar), (l, r)| {
                (al.min(l), ar.min(r))
            })
    }

    /// Don't draw the text further out than there are columns to show (it
    /// waits for Neovim, then catches up); from `before`, it may still move
    /// back in.
    fn keep_sideways_in_room(&mut self, before: f32) {
        let (left, right) = self.sideways_room();
        let (lo, hi) = (-right, left);
        let o = self.h.offset;
        self.h.offset = if o > hi {
            hi.max(before).min(o)
        } else if o < lo {
            lo.min(before).max(o)
        } else {
            o
        };
    }

    /// Where the content is headed, in rows from its grid position.
    pub fn target(&self) -> f32 {
        self.target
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

    /// Jump to the end of any animation: show the grid as it is. Rows asked
    /// of Neovim and not yet seen are still counted, so they land where the
    /// user is when they come.
    pub fn stop(&mut self) {
        self.h.stop();
        self.offset = 0.0;
        self.target = 0.0;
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
        // Stop at the ends rather than go past and spring back: the first
        // line at the top, or the last (as far as `<C-e>` goes). Rows are
        // counted as lines, which folds make generous; Neovim's answer
        // still catches that. Scrolling by screen rows, a wrapped line is
        // several, so lines can't tell where the ends are: only Neovim's
        // answer does.
        let rows = match self.viewport {
            Some(_) if self.by_rows => rows,
            Some(v) => {
                let top = v.topline as f32;
                let last = v.line_count.saturating_sub(1) as f32;
                within(self.target, rows, top - last, top)
            }
            None => rows,
        };
        if rows == 0.0 {
            return 0;
        }
        self.target -= rows;
        if immediate {
            self.offset -= rows;
            self.keep_in_room();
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
        // Answers come in order, each just before its rows: these are the
        // next to arrive.
        self.expect += done;
        let missing = requested - done;
        if missing == 0 {
            return;
        }
        self.requested -= missing;
        // Neovim's viewport can't go further, so neither can what's shown.
        let limit = -(self.requested as f32);
        self.target = if missing > 0 {
            self.target.max(limit)
        } else {
            self.target.min(limit)
        };
    }

    /// Neovim is about to scroll `done` rows for us, as just reported with
    /// [`WindowScroll::request_done`]. With `by_rows` it scrolls by screen
    /// rows and redraws the window instead of moving its rows, so keep the
    /// rows that scroll out now, from `grid` as it is before that redraw.
    pub(crate) fn redraw_scrolls(&mut self, by_rows: bool, done: i64, grid: &Grid) {
        self.by_rows = by_rows;
        let (top, bot) = (self.region.0, self.region.1.min(grid.height));
        if !by_rows || done == 0 || top >= bot {
            return;
        }
        let kept = self.redrawn.get_or_insert_with(|| Redrawn {
            region: (top, bot),
            ..Default::default()
        });
        kept.rows += done;
        // The grid is as it was when the first was kept: what's needed is
        // the rows the net scroll moves out.
        let need = (kept.rows.unsigned_abs() as usize).min(bot - top);
        if kept.rows > 0 && kept.top.len() < need {
            let rows = top + kept.top.len()..top + need;
            let lines: Vec<Line> = rows.map(|r| self.kept_row(grid, r)).collect();
            self.redrawn.as_mut().unwrap().top.extend(lines);
        } else if kept.rows < 0 && kept.bottom.len() < need {
            let rows = bot - need..bot - kept.bottom.len();
            let mut lines: Vec<Line> = rows.map(|r| self.kept_row(grid, r)).collect();
            let kept = self.redrawn.as_mut().unwrap();
            lines.append(&mut kept.bottom);
            kept.bottom = lines;
        }
    }

    /// Row `r` of `grid`, kept as it is to show after it scrolls out.
    fn kept_row(&self, grid: &Grid, r: usize) -> Line {
        let strip = |s: &Vec<Vec<Cell>>| s.get(r).cloned().unwrap_or_default();
        Line {
            cells: grid.row(r).to_vec(),
            shifted: self.h.shifted,
            left: strip(&self.h.left),
            right: strip(&self.h.right),
        }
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
        let lost = lost_rows.map(|r| self.kept_row(grid, r)).collect();
        self.pending.push(PendingScroll {
            top,
            bot,
            rows,
            lost,
        });
    }

    /// End of a redraw batch: start (or extend) the slide if the batch scrolled
    /// the viewport.
    pub(crate) fn flush(&mut self, grid: &Grid) {
        let grid_height = grid.height;
        let region = (
            self.margin_top,
            grid_height.saturating_sub(self.margin_bottom),
        );
        if region != self.region {
            self.stop();
            self.region = region;
        }
        let mut pending = std::mem::take(&mut self.pending);
        let delta = std::mem::take(&mut self.pending_delta);
        let redrawn = self.redrawn.take();
        // Rows we asked for (and Neovim said were coming) land where the user
        // already is; any others (`<C-d>`, a search) slide in.
        let ours = if self.expect != 0 && delta.signum() == self.expect.signum() {
            delta.abs().min(self.expect.abs()) * delta.signum()
        } else {
            0
        };
        self.expect -= ours;
        self.requested -= ours;
        if delta == 0 {
            // Lines inserted or deleted (`dd`, `o`): Neovim moves rows but the
            // view didn't scroll.
            if !pending.is_empty() {
                self.stop();
            }
            return;
        }
        if pending.is_empty()
            && let Some(kept) = redrawn
            && kept.rows == delta
            && ours == delta
        {
            // Neovim redrew the window for our scroll rather than move its
            // rows ('smoothscroll'): it's the same move, with the rows kept
            // before the redraw as the ones that left.
            let shift = delta.unsigned_abs() as usize;
            let lost = if delta > 0 { kept.top } else { kept.bottom };
            if lost.len() == shift && shift < kept.region.1 - kept.region.0 {
                pending.push(PendingScroll {
                    top: kept.region.0,
                    bot: kept.region.1,
                    rows: delta,
                    lost,
                });
            }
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
        let mut cut_short = false;
        for p in pending {
            // Columns kept for a sideways scroll go with their lines.
            self.h.shift_rows(region, p.rows);
            let shift = p.rows.unsigned_abs() as usize;
            let new_rows = if p.rows > 0 {
                region.1 - shift..region.1
            } else {
                region.0..region.0 + shift
            };
            cut_short |= new_rows.into_iter().any(|r| self.h.cut_short(grid, r));
            self.offset += p.rows as f32;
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
        if cut_short {
            // Rows came in with text where the slide across a jump would
            // show nothing beside them: finish it quickly.
            self.h.gliding = false;
            self.h.hurry = true;
        }
        self.target += ours as f32;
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
        self.drop_misaligned();
        if self.vertical_idle() {
            self.above.clear();
            self.below.clear();
            self.hurry = false;
        }
    }

    /// Rows kept from a different sideways position (before Neovim jumped
    /// sideways, say) may not have the columns that are in view by the time
    /// they come back into it. Once out of view, drop those and the rows
    /// beyond them, so a scroll back waits for Neovim's rows instead of
    /// showing them empty.
    fn drop_misaligned(&mut self) {
        let (top, bot) = self.region;
        let h = &self.h;
        let aligned = |l: &Line| {
            let ds = (h.shifted - l.shifted) as f32;
            let (left, right) = (l.left.len() as f32 + ds, l.right.len() as f32 - ds);
            (-right - 0.5..=left + 0.5).contains(&h.target)
        };
        let n = self.above.len();
        let visible = |y: f32| y > top as f32 - 1.0 && y < bot as f32;
        // From the region outwards.
        if let Some(i) = (0..n).rev().find(|&i| {
            let y = top as f32 - (n - i) as f32 + self.offset;
            !visible(y) && !aligned(&self.above[i])
        }) {
            self.above.drain(..=i);
        }
        if let Some(i) = (0..self.below.len()).find(|&i| {
            let y = (bot + i) as f32 + self.offset;
            !visible(y) && !aligned(&self.below[i])
        }) {
            self.below.truncate(i);
        }
    }

    /// Everything to draw for `grid`, mid-scroll or not, along both axes.
    pub fn draw<'a>(&'a self, grid: &'a Grid) -> Drawn<'a> {
        let (top, bot) = (self.region.0, self.region.1.min(grid.height));
        if top >= bot || (!self.is_shifted() && !self.h.is_shifted()) {
            return Drawn {
                fixed: grid.rows().enumerate().collect(),
                region: (0, 0),
                textoff: 0,
                moving: Vec::new(),
            };
        }
        let textoff = self.h.textoff.min(grid.width);
        let fixed = grid
            .rows()
            .enumerate()
            .filter(|(r, _)| *r < top || *r >= bot)
            .collect();
        let visible = |y: f32| y > top as f32 - 1.0 && y < bot as f32;
        let empty: &[Cell] = &[];
        let line =
            |y: f32, cells: &'a [Cell], (left, right): (&'a [Cell], &'a [Cell]), shifted: i64| {
                let (prefix, text) = cells.split_at(textoff.min(cells.len()));
                let text = if left.is_empty() && right.is_empty() {
                    Cow::Borrowed(text)
                } else {
                    Cow::Owned([left, text, right].concat())
                };
                DrawnRow {
                    y,
                    prefix,
                    text,
                    x: textoff as f32 - left.len() as f32
                        + (shifted - self.h.shifted) as f32
                        + self.h.offset,
                }
            };
        let mut moving = Vec::new();
        let n = self.above.len();
        let kept = |l: &'a Line| {
            (
                l.cells.as_slice(),
                (l.left.as_slice(), l.right.as_slice()),
                l.shifted,
            )
        };
        for (i, l) in self.above.iter().enumerate() {
            let y = top as f32 - (n - i) as f32 + self.offset;
            if visible(y) {
                let (cells, strips, shifted) = kept(l);
                moving.push(line(y, cells, strips, shifted));
            }
        }
        for r in top..bot {
            let y = r as f32 + self.offset;
            if visible(y) {
                let strip = |s: &'a Vec<Vec<Cell>>| s.get(r).map_or(empty, Vec::as_slice);
                moving.push(line(
                    y,
                    grid.row(r),
                    (strip(&self.h.left), strip(&self.h.right)),
                    self.h.shifted,
                ));
            }
        }
        for (i, l) in self.below.iter().enumerate() {
            let y = (bot + i) as f32 + self.offset;
            if visible(y) {
                let (cells, strips, shifted) = kept(l);
                moving.push(line(y, cells, strips, shifted));
            }
        }
        Drawn {
            fixed,
            region: (top, bot),
            textoff,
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
    use crate::Scrolled;
    use crate::redraw::{GridLineCell, Handle, RedrawEvent};
    use crate::ui::UiState;

    const WIN: Handle = Handle(1000);

    /// Neovim says it scrolled `done` of `requested` rows (or columns, with
    /// `sideways`), as it does just before the redraw.
    fn report(ui: &mut UiState, sideways: bool, requested: i64, done: i64, leftcol: i64) {
        report_rows(ui, sideways, requested, done, leftcol, false);
    }

    /// As [`report`], for a window that scrolls by screen rows (`by_rows`:
    /// 'smoothscroll' with 'wrap').
    fn report_rows(
        ui: &mut UiState,
        sideways: bool,
        requested: i64,
        done: i64,
        leftcol: i64,
        by_rows: bool,
    ) {
        ui.scrolled(Scrolled {
            win: WIN,
            sideways,
            requested,
            done,
            textoff: 2,
            leftcol,
            max_leftcol: None,
            jump: false,
            by_rows,
        });
    }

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
            win: WIN,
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
        let d = ui.scroll[&GRID].draw(&ui.grids[&GRID]);
        d.moving
            .iter()
            .map(|r| (r.y, r.text[0].text.to_string()))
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
            win: WIN,
            top: 1,
            bottom: 0,
            left: 0,
            right: 0,
        });
        ui.apply(scroll(1, 4, 1));
        ui.apply(line(3, "e"));
        ui.apply(viewport(1, 1));
        ui.apply(RedrawEvent::Flush);
        let d = ui.scroll[&GRID].draw(&ui.grids[&GRID]);
        assert_eq!(d.region, (1, 4));
        assert_eq!(d.fixed.len(), 1);
        assert_eq!(d.fixed[0].0, 0);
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
        // A third of a row down, and Neovim asked to get five rows ahead of
        // that. Until its rows come there's nothing to show below, so the
        // content waits rather than leave a gap.
        assert_eq!(s.nudge(0.3, true), 6);
        assert_eq!(s.offset, 0.0);
        // More of the same doesn't need more rows yet.
        assert_eq!(s.nudge(0.3, true), 0);

        // Neovim's rows come, and the content catches up with the fingers.
        report(&mut ui, false, 6, 6, 0);
        neovim_scrolls(&mut ui, 0, 6);
        ui.advance_scroll(1.0);
        let s = &ui.scroll[&GRID];
        assert!((s.offset - 5.4).abs() < 1e-5, "offset {}", s.offset);
        assert!(!s.is_animating());
        // What's shown is lines 0 to 20, moved up 0.6 of a row: line 20,
        // which Neovim has only because it's ahead, peeks in at the bottom.
        let d = drawn(&ui);
        assert_eq!(d[0].1, "0");
        assert!((d[0].0 + 0.6).abs() < 1e-5);
        assert_eq!(d.last().unwrap().1, "20");
        // From here on the fingers move it at once.
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(0.2, true), 0);
        assert!((s.offset - 5.2).abs() < 1e-5, "offset {}", s.offset);

        // When the gesture ends, Neovim comes back to the nearest row (line
        // 1 at the top) and the content lines up with it.
        assert_eq!(s.settle(), -5);
        report(&mut ui, false, -5, -5, 0);
        neovim_scrolls(&mut ui, 6, -5);
        ui.advance_scroll(1.0);
        assert_eq!(ui.scroll[&GRID].offset, 0.0);
        assert!(ui.scroll[&GRID].vertical_idle());
        assert_eq!(ui.grids[&GRID].row_text(0), "1");
    }

    #[test]
    fn changing_direction_asks_for_the_lookahead_the_other_way() {
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(1.5, true), 7);
        // Back up 0.8: headed 0.7 rows down, so Neovim (7 down) should go to
        // five rows ahead the other way: 5 up from 0.7, rounded out.
        assert_eq!(s.nudge(-0.8, true), -12);
    }

    #[test]
    fn rows_answering_an_earlier_request_land_after_turning_round() {
        let mut ui = setup_tall();
        ui.apply(viewport(50, 0));
        ui.apply(RedrawEvent::Flush);
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(1.0, true), 6);
        report(&mut ui, false, 6, 6, 0);
        // The fingers turn round before those rows arrive.
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert!(s.nudge(-3.0, true) < 0);
        // They're still ours: they land where the user is, no slide.
        neovim_scrolls(&mut ui, 50, 6);
        let s = &ui.scroll[&GRID];
        assert!((s.target() - 8.0).abs() < 1e-5, "target {}", s.target());
    }

    #[test]
    fn the_first_and_last_lines_are_hard_stops() {
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        // At the top, scrolling up does nothing at all.
        assert_eq!(s.nudge(-0.4, true), 0);
        assert_eq!(s.offset, 0.0);
        assert!(!s.is_animating());
        // Down a little, then up past the top: it stops at the top.
        assert_eq!(s.nudge(0.4, true), 6);
        s.nudge(-1.0, true);
        assert_eq!((s.offset, s.target), (0.0, 0.0));

        // With the last line at the top, down does nothing.
        let mut ui = setup_tall();
        ui.apply(viewport(99, 0));
        ui.apply(RedrawEvent::Flush);
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(0.4, true), 0);
        assert_eq!(s.offset, 0.0);
        // Up from there is fine.
        assert_eq!(s.nudge(-0.4, true), -6);
    }

    #[test]
    fn a_stop_only_neovim_knows_of_holds() {
        // Folds above: fewer rows than lines, so the stop isn't foreseen.
        let mut ui = setup_tall();
        ui.apply(viewport(3, 0));
        ui.apply(RedrawEvent::Flush);
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(-0.4, true), -6);
        // Nothing above to show yet, so nothing moved.
        assert_eq!(s.offset, 0.0);
        // Neovim couldn't scroll: already at the top. Nothing to undo.
        report(&mut ui, false, -6, 0, 0);
        ui.advance_scroll(1.0);
        let s = &ui.scroll[&GRID];
        assert!(s.vertical_idle(), "{s:?}");
    }

    #[test]
    fn running_out_of_lookahead_keeps_the_view() {
        // Three rows from the end: Neovim only gets three of the six rows
        // asked for, but the user hasn't gone past the end, so they still
        // get there.
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        s.nudge(0.5, true);
        report(&mut ui, false, 6, 3, 0);
        neovim_scrolls(&mut ui, 0, 3);
        ui.advance_scroll(1.0);
        let s = &ui.scroll[&GRID];
        assert!((s.offset - 2.5).abs() < 1e-6, "offset {}", s.offset);
    }

    /// Neovim redraws the tall window from topline `from` to `to`, rather
    /// than moving its rows, as it does with 'smoothscroll' and 'wrap'.
    fn neovim_redraws(ui: &mut UiState, from: u64, to: u64) {
        for r in 0..20 {
            ui.apply(line(r, &(to + r).to_string()));
        }
        ui.apply(viewport(to, to as i64 - from as i64));
        ui.apply(RedrawEvent::Flush);
    }

    #[test]
    fn a_scroll_neovim_redraws_keeps_the_lookahead_and_slides() {
        // #224: a notch asks for 3 rows and 5 of lookahead. Neovim redraws
        // the window for them instead of sending `grid_scroll`; that must
        // not make the lookahead the new position.
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(3.0, false), 8);
        report_rows(&mut ui, false, 8, 8, 0, true);
        neovim_redraws(&mut ui, 0, 8);
        let s = &ui.scroll[&GRID];
        // Drawn where it was, with the rows kept before the redraw above.
        assert_eq!((s.offset, s.target()), (8.0, 5.0));
        assert_eq!(drawn(&ui)[0], (0.0, "0".into()));
        ui.advance_scroll(1.0);
        assert_eq!(drawn(&ui)[0], (0.0, "3".into()));
        // Once input stops, Neovim comes back by the lookahead: 3 rows in all.
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.settle(), -5);
        report_rows(&mut ui, false, -5, -5, 0, true);
        neovim_redraws(&mut ui, 8, 3);
        let s = &ui.scroll[&GRID];
        assert_eq!((s.offset, s.target()), (0.0, 0.0));
        ui.advance_scroll(1.0);
        assert!(ui.scroll[&GRID].vertical_idle());
        assert_eq!(ui.grids[&GRID].row_text(0), "3");
    }

    #[test]
    fn a_redraw_that_is_not_only_ours_still_stops() {
        let mut ui = setup_tall();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge(3.0, false), 8);
        report_rows(&mut ui, false, 8, 8, 0, true);
        // Two more rows than asked for came with it: not a move to slide.
        neovim_redraws(&mut ui, 0, 10);
        assert!(!ui.is_scrolling());
    }

    #[test]
    fn scrolling_by_screen_rows_leaves_the_ends_to_neovim() {
        // Line 1 at the top: one line above, but with 'smoothscroll' and
        // wrapped lines it may be many rows, so a notch up isn't cut short.
        let mut ui = setup_tall();
        ui.apply(viewport(1, 0));
        ui.apply(RedrawEvent::Flush);
        assert_eq!(ui.scroll.get_mut(&GRID).unwrap().nudge(-3.0, false), -6);
        let mut ui = setup_tall();
        ui.apply(viewport(1, 0));
        ui.apply(RedrawEvent::Flush);
        report_rows(&mut ui, false, 0, 0, 0, true);
        assert_eq!(ui.scroll.get_mut(&GRID).unwrap().nudge(-3.0, false), -8);
    }

    #[test]
    fn other_scrolls_still_slide() {
        let mut ui = setup_tall();
        let request = ui.scroll.get_mut(&GRID).unwrap().nudge(0.5, true);
        report(&mut ui, false, request, request, 0);
        // Our rows arrive along with two more from, say, `<C-e>`s.
        neovim_scrolls(&mut ui, 0, request + 2);
        let s = &ui.scroll[&GRID];
        assert!(s.is_animating());
        assert_eq!(s.offset, (request + 2) as f32);
        assert!((s.target() - (request as f32 - 0.5)).abs() < 1e-5);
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
                    text: format!("{}", r + 1).into(),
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
                text: c.to_string().into(),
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
        let d = ui.scroll[&GRID].draw(&ui.grids[&GRID]);
        assert_eq!(d.textoff, 2);
        let r = &d.moving[row];
        (r.text.iter().map(|c| c.text.as_str()).collect(), r.x)
    }

    #[test]
    fn sideways_scroll_slides_with_the_fingers() {
        let mut ui = setup_wide();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        // Half a column right; Neovim asked for five columns ahead (half the
        // 10-column text area). Nothing to show to the right yet: it waits.
        assert_eq!(s.nudge_sideways(0.5, true, 12), 6);
        assert_eq!(s.h.offset, 0.0);

        // Neovim says it scrolled six columns, then redraws every line.
        report(&mut ui, true, 6, 6, 6);
        wide_lines(&mut ui, 6);
        ui.advance_scroll(1.0);
        let h = &ui.scroll[&GRID].h;
        assert!((h.offset - 5.5).abs() < 1e-6, "offset {}", h.offset);
        assert!(!h.is_animating());
        // Text where the fingers put it: the columns that scrolled out fill
        // in on the left, drawn from column 2 - 6 + 5.5.
        assert_eq!(shifted_text(&ui, 0), ("abcdefghijklmnop".into(), 1.5));
        assert_eq!(shifted_text(&ui, 1).0, "ABCDEFGHIJKLMNOP");
        // The cursor in the text moves with it; in the number column it doesn't.
        assert_eq!(ui.visual_col(GRID, 0, 4), 9.5);
        assert_eq!(ui.visual_col(GRID, 0, 1), 1.0);

        // Settling brings Neovim back to the nearest column and lines up.
        let s = &mut ui.scroll.get_mut(&GRID).unwrap().h;
        assert_eq!(s.settle(), -6);
        report(&mut ui, true, -6, -6, 0);
        wide_lines(&mut ui, 0);
        ui.advance_scroll(1.0);
        assert!(ui.scroll[&GRID].h.is_idle());
    }

    #[test]
    fn redraws_without_a_reported_scroll_dont_shift() {
        let mut ui = setup_wide();
        ui.scroll
            .get_mut(&GRID)
            .unwrap()
            .nudge_sideways(0.5, true, 12);
        // Every line redrawn three columns on, but Neovim didn't say it
        // scrolled (say, a substitution): taken as it is, not a shift.
        wide_lines(&mut ui, 3);
        let h = &ui.scroll[&GRID].h;
        assert_eq!((h.offset, h.target()), (0.0, -0.5));
    }

    #[test]
    fn nowhere_to_scroll_sideways_holds() {
        let mut ui = setup_wide();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge_sideways(-0.5, true, 12), -6);
        report(&mut ui, true, -6, 0, 0);
        ui.advance_scroll(1.0);
        assert!(ui.scroll[&GRID].h.is_idle());
    }

    #[test]
    fn sideways_answers_land_after_turning_round() {
        let mut ui = setup_wide();
        let s = ui.scroll.get_mut(&GRID).unwrap();
        assert_eq!(s.nudge_sideways(0.5, true, 12), 6);
        // The fingers turn round before Neovim answers.
        assert_eq!(s.nudge_sideways(-8.0, true, 12), -19);
        report(&mut ui, true, 6, 6, 6);
        wide_lines(&mut ui, 6);
        let h = &ui.scroll[&GRID].h;
        assert_eq!(h.requested, -19);
        assert!((h.target() - 13.5).abs() < 1e-6, "target {}", h.target());
        // Only six columns to the left so far: drawn no further than that.
        ui.advance_scroll(1.0);
        assert!(ui.scroll[&GRID].h.offset <= 6.0);
        assert_eq!(shifted_text(&ui, 0).0, "abcdefghijklmnop");
    }

    #[test]
    fn sideways_stops_at_the_edges() {
        let mut ui = setup_wide();
        ui.window_view(WIN, 0, Some(20));
        let s = ui.scroll.get_mut(&GRID).unwrap();
        // Already at the left edge.
        assert_eq!(s.nudge_sideways(-0.5, true, 12), 0);
        assert_eq!(s.h.target(), 0.0);
        // Right as far as `zl` goes, and no further.
        s.nudge_sideways(30.0, true, 12);
        assert_eq!(s.h.target(), -20.0);
        assert_eq!(s.nudge_sideways(1.0, true, 12), 0);
        assert_eq!(s.h.target(), -20.0);

        // Not told while a scroll is under way: it may not match the grid.
        ui.window_view(WIN, 5, Some(20));
        assert_eq!(ui.scroll[&GRID].h.leftcol, Some(0));
    }
}
