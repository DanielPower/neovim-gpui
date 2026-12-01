// A release build on Windows is a GUI app, so launching it opens no console.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod buftabs;
mod dock;
mod editor;
mod elements;
mod host;
mod icons;
mod input;
mod markdown;
mod menu;
mod notices;
mod panes;
mod picker;
mod renderer;
mod status;
mod textfield;
mod theme;
mod titlebar;
mod windows;
mod workspace;

use gpui::App;
use nvim_ui::SpawnConfig;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Everything after our own binary name goes to Neovim, so `neovim-gpui foo.txt`
    // and `neovim-gpui -u NONE` behave like plain `nvim`.
    let config = SpawnConfig {
        args: std::env::args_os().skip(1).collect(),
        ..Default::default()
    };

    gpui_platform::application()
        .with_assets(icons::Assets)
        .run(move |cx: &mut App| {
            // Nerd Font icons work out of the box, like in Ghostty, without the user
            // installing a Nerd Font.
            if let Err(err) = cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(
                renderer::BUNDLED_ICON_FONT,
            )]) {
                log::error!("failed to load the bundled icon font: {err:#}");
            }
            // The UI font for everything around the editor (docs/design.md).
            if let Err(err) = cx.text_system().add_fonts(
                theme::BUNDLED_UI_FONTS
                    .iter()
                    .map(|f| std::borrow::Cow::Borrowed(*f))
                    .collect(),
            ) {
                log::error!("failed to load the bundled UI font: {err:#}");
            }

            menu::install(cx);

            cx.on_window_closed(|cx, _window_id| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            windows::set_base_config(&config, cx);
            let bounds = windows::cascade(None, cx);
            windows::open(config, bounds, None, cx);
            cx.activate(true);
        });
}
