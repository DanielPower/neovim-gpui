# Example plugins

Plugins for neovim-gpui, written against its Lua API
([docs/plugins.md](../docs/plugins.md)). Each is a normal Neovim plugin
directory; in other Neovim frontends they do nothing.

- **branch-picker**: the current Git branch in the status bar, with how far
  it is ahead of or behind its upstream. Click it to switch branches or make a
  new one.

Install one with your plugin manager by path, e.g. with lazy.nvim:

```lua
{ dir = "/path/to/neovim-gpui/plugins/branch-picker", opts = {} }
```

or add it to `runtimepath` yourself. Each sets itself up with defaults; to
pass options without a plugin manager, set `vim.g.branch_picker = { ... }`
before it loads, or call `require("branch_picker").setup({ ... })`.
