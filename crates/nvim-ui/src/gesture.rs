//! Turning scroll input (trackpad gestures, wheel notches) into smooth
//! scrolling: which axis a gesture moves, and when Neovim is brought back from its lookahead once input stops.
//!
//! It keeps time through the `now` passed in and does no I/O: it returns the
//! scroll requests to send to Neovim (see [`crate::Neovim::scroll_window`]),
//! whose answers go to [`crate::scroll::WindowScroll::request_done`]. That
//! keeps it testable against a real Neovim with simulated input.

use std::time::{Duration, Instant};

use crate::redraw::{GridId, Handle};
use crate::ui::UiState;

/// How long after the last scroll event Neovim's viewport is brought back
/// from its lookahead and lined up with a row and column.
pub const SETTLE_AFTER: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Axis {
    Vertical,
    Horizontal,
}

impl Axis {
    pub fn other(self) -> Axis {
        match self {
            Axis::Vertical => Axis::Horizontal,
            Axis::Horizontal => Axis::Vertical,
        }
    }
}

/// Where in a trackpad gesture a scroll event is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    /// Fingers just touched: a new gesture.
    Started,
    /// Fingers moving, or momentum after they lift.
    Moved,
    /// Fingers lifted (momentum may follow, as `Moved`).
    Ended,
}

/// Rows or columns to ask Neovim to scroll window `win` (shown in `grid`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ScrollRequest {
    pub grid: GridId,
    pub win: Handle,
    pub axis: Axis,
    pub amount: i64,
}

#[derive(Debug, Default)]
pub struct Scroller {
    /// The axis the current trackpad gesture is locked to.
    axis: Option<Axis>,
    /// When to settle, and which window.
    settle: Option<(Instant, GridId, Handle)>,
}

impl Scroller {
    /// The user scrolled window `win` (in `grid`) by `down` rows and `right`
    /// columns, as a trackpad or precise wheel (`precise`) or wheel notches.
    pub fn scroll(
        &mut self,
        ui: &mut UiState,
        now: Instant,
        (grid, win): (GridId, Handle),
        (mut down, mut right): (f32, f32),
        precise: bool,
        phase: Phase,
    ) -> Vec<ScrollRequest> {
        // A trackpad gesture scrolls along one axis, chosen by how it starts,
        // as in native views: a sideways swipe always drifts up or down a
        // little, and that mustn't scroll the window vertically.
        if precise {
            if phase == Phase::Started {
                self.axis = None;
            }
            if self.axis.is_none() && (down != 0.0 || right != 0.0) {
                self.axis = Some(if right.abs() > down.abs() {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                });
            }
            match self.axis {
                Some(Axis::Horizontal) => down = 0.0,
                _ => right = 0.0,
            }
        }
        let mut out = Vec::new();
        if down != 0.0 {
            self.move_axis(ui, now, grid, win, Axis::Vertical, down, precise, &mut out);
        }
        if right != 0.0 {
            self.move_axis(
                ui,
                now,
                grid,
                win,
                Axis::Horizontal,
                right,
                precise,
                &mut out,
            );
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn move_axis(
        &mut self,
        ui: &mut UiState,
        now: Instant,
        grid: GridId,
        win: Handle,
        axis: Axis,
        amount: f32,
        precise: bool,
        out: &mut Vec<ScrollRequest>,
    ) {
        let width = ui.grids.get(&grid).map_or(0, |g| g.width);
        let Some(scroll) = ui.scroll.get_mut(&grid) else {
            return;
        };
        // Moving along one axis means the user is done with the other: line
        // it up quickly. Both can move at once meanwhile.
        let other = match axis {
            Axis::Vertical if !scroll.h.is_idle() => {
                scroll.h.hurry();
                scroll.h.settle()
            }
            Axis::Horizontal if !scroll.vertical_idle() => {
                scroll.hurry();
                scroll.settle()
            }
            _ => 0,
        };
        push(out, grid, win, axis.other(), other);
        let request = match axis {
            Axis::Vertical => scroll.nudge(amount, precise),
            Axis::Horizontal => scroll.nudge_sideways(amount, precise, width),
        };
        push(out, grid, win, axis, request);
        self.settle = Some((now + SETTLE_AFTER, grid, win));
    }

    /// Time passed: settle once input has stopped. Call at
    /// [`Scroller::next_deadline`].
    pub fn tick(&mut self, ui: &mut UiState, now: Instant) -> Vec<ScrollRequest> {
        let mut out = Vec::new();
        if let Some((at, grid, win)) = self.settle
            && now >= at
        {
            self.settle = None;
            self.axis = None;
            if let Some(scroll) = ui.scroll.get_mut(&grid) {
                let rows = scroll.settle();
                let cols = scroll.h.settle();
                push(&mut out, grid, win, Axis::Vertical, rows);
                push(&mut out, grid, win, Axis::Horizontal, cols);
            }
        }
        out
    }

    /// The next time [`Scroller::tick`] has something to do, if any.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.settle.map(|(at, ..)| at)
    }
}

fn push(out: &mut Vec<ScrollRequest>, grid: GridId, win: Handle, axis: Axis, amount: i64) {
    if amount != 0 {
        out.push(ScrollRequest {
            grid,
            win,
            axis,
            amount,
        });
    }
}
