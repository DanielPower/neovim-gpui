//! GUI frames for floating windows (docs/design.md, "Floating windows").
//!
//! A float's text stays Neovim's cells; the GUI draws the frame around it:
//! a raised card with rounded corners, a hairline and a shadow. A border
//! drawn in box characters (`╭─ Title ─╮`), whether it's part of the float
//! (`nvim_open_win{ border = ... }`) or a separate window behind it
//! (plenary's, which Telescope uses), is hidden and replaced by the card,
//! and its title moves into a header in the UI font. Floats that open
//! together and touch, like Telescope's prompt, results and preview, share
//! one card with hairlines between them.

use std::collections::HashMap;

use gpui::{Bounds, FontWeight, Pixels, Point, point, px, size};
use nvim_ui::redraw::{GridId, HlId};
use nvim_ui::ui::{Grid, Placement, UiState};

use super::{Builder, GridBox, Item, color};
use crate::theme::{RADIUS_POPOVER, alpha, mix, readable};

/// A border in box characters around a grid's edge.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Ring {
    /// The title in the top edge, and its highlight.
    pub title: Option<(String, HlId)>,
    /// The highlight of the border itself (its background fills the card).
    pub hl: HlId,
    /// Nothing inside: a window that only draws a border around another.
    pub blank: bool,
}

const CORNERS_TL: &[&str] = &["╭", "┌", "╔", "┏"];
const CORNERS_TR: &[&str] = &["╮", "┐", "╗", "┓"];
const CORNERS_BL: &[&str] = &["╰", "└", "╚", "┗"];
const CORNERS_BR: &[&str] = &["╯", "┘", "╝", "┛"];
const VERTICAL: &[&str] = &["│", "┃", "║"];
const HORIZONTAL: &[&str] = &["─", "━", "═"];

/// The border around `grid`'s edge, if it has one.
pub(super) fn ring(grid: &Grid) -> Option<Ring> {
    let (w, h) = (grid.width, grid.height);
    if w < 3 || h < 3 {
        return None;
    }
    let text = |r: usize, c: usize| grid.cell(r, c).map_or("", |cell| cell.text.as_str());
    if !CORNERS_TL.contains(&text(0, 0))
        || !CORNERS_TR.contains(&text(0, w - 1))
        || !CORNERS_BL.contains(&text(h - 1, 0))
        || !CORNERS_BR.contains(&text(h - 1, w - 1))
    {
        return None;
    }
    if !(1..h - 1).all(|r| VERTICAL.contains(&text(r, 0)) && VERTICAL.contains(&text(r, w - 1))) {
        return None;
    }
    // The top and bottom edges are lines, with at most one run of other
    // cells in each: a title (or a footer).
    let edge = |r: usize| {
        let other: Vec<usize> = (1..w - 1)
            .filter(|&c| !HORIZONTAL.contains(&text(r, c)))
            .collect();
        other.len() < w - 2
            && other
                .first()
                .zip(other.last())
                .is_none_or(|(a, b)| b - a + 1 == other.len())
    };
    if !edge(0) || !edge(h - 1) {
        return None;
    }
    let title_cells: Vec<usize> = (1..w - 1)
        .filter(|&c| !HORIZONTAL.contains(&text(0, c)))
        .collect();
    let title: String = title_cells.iter().map(|&c| text(0, c)).collect();
    let title = title.trim().to_string();
    let title_hl = title_cells
        .iter()
        .find(|&&c| !text(0, c).trim().is_empty())
        .and_then(|&c| grid.cell(0, c))
        .map_or(0, |cell| cell.hl);
    let blank = (1..h - 1).all(|r| (1..w - 1).all(|c| text(r, c).trim().is_empty()));
    Some(Ring {
        title: (!title.is_empty()).then_some((title, title_hl)),
        hl: grid.cell(0, 0).map_or(0, |c| c.hl),
        blank,
    })
}

