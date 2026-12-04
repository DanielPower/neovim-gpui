//! Scrolling in one view: turning wheel and trackpad input into scroll
//! requests ([`ScrollInput`]), and showing each window's scrollbar for a
//! moment after it scrolls, then fading it out ([`ScrollbarFade`]).
//! Neovim does the scrolling; [`Scroller`] smooths it, and the editor sends
//! the requests and draws the frames.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{Context, Pixels, Point, ScrollDelta, Task};
use nvim_ui::gesture::{Phase, ScrollRequest, Scroller};
use nvim_ui::redraw::{GridId, Handle};
use nvim_ui::scroll::WindowScroll;
use nvim_ui::ui::UiState;
use nvim_ui::wheel::WheelMaps;

/// Wheels report notches: Linux as 3 lines each, macOS as about 1.
const LINES_PER_NOTCH: f32 = if cfg!(target_os = "macos") { 1.0 } else { 3.0 };
/// Each notch is worth 'mousescroll' rows (3 by default) or columns (6).
const ROWS_PER_NOTCH: f32 = 3.0;
const COLS_PER_NOTCH: f32 = 6.0;

/// How long a scrollbar shows fully after its window scrolls, then how long
/// it takes to fade out, in seconds.
const SHOW: f32 = 0.8;
const FADE: f32 = 0.3;

/// The scroll input and scrollbars of one view.
#[derive(Default)]
pub struct Scrolling {
    pub input: ScrollInput,
    pub bars: ScrollbarFade,
}

/// Wheel and trackpad input, and the smooth scrolling it starts.
#[derive(Default)]
pub struct ScrollInput {
    /// Turns scroll input into smooth scrolling.
    scroller: Scroller,
    /// Scroll distance not yet sent, in wheel notches.
    remainder: Point<f32>,
    /// When the last frame of a smooth scroll was drawn, while one is running.
    last_frame: Option<Instant>,
}

/// A scroll event's distance as rows down and columns right, and whether it
/// came from a trackpad or precise wheel. `cell` is the width and height of
/// a cell in the grid scrolled: trackpads move the text with the fingers,
/// so in a hover float's smaller cells the same swipe is more rows.
pub fn wheel_distance(delta: ScrollDelta, (cell_w, cell_h): (Pixels, Pixels)) -> (f32, f32, bool) {
    match delta {
        ScrollDelta::Pixels(p) => (-p.y / cell_h, -p.x / cell_w, true),
        ScrollDelta::Lines(l) => (
            -l.y / LINES_PER_NOTCH * ROWS_PER_NOTCH,
            -l.x / LINES_PER_NOTCH * COLS_PER_NOTCH,
            false,
        ),
    }
}

impl ScrollInput {
    /// `down` rows and `right` columns as whole wheel notches up and left
    /// (negative for down and right), for plain wheel events; the remainder
    /// carries over so trackpad scrolling adds up over many small events.
    pub fn notches(&mut self, down: f32, right: f32) -> (i32, i32) {
        self.remainder.y -= down / ROWS_PER_NOTCH;
        self.remainder.x -= right / COLS_PER_NOTCH;
        let steps = |amount: &mut f32| -> i32 {
            let whole = amount.trunc();
            *amount -= whole;
            whole as i32
        };
        let dy = steps(&mut self.remainder.y);
        let dx = steps(&mut self.remainder.x);
        (dy, dx)
    }

