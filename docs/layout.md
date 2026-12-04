# Laying out the window

You decide what goes around the editor: which panels sit in the left, right
and bottom docks, and which items sit in the status bar and the title bar.
Nothing shows that your layout doesn't list, except what Neovim prints on
its message line ([below](#built-in-items)). With no layout you get Neovim
in a window with a small default: buffer tabs, and Neovim's tab pages
(`tabpages`) at the left of the title bar when there are two or more. Your
own layout replaces the default entirely, so list `tabpages` in it if you
want them; `:checkhealth neovim_gpui` says so when buffer tabs are on and it
doesn't, with a warning once there are two tab pages.

Put the layout in a Lua module of its own, and name it from your config:

```lua
-- init.lua
if vim.g.neovim_gpui_running then
  require("neovim_gpui").layout("me.layout")   -- lua/me/layout.lua
end
```

```lua
-- lua/me/layout.lua
return {
  left = { "file-tree", "git-explorer" },
  right = { "agent" },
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

Save the module and the window changes straight away, without restarting
Neovim. Panels keep their state as they move.

## What goes where

| Key | |
| --- | --- |
| `left`, `right`, `bottom` | the docks' panels, in tab order |
| `status.left`, `.center`, `.right` | items in the status bar along the bottom, left to right |
| `titlebar.left`, `.center`, `.right` | items in the title bar along the top, left to right |

An entry is an id, or the widget or status item itself (what
`gui.widget{}` and `gui.status_item{}` return). A listed id whose plugin
hasn't loaded takes no room. `nil` and `false` entries are skipped, so a plugin
that isn't on every machine can be listed as
`require("neovim_gpui").try("gpui.tests") and "tests"` (`try` gives
`nil` when the module isn't installed). A panel can be in two docks; a
Neovim window it holds (a terminal, say) shows in the first of them that's
open.

A dock with nothing in it is left out of the app: it has no toggle button
or menu item, and its shortcut does nothing. The status bar goes when no
zone of it lists anything. The title bar always shows, since it holds the
window's controls.

A plugin that tries to show a panel you haven't listed (say, the problems
panel when there's an error) gets a one-time notice telling you to add it.

## Built-in items

| Id | |
| --- | --- |
| `mode` | the mode, as a coloured pill, and "recording @q"; while a panel has the keyboard, the panel's mode (Normal or Insert) |
| `showcmd` | keys typed so far of a command (`'showcmd'`) |
| `search` | the search count, `[3/12]` |
| `ruler` | the cursor's line and column (`'ruler'`) |
| `progress` | progress messages and language servers' work, with a spinner |
| `project` | the folder Neovim is in; click to move this window to a recent folder, or open another |
| `title` | the window's title, as the system's title bar would show it |
| `tabpages` | Neovim's tab pages, when there are two or more |
| `docks` | buttons that show and hide the docks that have panels |

`mode`, `showcmd` and `search` are what Neovim prints on its message line.
When your layout leaves one of them out (with no layout, all three), it
shows where Neovim would show it, at the bottom left in Neovim's own words
("-- INSERT --" as a pill, "recording @q", `2d`, `/include  [2/89]`). With
'cmdheight' 1 or more it's in Neovim's message row, which is otherwise
empty. With 'cmdheight' 0 (the default in the app) there's no such row, so
it's a small strip one row tall floating in the last row above the bottom
statusline, never over it. While the line you're editing is on that row
(any of its rows, when it wraps), or a floating window is under the strip,
it moves to the bottom right of a row above, so it never hides the cursor,
the line you're editing or a float. Nothing shows there in Normal mode with no
keys pending. Neovim's options still decide what's said: `noshowmode`
hides the mode (but not "recording @q", as in a terminal), `noshowcmd`
the pending keys, and `shortmess+=S` the search count. List the item to
have it in a bar instead; then it shows only there. While a panel has the
keyboard, the mode there is the panel's (Normal or Insert), as the `mode`
item shows it.

The bundled plugins' panels and items are named after the plugin
(`problems`, `tests`); see [plugins/README.md](../plugins/README.md).
A bar id that's a near miss of a known item (`Mode`, `branch_picker`)
warns with the one you probably meant, and `:checkhealth neovim_gpui`
lists the bar ids no plugin has made.

## When it changes

The module is watched: saving it (or a module of your own it `require`s
from your config folder) loads it again. Your own modules are loaded afresh
too, so a widget you're writing picks up your edits; don't create autocmds
or timers when such a module loads, or each save adds another.
Installed plugins aren't reloaded; `require` keeps giving the same ones.

A mistake keeps the last layout that worked and shows a notice with what
went wrong, and an Open button to the line. `:checkhealth neovim_gpui`
reports it too, until a layout applies. Fix it and save again.

`:Gpui layout` opens the module in use. `:Gpui layout {module}` (or
`layout("other.module")`) switches to another, which makes a layout
switcher a keymap away:

```lua
vim.keymap.set("n", "<leader>lz", function()
  local gui = require("neovim_gpui")
  gui.layout(gui.layout_module() == "me.layout" and "me.zen" or "me.layout")
end)
```

Each layout module remembers its own dock sizes, which docks are open and
their selected tabs, in `~/.local/state/neovim-gpui/layout.json`.

`layout()` also takes a table, for a layout you'd rather keep in
`init.lua`. A table isn't watched; `:source` the file to apply a change.
A module given while Neovim is starting loads once your plugins have set
themselves up, so it can `require` them.

Per-project layouts are up to you: the module is Lua, so it can look at
`vim.fn.getcwd()` or read a file from the project and return a different
table.