/// One card: a float, or touching floats drawn as one.
#[derive(Debug, Clone)]
pub(super) struct Card {
    pub bounds: Bounds<Pixels>,
    /// Each member's own rectangle, its title (text, highlight, and where
    /// the header row is), for headers and dividers.
    pub parts: Vec<Part>,
    /// The highlight whose background fills the card.
    pub fill_hl: HlId,
    /// The cursor is in it.
    pub focused: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Part {
    pub grid: GridId,
    pub bounds: Bounds<Pixels>,
    pub title: Option<(String, HlId)>,
    /// The header row (the border's top row), when there's a title.
    pub header: Option<Bounds<Pixels>>,
    pub focused: bool,
}

/// How to draw each float this frame.
#[derive(Debug, Default)]
pub(super) struct Frames {
    pub cards: Vec<Card>,
    /// Which card frames a grid.
    pub card_of: HashMap<GridId, usize>,
    /// Grids with a border to hide.
    pub rings: HashMap<GridId, Ring>,
}

/// A float as the frame planner sees it: its grid, z-index and pixel
/// rectangle.
pub(super) struct Float<'a> {
    pub grid: GridId,
    pub zindex: u64,
    pub bounds: Bounds<Pixels>,
    pub data: &'a Grid,
    /// Its cells blend with what's under them ('winblend'): it's drawn as
    /// Neovim draws it, with no card, which would be opaque.
    pub blended: bool,
}

/// Padding around a float without a border, so its text isn't flush with
/// the card's edge.
pub(super) const PAD: Pixels = px(4.);

