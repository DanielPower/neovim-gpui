//! The parts of Neovim's UI that we draw ourselves instead of Neovim drawing
//! them into a grid: the tabline (`ext_tabline`), command line (`ext_cmdline`),
//! completion menu (`ext_popupmenu`) and messages (`ext_messages`).
//!
//! They're laid out in cells so their text lines up with the editor's, but they
//! float freely over the grids as rounded panels, and take their colors from
//! Neovim's own highlight groups (`Pmenu`, `NormalFloat`, `TabLineSel`, ...),
//! so colorschemes style them.

use gpui::{Bounds, Pixels, Point, point, px, size};
use nvim_ui::redraw::{HlId, StyledChunk, styled_plain};
use nvim_ui::ui::{Cell, PopupmenuAnchor, UiState};

use super::{Builder, Item, TabHit, color, is_wide_char};

/// Space between a panel's border and its text.
const PAD_X: Pixels = px(8.);
const PAD_Y: Pixels = px(4.);
/// Gap between stacked panels and the window edges.
const MARGIN: Pixels = px(8.);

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

/// Height of the status row under the grids, which holds the mode, pending
/// keys, search count and ruler. Neovim's own command line row does that job
/// when `ext_messages` is off.
pub fn status_row_height(ui: &UiState, cell_height: Pixels) -> Pixels {
    if ui.ext_messages_disabled {
        px(0.)
    } else {
        cell_height
    }
}

pub fn tabline_height(ui: &UiState, cell_height: Pixels) -> Pixels {
    if tabline_visible(ui) {
        cell_height + PAD_Y * 2.
    } else {
        px(0.)
    }
}

