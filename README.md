# neovim-gpui

A Neovim GUI built on [GPUI](https://gpui.rs), Zed's GPU-accelerated UI framework.

Neovim runs embedded (`nvim --embed`) and does all the editing, so your config,
plugins, commands and macros work as usual. The GUI attaches over Neovim's UI
protocol with per-window grids (`ext_multigrid`) and renders everything natively
in GPUI.

## Status

Early. The app starts Neovim and draws its windows, floats, highlights and
cursor natively in GPUI, and keeps Neovim's grid in step with the window size.
It doesn't take keyboard or mouse input yet, so for now you can only look.

Roadmap:

1. Scaffold, spawn Neovim, attach as a UI *(done)*
2. Render grids: text, highlights, cursor *(done)*
3. Input: keyboard, mouse, IME, clipboard
4. Native command line, completion menu, messages and tabline (`ext_cmdline`,
   `ext_popupmenu`, `ext_messages`, `ext_tabline`)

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
Font, its icons are used instead. The log shows which font drew each icon.

Set `RUST_LOG=debug` to see RPC traffic, and `RUST_LOG=trace` for unhandled UI events.

## Layout

- `crates/nvim-ui`: runtime-agnostic msgpack-RPC client, process spawning, typed
  decoding of `redraw` events, and `UiState`, which folds those events into grids,
  highlights, window placements and cursor state. No GPUI dependency, so it's
  testable on its own.
- `crates/app`: the GPUI application. `renderer.rs` turns `UiState` into painted
  backgrounds and shaped text; `editor.rs` owns Neovim and the view.
