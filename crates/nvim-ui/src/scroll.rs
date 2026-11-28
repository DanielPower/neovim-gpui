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

/// How long the slide takes to settle: the remaining offset shrinks by a
/// factor of e every `TIME_CONSTANT` seconds, so it's within a hundredth of a
/// row after about 0.25s.
const TIME_CONSTANT: f32 = 0.05;

#[derive(Debug, Clone, Default)]
pub struct WindowScroll {
    pub viewport: Option<Viewport>,
    /// Bumped whenever the viewport moves, so a frontend can show a
    /// scrollbar for a moment after each scroll.
    pub serial: u64,
    /// Rows at the top and bottom that don't scroll (the winbar, say).
    margin_top: usize,
    margin_bottom: usize,
    pending: Vec<PendingScroll>,
    pending_delta: i64,
    /// How far below its grid position the scrolling content is drawn, in
    /// rows. Negative means above. Settles to zero.
    pub offset: f32,
    /// The rows `[top, bot)` that scroll.
    region: (usize, usize),
    /// Rows that scrolled out of the top of the region, top to bottom.
    above: Vec<Vec<Cell>>,
    /// Rows that scrolled out of the bottom of the region, top to bottom.
    below: Vec<Vec<Cell>>,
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
    pub fn is_animating(&self) -> bool {
        self.offset != 0.0
    }

    /// Step the animation by `dt` seconds.
    pub fn advance(&mut self, dt: f32) {
        if !self.is_animating() {
            return;
        }
        self.offset *= (-dt / TIME_CONSTANT).exp();
        if self.offset.abs() < 0.01 {
            self.stop();
        } else {
            self.trim();
        }
    }

    /// Jump to the end of any animation.
    pub fn stop(&mut self) {
        self.offset = 0.0;
        self.above.clear();
        self.below.clear();
    }

    pub(crate) fn set_margins(&mut self, top: u64, bottom: u64) {
        self.margin_top = top as usize;
        self.margin_bottom = bottom as usize;
    }

    pub(crate) fn set_viewport(&mut self, viewport: Viewport, scroll_delta: i64) {
        if self.viewport.is_some_and(|v| v.topline != viewport.topline) || scroll_delta != 0 {
            self.serial += 1;
        }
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
        let pending = std::mem::take(&mut self.pending);
        let delta = std::mem::take(&mut self.pending_delta);
        if delta == 0 {
            // Lines inserted or deleted (`dd`, `o`): Neovim moves rows but the
            // view didn't scroll.
            if !pending.is_empty() {
                self.stop();
            }
            return;
        }
        let region = (
            self.margin_top,
            grid_height.saturating_sub(self.margin_bottom),
        );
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
        if region != self.region {
            self.stop();
            self.region = region;
        }
        for p in pending {
            self.offset += p.rows as f32;
            if p.rows > 0 {
                self.above.extend(p.lost);
            } else {
                let mut lost = p.lost;
                lost.append(&mut self.below);
                self.below = lost;
            }
        }
        // Never slide more than a window's worth.
        let height = (region.1 - region.0) as f32;
        self.offset = self.offset.clamp(-height, height);
        self.trim();
    }

    /// Drop rows that the remaining offset can no longer bring into view.
    fn trim(&mut self) {
        let keep_above = self.offset.max(0.0).ceil() as usize;
        if self.above.len() > keep_above {
            self.above.drain(..self.above.len() - keep_above);
        }
        let keep_below = (-self.offset).max(0.0).ceil() as usize;
        self.below.truncate(keep_below);
    }

    /// The rows to draw for `grid` and where.
    pub fn rows<'a>(&'a self, grid: &'a Grid) -> ScrollRows<'a> {
        if !self.is_animating() {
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
        if self.is_animating() && (self.region.0..self.region.1).contains(&row) {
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
}
