//! Blended floats: 'winblend' and the `blend` highlight attribute.
//!
//! With `ext_multigrid` Neovim leaves composing the grids to the UI, so a
//! float whose cells carry `blend` is mixed with what's under it here, the
//! way Neovim's own compositor does it (`hl_blend_attrs` in highlight.c):
//!
//! - A blank cell lets the cell beneath show through: its text stays, and
//!   both its colours move toward the float's background by `100 - blend`
//!   percent. That's what a translucent rectangle of the float's background
//!   over what's already painted gives, so the GPU does it.
//! - A cell with text hides the text beneath; its background is the mix of
//!   the background beneath and its own, worked out here from the grid
//!   under it, and drawn opaque. Its text keeps its own colour (Neovim
//!   also tints it by half the blend toward the text beneath, which would
//!   split every run into single cells for a barely visible change).
//!
//! A float with no blended cell is drawn as before: an opaque rectangle
//! under it and only its non-default backgrounds. Windows are never
//! checked, and floats only while some highlight blends
//! ([`UiState::any_blend`]; Neovim's own `PmenuShadow` groups do).

use gpui::{Bounds, Pixels, Point, point, px, size};
use nvim_ui::ui::{Cell, Grid, Placement, UiState};

use super::{Builder, GridBox, color};
use crate::theme::alpha;

/// Mix two colours as Neovim's `rgb_blend` does: `ratio` percent of `back`
/// and the rest of `front`.
pub(super) fn rgb_blend(ratio: u8, back: u32, front: u32) -> u32 {
    let a = u32::from(ratio.min(100));
    let b = 100 - a;
    let ch = |shift: u32| {
        ((((back >> shift) & 0xff) * a + ((front >> shift) & 0xff) * b) / 100) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// Whether Neovim's compositor lets the cell beneath show through this one:
/// it holds a single space.
fn is_blank(cell: &Cell) -> bool {
    cell.text == " "
}

/// Whether `grid` is a float with blended cells, which is then drawn over
/// what's under it instead of covering it.
pub(super) fn blends(ui: &UiState, grid: nvim_ui::redraw::GridId, data: &Grid) -> bool {
    if !ui.any_blend() || !matches!(ui.placements.get(&grid), Some(Placement::Float { .. })) {
        return false;
    }
    // 'winblend' puts its blend on every cell, so the first cell nearly
    // always answers; otherwise look for one, once per highlight run.
    let mut last = None;
    data.rows().any(|row| {
        row.iter().any(|c| {
            if last == Some(c.hl) {
                return false;
            }
            last = Some(c.hl);
            ui.blend(c.hl) > 0
        })
    })
}

impl Builder<'_> {
    /// The background drawn at `p` below the grid at `self.boxes[below]`:
    /// the topmost grid there, itself blended with what's under it when it
    /// is a blended float.
    pub(super) fn bg_under(&self, p: Point<Pixels>, below: usize) -> u32 {
        let ui = self.ui;
        for (i, gb) in self.boxes[..below.min(self.boxes.len())]
            .iter()
            .enumerate()
            .rev()
        {
            if !Bounds::new(gb.origin, gb.cells_size()).contains(&p) {
                continue;
            }
            let Some(cell) = cell_at(ui, gb, p) else {
                continue;
            };
            let bg = ui.colors(cell.hl).bg;
            let b = ui.blend(cell.hl);
            if b > 0 && matches!(ui.placements.get(&gb.grid), Some(Placement::Float { .. })) {
                return rgb_blend(b, self.bg_under(p, i), bg);
            }
            return bg;
        }
        ui.default_colors.bg
    }

    /// The backgrounds of a row of a blended float (see the module docs):
    /// every cell's, default or not, since nothing opaque is under them.
    pub(super) fn row_backgrounds_blended(
        &mut self,
        row: &[Cell],
        origin: Point<Pixels>,
        below: usize,
    ) {
        let (cw, ch) = (self.m.cell_width, self.m.cell_height);
        let mut run: Option<(usize, gpui::Hsla)> = None;
        let flush = |b: &mut Self, start: usize, end: usize, c: gpui::Hsla| {
            let bounds = Bounds::new(
                origin + point(cw * start as f32, px(0.)),
                size(cw * (end - start) as f32, ch),
            );
            b.frame.rect(bounds, c);
        };
        for (i, cell) in row.iter().enumerate() {
            let bg = self.ui.colors(cell.hl).bg;
            let b = self.ui.blend(cell.hl);
            let c = if b == 0 {
                color(bg)
            } else if is_blank(cell) {
                alpha(color(bg), f32::from(100 - b.min(100)) / 100.)
            } else {
                let center = origin + point(cw * (i as f32 + 0.5), ch / 2.);
                color(rgb_blend(b, self.bg_under(center, below), bg))
            };
            match run {
                Some((_, rc)) if rc == c => {}
                Some((start, rc)) => {
                    flush(self, start, i, rc);
                    run = Some((i, c));
                }
                None => run = Some((i, c)),
            }
        }
        if let Some((start, c)) = run {
            flush(self, start, row.len(), c);
        }
    }
}

/// The cell of `gb`'s grid at `p`.
fn cell_at<'u>(ui: &'u UiState, gb: &GridBox, p: Point<Pixels>) -> Option<&'u Cell> {
    let (r, c) = gb.cell_at(p);
    if r < 0 || c < 0 {
        return None;
    }
    ui.grids.get(&gb.grid)?.cell(r as usize, c as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_blend_matches_neovim() {
        // No blend is the front colour, full blend the back one.
        assert_eq!(rgb_blend(0, 0xffffff, 0x123456), 0x123456);
        assert_eq!(rgb_blend(100, 0xabcdef, 0x000000), 0xabcdef);
        // lazy.nvim's backdrop: black at 60 over a light background keeps
        // 60% of it.
        assert_eq!(rgb_blend(60, 0xc8d3f5, 0x000000), 0x787e93);
        // Integer division per channel, as in highlight.c.
        assert_eq!(rgb_blend(50, 0x010203, 0x000000), 0x000101);
        assert_eq!(rgb_blend(30, 0x102030, 0x405060), 0x314151);
        // Over 100 counts as 100.
        assert_eq!(rgb_blend(200, 0x102030, 0x405060), 0x102030);
    }
}

