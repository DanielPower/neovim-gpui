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
under [docs/api/](docs/api); the bundled plugins in `lua/gpui/` (tests in `plugins/test/`) use it. Keep
the two in step when you change the API. The screenshots in the docs come
from the Lua in `scripts/doc-screenshots/shots`: when an element's look or
props change, update its shot and the code beside the image, and retake it
with `scripts/doc-screenshots/run.sh <shot>`. The same goes for the
bundled plugins' screenshots in `plugins/README.md` (`plugin-*` shots).

`doc/neovim-gpui.txt` (`:help neovim-gpui`) is a short version of the
docs: keep its options, commands and keys in step with
`docs/configuration.md`, and the options the startup warning and
`:checkhealth neovim_gpui` check (`OPTIONS` in
`crates/nvim-ui/runtime/lua/neovim_gpui/options.lua`) too. A bundled
plugin's `setup()` checks its options against its defaults table
(`gui.check_opts`): an option with no default goes in its `extra` table.

`doc/neovim-gpui-plugins.txt` (`:help neovim-gpui-plugins.txt`) has each
bundled panel's command, subcommands, keys and `setup()` options: keep it in
step with the plugin's code and `plugins/README.md`. A test fails when a
bundled plugin's command has no `*:Name*` tag there.

## Building and testing

```sh
cargo build
cargo test --workspace   # includes tests against a real nvim --embed
cargo clippy --workspace --all-targets
cargo fmt
```

Build and test with the worktree's default `target/` directory. Never set
`CARGO_TARGET_DIR` or `--target-dir` to a scratchpad or anywhere under
`/tmp`: /tmp is RAM-backed on some machines, and Rust build output fills it.

Before merging a pull request, if `main` has moved since its last CI run,
update the branch from `main` and wait for CI to pass again: two PRs that
are each green can still break `main` together.

The bundled fonts are generated: `scripts/build-icon-font.py` (Nerd Font
symbols) and `scripts/build-ui-font.py` (the Inter UI font), and so are the
Lucide icons (`scripts/build-icons.py`) and the app icon
(`scripts/build-app-icon.py`, which renders it in 3D; change the design
there, not in the PNGs).

## Releasing

Releases are cut once a day, at 09:30 UTC (06:00 Newfoundland standard time,
07:00 in summer), when `main` has changed since the last `v*` tag: the Bump
version workflow raises the minor version in `crates/app/Cargo.toml`,
commits it to `main` (so pull before your next push), tags it and runs the
Release workflow, which builds every platform, starts each build against a
real Neovim, and publishes a GitHub release with checksums.

CI runs on Linux only for pull requests and pushes to `main`. The Release
workflow is the macOS check: besides the build it runs clippy and the tests
on macOS, in a job publishing doesn't wait for, so a failure there shows in
that day's Release run without holding the release back. To check a branch
on macOS, run CI by hand (Actions > CI > Run workflow). Days with no new
commits (the workflow's own version bumps don't count) make no release. To
release straight away, or for a patch, major or exact version, run Bump
version by hand (Actions > Bump version > Run workflow). Pushing a `v*` tag
yourself releases without a bump; running Release by hand only builds the
files.
