//! The size the first window settled at last time, so the next launch's
//! Neovim starts at it (#210).
//!
//! The first window's Neovim is started and attached before the window
//! opens (see [`crate::editor::Prestart`]), at a grid size worked out from
//! the default font and a guess at the window's decorations. The user's
//! config then sets `guifont` or `linespace` while it attaches, and the
//! window manager may give the window another size (maximized, tiled, or
//! no client-side decorations on X11 without a compositor). Either way the
//! first screen waits for a resize, and windows the config or a session
//! plugin laid out at `VimEnter` were sized for the wrong grid (#184).
//!
//! So once the first window has settled (Neovim has drawn at the size
//! asked for, in the font its config chose), what it settled at is kept
//! in `last-size.json` in the app's state folder, beside `layout.json`: the
//! size the window was opened at and the size it showed at, Neovim's grid
//! there, and the cell size with the `guifont` and `linespace` that gave
//! it. The next launch starts Neovim at that grid when the window opens at
//! the same size, or works the grid out from the stored cell size when it
//! doesn't. Nothing stored, or a file that can't be read, falls back to the
//! default font's guess. A stale entry costs what a wrong guess always
//! did: one resize once the window shows.
//!
//! Only the window's first settled state is kept, once per launch and only
//! when it changed: that is what predicts the next launch, which opens at
//! the same size. Resizing the window by hand, or zooming, later in the
//! session doesn't.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Pixels, Size, px, size};
use serde_json::{Value, json};

use crate::renderer::cells_in;

/// How long a window waits for the window manager to give it the size it
/// gave it last time (see [`Placement`]), once Neovim has drawn.
pub const PLACEMENT_WAIT: Duration = Duration::from_millis(250);

/// Bumped when the format changes: an older or newer file is ignored.
const VERSION: u64 = 1;

/// What the first window settled at.
#[derive(Debug, Clone, PartialEq)]
pub struct LastSize {
    /// The content size the window was opened at (asked for).
    pub opened: Size<Pixels>,
    /// The content size it showed at, once the window manager had placed
    /// it.
    pub shown: Size<Pixels>,
    /// Neovim's grid, in columns and rows.
    pub grid: (u64, u64),
    /// The editor font's cell size.
    pub cell: Size<Pixels>,
    /// The `guifont` and `linespace` that gave `cell`, unzoomed.
    pub guifont: String,
    pub linespace: i64,
}

/// The file it's kept in, beside the saved layout.
fn state_file() -> Option<PathBuf> {
    gui_model::layout::state_dir().map(|d| d.join("last-size.json"))
}

/// Read what was kept. `None` when nothing was, or it can't be used.
pub fn load() -> Option<LastSize> {
    let file = state_file()?;
    let text = std::fs::read_to_string(&file).ok()?;
    let last = parse(&text);
    if last.is_none() {
        log::warn!(
            "ignoring {}: not a size this version can use",
            file.display()
        );
    }
    last
}

/// Keep `last`, replacing what was kept. Blocks on the file system: call
/// it off the UI thread.
pub fn save(last: &LastSize) {
    let Some(file) = state_file() else {
        return;
    };
    // Written beside it and renamed over it, so a launch never reads half
    // a file.
    let tmp = file.with_extension("json.tmp");
    let saved = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| std::fs::write(&tmp, to_json(last)))
        .and_then(|_| std::fs::rename(&tmp, &file));
    match saved {
        Ok(()) => log::info!(
            "kept the window's size for next time: {}x{} cells",
            last.grid.0,
            last.grid.1
        ),
        Err(err) => log::warn!("could not save {}: {err}", file.display()),
    }
}

fn to_json(last: &LastSize) -> String {
    let pair = |s: Size<Pixels>| json!([f32::from(s.width), f32::from(s.height)]);
    json!({
        "version": VERSION,
        "opened": pair(last.opened),
        "shown": pair(last.shown),
        "grid": [last.grid.0, last.grid.1],
        "cell": pair(last.cell),
        "guifont": last.guifont,
        "linespace": last.linespace,
    })
    .to_string()
}

