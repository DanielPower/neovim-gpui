//! Sizing Neovim's grids to the window: the size a new Neovim attaches at,
//! once the window has its real size (#184), keeping to one
//! `nvim_ui_try_resize` in flight (#5), not waiting on a Neovim the window
//! has left (#78), holding the last frame while Neovim lays its windows out
//! again, keeping a restored session's proportions through the first
//! resize (#184), and the sizes asked for external windows' grids. The decisions
//! here are pure; the editor sends the requests and runs the timers.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use nvim_ui::redraw::GridId;

/// How long to wait for Neovim to lay its windows out again at the size
/// asked for, before drawing what it has.
pub const HOLD_FOR_LAYOUT: Duration = Duration::from_millis(150);

/// How long a new window's Neovim waits to attach for the window to show
/// at its real size, before attaching at the size the window asked for.
/// See [`Sizing::hold_attach`].
pub const ATTACH_HOLD: Duration = Duration::from_millis(150);

/// Where a Neovim waiting to attach is sent the grid size to attach at.
pub type AttachSize = async_channel::Sender<(u64, u64)>;

/// A channel for a Neovim to wait on for its attach size (see
/// [`Sizing::hold_attach`]). It attaches at the size it was started with if
/// the sender goes away unused.
pub fn attach_channel() -> (AttachSize, async_channel::Receiver<(u64, u64)>) {
    async_channel::bounded(1)
}

/// How one view sizes Neovim's grids.
#[derive(Debug)]
pub struct Sizing {
    /// The grid size we last asked Neovim for, so we only send changes.
    requested: (u64, u64),
    /// Keeps to one resize request in flight (see [`Sizing::want`]).
    resizes: Resizes,
    /// While Neovim lays its windows out again for a new number of strip
    /// bands (a split above or below another), the last frame is shown
    /// instead of one with no room for the new strip, until this deadline.
    hold_until: Option<Instant>,
    /// Neovim was attached before the window was laid out (a `Prestart`):
    /// hold its first screen until it's the size the window asks for.
    hold_first_screen: bool,
    /// The size last asked for each external window's grid.
    external: HashMap<GridId, (u64, u64)>,
    /// A Neovim waiting to attach (see [`Sizing::hold_attach`]).
    attach: Option<AttachSize>,
    /// The window has drawn a frame, so it has its real size.
    shown: bool,
    /// Whether the first resize keeps a session's proportions.
    first_resize: FirstResize,
}

/// Until Neovim is ready for the window's size (see [`Sizing::want`]),
/// whether a session was loaded as it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstResize {
    Pending { session: bool },
    Done,
}

impl Sizing {
    /// Neovim starts (or attached) at `size`.
    pub fn new(size: (u64, u64)) -> Self {
        Sizing {
            requested: size,
            resizes: Resizes::default(),
            hold_until: None,
            hold_first_screen: false,
            external: HashMap::new(),
            attach: None,
            shown: false,
            first_resize: FirstResize::Pending { session: false },
        }
    }

    /// A Neovim is waiting on `attach` for the grid size to attach at,
    /// which is when it runs the user's config, `-S` and `VimEnter`. Sizing
    /// windows then (a session's splits, a side panel) works on that grid,
    /// and when the window comes out bigger Neovim gives every new column
    /// to the rightmost window (#184). A window manager can give a window
    /// another size than it asked for (maximized, tiled) before it maps
    /// it, so the size goes once the window has drawn its first frame:
    /// X11 draws once the window is mapped, Wayland once it's configured.
    /// Neovim waits no more than [`ATTACH_HOLD`] for it, so a window that
    /// is slow to show (or doesn't draw: hidden, fully covered) costs
    /// startup that much at most, which is why only a launch with `-S`
    /// waits (see `start_neovim`). True if the window has drawn already:
    /// release it now.
    pub fn hold_attach(&mut self, attach: AttachSize) -> bool {
        self.attach = Some(attach);
        self.shown
    }

    /// The window has drawn its first frame.
    pub fn shown(&mut self) {
        self.shown = true;
    }

