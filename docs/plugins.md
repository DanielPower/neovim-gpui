# Writing plugins for neovim-gpui

Plugins are ordinary Neovim plugins written in Lua. Inside neovim-gpui,
`require("neovim_gpui")` gives them panels in the docks around the editor and
items in the status bar. Elsewhere the module doesn't exist, so check first:

```lua
if not vim.g.neovim_gpui_running then return end
local gui = require("neovim_gpui")
```

`vim.g.neovim_gpui_running` is set (and the module is available) before your
`init.lua` runs, so a plugin's `plugin/*.lua` file can use it directly.

The example plugins in [`plugins/`](../plugins) show the API in use.

## Widgets

A widget is a panel in the left, right or bottom dock. Its `location` is only
where it starts: users drag tabs between docks, and their choice is saved.

```lua
local clicks = 0
local w
w = gui.widget({
  id = "my-plugin.counter",  -- stable: the saved layout refers to it
  title = "Counter",
  icon = "info",              -- the dock tab (title in its tooltip): a bundled Lucide icon, or any Nerd Font glyph
  location = "right",         -- "left" (default), "right" or "bottom"
  keys = { r = function() clicks = 0; w:render() end },  -- while focused
  on_show = function() end,   -- the tab became visible
  on_hide = function() end,   -- skip expensive updates while hidden
  render = function()
    return gui.col({ gap = 4, pad = 8,
      gui.text({ { "Clicks: ", "gui.muted" }, { tostring(clicks) } }),
      gui.button({ label = "Click me", on_click = function()
        clicks = clicks + 1
        w:render()
      end }),
    })
  end,
})
```