    /// Split a scroll of a window into the wheel events the user mapped
    /// (see [`WheelMaps`]) with modifiers `mods` held, in whole notches as
    /// `(action, count)`, and the distance left to scroll smoothly. An
    /// axis whose direction isn't mapped is left whole.
    pub fn take_mapped(
        &mut self,
        maps: WheelMaps,
        mods: &str,
        down: f32,
        right: f32,
    ) -> (Vec<(&'static str, u32)>, (f32, f32)) {
        let mapped = |amount: f32, back, on| {
            amount != 0.0 && maps.contains(if amount < 0.0 { back } else { on }, mods)
        };
        let (mapped_y, mapped_x) = (mapped(down, "up", "down"), mapped(right, "left", "right"));
        if !mapped_y && !mapped_x {
            return (Vec::new(), (down, right));
        }
        let (dy, dx) = self.notches(
            if mapped_y { down } else { 0.0 },
            if mapped_x { right } else { 0.0 },
        );
        let wheel = [
            (if dy > 0 { "up" } else { "down" }, dy.unsigned_abs()),
            (if dx > 0 { "left" } else { "right" }, dx.unsigned_abs()),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .collect();
        let rest = (
            if mapped_y { 0.0 } else { down },
            if mapped_x { 0.0 } else { right },
        );
        (wheel, rest)
    }

    /// The user scrolled a window: see [`Scroller::scroll`].
    pub fn scroll(
        &mut self,
        ui: &mut UiState,
        now: Instant,
        target: (GridId, Handle),
        distance: (f32, f32),
        precise: bool,
        phase: Phase,
    ) -> Vec<ScrollRequest> {
        self.scroller
            .scroll(ui, now, target, distance, precise, phase)
    }

    /// The scroller's requests that are due at `now`: see [`Scroller::tick`].
    pub fn tick(&mut self, ui: &mut UiState, now: Instant) -> Vec<ScrollRequest> {
        self.scroller.tick(ui, now)
    }

    /// When the scroller next has something to do.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.scroller.next_deadline()
    }

    /// Advance smooth scrolling to `now`. Returns whether it needs more
    /// frames.
    pub fn step_animation(&mut self, ui: &mut UiState, now: Instant) -> bool {
        if ui.is_scrolling() {
            // The first frame of a scroll starts it off; after that, real time
            // (capped, so a stall doesn't skip the whole slide).
            let dt = self
                .last_frame
                .map_or(1.0 / 120.0, |t| (now - t).as_secs_f32().min(0.05));
            ui.advance_scroll(dt);
        }
        let animating = ui.is_scrolling();
        self.last_frame = animating.then_some(now);
        animating
    }
}

/// Each window's scrollbar: shown after the window scrolls, then faded out.
#[derive(Default)]
pub struct ScrollbarFade {
    /// Each window's last seen scroll serial, and when it changed.
    seen: HashMap<GridId, (u64, Option<Instant>)>,
    /// Wakes the view when a shown scrollbar starts to fade, and when.
    task: Option<Task<()>>,
    due: Option<Instant>,
    /// From the last frame, for external windows drawn in docks: the
    /// scrollbars showing.
    shown: HashMap<GridId, f32>,
}

/// What [`ScrollbarFade::retime`] wants done with the fade timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    /// Nothing to wake for: drop the timer.
    Cancel,
    /// The running timer already wakes then.
    Keep,
    /// Wake at this moment.
    At(Instant),
}

/// The scrollbars of a frame.
pub struct Opacity {
    /// How visible each window's scrollbar is.
    pub alpha: HashMap<GridId, f32>,
    /// Whether any is fading, so frames keep coming until it's gone.
    pub fading: bool,
    /// Otherwise when the next fade starts (fully shown needs no frames
    /// until then).
    pub fade_at: Option<Instant>,
}

impl ScrollbarFade {
    /// The window moved to another Neovim: forget the last one's scroll
    /// serials, so a grid id the new one reuses is seen afresh.
    pub fn new_session(&mut self) {
        self.seen.clear();
    }

    /// The scrollbars showing in the last frame.
    pub fn shown(&self) -> &HashMap<GridId, f32> {
        &self.shown
    }

