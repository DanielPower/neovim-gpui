//! Pacing for the app's own animations.
//!
//! GPUI's per-window frame caps are off (see `windows.rs`), so input and
//! Neovim's redraws draw at the display's rate. Animations the app runs by
//! itself are capped here instead.

use std::time::Duration;

/// How often the app's own animations draw while capped: smooth scrolling
/// and scrollbar fades in Low Power mode and in background windows (see
/// [`next_frame`]), and the indeterminate progress bar always.
pub const CAPPED_FPS: f32 = 30.0;

/// How much earlier than 1/30 s the timer for a capped animation frame fires.
const CAPPED_SLACK: Duration = Duration::from_millis(4);

/// When to draw the next frame of one of the app's own animations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Frame {
    /// At the display's next frame.
    Next,
    /// After this long.
    After(Duration),
}

/// Windows aren't throttled (see `windows.rs`), so frames for input and
/// Neovim's redraws come as fast as the display allows. The app's own
/// animations are capped instead, in Low Power mode and in windows in the
/// background. They step by elapsed time, so capped they only show fewer
/// frames.
pub fn next_frame(power: gpui::PowerMode, window_active: bool) -> Frame {
    if power == gpui::PowerMode::LowPower || !window_active {
        // The frame is drawn at the display's next refresh after the timer,
        // so a full 1/30 s would usually miss the refresh it lands on and
        // wait for one more (about 20 fps at 60 Hz). Wake a little early.
        Frame::After(Duration::from_secs_f32(1.0 / CAPPED_FPS) - CAPPED_SLACK)
    } else {
        Frame::Next
    }
}

#[cfg(test)]
mod tests {
    use super::{Frame, next_frame};
    use gpui::PowerMode;
    use std::time::Duration;

    #[test]
    fn animations_are_capped_in_low_power_and_in_the_background() {
        let capped = Frame::After(Duration::from_secs_f32(1.0 / 30.0) - Duration::from_millis(4));
        for power in [
            PowerMode::Unknown,
            PowerMode::Balanced,
            PowerMode::HighPower,
        ] {
            assert_eq!(next_frame(power, true), Frame::Next);
            assert_eq!(next_frame(power, false), capped);
        }
        assert_eq!(next_frame(PowerMode::LowPower, true), capped);
        assert_eq!(next_frame(PowerMode::LowPower, false), capped);
    }
}
