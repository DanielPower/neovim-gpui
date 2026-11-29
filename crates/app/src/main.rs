mod buftabs;
mod dock;
mod editor;
mod elements;
mod host;
mod input;
mod menu;
mod renderer;
mod status;
mod theme;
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

        workspace::open_window(config, cx);
        cx.activate(true);
    });
}
