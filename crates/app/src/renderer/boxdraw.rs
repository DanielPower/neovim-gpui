//! Box-drawing, block and Powerline characters drawn as shapes instead of
//! glyphs, so they fill the whole cell. Font glyphs leave gaps between rows
//! when `linespace` is set (or when the font's box glyphs don't match its
//! line height), which breaks window borders, tree guides and statuslines.

use gpui::{Bounds, Hsla, Pixels, Point, point, px, size};

use super::{Item, Shape as PathBuilder};

/// Whether `c` is drawn by [`draw`] rather than by the font.
pub fn is_drawn(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259F}' | '\u{E0B0}'..='\u{E0B3}')
}

/// Push the shapes for `c` filling `cell` in `color`. Returns false (pushing
/// nothing) for characters it doesn't draw.
pub(super) fn draw(c: char, cell: Bounds<Pixels>, color: Hsla, items: &mut Vec<Item>) -> bool {
    let mut d = Drawer::new(cell, color, items);
    match c {
        '\u{2504}'..='\u{250B}' => {
            let i = c as u32 - 0x2504;
            d.dashes(if i < 4 { 3 } else { 4 }, i % 2 == 1, i % 4 >= 2);
        }
        '\u{254C}'..='\u{254F}' => {
            let i = c as u32 - 0x254C;
            d.dashes(2, i % 2 == 1, i >= 2);
        }
        '\u{256D}'..='\u{2570}' => d.arc(c),
        '\u{2571}'..='\u{2573}' => d.diagonals(c),
        '\u{2500}'..='\u{257F}' => d.lines(ARMS[(c as u32 - 0x2500) as usize]),
        '\u{2580}'..='\u{259F}' => d.block(c),
        '\u{E0B0}'..='\u{E0B3}' => d.powerline(c),
        _ => return false,
    }
    true
}

const NONE: u8 = 0;
const LIGHT: u8 = 1;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// The weight of each arm (up, right, down, left) of U+2500 to U+257F, from
/// the Unicode names. Dashes, arcs and diagonals are drawn separately.
#[rustfmt::skip]
const ARMS: [[u8; 4]; 128] = [
    [0,1,0,1], [0,2,0,2], [1,0,1,0], [2,0,2,0], [0,0,0,0], [0,0,0,0], [0,0,0,0], [0,0,0,0], // 2500 ─━│┃┄┅┆┇
    [0,0,0,0], [0,0,0,0], [0,0,0,0], [0,0,0,0], [0,1,1,0], [0,2,1,0], [0,1,2,0], [0,2,2,0], // 2508 ┈┉┊┋┌┍┎┏
    [0,0,1,1], [0,0,1,2], [0,0,2,1], [0,0,2,2], [1,1,0,0], [1,2,0,0], [2,1,0,0], [2,2,0,0], // 2510 ┐┑┒┓└┕┖┗
    [1,0,0,1], [1,0,0,2], [2,0,0,1], [2,0,0,2], [1,1,1,0], [1,2,1,0], [2,1,1,0], [1,1,2,0], // 2518 ┘┙┚┛├┝┞┟
    [2,1,2,0], [2,2,1,0], [1,2,2,0], [2,2,2,0], [1,0,1,1], [1,0,1,2], [2,0,1,1], [1,0,2,1], // 2520 ┠┡┢┣┤┥┦┧
    [2,0,2,1], [2,0,1,2], [1,0,2,2], [2,0,2,2], [0,1,1,1], [0,1,1,2], [0,2,1,1], [0,2,1,2], // 2528 ┨┩┪┫┬┭┮┯
    [0,1,2,1], [0,1,2,2], [0,2,2,1], [0,2,2,2], [1,1,0,1], [1,1,0,2], [1,2,0,1], [1,2,0,2], // 2530 ┰┱┲┳┴┵┶┷
    [2,1,0,1], [2,1,0,2], [2,2,0,1], [2,2,0,2], [1,1,1,1], [1,1,1,2], [1,2,1,1], [1,2,1,2], // 2538 ┸┹┺┻┼┽┾┿
    [2,1,1,1], [1,1,2,1], [2,1,2,1], [2,1,1,2], [2,2,1,1], [1,1,2,2], [1,2,2,1], [2,2,1,2], // 2540 ╀╁╂╃╄╅╆╇
    [1,2,2,2], [2,1,2,2], [2,2,2,1], [2,2,2,2], [0,0,0,0], [0,0,0,0], [0,0,0,0], [0,0,0,0], // 2548 ╈╉╊╋╌╍╎╏
    [0,3,0,3], [3,0,3,0], [0,3,1,0], [0,1,3,0], [0,3,3,0], [0,0,1,3], [0,0,3,1], [0,0,3,3], // 2550 ═║╒╓╔╕╖╗
    [1,3,0,0], [3,1,0,0], [3,3,0,0], [1,0,0,3], [3,0,0,1], [3,0,0,3], [1,3,1,0], [3,1,3,0], // 2558 ╘╙╚╛╜╝╞╟
    [3,3,3,0], [1,0,1,3], [3,0,3,1], [3,0,3,3], [0,3,1,3], [0,1,3,1], [0,3,3,3], [1,3,0,3], // 2560 ╠╡╢╣╤╥╦╧
    [3,1,0,1], [3,3,0,3], [1,3,1,3], [3,1,3,1], [3,3,3,3], [0,1,1,0], [0,0,1,1], [1,0,0,1], // 2568 ╨╩╪╫╬╭╮╯
    [0,0,0,0], [0,0,0,0], [0,0,0,0], [0,0,0,0], [0,0,0,1], [1,0,0,0], [0,1,0,0], [0,0,1,0], // 2570 ╰╱╲╳╴╵╶╷
    [0,0,0,2], [2,0,0,0], [0,2,0,0], [0,0,2,0], [0,2,0,1], [1,0,2,0], [0,1,0,2], [2,0,1,0], // 2578 ╸╹╺╻╼╽╾╿
];

