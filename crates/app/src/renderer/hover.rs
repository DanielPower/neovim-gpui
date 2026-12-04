//! Where each grid is drawn, in pixels.
//!
//! Most grids sit on the editor's cell grid. Hover floats (LSP hover docs,
//! signature help, diagnostics; see [`nvim_ui::HOVER_NOTIFICATION`]) are drawn
//! in a smaller font, so their cells are smaller than the editor's. Their
//! card (see [`super::floats`]) keeps the edge Neovim anchored them by.
//! Drawing, the cards, the cursor, mouse clicks and scrolling all go through
//! [`GridBox`] to agree on where a grid's cells are.

use gpui::{Bounds, Pixels, Point, Window, point, px, size};
use nvim_ui::redraw::GridId;
use nvim_ui::ui::{GLOBAL_GRID, Placement, UiState};

use super::Metrics;
use super::floats::PAD;
use super::strips::Strips;

/// The font metrics for the editor and for hover floats at each scale in use.
#[derive(Clone, Copy)]
pub struct Fonts<'a> {
    pub main: &'a Metrics,
    pub hover: &'a [(f32, Metrics)],
}

impl<'a> Fonts<'a> {
    /// Metrics for a grid drawn at `scale` (`None`: the editor's).
    pub fn for_scale(&self, scale: Option<f32>) -> &'a Metrics {
        scale
            .and_then(|s| self.hover.iter().find(|(k, _)| *k == s))
            .map_or(self.main, |(_, m)| m)
    }
}

/// Font metrics for hover floats at each scale `ui` uses, reusing `cache`
/// where the main font hasn't changed.
pub fn hover_metrics(
    ui: &UiState,
    main: &Metrics,
    cache: &mut Vec<(f32, Metrics)>,
    window: &Window,
) {
    let mut scales: Vec<f32> = ui.hover_wins.values().copied().collect();
    scales.sort_by(f32::total_cmp);
    scales.dedup();
    cache.retain(|(scale, m)| {
        scales.contains(scale) && m.settings.families == main.settings.families && {
            let want = scaled_size(main, *scale);
            m.settings.size == want && m.linespace == scaled_linespace(main, *scale)
        }
    });
    for scale in scales {
        if !cache.iter().any(|(s, _)| *s == scale) {
            let mut settings = main.settings.clone();
            settings.size = scaled_size(main, scale);
            let m = Metrics::new(
                settings,
                scaled_linespace(main, scale),
                window.text_system(),
            );
            log::debug!(
                "hover font at {} ({}x{} cells)",
                m.settings.size,
                m.cell_width,
                m.cell_height
            );
            cache.push((scale, m));
        }
    }
}

fn scaled_size(main: &Metrics, scale: f32) -> Pixels {
    // Half points, so zooming moves the hover font along with the editor's.
    px((main.settings.size.as_f32() * scale * 2.).round() / 2.).max(px(6.))
}

fn scaled_linespace(main: &Metrics, scale: f32) -> i64 {
    (main.linespace as f32 * scale).round() as i64
}

/// Where a grid is drawn this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridBox {
    pub grid: GridId,
    /// Top-left of cell (0, 0), relative to the editor's origin.
    pub origin: Point<Pixels>,
    pub cell_width: Pixels,
    pub cell_height: Pixels,
    pub cols: usize,
    pub rows: usize,
    /// The hover font scale, for a hover float.
    pub scale: Option<f32>,
    /// The card around a hover float's cells (its text plus the card's
    /// padding), which clicks on the padding also hit.
    pub panel: Option<Bounds<Pixels>>,
    /// For the global grid: the tab strips its rows make room for (see
    /// [`Strips`]); each row is drawn lower by the strips above it.
    pub strips: Option<Strips>,
    /// A float whose cells blend with what's under it (see
    /// [`super::blend`]).
    pub blended: bool,
}

