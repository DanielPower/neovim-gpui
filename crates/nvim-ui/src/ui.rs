//! The UI state Neovim describes through redraw events.
//!
//! [`UiState::apply`] folds [`RedrawEvent`]s into grids, highlights, window
//! placements and cursor state. It knows nothing about pixels or fonts; a
//! frontend reads it after each `flush` and draws it however it likes.

use std::collections::HashMap;

use rmpv::Value;

use crate::redraw::{CursorShape, GridId, Handle, HlAttrs, HlId, ModeInfo, RedrawEvent};

/// The global grid. With `ext_multigrid` it holds what isn't part of a window:
/// statuslines, window separators, and the tabline when Neovim draws it.
pub const GLOBAL_GRID: GridId = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// One grapheme cluster. Empty for the right half of a double-width character.
    pub text: String,
    pub hl: HlId,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            text: " ".into(),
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
}

impl Grid {
    fn new(width: usize, height: usize) -> Self {
        Grid {
            width,
            height,
            cells: vec![Cell::default(); width * height],
        }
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
        }
        *self = next;
    }

    fn clear(&mut self) {
        self.cells.fill(Cell::default());
    }

    fn put_line(&mut self, row: usize, col_start: usize, cells: &[crate::redraw::GridLineCell]) {
        if row >= self.height {
            return;
        }
        let mut col = col_start;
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
    },
    /// The message area (`msg_set_pos`), spanning the full width from `row`.
    Messages { row: u64, zindex: u64 },
}

impl Placement {
    pub fn zindex(&self) -> u64 {
        match self {
            Placement::Window { .. } => 0,
            Placement::Float { zindex, .. } | Placement::Messages { zindex, .. } => *zindex,
        }
    }

