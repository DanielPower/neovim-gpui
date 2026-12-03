//! When a blinking cursor shows, and when to wake the view for the next
//! change. Neovim says how the cursor blinks ('guicursor', in
//! `nvim_ui::ui::CursorStyle`) and [`BlinkClock`] when it last restarted;
//! this decides the phase and keeps the timer that redraws at the edge.

use std::time::{Duration, Instant};

use gpui::{Context, Task};
use nvim_ui::ui::{BlinkClock, CursorBlink, UiState};

/// The cursor blink of one view.
pub struct Blink {
    /// When the cursor last moved or changed shape, or a key was pressed:
    /// blinking restarts from there.
    clock: BlinkClock,
    /// Wakes the view for the next blink.
    task: Option<Task<()>>,
    /// When `task` wakes: the cursor activity it was timed from and
    /// milliseconds after it, so frames in between don't respawn it.
    due: Option<(Instant, u128)>,
}

/// What [`Blink::step`] wants done with the timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    /// The cursor doesn't blink: drop the timer.
    Cancel,
    /// The running timer already wakes for the next change.
    Keep,
    /// Wake after this long.
    After(Duration),
}

impl Blink {
    pub fn new(now: Instant) -> Self {
        Blink {
            clock: BlinkClock::new(now),
            task: None,
            due: None,
        }
    }

    /// Restart the blink, for a key press or the window taking focus.
    pub fn restart(&mut self, now: Instant) {
        self.clock.restart(now);
    }

    /// After a flush: restart the blink only if the cursor moved or changed
    /// shape, not on every redraw (#39).
    pub fn flushed(&mut self, ui: &UiState, now: Instant) {
        self.clock.flushed(ui, now);
    }

    /// Whether the cursor is in its on phase, scheduling a redraw for the
    /// next change. `blink` is how the cursor blinks, `None` when it
    /// doesn't (or the window isn't focused): then it's always on.
    pub fn phase<T: 'static>(&mut self, blink: Option<CursorBlink>, cx: &mut Context<T>) -> bool {
        let (on, wake) = self.step(blink, Instant::now());
        match wake {
            Wake::Cancel => self.task = None,
            Wake::Keep => {}
            Wake::After(wait) => {
                self.task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                }));
            }
        }
        on
    }

    /// The phase at `now`, and what to do with the timer: a new one only
    /// when the next change isn't the one already timed.
    fn step(&mut self, blink: Option<CursorBlink>, now: Instant) -> (bool, Wake) {
        let Some(blink) = blink else {
            self.due = None;
            return (true, Wake::Cancel);
        };
        let since = self.clock.since();
        let elapsed = now.saturating_duration_since(since);
        let (on, wait) = blink.phase(elapsed);
        let due = (since, (elapsed + wait).as_millis());
        if self.due == Some(due) {
            return (on, Wake::Keep);
        }
        self.due = Some(due);
        (on, Wake::After(wait))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLINK: CursorBlink = CursorBlink {
        wait_ms: 700,
        on_ms: 400,
        off_ms: 250,
    };

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_steady_cursor_is_on_with_no_timer() {
        let start = Instant::now();
        let mut blink = Blink::new(start);
        assert_eq!(blink.step(None, start + ms(800)), (true, Wake::Cancel));
    }

    #[test]
    fn frames_before_the_edge_keep_the_timer() {
        let start = Instant::now();
        let mut blink = Blink::new(start);
        assert_eq!(blink.step(Some(BLINK), start), (true, Wake::After(ms(700))));
        assert_eq!(blink.step(Some(BLINK), start + ms(300)), (true, Wake::Keep));
        // At the edge it goes off, and times the next one.
        assert_eq!(
            blink.step(Some(BLINK), start + ms(700)),
            (false, Wake::After(ms(250)))
        );
        assert_eq!(
            blink.step(Some(BLINK), start + ms(950)),
            (true, Wake::After(ms(400)))
        );
    }

    #[test]
    fn a_restart_shows_the_cursor_and_times_again() {
        let start = Instant::now();
        let mut blink = Blink::new(start);
        assert!(!blink.step(Some(BLINK), start + ms(800)).0);
        blink.restart(start + ms(800));
        assert_eq!(
            blink.step(Some(BLINK), start + ms(800)),
            (true, Wake::After(ms(700)))
        );
    }

    #[test]
    fn stopping_the_blink_forgets_the_timer() {
        let start = Instant::now();
        let mut blink = Blink::new(start);
        blink.step(Some(BLINK), start);
        blink.step(None, start + ms(100));
        // Blinking again needs a new timer, though the edge is the same.
        assert_eq!(
            blink.step(Some(BLINK), start + ms(100)),
            (true, Wake::After(ms(600)))
        );
    }

    #[test]
    fn a_redraw_that_leaves_the_cursor_keeps_blinking() {
        let start = Instant::now();
        let ui = UiState::default();
        let mut blink = Blink::new(start);
        blink.flushed(&ui, start);
        // A later flush with the cursor where it was doesn't restart it.
        blink.flushed(&ui, start + ms(800));
        assert!(!blink.step(Some(BLINK), start + ms(800)).0);
    }
}