impl GridBox {
    /// The pixel position of a (possibly fractional) cell.
    pub fn at(&self, row: f32, col: f32) -> Point<Pixels> {
        let shift = self.strips.map_or(px(0.), |s| s.shift(row.floor() as f64));
        self.origin + point(self.cell_width * col, self.cell_height * row + shift)
    }

    /// What a click or scroll here hits: the cells, or the panel around them.
    pub fn hit_bounds(&self) -> Bounds<Pixels> {
        self.panel
            .unwrap_or_else(|| Bounds::new(self.origin, self.cells_size()))
    }

    pub fn cells_size(&self) -> gpui::Size<Pixels> {
        let strips = self.strips.map_or(px(0.), |s| s.total());
        size(
            self.cell_width * self.cols as f32,
            self.cell_height * self.rows as f32 + strips,
        )
    }

    /// The cell of this grid under `pos`, which may be outside it.
    pub fn cell_at(&self, pos: Point<Pixels>) -> (i64, i64) {
        let d = pos - self.origin;
        let row = match self.strips {
            Some(s) => s.row_at(d.y, self.cell_height),
            None => d.y / self.cell_height,
        };
        (row.floor() as i64, (d.x / self.cell_width).floor() as i64)
    }

    /// Like [`Self::cell_at`], kept inside the grid (clicks on a hover
    /// panel's padding land on its nearest cell).
    pub fn clamped_cell_at(&self, pos: Point<Pixels>) -> (u64, u64) {
        let (r, c) = self.cell_at(pos);
        (
            r.clamp(0, self.rows.saturating_sub(1) as i64) as u64,
            c.clamp(0, self.cols.saturating_sub(1) as i64) as u64,
        )
    }
}

/// Every grid's box, bottom to top, as [`UiState::draw_order`] has them.
///
/// `offset` is where the grid area starts (below the tabline) and `area` its
/// size; hover panels are kept inside it. Windows move down to make room
/// for `strips`, and floats with the window they're placed relative to.
pub fn grid_boxes(
    ui: &UiState,
    fonts: &Fonts,
    offset: Point<Pixels>,
    area: gpui::Size<Pixels>,
    strips: &Strips,
) -> Vec<GridBox> {
    let main = fonts.main;
    ui.draw_order()
        .into_iter()
        .map(|(grid_id, (row, col))| {
            let grid = &ui.grids[&grid_id];
            let (cols, rows) = (grid.width, grid.height);
            let mut at = offset + main.cell_origin(row, col);
            let global = grid_id == GLOBAL_GRID;
            if !global {
                at.y += strips.grid_shift(ui, grid_id);
                // Editor-relative floats stay on screen.
                if matches!(
                    ui.placements.get(&grid_id),
                    Some(Placement::Float { anchor_grid, .. }) if *anchor_grid == GLOBAL_GRID
                ) {
                    let bottom = offset.y + area.height - main.cell_height * rows as f32;
                    at.y = at.y.min(bottom).max(offset.y);
                }
            }
            let scale = (grid_id != GLOBAL_GRID)
                .then(|| ui.hover_scale(grid_id))
                .flatten();
            let m = fonts.for_scale(scale);
            let plain = GridBox {
                grid: grid_id,
                origin: at,
                cell_width: main.cell_width,
                cell_height: main.cell_height,
                cols,
                rows,
                scale: None,
                panel: None,
                strips: global.then_some(*strips),
                blended: super::blend::blends(ui, grid_id, grid),
            };
            if scale.is_none() || std::ptr::eq(m, main) {
                return plain;
            }
            let content = size(m.cell_width * cols as f32, m.cell_height * rows as f32);
            let panel_size = size(content.width + PAD * 2., content.height + PAD * 2.);
            // Keep the edge Neovim anchored it by: a hover above the cursor
            // stays just above it, one below just below.
            let (anchor_bottom, anchor_right) = match ui.placements.get(&grid_id) {
                Some(Placement::Float {
                    anchor_bottom,
                    anchor_right,
                    ..
                }) => (*anchor_bottom, *anchor_right),
                _ => (false, false),
            };
            let full = size(
                main.cell_width * cols as f32,
                main.cell_height * rows as f32,
            );
            let mut x = if anchor_right {
                at.x + full.width - panel_size.width
            } else {
                at.x
            };
            let mut y = if anchor_bottom {
                at.y + full.height - panel_size.height
            } else {
                at.y
            };
            // Inside the grid area, as Neovim keeps floats on screen.
            let right = offset.x + area.width;
            let bottom = offset.y + area.height;
            x = x.min(right - panel_size.width).max(offset.x);
            y = y.min(bottom - panel_size.height).max(offset.y);
            let panel = Bounds::new(point(x, y), panel_size);
            GridBox {
                origin: panel.origin + point(PAD, PAD),
                cell_width: m.cell_width,
                cell_height: m.cell_height,
                scale,
                panel: Some(panel),
                ..plain
            }
        })
        .collect()
}

