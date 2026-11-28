# neovim-gpui

A Neovim GUI built on [GPUI](https://gpui.rs), Zed's GPU-accelerated UI framework.

Neovim runs embedded (`nvim --embed`) and does all the editing, so your config,
plugins, commands and macros work as usual. The GUI attaches over Neovim's UI
protocol with per-window grids (`ext_multigrid`) and renders everything natively
in GPUI.

## Status

Early, but usable as a basic editor. Neovim's windows, floats, highlights and
cursor are drawn natively in GPUI, and so are the command line (a centered
panel), the completion menu, messages (stacked in the bottom right, timing out
unless they're a prompt), `:messages` history and the tabline. Windows
scroll smoothly: Neovim still decides what's in view, and the GUI moves the
content by pixels. Trackpads and precise wheels move it with your fingers (it
lines up with a row when the gesture ends); wheel notches and keys like
`<C-d>` slide. An overlay scrollbar shows while scrolling. Keyboard (including dead keys and IME
composition), mouse clicks, drags and scrolling are passed to Neovim, and
closing the window runs `:confirm qall`, so unsaved changes prompt first.

Key notes:

- Alt sends `<M-…>` on Linux. On macOS, Option types characters (é, ß), except on
  special keys like arrows, where it's `<M-…>`.
- Cmd sends `<D-…>`, so `<D-s>`, `<D-v>` and friends are yours to map.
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

## Building

Requires Neovim 0.10 or newer on `PATH` (or set `NVIM_GPUI_NVIM` to its path).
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
falling back to the platform's usual monospace font. `linespace` is honoured too.

Nerd Font and Powerline icons work without installing anything: the app bundles
Nerd Fonts' symbols (`crates/app/assets/fonts`, MIT licensed, built by
`scripts/build-icon-font.py`). If your `guifont` chain includes a patched Nerd
Font, its icons are used instead. With `RUST_LOG=debug`, the log shows which font drew each icon.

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
