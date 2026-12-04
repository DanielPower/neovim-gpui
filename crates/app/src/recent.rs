//! The folders the app was used in, most recent first: the app reopens the
//! first one when it's started without files from somewhere that chose no
//! folder (a desktop launcher or the Dock, or a terminal in the home folder
//! or `/`), and the title bar's project item lists them
//! (`gui.recent_folders()` in Lua).
//!
//! A window's folder counts as used when Neovim changes to it and whenever
//! the window comes to the front. They're kept in a plain text file, one
//! path a line, in the app's state folder (beside `layout.json`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gpui::{App, Global};
use rmpv::Value;

use crate::windows;

/// How many folders are kept.
const MAX: usize = 20;

#[derive(Default)]
struct Recent {
    folders: Vec<PathBuf>,
    /// Where they're saved; `None` when there's nowhere (no home folder).
    file: Option<PathBuf>,
}

impl Global for Recent {}

/// The file the list lives in, beside the saved layout.
fn state_file() -> Option<PathBuf> {
    gui_model::layout::state_dir().map(|d| d.join("recent-folders"))
}

/// The list in a saved file's text: one path a line, blank lines skipped.
fn parse(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .take(MAX)
        .collect()
}

/// Whether `dir` is worth remembering. The root and the home folder are
/// where the app starts when nobody chose a folder (from the Dock or a
/// desktop launcher), so they say nothing about what was being worked on.
fn worth_keeping(dir: &Path) -> bool {
    dir.is_absolute() && !is_default_folder(dir, home().as_deref())
}

/// Whether `dir` is where the app starts when nobody chose a folder: the
/// root or the home folder.
fn is_default_folder(dir: &Path, home: Option<&Path>) -> bool {
    dir.parent().is_none() || Some(dir) == home
}

/// The home folder, from the environment, with symlinks resolved as
/// Neovim's and the process's working directories have them.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .map(|h| h.canonicalize().unwrap_or(h))
}

/// Whether a launch with nothing to open should reopen the last folder
/// rather than stay in the folder it was started in (`cwd`, `None` when it
/// can't be read). A terminal's folder was chosen, as for `nvim`; a
/// desktop launcher's or the Dock's wasn't (there's no `terminal`, and the
/// folder is home or `/`), and nor is a terminal's home folder or `/`,
/// where a new terminal starts.
fn reopens_last(cwd: Option<&Path>, home: Option<&Path>, terminal: bool) -> bool {
    let Some(cwd) = cwd else {
        return true;
    };
    !terminal || is_default_folder(cwd, home)
}

/// Whether the app has a controlling terminal: it was started from a
/// shell, not a desktop launcher, the Dock or `open -a`.
fn has_terminal() -> bool {
    #[cfg(unix)]
    {
        // Opening /dev/tty fails (ENXIO) without a controlling terminal,
        // whatever stdin and stdout were redirected to.
        std::fs::File::open("/dev/tty").is_ok()
    }
    #[cfg(not(unix))]
    {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal() || std::io::stdout().is_terminal()
    }
}

/// Whether this launch, with nothing on its command line to open, should
/// reopen the last folder (see `reopens_last`).
pub fn launch_reopens_last() -> bool {
    let cwd = std::env::current_dir().ok();
    let home = home();
    let terminal = has_terminal();
    let reopen = reopens_last(cwd.as_deref(), home.as_deref(), terminal);
    if !reopen && let Some(cwd) = &cwd {
        log::info!("started from a terminal in {}", cwd.display());
    }
    reopen
}

/// `folders` with `dir` moved to the front. Returns whether that changed it.
fn push_front(folders: &mut Vec<PathBuf>, dir: &Path) -> bool {
    if folders.first().map(PathBuf::as_path) == Some(dir) {
        return false;
    }
    folders.retain(|f| f != dir);
    folders.insert(0, dir.to_path_buf());
    folders.truncate(MAX);
    true
}

