# Notes for agents

neovim-gpui is a Neovim GUI written in Rust with GPUI (Zed's UI framework).
Neovim runs embedded and does all the editing; the app draws its grids and
replaces the command line, completion menu, messages and tabline with native
UI, and adds docks, buffer tabs and a status bar that Lua plugins extend.
See [README.md](README.md) for the layout of the crates.

## Design

**Read [docs/design.md](docs/design.md) before you change anything that
draws chrome** (docks, tabs, the status bar, palettes, menus, messages,
plugin widgets, the Lua element API). Follow it:

- Take colours from the `Chrome` tokens in `crates/app/src/theme.rs` (or the
  `gui.*` tokens in Lua), sizes from `UiMetrics`, and radii and spacing from
  the constants there. Don't add literal colours, and never use a highlight
  group's foreground without its own background.
- UI font for labels and prose, the editor's font only for code and typed
  text.
- The keyboard's location must stay visible.
- Screenshot changes in tokyonight, tokyonight-day and Neovim's default
  scheme before calling them done (the checklist at the end of the guide).

If a change needs something the guide doesn't cover, extend the guide in the
same change.

## Plugins

The Lua API is documented in [docs/plugins.md](docs/plugins.md) and the pages
under [docs/api/](docs/api); the example plugins in `lua/gpui/` (tests in `plugins/test/`) use it. Keep
the two in step when you change the API. The screenshots in the docs come
from the Lua in `scripts/doc-screenshots/shots`: when an element's look or
props change, update its shot and the code beside the image, and retake it
with `scripts/doc-screenshots/run.sh <shot>`.

## Building and testing

```sh
cargo build
cargo test --workspace   # includes tests against a real nvim --embed
cargo clippy --workspace --all-targets
cargo fmt
```

The bundled fonts are generated: `scripts/build-icon-font.py` (Nerd Font
symbols) and `scripts/build-ui-font.py` (the Inter UI font), and so are the
Lucide icons (`scripts/build-icons.py`) and the app icon
(`scripts/build-app-icon.py`, which renders it in 3D; change the design
there, not in the PNGs).