/// The kept size in a file's text, if every part of it is there and
/// sensible: anything else is treated as nothing kept.
fn parse(text: &str) -> Option<LastSize> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("version")?.as_u64()? != VERSION {
        return None;
    }
    let pair = |key: &str, max: f64| -> Option<Size<Pixels>> {
        let [w, h] = v.get(key)?.as_array()?.as_slice() else {
            return None;
        };
        let (w, h) = (w.as_f64()?, h.as_f64()?);
        let ok = |n: f64| n.is_finite() && n >= 1. && n <= max;
        (ok(w) && ok(h)).then(|| size(px(w as f32), px(h as f32)))
    };
    let [cols, rows] = v.get("grid")?.as_array()?.as_slice() else {
        return None;
    };
    let (cols, rows) = (cols.as_u64()?, rows.as_u64()?);
    let cells = 1..=10_000;
    if !cells.contains(&cols) || !cells.contains(&rows) {
        return None;
    }
    Some(LastSize {
        opened: pair("opened", 100_000.)?,
        shown: pair("shown", 100_000.)?,
        grid: (cols, rows),
        cell: pair("cell", 1_000.)?,
        guifont: v.get("guifont")?.as_str()?.to_string(),
        linespace: v.get("linespace")?.as_i64()?,
    })
}

/// Whether two window sizes are the same, to the pixel.
fn same(a: Size<Pixels>, b: Size<Pixels>) -> bool {
    let close = |a: Pixels, b: Pixels| (f32::from(a) - f32::from(b)).abs() < 0.5;
    close(a.width, b.width) && close(a.height, b.height)
}

/// The grid size to start a window's Neovim at, before the window has
/// opened: what it settled at last time if the window opens at the same
/// size (`opened`), otherwise what fits in `area` (its grid area, as far
/// as can be told before it opens) at the last cell size, or at `cell`
/// (the default font's) with nothing kept.
pub fn start_grid(
    last: Option<&LastSize>,
    opened: Size<Pixels>,
    area: Size<Pixels>,
    cell: Size<Pixels>,
) -> (u64, u64) {
    match last {
        Some(last) if same(last.opened, opened) => last.grid,
        Some(last) => cells_in(area, last.cell),
        None => cells_in(area, cell),
    }
}

/// The grid size for a window that has shown with a content size of
/// `shown`: what it settled at last time if that's the size it settled at,
/// otherwise what fits in `area` (its grid area now) at the last cell
/// size, or at `cell` with nothing kept. This is before the user's config
/// has set the font, and before it has opened the docks and status bar,
/// which the kept grid allows for.
pub fn shown_grid(
    last: Option<&LastSize>,
    shown: Size<Pixels>,
    area: Size<Pixels>,
    cell: Size<Pixels>,
) -> (u64, u64) {
    match last {
        Some(last) if same(last.shown, shown) => last.grid,
        Some(last) => cells_in(area, last.cell),
        None => cells_in(area, cell),
    }
}

/// The first window's launch size, from opening until it has settled:
/// what it settled at last time, the wait for the window manager (see
/// [`Placement`]), and watching for what it settles at this time. The
/// editor drops it once [`FirstWindow::done`].
pub struct FirstWindow {
    kept: Option<LastSize>,
    /// The window's content size when it opened.
    opened: Size<Pixels>,
    placement: Option<Placement>,
    /// What it settles at hasn't been kept yet.
    watching: bool,
    /// Looks for it settling (see `Editor::watch_settling`).
    pub watch: Option<gpui::Task<()>>,
}

/// What the editor knows now, for [`FirstWindow::settled`].
pub struct Now<'a> {
    /// Neovim is attached, unzoomed, its font is resolved for its
    /// `guifont` and `linespace`, and its grid is the size asked for with
    /// no resize in flight.
    pub steady: bool,
    /// Neovim's grid, none before its first screen.
    pub grid: Option<(u64, u64)>,
    /// The window's content size.
    pub shown: Size<Pixels>,
    pub cell: Size<Pixels>,
    pub guifont: &'a str,
    pub linespace: i64,
}

