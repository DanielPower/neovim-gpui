//! Room for the buffer tab strips.
//!
//! Each split gets a tab strip above it, as tall as the dock tab bars, so
//! taller than a cell. Neovim still lays the splits out on its cell grid;
//! the GUI moves each window down to make room for the strips. Windows that
//! start on the same row share a strip band, so split edges stay lined up
//! across columns, and Neovim's grid is made shorter by one band per row
//! that windows start on (see [`Strips::count`]).
//!
//! A global-grid row `r` is drawn `shift(r)` lower than its cell position:
//! one strip for every band at or above it.

use gpui::{Pixels, px};
use nvim_ui::redraw::GridId;
use nvim_ui::ui::{GLOBAL_GRID, Placement, UiState};

/// More bands than this (rows that windows start on) is unheard of; any
/// past it get no room.
const MAX_BANDS: usize = 16;

/// The rows that windows start on, and how tall a strip is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Strips {
    /// Zero when buffer tabs are off.
    pub height: Pixels,
    rows: [u32; MAX_BANDS],
    len: usize,
}

impl Strips {
    /// No strips: buffer tabs are off, or nothing to make room for.
    pub fn none() -> Self {
        Self::default()
    }

    /// Bands for the windows `ui` has on screen, each `height` tall.
    pub fn new(ui: &UiState, height: Pixels) -> Self {
        let mut s = Strips {
            height,
            ..Default::default()
        };
        if height <= px(0.) {
            return s;
        }
        let mut rows: Vec<u32> = ui
            .placements
            .iter()
            .filter(|(grid, _)| ui.grids.contains_key(grid))
            .filter_map(|(_, p)| match *p {
                Placement::Window { row, .. } => Some(row as u32),
                _ => None,
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows.truncate(MAX_BANDS);
        s.len = rows.len();
        s.rows[..rows.len()].copy_from_slice(&rows);
        s
    }

    /// The rows that windows start on, top to bottom.
    pub fn rows(&self) -> &[u32] {
        &self.rows[..self.len]
    }

    /// How many bands there are: Neovim's grid is this many strips shorter
    /// than the editor area.
    pub fn count(&self) -> usize {
        if self.height > px(0.) { self.len } else { 0 }
    }

    /// The room all the strips take.
    pub fn total(&self) -> Pixels {
        self.height * self.count() as f32
    }

    /// How much lower than its cell position global row `row` is drawn.
    pub fn shift(&self, row: f64) -> Pixels {
        if self.height <= px(0.) {
            return px(0.);
        }
        // Rows are whole for windows; a float's may not be.
        let n = self
            .rows()
            .iter()
            .filter(|&&r| r as f64 <= row + 1e-6)
            .count();
        self.height * n as f32
    }

    /// The global-grid row drawn at `dy` below the grid area's top (cells
    /// `cell_height` tall), as a fractional row. A point in a strip counts
    /// as the end of the row above it.
    pub fn row_at(&self, dy: Pixels, cell_height: Pixels) -> f32 {
        let mut above = 0;
        for (i, &r) in self.rows().iter().enumerate() {
            let strip_top = cell_height * r as f32 + self.height * i as f32;
            if dy < strip_top {
                break;
            }
            if dy < strip_top + self.height {
                // In this band's strip.
                return (r as f32 - 0.001).max(0.);
            }
            above = i + 1;
        }
        (dy - self.height * above as f32) / cell_height
    }

    /// How much lower than its cell position grid `grid` is drawn: its
    /// window's band, or for a float, the window it's placed relative to.
    /// Editor-relative floats move with the rows they cover.
    pub fn grid_shift(&self, ui: &UiState, grid: GridId) -> Pixels {
        if self.count() == 0 {
            return px(0.);
        }
        let mut grid = grid;
        // Floats anchored to floats: follow the chain (bounded, in case of a
        // cycle in a stale state).
        for _ in 0..8 {
            match ui.placements.get(&grid) {
                Some(Placement::Window { row, .. }) => return self.shift(*row as f64),
                Some(Placement::Float {
                    anchor_grid, row, ..
                }) => {
                    if *anchor_grid == GLOBAL_GRID || *anchor_grid == grid {
                        return self.shift(*row);
                    }
                    grid = *anchor_grid;
                }
                Some(Placement::Messages { row, .. }) => return self.shift(*row as f64),
                _ => return px(0.),
            }
        }
        px(0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvim_ui::redraw::{Handle, RedrawEvent};

    fn ui(windows: &[(GridId, u64, u64)]) -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: 1,
            width: 80,
            height: 24,
        });
        for &(grid, row, col) in windows {
            ui.apply(RedrawEvent::GridResize {
                grid,
                width: 10,
                height: 5,
            });
            ui.placements.insert(
                grid,
                Placement::Window {
                    win: Handle(1000 + grid as i64),
                    row,
                    col,
                },
            );
        }
        ui
    }

    #[test]
    fn windows_on_one_row_share_a_band() {
        // Side by side, then the right one split.
        let s = Strips::new(&ui(&[(2, 0, 0), (3, 0, 41), (4, 12, 41)]), px(30.));
        assert_eq!(s.rows(), &[0, 12]);
        assert_eq!(s.count(), 2);
        assert_eq!(s.total(), px(60.));
        assert_eq!(s.shift(0.), px(30.));
        assert_eq!(s.shift(11.), px(30.));
        assert_eq!(s.shift(12.), px(60.));
        assert_eq!(s.shift(23.), px(60.));
    }

    #[test]
    fn rows_map_back_from_pixels() {
        let s = Strips::new(&ui(&[(2, 0, 0), (4, 12, 0)]), px(30.));
        let ch = px(20.);
        // The first strip is above row 0.
        assert_eq!(s.row_at(px(10.), ch), 0.);
        assert_eq!(s.row_at(px(30.), ch), 0.);
        assert_eq!(s.row_at(px(50.), ch), 1.);
        // Row 11 ends at 30 + 240; the second strip follows.
        assert!((s.row_at(px(275.), ch) - 11.999).abs() < 0.01);
        assert_eq!(s.row_at(px(300.), ch), 12.);
    }

    #[test]
    fn off_means_no_room() {
        let s = Strips::new(&ui(&[(2, 0, 0), (4, 12, 0)]), px(0.));
        assert_eq!(s.count(), 0);
        assert_eq!(s.shift(20.), px(0.));
        assert_eq!(s.row_at(px(50.), px(20.)), 2.5);
    }

    #[test]
    fn floats_move_with_their_window() {
        let mut u = ui(&[(2, 0, 0), (4, 12, 0)]);
        u.placements.insert(
            7,
            Placement::Float {
                win: Handle(2000),
                row: 14.,
                col: 3.,
                zindex: 50,
                compindex: 0,
                anchor_bottom: false,
                anchor_right: false,
                anchor_grid: 4,
            },
        );
        u.placements.insert(
            8,
            Placement::Float {
                win: Handle(2001),
                row: 2.,
                col: 3.,
                zindex: 50,
                compindex: 0,
                anchor_bottom: false,
                anchor_right: false,
                anchor_grid: 7,
            },
        );
        let s = Strips::new(&u, px(30.));
        assert_eq!(s.grid_shift(&u, 7), px(60.));
        // Anchored to the float in the lower window.
        assert_eq!(s.grid_shift(&u, 8), px(60.));
        assert_eq!(s.grid_shift(&u, 2), px(30.));
    }
}
