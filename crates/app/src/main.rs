// A release build on Windows is a GUI app, so launching it opens no console.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod animation;
mod blink;
mod buftabs;
mod context_menu;
mod dock;
mod editor;
mod elements;
mod fonts;
mod host;
mod icons;
mod input;
mod last_size;
mod markdown;
mod measured;
mod menu;
mod messages;
mod notices;
mod panes;
mod picker;
mod recent;
mod renderer;
mod scrolling;
mod session;
mod sizing;
mod status;
mod textfield;
mod theme;
mod titlebar;
mod window_fonts;
mod windows;
mod workspace;

use gpui::App;
use nvim_ui::SpawnConfig;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Everything after our own binary name goes to Neovim, so `neovim-gpui foo.txt`
    // and `neovim-gpui -u NONE` behave like plain `nvim`.
    let mut config = SpawnConfig {
        args: std::env::args_os().skip(1).collect(),
        ..Default::default()
    };
    // `neovim-gpui ~/project` works in that folder, like `code ~/project`.
    if let Some(dir) = windows::folder_arg(&config.args) {
        // Neovim still gets the folder (to list it, as `nvim ~/project`
        // does), as an absolute path since it starts inside it.
        let file = windows::file_args(&config.args).remove(0);
        if let Some(arg) = config.args.iter_mut().rev().find(|a| **a == file) {
            *arg = dir.clone().into();
        }
        config.cwd = Some(dir);
    }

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

            recent::load(cx);
            // Started with nothing to open from somewhere that chose no
            // folder (home or `/`, where a desktop launcher, the Dock and a
            // new terminal start): carry on in the last folder used. From
            // any other folder, stay there, as `nvim` does.
            let mut config = config.clone();
            if config.cwd.is_none()
                && !recent::opens_something(&config.args)
                && recent::launch_reopens_last()
            {
                config.cwd = recent::last(cx);
                if let Some(dir) = &config.cwd {
                    log::info!("reopening {}", dir.display());
                }
            }
            windows::set_base_config(&config, cx);
            let bounds = windows::cascade(None, cx);
            windows::open_first(config, bounds, cx);
            cx.activate(true);
        });
}