impl FirstWindow {
    /// For a window opening with a content size of `opened`, with what the
    /// first window settled at last time, if anything was kept.
    pub fn new(kept: Option<LastSize>, opened: Size<Pixels>) -> Self {
        FirstWindow {
            placement: Placement::expected(kept.as_ref(), opened),
            kept,
            opened,
            watching: true,
            watch: None,
        }
    }

    /// Whether anything was kept.
    pub fn has_kept(&self) -> bool {
        self.kept.is_some()
    }

    /// The grid to start Neovim at: see [`start_grid`].
    pub fn start_grid(&self, area: Size<Pixels>, cell: Size<Pixels>) -> (u64, u64) {
        start_grid(self.kept.as_ref(), self.opened, area, cell)
    }

    /// The grid for the window shown at `shown`: see [`shown_grid`].
    pub fn shown_grid(
        &self,
        shown: Size<Pixels>,
        area: Size<Pixels>,
        cell: Size<Pixels>,
    ) -> (u64, u64) {
        shown_grid(self.kept.as_ref(), shown, area, cell)
    }

    /// Whether to leave Neovim's size alone for now: see
    /// [`Placement::wait`]. Once it's [`Wait::No`], it stays so.
    pub fn wait(&mut self, viewport: Size<Pixels>, ready: bool, now: Instant) -> Wait {
        let Some(placement) = &mut self.placement else {
            return Wait::No;
        };
        let wait = placement.wait(viewport, ready, now);
        if wait == Wait::No {
            self.placement = None;
        }
        wait
    }

    /// Whether it's still to be seen what the window settles at.
    pub fn watching(&self) -> bool {
        self.watching
    }

    /// What the window has settled at, if it has, from what the editor
    /// knows `now`. Not while it waits for the window manager, whose size
    /// is the one to keep.
    pub fn settled(&self, now: Now) -> Option<LastSize> {
        if !self.watching || self.placement.is_some() || !now.steady {
            return None;
        }
        Some(LastSize {
            opened: self.opened,
            shown: now.shown,
            grid: now.grid?,
            cell: now.cell,
            guifont: now.guifont.to_string(),
            linespace: now.linespace,
        })
    }

    /// The window settled at `settled`: what to save, if it isn't what was
    /// kept. Nothing more is watched for.
    pub fn keep(&mut self, settled: LastSize) -> Option<LastSize> {
        self.watching = false;
        if self.kept.as_ref() == Some(&settled) {
            return None;
        }
        self.kept = Some(settled.clone());
        Some(settled)
    }

    /// Whether there's nothing left to do: it settled, and no wait for the
    /// window manager is pending.
    pub fn done(&self) -> bool {
        !self.watching && self.placement.is_none()
    }
}

/// A window whose window manager resized it last time (maximized, tiled)
/// draws its first frames at the size it asked for, before the window
/// manager's resize arrives. Neovim started at the size the window
/// settled at last time, so resizing it to those first frames, and back
/// once the window manager's size arrives, would undo what that was for:
/// a session's splits shrink from the right and grow back unevenly (#184).
/// So while the window is still at the size it opened at, the resize waits
/// for the window manager, for up to [`PLACEMENT_WAIT`] once Neovim has
/// drawn, and then for a frame laid out at the new size, since the grid
/// area is measured from the last frame's layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    opened: Size<Pixels>,
    until: Option<Instant>,
    /// The window has left the size it opened at.
    placed: bool,
}

/// What [`Placement::wait`] decided.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wait {
    /// Size Neovim to the window: it's been placed, or the wait is over.
    No,
    /// Don't resize Neovim yet.
    Yes,
    /// Don't yet, and draw another frame: the window has just been
    /// placed, and this frame's grid area is from the last frame's layout.
    Frame,
    /// Don't, and look again at this time (the wait has just started).
    Until(Instant),
}

