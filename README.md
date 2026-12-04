# neovim-gpui

<img src="packaging/linux/icons/hicolor/128x128/apps/neovim-gpui.png" alt="" width="96" align="right">

A Neovim GUI built on [GPUI](https://gpui.rs), Zed's GPU-accelerated UI
framework.

Neovim runs embedded and does all the editing, so your config, plugins
and macros work as usual. The GUI draws Neovim natively, replaces its
command line, completion menu and messages with native UI, and adds docks,
buffer tabs, a status bar and panels that plugins build from Lua.

![neovim-gpui with the file tree, two splits with buffer tabs, and a terminal panel](docs/images/hero.png)

![The command line with completion and the outline panel, in tokyonight-day](docs/images/cmdline.png)

## Features

- **Your Neovim.** Your `init.lua`, plugins, keymaps and colorscheme, drawn
  with smooth scrolling (by the pixel on a trackpad, and sideways with
  `nowrap`), proper box-drawing
  and Powerline glyphs, and Nerd Font icons without installing a font.
- **Native UI** for the command line (a palette at the top of the window),
  completion menu, messages (stacked in the bottom right), hover docs, and
  `vim.ui.select()` / `vim.ui.input()` (a filterable quick pick).
- **Docks.** A left, right and bottom dock for panels, like VS Code's,
  laid out from your config, which reloads as you save it. Drag the edges
  to resize. Panels have Vim's Normal and Insert modes.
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

You need Neovim 0.12 or newer on `PATH` (or in `NVIM_GPUI_NVIM`); the app
doesn't bundle it. Distributions with older Neovim packages (Debian,
Ubuntu) can use the release tarball from
[Neovim's releases](https://github.com/neovim/neovim/releases).

Builds for Linux (x86_64 and arm64), macOS (Apple silicon and Intel) and
Windows (x86_64) are on the [releases page](https://github.com/DanielPower/neovim-gpui/releases):

- **Linux**: unpack the `.tar.gz` and run `neovim-gpui`, or
  `scripts/install-linux.sh` in it to install the binary, a desktop entry
  and the icons under `~/.local`.
- **macOS**: open the `.dmg` and drag Neovim GPUI to Applications. The app
  isn't notarized yet, so macOS refuses to open it the first time: allow it
  under System Settings > Privacy & Security, or run
  `xattr -d com.apple.quarantine "/Applications/Neovim GPUI.app"`.
- **Windows**: unpack the `.zip` and run `neovim-gpui.exe`. It isn't signed
  yet, so SmartScreen asks before the first run (More info > Run anyway).
  It finds `nvim` from the Neovim installer, winget, Scoop or Chocolatey.

<details>
<summary><b>Building from source</b></summary>

You need Rust (the toolchain is pinned in `rust-toolchain.toml`).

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

On Windows, install the Visual Studio Build Tools with the "Desktop
development with C++" workload (for the MSVC linker and the Windows SDK).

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
  login shell's `PATH`. `--universal` builds it for Apple silicon and Intel.

</details>

## Using it

It's Neovim: your config, keymaps and plugins work as they do in a
terminal, and you don't need any config for the app. Without one you get
smooth scrolling, floating windows on cards and the native command line,
completion menu and messages. Docks, the status bar and the bundled plugins
are opt-in (below). If noice.nvim or another plugin draws your command line, see
[noice.nvim](docs/configuration.md#noicenvim-and-other-command-line-plugins).

On top of Neovim's keys:

| | macOS | Linux and Windows |
| --- | --- | --- |
| Toggle the left, right, bottom dock | Cmd+B, Cmd+Option+B, Cmd+J | Ctrl+Shift+B, Ctrl+Shift+Alt+B, Ctrl+Shift+J |
| Move into a dock and back (Normal or Visual mode) | Ctrl+W h/j/l, then Ctrl+W h/k/l or Esc | the same |
| Leave a panel's text field, then the panel | Esc, then Esc again | the same |
| See the keys a panel takes | ? in the panel (Normal mode) | the same |
| Run a command from a panel, then come back to it | : in the panel (Normal mode) | the same |
| New window | Cmd+N | Ctrl+Shift+N |
| Open a folder in a new window | Cmd+O | Ctrl+Shift+O |
| Copy, paste | Cmd+C, Cmd+V | Ctrl+Shift+C, Ctrl+Shift+V |
| Zoom | Cmd+= / Cmd+- / Cmd+0 | Ctrl+= / Ctrl+- / Ctrl+0 |

On macOS the usual Cmd shortcuts (save, undo, close) work too, unless
you've mapped those keys yourself.

### Setting it up

The app sets `vim.g.neovim_gpui_running` before your `init.lua` runs. Use
it to set the font and options, turn on the [bundled
plugins](plugins/README.md) you want, and name your layout:

```lua
if vim.g.neovim_gpui_running then
  vim.o.guifont = "JetBrains Mono:h14"
  vim.o.laststatus = 0
  vim.g.neovim_gpui = { density = "compact" }   -- see docs/configuration.md

  require("gpui.file_tree").setup()
  require("gpui.git_explorer").setup()
  require("gpui.terminal").setup()
  require("gpui.problems").setup()
  require("gpui.branch_picker").setup()

  require("neovim_gpui").layout("me.layout")    -- lua/me/layout.lua
end
```

`laststatus = 0` hides Neovim's statusline, which would repeat the mode
and ruler the app's status bar already shows (see
[Statuslines](docs/configuration.md#statuslines)).

The layout says what goes in the docks, the status bar and the title bar.
Nothing shows that it doesn't list:

```lua
-- lua/me/layout.lua
return {
  left = { "file-tree", "git-explorer" },
  bottom = { "terminal", "problems" },
  status = {
    left = { "mode", "branch-picker", "problems" },
    right = { "progress", "showcmd", "search", "ruler" },
  },
  titlebar = {
    left = { "project", "tabpages" },
    center = { "title" },
    right = { "docks" },
  },
}
```

Save it and the window changes, without a restart. The bundled plugins
are a file tree, Git panel, terminals, an agent panel for coding agents
(ACP), outline, problems, project search, tests, tasks, a debugger and
more; [plugins/README.md](plugins/README.md) lists them.

### Writing your own

A panel is a few lines of Lua: see [Writing plugins](docs/plugins.md).

## Documentation

- [Configuration](docs/configuration.md): options, fonts, keys, commands
- [Laying out the window](docs/layout.md): docks, bars and built-in items
- [Bundled plugins](plugins/README.md): what each does, its keys and commands
- [Writing plugins](docs/plugins.md): the Lua API, with a screenshot of each element
- [Design](docs/design.md): the visual rules for the app's chrome

Inside the app, `:help neovim-gpui` has the essentials and
`:checkhealth neovim_gpui` checks your setup.

## Development

```sh
cargo test --workspace   # includes tests against a real nvim --embed
cargo clippy --workspace --all-targets
cargo fmt
```

- `crates/nvim-ui`: the msgpack-RPC client and `UiState`, which folds
  Neovim's `redraw` events into grids, windows and the native UI's state,
  plus the Lua runtime (`runtime/lua/neovim_gpui`). No GPUI dependency.
- `crates/gui-model`: the state behind docks, status bar and widgets
  (layout, list and tree models, the widget protocol), free of GPUI.
- `crates/app`: the GPUI application.
- `lua/gpui`: the bundled plugins, with their tests in `plugins/test`.

`RUST_LOG=debug` logs RPC traffic. [AGENTS.md](AGENTS.md) has notes for
contributors, including how releases are cut.

The folded N of the icon (rendered by `scripts/build-app-icon.py`) is a nod
to the [Neovim logo](https://neovim.io) by Jason Long (CC BY 3.0), with
Rust's colour on the back of the sheet.

## License

MIT, see [LICENSE](LICENSE). The bundled fonts and icons keep their own
licences: Inter (SIL OFL 1.1), Nerd Fonts' symbols (MIT) and Lucide (ISC),
in `crates/app/assets`.
