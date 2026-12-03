//! The editor view: owns the embedded Neovim, folds its redraw stream into a
//! [`UiState`], and paints that state with GPUI.

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AsyncWindowContext, Bounds, Context, CursorStyle, DispatchPhase, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, FutureExt as _, Hitbox, HitboxBehavior, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta,
    ScrollEvent, TouchPhase, UTF16Selection, WeakEntity, Window, canvas, div, prelude::*, px,
};
use nvim_ui::gesture::{Axis, Phase, ScrollRequest, Scroller};
use nvim_ui::redraw::{GridId, Handle, RedrawEvent};
use nvim_ui::ui::{BlinkClock, Border, GLOBAL_GRID, UiState};
use nvim_ui::{
    BufferState, CONFIG_NOTIFICATION, HOVER_NOTIFICATION, MIN_VERSION, Neovim, Notification,
    SCROLLED_NOTIFICATION, STATE_NOTIFICATION, SpawnConfig, UI_NOTIFICATION, UiOptions,
    VIEW_NOTIFICATION, ZOOM_NOTIFICATION, config_disabled_extensions, decode_hover,
    decode_scrolled, decode_view,
};

use crate::animation;
use crate::input::{ALT_IS_META, escape_text, keystroke_to_nvim, mouse_modifiers};
use crate::menu;
use crate::renderer::{
    FontSettings, Fonts, Frame, GridBox, Layout, MessageRows, Metrics, Strips, TabHit, box_at,
    build_frame, build_grid_frame, hover_metrics, tabline_height,
};

/// The smallest font zooming out goes to, in points.
const MIN_FONT_SIZE: f32 = 6.0;

/// What Neovim calls a mouse button (`nvim_input_mouse`), if it knows it.
fn button_name(button: MouseButton) -> Option<&'static str> {
    match button {
        MouseButton::Left => Some("left"),
        MouseButton::Right => Some("right"),
        MouseButton::Middle => Some("middle"),
        MouseButton::Navigate(_) => None,
    }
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
    selected: Option<usize>,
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
    /// How attaching went: the error screen shows a failure.
    attach: anyhow::Result<nvim_ui::ApiInfo>,
}

/// Find, start and attach to Neovim, off the UI thread: the login shell's
/// environment, `nvim --embed`, and `nvim_ui_attach` (which is when an
/// embedded Neovim runs the user's config). None of it needs the window.
async fn start_neovim(config: SpawnConfig, size: (u64, u64)) -> Result<Started, StartError> {
    // Reading the login shell's environment can take a moment.
    let (nvim, notifications) = config
        .resolve()
        .and_then(|config| Neovim::spawn(&config))
        .inspect_err(|err| log::error!("{err}"))?;
    let nvim = Arc::new(nvim);
    // We started it: there's no layout to restore.
    let attach = attach_ui(&nvim, size).await.map(|(info, _)| info);
    Ok(Started {
        nvim,
        notifications,
        attach,
    })
}

/// The first window's Neovim, started before the window opens so that it
/// and the user's config run while the window and its GPU device are set
/// up, instead of after the first frame. [`Editor::new`] takes it over.
pub struct Prestart {
    default_font: FontSettings,
    metrics: Metrics,
    fonts_fresh: bool,
    /// The grid size Neovim was attached with.
    size: (u64, u64),
    task: gpui::Task<Result<Started, StartError>>,
}