/// The topmost grid box under `pos`.
pub fn box_at(boxes: &[GridBox], pos: Point<Pixels>) -> Option<&GridBox> {
    boxes.iter().rev().find(|b| b.hit_bounds().contains(&pos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::FontSettings;
    use nvim_ui::redraw::{Handle, RedrawEvent};

    fn metrics(cw: f32, ch: f32, size: f32) -> Metrics {
        Metrics {
            settings: FontSettings {
                families: vec!["Mono".into()],
                size: px(size),
                bold: false,
                italic: false,
            },
            linespace: 0,
            font: gpui::font("Mono"),
            icon_font: None,
            cell_width: px(cw),
            cell_height: px(ch),
        }
    }

    /// An 80x24 editor with a `w`x`h` float for window 1000 at (row, col),
    /// anchored by `anchor`.
    fn ui_with_float(anchor: &str, row: f64, col: f64, w: u64, h: u64) -> UiState {
        let mut ui = UiState::new();
        let events = [
            RedrawEvent::GridResize {
                grid: 1,
                width: 80,
                height: 24,
            },
            RedrawEvent::GridResize {
                grid: 4,
                width: w,
                height: h,
            },
        ];
        for e in events {
            ui.apply(e);
        }
        ui.placements.insert(
            4,
            Placement::Float {
                win: Handle(1000),
                row,
                col,
                zindex: 50,
                compindex: 0,
                anchor_bottom: anchor.starts_with('S'),
                anchor_right: anchor.ends_with('E'),
                anchor_grid: 1,
            },
        );
        ui
    }

    fn boxes(ui: &UiState) -> Vec<GridBox> {
        let main = metrics(10., 20., 16.);
        let hover = [(0.75, metrics(8., 15., 12.))];
        let fonts = Fonts {
            main: &main,
            hover: &hover,
        };
        // A 30px tabline above an 80x24 cell area.
        grid_boxes(
            ui,
            &fonts,
            point(px(0.), px(30.)),
            size(px(800.), px(480.)),
            &Strips::none(),
        )
    }

    #[test]
    fn plain_floats_sit_on_the_cell_grid() {
        let ui = ui_with_float("NW", 5., 10., 20, 4);
        let b = boxes(&ui);
        assert_eq!(b.len(), 2);
        assert_eq!(b[1].origin, point(px(100.), px(130.)));
        assert_eq!((b[1].cell_width, b[1].cell_height), (px(10.), px(20.)));
        assert!(b[1].panel.is_none());
    }

    #[test]
    fn hover_below_the_cursor_keeps_its_top_left() {
        let mut ui = ui_with_float("NW", 5., 10., 20, 4);
        ui.hover_wins.insert(Handle(1000), 0.75);
        let b = boxes(&ui)[1];
        let panel = b.panel.unwrap();
        assert_eq!(panel.origin, point(px(100.), px(130.)));
        assert_eq!(
            panel.size,
            size(px(8. * 20.) + PAD * 2., px(15. * 4.) + PAD * 2.)
        );
        assert_eq!(b.origin, panel.origin + point(PAD, PAD));
        assert_eq!(b.scale, Some(0.75));
    }

    #[test]
    fn hover_above_the_cursor_keeps_its_bottom_edge() {
        // Rows 10..14, just above a cursor on row 14.
        let mut ui = ui_with_float("SW", 10., 0., 30, 4);
        ui.hover_wins.insert(Handle(1000), 0.75);
        let panel = boxes(&ui)[1].panel.unwrap();
        assert_eq!(panel.bottom(), px(30. + 14. * 20.));
        assert_eq!(panel.left(), px(0.));
    }

    #[test]
    fn hover_anchored_right_keeps_its_right_edge() {
        let mut ui = ui_with_float("NE", 2., 50., 30, 3);
        ui.hover_wins.insert(Handle(1000), 0.75);
        let panel = boxes(&ui)[1].panel.unwrap();
        assert_eq!(panel.right(), px(800.));
        assert_eq!(panel.top(), px(30. + 2. * 20.));
    }

    #[test]
    fn hover_panels_stay_inside_the_grid_area() {
        // One row tall at the very bottom: the padding would spill out.
        let mut ui = ui_with_float("NW", 23., 0., 10, 1);
        ui.hover_wins.insert(Handle(1000), 0.75);
        let panel = boxes(&ui)[1].panel.unwrap();
        assert_eq!(panel.bottom(), px(30. + 480.));
    }

    #[test]
    fn unknown_scale_falls_back_to_the_editor_font() {
        let mut ui = ui_with_float("NW", 5., 10., 20, 4);
        ui.hover_wins.insert(Handle(1000), 0.6);
        let b = boxes(&ui)[1];
        assert!(b.panel.is_none());
        assert_eq!(b.cell_width, px(10.));
    }

    #[test]
    fn clicks_find_the_topmost_grid_and_cell() {
        let mut ui = ui_with_float("NW", 5., 10., 20, 4);
        ui.hover_wins.insert(Handle(1000), 0.75);
        let b = boxes(&ui);
        let hover = b[1];
        // The third cell of the second row, in the hover's small cells.
        let pos = hover.origin + point(px(8. * 2. + 1.), px(15. + 1.));
        let hit = box_at(&b, pos).unwrap();
        assert_eq!(hit.grid, 4);
        assert_eq!(hit.clamped_cell_at(pos), (1, 2));
        // The padding counts as the hover, on its nearest cell.
        let corner = hover.panel.unwrap().origin + point(px(1.), px(1.));
        assert_eq!(box_at(&b, corner).unwrap().grid, 4);
        assert_eq!(hover.clamped_cell_at(corner), (0, 0));
        // Below the panel (it's shorter than its four editor rows) is the
        // editor again.
        let below = point(px(110.), hover.panel.unwrap().bottom() + px(2.));
        assert_eq!(box_at(&b, below).unwrap().grid, 1);
    }

    #[test]
    fn a_hover_card_wraps_its_small_cells() {
        // Above the cursor: the card's bottom edge stays where Neovim put
        // the float's, and the card is exactly the text plus its padding.
        let mut ui = ui_with_float("SW", 10., 0., 30, 4);
        ui.hover_wins.insert(Handle(1000), 0.75);
        let b = boxes(&ui);
        let list = super::super::floats::floats(&ui, &b);
        let frames = super::super::floats::plan(&list, size(px(10.), px(20.)), None);
        assert_eq!(frames.cards.len(), 1);
        assert_eq!(Some(frames.cards[0].bounds), b[1].panel);
        assert_eq!(frames.cards[0].bounds.bottom(), px(30. + 14. * 20.));
    }
}