/// Plan the cards for `floats` (in draw order). `cell` is the cell size;
/// `cursor_grid` is the grid with the cursor.
pub(super) fn plan(
    floats: &[Float],
    cell: gpui::Size<Pixels>,
    cursor_grid: Option<GridId>,
) -> Frames {
    let mut frames = Frames::default();
    let (cw, ch) = (cell.width, cell.height);
    // Each framed float's card rectangle, before merging.
    let mut parts: Vec<(u64, Part, HlId)> = Vec::new();
    // Text windows inside a border window, and that window's index.
    let mut content: Vec<(GridId, usize)> = Vec::new();
    let rings: Vec<Option<Ring>> = floats
        .iter()
        .map(|f| if f.blended { None } else { ring(f.data) })
        .collect();
    for (i, f) in floats.iter().enumerate() {
        let b = f.bounds;
        if f.blended {
            continue;
        }
        if let Some(r) = &rings[i] {
            // The card's edge runs through the middle of the border cells;
            // a title row stays inside as the header.
            let top = if r.title.is_some() {
                b.origin.y
            } else {
                b.origin.y + ch / 2.
            };
            let bounds = Bounds::from_corners(
                point(b.origin.x + cw / 2., top),
                point(b.right() - cw / 2., b.bottom() - ch / 2.),
            );
            let header = r
                .title
                .as_ref()
                .map(|_| Bounds::new(b.origin, size(b.size.width, ch)));
            frames.rings.insert(f.grid, r.clone());
            parts.push((
                f.zindex,
                Part {
                    grid: f.grid,
                    bounds,
                    title: r.title.clone(),
                    header,
                    focused: false,
                },
                r.hl,
            ));
            continue;
        }
        // The text of a bordered frame (plenary draws the border as its own
        // window): it belongs to that frame's card.
        let inside = floats.iter().zip(&rings).position(|(o, r)| {
            r.as_ref().is_some_and(|r| r.blank)
                && o.zindex == f.zindex
                && o.bounds.origin.x < b.origin.x + px(0.5)
                && o.bounds.origin.y < b.origin.y + px(0.5)
                && o.bounds.right() > b.right() - px(0.5)
                && o.bounds.bottom() > b.bottom() - px(0.5)
        });
        if let Some(o) = inside {
            content.push((f.grid, o));
            continue;
        }
        // Too small to frame: a scrollbar, a sign, a one-cell marker.
        if f.data.width < 4 {
            continue;
        }
        let fill = f.data.cell(0, 0).map_or(0, |c| c.hl);
        parts.push((
            f.zindex,
            Part {
                grid: f.grid,
                bounds: Bounds::from_corners(
                    point(b.origin.x - PAD, b.origin.y - PAD),
                    point(b.right() + PAD, b.bottom() + PAD),
                ),
                title: None,
                header: None,
                focused: false,
            },
            fill,
        ));
    }
    // A frame has the focus when the cursor is in it or in its text window.
    for (_, part, _) in parts.iter_mut() {
        part.focused = cursor_grid == Some(part.grid)
            || content
                .iter()
                .any(|&(g, o)| Some(g) == cursor_grid && floats[o].grid == part.grid);
    }

    // Merge parts of the same z-index that touch.
    let n = parts.len();
    let mut group: Vec<usize> = (0..n).collect();
    fn find(g: &mut [usize], i: usize) -> usize {
        let mut i = i;
        while g[i] != i {
            g[i] = g[g[i]];
            i = g[i];
        }
        i
    }
    let tol = cw.max(ch) * 1.6;
    for i in 0..n {
        for j in i + 1..n {
            if parts[i].0 == parts[j].0 && touching(parts[i].1.bounds, parts[j].1.bounds, tol) {
                let (a, b) = (find(&mut group, i), find(&mut group, j));
                group[a] = b;
            }
        }
    }
    let mut by_root: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..n {
        let r = find(&mut group, i);
        match by_root.iter_mut().find(|(root, _)| *root == r) {
            Some((_, v)) => v.push(i),
            None => by_root.push((r, vec![i])),
        }
    }
    for (_, members) in by_root {
        let mut sets: Vec<Vec<usize>> = vec![members.clone()];
        if members.len() > 1 {
            // Only merge into a shape that's mostly card: an L or a scatter
            // would fill empty space.
            let union = members
                .iter()
                .map(|&i| parts[i].1.bounds)
                .reduce(|a, b| a.union(&b))
                .unwrap();
            let area = |b: Bounds<Pixels>| f32::from(b.size.width) * f32::from(b.size.height);
            let sum: f32 = members.iter().map(|&i| area(parts[i].1.bounds)).sum();
            if sum < area(union) * 0.8 {
                sets = members.iter().map(|&i| vec![i]).collect();
            }
        }
        for set in sets {
            let bounds = set
                .iter()
                .map(|&i| parts[i].1.bounds)
                .reduce(|a, b| a.union(&b))
                .unwrap();
            let idx = frames.cards.len();
            let card_parts: Vec<Part> = set.iter().map(|&i| parts[i].1.clone()).collect();
            for p in &card_parts {
                frames.card_of.insert(p.grid, idx);
            }
            frames.cards.push(Card {
                bounds,
                focused: card_parts.iter().any(|p| p.focused),
                parts: card_parts,
                fill_hl: parts[set[0]].2,
            });
        }
    }
    // Text windows take their frame's card.
    for (g, o) in content {
        if let Some(card) = frames.card_of.get(&floats[o].grid).copied() {
            frames.card_of.insert(g, card);
        }
    }
    frames
}

/// Whether two rectangles sit side by side (or one above the other) with at
/// most `tol` between them, and overlap along that edge.
fn touching(a: Bounds<Pixels>, b: Bounds<Pixels>, tol: Pixels) -> bool {
    let overlap = |a0: Pixels, a1: Pixels, b0: Pixels, b1: Pixels| a0.max(b0) < a1.min(b1);
    let near = |x: Pixels, y: Pixels| (x - y).abs() <= tol;
    (overlap(a.origin.y, a.bottom(), b.origin.y, b.bottom())
        && (near(a.right(), b.origin.x) || near(b.right(), a.origin.x)))
        || (overlap(a.origin.x, a.right(), b.origin.x, b.right())
            && (near(a.bottom(), b.origin.y) || near(b.bottom(), a.origin.y)))
}

