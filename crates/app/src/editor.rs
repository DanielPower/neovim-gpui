//! The editor view: owns the embedded Neovim, folds its redraw stream into a
//! [`UiState`], and paints that state with GPUI.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::Either;
use gpui::{
    AsyncWindowContext, Bounds, Context, CursorStyle, DispatchPhase, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, FutureExt as _, Hitbox, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels, Point,
    ScrollEvent, TouchPhase, UTF16Selection, WeakEntity, Window, canvas, div, prelude::*, px,
};
use nvim_ui::gesture::{Axis, Phase, ScrollRequest};
use nvim_ui::redraw::{GridId, Handle, RedrawEvent};
use nvim_ui::ui::{Border, GLOBAL_GRID, UiState};
use nvim_ui::{
    BufferState, GuiNotification, MIN_VERSION, Neovim, NotGui, Notification, SpawnConfig, UiOptions,
};

use crate::animation;
use crate::blink::Blink;
use crate::input::{ALT_IS_META, escape_text, keystroke_to_nvim, mouse_modifiers};
use crate::last_size::{self, FirstWindow};
use crate::menu;
use crate::messages::Messages;
use crate::renderer::{
    FontSettings, Fonts, Frame, GridBox, Layout, MessageRows, Metrics, Strips, TabHit, box_at,
    build_frame, build_grid_frame, hover_metrics, tabline_height,
};
use crate::scrolling::{Opacity, Scrolling, wheel_distance};
use crate::session::Session;
use crate::sizing::{ATTACH_HOLD, AttachSize, HOLD_FOR_LAYOUT, Resize, Sizing, attach_channel};

/// The smallest font zooming out goes to, in points.
const MIN_FONT_SIZE: f32 = 6.0;

/// What Neovim calls a mouse button (`nvim_input_mouse`), if it knows it.
fn button_name(button: MouseButton) -> Option<&'static str> {
    match button {
        MouseButton::Left => Some("left"),
        MouseButton::Right => Some("right"),
        MouseButton::Middle => Some("middle"),
        // The back and forward side buttons: `<X1Mouse>` and `<X2Mouse>`.
        // Neovim ignores them unless they're mapped.
        MouseButton::Navigate(NavigationDirection::Back) => Some("x1"),
        MouseButton::Navigate(NavigationDirection::Forward) => Some("x2"),
    }
}

/// The buttons the editor forwards to Neovim.
pub const MOUSE_BUTTONS: [MouseButton; 5] = [
    MouseButton::Left,
    MouseButton::Right,
    MouseButton::Middle,
    MouseButton::Navigate(NavigationDirection::Back),
    MouseButton::Navigate(NavigationDirection::Forward),
];

/// A side (back or forward) button: held apart from the drag, so pressing
/// one mid-drag doesn't end it, and moving with one held sends no drags.
fn is_side_button(button: MouseButton) -> bool {
    matches!(button, MouseButton::Navigate(_))
}

/// A mouse button being held, and the grid the press landed on. Drags keep
/// reporting against that grid, which is how Neovim resizes splits.
#[derive(Clone, Copy)]
struct MouseDrag {
    button: &'static str,
    grid: GridId,
    last_cell: (i64, i64),
}

/// Neovim's mouse menu (`UiState::mouse_menu`) as the GUI shows it: the
/// entry the keyboard is on, and whether it was answered already.
#[derive(Default)]
struct MouseMenuState {
    /// The menu this is about.
    serial: u64,
    keyboard: crate::context_menu::MenuState,
    /// An entry was picked or the menu cancelled: it's hidden, and nothing
    /// more is sent, until Neovim closes it and shows another.
    answered: bool,
    /// Where the click that closed it landed.
    dismissed_at: Option<Point<Pixels>>,
}

/// Why Neovim isn't running, for the error screen.
struct StartError {
    message: String,
    /// Folders searched for `nvim`, when it wasn't found.
    searched: Vec<std::path::PathBuf>,
    /// A local Neovim couldn't be started: say how to install one. Not
    /// for a server we couldn't reach, where that's no help (#99).
    install_advice: bool,
}

impl StartError {
    /// Starting a local Neovim failed.
    fn new(message: impl Into<String>) -> Self {
        StartError {
            message: message.into(),
            searched: Vec::new(),
            install_advice: true,
        }
    }

    /// Reaching a Neovim server failed.
    fn unreachable(message: impl Into<String>) -> Self {
        StartError {
            install_advice: false,
            ..StartError::new(message)
        }
    }
}

impl From<nvim_ui::SpawnError> for StartError {
    fn from(err: nvim_ui::SpawnError) -> Self {
        match err {
            nvim_ui::SpawnError::NotFound { program, searched } => StartError {
                message: format!("Couldn't find {program}."),
                searched,
                install_advice: true,
            },
            other => StartError::new(other.to_string()),
        }
    }
}

/// A Neovim started and attached by [`start_neovim`], for the editor to
/// take over.
struct Started {
    nvim: Arc<Neovim>,
    notifications: async_channel::Receiver<Notification>,
    /// How attaching went, and the grid size it attached at: the error
    /// screen shows a failure.
    attach: anyhow::Result<(nvim_ui::ApiInfo, (u64, u64))>,
}

/// Find, start and attach to Neovim, off the UI thread: the login shell's
/// environment, `nvim --embed`, and `nvim_ui_attach` (which is when an
/// embedded Neovim runs the user's config). None of it needs the window,
/// except a session's: with `-S` (which lays its windows out for the grid
/// Neovim attaches at), `attach_at` is given (see [`session_hold`]), and
/// once Neovim is ready to attach it waits for the grid size from it (see
/// [`Sizing::hold_attach`]) until `hold()` (a timer for [`ATTACH_HOLD`]) is
/// done. Otherwise, and if no size came, it attaches at `size`. Waiting
/// costs every launch the time the window takes to show, which only a
/// session is worth (#184).
async fn start_neovim<H: Future<Output = ()>>(
    config: SpawnConfig,
    size: (u64, u64),
    attach_at: Option<async_channel::Receiver<(u64, u64)>>,
    hold: impl FnOnce() -> H,
) -> Result<Started, StartError> {
    // Reading the login shell's environment can take a moment.
    let (nvim, notifications) = config
        .resolve()
        .and_then(|config| Neovim::spawn(&config))
        .inspect_err(|err| log::error!("{err}"))?;
    let nvim = Arc::new(nvim);
    // Not polled, so the hold not started, until Neovim is ready to attach.
    let size = async move {
        let Some(attach_at) = attach_at else {
            return size;
        };
        let real = std::pin::pin!(attach_at.recv());
        match futures::future::select(real, std::pin::pin!(hold())).await {
            Either::Left((Ok(real), _)) => real,
            Either::Left((Err(_), _)) => size, // The window has gone.
            Either::Right(_) => {
                log::info!("the window hasn't drawn yet: attaching at the size it asked for");
                size
            }
        }
    };
    // We started it: there's no layout to restore.
    let attach = attach_ui(&nvim, size)
        .await
        .map(|(info, _, size)| (info, size));
    Ok(Started {
        nvim,
        notifications,
        attach,
    })
}

/// For [`start_neovim`]: the channel a Neovim waits on for the window's
/// grid size, for a launch that loads a session (`-S`), whose windows are
/// laid out for the grid it attaches at (#184). Every other launch attaches
/// at once, at the size it was started for, and has neither half.
fn session_hold(config: &SpawnConfig) -> Option<(AttachSize, async_channel::Receiver<(u64, u64)>)> {
    crate::recent::loads_session(&config.args).then(attach_channel)
}

/// For [`start_neovim`]: how long a Neovim ready to attach waits for the
/// window's size.
fn attach_hold(executor: &gpui::BackgroundExecutor) -> impl FnOnce() -> gpui::Task<()> + use<> {
    let executor = executor.clone();
    move || executor.timer(ATTACH_HOLD)
}

/// How often [`Editor::watch_settling`] looks at the window, and how many
/// times before it gives up.
const SETTLE_POLL: Duration = Duration::from_millis(500);
const SETTLE_POLLS: usize = 60;

/// The first window's Neovim, started before the window opens so that the
/// login shell, `nvim --embed` and its first requests happen while the
/// window and its GPU device are set up. It attaches at the size the window
/// settled at last time (see [`crate::last_size`]), or at a guess with
/// nothing kept. With `-S`, attaching (and so the user's config) waits for
/// the window's real size, for up to [`ATTACH_HOLD`] (#184).
/// [`Editor::new`] takes it over.
pub struct Prestart {
    default_font: FontSettings,
    metrics: Metrics,
    fonts_fresh: bool,
    /// The grid size Neovim was started for, which it attaches at unless
    /// it loads a session and the window has another once it shows.
    size: (u64, u64),
    /// Where the editor sends the size to attach at, for a session.
    attach: Option<AttachSize>,
    /// What the first window settled at last time, and what it settles at
    /// this time.
    first_window: FirstWindow,
    task: gpui::Task<Result<Started, StartError>>,
}

impl Prestart {
    /// Start Neovim for a window that will open with a content area of
    /// `viewport`, of which `reserved` goes to the window's other parts
    /// (as [`Editor::new`] is told). Neovim attaches at the size the
    /// window settled at last time if it opens at the same size, otherwise
    /// at an estimate (see [`FirstWindow::start_grid`]); with `-S`, at the
    /// size the editor sends once the window shows, if it does in time.
    /// The editor resizes it once laid out if that was off.
    pub fn start(
        config: SpawnConfig,
        viewport: gpui::Size<Pixels>,
        reserved: gpui::Size<Pixels>,
        cx: &mut gpui::App,
    ) -> Self {
        let (installed_fonts, fonts_fresh) = crate::fonts::for_new_window(cx);
        let (default_font, metrics) = default_metrics(&installed_fonts, cx.text_system());
        let first_window = FirstWindow::new(last_size::load(), viewport);
        let size = first_window.start_grid(grid_area(viewport, reserved), metrics.cell_size());
        log::debug!(
            "starting Neovim at {}x{} ({})",
            size.0,
            size.1,
            if first_window.has_kept() {
                "kept"
            } else {
                "estimated"
            }
        );
        let (attach, attach_at) = session_hold(&config).unzip();
        let executor = cx.background_executor().clone();
        let hold = attach_hold(&executor);
        let task = executor.spawn(start_neovim(config, size, attach_at, hold));
        Prestart {
            default_font,
            metrics,
            fonts_fresh,
            size,
            attach,
            first_window,
            task,
        }
    }
}

#[cfg(test)]
impl Prestart {
    /// A Neovim that never starts, for tests that play its part.
    pub(crate) fn never(window: &Window, cx: &gpui::App) -> Self {
        let (default_font, metrics) = default_metrics(&[], window.text_system());
        Prestart {
            default_font,
            metrics,
            fonts_fresh: true,
            size: (80, 24),
            attach: None,
            first_window: FirstWindow::new(None, gpui::size(px(800.), px(600.))),
            task: cx.background_executor().spawn(futures::future::pending()),
        }
    }
}

/// The editor font before Neovim sets 'guifont', and its metrics.
fn default_metrics(
    installed: &[String],
    text_system: &gpui::TextSystem,
) -> (FontSettings, Metrics) {
    let default_font = FontSettings::platform_default(installed).with_symbol_fallbacks(installed);
    let metrics = Metrics::new(default_font.clone(), 0, text_system);
    (default_font, metrics)
}

/// The room the grid has in a window's content area before the first
/// layout: all but what the window's other parts take. The tabline only
/// shows once there are tabs, so it takes no room yet.
fn grid_area(viewport: gpui::Size<Pixels>, reserved: gpui::Size<Pixels>) -> gpui::Size<Pixels> {
    gpui::size(
        (viewport.width - reserved.width).max(px(0.)),
        (viewport.height - reserved.height).max(px(0.)),
    )
}

