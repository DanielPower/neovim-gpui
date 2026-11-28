# neovim-gpui

A Neovim GUI built on [GPUI](https://gpui.rs), Zed's GPU-accelerated UI framework.

Neovim runs embedded (`nvim --embed`) and does all the editing, so your config,
plugins, commands and macros work as usual. The GUI attaches over Neovim's UI
protocol with per-window grids (`ext_multigrid`) and renders everything natively
in GPUI.

## Status

Early. The app starts Neovim, attaches as a UI and tracks the grids and windows
Neovim reports. Drawing text and the cursor, and forwarding input, are next.

Roadmap:

1. Scaffold, spawn Neovim, attach as a UI *(done)*
2. Render grids: text, highlights, cursor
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

On macOS, the Xcode Command Line Tools are enough (`xcode-select --install`).
GPUI's Metal shaders are compiled when the app starts (the default
`runtime-shaders` feature). To precompile them instead, as a release build
should, you need full Xcode and its Metal toolchain:

```sh
sudo xcode-select -s /Applications/Xcode.app
xcodebuild -downloadComponent MetalToolchain   # Xcode 26 and later
cargo build --release --no-default-features
```

Then:

```sh
cargo run -- path/to/file    # arguments are passed through to nvim
cargo test --workspace       # includes tests against a real nvim --embed
```

Set `RUST_LOG=debug` to see unhandled UI events and RPC traffic.

## Layout

- `crates/nvim-ui`: runtime-agnostic msgpack-RPC client, process spawning, and
  typed decoding of `redraw` events. No GPUI dependency, so it's testable on its own.
- `crates/app`: the GPUI application.