    /// How visible each window's scrollbar is at `now`: fully for a moment
    /// after the window scrolls, then fading out. Kept as [`Self::shown`].
    pub fn opacity(&mut self, scroll: &HashMap<GridId, WindowScroll>, now: Instant) -> Opacity {
        self.seen.retain(|grid, _| scroll.contains_key(grid));
        let mut out = HashMap::new();
        let mut fading = false;
        let mut fade_at: Option<Instant> = None;
        for (&grid, scroll) in scroll {
            let seen = self.seen.entry(grid).or_insert((scroll.serial, None));
            if seen.0 != scroll.serial {
                *seen = (scroll.serial, Some(now));
            }
            let Some(at) = seen.1 else { continue };
            // Compared as instants, so the timer for `start` always lands
            // in the fade.
            let start = at + Duration::from_secs_f32(SHOW);
            if now < start {
                out.insert(grid, 1.0);
                fade_at = Some(fade_at.map_or(start, |s| s.min(start)));
                continue;
            }
            let t = (now - at).as_secs_f32();
            let alpha = (1.0 - (t - SHOW) / FADE).min(1.0);
            if alpha > 0.0 {
                out.insert(grid, alpha);
                // Keep drawing until it has faded out.
                fading = true;
            } else {
                seen.1 = None;
            }
        }
        self.shown = out.clone();
        Opacity {
            alpha: out,
            fading,
            fade_at,
        }
    }