    /// Send the Neovim waiting to attach `size` (the window's grid area
    /// now). False if none was waiting.
    pub fn release_attach(&mut self, size: (u64, u64)) -> bool {
        let Some(attach) = self.attach.take() else {
            return false;
        };
        // Fails only if that Neovim stopped waiting; then it doesn't matter.
        let _ = attach.try_send(size);
        true
    }

    /// Neovim attached at `size`: the size asked for, which the window's
    /// resizes go from. It may not be the one released, if the hold ran
    /// out first.
    pub fn attached_at(&mut self, size: (u64, u64)) {
        self.attach = None;
        self.requested = size;
    }

    /// Whether Neovim's grid (`neovim_size`, none before its first screen)
    /// is the size last asked for, with no resize in flight.
    pub fn settled(&self, neovim_size: Option<(u64, u64)>) -> bool {
        self.resizes.in_flight.is_none() && neovim_size == Some(self.requested)
    }

    /// The grid size last asked for: the one a new Neovim attaches at.
    pub fn requested(&self) -> (u64, u64) {
        self.requested
    }

    /// The window moved to another Neovim, which attaches at
    /// [`Sizing::requested`]: resizes from here on go to it, whatever the
    /// last one left in flight. The last one's holds and the sizes asked
    /// for its external grids are forgotten, so a hold can't keep the old
    /// frame up over the new Neovim's, and a grid id it reuses at the same
    /// size is still asked for.
    pub fn new_session(&mut self) {
        self.resizes.new_session();
        self.first_resize = FirstResize::Pending { session: false };
        self.hold_until = None;
        self.hold_first_screen = false;
        self.external.clear();
    }

    /// Neovim loaded a session as it started (`-S`, or a session plugin
    /// at `VimEnter`), laying its windows out for the size it started at.
    /// If the window's first size for it turns out to be another one, that
    /// resize keeps the session's proportions (see [`Sizing::want`]). Once
    /// that size is known, a session loaded later changes nothing.
    pub fn session_loaded(&mut self) {
        if let FirstResize::Pending { session } = &mut self.first_resize {
            *session = true;
        }
    }

    /// The window's grid area is `size` cells: the resize to send, if any.
    /// Nothing until `ready` (attached, with a first screen drawn: before
    /// that Neovim has no windows, so no strip bands, and resizing for that
    /// would only be undone once they arrive), when it's the size asked for
    /// already, or while another request is in flight.
    ///
    /// The first `size` once `ready` is the window's real size for this
    /// Neovim. If it isn't the size Neovim started at and a session was
    /// loaded, Neovim would give the whole difference to the last window
    /// (#184), so that resize asks to keep the windows' proportions
    /// ([`Resize::keep_proportions`]). Any other launch, or the same size,
    /// costs nothing more, and later resizes are the user's.
    pub fn want(&mut self, size: (u64, u64), ready: bool) -> Option<Resize> {
        if !ready {
            return None;
        }
        // Nothing is in flight while the first resize is pending, so the
        // one sent here carries `keep_proportions` itself and no follow-up
        // from `answered` (which never keeps them) can stand in for it.
        // The only requests in `resizes` come from here, past this point,
        // or from `answered` after one of those; `new_session` clears the
        // request in flight together with this state. Attaching (the `-S`
        // hold, #202, and the start size, #210) sizes Neovim through
        // `nvim_ui_attach`, and external grids through
        // `nvim_ui_try_resize_grid`, neither of which goes through here.
        if matches!(self.first_resize, FirstResize::Pending { .. }) {
            debug_assert!(self.resizes.in_flight.is_none());
        }
        let session = self.first_resize == FirstResize::Pending { session: true };
        self.first_resize = FirstResize::Done;
        if size == self.requested {
            return None;
        }
        self.requested = size;
        let resize = self.resizes.send(size)?;
        Some(Resize {
            keep_proportions: session,
            ..resize
        })
    }

    /// Neovim answered `resize` (or it couldn't be sent): the size to ask
    /// for next, if the size wanted now isn't the one just sent. Nothing
    /// when not `attached`.
    pub fn answered(&mut self, resize: Resize, attached: bool) -> Option<Resize> {
        let wanted = attached.then_some(self.requested);
        self.resizes.done(resize.session, wanted)
    }