pub struct Editor {
    /// When messages go away, and where they were drawn.
    messages: Messages,
    /// Which of the mode, pending keys and search count the layout has no
    /// status item for (set by the workspace as it lays out its bars):
    /// those show at the bottom of the editor.
    unlisted: Rc<Cell<crate::status::Unlisted>>,
    /// The mode of the panel that has the keyboard, if one does (set by
    /// the workspace): the message line says it instead of Neovim's.
    panel_mode: Rc<Cell<Option<crate::status::ModeKind>>>,
    /// The toasts' layouts, kept from frame to frame.
    message_rows: MessageRows,
    /// The attached Neovim's state, which starts over with each Neovim
    /// (see [`Editor::new_session`]).
    session: Session,
    config: SpawnConfig,
    /// The Neovim to start once this one has quit, instead of closing the
    /// window: [`Editor::switch_folder`].
    switch_to: Option<SpawnConfig>,
    error: Option<StartError>,
    nvim: Option<Arc<Neovim>>,
    /// Keys typed before Neovim attached, sent once it has.
    queued_keys: Vec<String>,
    /// When to list the installed fonts again for a `guifont` they lack.
    font_refresh: crate::fonts::RefreshOnMiss,
    /// Font size change from zooming, in points.
    zoom: i32,
    /// The UI font and density from `g:neovim_gpui`. Changing it, `zoom` or
    /// `metrics` needs [`Editor::refresh_fonts`] after.
    ui_settings: crate::theme::UiSettings,
    /// The window's fonts and UI sizes, from `metrics`, `ui_settings` and
    /// `zoom`: see [`Editor::refresh_fonts`].
    fonts: crate::window_fonts::WindowFonts,
    /// Whether the window has keyboard focus.
    focused: bool,
    /// The cursor blink: when it restarted, and the timer for its next
    /// change.
    blink: Blink,
    /// The current buffer, for the window title.
    buffer_state: BufferState,
    /// The window title, edited marker and document path for the current
    /// buffer, worked out as Neovim's word on it arrives, so the title bar's
    /// `title` item, drawn before the editor, has it the same frame (#281).
    title: Option<(String, bool, Option<std::path::PathBuf>)>,
    /// What `title` was worked out from: Neovim's title and the buffer
    /// state (name, type, tab label, path, folder, modified).
    title_key: Option<(Option<String>, BufferState)>,
    /// What the window's title, edited marker and document path were last
    /// set to, which render brings in step with `title`.
    shown_title: Option<(String, bool, Option<std::path::PathBuf>)>,
    /// The mouse pointer for where it is now.
    pointer: CursorStyle,
    /// Last cell a plain mouse move was reported in, for 'mousemoveevent'.
    last_move_cell: Option<(GridId, u64, u64)>,
    default_font: FontSettings,
    metrics: Metrics,
    /// Metrics for hover floats, by font scale.
    hover_metrics: Vec<(f32, Metrics)>,
    /// Where each grid was drawn in the last frame, bottom to top.
    grid_boxes: Vec<GridBox>,
    /// The top of the statusline under the windows in the last frame (see
    /// [`crate::renderer::Frame::statusline_top`]).
    statusline_top: Option<Pixels>,
    /// Where the message line was drawn in the last frame (see
    /// [`crate::renderer::Frame::message_line`]).
    message_line: Option<Bounds<Pixels>>,
    /// The grid sizes asked of Neovim, resizes in flight and the hold on
    /// the last frame while Neovim lays its windows out again.
    sizing: Sizing,
    /// The room made for buffer tab strips in the last frame.
    strips: Strips,
    last_frame: Option<Rc<Frame>>,
    focus_handle: FocusHandle,
    /// Uncommitted IME composition text.
    preedit: Option<String>,
    drag: Option<MouseDrag>,
    /// A back or forward button being held, to release where it was pressed
    /// if it's let go off the grid.
    side_button: Option<MouseDrag>,
    /// From the last frame: where the IME popup goes, and clickable tabs.
    ime_cursor: Option<Bounds<Pixels>>,
    /// The command-line palette was at the bottom of the editor last frame.
    cmdline_below: bool,
    /// The completion menu's bounds last sent to Neovim.
    pum_bounds: Option<nvim_ui::PumBounds>,
    tab_hits: Vec<(Bounds<Pixels>, TabHit)>,
    /// The tabline part under the mouse, so hover effects redraw.
    tab_hover: Option<TabHit>,
    /// Height of the tabline in the last frame; the grid area starts below it.
    tabline_height: Pixels,
    /// Scroll input, smooth scrolling and the scrollbars' fade.
    scrolling: Scrolling,
    /// Wakes the view for the next step of a scroll or fade animation when
    /// it's capped (see [`animation::next_frame`]).
    _animation_task: Option<gpui::Task<()>>,
    /// Where the editor was laid out in the last frame, in window
    /// coordinates. Mouse events come in window coordinates too.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The grid area before the first layout.
    initial_area: gpui::Size<Pixels>,
    /// The first window's launch size, until it has settled (see
    /// [`crate::last_size`]).
    first_window: Option<FirstWindow>,
    /// The room the window's other parts take from its content area (see
    /// [`Editor::new`]), for the grid size a new Neovim attaches at.
    reserved: gpui::Size<Pixels>,
    /// From the last frame, for external windows drawn in docks: whether a
    /// blinking cursor was on.
    cursor_on: bool,
    /// How many redraws Neovim has finished (`flush`).
    flushes: u64,
    /// The GUI's side of Neovim's mouse menu.
    mouse_menu: MouseMenuState,
    _io_task: Option<gpui::Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
}

/// What the editor tells the window around it.
#[derive(Debug, Clone)]
pub enum EditorEvent {
    /// A batch of `neovim_gpui.*` notifications for the window: dock
    /// toggles, widgets, status items. See [`nvim_ui::UI_NOTIFICATION`].
    Ui(Vec<rmpv::Value>),
    /// Neovim is up and the UI attached.
    Attached,
    /// `:restart` or `:connect`: the window is moving to another Neovim, and
    /// everything the last one said is gone. `Attached` follows.
    Reattaching,
}

impl gpui::EventEmitter<EditorEvent> for Editor {}

