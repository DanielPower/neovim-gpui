# neovim-gpui

A Neovim GUI built on [GPUI](https://gpui.rs), Zed's GPU-accelerated UI framework.

Neovim runs embedded (`nvim --embed`) and does all the editing, so your config,
plugins, commands and macros work as usual. The GUI attaches over Neovim's UI
protocol with per-window grids (`ext_multigrid`) and renders everything natively
in GPUI.

## Status

Early, but usable as a basic editor. Neovim's windows, floats, highlights and
cursor are drawn natively in GPUI, and so are the command line (a centered
panel), the completion menu, messages, `:messages` history and the tabline.
Box-drawing, block and Powerline characters are drawn as shapes, so borders
and statuslines join up even with `linespace`. Windows
scroll smoothly: Neovim still decides what's in view, and the GUI moves the
content by pixels. Trackpads and precise wheels move it with your fingers (it
lines up with a row when the gesture ends); wheel notches and keys like
`<C-d>` slide. With 'nowrap', sideways scrolling is smooth too, with the
number and sign columns staying put. Each trackpad gesture sticks to the axis
it starts on. An overlay scrollbar shows while scrolling. Keyboard (including dead keys and IME
composition), mouse clicks, drags and scrolling are passed to Neovim, and
closing the window runs `:confirm qall`, so unsaved changes prompt first.

- **Docks and status bar.** Like VS Code, the window has a left, right and
  bottom dock around the editor, for panels that plugins add. Show or hide
  them with `:Gpui toggle left|right|bottom` (Cmd+B, Cmd+Option+B and Cmd+J on
  macOS, or the View menu) and drag their edges to resize (double-click an edge for the default size); the layout is
  saved in `~/.local/state/neovim-gpui/layout.json`. The status bar along the
  bottom shows the mode (`-- INSERT --`), pending keys (`showcmd`), the search
  count and the ruler, which Neovim would otherwise put on its message line.
- **Buffer tabs.** Each split has its own strip of tabs, like VS Code's
  editor groups. Drag a tab to reorder it, onto another split to move it, or
  onto a split's edge to split it; middle-click or × closes, and a ● marks
  unsaved changes. See [docs/plugins.md](docs/plugins.md#buffer-tabs) for the
  Lua API and how to turn them off.
- **Quick pick.** `vim.ui.select()` and `vim.ui.input()` show as a
  filterable list or text field at the top of the window instead of on the
  command line.
- **Several windows.** `:Gpui window` (Cmd+N on macOS, Ctrl+Shift+N
  elsewhere) opens another window with its own Neovim, in the same folder.
  File > Open Folder… (Cmd+O, Ctrl+Shift+O, or `:Gpui folder [{dir}]`)
  opens one in another folder, picked with the system's folder picker.
  Drag a tab out of the window to open it in a new one, or onto another
  window to move it there, unsaved changes and undo history included.
- **Plugins in Lua.** Neovim plugins can add panels to the docks (with
  buttons, sections, and lists and trees that stay fast with 100,000 items)
  and items to the status bar through `require("neovim_gpui")`. Users drag a
  panel's tab to another dock, and status items along the bar. See
  [docs/plugins.md](docs/plugins.md), and [plugins/](plugins) for examples
  such as a file tree, a Git panel, a branch picker in the status bar, a
  terminal panel, and an agent panel for coding agents that speak the Agent
  Client Protocol, which installs agents from the ACP Registry in a click.
  Panels can also hold a real Neovim window (`gui.buffer`), which is how the
  terminal panel shows Neovim's own `:terminal`, or a log of a command's
  output with its colours (`gui.log`). `require("neovim_gpui.testing")`
  tests a plugin in `nvim --headless` without the GUI.
- **Hover docs** (`K`), signature help and diagnostic floats use a smaller
  font than the editor, on the same card as other floats. They're still
  Neovim windows, so highlighting, `K` again to jump in, scrolling, clicking
  and `q` work as usual.
- **Messages** stack in the bottom right, newest first, and time out unless
  they're a prompt. A command's output (`:ls`, `:version`) is one message, a
  repeated message shows a count, and long output says how much is cut off.
  Click a message to dismiss it, or to answer "Press Enter".
- **Tabline.** Tabs show their number, file name and a ● when modified. Click to
  switch, × or middle-click to close, + or double-click the empty space for a
  new tab.
- **Window title** follows the current file (`menu.rs — ~/project`) or
  `titlestring` when you set one. On macOS the title bar also shows the
  unsaved-changes dot and the file's proxy icon.
- The cursor turns hollow when the window loses focus, and blinks if
  `guicursor` asks for it. The mouse pointer is an I-beam over text, an arrow
  over the tabline and messages, and resize arrows over window separators; it
  hides while you type.
- Keys typed while Neovim starts up are queued, not dropped.

Key notes:

- Alt sends `<M-…>` on Linux. On macOS, Option types characters (é, ß), except on
  special keys like arrows, where it's `<M-…>`.
- Cmd sends `<D-…>`. Unless you've mapped them yourself, the usual Mac
  shortcuts work: Cmd+S save, Cmd+C/X/V copy, cut, paste (system clipboard),
  Cmd+Z / Cmd+Shift+Z undo and redo, Cmd+A select all, Cmd+W close window,
  Cmd+Q quit. On Linux, Ctrl+Shift+C/V copy and paste. See `:map <D-s>` for
  what they run, and below for turning them off.
- Zoom with Cmd+= / Cmd+- / Cmd+0 (Ctrl on Linux), or from the View menu.
- On macOS, Cmd+B, Cmd+Option+B and Cmd+J toggle the left, right and bottom
  panels. Option counts as Meta whenever Cmd or Ctrl is held, so Cmd+Option+B
  is `<D-M-b>`.
- Shortcuts work wherever the keyboard is. Cmd chords (Super on Linux, and
  Ctrl+Shift chords there) pressed in a panel, its text field or a palette run
  Neovim's mapping for the key, if it has one in the current mode; the panel's
  own keys come first. Plain Ctrl and Alt chords stay with the panel.
- On macOS, the menu bar has Save, Close, Undo/Redo, Cut/Copy/Paste, Select All
  and zoom.
- The clipboard uses Neovim's own providers (`pbcopy` on macOS, `wl-copy` or
  `xclip` on Linux).

Roadmap:

1. Scaffold, spawn Neovim, attach as a UI *(done)*
2. Render grids: text, highlights, cursor *(done)*
3. Input: keyboard, mouse, IME, clipboard *(done)*
4. Native command line, completion menu, messages and tabline (`ext_cmdline`,
   `ext_popupmenu`, `ext_messages`, `ext_tabline`) *(done)*

## Configuring from Neovim

The GUI sets `g:neovim_gpui_running` before your config runs, so you can check
for it. After startup it reads `g:neovim_gpui`, which can turn off native UI
pieces when a plugin already handles them:

```lua
vim.g.neovim_gpui = {
  ext_messages = false, -- e.g. noice.nvim draws messages itself
  ext_tabline = false,  -- e.g. bufferline.nvim or a custom 'tabline'
}
```

`ext_cmdline` and `ext_popupmenu` can be turned off the same way. Turning off
`ext_messages` brings back Neovim's own message line (`cmdheight` 1).

With buffer tabs on (the default) Neovim's tab pages have no tab bar of
their own; the status bar lists them when there are several. `tabs = false`
turns buffer tabs off and brings the tabline back:

```lua
vim.g.neovim_gpui = { tabs = false }
```

The default mappings above are only added for keys you haven't mapped. To turn
them all off:

```lua
vim.g.neovim_gpui = { default_mappings = false }
```

Hover floats (anything opened with `vim.lsp.util.open_floating_preview`) use
85% of the editor's font size, and so does the selected completion item's
documentation, which shows beside the completion menu when `'completeopt'`
contains `popup` (Neovim leaves that to the GUI when the GUI draws the
menu). To change that, or to draw them at full size:

```lua
vim.g.neovim_gpui = { hover = { font_scale = 0.75 } }
vim.g.neovim_gpui = { hover = false }
```

This is read each time a hover opens, so it can change at any time.

Mouse-hover events (`mousemoveevent`) are sent to Neovim when you set that
option, for plugins that show hovers.

The chrome around the editor (docks, tabs, status bar, popups) is set in a
proportional UI font, separate from `guifont`. It bundles Inter (OFL), so it
looks the same everywhere; you can pick another font, size or a denser layout:

```lua
vim.g.neovim_gpui = {
  ui_font = "IBM Plex Sans", -- default: the bundled Inter
  ui_font_size = 14,         -- pixels, default 13
  density = "compact",       -- shorter rows and bars; default "comfortable"
  floats = false,            -- draw floating windows as Neovim does, without cards
}
```

The app's status bar shows the mode, pending keys, search count and ruler, so
a statusline plugin repeats them. If you'd rather not see both, set
`laststatus=0` (or `3` for one global line). See [docs/design.md](docs/design.md)
for how the chrome is designed.

## Building

Requires Neovim 0.10 or newer on `PATH` (or set `NVIM_GPUI_NVIM` to its path).
When started from the Dock, Finder or a desktop launcher, the app runs Neovim in
your login shell's environment, so it finds the same `PATH` (and language
servers) as your terminal. It also looks in the usual install folders
(Homebrew, Nix, `~/.local/bin`, bob), and if Neovim still can't be found it says
where it looked.
The Rust toolchain is pinned in `rust-toolchain.toml` to match the GPUI revision.