    /// Neovim was attached before the window was laid out (`early`): hold
    /// its first screen until it's the size the window asks for.
    pub fn hold_first_screen(&mut self, early: bool) {
        self.hold_first_screen = early;
    }

    /// Neovim has drawn its first screen (`has_screen`): whether to hold it
    /// now, which happens once if [`Sizing::hold_first_screen`] asked for it.
    pub fn first_screen(&mut self, has_screen: bool) -> bool {
        if self.hold_first_screen && has_screen {
            self.hold_first_screen = false;
            return true;
        }
        false
    }

    /// Hold the last frame for up to [`HOLD_FOR_LAYOUT`] from `now`, if
    /// there is one (`has_frame`). True when it holds: then wake the view
    /// when the hold runs out.
    pub fn hold(&mut self, has_frame: bool, now: Instant) -> bool {
        if !has_frame {
            return false;
        }
        self.hold_until = Some(now + HOLD_FOR_LAYOUT);
        true
    }

    /// Whether to keep showing the last frame at `now`: while a hold lasts
    /// and Neovim's grid (`neovim_size`, none before its first screen)
    /// isn't the size asked for.
    pub fn holding(&self, neovim_size: Option<(u64, u64)>, now: Instant) -> bool {
        self.hold_until.is_some_and(|t| now < t) && neovim_size != Some(self.requested)
    }

    /// A frame was drawn rather than held: the hold is over.
    pub fn end_hold(&mut self) {
        self.hold_until = None;
    }

    /// An external window's grid is drawn in `cells` (columns, rows): the
    /// size to ask for, at least 1x1, unless it was asked for already
    /// (Neovim may not have caught up yet). Sizes for grids that aren't
    /// `live` any more are forgotten.
    pub fn external(
        &mut self,
        grid: GridId,
        (cols, rows): (u64, u64),
        live: impl Fn(&GridId) -> bool,
    ) -> Option<(u64, u64)> {
        let size = (cols.max(1), rows.max(1));
        if self.external.get(&grid) == Some(&size) {
            return None;
        }
        self.external.retain(|g, _| live(g));
        self.external.insert(grid, size);
        Some(size)
    }
}

/// Keeps to one `nvim_ui_try_resize` in flight, sending the latest wanted
/// size when it's answered if that has changed since, so the final size
/// always gets there.
#[derive(Debug, Default)]
struct Resizes {
    /// The size asked for and not answered yet.
    in_flight: Option<(u64, u64)>,
    /// Counts the Neovim sessions the window has had. A request belongs to
    /// the session it was sent in, so one a Neovim we've left never answers
    /// (it hangs after `:connect`) doesn't hold up the next one's.
    session: u64,
}

/// A `nvim_ui_try_resize` to send, and the session it's for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resize {
    pub size: (u64, u64),
    session: u64,
    /// Keep the proportions of the windows a session laid out (see
    /// [`Sizing::want`]).
    pub keep_proportions: bool,
}

impl Resizes {
    /// The size to ask for now that `wanted` is wanted: none while another
    /// request is in flight.
    fn send(&mut self, wanted: (u64, u64)) -> Option<Resize> {
        if self.in_flight.is_some() {
            return None;
        }
        self.in_flight = Some(wanted);
        Some(Resize {
            size: wanted,
            session: self.session,
            keep_proportions: false,
        })
    }

    /// The request in flight in `session` was answered: the size to ask
    /// for next, if the size `wanted` now (none when detached) isn't the
    /// one just sent. An answer from an earlier session changes nothing.
    fn done(&mut self, session: u64, wanted: Option<(u64, u64)>) -> Option<Resize> {
        if session != self.session {
            return None;
        }
        let sent = self.in_flight.take();
        let wanted = wanted.filter(|w| sent != Some(*w))?;
        self.send(wanted)
    }