impl Placement {
    /// A placement to wait for, if the window opens at the size it opened
    /// at last time (`opened`), and showed at another.
    pub fn expected(last: Option<&LastSize>, opened: Size<Pixels>) -> Option<Self> {
        let last = last?;
        (same(last.opened, opened) && !same(last.shown, opened)).then_some(Placement {
            opened,
            until: None,
            placed: false,
        })
    }

    /// Whether to wait at `now`, with the window's content at `viewport`,
    /// and Neovim `ready` to be resized (attached, with a screen).
    pub fn wait(&mut self, viewport: Size<Pixels>, ready: bool, now: Instant) -> Wait {
        if !same(viewport, self.opened) {
            if self.placed {
                return Wait::No;
            }
            self.placed = true;
            return Wait::Frame;
        }
        if !ready {
            return Wait::Yes;
        }
        match self.until {
            Some(until) if now >= until => Wait::No,
            Some(_) => Wait::Yes,
            None => {
                let until = now + PLACEMENT_WAIT;
                self.until = Some(until);
                Wait::Until(until)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(steady: bool, shown: Size<Pixels>) -> Now<'static> {
        Now {
            steady,
            grid: Some((320, 88)),
            shown,
            cell: size(px(8.), px(17.)),
            guifont: "DejaVu Sans Mono:h10",
            linespace: 1,
        }
    }

    #[test]
    fn the_first_settled_state_is_kept_once_if_it_changed() {
        let opened = size(px(1100.), px(700.));
        let maximized = size(px(2560.), px(1560.));
        // Nothing kept: it settles maximized, and that's saved.
        let mut first = FirstWindow::new(None, opened);
        assert!(first.settled(now(false, maximized)).is_none());
        let settled = first.settled(now(true, maximized)).unwrap();
        assert_eq!(settled, kept());
        assert_eq!(first.keep(settled), Some(kept()));
        assert!(first.done());
        // Watched no more: a later resize by hand isn't kept.
        assert!(first.settled(now(true, opened)).is_none());

        // The next launch settles the same: nothing is saved. Not while
        // it waits for the window manager, nor before Neovim has a screen.
        let mut next = FirstWindow::new(Some(kept()), opened);
        assert!(first_wait_pending(&next));
        assert!(next.settled(now(true, opened)).is_none());
        let t = Instant::now();
        assert_eq!(next.wait(maximized, true, t), Wait::Frame);
        assert_eq!(next.wait(maximized, true, t), Wait::No);
        let no_screen = Now {
            grid: None,
            ..now(true, maximized)
        };
        assert!(next.settled(no_screen).is_none());
        let settled = next.settled(now(true, maximized)).unwrap();
        assert_eq!(next.keep(settled), None);
        assert!(next.done());
    }

    fn first_wait_pending(first: &FirstWindow) -> bool {
        first.placement.is_some() && !first.done()
    }

    #[test]
    fn a_resize_waits_for_the_window_manager_as_last_time() {
        let last = kept();
        let opened = size(px(1100.), px(700.));
        let mut p = Placement::expected(Some(&last), opened).unwrap();
        let now = Instant::now();
        // Neovim hasn't drawn: nothing to resize, and the wait not begun.
        assert_eq!(p.wait(opened, false, now), Wait::Yes);
        // It has: wait, and look again when the wait is over.
        let until = now + PLACEMENT_WAIT;
        assert_eq!(p.wait(opened, true, now), Wait::Until(until));
        assert_eq!(
            p.wait(opened, true, now + Duration::from_millis(10)),
            Wait::Yes
        );
        // It didn't this time: resize once the wait is over.
        assert_eq!(p.clone().wait(opened, true, until), Wait::No);
        // The window manager maximized it: lay out at that size, then
        // resize.
        assert_eq!(p.wait(last.shown, true, now), Wait::Frame);
        assert_eq!(p.wait(last.shown, true, now), Wait::No);
    }

    #[test]
    fn no_wait_without_a_window_manager_resize_last_time() {
        let opened = size(px(1100.), px(700.));
        assert_eq!(Placement::expected(None, opened), None);
        // Last time it showed at the size it asked for.
        let last = LastSize {
            shown: opened,
            ..kept()
        };
        assert_eq!(Placement::expected(Some(&last), opened), None);
        // It opens at another size this time.
        assert_eq!(
            Placement::expected(Some(&kept()), size(px(900.), px(700.))),
            None
        );
    }

    fn kept() -> LastSize {
        LastSize {
            opened: size(px(1100.), px(700.)),
            shown: size(px(2560.), px(1560.)),
            grid: (320, 88),
            cell: size(px(8.), px(17.)),
            guifont: "DejaVu Sans Mono:h10".into(),
            linespace: 1,
        }
    }

    #[test]
    fn what_is_saved_reads_back() {
        let last = kept();
        assert_eq!(parse(&to_json(&last)), Some(last));
    }

    #[test]
    fn a_corrupt_or_foreign_file_is_nothing_kept() {
        let good = to_json(&kept());
        assert!(parse("").is_none());
        assert!(parse("{").is_none());
        assert!(parse(&good[..good.len() / 2]).is_none());
        assert!(parse("[1, 2]").is_none());
        let with = |key: &str, value: Value| {
            let mut v: Value = serde_json::from_str(&good).unwrap();
            v[key] = value;
            parse(&v.to_string())
        };
        assert!(with("version", json!(2)).is_none());
        assert!(with("grid", json!([0, 40])).is_none());
        assert!(with("grid", json!([80])).is_none());
        assert!(with("grid", json!([80, -1])).is_none());
        assert!(with("grid", json!([1_000_000, 40])).is_none());
        assert!(with("cell", json!([0, 17])).is_none());
        assert!(with("cell", json!([8, "17"])).is_none());
        assert!(with("shown", Value::Null).is_none());
        assert!(with("guifont", json!(3)).is_none());
        assert!(with("linespace", json!(1.5)).is_none());
        // Something it doesn't know about is fine.
        assert_eq!(with("later", json!(true)), Some(kept()));
    }

    #[test]
    fn the_same_window_size_starts_at_the_kept_grid() {
        // Last time the window opened at 1100x700 and the window manager
        // maximized it; the config set a smaller font and opened a dock.
        let last = kept();
        let area = size(px(1080.), px(640.));
        let default_cell = size(px(9.), px(18.));
        let grid = start_grid(Some(&last), size(px(1100.), px(700.)), area, default_cell);
        assert_eq!(grid, (320, 88));
        // Once it shows at the size it showed at last time, that's still it.
        let shown = shown_grid(Some(&last), size(px(2560.), px(1560.)), area, default_cell);
        assert_eq!(shown, (320, 88));
    }

    #[test]
    fn another_window_size_uses_the_kept_cell() {
        let last = kept();
        let area = size(px(800.), px(510.));
        let default_cell = size(px(9.), px(18.));
        // 800 / 8 and 510 / 17: the config's font, not the default's.
        let grid = start_grid(Some(&last), size(px(820.), px(570.)), area, default_cell);
        assert_eq!(grid, (100, 30));
        // The window manager didn't maximize it this time.
        let shown = shown_grid(Some(&last), size(px(1100.), px(700.)), area, default_cell);
        assert_eq!(shown, (100, 30));
    }

    #[test]
    fn nothing_kept_uses_the_default_font() {
        let area = size(px(1080.), px(640.));
        let cell = size(px(9.), px(18.));
        let opened = size(px(1100.), px(700.));
        assert_eq!(start_grid(None, opened, area, cell), (120, 35));
        assert_eq!(shown_grid(None, opened, area, cell), (120, 35));
    }
}
