# neovim-gpui

<img src="packaging/linux/icons/hicolor/128x128/apps/neovim-gpui.png" alt="" width="96" align="right">

A Neovim GUI built on [GPUI](https://gpui.rs), Zed's GPU-accelerated UI
framework.

Neovim runs embedded (`nvim --embed`) and does all the editing, so your
config, plugins, commands and macros work as usual. The GUI draws Neovim's
windows natively, replaces the command line, completion menu, messages and
tabline with native UI, and adds what a terminal can't: docks for panels,
buffer tabs, a status bar, and several windows. Plugins extend all of it
from Lua.

![neovim-gpui with the file tree, two splits with buffer tabs, and a terminal panel](docs/images/hero.png)

![The command line with completion and the outline panel, in tokyonight-day](docs/images/cmdline.png)

## Features

- **Your Neovim.** Your `init.lua`, plugins, keymaps and colorscheme, drawn
  with smooth scrolling (trackpads move by the pixel), proper box-drawing
  and Powerline glyphs, and Nerd Font icons without installing a font.
- **Native UI** for the command line (a palette at the top of the window),
  completion menu, messages (stacked in the bottom right), hover docs, and
  `vim.ui.select()` / `vim.ui.input()` (a filterable quick pick).
- **Docks.** A left, right and bottom dock for panels, like VS Code's,
  laid out from your config, which reloads as you save it. Drag the edges
  to resize.
- **Buffer tabs** for each split. Drag a tab to reorder it, onto another
  split to move it, or onto a split's edge to split it.
- **Several windows**, each with its own Neovim. Drag a tab to another
  window to move the buffer, unsaved changes and undo history included.
- **Status bar and title bar** for the mode, pending keys, search count,
  ruler, tab pages and items from plugins, wherever you put them.
- **Lua API** for panels and status items: buttons, lists and trees that
  stay fast with 100,000 items, Markdown, logs with ANSI colours, terminals
  and other Neovim windows inside a panel. See [Writing plugins](docs/plugins.md).

## Installing

There are no releases yet, so build it from source. You need Neovim 0.12 or
newer on `PATH` (or in `NVIM_GPUI_NVIM`), and Rust (the toolchain is pinned
in `rust-toolchain.toml`). Distributions with older Neovim packages (Debian,
Ubuntu) can use the release tarball from
[Neovim's releases](https://github.com/neovim/neovim/releases).

On Linux, install GPUI's system dependencies first (Debian/Ubuntu):

```sh
sudo apt-get install clang cmake libfontconfig-dev libfreetype-dev libssl-dev \
  libvulkan-dev libwayland-dev libx11-xcb-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libzstd-dev
```

On macOS, install Xcode (GPUI compiles its Metal shaders at build time):

```sh
sudo xcode-select -s /Applications/Xcode.app
xcodebuild -downloadComponent MetalToolchain   # Xcode 26 and later
```

Without Xcode, build with `--features runtime-shaders` and the Command Line
Tools are enough.

Then:

```sh
cargo build --release
./target/release/neovim-gpui path/to/file   # arguments are passed to nvim
```

To get it in your launcher with its icon:

- **Linux**: `scripts/install-linux.sh` installs the binary, a desktop entry
  and the icons under `~/.local` (set `PREFIX` for elsewhere).
- **macOS**: `scripts/bundle-macos.sh` builds `target/release/Neovim GPUI.app`;
  drag it to Applications. Launched from Finder, it finds `nvim` through your
  login shell's `PATH`.

## Using it

It's Neovim: everything you know works. On top of that:

| | macOS | Linux |
| --- | --- | --- |
| Toggle the left, right, bottom dock | Cmd+B, Cmd+Option+B, Cmd+J | `:Gpui toggle left\|right\|bottom` |
| New window | Cmd+N | Ctrl+Shift+N |
| Open a folder in a new window | Cmd+O | Ctrl+Shift+O |
| Copy, paste | Cmd+C, Cmd+V | Ctrl+Shift+C, Ctrl+Shift+V |
| Zoom | Cmd+= / Cmd+- / Cmd+0 | Ctrl+= / Ctrl+- / Ctrl+0 |

On macOS the usual shortcuts (Cmd+S, Cmd+Z, Cmd+W, ...) work unless you've
mapped those keys yourself. Set the font with `'guifont'`:

```lua
vim.o.guifont = "JetBrains Mono:h14"
```

The app sets `vim.g.neovim_gpui_running`, and reads `vim.g.neovim_gpui` for
its options, such as turning off native messages for noice.nvim:

```lua
if vim.g.neovim_gpui_running then
  vim.g.neovim_gpui = { ext_messages = false, density = "compact" }
end
```

[Configuration](docs/configuration.md) lists every option, key and command.

### Laying out the window

Nothing goes in the docks or bars until you say where. Name a Lua module
for your layout in `init.lua`:

```lua
if vim.g.neovim_gpui_running then
  require("neovim_gpui").layout("me.layout")
end
```

and start `lua/me/layout.lua` from this. It places the example plugins
below and the built-in items; the ids of plugins you haven't set up
take no room:

```lua
return {
  left = { "file-tree", "git-explorer", "search" },
  right = { "outline", "agent" },
  bottom = { "terminal", "problems" },
  status = {
    left = { "mode", "branch-picker", "problems" },
    right = { "progress", "lsp-status", "showcmd", "search", "ruler" },
  },
  titlebar = {
    left = { "project", "tabpages" },
    center = { "title" },
    right = { "docks" },
  },
}
```

Save it and the window changes; there's no restart. See
[Laying out the window](docs/layout.md) for the rest.

## Plugins

Panels are ordinary Neovim plugins written against the Lua API. This
repository has examples you can use as they are: a file tree, a Git panel,
a terminal panel, an agent panel for coding agents that speak the Agent
Client Protocol, outline, problems, search, tests, tasks, a debugger, and
more. Install the repository and set up the ones you want:

```lua
vim.pack.add({ "https://github.com/danielpower/neovim-gpui" })
if vim.g.neovim_gpui_running then
  require("gpui.file_tree").setup()
  require("gpui.terminal").setup()
end
```

[plugins/README.md](plugins/README.md) lists them all with their options.

A panel is a few lines of Lua:

```lua
local gui = require("neovim_gpui")
gui.widget({
  id = "example.hello",
  title = "Hello",
  icon = "info",
  render = function()
    return gui.col({ pad = 12, gap = 8,
      gui.text("Hello from Lua"),
      gui.button({ label = "Say hi", on_click = function() vim.notify("hi") end }),
    })
  end,
})
```

## Documentation

- [Configuration](docs/configuration.md): options, fonts, keys, commands
- [Writing plugins](docs/plugins.md): the Lua API, with screenshots of each element
- [Example plugins](plugins/README.md)
- [Design](docs/design.md): the visual rules for the app's chrome

## Development

```sh
cargo test --workspace   # includes tests against a real nvim --embed
cargo clippy --workspace --all-targets
cargo fmt
```

- `crates/nvim-ui`: the msgpack-RPC client and `UiState`, which folds
  Neovim's `redraw` events into grids, highlights, windows and the native
  UI's state. No GPUI dependency. Also holds the Lua runtime
  (`runtime/lua/neovim_gpui`).
- `crates/gui-model`: the state behind the docks, status bar and widgets
  (layout, list and tree models, the widget protocol, log parsing), free of
  GPUI so it can be tested on its own.
- `crates/app`: the GPUI application: the renderer, docks, tabs, status bar
  and native UI.

The app icon is rendered by `scripts/build-app-icon.py`, which models the
folded N in 3D and writes the macOS, Linux and window icons. The folded N is
a nod to the [Neovim logo](https://neovim.io) by Jason Long (CC BY 3.0), with
Rust's colour on the back of the sheet.

`RUST_LOG=debug` logs RPC traffic. [AGENTS.md](AGENTS.md) has notes for
contributors, and `scripts/doc-screenshots` retakes the screenshots in the
docs.