    pub fn origin(&self) -> (f64, f64) {
        match *self {
            Placement::Window { row, col, .. } => (row as f64, col as f64),
            Placement::Float { row, col, .. } => (row, col),
            Placement::Messages { row, .. } => (row as f64, 0.0),
        }
    }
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
    fn default() -> Self {
        DefaultColors {
            fg: 0xffffff,
            bg: 0x000000,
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

#[derive(Debug, Default)]
pub struct UiState {
    pub grids: HashMap<GridId, Grid>,
    pub placements: HashMap<GridId, Placement>,
    pub highlights: HashMap<HlId, HlAttrs>,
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
}

impl UiState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply one event. Returns true for `flush`, when the state is consistent and
    /// should be drawn.
    pub fn apply(&mut self, event: RedrawEvent) -> bool {
        use RedrawEvent as E;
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
            }
            E::GridClear { grid } => {
                if let Some(g) = self.grids.get_mut(&grid) {
                    g.clear();
                }
            }
            E::GridDestroy { grid } => {
                self.grids.remove(&grid);
                self.placements.remove(&grid);
            }
            E::GridLine {
                grid,
                row,
                col_start,
                cells,
                ..
            } => {
                if let Some(g) = self.grids.get_mut(&grid) {
                    g.put_line(row as usize, col_start as usize, &cells);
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
                self.highlights.insert(id, attrs);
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
                anchor_row,
                anchor_col,
                zindex,
                screen_pos,
                ..
            } => {
                let (row, col) = match screen_pos {
                    Some((row, col)) => (row as f64, col as f64),
                    None => self.float_origin(grid, &anchor, anchor_grid, anchor_row, anchor_col),
                };
                self.placements.insert(
                    grid,
                    Placement::Float {
                        win,
                        row,
                        col,
                        zindex: zindex.unwrap_or(50),
                    },
                );
            }
            E::WinHide { grid } | E::WinClose { grid } | E::WinExternalPos { grid, .. } => {
                self.placements.remove(&grid);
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
                self.options.insert(name, value);
            }
            E::Flush => return true,
            _ => {}
        }
        false
    }

    /// Top-left of a float in global-grid cells, from its anchor (Neovim < 0.11).
    fn float_origin(
        &self,
        grid: GridId,
        anchor: &str,
        anchor_grid: GridId,
        anchor_row: f64,
        anchor_col: f64,
    ) -> (f64, f64) {
        let (base_row, base_col) = self
            .placements
            .get(&anchor_grid)
            .map(Placement::origin)
            .unwrap_or((0.0, 0.0));
        let (w, h) = self
            .grids
            .get(&grid)
            .map(|g| (g.width as f64, g.height as f64))
            .unwrap_or_default();
        let mut row = base_row + anchor_row;
        let mut col = base_col + anchor_col;
        if anchor.starts_with('S') {
            row -= h;
        }
        if anchor.ends_with('E') {
            col -= w;
        }
        (row.max(0.0), col.max(0.0))
    }

    /// The topmost grid at a position given in global-grid cells, with the cell
    /// relative to that grid. Falls back to the global grid.
    pub fn grid_at(&self, row: f64, col: f64) -> Option<(GridId, u64, u64)> {
        for (grid_id, (r0, c0)) in self.draw_order().into_iter().rev() {
            let grid = &self.grids[&grid_id];
            let (r, c) = (row - r0, col - c0);
            if r >= 0.0 && c >= 0.0 && r < grid.height as f64 && c < grid.width as f64 {
                return Some((grid_id, r as u64, c as u64));
            }
        }
        None
    }

    /// Where a grid's top-left corner is, in global-grid cells.
    pub fn grid_origin(&self, grid: GridId) -> Option<(f64, f64)> {
        if grid == GLOBAL_GRID {
            return Some((0.0, 0.0));
        }
        self.placements.get(&grid).map(Placement::origin)
    }

    /// Grids to draw, bottom to top: the global grid, windows, then floats and the
    /// message area by z-index.
    pub fn draw_order(&self) -> Vec<(GridId, (f64, f64))> {
        let mut order: Vec<(GridId, u64, (f64, f64))> = self
            .placements
            .iter()
            .filter(|(grid, _)| self.grids.contains_key(grid))
            .map(|(grid, p)| (*grid, p.zindex(), p.origin()))
            .collect();
        // Stable within a z-index so frames don't flicker between equal floats.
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
        let (row, col) = if cursor.grid == GLOBAL_GRID {
            (0.0, 0.0)
        } else {
            self.placements.get(&cursor.grid)?.origin()
        };
        Some((row + cursor.row as f64, col + cursor.col as f64))
    }

    pub fn option_str(&self, name: &str) -> Option<&str> {
        self.options.get(name).and_then(Value::as_str)
    }

    pub fn option_i64(&self, name: &str) -> Option<i64> {
        self.options.get(name).and_then(Value::as_i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redraw::GridLineCell;

    fn line(grid: GridId, row: u64, col: u64, text: &str) -> RedrawEvent {
        RedrawEvent::GridLine {
            grid,
            row,
            col_start: col,
            cells: text
                .chars()
                .map(|c| GridLineCell {
                    text: c.to_string(),
                    hl_id: 0,
                    repeat: 1,
                })
                .collect(),
            wrap: false,
        }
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
            info: vec![],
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
    fn floats_resolve_anchor_when_screen_pos_missing() {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 80,
            height: 20,
        });
        ui.apply(RedrawEvent::GridResize {
            grid: 4,
            width: 10,
            height: 3,
        });
        ui.apply(RedrawEvent::WinPos {
            grid: 2,
            win: Handle(1000),
            start_row: 1,
            start_col: 5,
            width: 80,
            height: 20,
        });
        ui.apply(RedrawEvent::WinFloatPos {
            grid: 4,
            win: Handle(1001),
            anchor: "SE".into(),
            anchor_grid: 2,
            anchor_row: 10.0,
            anchor_col: 30.0,
            mouse_enabled: true,
            zindex: Some(50),
            screen_pos: None,
        });
        assert_eq!(ui.placements[&4].origin(), (8.0, 25.0));
        let order: Vec<_> = ui.draw_order().into_iter().map(|(g, _)| g).collect();
        assert_eq!(order, [2, 4]);
    }

    #[test]
    fn grid_at_finds_the_topmost_grid() {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::GridResize {
            grid: 1,
            width: 80,
            height: 24,
        });
        ui.apply(RedrawEvent::GridResize {
            grid: 2,
            width: 80,
            height: 22,
        });
        ui.apply(RedrawEvent::GridResize {
            grid: 4,
            width: 10,
            height: 3,
        });
        ui.apply(RedrawEvent::WinPos {
            grid: 2,
            win: Handle(1000),
            start_row: 0,
            start_col: 0,
            width: 80,
            height: 22,
        });
        ui.apply(RedrawEvent::WinFloatPos {
            grid: 4,
            win: Handle(1001),
            anchor: "NW".into(),
            anchor_grid: 1,
            anchor_row: 5.0,
            anchor_col: 20.0,
            mouse_enabled: true,
            zindex: Some(50),
            screen_pos: Some((5, 20)),
        });
        assert_eq!(ui.grid_at(6.5, 21.2), Some((4, 1, 1)));
        assert_eq!(ui.grid_at(3.0, 4.0), Some((2, 3, 4)));
        // The statusline row belongs to the global grid.
        assert_eq!(ui.grid_at(22.0, 4.0), Some((1, 22, 4)));
        assert_eq!(ui.grid_at(30.0, 4.0), None);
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
}