impl Editor {
    /// `reserved` is the room the window's other parts (docks, status bar)
    /// take from the viewport, for sizing the first grid before layout runs.
    /// `prestart` is a Neovim already started for this window; without one,
    /// the editor starts its own.
    pub fn new(
        config: SpawnConfig,
        reserved: gpui::Size<Pixels>,
        prestart: Option<Prestart>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (default_font, metrics, fonts_fresh, started, first_window) = match prestart {
            Some(p) => (
                p.default_font,
                p.metrics,
                p.fonts_fresh,
                Some((p.size, p.attach, p.task)),
                Some(p.first_window),
            ),
            None => {
                let (installed_fonts, fonts_fresh) = crate::fonts::for_new_window(cx);
                let (default_font, metrics) =
                    default_metrics(&installed_fonts, window.text_system());
                (default_font, metrics, fonts_fresh, None, None)
            }
        };
        let viewport = grid_area(window.viewport_size(), reserved);
        let initial_size = metrics.grid_size(viewport);

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let subscriptions = vec![
            // On window (de)activation both these and the activation
            // observer below run; `set_focused` tells Neovim once.
            cx.on_focus_in(&focus_handle, window, |editor: &mut Self, window, cx| {
                editor.set_focused(true);
                editor.blink.restart(Instant::now());
                cx.notify();
                // See on_blur.
                window.on_next_frame(|window, _| window.refresh());
            }),
            // Also runs when focus moves to a dock panel in the same window,
            // so Neovim gets FocusLost then too.
            cx.on_blur(&focus_handle, window, |editor: &mut Self, window, cx| {
                editor.set_focused(false);
                cx.notify();
                // GPUI tells us while it draws the frame that moved focus,
                // too late for this notify to count: without another frame
                // the cursor stays solid until something else redraws.
                window.on_next_frame(|window, _| window.refresh());
            }),
            // Switching apps doesn't move GPUI focus, but the window stops
            // taking keys all the same. GPUI's focus events for it come with
            // the next frame; this comes straight away.
            cx.observe_window_activation(window, |editor: &mut Self, window, cx| {
                let active = window.is_window_active();
                if active {
                    // The window in front is the one being worked in.
                    crate::recent::used(&editor.buffer_state.cwd.clone(), cx);
                }
                // Coming back to a window whose focus is in a dock panel
                // leaves the editor unfocused.
                if editor.set_focused(active && editor.focus_handle.is_focused(window)) {
                    editor.blink.restart(Instant::now());
                    cx.notify();
                }
            }),
        ];

        // Closing the window asks Neovim to quit, so unsaved changes get the
        // usual prompt instead of being lost. Neovim exiting closes the window.
        // A server we `:connect`ed to isn't ours to quit: we detach from it.
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            this.update(cx, |editor, _| match &editor.nvim {
                Some(nvim) if editor.session.attached && nvim.is_shared() => {
                    let _ = nvim.ui_detach();
                    true
                }
                Some(nvim) if editor.session.attached => {
                    if let Err(err) = nvim.send_input("<Cmd>confirm qall<CR>") {
                        log::warn!("could not ask Neovim to quit: {err}");
                        return true;
                    }
                    false
                }
                _ => true,
            })
            .unwrap_or(true)
        });

        let mut editor = Editor {
            session: Session::new(),
            config,
            switch_to: None,
            error: None,
            nvim: None,
            queued_keys: Vec::new(),
            zoom: 0,
            ui_settings: Default::default(),
            fonts: crate::window_fonts::WindowFonts::new(&metrics, &Default::default(), 0),
            font_refresh: crate::fonts::RefreshOnMiss::new(fonts_fresh),
            focused: true,
            cursor_on: true,
            flushes: 0,
            blink: Blink::new(Instant::now()),
            buffer_state: BufferState::default(),
            title: None,
            title_key: None,
            shown_title: None,
            pointer: CursorStyle::Arrow,
            last_move_cell: None,
            default_font,
            metrics,
            hover_metrics: Vec::new(),
            grid_boxes: Vec::new(),
            statusline_top: None,
            message_line: None,
            sizing: Sizing::new(started.as_ref().map_or(initial_size, |(size, ..)| *size)),
            strips: Strips::none(),
            last_frame: None,
            focus_handle,
            preedit: None,
            drag: None,
            side_button: None,
            ime_cursor: None,
            cmdline_below: false,
            mouse_menu: MouseMenuState::default(),
            pum_bounds: None,
            tab_hits: Vec::new(),
            tab_hover: None,
            tabline_height: px(0.),
            scrolling: Scrolling::default(),
            _animation_task: None,
            bounds: Rc::new(Cell::new(None)),
            messages: Messages::default(),
            unlisted: Rc::default(),
            panel_mode: Rc::default(),
            message_rows: MessageRows::default(),
            initial_area: viewport,
            first_window,
            reserved,
            _io_task: None,
            _subscriptions: subscriptions,
        };

        match started {
            Some((_, attach, task)) => {
                if let Some(attach) = attach {
                    editor.hold_attach(attach, window, cx);
                }
                editor.take_over(task, window, cx);
            }
            None => editor.start(window, cx),
        }
        editor
    }

    /// Find and start Neovim, then attach to it. Also used by the error
    /// screen's Retry button.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (attach, attach_at) = session_hold(&self.config).unzip();
        let executor = cx.background_executor();
        let task = executor.spawn(start_neovim(
            self.config.clone(),
            self.sizing.requested(),
            attach_at,
            attach_hold(executor),
        ));
        if let Some(attach) = attach {
            self.hold_attach(attach, window, cx);
        }
        self.take_over(task, window, cx);
    }

    /// A Neovim loading a session waits on `attach` for the size to attach
    /// at: send it once the window has its real size, which it has once it
    /// draws (see [`Sizing::hold_attach`]).
    fn hold_attach(&mut self, attach: AttachSize, window: &mut Window, cx: &mut Context<Self>) {
        if self.sizing.hold_attach(attach) {
            self.release_attach(window);
            return;
        }
        cx.on_next_frame(window, |editor, window, _| {
            editor.sizing.shown();
            editor.release_attach(window);
        });
        window.refresh();
    }

    /// Send the Neovim waiting to attach the size of the window's grid
    /// area now, if one is waiting: the size the first window settled at
    /// last time if it shows at the same size, since that allows for the
    /// font, docks and status bar the config sets up as it attaches.
    fn release_attach(&mut self, window: &Window) {
        let shown = window.viewport_size();
        let area = grid_area(shown, self.reserved);
        let size = match &self.first_window {
            Some(first) => first.shown_grid(shown, area, self.metrics.cell_size()),
            None => self.metrics.grid_size(area),
        };
        if self.sizing.release_attach(size) {
            log::debug!("the window shows a {}x{} grid", size.0, size.1);
        }
    }

    /// Run the Neovim that `start` is starting, once it has.
    fn take_over(
        &mut self,
        start: gpui::Task<Result<Started, StartError>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.nvim = None;
        self.new_session();
        self.watch_settling(window, cx);
        self._io_task = Some(
            cx.spawn_in(window, async move |this, cx| match start.await {
                Ok(Started {
                    nvim,
                    notifications,
                    attach,
                }) => {
                    let alive = this
                        .update(cx, |editor, _| {
                            editor.nvim = Some(nvim.clone());
                            if let Ok((_, size)) = &attach {
                                editor.sizing.attached_at(*size);
                            }
                        })
                        .is_ok();
                    if alive {
                        let attach = attach.map(|(info, _)| info);
                        run(nvim, notifications, Attach::Done(attach), this, cx).await;
                    }
                }
                Err(error) => {
                    this.update(cx, |editor, cx| {
                        editor.error = Some(error);
                        cx.notify();
                    })
                    .ok();
                }
            }),
        );
        cx.notify();
    }

    /// Keep what the first window settles at once its Neovim has started
    /// (see [`crate::last_size`]): when it has looked the same twice
    /// [`SETTLE_POLL`] apart, saved if it isn't what was kept already. A
    /// window that doesn't settle within [`SETTLE_POLLS`] keeps nothing.
    /// Whether it has settled depends on the font resolving and the window's
    /// layout as much as on Neovim's redraws, so it's looked at on a timer,
    /// which stops once it has (usually a second after attaching).
    fn watch_settling(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(first) = self.first_window.as_mut().filter(|f| f.watching()) else {
            return;
        };
        first.watch = Some(cx.spawn_in(window, async move |this, cx| {
            let mut last = None;
            for _ in 0..SETTLE_POLLS {
                cx.background_executor().timer(SETTLE_POLL).await;
                let Ok(now) = this.update_in(cx, |e, window, _| e.settled(window)) else {
                    return;
                };
                if let Some(settled) = now.as_ref().filter(|_| now == last) {
                    let settled = settled.clone();
                    this.update(cx, |e, cx| e.keep(settled, cx)).ok();
                    return;
                }
                last = now;
            }
            log::debug!("the window didn't settle: keeping nothing");
        }));
    }

    /// What the first window has settled at now, if it has.
    fn settled(&self, window: &Window) -> Option<last_size::LastSize> {
        let first = self.first_window.as_ref()?;
        let guifont = self.session.ui.option_str("guifont").unwrap_or("");
        let linespace = self.session.ui.option_i64("linespace").unwrap_or(0);
        let grid = self
            .session
            .ui
            .grids
            .get(&GLOBAL_GRID)
            .map(|g| (g.width as u64, g.height as u64));
        let steady = self.session.attached
            && self.error.is_none()
            && self.zoom == 0
            && !self.session.font_report_due(guifont, 0, linespace)
            && self.sizing.settled(grid);
        first.settled(last_size::Now {
            steady,
            grid,
            shown: window.viewport_size(),
            cell: self.metrics.cell_size(),
            guifont,
            linespace,
        })
    }

    /// The first window settled at `settled`: save it for next time if it
    /// isn't what was kept, off the UI thread.
    fn keep(&mut self, settled: last_size::LastSize, cx: &mut Context<Self>) {
        let Some(first) = &mut self.first_window else {
            return;
        };
        if let Some(changed) = first.keep(settled) {
            log::debug!("the window settled at {changed:?}");
            cx.background_executor()
                .spawn(async move { last_size::save(&changed) })
                .detach();
        }
        if first.done() {
            self.first_window = None;
        }
    }

    /// Forget the last Neovim, for one that hasn't attached yet: a new
    /// [`Session`] (so its config is awaited again, as at a first start),
    /// and the per-Neovim parts of the window's sizing (the resize left in
    /// flight, holds, external grid sizes), messages (dismiss timers and
    /// the answered prompt, by message serial), scrollbars (scroll serials),
    /// font refresh (the `guifont` checked), the completion menu's bounds
    /// sent and the cell last reported for 'mousemoveevent'. `take_over`
    /// and `run`'s reattach both start here.
    ///
    /// The last frame stays, so the old one stays up until the new Neovim
    /// draws, but what it hit-tests (grid boxes, tab hits, message panels)
    /// and a drag or a held side button go: a click in the gap hits
    /// nothing, and the mouse reaches the new Neovim only once a frame of
    /// its own is drawn ([`Session::takes_mouse`], #190). The `guifont`
    /// warned about and the font last resolved are in the [`Session`] too,
    /// so the new Neovim gets the warning and the font report again.
    fn new_session(&mut self) {
        self.session = Session::new();
        self.sizing.new_session();
        self.messages.reset();
        self.scrolling.bars.new_session();
        self.font_refresh.new_session();
        self.pum_bounds = None;
        self.last_move_cell = None;
        self.grid_boxes.clear();
        self.tab_hits.clear();
        self.tab_hover = None;
        self.drag = None;
        self.side_button = None;
    }

    /// Get ready for the next Neovim connection, and return the size it
    /// attaches at: the size last asked for, so resizes from here on go to
    /// it, whatever the last one left in flight.
    ///
    /// The docks' panels are its config's: they go with a new Neovim, which
    /// sends its own. `same_neovim` is going back to the one a failed
    /// `:connect` left, whose Lua state still has its panels and won't send
    /// them again, so they stay (#290).
    fn next_session(&mut self, same_neovim: bool, cx: &mut Context<Self>) -> (u64, u64) {
        self.new_session();
        if !same_neovim {
            cx.emit(EditorEvent::Reattaching);
        }
        cx.notify();
        self.sizing.requested()
    }

    /// Apply a redraw batch. Returns true if it ended with `flush`, meaning the
    /// state is consistent and worth drawing.
    fn apply(&mut self, events: Vec<RedrawEvent>) -> bool {
        let mut flushed = false;
        for event in events {
            if let RedrawEvent::Unknown { name, .. } = &event {
                log::trace!("unhandled redraw event: {name}");
            }
            flushed |= self.session.ui.apply(event);
        }
        if flushed {
            self.flushes += 1;
            self.skip_error_prompt();
        }
        flushed
    }

    /// What a dock showing a Neovim window (a terminal) is drawn from:
    /// `Some(n)` changes when Neovim has redrawn, and `None` asks for every
    /// frame, while the cursor is in such a window (it blinks, and goes
    /// hollow with focus) or one is scrolling or showing its scrollbar.
    pub fn external_redraw_key(&self) -> Option<u64> {
        let external = |grid: &GridId| {
            self.session
                .ui
                .placements
                .get(grid)
                .is_some_and(|p| p.is_external())
        };
        let busy = self.session.ui.cursor.is_some_and(|c| external(&c.grid))
            || self.scrolling.bars.shown().keys().any(external)
            || self
                .session
                .ui
                .scroll
                .iter()
                .any(|(grid, s)| external(grid) && s.is_animating());
        (!busy).then_some(self.flushes)
    }

    /// Answer a "Press any key to continue" that only follows errors
    /// (see [`Messages::answer_error_prompt`]).
    fn skip_error_prompt(&mut self) {
        if self.messages.answer_error_prompt(&self.session.ui) {
            self.send(|nvim| nvim.send_input("<Esc>"));
        }
    }

    /// Recompute cell metrics if `guifont` or `linespace` changed.
    fn update_metrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.resolve_metrics(window, cx);
        // The user's config has had its say: a guifont that comes after this
        // may name a font installed since the window opened.
        if self.session.config_loaded {
            self.font_refresh.config_loaded();
        }
    }

    fn resolve_metrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        let guifont = self.session.ui.option_str("guifont").unwrap_or("");
        let linespace = self.session.ui.option_i64("linespace").unwrap_or(0);
        // Resolving fonts walks the installed list, so skip it on frames
        // where nothing it depends on changed.
        if !self.session.font_report_due(guifont, self.zoom, linespace) {
            return;
        }
        let guifont = guifont.to_string();
        let resolve = |installed: &[String]| match FontSettings::from_guifont(&guifont) {
            Some(f) => f.split_installed(installed),
            None => (None, Vec::new()),
        };
        let mut installed = crate::fonts::installed(cx);
        let (mut settings, mut missing) = resolve(&installed);
        // The list may predate a font installed since. Neovim's own default
        // names fonts most machines lack, so it isn't worth the wait, nor is
        // resolving the same guifont again (zoom, linespace).
        let chosen = FontSettings::from_guifont(&guifont).is_some()
            && !FontSettings::is_neovim_default(&guifont);
        if chosen
            && self
                .font_refresh
                .should_refresh(&guifont, !missing.is_empty())
        {
            installed = crate::fonts::refresh(cx);
            (settings, missing) = resolve(&installed);
        }
        let resolved = settings
            .as_ref()
            .map(|f| f.families.clone())
            .unwrap_or_default();
        let settings = settings
            .map(|f| f.with_symbol_fallbacks(&installed))
            .unwrap_or_else(|| self.default_font.clone());
        let default = FontSettings::is_neovim_default(&guifont);
        // For `:checkhealth neovim_gpui`, which can't see the installed
        // fonts. Sent on every resolve (a new guifont, zoom or linespace,
        // or a new Neovim), so it's never stale. Until it has gone, the font
        // is resolved again each frame: one resolved before Neovim attached
        // is reported once it has (#201).
        let report = nvim_ui::FontReport {
            guifont: guifont.clone(),
            resolved,
            missing: missing.clone(),
            using: settings.families[0].clone(),
            default,
        };
        let sent = self.send_to(|nvim| nvim.set_font_report(&report));
        let sent = self
            .session
            .record_font_report(&guifont, self.zoom, linespace, sent);
        if sent && self.session.first_check(&guifont) && !missing.is_empty() && !default {
            let message = format!(
                "neovim-gpui: font not installed: {}. Using {}.",
                missing.join(", "),
                settings.families[0]
            );
            self.send(|nvim| nvim.echo_warning(&message));
        }
        let mut settings = settings;
        settings.size = (settings.size + px(self.zoom as f32)).max(px(MIN_FONT_SIZE));
        if settings != self.metrics.settings || linespace != self.metrics.linespace {
            log::info!(
                "font: {} at {} (linespace {linespace})",
                settings.families.join(", "),
                settings.size
            );
            self.metrics = Metrics::new(settings, linespace, window.text_system());
            self.refresh_fonts();
        }
    }

    /// Record whether the editor has keyboard focus, telling Neovim
    /// (FocusGained/FocusLost) only when that changes. Returns whether it did.
    fn set_focused(&mut self, focused: bool) -> bool {
        if self.focused == focused {
            return false;
        }
        self.focused = focused;
        self.send(|nvim| nvim.send_focus(focused));
        true
    }

    /// Send something to Neovim if it's running, logging failures.
    fn send(&self, f: impl FnOnce(&Neovim) -> Result<(), nvim_ui::RpcError>) {
        self.send_to(f);
    }

    /// [`Editor::send`], returning whether it went: not before Neovim has
    /// attached, nor when the request failed.
    fn send_to(&self, f: impl FnOnce(&Neovim) -> Result<(), nvim_ui::RpcError>) -> bool {
        let Some(nvim) = self.nvim.as_ref().filter(|_| self.session.attached) else {
            return false;
        };
        if let Err(err) = f(nvim) {
            log::warn!("failed to send input to Neovim: {err}");
            return false;
        }
        true
    }

    /// The Neovim that mouse input goes to: every click, drag, wheel turn
    /// and tabline click is sent through here, and none goes until the
    /// attached Neovim's own frame is drawn ([`Session::takes_mouse`]).
    fn mouse_target(&self) -> Option<&Arc<Neovim>> {
        self.nvim.as_ref().filter(|_| self.session.takes_mouse())
    }

    /// Send mouse input to Neovim, if it takes it ([`Editor::mouse_target`]).
    /// Returns whether it went, so a press that didn't starts no drag.
    fn send_mouse(&self, f: impl FnOnce(&Neovim) -> Result<(), nvim_ui::RpcError>) -> bool {
        let Some(nvim) = self.mouse_target() else {
            return false;
        };
        if let Err(err) = f(nvim) {
            log::warn!("failed to send mouse input to Neovim: {err}");
            return false;
        }
        true
    }

    /// Move the window to another folder: Neovim quits (unsaved changes are
    /// lost, so Lua deals with them first) and one started with `config`
    /// takes its place. The docks and the window stay; Lua's plugins start
    /// over with the new Neovim, as after `:restart`.
    pub fn switch_folder(&mut self, config: SpawnConfig) {
        if !self.session.attached {
            return;
        }
        self.switch_to = Some(config);
        self.send(|nvim| nvim.notify_lua("vim.cmd('qall!')", Vec::new()));
    }

    /// What Neovim last said about the current buffer and folder.
    pub fn buffer_state(&self) -> &BufferState {
        &self.buffer_state
    }

    /// Work out the window title, the edited marker (the dot in the macOS
    /// close button) and the document path (the macOS title bar icon) for
    /// the current buffer. A user who sets 'title' gets Neovim's title.
    /// Called as Neovim's title or buffer state arrives; render gives them
    /// to the window ([`Self::sync_window_title`]).
    fn refresh_title(&mut self) {
        if !self.session.attached {
            return;
        }
        let state = &self.buffer_state;
        // Working out the title and the document path touches the disk, and
        // this runs on every redraw, so only redo it when its inputs change.
        if let Some((title, key)) = &self.title_key
            && *title == self.session.ui.title
            && key == state
        {
            return;
        }
        self.title_key = Some((self.session.ui.title.clone(), state.clone()));
        // Neovim only sends a title when 'title' is set.
        let title = match &self.session.ui.title {
            Some(title) if !title.is_empty() => title.clone(),
            _ => state.title(),
        };
        let path = (state.buftype.is_empty() && !state.name.is_empty())
            .then(|| std::path::PathBuf::from(&state.name))
            .filter(|p| p.exists());
        self.title = Some((title, state.modified, path));
    }

    /// Give the window the title [`Self::refresh_title`] worked out, if it
    /// doesn't have it yet.
    fn sync_window_title(&mut self, window: &mut Window) {
        let Some(wanted) = self
            .title
            .as_ref()
            .filter(|t| self.shown_title.as_ref() != Some(*t))
        else {
            return;
        };
        window.set_window_title(&wanted.0);
        window.set_window_edited(wanted.1);
        window.set_document_path(wanted.2.as_deref());
        self.shown_title = Some(wanted.clone());
    }

    /// Handle one notification from Neovim. A `redraw`'s events are a
    /// whole batch ending in `flush` ([`session`] holds the pieces until
    /// then), and `mid_redraw` says a later batch has started arriving.
    fn on_notification(
        &mut self,
        note: Notification,
        mid_redraw: bool,
        cx: &mut Context<Self>,
    ) -> Flow {
        if note.method == "redraw" {
            let flushed = self.apply(note.redraw);
            // A `set_title` (with 'title' set).
            self.refresh_title();
            if flushed {
                // Only a cursor that moved or changed shape restarts
                // the blink, not every redraw (#39).
                self.blink.flushed(&self.session.ui, Instant::now());
                cx.notify();
            }
            return Flow::Continue;
        }
        let gui = match GuiNotification::decode(&note.method, note.params) {
            Ok(gui) => gui,
            Err(NotGui::Unknown) => {
                log::debug!("ignoring notification {}", note.method);
                return Flow::Continue;
            }
            Err(NotGui::Malformed) => return Flow::Continue,
        };
        match gui {
            GuiNotification::Ui(ops) => cx.emit(EditorEvent::Ui(ops)),
            GuiNotification::Config {
                config,
                disabled_extensions,
            } => {
                self.ui_settings = crate::theme::UiSettings::from_config(&config);
                self.refresh_fonts();
                self.session.config_loaded = true;
                cx.notify();
                return Flow::TurnOff(disabled_extensions);
            }
            GuiNotification::State(state) => {
                self.session.ui.modified_tabs = state.modified_tabs.clone();
                if state.cwd != self.buffer_state.cwd {
                    crate::recent::used(&state.cwd, cx);
                }
                self.buffer_state = state;
                self.refresh_title();
                cx.notify();
            }
            GuiNotification::Scrolled(sc) => {
                if mid_redraw {
                    // Neovim finishes a redraw before running our
                    // request, so this shouldn't happen.
                    log::debug!("scroll reported mid-redraw");
                }
                self.session.ui.scrolled(sc);
                cx.notify();
            }
            GuiNotification::Hover { win, scale } => {
                self.session.ui.hover_wins.insert(win, scale);
                cx.notify();
            }
            GuiNotification::View {
                win,
                leftcol,
                max_leftcol,
            } => self.session.ui.window_view(win, leftcol, max_leftcol),
            GuiNotification::Wheel(maps) => self.session.ui.wheel_maps = maps,
            GuiNotification::Zoom(step) => self.zoom(step, cx),
            GuiNotification::SessionLoaded => self.sizing.session_loaded(),
            GuiNotification::PopupMenu { entries, border } => {
                self.session.ui.set_popup_menu(entries, &border)
            }
        }
        Flow::Continue
    }

    /// Change the font size by `step` points, or back to normal for 0.
    fn zoom(&mut self, step: i64, cx: &mut Context<Self>) {
        self.zoom = if step == 0 {
            0
        } else {
            (self.zoom + step as i32).clamp(-20, 60)
        };
        self.refresh_fonts();
        cx.notify();
    }

    /// Ask Neovim to quit, which closes the window (or just close it if
    /// Neovim isn't running).
    pub fn quit(&mut self, window: &mut Window) {
        if let Some(nvim) = self
            .nvim
            .as_ref()
            .filter(|n| self.session.attached && n.is_shared())
        {
            let _ = nvim.ui_detach();
            window.remove_window();
        } else if self.session.attached {
            self.menu_command("<Cmd>confirm qall<CR>");
        } else {
            window.remove_window();
        }
    }

    /// Send keys as typed (a `<Cmd>...<CR>` mapping, say).
    pub fn menu_command(&mut self, keys: &str) {
        self.send(|nvim| nvim.send_input(keys));
    }

    /// Neovim's mouse menu, while it shows and the GUI hasn't answered it.
    fn open_mouse_menu(&mut self) -> Option<nvim_ui::ui::MouseMenu> {
        let menu = self.session.ui.mouse_menu()?;
        if menu.serial != self.mouse_menu.serial {
            self.mouse_menu = MouseMenuState {
                serial: menu.serial,
                ..Default::default()
            };
        }
        (!self.mouse_menu.answered).then_some(menu)
    }

    /// Run a mouse menu entry, which Neovim is waiting for: a click on its
    /// row of Neovim's menu grid or, for one past the grid's rows (#253),
    /// the keys that move Neovim's menu to it and pick it.
    fn pick_mouse_menu(&mut self, index: usize) {
        let Some(menu) = self.open_mouse_menu() else {
            return;
        };
        if menu.items.get(index).is_none_or(|i| i.is_none()) {
            return;
        }
        self.mouse_menu.answered = true;
        if index < menu.rows {
            let row = menu.top + index as u64;
            self.send(|nvim| nvim.send_mouse("left", "press", "", menu.grid, row, 0));
        } else {
            self.send(|nvim| {
                nvim.send_mouse("move", "", "", menu.grid, menu.top, 0)?;
                nvim.send_input(&menu.pick_keys(index))
            });
        }
    }

    /// Close the mouse menu without running anything. Returns whether it
    /// was open.
    fn cancel_mouse_menu(&mut self) -> bool {
        if self.open_mouse_menu().is_none() {
            return false;
        }
        self.mouse_menu.answered = true;
        self.send(|nvim| nvim.send_input("<Esc>"));
        true
    }

    /// Keys while the mouse menu is open: move, run, close. Any other key
    /// closes it and goes on to Neovim. Returns whether the key was handled.
    fn mouse_menu_key(&mut self, k: &gpui::Keystroke) -> bool {
        let Some(menu) = self.open_mouse_menu() else {
            return false;
        };
        let Some(lhs) = crate::context_menu::lhs(k) else {
            return false;
        };
        let selectable: Vec<bool> = menu.items.iter().map(Option::is_some).collect();
        use crate::context_menu::Action;
        match self.mouse_menu.keyboard.key(&selectable, &lhs) {
            Action::Stay => true,
            Action::Pick(i) => {
                self.pick_mouse_menu(i);
                true
            }
            Action::Close => {
                self.cancel_mouse_menu();
                true
            }
            Action::Pass { after_g } => {
                self.cancel_mouse_menu();
                // The `g` the menu held back goes first (`gt`).
                if after_g {
                    self.send_keys("g".into());
                }
                false
            }
        }
    }

    /// The mouse menu, drawn like the docks' context menus where Neovim
    /// placed its own (whose grid isn't drawn).
    fn mouse_menu_view(
        &mut self,
        frame: &Frame,
        window_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.open_mouse_menu()?;
        let at = frame.mouse_menu_at?;
        let origin = self.bounds.get().map_or(at, |b| b.origin + at);
        let chrome = crate::theme::Chrome::from_ui(&self.session.ui);
        let ui = self.fonts.ui_metrics;
        let rows = menu
            .items
            .iter()
            .map(|item| item.clone().map(crate::context_menu::Row::text))
            .collect();
        let el = crate::context_menu::ContextMenu::new(
            "mouse-menu",
            origin,
            rows,
            &self.mouse_menu.keyboard,
            window_height,
        )
        .font(self.fonts.ui.clone(), ui.text)
        .pick_on_right_release()
        .on_pick(cx.listener(|this, &i: &usize, _, cx| {
            this.pick_mouse_menu(i);
            cx.notify();
        }))
        // A click anywhere else closes it, and the editor lets that click
        // go (see `mouse_down`).
        .on_dismiss(cx.listener(|this, e: &MouseDownEvent, _, cx| {
            if this.cancel_mouse_menu() {
                this.mouse_menu.dismissed_at = Some(e.position);
            }
            cx.notify();
        }))
        .render(None, chrome, ui);
        Some(el)
    }

    fn in_visual_mode(&self) -> bool {
        self.session.ui.mode.starts_with("visual") || self.session.ui.mode.starts_with("select")
    }

    /// Send typed keys, holding on to them until Neovim has attached so that
    /// typing right after launch isn't lost.
    fn send_keys(&mut self, keys: String) {
        if !self.session.attached && self.error.is_none() {
            self.queued_keys.push(keys);
            return;
        }
        self.send(|nvim| nvim.send_input(&keys));
    }

    /// Mark Neovim as attached and send anything typed while it started.
    fn attached(&mut self) {
        self.session.attached = true;
        self.refresh_title();
        log::debug!(
            "sending {} keys typed during startup",
            self.queued_keys.len()
        );
        for keys in std::mem::take(&mut self.queued_keys) {
            self.send(|nvim| nvim.send_input(&keys));
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // While an IME is composing, keys like Enter and Escape belong to it.
        if self.preedit.is_some() {
            return;
        }
        self.blink.restart(Instant::now());
        let k = &event.keystroke;
        if self.mouse_menu_key(k) {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // j/k and Ctrl+D/Ctrl+U scroll `:messages` when it's cut short; any
        // other key closes it (below), as at a hit-enter prompt.
        if self.session.ui.message_history.is_some() {
            let range = self.message_rows.history_range();
            if let Some(by) = crate::messages::history_scroll_key(k, range) {
                self.scroll_history(by);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if event.prefer_character_input && k.key_char.is_some() {
            return;
        }
        if let Some(keys) = keystroke_to_nvim(k, ALT_IS_META) {
            self.send_keys(keys);
            cx.stop_propagation();
        }
        // `:messages` and typed commands' output stay up until the next
        // key, like the hit-enter prompt.
        let history = self.session.ui.message_history.take().is_some();
        if self.session.ui.dismiss_typed_messages() || history {
            cx.notify();
        }
    }

    /// Call `require("neovim_gpui").<function>(args...)` in Neovim, without
    /// waiting. Widgets use it to report clicks and keys.
    pub fn call_runtime(&self, function: &str, args: Vec<rmpv::Value>) {
        let code = format!("require('neovim_gpui').{function}(...)");
        self.send(|nvim| nvim.notify_lua(&code, args));
    }

    /// The Neovim behind this editor, once attached, for requests that
    /// need an answer.
    pub fn nvim(&self) -> Option<Arc<Neovim>> {
        self.nvim.clone().filter(|_| self.session.attached)
    }

    /// The editor's bounds in the window, as last drawn.
    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds.get()
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// The window's title and whether the buffer has unsaved changes, for
    /// the current buffer (the `title` status item shows it). The window
    /// itself gets them when the editor next draws.
    pub fn window_title(&self) -> Option<(&str, bool)> {
        self.title.as_ref().map(|(t, m, _)| (t.as_str(), *m))
    }

    pub fn ui(&self) -> &UiState {
        &self.session.ui
    }

    /// The fonts and UI sizes the whole window draws with, as of the
    /// editor's last font, zoom or UI settings change.
    pub fn fonts(&self) -> &crate::window_fonts::WindowFonts {
        &self.fonts
    }

    /// Work [`Editor::fonts`] out again after the font, zoom or UI settings
    /// changed.
    fn refresh_fonts(&mut self) {
        self.fonts =
            crate::window_fonts::WindowFonts::new(&self.metrics, &self.ui_settings, self.zoom);
    }

    /// Where each grid was drawn in the last frame, from the editor's
    /// top-left, bottom to top.
    pub fn grid_boxes(&self) -> &[GridBox] {
        &self.grid_boxes
    }

    /// The room made for buffer tab strips in the last frame.
    pub fn strips(&self) -> Strips {
        self.strips
    }

    /// Whether buffer tabs are on (`tabs = false` turns them off).
    pub fn buffer_tabs(&self) -> bool {
        !self.ui_settings.no_tabs
    }

    /// A window position relative to the editor's top-left.
    fn local(&self, position: Point<Pixels>) -> Point<Pixels> {
        match self.bounds.get() {
            Some(bounds) => position - bounds.origin,
            None => position,
        }
    }

    /// The topmost grid under an editor position, and the cell in it, as
    /// the last frame drew them (a hover float's cells are smaller).
    fn grid_at(&self, position: Point<Pixels>) -> Option<(GridId, u64, u64)> {
        let gb = box_at(&self.grid_boxes, position)?;
        let (r, c) = gb.clamped_cell_at(position);
        Some((gb.grid, r, c))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        // A click off the mouse menu closes it, and goes no further, as in
        // other apps; a right click then opens it again where it is (Neovim
        // shows it for the right press that follows).
        let dismissed =
            self.cancel_mouse_menu() || self.mouse_menu.dismissed_at.take() == Some(event.position);
        if dismissed && event.button != MouseButton::Right {
            cx.notify();
            return;
        }
        // Clicking a message dismisses it.
        if let Some(dismissed) = self
            .messages
            .click(self.local(event.position), &mut self.session.ui)
        {
            if dismissed {
                cx.notify();
            }
            return;
        }
        if self.local(event.position).y < self.tabline_height {
            let hit = self.tab_hit(self.local(event.position));
            let command = match (event.button, hit) {
                (MouseButton::Left, Some(TabHit::Select(n))) => format!("tabnext {n}"),
                (MouseButton::Left, Some(TabHit::Close(n)))
                | (MouseButton::Middle, Some(TabHit::Select(n) | TabHit::Close(n))) => {
                    format!("{n}tabclose")
                }
                (MouseButton::Left, Some(TabHit::New)) => "tabnew".into(),
                // A double click on the empty part of the bar.
                (MouseButton::Left, None) if event.click_count == 2 => "tabnew".into(),
                _ => return,
            };
            self.send_mouse(|nvim| nvim.send_input(&format!("<Cmd>{command}<CR>")));
            return;
        }
        let Some(button) = button_name(event.button) else {
            return;
        };
        if !self.session.ui.mouse_enabled {
            return;
        }
        let Some((grid, r, c)) = self.grid_at(self.local(event.position)) else {
            return;
        };
        let mods = mouse_modifiers(&event.modifiers);
        if !self.send_mouse(|nvim| nvim.send_mouse(button, "press", &mods, grid, r, c)) {
            return;
        }
        let held = MouseDrag {
            button,
            grid,
            last_cell: (r as i64, c as i64),
        };
        if is_side_button(event.button) {
            self.side_button = Some(held);
            return;
        }
        self.drag = Some(held);
        // Keep the pointer while the drag leaves the editor.
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The right press that opened the mouse menu ends on the menu, not
        // in Neovim, which would take the pointer's cell for its own
        // drawing of the menu.
        if self.session.ui.mouse_menu_grid().is_some() {
            self.drag = None;
            return;
        }
        let Some(drag) = self.drag else {
            let hover = self.tab_hit(self.local(event.position));
            if hover != self.tab_hover {
                self.tab_hover = hover;
                cx.notify();
            }
            let pointer = self.pointer_at(self.local(event.position));
            if pointer != self.pointer {
                log::trace!("pointer: {pointer:?}");
                self.pointer = pointer;
                cx.notify();
            }
            self.report_mouse_move(event);
            return;
        };
        if let Some(cell) = self.cell_in_grid(drag.grid, self.local(event.position)) {
            self.drag_to(drag, cell, event);
        }
    }

    /// Tell Neovim a held button moved onto `cell` of the drag's grid.
    fn drag_to(&mut self, drag: MouseDrag, (r, c): (i64, i64), event: &MouseMoveEvent) {
        if (r, c) == drag.last_cell {
            return;
        }
        let mods = mouse_modifiers(&event.modifiers);
        let (row, col) = (r.max(0) as u64, c.max(0) as u64);
        self.send_mouse(|nvim| nvim.send_mouse(drag.button, "drag", &mods, drag.grid, row, col));
        self.drag = Some(MouseDrag {
            last_cell: (r, c),
            ..drag
        });
    }

    /// Tell Neovim the drag's button was let go over `cell` of its grid.
    fn release(&mut self, drag: MouseDrag, (r, c): (i64, i64), event: &MouseUpEvent) {
        let mods = mouse_modifiers(&event.modifiers);
        let (row, col) = (r.max(0) as u64, c.max(0) as u64);
        self.send_mouse(|nvim| nvim.send_mouse(drag.button, "release", &mods, drag.grid, row, col));
    }

    fn tab_hit(&self, position: Point<Pixels>) -> Option<TabHit> {
        self.tab_hits
            .iter()
            .find(|(bounds, _)| bounds.contains(&position))
            .map(|(_, hit)| *hit)
    }

    /// With 'mousemoveevent' set, tell Neovim when the pointer enters a new
    /// cell, for hover features.
    fn report_mouse_move(&mut self, event: &MouseMoveEvent) {
        if !self.session.ui.mouse_enabled
            || self.session.ui.option_bool("mousemoveevent") != Some(true)
        {
            return;
        }
        let Some(cell) = self.grid_at(self.local(event.position)) else {
            return;
        };
        if self.last_move_cell == Some(cell) {
            return;
        }
        self.last_move_cell = Some(cell);
        let (grid, r, c) = cell;
        let mods = mouse_modifiers(&event.modifiers);
        self.send_mouse(|nvim| nvim.send_mouse("move", "", &mods, grid, r, c));
    }

    /// The pointer for a window position: a text cursor over text, resize
    /// arrows over window separators and statuslines (dragging them resizes
    /// windows), and an arrow elsewhere.
    fn pointer_at(&self, position: Point<Pixels>) -> CursorStyle {
        if !self.session.attached
            || !self.session.ui.mouse_enabled
            || position.y < self.tabline_height
        {
            return CursorStyle::Arrow;
        }
        let Some((grid, r, c)) = self.grid_at(position) else {
            return CursorStyle::Arrow;
        };
        if grid != GLOBAL_GRID {
            return CursorStyle::IBeam;
        }
        match self.session.ui.border_at(r, c) {
            Some(Border::Vertical) => CursorStyle::ResizeLeftRight,
            Some(Border::Horizontal) => CursorStyle::ResizeUpDown,
            None => CursorStyle::Arrow,
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.take_held(event.button) else {
            return;
        };
        if self.session.ui.mouse_menu_grid().is_some() {
            return;
        }
        cx.notify();
        let cell = self
            .cell_in_grid(drag.grid, self.local(event.position))
            .unwrap_or(drag.last_cell);
        self.release(drag, cell, event);
    }

    /// The press a button's release ends: a side button's own, or the drag.
    fn take_held(&mut self, button: MouseButton) -> Option<MouseDrag> {
        if is_side_button(button) {
            self.side_button.take()
        } else {
            self.drag.take()
        }
    }

    /// A window position as a cell of `grid`, which may lie outside it.
    fn cell_in_grid(&self, grid: GridId, position: Point<Pixels>) -> Option<(i64, i64)> {
        let gb = self.grid_boxes.iter().find(|b| b.grid == grid)?;
        Some(gb.cell_at(position))
    }

    /// Scroll the `:messages` panel `by` rows (down is positive), within
    /// what it showed in the last frame.
    fn scroll_history(&mut self, by: isize) {
        let max = self.message_rows.history_range().max_scroll;
        let ui = &mut self.session.ui;
        let scroll = ui.message_history_scroll.min(max) as isize;
        // Scrolled up from the end, so down takes rows off.
        ui.message_history_scroll = (scroll - by).clamp(0, max as isize) as usize;
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The wheel scrolls `:messages` while it shows cut short, wherever
        // the pointer is; over one that fits, it scrolls as before.
        if self.session.ui.message_history.is_some()
            && self.message_rows.history_range().max_scroll > 0
        {
            let (down, _, _) = wheel_distance(
                event.delta,
                (self.metrics.cell_width, self.metrics.cell_height),
            );
            let (up, _) = self.scrolling.input.notches(down, 0.);
            if up != 0 {
                // Three rows a notch, as 'mousescroll' scrolls a window.
                self.scroll_history(-3 * up as isize);
                cx.notify();
            }
            return;
        }
        if !self.session.ui.mouse_enabled {
            return;
        }
        let Some((grid, r, c)) = self.grid_at(self.local(event.position)) else {
            return;
        };
        self.scroll_grid(event, grid, r, c, cx);
    }

    /// Scroll the window of `grid` (or send wheel events over cell `r, c`).
    pub fn scroll_grid(
        &mut self,
        event: &ScrollEvent,
        grid: GridId,
        r: u64,
        c: u64,
        cx: &mut Context<Self>,
    ) {
        if self.mouse_target().is_none() || !self.session.ui.mouse_enabled {
            return;
        }
        // Trackpads move the text with the fingers, so in a hover float's
        // smaller cells the same swipe is more rows.
        let cell = self
            .grid_boxes
            .iter()
            .find(|b| b.grid == grid)
            .map_or((self.metrics.cell_width, self.metrics.cell_height), |b| {
                (b.cell_width, b.cell_height)
            });
        let (down, right, precise) = wheel_distance(event.delta, cell);

        // A terminal taking keys gets the wheel as Neovim's own TUI gives it:
        // to the program in it if that wants the mouse, else Neovim leaves
        // Terminal mode and scrolls. Scrolling the window ourselves does
        // nothing there, as Terminal mode keeps the end in view.
        let terminal_input = self.session.ui.mode == "terminal"
            && self.session.ui.cursor.is_some_and(|c| c.grid == grid);
        let win = self.session.ui.scroll.get(&grid).and_then(|s| s.win);
        let Some(win) = win.filter(|_| !terminal_input) else {
            // Not a window (or Neovim hasn't described it yet): plain wheel
            // events, in whole notches.
            let (dy, dx) = self.scrolling.input.notches(down, right);
            let mods = mouse_modifiers(&event.modifiers);
            let send = |action: &str, n: i32| {
                for _ in 0..n.unsigned_abs() {
                    self.send_mouse(|nvim| nvim.send_mouse("wheel", action, &mods, grid, r, c));
                }
            };
            send(if dy > 0 { "up" } else { "down" }, dy);
            send(if dx > 0 { "left" } else { "right" }, dx);
            return;
        };
        // A wheel the user mapped in this mode, with these modifiers, goes
        // to Neovim as wheel events, as from the TUI, so the mapping runs;
        // the rest scrolls smoothly. Nothing is mapped, usually.
        let maps = self.session.ui.wheel_maps;
        let (down, right) = if maps.is_empty() {
            (down, right)
        } else {
            let mods = mouse_modifiers(&event.modifiers);
            let (wheel, rest) = self.scrolling.input.take_mapped(maps, &mods, down, right);
            for (action, n) in wheel {
                for _ in 0..n {
                    self.send_mouse(|nvim| nvim.send_mouse("wheel", action, &mods, grid, r, c));
                }
            }
            rest
        };
        let phase = match event.touch_phase {
            TouchPhase::Started => Phase::Started,
            TouchPhase::Moved => Phase::Moved,
            TouchPhase::Ended | TouchPhase::Cancelled => Phase::Ended,
        };
        let now = Instant::now();
        let requests = self.scrolling.input.scroll(
            &mut self.session.ui,
            now,
            (grid, win),
            (down, right),
            precise,
            phase,
        );
        self.send_scroll_requests(requests, cx);
        self.schedule_scroll_tick(cx);
        cx.notify();
    }

    /// Wake the scroller when it next has something to do.
    fn schedule_scroll_tick(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.scrolling.input.next_deadline() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let wait = at.saturating_duration_since(Instant::now());
            cx.background_executor().timer(wait).await;
            this.update(cx, |editor, cx| editor.tick_scroller(cx)).ok();
        })
        .detach();
    }

    fn tick_scroller(&mut self, cx: &mut Context<Self>) {
        let requests = self
            .scrolling
            .input
            .tick(&mut self.session.ui, Instant::now());
        if !requests.is_empty() {
            self.send_scroll_requests(requests, cx);
            self.schedule_scroll_tick(cx);
            cx.notify();
        }
    }

    fn send_scroll_requests(&self, requests: Vec<ScrollRequest>, cx: &mut Context<Self>) {
        for r in requests {
            self.request_scroll(r.grid, r.win, r.axis, r.amount, cx);
        }
    }

    /// Ask Neovim to scroll a window by whole rows or columns for smooth
    /// scrolling, and report back how far it got.
    fn request_scroll(
        &self,
        grid: GridId,
        win: Handle,
        axis: Axis,
        request: i64,
        cx: &mut Context<Self>,
    ) {
        if request == 0 {
            return;
        }
        let Some(nvim) = self.mouse_target().cloned() else {
            return;
        };
        // How far it went comes back as a notification, in order with the
        // redraws; only a failure is handled here.
        cx.spawn(async move |this, cx| {
            let result = match axis {
                Axis::Vertical => nvim.scroll_window(win, request).await.map(drop),
                Axis::Horizontal => nvim.scroll_window_sideways(win, request).await.map(drop),
            };
            if let Err(err) = result {
                log::warn!("scrolling window {win:?} failed: {err}");
                this.update(cx, |editor, cx| {
                    if let Some(scroll) = editor.session.ui.scroll.get_mut(&grid) {
                        match axis {
                            Axis::Vertical => scroll.request_done(request, 0),
                            Axis::Horizontal => scroll.h.request_done(request, 0, scroll.h.textoff),
                        }
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Start a timer for each new message that should go away on its own.
    fn schedule_message_dismissal(&mut self, cx: &mut Context<Self>) {
        self.messages
            .schedule_dismissal(&self.session.ui.messages, cx, |editor, serial| {
                editor.session.ui.dismiss_message(serial)
            });
    }

    /// The frame for an external window shown in a dock, if Neovim has
    /// drawn it: its grid, and the cursor when it's there.
    pub fn external_frame(
        &self,
        win: Handle,
        area: gpui::Size<Pixels>,
        window: &Window,
    ) -> Option<(GridId, Frame)> {
        let grid = self.session.ui.external_grid(win)?;
        let layout = Layout {
            tabline_height: px(0.),
            area,
            focused: self.focused,
            cursor_on: self.cursor_on,
            mouse: None,
            scrollbars: self.scrolling.bars.shown().clone(),
            ui_font: self.fonts.ui.clone(),
            ui_metrics: self.fonts.ui_metrics,
            float_frames: !self.ui_settings.plain_floats,
            strips: Strips::none(),
            messages_inset: px(0.),
            cmdline_below: false,
            message_rows: Default::default(),
            message_line: Default::default(),
        };
        let frame = build_grid_frame(&self.session.ui, &self.metrics, grid, &layout, window)?;
        Some((grid, frame))
    }

    /// The room the plugins' notifications take at the bottom right, for
    /// the workspace to set as it lays them out: messages stack above it.
    pub fn messages_inset(&self) -> Rc<Cell<Pixels>> {
        self.messages.inset()
    }

    /// How far up from the editor's bottom the plugins' notifications
    /// start: above the statusline under the windows, like the toasts, and
    /// above the message line where they would cover it.
    pub fn notices_bottom(&self) -> Pixels {
        let area = self.bounds.get().map_or(self.initial_area, |b| b.size);
        let corner = crate::renderer::corner_bottom(area.height, self.statusline_top);
        let inset = self.messages.inset().get();
        area.height - crate::renderer::notices_bottom(corner, area.width, inset, self.message_line)
    }

    /// Which message line pieces the layout has no item for, shared with
    /// the workspace, which sets it from the layout.
    pub fn unlisted(&self) -> Rc<Cell<crate::status::Unlisted>> {
        self.unlisted.clone()
    }

    /// The mode of the panel that has the keyboard, shared with the
    /// workspace, which sets it as it draws.
    pub fn panel_mode(&self) -> Rc<Cell<Option<crate::status::ModeKind>>> {
        self.panel_mode.clone()
    }

    /// The external window's grid, if Neovim has drawn it.
    pub fn external_grid(&self, win: Handle) -> Option<GridId> {
        self.session.ui.external_grid(win)
    }

    /// Ask Neovim to make an external window's grid fit `area`.
    pub fn fit_external(&mut self, grid: GridId, area: gpui::Size<Pixels>, cx: &mut Context<Self>) {
        let cells = self.metrics.grid_size(area);
        let grids = &self.session.ui.grids;
        let Some(size) = self.sizing.external(grid, cells, |g| grids.contains_key(g)) else {
            return;
        };
        let Some(nvim) = self.nvim() else { return };
        cx.background_spawn(async move {
            if let Err(err) = nvim.ui_try_resize_grid(grid, size.0, size.1).await {
                log::warn!(
                    "resizing grid {grid} to {}x{} failed: {err}",
                    size.0,
                    size.1
                );
            }
        })
        .detach();
    }

    /// The cell of an external window's grid under a point `local` to where
    /// it's drawn.
    pub fn external_cell(&self, local: Point<Pixels>) -> (i64, i64) {
        (
            (local.y / self.metrics.cell_height).floor() as i64,
            (local.x / self.metrics.cell_width).floor() as i64,
        )
    }

    /// A press in an external window's grid: the editor takes the keyboard
    /// (the keys go to Neovim, now in that window) and Neovim gets the click.
    pub fn grid_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        grid: GridId,
        (r, c): (i64, i64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        let Some(button) = button_name(event.button) else {
            return;
        };
        if !self.session.ui.mouse_enabled {
            return;
        }
        let (row, col) = (r.max(0) as u64, c.max(0) as u64);
        let mods = mouse_modifiers(&event.modifiers);
        if !self.send_mouse(|nvim| nvim.send_mouse(button, "press", &mods, grid, row, col)) {
            return;
        }
        let held = MouseDrag {
            button,
            grid,
            last_cell: (r, c),
        };
        if is_side_button(event.button) {
            self.side_button = Some(held);
        } else {
            self.drag = Some(held);
        }
    }

    /// The mouse moved over an external window's grid, maybe dragging.
    pub fn grid_mouse_move(&mut self, event: &MouseMoveEvent, grid: GridId, cell: (i64, i64)) {
        if let Some(drag) = self.drag.filter(|d| d.grid == grid) {
            self.drag_to(drag, cell, event);
        }
    }

    /// A button let go over an external window's grid.
    pub fn grid_mouse_up(&mut self, event: &MouseUpEvent, grid: GridId, cell: (i64, i64)) {
        let Some(drag) = self.take_held(event.button) else {
            return;
        };
        let cell = if drag.grid == grid {
            cell
        } else {
            drag.last_cell
        };
        self.release(drag, cell, event);
    }

    /// Tell Neovim where the completion menu is when that changes, so it
    /// can put the selected item's docs beside it.
    fn sync_pum_bounds(&mut self, bounds: Option<nvim_ui::PumBounds>) {
        if bounds == self.pum_bounds {
            return;
        }
        self.pum_bounds = bounds;
        if let Some(bounds) = bounds {
            self.send(|nvim| nvim.pum_set_bounds(bounds));
        }
    }

    /// Neovim has drawn a screen since attaching.
    fn has_screen(&self) -> bool {
        self.session.ui.grids.contains_key(&GLOBAL_GRID)
    }

    /// Ask Neovim to match the window size, if it changed.
    fn sync_size(&mut self, area: gpui::Size<Pixels>, cx: &mut Context<Self>) {
        let size = self.metrics.grid_size(area);
        // Until Neovim has drawn its first screen (after the user's config)
        // it has no windows, so no strip bands, and resizing for that would
        // only be undone once they arrive.
        let ready = self.session.attached && self.has_screen();
        if let Some(resize) = self.sizing.want(size, ready) {
            self.send_resize(resize, cx);
        }
    }

    /// Ask Neovim for `size`, then for the size wanted by the time it
    /// answers if that has changed. Dragging a window edge changes the size
    /// every frame, and each resize makes Neovim redraw every grid.
    fn send_resize(&mut self, resize: Resize, cx: &mut Context<Self>) {
        let Some(nvim) = self.nvim.clone() else {
            self.sizing.answered(resize, false);
            return;
        };
        let size = resize.size;
        cx.spawn(async move |this, cx| {
            let resized = if resize.keep_proportions {
                log::debug!(
                    "resizing to {}x{}, keeping the session's proportions",
                    size.0,
                    size.1
                );
                nvim.ui_try_resize_keeping_proportions(size.0, size.1).await
            } else {
                nvim.ui_try_resize(size.0, size.1).await
            };
            if let Err(err) = resized {
                log::warn!("resize to {}x{} failed: {err}", size.0, size.1);
            }
            this.update(cx, |editor, cx| {
                if let Some(next) = editor.sizing.answered(resize, editor.session.attached) {
                    editor.send_resize(next, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// How a session starts: attach at this grid size, or Neovim was attached
/// already (by [`start_neovim`]) and this is how that went.
enum Attach {
    Size((u64, u64)),
    Done(anyhow::Result<nvim_ui::ApiInfo>),
    /// `:connect` attached to it before leaving the last one, and this is
    /// where its windows are.
    Connected(nvim_ui::ApiInfo, Option<nvim_ui::WindowLayout>),
}

/// How a connection to Neovim ended.
enum Ended {
    /// Neovim exited (`:qa`): close the window.
    Exited,
    /// The view is gone, or attaching failed (the error screen says why).
    Stop,
    /// `:restart`: attach to the Neovim at this address.
    Restart { addr: String },
    /// `:connect`: Neovim has detached us and closed our channel. Attach to
    /// the Neovim at `addr`; if that fails, go back to this one through its
    /// server at `back`.
    Connect { addr: String, back: Option<String> },
}

/// Drive the Neovim connection: attach, then apply redraw batches until it
/// exits. When `:restart` or `:connect` hands the window to another Neovim,
/// attach to that one and carry on.
async fn run(
    nvim: Arc<Neovim>,
    notifications: async_channel::Receiver<Notification>,
    attach: Attach,
    this: WeakEntity<Editor>,
    cx: &mut AsyncWindowContext,
) {
    let (mut nvim, mut notifications, mut attach) = (nvim, notifications, attach);
    // An error to show once attached: why `:connect` left us where we were.
    let mut notice: Option<String> = None;
    // An embedded Neovim stops when we let go of it; the server `:restart`
    // starts in its place should too. One we `:connect` to is the user's.
    loop {
        let ended = session(&nvim, notifications, attach, notice.take(), &this, cx).await;
        // Going back to the Neovim a failed `:connect` left (#290).
        let mut same_neovim = false;
        let (next, rx, next_attach) = match ended {
            Ended::Stop => return,
            Ended::Exited => {
                // Quit to move to another folder: start Neovim there.
                let Ok(Some(config)) = this.update(cx, |editor, _| editor.switch_to.take()) else {
                    break;
                };
                let dir = config.cwd.clone().unwrap_or_default();
                log::info!("starting Neovim in {}", dir.display());
                let spawned = {
                    let config = config.clone();
                    cx.background_executor()
                        .spawn(async move { config.resolve() })
                        .await
                        .and_then(|config| Neovim::spawn(&config))
                };
                match spawned {
                    Ok((next, rx)) => {
                        this.update(cx, |editor, _| editor.config = config).ok();
                        (next, rx, None)
                    }
                    Err(err) => {
                        log::error!("could not start Neovim in {}: {err}", dir.display());
                        this.update(cx, |editor, cx| {
                            editor.config = config;
                            editor.nvim = None;
                            editor.session.attached = false;
                            editor.error = Some(StartError::new(err.to_string()));
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                }
            }
            Ended::Restart { addr } => {
                log::info!("attaching to the restarted Neovim at {addr}");
                let (next, rx) = match connect(&addr) {
                    Ok(pair) => pair,
                    Err(err) => {
                        log::error!("could not connect to {addr}: {err}");
                        this.update(cx, |editor, cx| {
                            editor.error = Some(StartError::unreachable(format!(
                                "Couldn't connect to the restarted Neovim at {addr}: {err}"
                            )));
                            cx.notify();
                        })
                        .ok();
                        return;
                    }
                };
                // `:restart` started it from the one we had, in its
                // environment.
                next.set_environment(nvim.environment());
                if let Err(err) = next.own_server() {
                    log::warn!("could not set up the restarted Neovim: {err}");
                }
                (next, rx, None)
            }
            Ended::Connect { addr, back } => {
                // Switch only once the new Neovim is attached: a typo, or a
                // server that isn't up yet, leaves us where we were (#99).
                let Ok(size) = this.update(cx, |editor, _| editor.sizing.requested()) else {
                    return;
                };
                // Plain `:connect` leaves the Neovim it came from running,
                // but letting go of one of ours stops it: go back to it
                // instead if that would lose unsaved changes (#350).
                let refused = match back.as_deref() {
                    Some(back) if !nvim.is_shared() => {
                        refuse_connect(back, &addr, cx.background_executor()).await
                    }
                    _ => None,
                };
                if let Some((home, rx, message)) = refused {
                    log::info!("{message}");
                    home.take_over(&nvim);
                    notice = Some(message);
                    same_neovim = true;
                    (home, rx, None)
                } else {
                    log::info!("attaching to the Neovim at {addr}");
                    match connect_ui(&addr, size, cx.background_executor()).await {
                        Ok((next, rx, info, layout)) => {
                            (next, rx, Some(Attach::Connected(info, layout)))
                        }
                        Err(err) => {
                            let message = format!("Couldn't connect to {addr}: {err:#}");
                            log::error!("{message}");
                            match back.as_deref().map(connect) {
                                Some(Ok((home, rx))) => {
                                    log::info!("going back to the Neovim we left");
                                    home.take_over(&nvim);
                                    notice = Some(message);
                                    same_neovim = true;
                                    (home, rx, None)
                                }
                                failed => {
                                    if let Some(Err(err)) = failed {
                                        log::error!(
                                            "could not go back to the Neovim we left: {err}"
                                        );
                                    }
                                    this.update(cx, |editor, cx| {
                                        editor.error = Some(StartError::unreachable(message));
                                        cx.notify();
                                    })
                                    .ok();
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        };
        let next = Arc::new(next);
        let Ok(next_size) = this.update(cx, |editor, cx| {
            editor.nvim = Some(next.clone());
            editor.next_session(same_neovim, cx)
        }) else {
            return;
        };
        let next_attach = next_attach.unwrap_or(Attach::Size(next_size));
        (nvim, notifications, attach) = (next, rx, next_attach);
    }

    // The notification stream ends when Neovim exits (e.g. after `:qa`).
    log::info!("Neovim exited");
    cx.update(|window, _cx| window.remove_window()).ok();
}

#[cfg(unix)]
fn connect(addr: &str) -> std::io::Result<(Neovim, async_channel::Receiver<Notification>)> {
    Neovim::connect(addr)
}

#[cfg(not(unix))]
fn connect(_addr: &str) -> std::io::Result<(Neovim, async_channel::Receiver<Notification>)> {
    Err(std::io::Error::other("not supported on this platform yet"))
}

/// How long `:connect` waits for the server to take us as its UI. Our
/// channel to the Neovim it came from is closed by then, so a socket that
/// never answers mustn't leave the window waiting for good.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
// A restarted Neovim we left for `:connect` mustn't quit before we can go
// back to it (#333).
const _: () = assert!(CONNECT_TIMEOUT.as_secs() * 2 <= nvim_ui::QUIT_WITHOUT_UI_AFTER.as_secs());

/// [`Neovim::refuse_connect`], giving up (and going ahead) if the Neovim
/// we left doesn't answer.
#[cfg(unix)]
async fn refuse_connect(
    back: &str,
    addr: &str,
    executor: &gpui::BackgroundExecutor,
) -> Option<(Neovim, async_channel::Receiver<Notification>, String)> {
    match Neovim::refuse_connect(back, addr)
        .with_timeout(CONNECT_TIMEOUT, executor)
        .await
    {
        Ok(refused) => refused,
        Err(_) => {
            log::warn!("the Neovim we left didn't say whether it has unsaved changes");
            None
        }
    }
}

#[cfg(not(unix))]
async fn refuse_connect(
    _back: &str,
    _addr: &str,
    _executor: &gpui::BackgroundExecutor,
) -> Option<(Neovim, async_channel::Receiver<Notification>, String)> {
    None
}

/// `:connect`: reach the Neovim at `addr` and attach to it, before the
/// window lets go of the one it has.
async fn connect_ui(
    addr: &str,
    size: (u64, u64),
    executor: &gpui::BackgroundExecutor,
) -> anyhow::Result<(
    Neovim,
    async_channel::Receiver<Notification>,
    nvim_ui::ApiInfo,
    Option<nvim_ui::WindowLayout>,
)> {
    let (nvim, rx) = connect(addr)?;
    let (info, layout, _) = attach_ui(&nvim, std::future::ready(size))
        .with_timeout(CONNECT_TIMEOUT, executor)
        .await
        .map_err(|_| anyhow::anyhow!("no answer in {} seconds", CONNECT_TIMEOUT.as_secs()))??;
    Ok((nvim, rx, info, layout))
}

/// Check Neovim's version, then attach to it as its UI, at the grid size
/// `size` gives, which is awaited once Neovim is ready to attach. Also the
/// size it attached at, and for a server we connected to, where its
/// windows are, for the session's [`UiState::pending_layout`].
async fn attach_ui(
    nvim: &Neovim,
    size: impl std::future::Future<Output = (u64, u64)>,
) -> anyhow::Result<(nvim_ui::ApiInfo, Option<nvim_ui::WindowLayout>, (u64, u64))> {
    let info = nvim.get_api_info().await?;
    if info.version < MIN_VERSION {
        anyhow::bail!(
            "Neovim {} is too old; {MIN_VERSION} or newer is required",
            info.version
        );
    }
    // Before attaching, so it's in place before the user's config runs.
    if let Err(err) = nvim.install_config_hook(info.channel_id).await {
        log::warn!("could not install the config hook: {err}");
    }
    let (cols, rows) = size.await;
    let layout = if nvim.drawn_before() {
        // A server an earlier UI may have drawn (`:connect`, #98), or the
        // one a failed `:connect` took us from (#99).
        Some(
            nvim.ui_attach_shared(cols, rows, &UiOptions::default(), info.version)
                .await?,
        )
    } else {
        nvim.ui_attach(cols, rows, &UiOptions::default()).await?;
        None
    };
    Ok((info, layout, (cols, rows)))
}

/// What [`session`] does after [`Editor::on_notification`].
enum Flow {
    /// Wait for the next notification.
    Continue,
    /// `g:neovim_gpui` turns off these UI extensions: stop drawing each,
    /// then ask Neovim to stop sending it. Asking awaits, so the session
    /// does it outside the update.
    TurnOff(Vec<String>),
}

/// One Neovim, from attaching until it goes away.
async fn session(
    nvim: &Arc<Neovim>,
    notifications: async_channel::Receiver<Notification>,
    attach: Attach,
    notice: Option<String>,
    this: &WeakEntity<Editor>,
    cx: &mut AsyncWindowContext,
) -> Ended {
    let early = matches!(attach, Attach::Done(_));
    let (result, layout) = match attach {
        Attach::Size(size) => match attach_ui(nvim, std::future::ready(size)).await {
            Ok((info, layout, _)) => (Ok(info), layout),
            Err(err) => (Err(err), None),
        },
        Attach::Done(result) => (result, None),
        Attach::Connected(info, layout) => (Ok(info), layout),
    };
    let ok = this
        .update(cx, |editor, cx| {
            match &result {
                Ok(info) => {
                    log::info!(
                        "attached to Neovim {} (channel {})",
                        info.version,
                        info.channel_id
                    );
                    editor.attached();
                    editor.session.ui.pending_layout = layout;
                    // Neovim was sized before the window was laid out (and
                    // the user's 'guifont' changes the cell size): don't
                    // draw its first screen at the wrong size.
                    editor.sizing.hold_first_screen(early);
                    cx.emit(EditorEvent::Attached);
                }
                Err(err) => {
                    log::error!("failed to attach to Neovim: {err:#}");
                    editor.error = Some(StartError::new(format!("{err:#}")));
                }
            }
            cx.notify();
        })
        .is_ok();
    if !ok || result.is_err() {
        return Ended::Stop;
    }
    if let Some(message) = notice
        && let Err(err) = nvim.echo_error(&message)
    {
        log::warn!("could not show {message:?}: {err}");
    }
    // The way back if `:connect` goes nowhere. `:connect` closes our
    // channel before we hear of it, so ask now, but don't wait for the
    // answer: Neovim may not give it until a prompt at startup is answered.
    // Dropped (and so cancelled) when the session ends.
    let back: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let _asking_for_back = {
        let (nvim, back) = (nvim.clone(), back.clone());
        cx.background_executor().spawn(async move {
            match nvim.server_address().await {
                Ok(addr) if !addr.is_empty() => {
                    if let Ok(mut back) = back.lock() {
                        *back = Some(addr);
                    }
                }
                Ok(_) => {}
                Err(err) => log::warn!("could not ask for Neovim's server address: {err}"),
            }
        })
    };
    // Where `:restart` said the new Neovim is, once this one has gone.
    let mut restart_to: Option<String> = None;

    let mut pending: Vec<RedrawEvent> = Vec::new();
    while let Ok(mut note) = notifications.recv().await {
        if note.method == "redraw" {
            // Neovim splits a big redraw (a sideways scroll rewrites every
            // line) over several notifications, with `flush` only in the
            // last. Applying the pieces as they come would let a frame draw
            // the grid half updated, so hold them until then. Decoded on the
            // RPC reader thread.
            let events = std::mem::take(&mut note.redraw);
            for e in &events {
                match e {
                    RedrawEvent::Restart { listen_addr } => restart_to = Some(listen_addr.clone()),
                    // Neovim has detached us: nothing more comes here, not
                    // even a `flush`.
                    RedrawEvent::Connect { server_addr } => {
                        return Ended::Connect {
                            addr: server_addr.clone(),
                            back: back.lock().ok().and_then(|b| b.clone()),
                        };
                    }
                    _ => {}
                }
            }
            pending.extend(events);
            let Some(end) = pending
                .iter()
                .rposition(|e| matches!(e, RedrawEvent::Flush))
            else {
                continue;
            };
            let rest = pending.split_off(end + 1);
            note.redraw = std::mem::replace(&mut pending, rest);
        }
        let mid_redraw = !pending.is_empty();
        let Ok(flow) = this.update(cx, |editor, cx| {
            editor.on_notification(note, mid_redraw, cx)
        }) else {
            return Ended::Stop; // The view is gone.
        };
        match flow {
            Flow::Continue => {}
            Flow::TurnOff(names) => {
                for name in names {
                    log::info!("g:neovim_gpui turns off {name}");
                    // Stop drawing it first: a plugin that asked for it with
                    // vim.ui_attach (noice.nvim) keeps Neovim sending it to us.
                    if this
                        .update(cx, |editor, _| editor.session.ui.disable_extension(&name))
                        .is_err()
                    {
                        return Ended::Stop;
                    }
                    if let Err(err) = nvim.set_ui_option(&name, false).await {
                        log::warn!("could not turn off {name}: {err}");
                    }
                }
            }
        }
    }

    // The notification stream ends when Neovim exits (`:qa`, or after
    // `:restart` started its successor).
    match restart_to {
        Some(addr) => Ended::Restart { addr },
        None => Ended::Exited,
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = &self.error {
            return self.error_screen(error, cx).into_any_element();
        }

        self.update_metrics(window, cx);
        if self.session.attached {
            self.sync_window_title(window);
        }
        // With buffer tabs, Neovim's tab pages aren't another row of tabs
        // above them: the status bar lists them (see `Workspace`).
        self.tabline_height = if self.ui_settings.no_tabs {
            tabline_height(
                &self.session.ui,
                self.metrics.cell_height,
                self.fonts.ui_metrics,
            )
        } else {
            px(0.)
        };
        let mut area = self.bounds.get().map_or(self.initial_area, |b| b.size);
        area.height = (area.height - self.tabline_height).max(px(0.));
        // Each row that windows start on gets a band for the buffer tab
        // strips, taken from Neovim's grid.
        let strip_height = if self.session.attached && !self.ui_settings.no_tabs {
            self.fonts.ui_metrics.tab_bar
        } else {
            px(0.)
        };
        if self.sizing.first_screen(self.has_screen()) {
            self.hold_for_layout(cx);
        }
        let strips = Strips::new(&self.session.ui, strip_height);
        if strips.count() != self.strips.count() {
            // Neovim laid the windows out with no room for the new band (or
            // with room for one that's gone).
            self.hold_for_layout(cx);
        }
        self.strips = strips;
        let grid_area = gpui::size(area.width, (area.height - strips.total()).max(px(0.)));
        if !self.awaiting_placement(window, cx) {
            self.sync_size(grid_area, cx);
        }
        let neovim_size = self
            .session
            .ui
            .grids
            .get(&GLOBAL_GRID)
            .map(|g| (g.width as u64, g.height as u64));
        if self.sizing.holding(neovim_size, Instant::now())
            && let Some(frame) = self.last_frame.clone()
        {
            return self.frame_view(frame, window, cx);
        }
        self.sizing.end_hold();
        self.schedule_message_dismissal(cx);

        let animating = self
            .scrolling
            .input
            .step_animation(&mut self.session.ui, Instant::now());
        let Opacity {
            alpha: scrollbars,
            fading,
            fade_at,
        } = self
            .scrolling
            .bars
            .opacity(&self.session.ui.scroll, Instant::now());
        self._animation_task = None;
        if animating || fading {
            match animation::next_frame(cx.power_mode()) {
                animation::Frame::Next => window.request_animation_frame(),
                animation::Frame::After(delay) => {
                    // From now, not from when the task first runs (after
                    // this frame is painted).
                    let due = Instant::now() + delay;
                    self._animation_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(due.saturating_duration_since(Instant::now()))
                            .await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    }));
                }
            }
        }
        // While fully shown, nothing changes until the fade starts.
        self.scrolling.bars.wake_for_fade(fade_at, cx);

        let blink = self
            .session
            .ui
            .cursor_style()
            .blink
            .filter(|_| self.focused);
        let cursor_on = self.blink.phase(blink, cx);
        self.cursor_on = cursor_on;
        let layout = Layout {
            tabline_height: self.tabline_height,
            area,
            focused: self.focused,
            cursor_on,
            mouse: Some(self.local(window.mouse_position())),
            scrollbars,
            ui_font: self.fonts.ui.clone(),
            ui_metrics: self.fonts.ui_metrics,
            float_frames: !self.ui_settings.plain_floats,
            strips,
            messages_inset: self.messages.inset().get(),
            cmdline_below: self.cmdline_below,
            message_rows: self.message_rows.clone(),
            message_line: crate::status::message_line(
                &self.session.ui,
                self.unlisted.get(),
                self.panel_mode.get(),
            ),
        };
        hover_metrics(
            &self.session.ui,
            &self.metrics,
            &mut self.hover_metrics,
            window,
        );
        let fonts = Fonts {
            main: &self.metrics,
            hover: &self.hover_metrics,
        };
        let mut frame = build_frame(
            &self.session.ui,
            &fonts,
            &layout,
            self.preedit.as_deref(),
            window,
        );
        self.ime_cursor = frame.ime_cursor;
        self.cmdline_below = frame.cmdline_below;
        self.sync_pum_bounds(frame.pum_bounds);
        self.tab_hits = std::mem::take(&mut frame.tab_hits);
        self.messages
            .set_hits(std::mem::take(&mut frame.message_hits));
        // The workspace draws the buffer tab strips from these boxes, and it
        // renders before this view does: when they move (a tab page closed,
        // say, bringing back windows it hid), draw once more so the strips
        // follow, rather than waiting for the next redraw from Neovim.
        // The same for the plugins' notifications, which stay above the
        // statusline and the message line.
        if self.grid_boxes != frame.grid_boxes
            || self.statusline_top != frame.statusline_top
            || self.message_line != frame.message_line
        {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        self.statusline_top = frame.statusline_top;
        self.message_line = frame.message_line;
        self.grid_boxes = std::mem::take(&mut frame.grid_boxes);
        let frame = Rc::new(frame);
        self.last_frame = Some(frame.clone());
        // The window shows this Neovim's own frame from now: the mouse may
        // go to it.
        self.session.drawn = true;
        self.frame_view(frame, window, cx)
    }
}

impl Editor {
    /// Keep showing the last frame until Neovim's grid is the size asked
    /// for, for up to [`HOLD_FOR_LAYOUT`], rather than draw it laid out for
    /// another size and then reflow it.
    /// Whether to leave Neovim's size alone for now, while the window
    /// manager is expected to resize the window (see
    /// [`last_size::Placement`]).
    fn awaiting_placement(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(first) = &mut self.first_window else {
            return false;
        };
        let ready = self.session.attached && self.session.ui.grids.contains_key(&GLOBAL_GRID);
        match first.wait(window.viewport_size(), ready, Instant::now()) {
            last_size::Wait::No => {
                if first.done() {
                    self.first_window = None;
                }
                false
            }
            last_size::Wait::Yes => true,
            last_size::Wait::Frame => {
                window.request_animation_frame();
                true
            }
            last_size::Wait::Until(until) => {
                cx.spawn(async move |this, cx| {
                    let wait = until.saturating_duration_since(Instant::now());
                    cx.background_executor().timer(wait).await;
                    this.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
                true
            }
        }
    }

    fn hold_for_layout(&mut self, cx: &mut Context<Self>) {
        if !self.sizing.hold(self.last_frame.is_some(), Instant::now()) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD_FOR_LAYOUT).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The editor's element: input handling, and `frame` painted.
    fn frame_view(
        &mut self,
        frame: Rc<Frame>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let pointer = self.pointer;
        let dragging = self.drag.is_some();
        let shared_bounds = self.bounds.clone();
        let mouse_menu = self.mouse_menu_view(&frame, window.viewport_size().height, cx);
        let mut el = div()
            .size_full()
            .bg(frame.background)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|editor, _: &menu::CloseWindow, window, _| {
                if editor.session.attached {
                    editor.menu_command("<Cmd>confirm quit<CR>");
                } else {
                    window.remove_window();
                }
            }))
            .on_action(cx.listener(|e, _: &menu::Save, _, _| e.menu_command("<Cmd>write<CR>")))
            .on_action(cx.listener(|e, _: &menu::Undo, _, _| e.menu_command("<Cmd>undo<CR>")))
            .on_action(cx.listener(|e, _: &menu::Redo, _, _| e.menu_command("<Cmd>redo<CR>")))
            .on_action(cx.listener(|e, _: &menu::Cut, _, _| {
                if e.in_visual_mode() {
                    e.menu_command("\"+d");
                }
            }))
            .on_action(cx.listener(|e, _: &menu::Copy, _, _| {
                if e.in_visual_mode() {
                    e.menu_command("\"+y");
                }
            }))
            .on_action(cx.listener(|e, _: &menu::Paste, _, _| {
                e.menu_command("<Cmd>lua vim.api.nvim_paste(vim.fn.getreg('+'), true, -1)<CR>")
            }))
            .on_action(
                cx.listener(|e, _: &menu::SelectAll, _, _| e.menu_command("<C-\\><C-n>ggVG")),
            )
            .on_action(cx.listener(|e, _: &menu::ZoomIn, _, cx| e.zoom(1, cx)))
            .on_action(cx.listener(|e, _: &menu::ZoomOut, _, cx| e.zoom(-1, cx)))
            .on_action(cx.listener(|e, _: &menu::ResetZoom, _, cx| e.zoom(0, cx)));
        for button in MOUSE_BUTTONS {
            el = el
                .on_mouse_down(button, cx.listener(Self::mouse_down))
                .on_mouse_up(button, cx.listener(Self::mouse_up))
                // A drag (selecting text, resizing a split) let go over a dock.
                .on_mouse_up_out(button, cx.listener(Self::mouse_up));
        }
        el.on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll))
            .child(
                canvas(
                    move |bounds, window, _| {
                        // Docks opening or closing move and resize the editor;
                        // draw again at the new size, which resizes the grid.
                        // (Too late to redraw this frame, so ask for the next.)
                        if shared_bounds.get() != Some(bounds) {
                            shared_bounds.set(Some(bounds));
                            window.on_next_frame(|window, _| window.refresh());
                        }
                        window.insert_hitbox(bounds, HitboxBehavior::Normal)
                    },
                    move |bounds, hitbox, window, cx| {
                        // Text typed or composed with an IME arrives through this.
                        window.handle_input(
                            &focus_handle,
                            ElementInputHandler::new(bounds, entity),
                            cx,
                        );
                        // Only over the editor, so the docks' edges and
                        // widgets keep their own pointers. While dragging (a
                        // split border, a selection) keep it wherever the
                        // mouse goes.
                        if dragging {
                            window.set_window_cursor_style(pointer);
                        } else {
                            window.set_cursor_style(pointer, &hitbox);
                        }
                        // Floats and panels near the edge stay off the docks.
                        let mask = gpui::ContentMask { bounds };
                        // The floating layer goes over the tab strips, in
                        // `floating_layer`.
                        window.with_content_mask(Some(mask), |window| {
                            frame.paint_below(bounds.origin, window, cx)
                        })
                    },
                )
                .size_full(),
            )
            .children(mouse_menu)
            .into_any_element()
    }
}

/// The editor's floating layer (floats, messages, the command line, the
/// popup menu and the cursor), painted over the buffer tab strips the
/// workspace lays over the editor, as it is over the windows. Goes right
/// after the strips, over the editor's bounds.
///
/// Where a float covers a strip, the strip mustn't take the mouse: the
/// layer blocks it there and hands the mouse to the editor, as if the strip
/// weren't there. (The editor's own handlers would see the editor as
/// covered by the block too; a button let go there still reaches it as a
/// mouse up outside.)
pub fn floating_layer(editor: &Entity<Editor>) -> gpui::AnyElement {
    let (state, events) = (editor.clone(), editor.downgrade());
    canvas(
        move |bounds, window, cx| {
            let e = state.read(cx);
            let frame = e.error.is_none().then(|| e.last_frame.clone()).flatten();
            let covers: Vec<Hitbox> = frame
                .iter()
                .flat_map(|f| f.strip_covers.iter())
                .map(|c| window.insert_hitbox(*c + bounds.origin, HitboxBehavior::BlockMouse))
                .collect();
            (frame, covers, e.pointer)
        },
        move |bounds, (frame, covers, pointer), window, cx| {
            let Some(frame) = frame else {
                return;
            };
            let mask = gpui::ContentMask { bounds };
            window.with_content_mask(Some(mask), |window| {
                frame.paint_above(bounds.origin, window, cx)
            });
            if covers.is_empty() {
                return;
            }
            for cover in &covers {
                window.set_cursor_style(pointer, cover);
            }
            let covers = Rc::new(covers);
            let hovered =
                |covers: &[Hitbox], window: &Window| covers.iter().any(|c| c.is_hovered(window));
            let (c, e) = (covers.clone(), events.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hovered(&c, window) {
                    e.update(cx, |e, cx| e.mouse_down(event, window, cx)).ok();
                }
            });
            let (c, e) = (covers.clone(), events.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hovered(&c, window) {
                    e.update(cx, |e, cx| e.mouse_move(event, window, cx)).ok();
                }
            });
            let (c, e) = (covers, events.clone());
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && c.iter().any(|c| c.should_handle_scroll(window))
                {
                    e.update(cx, |e, cx| e.scroll(event, window, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

impl Editor {
    /// What to show when Neovim can't be started: what went wrong, where we
    /// looked, how to fix it, and a way to try again.
    fn error_screen(&self, error: &StartError, cx: &mut Context<Self>) -> impl IntoElement {
        // No colorscheme without Neovim: the tokens for its default one.
        let chrome = crate::theme::Chrome::from_ui(&self.session.ui);
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .max_w(px(640.))
            .child(
                div()
                    .text_xl()
                    .text_color(chrome.error)
                    .child(if error.install_advice {
                        "Couldn't start Neovim"
                    } else {
                        "Couldn't connect to Neovim"
                    }),
            )
            .child(div().child(error.message.clone()));
        if error.install_advice {
            body = body.child(div().child(format!(
                "Install Neovim {MIN_VERSION} or newer, or set NVIM_GPUI_NVIM to the path of the nvim binary, then try again."
            )));
        }
        body = body.child(
            div()
                .id("retry")
                .px_3()
                .py_1()
                .w(px(96.))
                .flex()
                .justify_center()
                .rounded(crate::theme::RADIUS_ROW)
                .border_1()
                .border_color(chrome.border_strong)
                .bg(chrome.raised_bg)
                .hover(move |s| s.bg(chrome.hover_bg))
                .cursor_pointer()
                // It starts a local Neovim, whatever failed before.
                .child(if error.install_advice {
                    "Try again"
                } else {
                    "Start Neovim"
                })
                .on_click(cx.listener(|editor, _, window, cx| editor.start(window, cx))),
        );
        if !error.searched.is_empty() {
            let list = error
                .searched
                .iter()
                .map(|dir| div().pl_4().child(dir.display().to_string()));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .text_sm()
                    .text_color(chrome.muted)
                    .child("Looked in:")
                    .children(list),
            );
        }
        div()
            .id("error")
            .size_full()
            .overflow_y_scroll()
            .p_8()
            .bg(chrome.editor_bg)
            .text_color(chrome.editor_fg)
            .child(body)
    }
}

/// Text input from the platform: typed characters, dead keys, and IME
/// composition. Neovim owns the buffer, so there's no document to expose; we
/// only track the composition (marked) text and forward committed text.
impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.preedit.as_ref()?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let range = range.start.min(utf16.len())..range.end.min(utf16.len());
        *adjusted_range = Some(range.clone());
        Some(String::from_utf16_lossy(&utf16[range]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .preedit
            .as_ref()
            .map_or(0, |t| t.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.preedit.as_ref().map(|t| 0..t.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preedit.take().is_some() {
            cx.notify();
        }
        if !text.is_empty() {
            self.send_keys(escape_text(text));
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let mut bounds = self.ime_cursor?;
        bounds.origin += element_bounds.origin;
        bounds.origin.x += self.metrics.cell_width * range_utf16.start as f32;
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

// `:connect` reaches servers over Unix sockets.
#[cfg(all(test, unix))]
mod live_tests;

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use gpui::{MouseButton, NavigationDirection};
    use nvim_ui::SpawnConfig;

    use super::{
        MOUSE_BUTTONS, StartError, button_name, is_side_button, session_hold, start_neovim,
    };
    use crate::sizing::attach_channel;

    /// The back and forward buttons go to Neovim as `x1` and `x2` (#194),
    /// held apart from drags.
    #[test]
    fn side_buttons_are_x1_and_x2() {
        let back = MouseButton::Navigate(NavigationDirection::Back);
        let forward = MouseButton::Navigate(NavigationDirection::Forward);
        assert_eq!(button_name(back), Some("x1"));
        assert_eq!(button_name(forward), Some("x2"));
        assert_eq!(button_name(MouseButton::Left), Some("left"));
        assert!(is_side_button(back) && is_side_button(forward));
        assert!(!is_side_button(MouseButton::Left));
        // Every button Neovim knows has handlers.
        for button in MOUSE_BUTTONS {
            assert!(button_name(button).is_some(), "{button:?}");
        }
        assert!(MOUSE_BUTTONS.contains(&back) && MOUSE_BUTTONS.contains(&forward));
    }

    #[test]
    fn install_advice_is_only_for_a_neovim_that_wont_start() {
        // `nvim` missing or too old: installing one is the fix.
        assert!(StartError::new("Neovim 0.10.0 is too old").install_advice);
        let missing = nvim_ui::SpawnError::NotFound {
            program: "nvim".into(),
            searched: Vec::new(),
        };
        assert!(StartError::from(missing).install_advice);
        // A server that isn't there (#99): installing Neovim won't help.
        assert!(!StartError::unreachable("Couldn't connect to /tmp/typo.sock").install_advice);
    }

    /// A session saved in a 160-column window: two windows side by side,
    /// as `:mksession` records them (in proportion to 'columns').
    fn session_at_160_columns(dir: &std::path::Path) -> Option<std::path::PathBuf> {
        let session = dir.join("s.vim");
        let made = std::process::Command::new(SpawnConfig::default().program)
            .args(["--clean", "--headless", "-n"])
            .args(["-c", "set columns=160 lines=40", "-c", "vsplit", "-c"])
            .arg(format!("mksession! {}", session.display()))
            .args(["-c", "qa!"])
            .status();
        match made {
            Ok(status) if status.success() && session.exists() => Some(session),
            other => {
                eprintln!("skipping: couldn't make a session with nvim: {other:?}");
                None
            }
        }
    }

    /// The widths of 'columns' and each window, once startup is done.
    fn widths(nvim: &nvim_ui::Neovim) -> Vec<i64> {
        let code = "return { vim.o.columns, vim.fn.winwidth(1), vim.fn.winwidth(2) }";
        let value = block_on(nvim.exec_lua(code, Vec::new())).expect("exec_lua");
        value
            .as_array()
            .expect("a list")
            .iter()
            .map(|v| v.as_i64().expect("a number"))
            .collect()
    }

    #[test]
    fn a_session_restores_at_the_size_the_window_shows() {
        // #184: the window asked for a 134-column grid, and the window
        // manager made it 160 columns wide before it showed. Neovim runs
        // `-S` when it attaches, so it has to attach at 160 for the
        // windows to come back as they were saved, not 67 and 92.
        let dir = std::env::temp_dir().join(format!("neovim-gpui-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let Some(session) = session_at_160_columns(&dir) else {
            return;
        };
        let config = SpawnConfig {
            args: vec!["--clean".into(), "-n".into(), "-S".into(), session.into()],
            ..Default::default()
        };
        let (attach, attach_at) = attach_channel();
        attach.try_send((160, 40)).unwrap();
        let started = block_on(start_neovim(
            config.clone(),
            (134, 35),
            Some(attach_at),
            futures::future::pending,
        ))
        .unwrap_or_else(|err| panic!("{}", err.message));
        let (_, size) = started.attach.as_ref().expect("attached");
        assert_eq!(*size, (160, 40));
        assert_eq!(widths(&started.nvim), [160, 80, 79]);

        // A window that doesn't show in time: Neovim attaches at the size it
        // asked for rather than wait.
        let (_attach, attach_at) = attach_channel();
        let started = block_on(start_neovim(config, (134, 35), Some(attach_at), || async {}))
            .unwrap_or_else(|err| panic!("{}", err.message));
        let (_, size) = started.attach.as_ref().expect("attached");
        assert_eq!(*size, (134, 35));
        assert_eq!(widths(&started.nvim)[0], 134);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_launch_without_a_session_attaches_without_waiting() {
        // No `-S`: Neovim attaches at the size the window asked for as soon
        // as it's ready, without starting the hold or waiting for the
        // window, which hasn't sent a size.
        let config = SpawnConfig {
            args: vec!["--clean".into(), "-n".into()],
            ..Default::default()
        };
        // The editor decides, and doesn't hold a launch without `-S`.
        assert!(session_hold(&config).is_none());
        let attach_at = None;
        let hold = || -> futures::future::Pending<()> { panic!("a launch without -S waited") };
        let started = match block_on(start_neovim(config, (134, 35), attach_at, hold)) {
            Ok(started) => started,
            Err(err) => {
                eprintln!("skipping: {}", err.message);
                return;
            }
        };
        let (_, size) = started.attach.as_ref().expect("attached");
        assert_eq!(*size, (134, 35));
        assert_eq!(widths(&started.nvim)[0], 134);
    }
}

/// The editor in a test window, under a view that reads its title before
/// drawing it, as the workspace's title bar does.
#[cfg(test)]
mod title_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px, size,
    };
    use nvim_ui::{Notification, STATE_NOTIFICATION, SpawnConfig};
    use rmpv::Value;

    use super::{Editor, Prestart};

    struct TitleBar {
        editor: Entity<Editor>,
        /// The title each frame's title item showed.
        shown: Rc<RefCell<Vec<Option<String>>>>,
    }

    impl Render for TitleBar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let title = self
                .editor
                .read(cx)
                .window_title()
                .map(|(t, _)| t.to_owned());
            self.shown.borrow_mut().push(title);
            div().size_full().child(self.editor.clone())
        }
    }

    /// Neovim's word on the current buffer, as its runtime sends it.
    fn state(name: &std::path::Path, cwd: &std::path::Path) -> Notification {
        let field = |k: &str, v: &std::path::Path| (k.into(), v.to_str().unwrap().into());
        Notification {
            method: STATE_NOTIFICATION.into(),
            params: vec![Value::Map(vec![field("name", name), field("cwd", cwd)])],
            redraw: Vec::new(),
        }
    }

    /// #281: after `:e`, the title item showed the buffer before until
    /// something else redrew the window.
    #[gpui::test]
    fn the_title_item_shows_the_new_buffer_on_the_next_frame(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("nvg-title-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shown = Rc::new(RefCell::new(Vec::new()));
        let window = cx.add_window({
            let shown = shown.clone();
            move |window, cx| {
                let prestart = Prestart::never(window, cx);
                let config = SpawnConfig::default();
                let editor = cx.new(|cx| {
                    let mut editor =
                        Editor::new(config, size(px(0.), px(0.)), Some(prestart), window, cx);
                    editor.session.attached = true;
                    editor
                });
                TitleBar { editor, shown }
            }
        });
        let editor = window
            .root(cx)
            .unwrap()
            .read_with(cx, |t, _| t.editor.clone());
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        // Neovim moves to `name`, and the window draws once: what the title
        // item showed, and the window's own title.
        let mut title_after = |name: &str| {
            let note = state(&dir.join(name), &dir);
            cx.update(|_, cx| editor.update(cx, |e, cx| e.on_notification(note, false, cx)));
            cx.run_until_parked();
            let item = shown.borrow().last().cloned().flatten().unwrap_or_default();
            (item, cx.window_title().unwrap_or_default())
        };
        for name in ["first.txt", "second.txt"] {
            let (item, window) = title_after(name);
            assert!(item.starts_with(name), "the title item showed {item:?}");
            assert_eq!(window, item, "the window's title");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #289 with `:connect` to another Neovim: the title item keeps the
    /// last title, not a blank one, until the new Neovim is attached, and
    /// shows its buffer on the frame after, though its buffer state came
    /// before the attach finished.
    #[gpui::test]
    fn the_title_item_follows_a_connect_to_another_neovim(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("nvg-title-connect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shown = Rc::new(RefCell::new(Vec::new()));
        let window = cx.add_window({
            let shown = shown.clone();
            move |window, cx| {
                let prestart = Prestart::never(window, cx);
                let config = SpawnConfig::default();
                let editor = cx.new(|cx| {
                    let mut editor =
                        Editor::new(config, size(px(0.), px(0.)), Some(prestart), window, cx);
                    editor.session.attached = true;
                    editor
                });
                TitleBar { editor, shown }
            }
        });
        let editor = window
            .root(cx)
            .unwrap()
            .read_with(cx, |t, _| t.editor.clone());
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let item = || shown.borrow().last().cloned().flatten().unwrap_or_default();
        let note = state(&dir.join("first.txt"), &dir);
        cx.update(|_, cx| editor.update(cx, |e, cx| e.on_notification(note, false, cx)));
        cx.run_until_parked();
        let first = item();
        assert!(
            first.starts_with("first.txt"),
            "the title item showed {first:?}"
        );

        // `:connect` to another Neovim: a new session, not attached yet.
        cx.update(|_, cx| {
            editor.update(cx, |e, cx| {
                e.next_session(false, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(item(), first, "the title item keeps the last title");
        // The new Neovim's buffer state, then the end of its attach.
        let note = state(&dir.join("other.txt"), &dir);
        cx.update(|_, cx| editor.update(cx, |e, cx| e.on_notification(note, false, cx)));
        cx.update(|_, cx| {
            editor.update(cx, |e, cx| {
                e.attached();
                cx.notify();
            })
        });
        cx.run_until_parked();
        let other = item();
        assert!(
            other.starts_with("other.txt"),
            "the title item showed {other:?}"
        );
        assert_eq!(
            cx.window_title().unwrap_or_default(),
            other,
            "the window's title"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(test)]
mod connect_tests {
    use gpui::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, VisualTestContext, Window, div, px, size,
    };
    use gui_model::layout::Side;
    use nvim_ui::SpawnConfig;
    use rmpv::Value;

    use super::{Editor, EditorEvent, Prestart};
    use crate::host::Host;
    use crate::theme::Chrome;

    /// An editor and the host of its docks, wired as the workspace wires
    /// them, with no layout file.
    struct Window2 {
        editor: Entity<Editor>,
        host: Entity<Host>,
        _subscription: gpui::Subscription,
    }

    impl Render for Window2 {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.editor.clone())
        }
    }

    fn op(pairs: &[(&str, Value)]) -> Value {
        Value::Map(
            pairs
                .iter()
                .map(|(k, v)| ((*k).into(), v.clone()))
                .collect(),
        )
    }

    /// #290: a `:connect` that fails goes back to the Neovim it left, whose
    /// Lua still has its panels and doesn't send them again: the docks keep
    /// them. Moving to another Neovim drops them, as that one sends its own.
    #[gpui::test]
    fn going_back_after_a_failed_connect_keeps_the_docks(cx: &mut TestAppContext) {
        let window = cx.add_window(|window, cx| {
            // A Neovim that never starts: the test plays its part.
            let prestart = Prestart::never(window, cx);
            let editor = cx.new(|cx| {
                Editor::new(
                    SpawnConfig::default(),
                    size(px(0.), px(0.)),
                    Some(prestart),
                    window,
                    cx,
                )
            });
            let chrome = Chrome::from_ui(editor.read(cx).ui());
            let host = cx.new(|_| Host::with_layout_file(editor.downgrade(), chrome, None));
            let _subscription = cx.subscribe(&editor, {
                let host = host.clone();
                move |_, _, event: &EditorEvent, cx| match event {
                    EditorEvent::Ui(ops) => host.update(cx, |h, cx| h.apply_ops(ops, cx)),
                    EditorEvent::Reattaching => host.update(cx, |h, cx| h.reset_session(cx)),
                    EditorEvent::Attached => {}
                }
            });
            Window2 {
                editor,
                host,
                _subscription,
            }
        });
        let (editor, host) = window
            .root(cx)
            .unwrap()
            .read_with(cx, |w, _| (w.editor.clone(), w.host.clone()));
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        // The config's layout: the file tree in the left dock.
        let ops = vec![
            op(&[
                ("op", "layout".into()),
                ("left", Value::Array(vec!["files".into()])),
            ]),
            op(&[("op", "widget".into()), ("id", "files".into())]),
        ];
        cx.update(|_, cx| editor.update(cx, |_, cx| cx.emit(EditorEvent::Ui(ops))));
        cx.run_until_parked();
        let docked = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                host.read(cx)
                    .layout
                    .widgets(Side::Left)
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(docked(&mut cx), ["files"]);

        cx.update(|_, cx| editor.update(cx, |e, cx| e.next_session(true, cx)));
        cx.run_until_parked();
        assert_eq!(docked(&mut cx), ["files"], "back to the same Neovim");

        cx.update(|_, cx| editor.update(cx, |e, cx| e.next_session(false, cx)));
        cx.run_until_parked();
        assert!(docked(&mut cx).is_empty(), "another Neovim sends its own");
    }
}