/// `folders` without `dir`. Returns whether it was there.
fn remove(folders: &mut Vec<PathBuf>, dir: &Path) -> bool {
    let before = folders.len();
    folders.retain(|f| f != dir);
    folders.len() != before
}

/// Read the saved list. Call once at startup.
pub fn load(cx: &mut App) {
    let file = state_file();
    let folders = file
        .as_ref()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| parse(&t))
        .unwrap_or_default();
    cx.set_global(Recent { folders, file });
}

/// The most recently used folder that's still there.
pub fn last(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Recent>()?
        .folders
        .iter()
        .find(|f| f.is_dir())
        .cloned()
}

/// The list for Lua: the paths that are still there, as strings.
fn as_value(cx: &App) -> Value {
    let Some(recent) = cx.try_global::<Recent>() else {
        return Value::Array(Vec::new());
    };
    Value::Array(
        recent
            .folders
            .iter()
            .filter(|f| f.is_dir())
            .map(|f| Value::from(f.to_string_lossy().as_ref()))
            .collect(),
    )
}

/// Note that `dir` was just used: it goes to the front, is saved, and every
/// window hears of the new list.
pub fn used(dir: &str, cx: &mut App) {
    let dir = Path::new(dir);
    if dir.as_os_str().is_empty() || !worth_keeping(dir) {
        return;
    }
    let Some(recent) = cx.try_global::<Recent>() else {
        return;
    };
    let mut folders = recent.folders.clone();
    if push_front(&mut folders, dir) {
        replace(folders, cx);
    }
}

/// Take `dir` off the list (`gui.forget_recent_folder()`, or its × in the
/// title bar's list): saved, and every window hears of the new list. It
/// comes back when it's used again.
pub fn forget(dir: &str, cx: &mut App) {
    let Some(recent) = cx.try_global::<Recent>() else {
        return;
    };
    let mut folders = recent.folders.clone();
    if remove(&mut folders, Path::new(dir)) {
        replace(folders, cx);
    }
}

/// Make `folders` the list: save it and tell every window.
fn replace(folders: Vec<PathBuf>, cx: &mut App) {
    let Some(recent) = cx.try_global::<Recent>() else {
        return;
    };
    let file = recent.file.clone();
    cx.set_global(Recent {
        folders: folders.clone(),
        file: file.clone(),
    });
    if let Some(file) = file {
        let mut text = String::new();
        for f in &folders {
            text.push_str(&f.to_string_lossy());
            text.push('\n');
        }
        let saved = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(&file, text));
        if let Err(err) = saved {
            log::warn!(
                "could not save the recent folders to {}: {err}",
                file.display()
            );
        }
    }
    // Later: this runs inside an editor's update, and a window can't be
    // reached while it's being updated.
    cx.defer(|cx| {
        for handle in windows::workspaces(cx) {
            handle
                .update(cx, |ws, _, cx| ws.send_recent_folders(cx))
                .ok();
        }
    });
}

/// Tell one window's Lua the list (when its Neovim has just started).
pub fn send_to(editor: &crate::editor::Editor, cx: &App) {
    editor.call_runtime("_recent_folders", vec![as_value(cx)]);
}

/// Whether a command line names something to open (files, `-` for stdin, a
/// tag, a quickfix file, a session): then the app doesn't reopen the last
/// folder, since those are relative to where it was started.
pub fn opens_something(args: &[OsString]) -> bool {
    !windows::file_args(args).is_empty() || has_option(args, &["-t", "-q", "-S", "-r", "-L"])
}

/// Whether a command line loads a session (`-S`, with or without a file),
/// which lays its windows out for the grid Neovim attaches at (#184).
pub fn loads_session(args: &[OsString]) -> bool {
    has_option(args, &["-S"])
}