const UP: usize = 0;
const RIGHT: usize = 1;
const DOWN: usize = 2;
const LEFT: usize = 3;

struct Drawer<'a> {
    o: Point<Pixels>,
    w: f32,
    h: f32,
    /// The centre of the cell, on whole pixels so lines stay crisp.
    cx: f32,
    cy: f32,
    /// Light and heavy line thickness.
    light: f32,
    heavy: f32,
    color: Hsla,
    items: &'a mut Vec<Item>,
}

impl<'a> Drawer<'a> {
    fn new(cell: Bounds<Pixels>, color: Hsla, items: &'a mut Vec<Item>) -> Self {
        let w = f32::from(cell.size.width);
        let h = f32::from(cell.size.height);
        let light = (w / 8.).round().max(1.);
        Drawer {
            o: cell.origin,
            w,
            h,
            cx: (w / 2.).floor(),
            cy: (h / 2.).floor(),
            light,
            heavy: (light * 2.).max(light + 1.),
            color,
            items,
        }
    }

    /// Fill a rectangle given in cell coordinates, snapped to whole pixels.
    fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let (x0, x1) = (x0.round().max(0.), x1.round().min(self.w));
        let (y0, y1) = (y0.round().max(0.), y1.round().min(self.h));
        if x1 > x0 && y1 > y0 {
            let bounds = Bounds::new(
                self.o + point(px(x0), px(y0)),
                size(px(x1 - x0), px(y1 - y0)),
            );
            self.items.push(Item::Rect(bounds, self.color));
        }
    }

    fn rect_alpha(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, alpha: f32) {
        let color = self.color;
        self.color.a *= alpha;
        self.rect(x0, y0, x1, y1);
        self.color = color;
    }

    fn p(&self, x: f32, y: f32) -> Point<Pixels> {
        self.o + point(px(x), px(y))
    }

    fn path(&mut self, path: PathBuilder) {
        self.items.push(Item::Path(path, self.color));
    }

    fn thickness(&self, weight: u8) -> f32 {
        if weight == HEAVY {
            self.heavy
        } else {
            self.light
        }
    }

    /// Offset of each line of a double line from the centre.
    fn gap(&self) -> f32 {
        self.light
    }

    /// How far a line of `weight` reaches either side of the centre.
    fn half(&self, weight: u8) -> f32 {
        match weight {
            NONE => 0.,
            LIGHT => self.light / 2.,
            HEAVY => self.heavy / 2.,
            _ => self.gap() + self.light / 2.,
        }
    }

    /// A line along an arm, `offset` across it from the centre, starting
    /// `reach` past the centre (negative stops short of it) and running to
    /// the cell edge.
    fn arm_line(&mut self, dir: usize, offset: f32, reach: f32, thickness: f32) {
        let (cx, cy, w, h) = (self.cx, self.cy, self.w, self.h);
        let t0 = (thickness / 2.).floor();
        match dir {
            UP => self.rect(
                cx + offset - t0,
                0.,
                cx + offset - t0 + thickness,
                cy + reach,
            ),
            DOWN => self.rect(
                cx + offset - t0,
                cy - reach,
                cx + offset - t0 + thickness,
                h,
            ),
            LEFT => self.rect(
                0.,
                cy + offset - t0,
                cx + reach,
                cy + offset - t0 + thickness,
            ),
            _ => self.rect(
                cx - reach,
                cy + offset - t0,
                w,
                cy + offset - t0 + thickness,
            ),
        }
    }

    fn lines(&mut self, arms: [u8; 4]) {
        let g = self.gap();
        for dir in [UP, RIGHT, DOWN, LEFT] {
            let weight = arms[dir];
            if weight == NONE {
                continue;
            }
            let opposite = arms[(dir + 2) % 4];
            // The perpendicular arms, on the -offset side and the +offset side.
            let (neg, pos) = if dir == UP || dir == DOWN {
                (arms[LEFT], arms[RIGHT])
            } else {
                (arms[UP], arms[DOWN])
            };
            if weight != DOUBLE {
                let reach = if opposite == NONE && neg == DOUBLE && pos == DOUBLE {
                    // ╤: stop at the nearer of the two lines.
                    -(g - self.light / 2.)
                } else {
                    self.half(neg).max(self.half(pos))
                };
                self.arm_line(dir, 0., reach, self.thickness(weight));
                continue;
            }
            // A double arm: one line each side, joined to whatever is on that
            // side (inner corner), or round the far side (outer corner).
            for (offset, near, far) in [(-g, neg, pos), (g, pos, neg)] {
                let reach = match (near, far) {
                    (DOUBLE, _) => -(g - self.light / 2.),
                    (NONE, DOUBLE) => g + self.light / 2.,
                    (NONE, w) => self.half(w).max(self.light / 2.),
                    (w, _) => self.half(w),
                };
                self.arm_line(dir, offset, reach, self.light);
            }
        }
    }

    fn dashes(&mut self, count: u32, heavy: bool, vertical: bool) {
        let t = if heavy { self.heavy } else { self.light };
        let t0 = (t / 2.).floor();
        let len = if vertical { self.h } else { self.w };
        let step = len / count as f32;
        let dash = (step * 0.6).max(1.);
        for i in 0..count {
            let a = step * i as f32 + (step - dash) / 2.;
            if vertical {
                self.rect(self.cx - t0, a, self.cx - t0 + t, a + dash);
            } else {
                self.rect(a, self.cy - t0, a + dash, self.cy - t0 + t);
            }
        }
    }

    /// ╭╮╯╰: quarter circles joining the middle of two edges.
    fn arc(&mut self, c: char) {
        let t = self.light;
        // Centre lines of the strokes, matching the straight lines' pixels.
        let x = self.cx - (t / 2.).floor() + t / 2.;
        let y = self.cy - (t / 2.).floor() + t / 2.;
        let r = (self.w / 2.).min(self.h / 2.);
        let (vy_end, hx_end, sweep) = match c {
            '\u{256D}' => (self.h, self.w, true), // ╭ down and right
            '\u{256E}' => (self.h, 0., false),    // ╮ down and left
            '\u{256F}' => (0., 0., true),         // ╯ up and left
            _ => (0., self.w, false),             // ╰ up and right
        };
        let dy = if vy_end > y { r } else { -r };
        let dx = if hx_end > x { r } else { -r };
        let mut path = PathBuilder::stroke(px(t));
        path.move_to(self.p(x, vy_end));
        path.line_to(self.p(x, y + dy));
        path.arc_to(point(px(r), px(r)), px(0.), false, sweep, self.p(x + dx, y));
        path.line_to(self.p(hx_end, y));
        self.path(path);
    }

    fn diagonals(&mut self, c: char) {
        let (w, h) = (self.w, self.h);
        if c != '\u{2572}' {
            let mut path = PathBuilder::stroke(px(self.light));
            path.move_to(self.p(0., h));
            path.line_to(self.p(w, 0.));
            self.path(path);
        }
        if c != '\u{2571}' {
            let mut path = PathBuilder::stroke(px(self.light));
            path.move_to(self.p(0., 0.));
            path.line_to(self.p(w, h));
            self.path(path);
        }
    }

    fn block(&mut self, c: char) {
        let (w, h) = (self.w, self.h);
        let (hw, hh) = (self.cx, self.cy);
        match c {
            '\u{2580}' => self.rect(0., 0., w, hh),
            '\u{2581}'..='\u{2588}' => {
                let eighths = (c as u32 - 0x2580) as f32;
                self.rect(0., h - h * eighths / 8., w, h);
            }
            '\u{2589}'..='\u{258F}' => {
                let eighths = (0x2590 - c as u32) as f32;
                self.rect(0., 0., w * eighths / 8., h);
            }
            '\u{2590}' => self.rect(hw, 0., w, h),
            '\u{2591}'..='\u{2593}' => {
                let alpha = (c as u32 - 0x2590) as f32 / 4.;
                self.rect_alpha(0., 0., w, h, alpha);
            }
            '\u{2594}' => self.rect(0., 0., w, h / 8.),
            '\u{2595}' => self.rect(w - w / 8., 0., w, h),
            _ => {
                // Quadrants: upper left, upper right, lower left, lower right.
                let [ul, ur, ll, lr] = match c {
                    '\u{2596}' => [false, false, true, false],
                    '\u{2597}' => [false, false, false, true],
                    '\u{2598}' => [true, false, false, false],
                    '\u{2599}' => [true, false, true, true],
                    '\u{259A}' => [true, false, false, true],
                    '\u{259B}' => [true, true, true, false],
                    '\u{259C}' => [true, true, false, true],
                    '\u{259D}' => [false, true, false, false],
                    '\u{259E}' => [false, true, true, false],
                    _ => [false, true, true, true],
                };
                for (on, x0, y0, x1, y1) in [
                    (ul, 0., 0., hw, hh),
                    (ur, hw, 0., w, hh),
                    (ll, 0., hh, hw, h),
                    (lr, hw, hh, w, h),
                ] {
                    if on {
                        self.rect(x0, y0, x1, y1);
                    }
                }
            }
        }
    }

    /// Powerline separators: solid and thin arrows pointing right and left.
    fn powerline(&mut self, c: char) {
        let (w, h) = (self.w, self.h);
        let (tip, base) = if matches!(c, '\u{E0B0}' | '\u{E0B1}') {
            (w, 0.)
        } else {
            (0., w)
        };
        let points = [self.p(base, 0.), self.p(tip, h / 2.), self.p(base, h)];
        if matches!(c, '\u{E0B0}' | '\u{E0B2}') {
            let mut path = PathBuilder::fill();
            path.add_polygon(&points, true);
            self.path(path);
        } else {
            let mut path = PathBuilder::stroke(px(self.light));
            path.add_polygon(&points, false);
            self.path(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arms_follow_the_unicode_names() {
        let arms = |c: char| ARMS[(c as u32 - 0x2500) as usize];
        assert_eq!(arms('─'), [NONE, LIGHT, NONE, LIGHT]);
        assert_eq!(arms('┏'), [NONE, HEAVY, HEAVY, NONE]);
        assert_eq!(arms('┽'), [LIGHT, LIGHT, LIGHT, HEAVY]);
        assert_eq!(arms('╒'), [NONE, DOUBLE, LIGHT, NONE]);
        assert_eq!(arms('╬'), [DOUBLE; 4]);
        assert_eq!(arms('╿'), [HEAVY, NONE, LIGHT, NONE]);
    }

    #[test]
    fn every_drawn_char_draws_something() {
        let cell = Bounds::new(point(px(0.), px(0.)), size(px(9.), px(20.)));
        for c in ('\u{2500}'..='\u{259F}').chain('\u{E0B0}'..='\u{E0B3}') {
            let mut items = Vec::new();
            assert!(is_drawn(c));
            assert!(draw(c, cell, Hsla::default(), &mut items));
            assert!(!items.is_empty(), "{c} ({:X}) drew nothing", c as u32);
        }
        assert!(!is_drawn('a'));
    }
}
