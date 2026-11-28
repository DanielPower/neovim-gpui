//! The editor view: owns the embedded Neovim and reacts to its redraw stream.
//!
//! For now this only tracks the UI state Neovim reports (grids, windows, mode) and
//! shows it as a status readout. Rendering grid contents and forwarding input come
//! next.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{AsyncWindowContext, Context, SharedString, WeakEntity, Window, div, prelude::*, rgb};
use nvim_ui::redraw::{GridId, Handle, RedrawEvent, decode_redraw};
use nvim_ui::{MIN_VERSION, Neovim, Notification, SpawnConfig, UiOptions, Version};

/// Size we attach with before we know the window's cell metrics.
const INITIAL_COLS: u64 = 80;
const INITIAL_ROWS: u64 = 24;

enum Status {
    Starting,
    Running { version: Version },
    Failed(String),
}

#[derive(Debug, Clone, Copy)]
struct GridInfo {
    width: u64,
    height: u64,
}

#[derive(Debug, Clone, Copy)]
struct WindowInfo {
    win: Handle,
    row: u64,
    col: u64,
    width: u64,
    height: u64,
    floating: bool,
    hidden: bool,
}

pub struct Editor {
    status: Status,
    grids: BTreeMap<GridId, GridInfo>,
    windows: BTreeMap<GridId, WindowInfo>,
    mode: String,
    cursor: Option<(GridId, u64, u64)>,
    flushes: u64,
    unknown_events: BTreeMap<String, u64>,
    /// Kept alive for as long as the view exists; dropping it stops Neovim.
    _nvim: Option<Arc<Neovim>>,
    _io_task: Option<gpui::Task<()>>,
}

impl Editor {
    pub fn new(config: SpawnConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Editor {
            status: Status::Starting,
            grids: BTreeMap::new(),
            windows: BTreeMap::new(),
            mode: String::new(),
            cursor: None,
            flushes: 0,
            unknown_events: BTreeMap::new(),
            _nvim: None,
            _io_task: None,
        };

        match Neovim::spawn(&config) {
            Ok((nvim, notifications)) => {
                let nvim = Arc::new(nvim);
                editor._io_task = Some(cx.spawn_in(window, {
                    let nvim = nvim.clone();
                    async move |this, cx| run(nvim, notifications, this, cx).await
                }));
                editor._nvim = Some(nvim);
            }
            Err(err) => {
                log::error!("{err}");
                editor.status = Status::Failed(err.to_string());
            }
        }
        editor
    }

    fn apply(&mut self, events: Vec<RedrawEvent>, window: &mut Window) {
        for event in events {
            match event {
                RedrawEvent::GridResize {
                    grid,
                    width,
                    height,
                } => {
                    self.grids.insert(grid, GridInfo { width, height });
                }
                RedrawEvent::GridDestroy { grid } => {
                    self.grids.remove(&grid);
                    self.windows.remove(&grid);
                }
                RedrawEvent::WinPos {
                    grid,
                    win,
                    start_row,
                    start_col,
                    width,
                    height,
                } => {
                    self.windows.insert(
                        grid,
                        WindowInfo {
                            win,
                            row: start_row,
                            col: start_col,
                            width,
                            height,
                            floating: false,
                            hidden: false,
                        },
                    );
                }
                RedrawEvent::WinFloatPos { grid, win, .. } => {
                    let size = self.grids.get(&grid).copied();
                    let entry = self.windows.entry(grid).or_insert(WindowInfo {
                        win,
                        row: 0,
                        col: 0,
                        width: size.map_or(0, |g| g.width),
                        height: size.map_or(0, |g| g.height),
                        floating: true,
                        hidden: false,
                    });
                    entry.floating = true;
                    entry.hidden = false;
                }
                RedrawEvent::WinHide { grid } => {
                    if let Some(w) = self.windows.get_mut(&grid) {
                        w.hidden = true;
                    }
                }
                RedrawEvent::WinClose { grid } => {
                    self.windows.remove(&grid);
                }
                RedrawEvent::GridCursorGoto { grid, row, col } => {
                    self.cursor = Some((grid, row, col));
                }
                RedrawEvent::ModeChange { mode, .. } => self.mode = mode,
                RedrawEvent::SetTitle { title } => window.set_window_title(&title),
                RedrawEvent::Flush => self.flushes += 1,
                RedrawEvent::Unknown { name, .. } => {
                    let count = self.unknown_events.entry(name.clone()).or_default();
                    if *count == 0 {
                        log::debug!("unhandled redraw event: {name}");
                    }
                    *count += 1;
                }
                _ => {}
            }
        }
    }
}