On Linux, install GPUI's system dependencies first (Debian/Ubuntu):

```sh
sudo apt-get install clang cmake libfontconfig-dev libfreetype-dev libssl-dev \
  libvulkan-dev libwayland-dev libx11-xcb-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libzstd-dev
```

On macOS, install Xcode (GPUI compiles its Metal shaders at build time), then:

```sh
sudo xcode-select -s /Applications/Xcode.app
xcodebuild -downloadComponent MetalToolchain   # Xcode 26 and later
```

Without Xcode, build with `--features runtime-shaders` to compile the shaders
when the app starts instead; the Command Line Tools are then enough.

Then:

```sh
cargo run -- path/to/file    # arguments are passed through to nvim
cargo test --workspace       # includes tests against a real nvim --embed
```

The font comes from Neovim's `guifont` option (e.g. `set guifont=JetBrains\ Mono:h14`),
falling back to the platform's usual monospace font. `:b` and `:i` pick bold and
italic, and a font that isn't installed gets a warning instead of a silent
fallback. `linespace` is honoured too.

Nerd Font and Powerline icons work without installing anything: the app bundles
Nerd Fonts' symbols (`crates/app/assets/fonts`, MIT licensed, built by
`scripts/build-icon-font.py`). If your `guifont` chain includes a patched Nerd
Font, its icons are used instead. The UI font is a subset of Inter 4.1
(`scripts/build-ui-font.py`, OFL licensed, renamed so it can't clash with an
installed Inter). The chrome's icons are
[Lucide](https://lucide.dev) SVGs (`crates/app/assets/icons`, ISC licensed,
bundled by `scripts/build-icons.py`). With `RUST_LOG=debug`, the log shows which font drew each icon.

Set `RUST_LOG=debug` to see RPC traffic, and `RUST_LOG=trace` for unhandled UI events.

## Layout

- `crates/nvim-ui`: runtime-agnostic msgpack-RPC client, process spawning, typed
  decoding of `redraw` events, and `UiState`, which folds those events into grids,
  highlights, window placements, cursor state and the command line, menu,
  messages and tabline. `scroll.rs` tracks viewport scrolls for smooth
  scrolling. No GPUI dependency, so it's
  testable on its own.
- `crates/app`: the GPUI application. `renderer.rs` turns `UiState` into painted
  backgrounds and shaped text, with `renderer/chrome.rs` drawing the command
  line, menu, messages and tabline; `editor.rs` owns Neovim and the view.