#[cfg(test)]
mod frame_tests {
    use std::collections::HashMap;

    use gpui::{Hsla, TestAppContext, point, px, size};
    use nvim_ui::redraw::{GridLineCell, Handle, HlAttrs, PopupmenuItem, RedrawEvent};
    use nvim_ui::ui::{Placement, UiState};

    use super::rgb_blend;
    use crate::renderer::{
        FontSettings, Fonts, Frame, Item, Layout, Metrics, Strips, build_frame, color,
    };
    use crate::theme::UiMetrics;

    const BG: u32 = 0x222436;

    fn line(grid: u64, row: u64, text: &str, hl: u64) -> RedrawEvent {
        RedrawEvent::GridLine {
            grid,
            row,
            col_start: 0,
            cells: text
                .chars()
                .map(|c| GridLineCell {
                    text: c.encode_utf8(&mut [0; 4]).into(),
                    hl_id: hl,
                    repeat: 1,
                })
                .collect(),
            wrap: false,
        }
    }

    fn hl(ui: &mut UiState, id: u64, bg: u32, blend: Option<u8>) {
        ui.apply(RedrawEvent::HlAttrDefine {
            id,
            attrs: HlAttrs {
                foreground: Some(0xffffff),
                background: Some(bg),
                blend,
                ..Default::default()
            },
        });
    }

