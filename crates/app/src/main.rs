mod editor;
mod input;
mod menu;
mod renderer;

use gpui::{App, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use nvim_ui::SpawnConfig;

use editor::Editor;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Everything after our own binary name goes to Neovim, so `neovim-gpui foo.txt`
    // and `neovim-gpui -u NONE` behave like plain `nvim`.
    let config = SpawnConfig {
        args: std::env::args_os().skip(1).collect(),
        ..Default::default()
    };

    gpui_platform::application().run(move |cx: &mut App| {
        // Nerd Font icons work out of the box, like in Ghostty, without the user
        // installing a Nerd Font.
        if let Err(err) = cx.text_system().add_fonts(vec![std::borrow::Cow::Borrowed(
            renderer::BUNDLED_ICON_FONT,
        )]) {
            log::error!("failed to load the bundled icon font: {err:#}");
        }

        menu::install(cx);

        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: Some("neovim-gpui".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Editor::new(config, window, cx)),
        )
        .expect("failed to open window");
        cx.activate(true);
    });
}