impl Prestart {
    /// Start Neovim for a window that will open with a content area of
    /// `viewport`, of which `reserved` goes to the window's other parts
    /// (as [`Editor::new`] is told). The grid is sized as `Editor::new`
    /// sizes it; the editor resizes it once laid out if that was off.
    pub fn start(
        config: SpawnConfig,
        viewport: gpui::Size<Pixels>,
        reserved: gpui::Size<Pixels>,
        cx: &mut gpui::App,
    ) -> Self {
        let (installed_fonts, fonts_fresh) = crate::fonts::for_new_window(cx);
        let (default_font, metrics) = default_metrics(&installed_fonts, cx.text_system());
        let size = metrics.grid_size(grid_area(viewport, reserved));
        let task = cx.background_executor().spawn(start_neovim(config, size));
        Prestart {
            default_font,
            metrics,
            fonts_fresh,
            size,
            task,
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
    /// Room the plugins' notifications take at the bottom right (set by
    /// the workspace as it lays them out), above which messages stack.
    pub messages_inset: Rc<Cell<Pixels>>,
    /// The toasts' layouts, kept from frame to frame.
    message_rows: MessageRows,
    ui: UiState,
    config: SpawnConfig,
    /// The Neovim to start once this one has quit, instead of closing the
    /// window: [`Editor::switch_folder`].
    switch_to: Option<SpawnConfig>,
    error: Option<StartError>,
    nvim: Option<Arc<Neovim>>,
    /// Set once `nvim_ui_attach` has succeeded; resizes before that are moot.
    attached: bool,
    /// Keys typed before Neovim attached, sent once it has.
    queued_keys: Vec<String>,
    /// The 'guifont' value last checked for missing fonts, so each is
    /// reported once.
    warned_guifont: Option<String>,
    /// When to list the installed fonts again for a `guifont` they lack.
    font_refresh: crate::fonts::RefreshOnMiss,
    /// `g:neovim_gpui` has arrived, which Neovim sends once the user's
    /// config has run (on `VimEnter`).
    config_loaded: bool,
    /// `guifont`, zoom and `linespace` that `metrics` was made for.
    metrics_key: Option<(String, i32, i64)>,
    /// Font size change from zooming, in points.
    zoom: i32,
    /// The UI font and density from `g:neovim_gpui`.
    pub ui_settings: crate::theme::UiSettings,
    /// Whether the window has keyboard focus.
    focused: bool,
    /// When the cursor last moved or changed shape, or a key was pressed:
    /// blinking restarts from there.
    cursor_activity: BlinkClock,
    /// The current buffer, for the window title.
    buffer_state: BufferState,
    /// What the window title, edited marker and document path were last set to.
    shown_title: Option<(String, bool, Option<std::path::PathBuf>)>,
    /// What `shown_title` was worked out from: Neovim's title and the
    /// buffer state (name, type, tab label, path, folder, modified).
    title_key: Option<(Option<String>, BufferState)>,
    /// The mouse pointer for where it is now.
    pointer: CursorStyle,
    /// Last cell a plain mouse move was reported in, for 'mousemoveevent'.
    last_move_cell: Option<(GridId, u64, u64)>,
    /// Wakes the view for the next blink.
    _blink_task: Option<gpui::Task<()>>,
    /// When `_blink_task` wakes: the cursor activity it was timed from and
    /// milliseconds after it, so frames in between don't respawn it.
    blink_due: Option<(Instant, u128)>,
    default_font: FontSettings,
    metrics: Metrics,
    /// Metrics for hover floats, by font scale.
    hover_metrics: Vec<(f32, Metrics)>,
    /// Where each grid was drawn in the last frame, bottom to top.
    grid_boxes: Vec<GridBox>,
    /// The grid size we last asked Neovim for, so we only send changes.
    requested_size: (u64, u64),
    /// Keeps to one resize request in flight (see `sync_size`).
    resizes: Resizes,
    /// The room made for buffer tab strips in the last frame.
    strips: Strips,
    /// The newest message when an error-only "Press any key" prompt was
    /// last answered for the user (see `skip_error_prompt`).
    skipped_prompt: Option<u64>,
    /// While Neovim lays its windows out again for a new number of strip
    /// bands (a split above or below another), the last frame is shown
    /// instead of one with no room for the new strip, until this deadline.
    hold_until: Option<Instant>,
    /// Neovim was attached before the window was laid out (a [`Prestart`]):
    /// hold its first screen until it's the size the window asks for.
    hold_first_screen: bool,
    last_frame: Option<Rc<Frame>>,
    focus_handle: FocusHandle,
    /// Uncommitted IME composition text.
    preedit: Option<String>,
    drag: Option<MouseDrag>,
    /// Scroll distance not yet sent, in wheel notches.
    scroll_remainder: Point<f32>,
    /// From the last frame: where the IME popup goes, and clickable tabs.
    ime_cursor: Option<Bounds<Pixels>>,
    /// The command-line palette was at the bottom of the editor last frame.
    cmdline_below: bool,
    /// The completion menu's bounds last sent to Neovim.
    pum_bounds: Option<nvim_ui::PumBounds>,
    tab_hits: Vec<(Bounds<Pixels>, TabHit)>,
    /// The tabline part under the mouse, so hover effects redraw.
    tab_hover: Option<TabHit>,
    message_hits: Vec<(Bounds<Pixels>, Option<u64>)>,
    /// Height of the tabline in the last frame; the grid area starts below it.
    tabline_height: Pixels,
    /// Messages that already have a dismiss timer, by serial.
    timed_messages: std::collections::HashSet<u64>,
    /// When the last frame of a smooth scroll was drawn, while one is running.
    last_scroll_frame: Option<Instant>,
    /// Each window's last seen scroll serial, and when it changed, for
    /// showing scrollbars after a scroll.
    scroll_seen: HashMap<GridId, (u64, Option<Instant>)>,
    /// Wakes the view when a shown scrollbar starts to fade, and when.
    _scrollbar_task: Option<gpui::Task<()>>,
    scrollbar_due: Option<Instant>,
    /// Wakes the view for the next step of a scroll or fade animation when
    /// it's capped (see [`animation::next_frame`]).
    _animation_task: Option<gpui::Task<()>>,
    /// Turns scroll input into smooth scrolling.
    scroller: Scroller,
    /// Where the editor was laid out in the last frame, in window
    /// coordinates. Mouse events come in window coordinates too.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The grid area before the first layout.
    initial_area: gpui::Size<Pixels>,
    /// From the last frame, for external windows drawn in docks: whether a
    /// blinking cursor was on, and the scrollbars showing.
    cursor_on: bool,
    scrollbars: HashMap<GridId, f32>,
    /// How many redraws Neovim has finished (`flush`).
    flushes: u64,
    /// The size last asked for each external window's grid.
    external_sizes: HashMap<GridId, (u64, u64)>,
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
        let (default_font, metrics, fonts_fresh, started) = match prestart {
            Some(p) => (
                p.default_font,
                p.metrics,
                p.fonts_fresh,
                Some((p.size, p.task)),
            ),
            None => {
                let (installed_fonts, fonts_fresh) = crate::fonts::for_new_window(cx);
                let (default_font, metrics) =
                    default_metrics(&installed_fonts, window.text_system());
                (default_font, metrics, fonts_fresh, None)
            }
        };
        let viewport = grid_area(window.viewport_size(), reserved);
        let initial_size = metrics.grid_size(viewport);

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let subscriptions = vec![
            cx.on_focus_in(&focus_handle, window, |editor: &mut Self, window, cx| {
                editor.focused = true;
                editor.cursor_activity.restart(Instant::now());
                editor.send(|nvim| nvim.send_focus(true));
                cx.notify();
                // See on_blur.
                window.on_next_frame(|window, _| window.refresh());
            }),
            cx.on_blur(&focus_handle, window, |editor: &mut Self, window, cx| {
                editor.focused = false;
                editor.send(|nvim| nvim.send_focus(false));
                cx.notify();
                // GPUI tells us while it draws the frame that moved focus,
                // too late for this notify to count: without another frame
                // the cursor stays solid until something else redraws.
                window.on_next_frame(|window, _| window.refresh());
            }),
            // Switching apps doesn't move GPUI focus, but the window stops
            // taking keys all the same.
            cx.observe_window_activation(window, |editor: &mut Self, window, cx| {
                let active = window.is_window_active();
                if active {
                    // The window in front is the one being worked in.
                    crate::recent::used(&editor.buffer_state.cwd.clone(), cx);
                }
                if active != editor.focused {
                    editor.focused = active;
                    editor.cursor_activity.restart(Instant::now());
                    editor.send(|nvim| nvim.send_focus(active));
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
                Some(nvim) if editor.attached && nvim.is_shared() => {
                    let _ = nvim.ui_detach();
                    true
                }
                Some(nvim) if editor.attached => {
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
            ui: UiState::new(),
            config,
            switch_to: None,
            error: None,
            nvim: None,
            attached: false,
            queued_keys: Vec::new(),
            zoom: 0,
            ui_settings: Default::default(),
            warned_guifont: None,
            font_refresh: crate::fonts::RefreshOnMiss::new(fonts_fresh),
            config_loaded: false,
            metrics_key: None,
            focused: true,
            cursor_on: true,
            scrollbars: HashMap::new(),
            flushes: 0,
            external_sizes: HashMap::new(),
            cursor_activity: BlinkClock::new(Instant::now()),
            _blink_task: None,
            blink_due: None,
            buffer_state: BufferState::default(),
            shown_title: None,
            title_key: None,
            pointer: CursorStyle::Arrow,
            last_move_cell: None,
            default_font,
            metrics,
            hover_metrics: Vec::new(),
            grid_boxes: Vec::new(),
            requested_size: started.as_ref().map_or(initial_size, |(size, _)| *size),
            resizes: Resizes::default(),
            strips: Strips::none(),
            skipped_prompt: None,
            hold_until: None,
            hold_first_screen: false,
            last_frame: None,
            focus_handle,
            preedit: None,
            drag: None,
            scroll_remainder: Point::default(),
            ime_cursor: None,
            cmdline_below: false,
            mouse_menu: MouseMenuState::default(),
            pum_bounds: None,
            tab_hits: Vec::new(),
            tab_hover: None,
            message_hits: Vec::new(),
            tabline_height: px(0.),
            timed_messages: Default::default(),
            last_scroll_frame: None,
            scroll_seen: HashMap::new(),
            _scrollbar_task: None,
            scrollbar_due: None,
            _animation_task: None,
            scroller: Scroller::default(),
            bounds: Rc::new(Cell::new(None)),
            messages_inset: Rc::new(Cell::new(px(0.))),
            message_rows: MessageRows::default(),
            initial_area: viewport,
            _io_task: None,
            _subscriptions: subscriptions,
        };

        match started {
            Some((_, task)) => editor.take_over(task, window, cx),
            None => editor.start(window, cx),
        }
        editor
    }

    /// Find and start Neovim, then attach to it. Also used by the error
    /// screen's Retry button.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(start_neovim(self.config.clone(), self.requested_size));
        self.take_over(task, window, cx);
    }

    /// Run the Neovim that `start` is starting, once it has.
    fn take_over(
        &mut self,
        start: gpui::Task<Result<Started, StartError>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.attached = false;
        self.nvim = None;
        self.resizes.new_session();
        self.ui = UiState::new();
        self._io_task = Some(
            cx.spawn_in(window, async move |this, cx| match start.await {
                Ok(Started {
                    nvim,
                    notifications,
                    attach,
                }) => {
                    let alive = this
                        .update(cx, |editor, _| editor.nvim = Some(nvim.clone()))
                        .is_ok();
                    if alive {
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

    /// Apply a redraw batch. Returns true if it ended with `flush`, meaning the
    /// state is consistent and worth drawing.
    fn apply(&mut self, events: Vec<RedrawEvent>) -> bool {
        let mut flushed = false;
        for event in events {
            if let RedrawEvent::Unknown { name, .. } = &event {
                log::trace!("unhandled redraw event: {name}");
            }
            flushed |= self.ui.apply(event);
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
            self.ui
                .placements
                .get(grid)
                .is_some_and(|p| p.is_external())
        };
        let busy = self.ui.cursor.is_some_and(|c| external(&c.grid))
            || self.scrollbars.keys().any(external)
            || self
                .ui
                .scroll
                .iter()
                .any(|(grid, s)| external(grid) && s.is_animating());
        (!busy).then_some(self.flushes)
    }

    /// Neovim's "Press any key to continue" after a command that only
    /// failed (`:q` with unsaved changes says E37, then E162): the errors
    /// already show as toasts, which stay up, so answer the prompt rather
    /// than make the user press a key that's then thrown away. A prompt
    /// after anything else (output to read) is left alone.
    fn skip_error_prompt(&mut self) {
        let ui = &self.ui;
        let prompt = ui.cmdlines.len() == 1
            && ui.cmdlines.values().all(|c| {
                c.firstc.is_empty()
                    && c.content.iter().all(|chunk| chunk.text.is_empty())
                    && c.prompt.starts_with("Press any key")
            });
        let shown: Vec<_> = ui
            .messages
            .iter()
            .filter(|m| !m.is_search_count())
            .collect();
        let serial = shown.iter().map(|m| m.serial).max();
        if prompt
            && !shown.is_empty()
            && shown.iter().all(|m| m.is_error())
            && serial != self.skipped_prompt
        {
            self.skipped_prompt = serial;
            self.send(|nvim| nvim.send_input("<Esc>"));
        }
    }

    /// Recompute cell metrics if `guifont` or `linespace` changed.
    fn update_metrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.resolve_metrics(window, cx);
        // The user's config has had its say: a guifont that comes after this
        // may name a font installed since the window opened.
        if self.config_loaded {
            self.font_refresh.config_loaded();
        }
    }

    fn resolve_metrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        let guifont = self.ui.option_str("guifont").unwrap_or("");
        let linespace = self.ui.option_i64("linespace").unwrap_or(0);
        // Resolving fonts walks the installed list, so skip it on frames
        // where nothing it depends on changed.
        if let Some((font, zoom, space)) = &self.metrics_key
            && font == guifont
            && *zoom == self.zoom
            && *space == linespace
        {
            return;
        }
        let guifont = guifont.to_string();
        self.metrics_key = Some((guifont.clone(), self.zoom, linespace));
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
        // or a new Neovim), so it's never stale.
        let report = nvim_ui::FontReport {
            guifont: guifont.clone(),
            resolved,
            missing: missing.clone(),
            using: settings.families[0].clone(),
            default,
        };
        self.send(|nvim| nvim.set_font_report(&report));
        if self.warned_guifont.as_deref() != Some(&guifont) {
            self.warned_guifont = Some(guifont);
            if !missing.is_empty() && !default {
                let message = format!(
                    "neovim-gpui: font not installed: {}. Using {}.",
                    missing.join(", "),
                    settings.families[0]
                );
                self.send(|nvim| nvim.echo_warning(&message));
            }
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
        }
    }

    /// Send something to Neovim if it's running, logging failures.
    fn send(&self, f: impl FnOnce(&Neovim) -> Result<(), nvim_ui::RpcError>) {
        if let Some(nvim) = &self.nvim
            && self.attached
            && let Err(err) = f(nvim)
        {
            log::warn!("failed to send input to Neovim: {err}");
        }
    }

    /// Move the window to another folder: Neovim quits (unsaved changes are
    /// lost, so Lua deals with them first) and one started with `config`
    /// takes its place. The docks and the window stay; Lua's plugins start
    /// over with the new Neovim, as after `:restart`.
    pub fn switch_folder(&mut self, config: SpawnConfig) {
        if !self.attached {
            return;
        }
        self.switch_to = Some(config);
        self.send(|nvim| nvim.notify_lua("vim.cmd('qall!')", Vec::new()));
    }

    /// What Neovim last said about the current buffer and folder.
    pub fn buffer_state(&self) -> &BufferState {
        &self.buffer_state
    }

    /// Keep the window title, the edited marker (the dot in the macOS close
    /// button) and the document path (the macOS title bar icon) in step with
    /// the current buffer. A user who sets 'title' gets Neovim's title.
    fn sync_title(&mut self, window: &mut Window) {
        let state = &self.buffer_state;
        // Working out the title and the document path touches the disk, and
        // this runs every frame, so only redo it when its inputs change.
        if let Some((title, key)) = &self.title_key
            && *title == self.ui.title
            && key == state
        {
            return;
        }
        self.title_key = Some((self.ui.title.clone(), state.clone()));
        // Neovim only sends a title when 'title' is set.
        let title = match &self.ui.title {
            Some(title) if !title.is_empty() => title.clone(),
            _ => state.title(),
        };
        let path = (state.buftype.is_empty() && !state.name.is_empty())
            .then(|| std::path::PathBuf::from(&state.name))
            .filter(|p| p.exists());
        let wanted = (title, state.modified, path);
        if self.shown_title.as_ref() == Some(&wanted) {
            return;
        }
        window.set_window_title(&wanted.0);
        window.set_window_edited(wanted.1);
        window.set_document_path(wanted.2.as_deref());
        self.shown_title = Some(wanted);
    }

    /// Whether a blinking cursor is in its on phase, scheduling a redraw for
    /// the next change. Always on when the cursor doesn't blink.
    fn blink_phase(&mut self, cx: &mut Context<Self>) -> bool {
        let blink = self.ui.cursor_style().blink.filter(|_| self.focused);
        let Some(blink) = blink else {
            self._blink_task = None;
            self.blink_due = None;
            return true;
        };
        let since = self.cursor_activity.since();
        let elapsed = since.elapsed();
        let (on, wait) = blink.phase(elapsed);
        let due = (since, (elapsed + wait).as_millis());
        if self.blink_due == Some(due) {
            return on;
        }
        self.blink_due = Some(due);
        self._blink_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
        on
    }

    /// Change the font size by `step` points, or back to normal for 0.
    fn zoom(&mut self, step: i64, cx: &mut Context<Self>) {
        self.zoom = if step == 0 {
            0
        } else {
            (self.zoom + step as i32).clamp(-20, 60)
        };
        cx.notify();
    }

    /// Ask Neovim to quit, which closes the window (or just close it if
    /// Neovim isn't running).
    pub fn quit(&mut self, window: &mut Window) {
        if let Some(nvim) = self
            .nvim
            .as_ref()
            .filter(|n| self.attached && n.is_shared())
        {
            let _ = nvim.ui_detach();
            window.remove_window();
        } else if self.attached {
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
        let menu = self.ui.mouse_menu()?;
        if menu.serial != self.mouse_menu.serial {
            self.mouse_menu = MouseMenuState {
                serial: menu.serial,
                ..Default::default()
            };
        }
        (!self.mouse_menu.answered).then_some(menu)
    }

    /// Run a mouse menu entry: a click on its row of Neovim's menu grid,
    /// which Neovim is waiting for.
    fn pick_mouse_menu(&mut self, index: usize) {
        let Some(menu) = self.open_mouse_menu() else {
            return;
        };
        if menu.items.get(index).is_none_or(|i| i.is_none()) {
            return;
        }
        self.mouse_menu.answered = true;
        self.send(|nvim| nvim.send_mouse("left", "press", "", menu.grid, index as u64, 0));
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
        let Some(lhs) = keystroke_to_nvim(k, ALT_IS_META).or_else(|| {
            k.key_char
                .clone()
                .filter(|c| !c.is_empty())
                .map(|c| escape_text(&c))
        }) else {
            return false;
        };
        let selectable: Vec<bool> = menu.items.iter().map(Option::is_some).collect();
        let selected = self.mouse_menu.selected;
        match lhs.as_str() {
            "j" | "<Down>" | "<C-n>" | "<Tab>" => {
                self.mouse_menu.selected = crate::elements::menu_step(&selectable, selected, true);
            }
            "k" | "<Up>" | "<C-p>" | "<S-Tab>" => {
                self.mouse_menu.selected = crate::elements::menu_step(&selectable, selected, false);
            }
            "<CR>" | "<Space>" => match selected {
                Some(i) => self.pick_mouse_menu(i),
                None => {
                    self.cancel_mouse_menu();
                }
            },
            "<Esc>" | "<C-c>" => {
                self.cancel_mouse_menu();
            }
            _ => {
                self.cancel_mouse_menu();
                return false;
            }
        }
        true
    }

    /// The mouse menu, drawn like the docks' context menus where Neovim
    /// placed its own (whose grid isn't drawn).
    fn mouse_menu_view(
        &mut self,
        frame: &Frame,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.open_mouse_menu()?;
        let at = frame.mouse_menu_at?;
        let origin = self.bounds.get().map_or(at, |b| b.origin + at);
        let chrome = crate::theme::Chrome::from_ui(&self.ui);
        let ui = self.ui_metrics();
        let mut panel = crate::elements::menu_panel("mouse-menu", chrome)
            .font(self.ui_font())
            .text_size(ui.text);
        for (i, item) in menu.items.iter().enumerate() {
            let Some(label) = item else {
                panel = panel.child(crate::elements::menu_separator(chrome));
                continue;
            };
            let on = self.mouse_menu.selected == Some(i);
            let (row, _) = crate::elements::menu_row(("mouse-menu-item", i), chrome, ui, on, false);
            panel = panel.child(
                row.child(gpui::SharedString::from(label.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pick_mouse_menu(i);
                        cx.notify();
                    }))
                    // Let go of the right button that opened the menu on
                    // an entry: that entry, as in Neovim.
                    .on_mouse_up(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            this.pick_mouse_menu(i);
                            cx.notify();
                        }),
                    ),
            );
        }
        // A click anywhere else closes it, and the editor lets that click
        // go (see `mouse_down`).
        let panel = panel.on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
            if this.cancel_mouse_menu() {
                this.mouse_menu.dismissed_at = Some(e.position);
            }
            cx.notify();
        }));
        Some(
            gpui::deferred(gpui::anchored().position(origin).child(panel))
                .with_priority(1)
                .into_any_element(),
        )
    }

    fn in_visual_mode(&self) -> bool {
        self.ui.mode.starts_with("visual") || self.ui.mode.starts_with("select")
    }

    /// Send typed keys, holding on to them until Neovim has attached so that
    /// typing right after launch isn't lost.
    fn send_keys(&mut self, keys: String) {
        if !self.attached && self.error.is_none() {
            self.queued_keys.push(keys);
            return;
        }
        self.send(|nvim| nvim.send_input(&keys));
    }

    /// Mark Neovim as attached and send anything typed while it started.
    fn attached(&mut self) {
        self.attached = true;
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
        self.cursor_activity.restart(Instant::now());
        let k = &event.keystroke;
        if self.mouse_menu_key(k) {
            cx.stop_propagation();
            cx.notify();
            return;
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
        let history = self.ui.message_history.take().is_some();
        if self.ui.dismiss_typed_messages() || history {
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
        self.nvim.clone().filter(|_| self.attached)
    }

    /// The editor's bounds in the window, as last drawn.
    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds.get()
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// The window's title and whether the buffer has unsaved changes, as
    /// last given to the window (the `title` status item shows it).
    pub fn window_title(&self) -> Option<(&str, bool)> {
        self.shown_title.as_ref().map(|(t, m, _)| (t.as_str(), *m))
    }

    pub fn ui(&self) -> &UiState {
        &self.ui
    }

    /// The editor's own (monospace) font, with the icon font the grid uses
    /// first among its fallbacks: for code and data in the UI (see
    /// docs/design.md).
    pub fn mono_font(&self) -> gpui::Font {
        let mut font = self.metrics.font.clone();
        // Plugins use Nerd Font icons freely; route them to the icon font
        // the grid uses, which the main font's fallbacks may not include.
        if let Some(icon) = &self.metrics.icon_font {
            let mut list = font
                .fallbacks
                .as_ref()
                .map(|f| f.fallback_list().to_vec())
                .unwrap_or_default();
            if !list.contains(&icon.family.to_string()) {
                list.insert(0, icon.family.to_string());
            }
            font.fallbacks = Some(gpui::FontFallbacks::from_fonts(list));
        }
        font
    }

    /// The proportional font for everything around the editor: tabs, docks,
    /// the status bar, popups. Icons go to the grid's icon font, and anything
    /// else it lacks to the editor's fonts.
    pub fn ui_font(&self) -> gpui::Font {
        let mono = self.mono_font();
        let mut list = vec![];
        if let Some(icon) = &self.metrics.icon_font {
            list.push(icon.family.to_string());
        }
        list.push(mono.family.to_string());
        if let Some(f) = &mono.fallbacks {
            list.extend(f.fallback_list().iter().cloned());
        }
        list.dedup();
        gpui::Font {
            family: self.ui_settings.family().into(),
            features: gpui::FontFeatures::default(),
            fallbacks: Some(gpui::FontFallbacks::from_fonts(list)),
            weight: gpui::FontWeight::NORMAL,
            style: gpui::FontStyle::Normal,
        }
    }

    /// The family the grid draws icons in: the bundled icon font, or a Nerd
    /// Font from 'guifont'.
    pub fn icon_family(&self) -> Option<gpui::SharedString> {
        self.metrics.icon_font.as_ref().map(|f| f.family.clone())
    }

    /// UI sizes for the current zoom and density.
    pub fn ui_metrics(&self) -> crate::theme::UiMetrics {
        self.ui_settings.metrics(self.zoom)
    }

    pub fn mono_font_size(&self) -> Pixels {
        self.metrics.settings.size
    }

    pub fn cell_width(&self) -> Pixels {
        self.metrics.cell_width
    }

    pub fn cell_height(&self) -> Pixels {
        self.metrics.cell_height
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
        if let Some(&(_, serial)) = self
            .message_hits
            .iter()
            .find(|(bounds, _)| bounds.contains(&self.local(event.position)))
        {
            if let Some(serial) = serial
                && self
                    .ui
                    .messages
                    .iter()
                    .any(|m| m.serial == serial && !m.is_confirm())
                && self.ui.dismiss_message(serial)
            {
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
            self.send(|nvim| nvim.send_input(&format!("<Cmd>{command}<CR>")));
            return;
        }
        let Some(button) = button_name(event.button) else {
            return;
        };
        if !self.ui.mouse_enabled {
            return;
        }
        let Some((grid, r, c)) = self.grid_at(self.local(event.position)) else {
            return;
        };
        let mods = mouse_modifiers(&event.modifiers);
        self.send(|nvim| nvim.send_mouse(button, "press", &mods, grid, r, c));
        self.drag = Some(MouseDrag {
            button,
            grid,
            last_cell: (r as i64, c as i64),
        });
        // Keep the pointer while the drag leaves the editor.
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // The right press that opened the mouse menu ends on the menu, not
        // in Neovim, which would take the pointer's cell for its own
        // drawing of the menu.
        if self.ui.mouse_menu().is_some() {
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
        self.send(|nvim| nvim.send_mouse(drag.button, "drag", &mods, drag.grid, row, col));
        self.drag = Some(MouseDrag {
            last_cell: (r, c),
            ..drag
        });
    }

    /// Tell Neovim the drag's button was let go over `cell` of its grid.
    fn release(&mut self, drag: MouseDrag, (r, c): (i64, i64), event: &MouseUpEvent) {
        let mods = mouse_modifiers(&event.modifiers);
        let (row, col) = (r.max(0) as u64, c.max(0) as u64);
        self.send(|nvim| nvim.send_mouse(drag.button, "release", &mods, drag.grid, row, col));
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
        if !self.ui.mouse_enabled || self.ui.option_bool("mousemoveevent") != Some(true) {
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
        self.send(|nvim| nvim.send_mouse("move", "", &mods, grid, r, c));
    }

    /// The pointer for a window position: a text cursor over text, resize
    /// arrows over window separators and statuslines (dragging them resizes
    /// windows), and an arrow elsewhere.
    fn pointer_at(&self, position: Point<Pixels>) -> CursorStyle {
        if !self.attached || !self.ui.mouse_enabled || position.y < self.tabline_height {
            return CursorStyle::Arrow;
        }
        let Some((grid, r, c)) = self.grid_at(position) else {
            return CursorStyle::Arrow;
        };
        if grid != GLOBAL_GRID {
            return CursorStyle::IBeam;
        }
        match self.ui.border_at(r, c) {
            Some(Border::Vertical) => CursorStyle::ResizeLeftRight,
            Some(Border::Horizontal) => CursorStyle::ResizeUpDown,
            None => CursorStyle::Arrow,
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else { return };
        if self.ui.mouse_menu().is_some() {
            return;
        }
        cx.notify();
        let cell = self
            .cell_in_grid(drag.grid, self.local(event.position))
            .unwrap_or(drag.last_cell);
        self.release(drag, cell, event);
    }

    /// A window position as a cell of `grid`, which may lie outside it.
    fn cell_in_grid(&self, grid: GridId, position: Point<Pixels>) -> Option<(i64, i64)> {
        let gb = self.grid_boxes.iter().find(|b| b.grid == grid)?;
        Some(gb.cell_at(position))
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.ui.mouse_enabled {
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
        if !self.ui.mouse_enabled {
            return;
        }
        // Wheels report notches: Linux as 3 lines each, macOS as about 1.
        // Each is worth 'mousescroll' rows (3 by default) or columns (6).
        // Trackpads and precise wheels report pixels.
        const LINES_PER_NOTCH: f32 = if cfg!(target_os = "macos") { 1.0 } else { 3.0 };
        const ROWS_PER_NOTCH: f32 = 3.0;
        const COLS_PER_NOTCH: f32 = 6.0;
        // Trackpads move the text with the fingers, so in a hover float's
        // smaller cells the same swipe is more rows.
        let (cell_w, cell_h) = self
            .grid_boxes
            .iter()
            .find(|b| b.grid == grid)
            .map_or((self.metrics.cell_width, self.metrics.cell_height), |b| {
                (b.cell_width, b.cell_height)
            });
        let (down, right, precise) = match event.delta {
            ScrollDelta::Pixels(p) => (-p.y / cell_h, -p.x / cell_w, true),
            ScrollDelta::Lines(l) => (
                -l.y / LINES_PER_NOTCH * ROWS_PER_NOTCH,
                -l.x / LINES_PER_NOTCH * COLS_PER_NOTCH,
                false,
            ),
        };

        // A terminal taking keys gets the wheel as Neovim's own TUI gives it:
        // to the program in it if that wants the mouse, else Neovim leaves
        // Terminal mode and scrolls. Scrolling the window ourselves does
        // nothing there, as Terminal mode keeps the end in view.
        let terminal_input =
            self.ui.mode == "terminal" && self.ui.cursor.is_some_and(|c| c.grid == grid);
        let win = self.ui.scroll.get(&grid).and_then(|s| s.win);
        let Some(win) = win.filter(|_| !terminal_input) else {
            // Not a window (or Neovim hasn't described it yet): plain wheel
            // events, in whole notches; the remainder carries over so trackpad
            // scrolling adds up over many small events.
            self.scroll_remainder.y -= down / ROWS_PER_NOTCH;
            self.scroll_remainder.x -= right / COLS_PER_NOTCH;
            let steps = |amount: &mut f32| -> i32 {
                let whole = amount.trunc();
                *amount -= whole;
                whole as i32
            };
            let dy = steps(&mut self.scroll_remainder.y);
            let dx = steps(&mut self.scroll_remainder.x);
            let mods = mouse_modifiers(&event.modifiers);
            let send = |action: &str, n: i32| {
                for _ in 0..n.unsigned_abs() {
                    self.send(|nvim| nvim.send_mouse("wheel", action, &mods, grid, r, c));
                }
            };
            send(if dy > 0 { "up" } else { "down" }, dy);
            send(if dx > 0 { "left" } else { "right" }, dx);
            return;
        };
        let phase = match event.touch_phase {
            TouchPhase::Started => Phase::Started,
            TouchPhase::Moved => Phase::Moved,
            TouchPhase::Ended | TouchPhase::Cancelled => Phase::Ended,
        };
        let now = Instant::now();
        let requests = self.scroller.scroll(
            &mut self.ui,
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
        let Some(at) = self.scroller.next_deadline() else {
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
        let requests = self.scroller.tick(&mut self.ui, Instant::now());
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
        let Some(nvim) = self.nvim.clone().filter(|_| self.attached) else {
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
                    if let Some(scroll) = editor.ui.scroll.get_mut(&grid) {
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

    /// Advance smooth scrolling to now. Returns whether it needs more frames.
    fn step_scroll_animation(&mut self) -> bool {
        let now = Instant::now();
        if self.ui.is_scrolling() {
            // The first frame of a scroll starts it off; after that, real time
            // (capped, so a stall doesn't skip the whole slide).
            let dt = self
                .last_scroll_frame
                .map_or(1.0 / 120.0, |t| (now - t).as_secs_f32().min(0.05));
            self.ui.advance_scroll(dt);
        }
        let animating = self.ui.is_scrolling();
        self.last_scroll_frame = animating.then_some(now);
        animating
    }

    /// How visible each window's scrollbar is: fully for a moment after the
    /// window scrolls, then fading out. Also returns whether any is fading,
    /// so frames keep coming until it's gone, and otherwise when the next
    /// fade starts (fully shown needs no frames until then).
    fn scrollbar_opacity(&mut self) -> (HashMap<GridId, f32>, bool, Option<Instant>) {
        const SHOW: f32 = 0.8;
        const FADE: f32 = 0.3;
        let now = Instant::now();
        self.scroll_seen
            .retain(|grid, _| self.ui.scroll.contains_key(grid));
        let mut out = HashMap::new();
        let mut fading = false;
        let mut fade_at: Option<Instant> = None;
        for (&grid, scroll) in &self.ui.scroll {
            let seen = self
                .scroll_seen
                .entry(grid)
                .or_insert((scroll.serial, None));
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
        (out, fading, fade_at)
    }

    /// Wake the view when a scrollbar starts to fade, keeping the timer
    /// already set for that moment.
    fn wake_for_fade(&mut self, at: Option<Instant>, cx: &mut Context<Self>) {
        if self.scrollbar_due == at {
            return;
        }
        self.scrollbar_due = at;
        let Some(at) = at else {
            self._scrollbar_task = None;
            return;
        };
        self._scrollbar_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(at.saturating_duration_since(Instant::now()))
                .await;
            this.update(cx, |_, cx| cx.notify()).ok();
        }));
    }

    /// Start a timer for each new message that should go away on its own.
    /// Prompts (like "Press ENTER" or `confirm()`) stay until Neovim clears them.
    fn schedule_message_dismissal(&mut self, cx: &mut Context<Self>) {
        let messages = &self.ui.messages;
        self.timed_messages
            .retain(|s| messages.iter().any(|m| m.serial == *s));
        for message in &self.ui.messages {
            if message.is_confirm()
                || message.stays_until_key()
                || !self.timed_messages.insert(message.serial)
            {
                continue;
            }
            let lines = nvim_ui::redraw::styled_plain(&message.content)
                .lines()
                .count()
                .max(1) as u64;
            let base = if message.is_error() { 8000 } else { 4000 };
            let delay = Duration::from_millis(base + 500 * (lines - 1).min(10));
            let serial = message.serial;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                this.update(cx, |editor, cx| {
                    if editor.ui.dismiss_message(serial) {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// The frame for an external window shown in a dock, if Neovim has
    /// drawn it: its grid, and the cursor when it's there.
    pub fn external_frame(
        &self,
        win: Handle,
        area: gpui::Size<Pixels>,
        window: &Window,
    ) -> Option<(GridId, Frame)> {
        let grid = self.ui.external_grid(win)?;
        let layout = Layout {
            tabline_height: px(0.),
            area,
            focused: self.focused,
            cursor_on: self.cursor_on,
            mouse: None,
            scrollbars: self.scrollbars.clone(),
            ui_font: self.ui_font(),
            ui_metrics: self.ui_metrics(),
            float_frames: !self.ui_settings.plain_floats,
            strips: Strips::none(),
            messages_inset: px(0.),
            cmdline_below: false,
            message_rows: Default::default(),
        };
        let frame = build_grid_frame(&self.ui, &self.metrics, grid, &layout, window)?;
        Some((grid, frame))
    }

    /// The external window's grid, if Neovim has drawn it.
    pub fn external_grid(&self, win: Handle) -> Option<GridId> {
        self.ui.external_grid(win)
    }

    /// Ask Neovim to make an external window's grid fit `area`.
    pub fn fit_external(&mut self, grid: GridId, area: gpui::Size<Pixels>, cx: &mut Context<Self>) {
        let (cols, rows) = self.metrics.grid_size(area);
        let size = (cols.max(1), rows.max(1));
        // Asked already (Neovim may not have caught up yet): don't ask again.
        if self.external_sizes.get(&grid) == Some(&size) {
            return;
        }
        self.external_sizes
            .retain(|g, _| self.ui.grids.contains_key(g));
        self.external_sizes.insert(grid, size);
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
        if !self.ui.mouse_enabled {
            return;
        }
        let (row, col) = (r.max(0) as u64, c.max(0) as u64);
        let mods = mouse_modifiers(&event.modifiers);
        self.send(|nvim| nvim.send_mouse(button, "press", &mods, grid, row, col));
        self.drag = Some(MouseDrag {
            button,
            grid,
            last_cell: (r, c),
        });
    }

    /// The mouse moved over an external window's grid, maybe dragging.
    pub fn grid_mouse_move(&mut self, event: &MouseMoveEvent, grid: GridId, cell: (i64, i64)) {
        if let Some(drag) = self.drag.filter(|d| d.grid == grid) {
            self.drag_to(drag, cell, event);
        }
    }

    /// A button let go over an external window's grid.
    pub fn grid_mouse_up(&mut self, event: &MouseUpEvent, grid: GridId, cell: (i64, i64)) {
        let Some(drag) = self.drag.take() else { return };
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
        self.ui.grids.contains_key(&GLOBAL_GRID)
    }

    /// Ask Neovim to match the window size, if it changed.
    fn sync_size(&mut self, area: gpui::Size<Pixels>, cx: &mut Context<Self>) {
        let size = self.metrics.grid_size(area);
        // Until Neovim has drawn its first screen (after the user's config)
        // it has no windows, so no strip bands, and resizing for that would
        // only be undone once they arrive.
        if !self.attached || !self.has_screen() || size == self.requested_size {
            return;
        }
        self.requested_size = size;
        if let Some(resize) = self.resizes.send(size) {
            self.send_resize(resize, cx);
        }
    }

    /// Ask Neovim for `size`, then for the size wanted by the time it
    /// answers if that has changed. Dragging a window edge changes the size
    /// every frame, and each resize makes Neovim redraw every grid.
    fn send_resize(&mut self, resize: Resize, cx: &mut Context<Self>) {
        let Some(nvim) = self.nvim.clone() else {
            self.resizes.done(resize.session, None);
            return;
        };
        let size = resize.size;
        cx.spawn(async move |this, cx| {
            if let Err(err) = nvim.ui_try_resize(size.0, size.1).await {
                log::warn!("resize to {}x{} failed: {err}", size.0, size.1);
            }
            this.update(cx, |editor, cx| {
                let wanted = editor.attached.then_some(editor.requested_size);
                if let Some(next) = editor.resizes.done(resize.session, wanted) {
                    editor.send_resize(next, cx);
                }
            })
            .ok();
        })
        .detach();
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
struct Resize {
    size: (u64, u64),
    session: u64,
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
                            editor.attached = false;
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
                let Ok(size) = this.update(cx, |editor, _| editor.requested_size) else {
                    return;
                };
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
                                (home, rx, None)
                            }
                            failed => {
                                if let Some(Err(err)) = failed {
                                    log::error!("could not go back to the Neovim we left: {err}");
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
        };
        let next = Arc::new(next);
        let Ok(next_size) = this.update(cx, |editor, cx| {
            editor.nvim = Some(next.clone());
            editor.attached = false;
            // The new Neovim attaches at `requested_size`; resizes from
            // here on go to it, whatever the last one left in flight.
            editor.resizes.new_session();
            editor.ui = UiState::new();
            editor.timed_messages.clear();
            cx.emit(EditorEvent::Reattaching);
            cx.notify();
            editor.requested_size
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
    let (info, layout) = attach_ui(&nvim, size)
        .with_timeout(CONNECT_TIMEOUT, executor)
        .await
        .map_err(|_| anyhow::anyhow!("no answer in {} seconds", CONNECT_TIMEOUT.as_secs()))??;
    Ok((nvim, rx, info, layout))
}

/// Check Neovim's version, then attach to it as its UI, at a grid size of
/// `(cols, rows)`.
/// For a server we connected to, also where its windows are, for the
/// session's [`UiState::pending_layout`].
async fn attach_ui(
    nvim: &Neovim,
    (cols, rows): (u64, u64),
) -> anyhow::Result<(nvim_ui::ApiInfo, Option<nvim_ui::WindowLayout>)> {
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
    Ok((info, layout))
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
        Attach::Size(size) => match attach_ui(nvim, size).await {
            Ok((info, layout)) => (Ok(info), layout),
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
                    editor.ui.pending_layout = layout;
                    // Neovim was sized before the window was laid out (and
                    // the user's 'guifont' changes the cell size): don't
                    // draw its first screen at the wrong size.
                    editor.hold_first_screen = early;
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
    while let Ok(note) = notifications.recv().await {
        match note.method.as_str() {
            "redraw" => {
                // Neovim splits a big redraw (a sideways scroll rewrites
                // every line) over several notifications, with `flush` only
                // in the last. Applying the pieces as they come would let a
                // frame draw the grid half updated, so hold them until then.
                // Decoded on the RPC reader thread.
                let events = note.redraw;
                for e in &events {
                    match e {
                        RedrawEvent::Restart { listen_addr } => {
                            restart_to = Some(listen_addr.clone())
                        }
                        // Neovim has detached us: nothing more comes here,
                        // not even a `flush`.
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
                let events = std::mem::replace(&mut pending, rest);
                let applied = this.update(cx, |editor, cx| {
                    if editor.apply(events) {
                        // Only a cursor that moved or changed shape restarts
                        // the blink, not every redraw (#39).
                        editor.cursor_activity.flushed(&editor.ui, Instant::now());
                        cx.notify();
                    }
                });
                if applied.is_err() {
                    return Ended::Stop; // The view is gone.
                }
            }
            UI_NOTIFICATION => {
                let ops = match note.params.into_iter().next() {
                    Some(rmpv::Value::Array(ops)) => ops,
                    _ => continue,
                };
                if this
                    .update(cx, |_, cx| cx.emit(EditorEvent::Ui(ops)))
                    .is_err()
                {
                    return Ended::Stop;
                }
            }
            CONFIG_NOTIFICATION => {
                let Some(config) = note.params.first() else {
                    continue;
                };
                let alive = this.update(cx, |editor, cx| {
                    editor.ui_settings = crate::theme::UiSettings::from_config(config);
                    editor.config_loaded = true;
                    cx.notify();
                });
                if alive.is_err() {
                    return Ended::Stop;
                }
                for name in config_disabled_extensions(&note.params) {
                    log::info!("g:neovim_gpui turns off {name}");
                    // Stop drawing it first: a plugin that asked for it with
                    // vim.ui_attach (noice.nvim) keeps Neovim sending it to us.
                    if this
                        .update(cx, |editor, _| editor.ui.disable_extension(&name))
                        .is_err()
                    {
                        return Ended::Stop;
                    }
                    if let Err(err) = nvim.set_ui_option(&name, false).await {
                        log::warn!("could not turn off {name}: {err}");
                    }
                }
            }
            STATE_NOTIFICATION => {
                let Some(state) = note.params.first().and_then(BufferState::from_value) else {
                    continue;
                };
                let alive = this.update(cx, |editor, cx| {
                    editor.ui.modified_tabs = state.modified_tabs.clone();
                    if state.cwd != editor.buffer_state.cwd {
                        crate::recent::used(&state.cwd, cx);
                    }
                    editor.buffer_state = state;
                    cx.notify();
                });
                if alive.is_err() {
                    return Ended::Stop;
                }
            }
            SCROLLED_NOTIFICATION => {
                let Some(sc) = decode_scrolled(&note.params) else {
                    continue;
                };
                if !pending.is_empty() {
                    // Neovim finishes a redraw before running our request, so
                    // this shouldn't happen.
                    log::debug!("scroll reported mid-redraw");
                }
                let alive = this.update(cx, |editor, cx| {
                    editor.ui.scrolled(sc);
                    cx.notify();
                });
                if alive.is_err() {
                    return Ended::Stop;
                }
            }
            HOVER_NOTIFICATION => {
                let Some((win, scale)) = decode_hover(&note.params) else {
                    continue;
                };
                let alive = this.update(cx, |editor, cx| {
                    editor.ui.hover_wins.insert(win, scale);
                    cx.notify();
                });
                if alive.is_err() {
                    return Ended::Stop;
                }
            }
            VIEW_NOTIFICATION => {
                let Some((win, leftcol, max)) = decode_view(&note.params) else {
                    continue;
                };
                let alive = this.update(cx, |editor, _| {
                    editor.ui.window_view(win, leftcol, max);
                });
                if alive.is_err() {
                    return Ended::Stop;
                }
            }
            ZOOM_NOTIFICATION => {
                let step = note.params.first().and_then(|v| v.as_i64()).unwrap_or(0);
                if this.update(cx, |editor, cx| editor.zoom(step, cx)).is_err() {
                    return Ended::Stop;
                }
            }
            other => log::debug!("ignoring notification {other}"),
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
        if self.attached {
            self.sync_title(window);
        }
        // With buffer tabs, Neovim's tab pages aren't another row of tabs
        // above them: the status bar lists them (see `Workspace`).
        self.tabline_height = if self.ui_settings.no_tabs {
            tabline_height(&self.ui, self.metrics.cell_height, self.ui_metrics())
        } else {
            px(0.)
        };
        let mut area = self.bounds.get().map_or(self.initial_area, |b| b.size);
        area.height = (area.height - self.tabline_height).max(px(0.));
        // Each row that windows start on gets a band for the buffer tab
        // strips, taken from Neovim's grid.
        let strip_height = if self.attached && !self.ui_settings.no_tabs {
            self.ui_metrics().tab_bar
        } else {
            px(0.)
        };
        if self.hold_first_screen && self.has_screen() {
            self.hold_first_screen = false;
            self.hold_for_layout(cx);
        }
        let strips = Strips::new(&self.ui, strip_height);
        if strips.count() != self.strips.count() {
            // Neovim laid the windows out with no room for the new band (or
            // with room for one that's gone).
            self.hold_for_layout(cx);
        }
        self.strips = strips;
        let grid_area = gpui::size(area.width, (area.height - strips.total()).max(px(0.)));
        self.sync_size(grid_area, cx);
        let neovim_size = self
            .ui
            .grids
            .get(&GLOBAL_GRID)
            .map(|g| (g.width as u64, g.height as u64));
        if self.hold_until.is_some_and(|t| Instant::now() < t)
            && neovim_size != Some(self.requested_size)
            && let Some(frame) = self.last_frame.clone()
        {
            return self.frame_view(frame, cx);
        }
        self.hold_until = None;
        self.schedule_message_dismissal(cx);

        let animating = self.step_scroll_animation();
        let (scrollbars, fading, fade_at) = self.scrollbar_opacity();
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
        self.wake_for_fade(fade_at, cx);

        let cursor_on = self.blink_phase(cx);
        self.cursor_on = cursor_on;
        self.scrollbars = scrollbars.clone();
        let layout = Layout {
            tabline_height: self.tabline_height,
            area,
            focused: self.focused,
            cursor_on,
            mouse: Some(self.local(window.mouse_position())),
            scrollbars,
            ui_font: self.ui_font(),
            ui_metrics: self.ui_metrics(),
            float_frames: !self.ui_settings.plain_floats,
            strips,
            messages_inset: self.messages_inset.get(),
            cmdline_below: self.cmdline_below,
            message_rows: self.message_rows.clone(),
        };
        hover_metrics(&self.ui, &self.metrics, &mut self.hover_metrics, window);
        let fonts = Fonts {
            main: &self.metrics,
            hover: &self.hover_metrics,
        };
        let mut frame = build_frame(&self.ui, &fonts, &layout, self.preedit.as_deref(), window);
        self.ime_cursor = frame.ime_cursor;
        self.cmdline_below = frame.cmdline_below;
        self.sync_pum_bounds(frame.pum_bounds);
        self.tab_hits = std::mem::take(&mut frame.tab_hits);
        self.message_hits = std::mem::take(&mut frame.message_hits);
        // The workspace draws the buffer tab strips from these boxes, and it
        // renders before this view does: when they move (a tab page closed,
        // say, bringing back windows it hid), draw once more so the strips
        // follow, rather than waiting for the next redraw from Neovim.
        if self.grid_boxes != frame.grid_boxes {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        self.grid_boxes = std::mem::take(&mut frame.grid_boxes);
        let frame = Rc::new(frame);
        self.last_frame = Some(frame.clone());
        self.frame_view(frame, cx)
    }
}

/// How long to wait for Neovim to lay its windows out again at the size
/// asked for, before drawing what it has.
const HOLD_FOR_LAYOUT: Duration = Duration::from_millis(150);

impl Editor {
    /// Keep showing the last frame until Neovim's grid is the size asked
    /// for, for up to [`HOLD_FOR_LAYOUT`], rather than draw it laid out for
    /// another size and then reflow it.
    fn hold_for_layout(&mut self, cx: &mut Context<Self>) {
        if self.last_frame.is_none() {
            return;
        }
        self.hold_until = Some(Instant::now() + HOLD_FOR_LAYOUT);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD_FOR_LAYOUT).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The editor's element: input handling, and `frame` painted.
    fn frame_view(&mut self, frame: Rc<Frame>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let pointer = self.pointer;
        let dragging = self.drag.is_some();
        let shared_bounds = self.bounds.clone();
        let mouse_menu = self.mouse_menu_view(&frame, cx);
        div()
            .size_full()
            .bg(frame.background)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|editor, _: &menu::CloseWindow, window, _| {
                if editor.attached {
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
            .on_action(cx.listener(|e, _: &menu::ResetZoom, _, cx| e.zoom(0, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up))
            // A drag (selecting text, resizing a split) let go over a dock.
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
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
                if phase == DispatchPhase::Bubble
                    && !matches!(event.button, MouseButton::Navigate(_))
                    && hovered(&c, window)
                {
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
        let chrome = crate::theme::Chrome::from_ui(&self.ui);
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

#[cfg(test)]
mod tests {
    use super::{Resize, Resizes, StartError};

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
                session: first.session
            }
        );
        assert_eq!(r.done(next.session, Some((102, 40))), None);
    }
}