/// The lines between the parts of a merged card: one through the middle of
/// each gap between touching parts, along their shared edge.
pub(super) fn dividers(card: &Card, tol: Pixels) -> Vec<(Point<Pixels>, Point<Pixels>)> {
    let mut out = Vec::new();
    for (i, a) in card.parts.iter().enumerate() {
        for b in &card.parts[i + 1..] {
            let (a, b) = (a.bounds, b.bounds);
            let (lo, hi) = if a.origin.x <= b.origin.x {
                (a, b)
            } else {
                (b, a)
            };
            if (lo.right() - hi.origin.x).abs() <= tol
                && lo.origin.y.max(hi.origin.y) < lo.bottom().min(hi.bottom())
            {
                let x = (lo.right() + hi.origin.x) / 2.;
                // Run the full height of the card where nothing else sits
                // across: the column split in Telescope's layout.
                out.push((
                    point(x, lo.origin.y.min(hi.origin.y)),
                    point(x, lo.bottom().max(hi.bottom())),
                ));
                continue;
            }
            let (lo, hi) = if a.origin.y <= b.origin.y {
                (a, b)
            } else {
                (b, a)
            };
            if (lo.bottom() - hi.origin.y).abs() <= tol
                && lo.origin.x.max(hi.origin.x) < lo.right().min(hi.right())
            {
                let y = (lo.bottom() + hi.origin.y) / 2.;
                out.push((
                    point(lo.origin.x.max(hi.origin.x), y),
                    point(lo.right().min(hi.right()), y),
                ));
            }
        }
    }
    // Join lines that continue each other (a column split beside a stack).
    let mut joined: Vec<(Point<Pixels>, Point<Pixels>)> = Vec::new();
    for (a, b) in out {
        let same = |p: &(Point<Pixels>, Point<Pixels>)| {
            if a.x == b.x {
                p.0.x == a.x && p.1.x == a.x && p.0.y <= b.y && a.y <= p.1.y
            } else {
                p.0.y == a.y && p.1.y == a.y && p.0.x <= b.x && a.x <= p.1.x
            }
        };
        match joined.iter_mut().find(|p| same(p)) {
            Some(p) => {
                p.0 = point(p.0.x.min(a.x), p.0.y.min(a.y));
                p.1 = point(p.1.x.max(b.x), p.1.y.max(b.y));
            }
            None => joined.push((a, b)),
        }
    }
    joined
}

/// The floats to frame, in draw order, with the pixel rectangles their
/// cells are drawn in (smaller for a hover float, see [`super::hover`]).
/// `blended` says which of `boxes` blend (see [`super::blend::blends`]).
pub(super) fn floats<'a>(ui: &'a UiState, boxes: &[GridBox], blended: &[bool]) -> Vec<Float<'a>> {
    boxes
        .iter()
        .zip(blended)
        .filter_map(|(gb, &blended)| {
            let Some(Placement::Float { zindex, .. }) = ui.placements.get(&gb.grid) else {
                return None;
            };
            let data = ui.grids.get(&gb.grid)?;
            Some(Float {
                grid: gb.grid,
                zindex: *zindex,
                bounds: Bounds::new(gb.origin, gb.cells_size()),
                data,
                blended,
            })
        })
        .collect()
}

