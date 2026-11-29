//! The menu bar (on macOS) and the actions behind it.
//!
//! Keyboard shortcuts don't go through these actions: Cmd+S and friends are
//! sent to Neovim like any other key, where the default mappings (or the
//! user's own) handle them. The menu items run the equivalent command
//! directly, so they work whatever the user has mapped. Their key bindings
//! exist only so the menu can show the shortcuts, under a context that never
//! matches, so they never take a key away from Neovim.

use gpui::{App, KeyBinding, Menu, MenuItem, actions};

actions!(
    neovim_gpui,
    [
        Quit,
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
    // Handled by the editor while Neovim runs; this is the fallback (e.g. on
    // the error screen).
    cx.on_action(|_: &Quit, cx| cx.quit());

    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, Some(DISPLAY_ONLY)),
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

    cx.set_menus(vec![
        Menu::new("Neovim GPUI").items([MenuItem::action("Quit Neovim GPUI", Quit)]),
        Menu::new("File").items([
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
        Menu::new("View").items([
            MenuItem::action("Zoom In", ZoomIn),
            MenuItem::action("Zoom Out", ZoomOut),
            MenuItem::action("Actual Size", ResetZoom),
            MenuItem::separator(),
            MenuItem::action("Toggle Left Panel", ToggleLeftDock),
            MenuItem::action("Toggle Right Panel", ToggleRightDock),
            MenuItem::action("Toggle Bottom Panel", ToggleBottomDock),
        ]),
    ]);
}