    /// Wake the view when a scrollbar starts to fade, keeping the timer
    /// already set for that moment.
    pub fn wake_for_fade<T: 'static>(&mut self, at: Option<Instant>, cx: &mut Context<T>) {
        match self.retime(at) {
            Wake::Keep => {}
            Wake::Cancel => self.task = None,
            Wake::At(at) => {
                self.task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(at.saturating_duration_since(Instant::now()))
                        .await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                }));
            }
        }
    }

    /// What to do with the fade timer to wake at `at`.
    fn retime(&mut self, at: Option<Instant>) -> Wake {
        if self.due == at {
            return Wake::Keep;
        }
        self.due = at;
        at.map_or(Wake::Cancel, Wake::At)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn windows(serials: &[(GridId, u64)]) -> HashMap<GridId, WindowScroll> {
        serials
            .iter()
            .map(|&(grid, serial)| {
                let mut scroll = WindowScroll::default();
                scroll.serial = serial;
                (grid, scroll)
            })
            .collect()
    }

    #[test]
    fn a_wheel_notch_is_three_rows_or_six_columns() {
        let cell = (px(8.), px(16.));
        let notch = LINES_PER_NOTCH;
        assert_eq!(
            wheel_distance(ScrollDelta::Lines(point(0., -notch)), cell),
            (3.0, 0.0, false)
        );
        assert_eq!(
            wheel_distance(ScrollDelta::Lines(point(-notch, 0.)), cell),
            (0.0, 6.0, false)
        );
        // Pixels are cells, in the grid's own cell size.
        assert_eq!(
            wheel_distance(ScrollDelta::Pixels(point(px(16.), px(-32.))), cell),
            (2.0, -2.0, true)
        );
    }

    #[test]
    fn small_movements_add_up_to_notches() {
        let mut input = ScrollInput::default();
        // Half a notch each.
        assert_eq!(input.notches(1.5, 0.0), (0, 0));
        assert_eq!(input.notches(1.5, 0.0), (-1, 0));
        assert_eq!(input.notches(1.5, 0.0), (0, 0));
        // Going back uses up the half left over before going up.
        assert_eq!(input.notches(-3.0, -12.0), (0, 2));
        assert_eq!(input.notches(-1.5, 0.0), (1, 0));
    }

    fn wheel_maps(keys: &[&str]) -> WheelMaps {
        let keys = keys.iter().map(|k| rmpv::Value::from(*k)).collect();
        WheelMaps::decode(&[rmpv::Value::Array(keys)]).unwrap()
    }

    #[test]
    fn with_no_wheel_mapped_everything_scrolls_smoothly() {
        let mut input = ScrollInput::default();
        let none = WheelMaps::default();
        assert_eq!(
            input.take_mapped(none, "", 3.0, -6.0),
            (vec![], (3.0, -6.0))
        );
        assert_eq!(
            input.take_mapped(none, "C", -1.5, 0.0),
            (vec![], (-1.5, 0.0))
        );
        // Nor did it touch the notch remainder plain wheel events use.
        assert_eq!(input.notches(1.5, 0.0), (0, 0));
    }

    #[test]
    fn a_mapped_wheel_goes_to_neovim_in_whole_notches() {
        let mut input = ScrollInput::default();
        let maps = wheel_maps(&["down"]);
        assert_eq!(
            input.take_mapped(maps, "", 6.0, 0.0),
            (vec![("down", 2)], (0.0, 0.0))
        );
        // A trackpad's small movements add up to a notch, and are taken
        // even before they do.
        assert_eq!(input.take_mapped(maps, "", 1.5, 0.0), (vec![], (0.0, 0.0)));
        assert_eq!(
            input.take_mapped(maps, "", 1.5, 0.0),
            (vec![("down", 1)], (0.0, 0.0))
        );
        // Up isn't mapped, nor is down with Shift: those scroll smoothly.
        assert_eq!(
            input.take_mapped(maps, "", -3.0, 0.0),
            (vec![], (-3.0, 0.0))
        );
        assert_eq!(input.take_mapped(maps, "S", 3.0, 0.0), (vec![], (3.0, 0.0)));
    }

    #[test]
    fn a_wheel_mapped_with_modifiers_needs_them_held() {
        let mut input = ScrollInput::default();
        let maps = wheel_maps(&["C-up", "S-right"]);
        assert_eq!(
            input.take_mapped(maps, "C", -3.0, 0.0),
            (vec![("up", 1)], (0.0, 0.0))
        );
        assert_eq!(
            input.take_mapped(maps, "", -3.0, 0.0),
            (vec![], (-3.0, 0.0))
        );
        assert_eq!(
            input.take_mapped(maps, "CS", -3.0, 0.0),
            (vec![], (-3.0, 0.0))
        );
        // Only the mapped axis is taken; the other still scrolls.
        assert_eq!(
            input.take_mapped(maps, "S", 3.0, 12.0),
            (vec![("right", 2)], (3.0, 0.0))
        );
    }

    #[test]
    fn a_scrolled_window_shows_its_bar_then_fades() {
        let start = Instant::now();
        let mut bars = ScrollbarFade::default();
        // The first sight of a window doesn't show its bar.
        let o = bars.opacity(&windows(&[(2, 1)]), start);
        assert!(o.alpha.is_empty() && !o.fading && o.fade_at.is_none());

        let o = bars.opacity(&windows(&[(2, 2)]), start);
        assert_eq!(o.alpha.get(&2), Some(&1.0));
        assert!(!o.fading);
        assert_eq!(o.fade_at, Some(start + Duration::from_secs_f32(SHOW)));
        assert_eq!(bars.shown().get(&2), Some(&1.0));

        let o = bars.opacity(&windows(&[(2, 2)]), start + ms(950));
        let alpha = o.alpha[&2];
        assert!(o.fading && alpha > 0.4 && alpha < 0.6, "{alpha}");
        assert_eq!(o.fade_at, None);

        let o = bars.opacity(&windows(&[(2, 2)]), start + ms(1100));
        assert!(o.alpha.is_empty() && !o.fading);
        assert!(bars.shown().is_empty());
    }

    #[test]
    fn a_new_session_sees_reused_grids_afresh() {
        let start = Instant::now();
        let mut bars = ScrollbarFade::default();
        bars.opacity(&windows(&[(2, 1)]), start);
        bars.new_session();
        // The new Neovim's grid 2 is at another serial: its first sight
        // doesn't show a bar, as for any window.
        let o = bars.opacity(&windows(&[(2, 7)]), start + ms(10));
        assert!(o.alpha.is_empty() && !o.fading && o.fade_at.is_none());
        // Its first scroll does.
        let o = bars.opacity(&windows(&[(2, 8)]), start + ms(20));
        assert_eq!(o.alpha.get(&2), Some(&1.0));
    }

    #[test]
    fn the_fade_timer_is_kept_for_the_same_moment() {
        let start = Instant::now();
        let mut bars = ScrollbarFade::default();
        assert_eq!(bars.retime(None), Wake::Keep);
        assert_eq!(bars.retime(Some(start)), Wake::At(start));
        assert_eq!(bars.retime(Some(start)), Wake::Keep);
        assert_eq!(bars.retime(Some(start + ms(10))), Wake::At(start + ms(10)));
        assert_eq!(bars.retime(None), Wake::Cancel);
    }
}