    /// The window moved to another Neovim: forget the request the last
    /// one hasn't answered.
    fn new_session(&mut self) {
        self.session += 1;
        self.in_flight = None;
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{HOLD_FOR_LAYOUT, Resize, Resizes, Sizing, attach_channel};

    fn sizes(r: Option<Resize>) -> Option<(u64, u64)> {
        r.map(|r| r.size)
    }

    #[test]
    fn resizes_keep_one_in_flight_and_send_the_last_size() {
        let mut r = Resizes::default();
        assert_eq!(sizes(r.send((80, 24))), Some((80, 24)));
        // A drag while the first is in flight sends nothing yet.
        assert_eq!(r.send((81, 24)), None);
        assert_eq!(r.send((82, 25)), None);
        // When it's answered, only the latest size goes.
        assert_eq!(sizes(r.done(0, Some((82, 25)))), Some((82, 25)));
        // Nothing more once Neovim has the size wanted.
        assert_eq!(r.done(0, Some((82, 25))), None);
        assert_eq!(sizes(r.send((90, 30))), Some((90, 30)));
        // Detached meanwhile: nothing is sent, and the next size goes at once.
        assert_eq!(r.done(0, None), None);
        assert_eq!(sizes(r.send((91, 30))), Some((91, 30)));
    }

    #[test]
    fn resizes_after_connect_dont_wait_for_the_old_neovim() {
        let mut r = Resizes::default();
        // The old Neovim hangs and never answers this one.
        let hung = r.send((80, 24)).unwrap();
        assert_eq!(r.send((81, 24)), None);
        // `:connect` moves the window to another Neovim.
        r.new_session();
        // Its first resize goes at once, tagged with the new session.
        let first = r.send((100, 40)).unwrap();
        assert_eq!(first.size, (100, 40));
        assert_ne!(first.session, hung.session);
        assert_eq!(r.send((101, 40)), None);
        // Should the old one answer after all, it's dropped: nothing is
        // sent, and the new session's request stays in flight.
        assert_eq!(r.done(hung.session, Some((102, 40))), None);
        assert_eq!(r.send((102, 40)), None);
        // The new one's answer still sends the latest size.
        let next = r.done(first.session, Some((102, 40))).unwrap();
        assert_eq!(
            next,
            Resize {
                size: (102, 40),
                session: first.session,
                keep_proportions: false,
            }
        );
        assert_eq!(r.done(next.session, Some((102, 40))), None);
    }

    #[test]
    fn sizing_sends_only_changes_once_ready() {
        let mut s = Sizing::new((80, 24));
        // Not attached, or no first screen yet: nothing goes, and the size
        // isn't taken as asked for.
        assert_eq!(s.want((100, 40), false), None);
        assert_eq!(s.requested(), (80, 24));
        // The size Neovim started at needs no resize.
        assert_eq!(s.want((80, 24), true), None);
        let first = s.want((100, 40), true).unwrap();
        assert_eq!(first.size, (100, 40));
        // A drag meanwhile is remembered but waits for the answer.
        assert_eq!(s.want((101, 40), true), None);
        assert_eq!(s.requested(), (101, 40));
        let next = s.answered(first, true).unwrap();
        assert_eq!(next.size, (101, 40));
        // Detached before the answer: nothing more goes.
        assert_eq!(s.answered(next, false), None);
    }

    fn keeps(r: Option<Resize>) -> Option<bool> {
        r.map(|r| r.keep_proportions)
    }

    #[test]
    fn a_session_keeps_its_proportions_through_the_first_resize_only() {
        let mut s = Sizing::new((199, 50));
        // Loaded at VimEnter, before Neovim's first screen.
        s.session_loaded();
        assert_eq!(s.want((160, 50), false), None);
        // The window's real size for it is another one.
        let first = s.want((160, 50), true).unwrap();
        assert_eq!(first.size, (160, 50));
        assert!(first.keep_proportions);
        // The ones after are the user's, whether sent at once or after the
        // first is answered.
        assert_eq!(s.want((150, 50), true), None);
        assert_eq!(keeps(s.answered(first, true)), Some(false));
        let mut s = Sizing::new((199, 50));
        s.session_loaded();
        let first = s.want((160, 50), true).unwrap();
        assert_eq!(s.answered(first, true), None);
        let user = s.want((150, 50), true).unwrap();
        assert!(!user.keep_proportions);
        assert_eq!(s.answered(user, true), None);
        // A session loaded later is left to Neovim.
        s.session_loaded();
        assert_eq!(keeps(s.want((140, 50), true)), Some(false));
    }

    #[test]
    fn a_session_at_the_size_neovim_started_at_needs_nothing() {
        // `-S` waits for the window's size (#202), and #210 starts Neovim
        // at the size the window had last time: no resize at all.
        let mut s = Sizing::new((199, 50));
        s.session_loaded();
        assert_eq!(s.want((199, 50), true), None);
        // So a resize later, by the user, isn't taken as the first.
        assert_eq!(keeps(s.want((160, 50), true)), Some(false));
    }

    #[test]
    fn without_a_session_the_first_resize_is_plain() {
        let mut s = Sizing::new((199, 50));
        assert_eq!(keeps(s.want((160, 50), true)), Some(false));
        // Each Neovim the window has is asked afresh.
        let mut s = Sizing::new((199, 50));
        s.session_loaded();
        s.new_session();
        assert_eq!(keeps(s.want((160, 50), true)), Some(false));
        s.new_session();
        s.session_loaded();
        assert_eq!(keeps(s.want((150, 50), true)), Some(true));
    }

    #[test]
    fn settled_once_neovim_has_the_size_asked_for() {
        let mut s = Sizing::new((134, 35));
        // No screen yet, or a screen at another size.
        assert!(!s.settled(None));
        assert!(!s.settled(Some((80, 24))));
        assert!(s.settled(Some((134, 35))));
        // A resize in flight: not until it's answered and Neovim has it.
        let r = s.want((137, 37), true).unwrap();
        assert!(!s.settled(Some((134, 35))));
        assert!(!s.settled(Some((137, 37))));
        assert_eq!(s.answered(r, true), None);
        assert!(!s.settled(Some((134, 35))));
        assert!(s.settled(Some((137, 37))));
    }

    #[test]
    fn sizing_after_a_new_session_sends_at_once() {
        let mut s = Sizing::new((80, 24));
        let hung = s.want((90, 30), true).unwrap();
        s.new_session();
        // The new Neovim attaches at the size last asked for.
        assert_eq!(s.requested(), (90, 30));
        let first = s.want((100, 40), true).unwrap();
        assert_eq!(s.answered(hung, true), None);
        assert_eq!(s.answered(first, true), None);
    }

    #[test]
    fn a_new_session_forgets_the_holds_and_external_sizes() {
        let now = Instant::now();
        let mut s = Sizing::new((80, 24));
        let live = |_: &u64| true;
        assert_eq!(s.external(2, (40, 10), live), Some((40, 10)));
        assert!(s.hold(true, now));
        // The first Neovim dies before drawing its first screen.
        s.hold_first_screen(true);
        s.new_session();
        assert!(!s.holding(Some((70, 20)), now));
        assert!(!s.first_screen(true));
        // The new Neovim reuses grid 2 at the same size: it's asked for.
        assert_eq!(s.external(2, (40, 10), live), Some((40, 10)));
        // The size the new Neovim attaches at is kept.
        assert_eq!(s.requested(), (80, 24));
    }

    #[test]
    fn attach_waits_for_the_window_to_draw() {
        // Started at the size the window asked for.
        let mut s = Sizing::new((134, 35));
        let (tx, rx) = attach_channel();
        assert!(!s.hold_attach(tx));
        assert!(rx.try_recv().is_err());
        // The window manager made it bigger, and it drew at that size.
        s.shown();
        assert!(s.release_attach((160, 40)));
        assert_eq!(rx.try_recv(), Ok((160, 40)));
        // Once only.
        assert!(!s.release_attach((161, 40)));
        assert!(rx.try_recv().is_err());
        s.attached_at((160, 40));
        assert_eq!(s.requested(), (160, 40));
        // Resizes go from there.
        assert_eq!(s.want((160, 40), true), None);
        // A later Neovim (Retry) attaches at once at the size it has.
        let (tx, rx) = attach_channel();
        assert!(s.hold_attach(tx));
        assert!(s.release_attach((160, 40)));
        assert_eq!(rx.try_recv(), Ok((160, 40)));
    }

    #[test]
    fn a_hold_that_ran_out_resizes_to_the_window() {
        let mut s = Sizing::new((134, 35));
        let (tx, _rx) = attach_channel();
        s.hold_attach(tx);
        // Neovim stopped waiting and attached at the size asked for; the
        // window drew at another size afterwards.
        s.attached_at((134, 35));
        s.shown();
        assert!(!s.release_attach((160, 40)));
        assert_eq!(s.want((160, 40), true).map(|r| r.size), Some((160, 40)));
    }

    #[test]
    fn attach_goes_at_the_size_asked_for_if_no_one_sends_one() {
        let mut s = Sizing::new((134, 35));
        let (tx, rx) = attach_channel();
        s.hold_attach(tx);
        // The window went away before drawing.
        drop(s);
        assert!(rx.try_recv().is_err());
        assert!(rx.is_closed());
    }

    #[test]
    fn first_screen_holds_once_and_only_when_early() {
        let mut s = Sizing::new((80, 24));
        assert!(!s.first_screen(true));
        s.hold_first_screen(true);
        // Not drawn yet: wait for it.
        assert!(!s.first_screen(false));
        assert!(s.first_screen(true));
        assert!(!s.first_screen(true));
        // A later attach that wasn't early clears it.
        s.hold_first_screen(true);
        s.hold_first_screen(false);
        assert!(!s.first_screen(true));
    }

    #[test]
    fn hold_lasts_until_neovim_is_the_size_asked_or_time_runs_out() {
        let now = Instant::now();
        let mut s = Sizing::new((80, 24));
        // Nothing drawn yet to hold.
        assert!(!s.hold(false, now));
        assert!(!s.holding(Some((70, 20)), now));
        assert!(s.hold(true, now));
        assert!(s.holding(Some((70, 20)), now));
        // Before the first screen there's no grid, which isn't the size.
        assert!(s.holding(None, now));
        // Neovim caught up.
        assert!(!s.holding(Some((80, 24)), now));
        // Or it didn't, but the hold ran out.
        let late = now + HOLD_FOR_LAYOUT;
        assert!(!s.holding(Some((70, 20)), late));
        assert!(s.holding(Some((70, 20)), late - Duration::from_millis(1)));
        // A drawn frame ends it.
        s.end_hold();
        assert!(!s.holding(Some((70, 20)), now));
    }

    #[test]
    fn external_sizes_are_asked_once_each() {
        let mut s = Sizing::new((80, 24));
        let live = |_: &u64| true;
        assert_eq!(s.external(2, (40, 10), live), Some((40, 10)));
        // Asked already, whether or not Neovim has caught up.
        assert_eq!(s.external(2, (40, 10), live), None);
        assert_eq!(s.external(2, (41, 10), live), Some((41, 10)));
        // Each grid has its own.
        assert_eq!(s.external(3, (41, 10), live), Some((41, 10)));
        // Never less than a cell.
        assert_eq!(s.external(4, (0, 0), live), Some((1, 1)));
        assert_eq!(s.external(4, (0, 1), live), None);
    }

    #[test]
    fn external_sizes_forget_closed_grids() {
        let mut s = Sizing::new((80, 24));
        assert_eq!(s.external(2, (40, 10), |_| true), Some((40, 10)));
        // Grid 2 closed (and its id comes back for another window): the
        // size is asked again rather than taken as asked already.
        assert_eq!(s.external(3, (30, 5), |g| *g != 2), Some((30, 5)));
        assert_eq!(s.external(2, (40, 10), |_| true), Some((40, 10)));
        // A grid still live keeps its size.
        assert_eq!(s.external(5, (10, 2), |_| true), Some((10, 2)));
        assert_eq!(s.external(2, (40, 10), |_| true), None);
    }
}
