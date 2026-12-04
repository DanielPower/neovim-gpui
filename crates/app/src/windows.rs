//! The app's windows: each one is a [`Workspace`] running its own Neovim.
//!
//! New windows start Neovim with the options the app was launched with, but
//! not its files: those went to the first window.

use std::ffi::OsString;
use std::path::PathBuf;

use gpui::{
    App, AppContext as _, Bounds, Global, PathPromptOptions, Pixels, Point, Window, WindowHandle,
    WindowOptions, point, px, size,
};
use nvim_ui::SpawnConfig;
use rmpv::Value;

use crate::editor::Prestart;
use crate::workspace::Workspace;

/// How new windows start Neovim.
struct BaseConfig(SpawnConfig);

impl Global for BaseConfig {}

/// Remember how the app was launched, for the windows opened later.
pub fn set_base_config(launch: &SpawnConfig, cx: &mut App) {
    let mut base = launch.clone();
    base.args = option_args(&launch.args);
    cx.set_global(BaseConfig(base));
}

/// Neovim's options from a command line, without files, `+cmd`s (they're
/// for the files) or `--listen` (one server per address).
pub fn option_args(args: &[OsString]) -> Vec<OsString> {
    split_args(args).0
}

/// The files (and `+cmd`s, and `-` for stdin) on a command line.
pub fn file_args(args: &[OsString]) -> Vec<OsString> {
    split_args(args).1
}

/// The options that take the next argument as their value.
const WITH_VALUE: &[&str] = &[
    "-u",
    "-i",
    "-c",
    "--cmd",
    "-s",
    "-w",
    "-W",
    "-t",
    "-q",
    "--startuptime",
    "--listen",
    "-r",
];

/// The options on a command line without their values: `-c -S` is a `-c`
/// running the command `-S`, not a `-S`.
pub fn option_flags(args: &[OsString]) -> Vec<OsString> {
    let mut flags = Vec::new();
    let mut iter = option_args(args).into_iter();
    while let Some(arg) = iter.next() {
        if WITH_VALUE.contains(&arg.to_string_lossy().as_ref()) {
            iter.next();
        }
        flags.push(arg);
    }
    flags
}

/// A command line's options (without `--listen`), and the rest.
fn split_args(args: &[OsString]) -> (Vec<OsString>, Vec<OsString>) {
    let mut options = Vec::new();
    let mut files = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let s = arg.to_string_lossy();
        if s == "--" {
            files.extend(iter.cloned()); // Only files after this.
            break;
        }
        if s == "--listen" {
            iter.next();
            continue;
        }
        if !s.starts_with('-') || s == "-" {
            files.push(arg.clone()); // A file, a `+cmd`, or stdin.
            continue;
        }
        options.push(arg.clone());
        if WITH_VALUE.contains(&s.as_ref())
            && let Some(value) = iter.next()
        {
            options.push(value.clone());
        }
    }
    (options, files)
}

/// The folder a command line names when it names one thing and that's a
/// folder (made absolute), so Neovim can start in it.
pub fn folder_arg(args: &[OsString]) -> Option<PathBuf> {
    match file_args(args).as_slice() {
        [file] if !file.to_string_lossy().starts_with('+') => {
            std::fs::canonicalize(file).ok().filter(|p| p.is_dir())
        }
        _ => None,
    }
}

/// The config for a new window, started in `cwd`.
pub fn new_config(cwd: Option<PathBuf>, cx: &App) -> SpawnConfig {
    let mut config = cx
        .try_global::<BaseConfig>()
        .map(|b| b.0.clone())
        .unwrap_or_default();
    if cwd.is_some() {
        config.cwd = cwd;
    }
    config
}

/// The window's content area on screen: where pointer positions start.
pub fn content_bounds(window: &Window) -> Bounds<Pixels> {
    let frame = window.bounds();
    let viewport = window.viewport_size();
    // Where the frame includes a title bar (macOS), the content sits at its
    // bottom.
    let title = (frame.size.height - viewport.height).max(px(0.));
    Bounds::new(point(frame.origin.x, frame.origin.y + title), viewport)
}

/// Where a new window goes when nothing says: a little down and right of
/// `from`, or centered.
pub fn cascade(from: Option<Bounds<Pixels>>, cx: &App) -> Bounds<Pixels> {
    match from {
        Some(b) => Bounds::new(b.origin + point(px(30.), px(30.)), b.size),
        None => Bounds::centered(None, size(px(1100.), px(700.)), cx),
    }
}

/// Open a window. `import` is a tab exported from another window (see
/// `tabs._export`), to open once Neovim is up.
pub fn open(
    config: SpawnConfig,
    bounds: Bounds<Pixels>,
    import: Option<Value>,
    cx: &mut App,
) -> Option<WindowHandle<Workspace>> {
    open_with(config, bounds, import, None, cx)
}

/// Open the app's first window, starting its Neovim first so that it runs
/// while the window opens (see [`Prestart`]).
pub fn open_first(
    config: SpawnConfig,
    bounds: Bounds<Pixels>,
    cx: &mut App,
) -> Option<WindowHandle<Workspace>> {
    // The window's content area is the size it's opened at: our own title
    // bar and frame are drawn inside it.
    let prestart = Prestart::start(config.clone(), bounds.size, Workspace::reserved(None), cx);
    open_with(config, bounds, None, Some(prestart), cx)
}