A widget has `:render()` (call its render function again), `:set(tree)` (show
an element tree), `:update{ title, icon }`, `:show()`, `:focus()`, `:hide()`
(close its dock if it's the tab showing there), `:remove()` and a `visible`
field.

Changes are sent to the window once per event-loop turn, so building a tree
and updating models in the same function costs one message.

## Elements

Containers take their children in the list part of the table. A `nil` or
`false` child is skipped, so `gui.col{ busy and gui.spinner(), list }` works.

| Element | Props |
| --- | --- |
| `gui.col{...}`, `gui.row{...}` | `surface` (`"raised"`: a card, `"outline"`: a bordered box, `"sunken"`: a well for output or code), `gap`, `pad`, `align` (`"center"` or `"end"`; by default a column stretches its children across and a row centres them), `justify` (rows, also `"between"`), `grow` (fill the space left), `scroll` (columns), `follow` (with `scroll`: stay at the bottom as content is added, unless the user scrolled up) |
| `gui.text(text, hl, opts)` | `text` is a string or chunks `{ { "M ", "gui.changed" }, { "main.rs" } }`; opts `wrap = false` truncates instead of wrapping, `mono = true` sets it in the editor's font (paths, code, hashes), `size = "small"` for secondary text, `grow` |
| `gui.icon(icon, hl)` | an icon in a highlight group's colour. Put icons here or in an `icon` prop rather than inside text, so they're drawn right on every platform |
| `gui.button{...}` | `label`, `icon`, `tooltip`, `on_click`, `disabled`, `hl` (`"gui.primary"` for the one main action) |
| `gui.section{...}` | a collapsible header like VS Code's side bar views: `title`, `collapsed`, `actions` (buttons in the header), `on_toggle(collapsed)`, `grow`, `id` (keeps it collapsed or open when the title changes) |
| `gui.badge{...}` | `text`, `hl`: a small label such as a count |
| `gui.spacer()`, `gui.divider()`, `gui.spinner()` | |
| `gui.list{...}`, `gui.tree{...}` | see below |
| `gui.markdown{...}` | `model` (a `gui.text_model()`), `grow`: headings, emphasis, code, lists, quotes and links |
| `gui.tab_view{...}` | tabs over its children: `items` (`{ key, label, icon, icon_hl, tooltip }`), `active` (a key), `on_select(args)` and `on_close(args)` (`args.key`), `actions` (buttons beside the tabs). The tabs go down the right side when the element is at least `min_width` pixels wide (560 by default) and along the top when it's narrower; `vertical = true` or `false` fixes it |
| `gui.buffer{...}` | a Neovim window, see below |
| `gui.input{...}` | a text field: `key` (keeps what's typed across re-renders), `value` (a new value replaces it), `placeholder`, `multiline` (wraps; Enter submits, Shift+Enter adds a line), `on_change(text)`, `on_submit(text)` (the field then clears), `autofocus` (takes the keyboard when the dock gets focus; Escape goes back to the editor), `grow` |

Wherever an element takes an `icon`, give it the name of one of the bundled
[Lucide](https://lucide.dev) icons (`"folder"`, `"git-branch"`, `"refresh-cw"`;
the list is in [`scripts/build-icons.py`](../scripts/build-icons.py)) to match
the app's own icons, or a Nerd Font glyph (`"\u{e7a8}"`) for anything else,
such as file type icons. Nerd Font glyphs work without a font install.

Colours come from highlight groups, so widgets follow the colorscheme. For
UI meaning rather than syntax, use the design tokens below instead of groups
like `Comment` or `DiffAdd`: they're derived from the colorscheme with a
contrast check, so they stay readable on the panel's background in every
theme.

| Token | For |
| --- | --- |
| `gui.fg` | normal panel text |
| `gui.muted` | hints, secondary text, empty states |
| `gui.accent` | the focused or current thing, links |
| `gui.ok`, `gui.warn`, `gui.error`, `gui.info` | status: done, needs attention, failed, neutral notes |
| `gui.added`, `gui.changed`, `gui.removed` | version control |
| `gui.primary` | buttons only: the filled accent button |

See [design.md](design.md) for when to use which.

A text model holds Markdown that can be streamed in, which only sends what
was added:

```lua
local answer = gui.text_model()
w:set(gui.col{ scroll = true, follow = true, grow = true, gui.markdown{ model = answer } })
answer:set("# Result\n\n")
answer:append("some **streamed** text")
```

## Neovim windows

`gui.buffer{ buf = n }` shows a buffer in a real Neovim window inside the
widget, filling the space left: a terminal, help, a scratch buffer. It's an
external window (`nvim_open_win` with `external = true`), drawn like the
editor's and sized to fit, so everything works in it as in a split. Clicking
it puts the cursor there and gives Neovim the keyboard.

The window is open while the widget shows and closed while it's hidden; the
buffer lives on either way. Rendering the element with another `buf` shows
that buffer in the same window.

| Prop | |
| --- | --- |
| `buf` | the buffer |
| `key` | tells two apart in one widget (`"buffer"` by default) |
| `wo` | window options, e.g. `{ number = true }`. It opens with `style = "minimal"`, `winfixbuf` and `Normal` colours |
| `on_close(info)` | called when something else closes the window: `:q` in it (`info.current`), `:only`, its buffer wiped. By default it opens again |

`widget:focus_view(key)` shows the widget and moves the cursor into the
window; `widget:view_win(key)` gives the window while it's open. A widget
showing one gets the keyboard that way from `widget:focus()` too. When a
widget handles a click or key while the cursor is in another widget's
window, the cursor first goes back to the editor, so opening a file from a
panel opens it there.

## Lists and trees

Lists hold their items in a model, so a list of 100,000 files costs nothing to
re-render: the window keeps the items and draws only the rows in view, and
changing an item sends only that item.

```lua
local files = gui.list_model()
files:set({
  { key = "src/main.rs", text = "main.rs", desc = "src", icon = "\u{e7a8}", icon_hl = "Special" },
  { key = "README.md", text = "README.md", badge = { { "M", "gui.changed" } } },
})

w:set(gui.list({
  model = files,
  on_open = function(item) vim.cmd.edit(item.key) end,   -- click or Enter
  on_select = function(item) end,
  on_near_end = function() end,                           -- load the next page
  menu = { { label = "Delete", on_click = function(item) end } },  -- right click
  empty = "No files",
}))
```

An item has a `key` (unique in the model) and `text`, and optionally `icon`,
`icon_hl`, `desc` (dimmed text after it), `badge`, `tooltip`, `has_children`
and `expanded`.

`model:set(items)` compares keys with what the window has and sends only the
items that changed when the keys are the same; otherwise it replaces the
list. For bigger lists, edit in place: `model:append(items)`,
`model:splice(at, delete, items)`, `model:update(item)`, `model:remove(key)`,
`model:reveal(key)` (select and scroll to it) and `model:drop()`.

Trees load children when a node is first expanded:

```lua
local tree = gui.tree_model({
  load = function(key, done)
    vim.uv.fs_scandir(key, function(err, handle) ... done(children) end)
  end,
})
tree:set({ { key = root, text = "project", has_children = true, expanded = true } })
w:set(gui.tree({ model = tree, on_open = function(item) vim.cmd.edit(item.key) end }))
```

`tree:children(key, items)` replaces a node's children (after a file watcher
fires, say) and `tree:expand(key, expanded)` opens or closes one.

Lists and trees have Vim keys when focused: `j`/`k`, `gg`/`G`, `<C-d>`/`<C-u>`,
`<CR>` or `o` to open, `l`/`h` to expand and collapse, and `<Esc>` to go back
to the editor.

## Status bar items

```lua
local item = gui.status_item({ id = "my-plugin.branch", align = "left", priority = 50 })
item:set({
  icon = "git-branch",
  text = "main",            -- or chunks
  hl = "Normal",
  tooltip = "Switch branch",
  on_click = function() ... end,
})
item:remove()
```

`align` is the half of the bar it starts in and `priority` its place there:
lower sits nearer the bar's edge. Users can drag items to reorder them, but status
items never move into a dock.

## Buffer tabs

Each split has a strip of tabs for the buffers opened in it, drawn above
the window in room the GUI makes for it (the winbar stays free for your own
use). Opening a file adds a tab after the active one; closing
the last tab of a split closes the split. Drag a tab to reorder it, onto
another split's strip or middle to move it there, or onto a split's edge to
split it. The lists are kept in Lua, so keymaps can drive them:

```lua
local tabs = require("neovim_gpui").tabs
vim.keymap.set("n", "]b", tabs.next)
vim.keymap.set("n", "[b", tabs.prev)
vim.keymap.set("n", "<leader>x", function() tabs.close() end)
```

`tabs.list(win)` gives a window's buffers in order, also in
`w:neovim_gpui_tabs`. `tabs.close(buf, win)` asks before dropping unsaved
changes; `tabs.move(buf, from_win, to_win, index)` and
`tabs.split(buf, from_win, target_win, "left"|"right"|"above"|"below")` do
what the drags do. A buffer whose last tab closes is deleted, unless
`vim.g.neovim_gpui = { tabs_close = "hide" }`. Turn the tabs off with
`vim.g.neovim_gpui = { tabs = false }`.

### Tab pages

With buffer tabs on, there's no tab bar above them for Neovim's tab pages.
Tab pages still work (`:tabnew`, `gt`, `:tabclose`, and plugins such as
diffview that open their own), and when there are two or more the status
bar lists them as layouts: click one to switch to it, middle-click to close
it, or drop a buffer tab on one to move the tab there
(`tabs.to_tabpage(buf, from_win, tabnr)` does the same). If you'd rather
`gt` moved between buffer tabs, map it to `tabs.next`. With
`tabs = false`, the tabline shows the tab pages as before.

### Other windows

Every window of the app runs its own Neovim. `gui.new_window()` (or
`:Gpui window`) opens one in the current folder, started with the app's
options (`-u`, `--cmd`, ...) but not its files. A tab dragged to another
window, or out of all of them into a new one, moves its buffer there: the
first Neovim writes its undo history and any unsaved text to temporary
files and wipes the buffer, freeing the swap file, and the other loads them.
Only file buffers move; a help or terminal tab stays put. If you open a file
already open in another window of the app, it opens read-only instead of
stopping at the swap file prompt.

## Prompts

`vim.ui.select()` and `vim.ui.input()` show as a quick pick at the top of
the window, like VS Code's, instead of on the command line: type to filter
(fuzzy), Up/Down or Ctrl+N/Ctrl+P to move, Enter to pick, Escape to cancel.
Plugins that use them (and the buffer tabs' save prompt) get this for free.
To keep Neovim's own prompts, or a plugin's such as telescope's, set
`vim.g.neovim_gpui = { picker = false }`; a plugin that replaces
`vim.ui.select` after startup wins anyway.

## Docks

`gui.dock(action, side)` with `"toggle"`, `"open"` or `"close"` and `"left"`,
`"right"` or `"bottom"`, the same as `:Gpui toggle left`.

## Layout from your config

```lua
vim.g.neovim_gpui = {
  layout = {
    left = { "my-plugin.counter" },          -- widgets pinned to a dock, in order
    status = { right = { "search", "ruler" } }, -- status items, left to right
  },
}
```

Widgets named in the config lead their dock and stay there; others follow
where the user last put them. The built-in status items are `mode`,
`layouts`, `showcmd`, `search` and `ruler`.