    /// An 80x24 editor with text on its first rows, and a float of `lines`
    /// in highlight `hl` at the top left.
    fn ui_with_float(lines: &[&str], hl_id: u64, attrs: (u32, Option<u8>)) -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::DefaultColorsSet {
            fg: Some(0xc8d3f5),
            bg: Some(BG),
            sp: None,
        });
        hl(&mut ui, hl_id, attrs.0, attrs.1);
        ui.apply(RedrawEvent::GridResize {
            grid: 1,
            width: 80,
            height: 24,
        });
        ui.apply(line(1, 0, "hello world", 0));
        ui.apply(line(1, 1, "second line", 0));
        ui.apply(RedrawEvent::GridResize {
            grid: 4,
            width: lines[0].chars().count() as u64,
            height: lines.len() as u64,
        });
        for (r, l) in lines.iter().enumerate() {
            ui.apply(line(4, r as u64, l, hl_id));
        }
        ui.placements.insert(
            4,
            Placement::Float {
                win: Handle(1000),
                row: 0.,
                col: 0.,
                zindex: 50,
                compindex: 0,
                anchor_bottom: false,
                anchor_right: false,
                anchor_grid: 1,
            },
        );
        ui
    }

    fn frame(cx: &mut TestAppContext, ui: &UiState) -> Frame {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let main = Metrics {
                settings: FontSettings {
                    families: vec!["Mono".into()],
                    size: px(16.),
                    bold: false,
                    italic: false,
                },
                linespace: 0,
                font: gpui::font("Mono"),
                icon_font: None,
                cell_width: px(10.),
                cell_height: px(20.),
            };
            let fonts = Fonts {
                main: &main,
                hover: &[],
            };
            let layout = Layout {
                tabline_height: px(0.),
                area: size(px(800.), px(480.)),
                mouse: None,
                focused: true,
                cursor_on: false,
                scrollbars: HashMap::new(),
                ui_font: gpui::font("Sans"),
                ui_metrics: UiMetrics::new(13., false),
                float_frames: true,
                strips: Strips::none(),
                messages_inset: px(0.),
                cmdline_below: false,
                message_rows: Default::default(),
                message_line: Default::default(),
            };
            build_frame(ui, &fonts, &layout, None, window)
        })
    }

    /// The colours of the rectangles that cover cell (row, col).
    fn rects_at(frame: &Frame, row: f32, col: f32) -> Vec<Hsla> {
        let p = point(px(10. * col + 5.), px(20. * row + 10.));
        frame
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Rect(b, c) if b.contains(&p) => Some(*c),
                _ => None,
            })
            .collect()
    }

    fn panels(frame: &Frame) -> usize {
        frame
            .items
            .iter()
            .filter(|i| matches!(i, Item::Panel { .. }))
            .count()
    }

    #[gpui::test]
    fn a_backdrop_dims_what_is_under_it(cx: &mut TestAppContext) {
        // lazy.nvim's backdrop: blank cells, black, 'winblend' 60.
        let ui = ui_with_float(&["            "; 3], 7, (0x000000, Some(60)));
        let f = frame(cx, &ui);
        // Black at 40% over the editor, nothing opaque: the text under it
        // shows, dimmed, as in Neovim.
        let rects = rects_at(&f, 0., 2.);
        assert_eq!(rects.len(), 1, "{rects:?}");
        assert!((rects[0].a - 0.4).abs() < 1e-4);
        assert!(rects[0].l < 1e-4);
        // No card under it.
        assert_eq!(panels(&f), 0);
    }

    #[gpui::test]
    fn text_in_a_blended_float_hides_the_text_under_it(cx: &mut TestAppContext) {
        let ui = ui_with_float(&["ab  "], 7, (0x101010, Some(50)));
        let f = frame(cx, &ui);
        // A cell with text: the backgrounds mixed, drawn opaque.
        let mixed = color(rgb_blend(50, BG, 0x101010));
        assert_eq!(rects_at(&f, 0., 0.), vec![mixed]);
        assert_eq!(rects_at(&f, 0., 1.), vec![mixed]);
        // A blank one: see-through.
        let blank = rects_at(&f, 0., 3.);
        assert_eq!(blank.len(), 1);
        assert!((blank[0].a - 0.5).abs() < 1e-4);
    }

    #[gpui::test]
    fn floats_without_blend_stay_opaque(cx: &mut TestAppContext) {
        for blend in [None, Some(0)] {
            let ui = ui_with_float(&["ab  "], 7, (0x101010, blend));
            let f = frame(cx, &ui);
            // The opaque cover in the default background, then the float's
            // own background, and a card.
            let rects = rects_at(&f, 0., 3.);
            assert_eq!(rects, vec![color(BG), color(0x101010)], "{blend:?}");
            assert!(rects.iter().all(|c| c.a == 1.));
            assert_eq!(panels(&f), 1);
        }
    }

    /// An 80x24 editor with the completion menu open under its first row,
    /// the first entry selected, at 'pumblend' `blend`.
    fn ui_with_pum(blend: i64) -> UiState {
        let mut ui = UiState::new();
        ui.apply(RedrawEvent::DefaultColorsSet {
            fg: Some(0xc8d3f5),
            bg: Some(BG),
            sp: None,
        });
        ui.apply(RedrawEvent::GridResize {
            grid: 1,
            width: 80,
            height: 24,
        });
        ui.apply(line(1, 0, "hello world", 0));
        ui.apply(RedrawEvent::OptionSet {
            name: "pumblend".into(),
            value: blend.into(),
        });
        ui.apply(RedrawEvent::PopupmenuShow {
            items: ["hello", "help"]
                .map(|word| PopupmenuItem {
                    word: word.into(),
                    kind: String::new(),
                    menu: String::new(),
                    info: String::new(),
                })
                .to_vec(),
            selected: 0,
            row: 1,
            col: 0,
            grid: 1,
        });
        ui
    }

    /// The completion menu's card and its selected row: their colours, and
    /// the card's shadow.
    fn pum_colors(frame: &Frame) -> (Hsla, Option<Hsla>, Hsla) {
        let (card, shadow) = frame
            .items
            .iter()
            .find_map(|i| match i {
                Item::Panel {
                    background, shadow, ..
                } => Some((*background, *shadow)),
                _ => None,
            })
            .expect("no completion menu");
        let selected = frame
            .items
            .iter()
            .find_map(|i| match i {
                Item::Rounded(_, _, c) => Some(*c),
                _ => None,
            })
            .expect("no selected row");
        (card, shadow, selected)
    }

    /// #245: 'pumblend' makes the completion menu translucent, as Neovim
    /// blends its own menu with what's under it, and drops the card's
    /// shadow, which would darken what shows through.
    #[gpui::test]
    fn the_completion_menu_honours_pumblend(cx: &mut TestAppContext) {
        let (card, shadow, selected) = pum_colors(&frame(cx, &ui_with_pum(0)));
        assert_eq!(card.a, 1., "opaque without 'pumblend'");
        assert!(shadow.is_some(), "a shadow without 'pumblend'");
        let (blended, shadow, blended_selected) = pum_colors(&frame(cx, &ui_with_pum(30)));
        assert!((blended.a - 0.7 * card.a).abs() < 1e-4, "{blended:?}");
        assert!(
            (blended_selected.a - 0.7 * selected.a).abs() < 1e-4,
            "{blended_selected:?}"
        );
        assert_eq!(shadow, None, "no shadow with 'pumblend'");
        // The colours themselves are the menu's own.
        assert_eq!((blended.h, blended.s, blended.l), (card.h, card.s, card.l));
    }
}