fn open_with(
    config: SpawnConfig,
    bounds: Bounds<Pixels>,
    import: Option<Value>,
    prestart: Option<Prestart>,
    cx: &mut App,
) -> Option<WindowHandle<Workspace>> {
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            // Matches packaging/linux/neovim-gpui.desktop, so Wayland compositors
            // find the icon there.
            app_id: Some("neovim-gpui".into()),
            icon: app_icon(),
            // We draw our own title bar (see titlebar.rs).
            titlebar: Some(gpui::TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(10.))),
            }),
            window_decorations: Some(gpui::WindowDecorations::Client),
            // GPUI caps a window at 30 fps in Low Power mode, whatever the
            // frame is for, so typing lagged (#67). Frames for input and
            // Neovim's redraws aren't capped; the app's own animations are
            // instead (see `animation::next_frame`). Windows in the
            // background keep GPUI's cap: they get no input.
            low_power_frame_interval: None,
            ..Default::default()
        },
        |window, cx| cx.new(|cx| Workspace::new(config, import, prestart, window, cx)),
    );
    match result {
        Ok(handle) => Some(handle),
        Err(err) => {
            log::error!("could not open a window: {err:#}");
            None
        }
    }
}

/// The window icon, for X11 (Wayland and macOS take it from the desktop file
/// and the bundle). Generated by scripts/build-app-icon.py.
fn app_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    static ICON: std::sync::OnceLock<Option<std::sync::Arc<image::RgbaImage>>> =
        std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        image::load_from_memory(include_bytes!("../assets/app-icon.png"))
            .map(|img| std::sync::Arc::new(img.to_rgba8()))
            .inspect_err(|err| log::error!("could not load the app icon: {err:#}"))
            .ok()
    })
    .clone()
}

/// Ask for a folder with the platform's picker and open a window there.
/// `from` is the window that asked: the new one cascades from it, and it's
/// told if the picker can't be shown (on Linux without a file chooser
/// portal), so its Neovim can ask for the path instead.
pub fn prompt_open_folder(from: Option<WindowHandle<Workspace>>, cx: &mut App) {
    let answer = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Open".into()),
    });
    cx.spawn(async move |cx| {
        let paths = match answer.await {
            Ok(Ok(paths)) => paths,
            Ok(Err(err)) => {
                log::warn!("could not show the folder picker: {err:#}");
                if let Some(from) = from {
                    let message = format!("{err:#}");
                    from.update(cx, |ws, _, cx| ws.folder_picker_failed(message, cx))
                        .ok();
                }
                return;
            }
            Err(_) => return,
        };
        let Some(dir) = paths.and_then(|p| p.into_iter().next()) else {
            return; // Cancelled.
        };
        cx.update(|cx| open_folder(dir, from, cx));
    })
    .detach();
}

/// Open a window with its Neovim started in `dir`, or bring the window
/// already working there to the front.
pub fn open_folder(dir: PathBuf, from: Option<WindowHandle<Workspace>>, cx: &mut App) {
    if raise_window_in(&dir, cx) {
        return;
    }
    let bounds = from.and_then(|w| w.update(cx, |_, window, _| window.bounds()).ok());
    let config = new_config(Some(dir), cx);
    let bounds = cascade(bounds, cx);
    open(config, bounds, None, cx);
}

/// Bring the window working in `dir` to the front, if there is one.
fn raise_window_in(dir: &std::path::Path, cx: &mut App) -> bool {
    let open_there = workspaces(cx).into_iter().find(|w| {
        w.read(cx)
            .ok()
            .is_some_and(|ws| ws.cwd(cx).is_some_and(|cwd| cwd == dir))
    });
    match open_there {
        Some(handle) => handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok(),
        None => false,
    }
}

/// Move the window `from` to `dir`: the window already working there comes
/// to the front instead, if there is one; otherwise `from`'s Lua is asked
/// to deal with unsaved changes (`_switch_folder`) and confirms the move.
pub fn switch_folder(dir: PathBuf, from: WindowHandle<Workspace>, cx: &mut App) {
    if raise_window_in(&dir, cx) {
        return;
    }
    from.update(cx, |ws, _, cx| ws.ask_to_switch(&dir, cx)).ok();
}

/// Every workspace window, front to back where the platform says.
pub fn workspaces(cx: &App) -> Vec<WindowHandle<Workspace>> {
    // The stack can leave windows out (on X11 without a window manager it's
    // empty), so the rest follow it.
    let mut all = cx.window_stack().unwrap_or_default();
    for w in cx.windows() {
        if !all.contains(&w) {
            all.push(w);
        }
    }
    all.into_iter()
        .filter_map(|w| w.downcast::<Workspace>())
        .collect()
}

/// A tab dropped at `screen`, outside every window: where its new window
/// goes, so the tab lands under the pointer.
pub fn bounds_at(screen: Point<Pixels>, like: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(screen - point(px(120.), px(20.)), like.size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn new_windows_keep_options_but_not_files() {
        assert_eq!(
            option_args(&args(&[
                "-u",
                "init.lua",
                "a.txt",
                "+10",
                "--clean",
                "--listen",
                "/tmp/s",
                "-c",
                "set nu",
                "b.txt",
                "--",
                "-weird-file",
            ])),
            args(&["-u", "init.lua", "--clean", "-c", "set nu"])
        );
    }

    #[test]
    fn a_lone_folder_is_where_to_start() {
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let d = dir.to_string_lossy().to_string();
        assert_eq!(folder_arg(&args(&["--clean", &d])), Some(dir.clone()));
        assert_eq!(folder_arg(&args(&["--listen", "/tmp/s", &d])), Some(dir));
        assert_eq!(folder_arg(&args(&[&d, "a.txt"])), None);
        assert_eq!(folder_arg(&args(&["Cargo.toml"])), None);
        assert_eq!(folder_arg(&args(&[])), None);
    }
}