/// Names for tabs: the file name, with its parent folder added where two tabs
/// would otherwise look the same.
fn tab_names<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<String> {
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
/// newlines). Highlight 0 ("no highlight") becomes `base`.
///
/// If `mark` is a byte offset into the text, returns the cell it lands on, for
/// placing a cursor.
fn layout_cells(
    chunks: &[StyledChunk],
    base: HlId,
    width: usize,
    mark: Option<usize>,
) -> (Vec<Vec<Cell>>, Option<(usize, usize)>) {
    let width = width.max(2);
    let mut rows: Vec<Vec<Cell>> = vec![Vec::new()];
    let mut byte = 0;
    let mut marked = None;
    for chunk in chunks {
        let hl = if chunk.hl == 0 { base } else { chunk.hl };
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
                    row.last_mut().unwrap().text.push(c);
                }
                c => {
                    let cells = if is_wide_char(c) { 2 } else { 1 };
                    if row.len() + cells > width {
                        rows.push(Vec::new());
                    }
                    let row = rows.last_mut().unwrap();
                    row.push(Cell {
                        text: c.to_string(),
                        hl,
                    });
                    if cells == 2 {
                        row.push(Cell {
                            text: String::new(),
                            hl,
                        });
                    }
                }
            }
            if rows.last().unwrap().len() >= width {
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

fn row_width(row: &[Cell]) -> usize {
    row.len()
}

fn pad_rows(rows: &mut [Vec<Cell>], width: usize, hl: HlId) {
    for row in rows {
        while row.len() < width {
            row.push(Cell {
                text: " ".into(),
                hl,
            });
        }
    }
}

impl Builder<'_> {
    fn hl(&self, group: &str) -> HlId {
        self.ui.group_hl(group)
    }

    /// The first of `groups` Neovim told us about, else the last one's id (0).
    fn hl_any(&self, groups: &[&str]) -> HlId {
        groups
            .iter()
            .map(|g| self.hl(g))
            .find(|&id| id != 0)
            .unwrap_or(0)
    }

    /// Size of a panel holding `cols` x `rows` cells.
    fn panel_size(&self, cols: usize, rows: usize) -> gpui::Size<Pixels> {
        size(
            self.m.cell_width * cols as f32 + PAD_X * 2.,
            self.m.cell_height * rows as f32 + PAD_Y * 2.,
        )
    }

    /// A rounded panel at `origin` filled with rows of cells. Returns the
    /// top-left of the text area.
    fn panel(
        &mut self,
        origin: Point<Pixels>,
        rows: &[Vec<Cell>],
        cols: usize,
        base: HlId,
        border: Option<HlId>,
    ) -> Point<Pixels> {
        let bg = color(self.ui.colors(base).bg);
        let border = match border {
            Some(hl) => color(self.ui.colors(hl).fg),
            None => bg,
        };
        let bounds = Bounds::new(origin, self.panel_size(cols, rows.len()));
        self.frame.items.push(Item::Panel {
            bounds,
            background: bg,
            border,
        });
        let text_origin = origin + point(PAD_X, PAD_Y);
        for (r, row) in rows.iter().enumerate() {
            self.row_backgrounds(
                row,
                text_origin + point(px(0.), self.m.cell_height * r as f32),
            );
        }
        for (r, row) in rows.iter().enumerate() {
            self.row_text(
                row,
                text_origin + point(px(0.), self.m.cell_height * r as f32),
            );
        }
        text_origin
    }

    /// Bottom edge of the grid area.
    fn area_bottom(&self) -> Pixels {
        self.offset.y + self.m.cell_height * self.rows as f32
    }

    fn area_right(&self) -> Pixels {
        self.m.cell_width * self.cols as f32
    }

    /// The tabline: a tab per tabpage with its number and file name, a dot
    /// for unsaved changes that turns into a close button on hover (the
    /// current tab always shows it), and a button for a new tab. When the
    /// tabs don't fit, the strip slides to keep the current tab in view.
    pub(super) fn tabline(&mut self, height: Pixels, hover: Option<Point<Pixels>>) {
        let Some(tabline) = &self.ui.tabline else {
            return;
        };
        let fill = self.hl("TabLineFill");
        let normal = self.hl("TabLine");
        let selected = self.hl("TabLineSel");
        let width = self.area_right().max(self.full_width).max(px(1.));
        let bar = Bounds::new(point(px(0.), px(0.)), size(width, height));
        self.frame.rect(bar, color(self.ui.colors(fill).bg));

        let names = tab_names(tabline.tabs.iter().map(|t| t.name.as_str()));
        let cw = self.m.cell_width;
        // Each tab: " 1 name", then a slot for the dot or close button.
        let labels: Vec<String> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let label = format!(" {} {name}", i + 1);
                label.chars().take(30).collect()
            })
            .collect();
        let widths: Vec<Pixels> = labels
            .iter()
            .map(|l| cw * (l.chars().count() + 4) as f32)
            .collect();
        let new_w = cw * 3.;
        let total: Pixels = widths.iter().fold(px(0.), |a, w| a + *w + px(1.));
        let room = (width - new_w).max(px(0.));
        let current = tabline
            .tabs
            .iter()
            .position(|t| t.tab == tabline.current_tab)
            .unwrap_or(0);
        let current_end = widths[..=current.min(widths.len().saturating_sub(1))]
            .iter()
            .fold(px(0.), |a, w| a + *w + px(1.));
        let shift = if total > room {
            (current_end - room).max(px(0.))
        } else {
            px(0.)
        };

        let outer = std::mem::take(&mut self.frame.items);
        let mut x = -shift;
        for (i, tab) in tabline.tabs.iter().enumerate() {
            let is_current = tab.tab == tabline.current_tab;
            let hl = if is_current { selected } else { normal };
            let bounds = Bounds::new(point(x, px(0.)), size(widths[i], height));
            let hovered = hover.is_some_and(|p| bounds.contains(&p) && p.x < room);
            let modified = self.ui.modified_tabs.contains(&tab.tab.0);
            let close = point(x + widths[i] - cw * 3.5, px(0.));
            let close_bounds = Bounds::new(close, size(cw * 2., height));
            let slot = if hovered || (is_current && !modified) {
                "\u{00d7}"
            } else if modified {
                "\u{25cf}"
            } else {
                " "
            };
            let row: Vec<Cell> = labels[i]
                .chars()
                .chain([' '])
                .chain(slot.chars())
                .chain([' ', ' '])
                .map(|c| Cell {
                    text: c.to_string(),
                    hl,
                })
                .collect();
            self.frame.rect(bounds, color(self.ui.colors(hl).bg));
            self.row_text(&row, point(x, PAD_Y));
            // A faint divider, since many colorschemes give tabs and the bar
            // the same background.
            let mut divider = color(self.ui.colors(normal).fg);
            divider.a *= 0.2;
            self.frame.rect(
                Bounds::new(
                    point(x + widths[i], PAD_Y),
                    size(px(1.), height - PAD_Y * 2.),
                ),
                divider,
            );
            if x < room {
                let visible = |b: Bounds<Pixels>| {
                    let right = (b.origin.x + b.size.width).min(room);
                    let left = b.origin.x.max(px(0.));
                    Bounds::new(
                        point(left, px(0.)),
                        size((right - left).max(px(0.)), height),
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
            x += widths[i] + px(1.);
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
        let row: Vec<Cell> = " + "
            .chars()
            .map(|c| Cell {
                text: c.to_string(),
                hl: normal,
            })
            .collect();
        if hover.is_some_and(|p| new_bounds.contains(&p)) {
            self.frame
                .rect(new_bounds, color(self.ui.colors(normal).bg));
        }
        self.row_text(&row, point(new_x, PAD_Y));
        self.frame.tab_hits.push((new_bounds, TabHit::New));
    }

    /// The command line, as a panel near the top of the window. Returns where
    /// its text starts and the column its cursor is at, for anchoring the
    /// completion menu.
    pub(super) fn cmdline(&mut self) -> Option<(Point<Pixels>, usize)> {
        let cmdline = self.ui.active_cmdline()?.clone();
        let base = self.hl_any(&["NormalFloat", "Pmenu"]);

        // firstc/prompt and indent come first; the cursor position is a byte
        // offset into the content, so shift it past them.
        let mut chunks: Vec<StyledChunk> = Vec::new();
        let prefix = format!(
            "{}{}{}",
            cmdline.firstc,
            cmdline.prompt,
            " ".repeat(cmdline.indent)
        );
        chunks.push(StyledChunk {
            hl: 0,
            text: prefix.clone(),
        });
        let mut content = cmdline.content.clone();
        if let Some((c, shift)) = &cmdline.special {
            insert_special(&mut content, cmdline.pos, c, *shift);
        }
        chunks.extend(content);
        let cursor_byte = prefix.len() + cmdline.pos;

        let max_cols = self.cols.saturating_sub(4).max(10);
        // A confirm question goes with its answer, above the prompt.
        let confirm = self.ui.messages.iter().filter(|m| m.is_confirm());
        let block: Vec<Vec<Cell>> = confirm
            .map(|m| &m.content)
            .chain(&self.ui.cmdline_block)
            .flat_map(|line| layout_cells(line, base, max_cols, None).0)
            .collect();
        let (lines, cursor) = layout_cells(&chunks, base, max_cols, Some(cursor_byte));
        let content_cols = block
            .iter()
            .chain(&lines)
            .map(|r| row_width(r))
            .max()
            .unwrap_or(0)
            + 1;
        let cols = content_cols.max(60.min(max_cols)).min(max_cols);
        let mut rows: Vec<Vec<Cell>> = block.into_iter().chain(lines).collect();
        pad_rows(&mut rows, cols, base);

        let size = self.panel_size(cols, rows.len());
        let x = ((self.area_right() - size.width) / 2.).max(MARGIN);
        let y = self.offset.y + (self.m.cell_height * (self.rows as f32 * 0.2).floor()).max(MARGIN);
        let border = self.hl_any(&["FloatBorder", "NormalFloat"]);
        let text_origin = self.panel(point(x, y), &rows, cols, base, Some(border));

        // A thin bar cursor, like in insert mode.
        let block_rows = rows.len() - layout_cells(&chunks, base, max_cols, None).0.len();
        let (cr, cc) = cursor.unwrap_or((0, 0));
        let cursor_origin = text_origin
            + point(
                self.m.cell_width * cc as f32,
                self.m.cell_height * (block_rows + cr) as f32,
            );
        let bar = Bounds::new(cursor_origin, gpui::size(px(2.), self.m.cell_height));
        self.frame.rect(bar, color(self.ui.colors(base).fg));
        self.frame.ime_cursor = Some(Bounds::new(
            cursor_origin,
            gpui::size(self.m.cell_width, self.m.cell_height),
        ));
        Some((
            text_origin + point(px(0.), self.m.cell_height * rows.len() as f32 + PAD_Y),
            prefix.chars().count(),
        ))
    }

    /// The completion menu, below its anchor (or above, if there's no room).
    pub(super) fn popupmenu(&mut self, cmdline: Option<(Point<Pixels>, usize)>) {
        let Some(pum) = &self.ui.popupmenu else {
            return;
        };
        if pum.items.is_empty() {
            return;
        }
        let normal = self.hl("Pmenu");
        let sel = self.hl_any(&["PmenuSel", "Pmenu"]);
        let kind_n = self.hl_any(&["PmenuKind", "Pmenu"]);
        let kind_s = self.hl_any(&["PmenuKindSel", "PmenuSel", "Pmenu"]);
        let extra_n = self.hl_any(&["PmenuExtra", "Pmenu"]);
        let extra_s = self.hl_any(&["PmenuExtraSel", "PmenuSel", "Pmenu"]);
        let sbar = self.hl_any(&["PmenuSbar", "Pmenu"]);
        let thumb = self.hl_any(&["PmenuThumb", "PmenuSel"]);

        let clip = |s: &str, n: usize| -> String { s.chars().take(n).collect() };
        let w_word = pum
            .items
            .iter()
            .map(|i| i.word.chars().count())
            .max()
            .unwrap_or(0)
            .min(40);
        let w_kind = pum
            .items
            .iter()
            .map(|i| i.kind.chars().count())
            .max()
            .unwrap_or(0)
            .min(16);
        let w_menu = pum
            .items
            .iter()
            .map(|i| i.menu.chars().count())
            .max()
            .unwrap_or(0)
            .min(30);

        // Rows available below and above the anchor.
        let cell_h = self.m.cell_height;
        let (anchor, anchor_h) = match (pum.anchor, cmdline) {
            (PopupmenuAnchor::Cmdline { col }, Some((origin, prefix_cols))) => {
                let x = origin.x + self.m.cell_width * (prefix_cols + col as usize) as f32;
                (point(x, origin.y - cell_h - PAD_Y), cell_h)
            }
            (PopupmenuAnchor::Grid { grid, row, col }, _) => {
                let Some((r0, c0)) = self.ui.grid_origin(grid) else {
                    return;
                };
                (self.at(r0 + row as f64, c0 + col as f64), cell_h)
            }
            _ => return,
        };
        let below = ((self.area_bottom() - (anchor.y + anchor_h)) / cell_h).floor() as usize;
        let above = ((anchor.y - self.offset.y) / cell_h).floor() as usize;
        let limit = match self.ui.option_i64("pumheight") {
            Some(h) if h > 0 => h as usize,
            _ => 15,
        };
        let space = below.max(above).saturating_sub(1);
        let visible = pum.items.len().min(limit).min(space.max(1));
        let place_below = below.saturating_sub(1) >= visible || below >= above;

        // Scroll so the selection stays in view.
        let first = match pum.selected {
            Some(s) if s >= visible => s + 1 - visible,
            _ => 0,
        };
        let scrollbar = pum.items.len() > visible;
        let mut rows = Vec::with_capacity(visible);
        for (i, item) in pum.items.iter().enumerate().skip(first).take(visible) {
            let selected = pum.selected == Some(i);
            let (h, hk, he) = if selected {
                (sel, kind_s, extra_s)
            } else {
                (normal, kind_n, extra_n)
            };
            let mut row: Vec<Cell> = Vec::new();
            let mut push = |text: String, width: usize, hl: HlId| {
                let mut n = 0;
                for c in text.chars() {
                    row.push(Cell {
                        text: c.to_string(),
                        hl,
                    });
                    n += 1;
                }
                for _ in n..width {
                    row.push(Cell {
                        text: " ".into(),
                        hl,
                    });
                }
            };
            push(clip(&item.word, w_word), w_word, h);
            if w_kind > 0 {
                push(format!(" {}", clip(&item.kind, w_kind)), w_kind + 1, hk);
            }
            if w_menu > 0 {
                push(format!(" {}", clip(&item.menu, w_menu)), w_menu + 1, he);
            }
            push(" ".into(), 1, h);
            rows.push(row);
        }
        if scrollbar {
            let total = pum.items.len();
            let thumb_len = (visible * visible).div_ceil(total).max(1);
            let thumb_start = first * visible / total;
            for (r, row) in rows.iter_mut().enumerate() {
                let hl = if (thumb_start..thumb_start + thumb_len).contains(&r) {
                    thumb
                } else {
                    sbar
                };
                row.push(Cell {
                    text: " ".into(),
                    hl,
                });
            }
        }
        let cols = rows.first().map_or(0, |r| r.len());

        let size = self.panel_size(cols, rows.len());
        // Line the item text up with the completed word.
        let mut x = anchor.x - PAD_X;
        x = x.min(self.area_right() - size.width - MARGIN).max(px(0.));
        let y = if place_below {
            anchor.y + anchor_h
        } else {
            anchor.y - size.height
        };
        let border = self.hl_any(&["PmenuBorder", "FloatBorder", "Pmenu"]);
        self.panel(point(x, y), &rows, cols, normal, Some(border));
    }

    /// Messages, stacked in the bottom-right corner, newest at the bottom.
    pub(super) fn messages(&mut self) {
        let ui = self.ui;
        let prompt = ui.return_prompt;
        if ui.messages.is_empty() && !prompt {
            return;
        }
        let base = self.hl_any(&["NormalFloat", "Pmenu"]);
        let muted = self.hl_any(&["NonText", "Comment"]);
        let hint_hl = self.hl_any(&["MoreMsg", "Question"]);
        let max_cols = (self.cols * 3 / 5)
            .clamp(20, 100)
            .min(self.cols.saturating_sub(2).max(2));
        let mut y = self.area_bottom() - self.m.cell_height - MARGIN;
        let in_cmdline = ui.active_cmdline().is_some();
        let hint = || StyledChunk {
            hl: hint_hl,
            text: "Press Enter to continue".into(),
        };

        let shown: Vec<_> = ui
            .messages
            .iter()
            .rev()
            // A confirm question is drawn in the command line panel, and the
            // search count in the status row.
            .filter(|m| !(in_cmdline && m.is_confirm()) && !m.is_search_count())
            .collect();
        if shown.is_empty() {
            // Only the prompt: a small panel of its own.
            let (rows, _) = layout_cells(&[hint()], base, max_cols, None);
            let cols = rows[0].len();
            let size = self.panel_size(cols, 1);
            let x = self.area_right() - size.width - MARGIN;
            let origin = point(x.max(px(0.)), y - size.height);
            let border = self.hl_any(&["Question", "MoreMsg", "FloatBorder"]);
            self.panel(origin, &rows, cols, base, Some(border));
            self.frame
                .message_hits
                .push((Bounds::new(origin, size), None));
            return;
        }
        for (i, message) in shown.into_iter().enumerate() {
            let mut content = message.content.clone();
            if message.count > 1 {
                content.push(StyledChunk {
                    hl: muted,
                    text: format!(" (\u{00d7}{})", message.count),
                });
            }
            let (mut rows, _) = layout_cells(&content, base, max_cols, None);
            // Keep huge outputs (`:ls`, `:set all`) to their last lines, and
            // say how much was left out.
            let max_rows = (self.rows / 2).max(3);
            if rows.len() > max_rows {
                let hidden = rows.len() - max_rows + 1;
                rows.drain(..hidden);
                let note = StyledChunk {
                    hl: muted,
                    text: format!("\u{2026} {hidden} more lines, see :messages"),
                };
                rows.insert(0, layout_cells(&[note], base, max_cols, None).0.remove(0));
            }
            // The newest message carries the hit-enter prompt as a hint.
            if i == 0 && prompt {
                rows.extend(layout_cells(&[hint()], base, max_cols, None).0);
            }
            let cols = rows.iter().map(|r| row_width(r)).max().unwrap_or(1).max(1);
            pad_rows(&mut rows, cols, base);
            let size = self.panel_size(cols, rows.len());
            if y - size.height < self.offset.y {
                break;
            }
            y -= size.height;
            let x = self.area_right() - size.width - MARGIN;
            let border = if message.is_error() {
                self.hl_any(&["ErrorMsg", "FloatBorder"])
            } else if message.is_warning() {
                self.hl_any(&["WarningMsg", "FloatBorder"])
            } else if message.is_prompt() || (i == 0 && prompt) {
                self.hl_any(&["Question", "MoreMsg", "FloatBorder"])
            } else {
                self.hl_any(&["FloatBorder", "NormalFloat"])
            };
            let origin = point(x.max(px(0.)), y);
            self.panel(origin, &rows, cols, base, Some(border));
            self.frame
                .message_hits
                .push((Bounds::new(origin, size), Some(message.serial)));
            y -= MARGIN / 2.;
        }
    }

    /// The status row under the grids: 'showmode' (and "recording @q") on the
    /// left; 'showcmd', the search count and the ruler on the right. With
    /// `ext_messages` there's no command line row, and floating these over
    /// the buffer would cover the line being edited, so they get a row of
    /// their own.
    pub(super) fn status_row(&mut self, height: Pixels) {
        if height <= px(0.) {
            return;
        }
        let ui = self.ui;
        let base = self.hl_any(&["MsgArea", "Normal"]);
        let y = self.area_bottom();
        let width = self.area_right().max(self.full_width);
        self.frame.rect(
            Bounds::new(point(px(0.), y), size(width, height)),
            color(self.ui.colors(base).bg),
        );
        let cols = self.cols.max(2);

        let (mut left, _) = layout_cells(&ui.showmode, base, cols, None);
        left.truncate(1);
        let left = left.pop().unwrap_or_default();

        // Pending keys mean nothing while the command line has the focus, and
        // Neovim leaves the key that dismissed a hit-enter prompt in showcmd
        // when that key brings up another prompt.
        let at_prompt = ui.messages.iter().any(|m| m.kind == "return_prompt");
        let showcmd: &[StyledChunk] = if ui.active_cmdline().is_some() || at_prompt {
            &[]
        } else {
            &ui.showcmd
        };
        let search: &[StyledChunk] = ui.search_count().map_or(&[], |m| &m.content);
        let mut chunks = Vec::new();
        for part in [showcmd, search, &ui.ruler[..]] {
            let plain = styled_plain(part);
            if plain.trim().is_empty() {
                continue;
            }
            if !chunks.is_empty() {
                chunks.push(StyledChunk {
                    hl: 0,
                    text: "   ".into(),
                });
            }
            // Trim the padding Neovim adds for its own fixed-width columns.
            let mut part = part.to_vec();
            if let Some(first) = part.first_mut() {
                first.text = first.text.trim_start().to_string();
            }
            if let Some(last) = part.last_mut() {
                last.text = last.text.trim_end().to_string();
            }
            chunks.extend(part);
        }
        let (mut right, _) = layout_cells(&chunks, base, cols, None);
        right.truncate(1);
        let right = right.pop().unwrap_or_default();

        let text_y = y + (height - self.m.cell_height) / 2.;
        let pad = self.m.cell_width;
        // The right side wins when both don't fit: it's what was just typed.
        let right_cols = right.len().min(cols);
        let left_room = cols.saturating_sub(right_cols + 2);
        let left: Vec<Cell> = left.into_iter().take(left_room).collect();
        self.row_text(&left, point(pad, text_y));
        let right_x = (width - pad - self.m.cell_width * right_cols as f32).max(px(0.));
        self.row_text(&right[..right_cols], point(right_x, text_y));
    }

    /// `:messages` output, in a large panel in the middle of the window.
    pub(super) fn message_history(&mut self) {
        let Some(entries) = &self.ui.message_history else {
            return;
        };
        let base = self.hl_any(&["NormalFloat", "Pmenu"]);
        let cols = self.cols.saturating_sub(8).clamp(10, 120);
        let mut rows: Vec<Vec<Cell>> = entries
            .iter()
            .flat_map(|(_, content)| layout_cells(content, base, cols, None).0)
            .collect();
        if rows.is_empty() {
            rows.push(Vec::new());
        }
        let max_rows = (self.rows * 7 / 10).max(3);
        if rows.len() > max_rows {
            rows.drain(..rows.len() - max_rows);
        }
        pad_rows(&mut rows, cols, base);
        let size = self.panel_size(cols, rows.len());
        let x = ((self.area_right() - size.width) / 2.).max(px(0.));
        let y =
            self.offset.y + ((self.area_bottom() - self.offset.y - size.height) / 2.).max(px(0.));
        let border = self.hl_any(&["FloatBorder", "NormalFloat"]);
        self.panel(point(x, y), &rows, cols, base, Some(border));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let (rows, _) = layout_cells(&[chunk("abcdef\ngh")], 5, 4, None);
        assert_eq!(text(&rows), ["abcd", "ef", "gh"]);
        assert!(rows.iter().flatten().all(|c| c.hl == 5));
    }

    #[test]
    fn wide_characters_take_two_cells_and_wrap_whole() {
        let (rows, _) = layout_cells(&[chunk("ab日本")], 0, 3, None);
        assert_eq!(text(&rows), ["ab", "日", "本"]);
        assert_eq!(rows[1].len(), 2);
    }

    #[test]
    fn mark_finds_the_cursor_cell() {
        let chunks = [chunk(":"), chunk("e 日x")];
        // Byte offsets: ':'=0 'e'=1 ' '=2 '日'=3..6 'x'=6, end=7.
        assert_eq!(layout_cells(&chunks, 0, 80, Some(6)).1, Some((0, 5)));
        assert_eq!(layout_cells(&chunks, 0, 80, Some(7)).1, Some((0, 6)));
        // At the end of a row that wrapped, the cursor goes to the next row.
        assert_eq!(
            layout_cells(&[chunk("abcd")], 0, 4, Some(4)).1,
            Some((1, 0))
        );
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
}