/// Drive the Neovim connection: attach, then apply redraw batches until it exits.
async fn run(
    nvim: Arc<Neovim>,
    notifications: async_channel::Receiver<Notification>,
    this: WeakEntity<Editor>,
    cx: &mut AsyncWindowContext,
) {
    let set_status = |status: Status, cx: &mut AsyncWindowContext| {
        this.update(cx, |editor, cx| {
            editor.status = status;
            cx.notify();
        })
        .ok();
    };

    let attach = async {
        let info = nvim.get_api_info().await?;
        if info.version < MIN_VERSION {
            anyhow::bail!(
                "Neovim {} is too old; {MIN_VERSION} or newer is required",
                info.version
            );
        }
        nvim.ui_attach(INITIAL_COLS, INITIAL_ROWS, &UiOptions::default())
            .await?;
        anyhow::Ok(info)
    };
    match attach.await {
        Ok(info) => {
            log::info!(
                "attached to Neovim {} (channel {})",
                info.version,
                info.channel_id
            );
            set_status(
                Status::Running {
                    version: info.version,
                },
                cx,
            );
        }
        Err(err) => {
            log::error!("failed to attach to Neovim: {err:#}");
            set_status(Status::Failed(format!("{err:#}")), cx);
            return;
        }
    }

    while let Ok(note) = notifications.recv().await {
        match note.method.as_str() {
            "redraw" => {
                let events = decode_redraw(&note.params);
                let applied = this.update_in(cx, |editor, window, cx| {
                    editor.apply(events, window);
                    cx.notify();
                });
                if applied.is_err() {
                    return; // The view is gone.
                }
            }
            other => log::debug!("ignoring notification {other}"),
        }
    }

    // The notification stream ends when Neovim exits (e.g. after `:qa`).
    log::info!("Neovim exited");
    cx.update(|window, _cx| window.remove_window()).ok();
}

impl Render for Editor {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut lines: Vec<SharedString> = Vec::new();
        match &self.status {
            Status::Starting => lines.push("Starting Neovim…".into()),
            Status::Failed(err) => lines.push(format!("Could not start Neovim: {err}").into()),
            Status::Running { version } => {
                lines.push(format!("Attached to Neovim {version}").into());
                lines.push(
                    format!("Mode: {}   Redraws flushed: {}", self.mode, self.flushes).into(),
                );
                if let Some((grid, row, col)) = self.cursor {
                    lines.push(format!("Cursor: grid {grid}, row {row}, col {col}").into());
                }
                for (grid, info) in &self.grids {
                    let placement = match self.windows.get(grid) {
                        Some(w) if w.hidden => " (hidden)".to_string(),
                        Some(w) if w.floating => format!(" window {} (floating)", w.win.0),
                        Some(w) => format!(
                            " window {} at row {}, col {} ({}x{})",
                            w.win.0, w.row, w.col, w.width, w.height
                        ),
                        None if *grid == 1 => " (global grid)".to_string(),
                        None => String::new(),
                    };
                    lines.push(
                        format!("Grid {grid}: {}x{}{placement}", info.width, info.height).into(),
                    );
                }
            }
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_4()
            .bg(rgb(0x1e1e2e))
            .text_color(rgb(0xcdd6f4))
            .children(lines.into_iter().map(|line| div().child(line)))
    }
}