/// Whether a command line has one of `options` before any `--`, not as
/// another option's value.
fn has_option(args: &[OsString], options: &[&str]) -> bool {
    windows::option_flags(args)
        .iter()
        .any(|a| options.contains(&a.to_string_lossy().as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn options_alone_open_nothing() {
        assert!(!opens_something(&args(&[])));
        assert!(!opens_something(&args(&["-u", "init.lua", "--clean"])));
        assert!(opens_something(&args(&["a.txt"])));
        assert!(opens_something(&args(&["-u", "NONE", "."])));
        assert!(opens_something(&args(&["-"])));
        assert!(opens_something(&args(&["+10", "x"])));
        assert!(opens_something(&args(&["-t", "main"])));
        assert!(opens_something(&args(&["-q", "errors.txt"])));
        assert!(opens_something(&args(&["-S"])));
    }

    #[test]
    fn only_dash_s_loads_a_session() {
        assert!(loads_session(&args(&["-S"])));
        assert!(loads_session(&args(&["-S", "s.vim"])));
        assert!(loads_session(&args(&["--clean", "-S", "s.vim", "a.txt"])));
        assert!(!loads_session(&args(&[])));
        assert!(!loads_session(&args(&["a.txt", "-u", "init.lua"])));
        // A file after `--` isn't one, nor is another option's value.
        assert!(!loads_session(&args(&["--", "-S"])));
        assert!(!loads_session(&args(&["-c", "-S"])));
        assert!(!loads_session(&args(&["--cmd", "-S", "-u", "-S"])));
        assert!(loads_session(&args(&["-c", "set nu", "-S"])));
        assert!(!opens_something(&args(&["-c", "-t"])));
    }

    #[test]
    fn a_terminal_in_a_project_stays_there() {
        let home = Some(Path::new("/home/me"));
        let project = Some(Path::new("/home/me/work/mono"));
        assert!(!reopens_last(project, home, true));
        assert!(!reopens_last(project, None, true));
    }

    #[test]
    fn a_terminal_at_home_or_the_root_reopens() {
        let home = Some(Path::new("/home/me"));
        assert!(reopens_last(home, home, true));
        assert!(reopens_last(Some(Path::new("/")), home, true));
        assert!(reopens_last(None, home, true));
    }

    #[test]
    fn no_terminal_reopens() {
        let home = Some(Path::new("/home/me"));
        // A Linux desktop launcher (home), a macOS app (/), or a launcher
        // that set a folder of its own.
        assert!(reopens_last(home, home, false));
        assert!(reopens_last(Some(Path::new("/")), home, false));
        assert!(reopens_last(
            Some(Path::new("/home/me/work/mono")),
            home,
            false
        ));
    }

    #[test]
    fn the_newest_goes_first_once() {
        let mut list = parse("/a\n\n/b\n/c\n");
        assert_eq!(list.len(), 3);
        assert!(push_front(&mut list, Path::new("/c")));
        assert_eq!(list, parse("/c\n/a\n/b"));
        assert!(!push_front(&mut list, Path::new("/c")));
        for i in 0..30 {
            push_front(&mut list, Path::new(&format!("/d{i}")));
        }
        assert_eq!(list.len(), MAX);
        assert_eq!(list[0], Path::new("/d29"));
    }

    #[test]
    fn a_forgotten_folder_goes() {
        let mut list = parse("/a\n/b\n/c\n");
        assert!(remove(&mut list, Path::new("/b")));
        assert_eq!(list, parse("/a\n/c"));
        assert!(!remove(&mut list, Path::new("/b")));
        assert!(push_front(&mut list, Path::new("/b")));
        assert_eq!(list, parse("/b\n/a\n/c"));
    }

    #[test]
    fn the_root_and_home_are_not_kept() {
        assert!(!worth_keeping(Path::new("/")));
        assert!(!worth_keeping(Path::new("relative")));
        if let Some(home) = home() {
            assert!(!worth_keeping(&home));
        }
        assert!(worth_keeping(Path::new("/tmp/project")));
    }
}
