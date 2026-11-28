//! The editor view: owns the embedded Neovim, folds its redraw stream into a
//! [`UiState`], and paints that state with GPUI.

use std::sync::Arc;

use gpui::{AsyncWindowContext, Context, WeakEntity, Window, canvas, div, prelude::*, rgb};
use nvim_ui::redraw::{RedrawEvent, decode_redraw};
use nvim_ui::ui::UiState;
use nvim_ui::{MIN_VERSION, Neovim, Notification, SpawnConfig, UiOptions};

use crate::renderer::{FontSettings, Metrics, build_frame};

pub struct Editor {
    ui: UiState,
    error: Option<String>,
    nvim: Option<Arc<Neovim>>,
    /// Set once `nvim_ui_attach` has succeeded; resizes before that are moot.
    attached: bool,
    default_font: FontSettings,
    installed_fonts: Vec<String>,
    metrics: Metrics,
    /// The grid size we last asked Neovim for, so we only send changes.
    requested_size: (u64, u64),
    _io_task: Option<gpui::Task<()>>,
}

impl Editor {
    pub fn new(config: SpawnConfig, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let installed_fonts = cx.text_system().all_font_names();
        let default_font = FontSettings::platform_default(&installed_fonts)
            .with_symbol_fallbacks(&installed_fonts);
        let metrics = Metrics::new(default_font.clone(), 0, window);
        let initial_size = metrics.grid_size(window.viewport_size());

        let mut editor = Editor {
            ui: UiState::new(),
            error: None,
            nvim: None,
            attached: false,
            default_font,
            installed_fonts,
            metrics,
            requested_size: initial_size,
            _io_task: None,
        };

        match Neovim::spawn(&config) {
            Ok((nvim, notifications)) => {
                let nvim = Arc::new(nvim);
                editor._io_task = Some(cx.spawn_in(window, {
                    let nvim = nvim.clone();
                    async move |this, cx| run(nvim, notifications, initial_size, this, cx).await
                }));
                editor.nvim = Some(nvim);
            }
            Err(err) => {
                log::error!("{err}");
                editor.error = Some(err.to_string());
            }
        }
        editor
    }

    /// Apply a redraw batch. Returns true if it ended with `flush`, meaning the
    /// state is consistent and worth drawing.
    fn apply(&mut self, events: Vec<RedrawEvent>, window: &mut Window) -> bool {
        let mut flushed = false;
        for event in events {
            match &event {
                RedrawEvent::SetTitle { title } => window.set_window_title(title),
                RedrawEvent::Unknown { name, .. } => log::trace!("unhandled redraw event: {name}"),
                _ => {}
            }
            flushed |= self.ui.apply(event);
        }
        flushed
    }

    /// Recompute cell metrics if `guifont` or `linespace` changed.
    fn update_metrics(&mut self, window: &Window) {
        let settings = self
            .ui
            .option_str("guifont")
            .and_then(FontSettings::from_guifont)
            .and_then(|f| f.installed_only(&self.installed_fonts))
            .map(|f| f.with_symbol_fallbacks(&self.installed_fonts))
            .unwrap_or_else(|| self.default_font.clone());
        let linespace = self.ui.option_i64("linespace").unwrap_or(0);
        if settings != self.metrics.settings || linespace != self.metrics.linespace {
            log::info!(
                "font: {} at {} (linespace {linespace})",
                settings.families.join(", "),
                settings.size
            );
            self.metrics = Metrics::new(settings, linespace, window);
        }
    }

    /// Ask Neovim to match the window size, if it changed.
    fn sync_size(&mut self, window: &Window, cx: &mut Context<Self>) {
        let size = self.metrics.grid_size(window.viewport_size());
        if !self.attached || size == self.requested_size {
            return;
        }
        self.requested_size = size;
        if let Some(nvim) = self.nvim.clone() {
            cx.background_spawn(async move {
                if let Err(err) = nvim.ui_try_resize(size.0, size.1).await {
                    log::warn!("resize to {}x{} failed: {err}", size.0, size.1);
                }
            })
            .detach();
        }
    }
}

/// Drive the Neovim connection: attach, then apply redraw batches until it exits.
async fn run(
    nvim: Arc<Neovim>,
    notifications: async_channel::Receiver<Notification>,
    (cols, rows): (u64, u64),
    this: WeakEntity<Editor>,
    cx: &mut AsyncWindowContext,
) {
    let attach = async {
        let info = nvim.get_api_info().await?;
        if info.version < MIN_VERSION {
            anyhow::bail!(
                "Neovim {} is too old; {MIN_VERSION} or newer is required",
                info.version
            );
        }
        nvim.ui_attach(cols, rows, &UiOptions::default()).await?;
        anyhow::Ok(info)
    };
    let result = attach.await;
    let ok = this
        .update(cx, |editor, cx| {
            match &result {
                Ok(info) => {
                    log::info!(
                        "attached to Neovim {} (channel {})",
                        info.version,
                        info.channel_id
                    );
                    editor.attached = true;
                }
                Err(err) => {
                    log::error!("failed to attach to Neovim: {err:#}");
                    editor.error = Some(format!("{err:#}"));
                }
            }
            cx.notify();
        })
        .is_ok();
    if !ok || result.is_err() {
        return;
    }

    while let Ok(note) = notifications.recv().await {
        match note.method.as_str() {
            "redraw" => {
                let events = decode_redraw(&note.params);
                let applied = this.update_in(cx, |editor, window, cx| {
                    if editor.apply(events, window) {
                        cx.notify();
                    }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = &self.error {
            return div()
                .size_full()
                .p_4()
                .bg(rgb(0x1e1e2e))
                .text_color(rgb(0xf38ba8))
                .child(format!("Could not start Neovim: {error}"))
                .into_any_element();
        }

        self.update_metrics(window);
        self.sync_size(window, cx);

        let frame = build_frame(&self.ui, &self.metrics, window);
        div()
            .size_full()
            .bg(frame.background)
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, cx| frame.paint(bounds.origin, window, cx),
                )
                .size_full(),
            )
            .into_any_element()
    }
}
