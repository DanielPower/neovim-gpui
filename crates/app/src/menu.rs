//! The menu bar (on macOS) and the actions behind it.
//!
//! Keyboard shortcuts don't go through these actions: Cmd+S and friends are
//! sent to Neovim like any other key, where the default mappings (or the
//! user's own) handle them. The menu items run the equivalent command
//! directly, so they work whatever the user has mapped. Their key bindings
//! exist only so the menu can show the shortcuts, under a context that never
//! matches, so they never take a key away from Neovim.

use gpui::{App, KeyBinding, Menu, MenuItem, actions};

use crate::windows;

actions!(
    neovim_gpui,
    [
        Quit,
        NewWindow,
        OpenFolder,
        CloseWindow,
        Save,
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        ToggleLeftDock,
        ToggleRightDock,
        ToggleBottomDock,
    ]
);

/// A context no element has: see the module docs.
const DISPLAY_ONLY: &str = "NeovimGpuiMenuShortcut";

pub fn install(cx: &mut App) {
    // Every window's Neovim is asked to quit; the app quits once the last
    // window closes.
    cx.on_action(|_: &Quit, cx| {
        let all = windows::workspaces(cx);
        if all.is_empty() {
            cx.quit();
        }
        for handle in all {
            handle.update(cx, |ws, window, cx| ws.quit(window, cx)).ok();
        }
    });
    cx.on_action(|_: &NewWindow, cx| {
        let from = cx
            .active_window()
            .and_then(|w| w.update(cx, |_, window, _| window.bounds()).ok());
        // With no window open (the macOS app with its windows closed), the
        // new one starts in the last folder used, like the first one did.
        let cwd = from.is_none().then(|| crate::recent::last(cx)).flatten();
        let config = windows::new_config(cwd, cx);
        let bounds = windows::cascade(from, cx);
        windows::open(config, bounds, None, cx);
    });
    cx.on_action(|_: &OpenFolder, cx| {
        let from = cx
            .active_window()
            .and_then(|w| w.downcast::<crate::workspace::Workspace>());
        windows::prompt_open_folder(from, cx);
    });

    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-n", NewWindow, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-o", OpenFolder, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-w", CloseWindow, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-s", Save, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-z", Undo, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-shift-z", Redo, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-x", Cut, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-c", Copy, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-v", Paste, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-a", SelectAll, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-=", ZoomIn, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd--", ZoomOut, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-0", ResetZoom, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-b", ToggleLeftDock, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-alt-b", ToggleRightDock, Some(DISPLAY_ONLY)),
            KeyBinding::new("cmd-j", ToggleBottomDock, Some(DISPLAY_ONLY)),
        ]);
    }

    set_menus([false; 3], cx);
}

thread_local! {
    /// Which dock toggles the menu bar shows now.
    static DOCKS: std::cell::Cell<Option<[bool; 3]>> = const { std::cell::Cell::new(None) };
}

/// Set the menu bar, with a toggle for each dock (left, right, bottom) that
/// the active window's layout puts widgets in. Does nothing when that's
/// what it shows already.
pub fn set_menus(docks: [bool; 3], cx: &mut App) {
    if DOCKS.with(|d| d.replace(Some(docks))) == Some(docks) {
        return;
    }
    let mut view = vec![
        MenuItem::action("Zoom In", ZoomIn),
        MenuItem::action("Zoom Out", ZoomOut),
        MenuItem::action("Actual Size", ResetZoom),
    ];
    let toggles = [
        MenuItem::action("Toggle Left Panel", ToggleLeftDock),
        MenuItem::action("Toggle Right Panel", ToggleRightDock),
        MenuItem::action("Toggle Bottom Panel", ToggleBottomDock),
    ];
    if docks.contains(&true) {
        view.push(MenuItem::separator());
    }
    view.extend(
        toggles
            .into_iter()
            .zip(docks)
            .filter(|(_, on)| *on)
            .map(|(item, _)| item),
    );
    cx.set_menus(vec![
        Menu::new("Neovim GPUI").items([MenuItem::action("Quit Neovim GPUI", Quit)]),
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("Open Folder…", OpenFolder),
            MenuItem::separator(),
            MenuItem::action("Save", Save),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Undo", Undo),
            MenuItem::action("Redo", Redo),
            MenuItem::separator(),
            MenuItem::action("Cut", Cut),
            MenuItem::action("Copy", Copy),
            MenuItem::action("Paste", Paste),
            MenuItem::action("Select All", SelectAll),
        ]),
        Menu::new("View").items(view),
    ]);
}