impl Builder<'_> {
    /// Paint a card under its floats: the shadow, fill and edge, the
    /// headers with the border titles, and the lines between merged parts.
    pub(super) fn card(&mut self, card: &Card) {
        let c = self.chrome;
        let (cw, ch) = (self.m.cell_width, self.m.cell_height);
        let fill = color(self.ui.colors(card.fill_hl).bg);
        let fg = c.editor_fg;
        let line = mix(fill, fg, if c.dark { 0.12 } else { 0.16 });
        let edge = if card.focused && card.parts.len() == 1 {
            c.accent
        } else {
            mix(fill, fg, if c.dark { 0.2 } else { 0.26 })
        };
        // A picker (several floats working as one) takes the stage: dim
        // what's behind it while it has the cursor.
        if card.focused && card.parts.len() > 1 {
            let area = Bounds::new(
                self.offset,
                size(cw * self.cols as f32, ch * self.rows as f32),
            );
            let dim = alpha(gpui::black(), if c.dark { 0.38 } else { 0.16 });
            self.frame.rect(area, dim);
        }
        self.frame.items.push(Item::Panel {
            bounds: card.bounds,
            background: fill,
            border: edge,
            radius: RADIUS_POPOVER,
            shadow: Some(c.shadow),
        });
        for (a, b) in dividers(card, cw.max(ch) * 1.6) {
            let bounds = if a.x == b.x {
                Bounds::new(point(a.x, a.y + px(1.)), size(px(1.), b.y - a.y - px(2.)))
            } else {
                Bounds::new(point(a.x + px(1.), a.y), size(b.x - a.x - px(2.), px(1.)))
            };
            self.frame.rect(bounds, line);
        }
        for part in &card.parts {
            let (Some((title, hl)), Some(header)) = (&part.title, part.header) else {
                continue;
            };
            let colors = self.ui.colors(*hl);
            let (tfg, tbg) = (color(colors.fg), color(colors.bg));
            let x = part.bounds.origin.x + px(10.);
            let size_ = self.uim.small;
            // A title with its own background is a badge in its colours;
            // otherwise its colour on the card, made readable.
            if tbg != fill && colors.bg != self.ui.default_colors.bg {
                let (shaped, w) = self.ui_line(title, tfg, size_, FontWeight::SEMIBOLD);
                let pill_h = (ch - px(4.)).max(size_ + px(4.));
                let pill = Bounds::new(
                    point(x - px(6.), header.origin.y + (ch - pill_h) / 2.),
                    size(w + px(12.), pill_h),
                );
                self.frame.items.push(Item::Pill(pill, tbg));
                self.frame.items.push(Item::Text(
                    point(x, header.origin.y + (ch - self.m.cell_height) / 2.),
                    Box::new(shaped),
                ));
            } else {
                let tc = if part.focused {
                    readable(c.accent, fill, 3.)
                } else {
                    readable(tfg, fill, 4.5)
                };
                self.ui_text(
                    title,
                    tc,
                    size_,
                    FontWeight::SEMIBOLD,
                    x,
                    header.origin.y,
                    ch,
                );
            }
            // A hairline under the header, unless the part is only the
            // header and one row (a prompt), where it would crowd the text.
            if part.bounds.size.height > ch * 3. {
                self.frame.rect(
                    Bounds::new(
                        point(part.bounds.origin.x, header.bottom() - px(1.)),
                        size(part.bounds.size.width, px(1.)),
                    ),
                    line,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvim_ui::redraw::{GridLineCell, RedrawEvent};

    /// A UI with one grid per entry, each filled from its lines.
    fn ui_with(grids: &[(GridId, &[&str])]) -> UiState {
        let mut ui = UiState::new();
        for &(grid, lines) in grids {
            let width = lines[0].chars().count() as u64;
            ui.apply(RedrawEvent::GridResize {
                grid,
                width,
                height: lines.len() as u64,
            });
            for (row, line) in lines.iter().enumerate() {
                ui.apply(RedrawEvent::GridLine {
                    grid,
                    row: row as u64,
                    col_start: 0,
                    cells: line
                        .chars()
                        .map(|c| GridLineCell {
                            text: c.encode_utf8(&mut [0; 4]).into(),
                            hl_id: 0,
                            repeat: 1,
                        })
                        .collect(),
                    wrap: false,
                });
            }
        }
        ui
    }

    #[test]
    fn finds_borders_and_titles() {
        let ui = ui_with(&[
            (2, &["╭─ Results ──╮", "│            │", "╰────────────╯"]),
            (3, &["┌────┐", "│ hi │", "└────┘"]),
            (4, &["plain text", "more text "]),
            (5, &["╭──╮", "│ab│", "╰──"]),
        ]);
        let r = ring(&ui.grids[&2]).unwrap();
        assert_eq!(r.title.unwrap().0, "Results");
        assert!(r.blank);
        let r = ring(&ui.grids[&3]).unwrap();
        assert!(r.title.is_none());
        assert!(!r.blank);
        assert!(ring(&ui.grids[&4]).is_none());
        // A broken corner isn't a border.
        assert!(ring(&ui.grids[&5]).is_none());
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn telescope_layout_is_one_card_with_its_text_windows() {
        // Telescope's windows: three border windows and the text inside each.
        let ui = ui_with(&[
            (
                7,
                &[
                    "╭─ Results ─╮",
                    "│           │",
                    "│           │",
                    "╰───────────╯",
                ],
            ),
            (6, &["           ", "           "]),
            (
                9,
                &[
                    "╭─ Preview ─╮",
                    "│           │",
                    "│           │",
                    "│           │",
                    "│           │",
                    "│           │",
                    "╰───────────╯",
                ],
            ),
            (8, &["           "; 5]),
            (11, &["╭─ Prompt ──╮", "│           │", "╰───────────╯"]),
            (10, &["           "]),
        ]);
        let cell = size(px(10.), px(20.));
        let f = |grid, x, y| Float {
            grid,
            zindex: 50,
            bounds: rect(
                x,
                y,
                10. * ui.grids[&grid].width as f32,
                20. * ui.grids[&grid].height as f32,
            ),
            data: &ui.grids[&grid],
            blended: false,
        };
        let list = [
            f(11, 0., 80.),
            f(10, 10., 100.),
            f(9, 130., 0.),
            f(8, 140., 20.),
            f(7, 0., 0.),
            f(6, 10., 20.),
        ];
        let frames = plan(&list, cell, Some(10));
        assert_eq!(frames.cards.len(), 1);
        let card = &frames.cards[0];
        assert_eq!(card.parts.len(), 3);
        assert!(card.focused);
        // The text windows take their frame's card, and only the frames
        // have borders to hide.
        for g in [6, 7, 8, 9, 10, 11] {
            assert_eq!(frames.card_of.get(&g), Some(&0), "grid {g}");
        }
        assert!(frames.rings.contains_key(&7) && !frames.rings.contains_key(&6));
        // A line between the columns and one between results and prompt.
        assert_eq!(dividers(card, px(32.)).len(), 2);
    }

    #[test]
    fn separate_floats_get_their_own_cards() {
        let ui = ui_with(&[(2, &["hover text"]), (3, &["other hover"]), (4, &["|"])]);
        let cell = size(px(10.), px(20.));
        let list = [
            Float {
                grid: 2,
                zindex: 50,
                bounds: rect(0., 0., 100., 20.),
                data: &ui.grids[&2],
                blended: false,
            },
            Float {
                grid: 3,
                zindex: 50,
                bounds: rect(400., 300., 110., 20.),
                data: &ui.grids[&3],
                blended: false,
            },
            // Too narrow to frame (a scrollbar).
            Float {
                grid: 4,
                zindex: 50,
                bounds: rect(600., 0., 10., 20.),
                data: &ui.grids[&4],
                blended: false,
            },
        ];
        let frames = plan(&list, cell, None);
        assert_eq!(frames.cards.len(), 2);
        assert!(!frames.card_of.contains_key(&4));
        // Padded around the text.
        assert_eq!(frames.cards[0].bounds, rect(-4., -4., 108., 28.));
    }
}
