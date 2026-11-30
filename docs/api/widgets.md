# Widgets

A widget is a panel in the left, right or bottom dock. You give it a
`render` function that returns a tree of [elements](elements.md), and call
`w:render()` when its state changes.

<img src="../images/counter.png" alt="A counter widget in the right dock" width="361">

```lua
local gui = require("neovim_gpui")

local clicks = 0
local w
w = gui.widget({
  id = "example.counter",   -- stable: the saved layout refers to it
  title = "Counter",        -- the dock tab's tooltip
  icon = "info",            -- the dock tab: a bundled icon or a Nerd Font glyph
  location = "right",       -- "left" (default), "right" or "bottom"
  render = function()
    return gui.col({ gap = 8, pad = 12,
      gui.text({ { "Clicks: ", "gui.muted" }, { tostring(clicks) } }),
      gui.button({ label = "Click me", hl = "gui.primary", on_click = function()
        clicks = clicks + 1
        w:render()
      end }),
    })
  end,
})
```

`location` is only where the widget starts: users drag tabs between docks,
and their choice is saved.

## Options

| Option | |
| --- | --- |
| `id` | unique and stable, e.g. `"my-plugin.panel"` |
| `title`, `icon` | the dock tab |
| `location` | `"left"`, `"right"` or `"bottom"` |
| `order` | its place among the dock's widgets when first added (100 by default, lower first) |
| `render()` | returns the element tree |
| `keys` | `{ [lhs] = function() end }`, keys while the widget has focus (Neovim notation: `"r"`, `"<C-r>"`, `"<CR>"`) |
| `on_show()`, `on_hide()` | its tab became visible or hidden: skip expensive updates while hidden |
| `on_focus(w)`, `on_blur(w)` | the keyboard came into the widget or left it |

The keyboard comes into a widget when its dock gets focus, a text field in
it does, or the cursor goes into a Neovim window it shows
([`gui.buffer`](layout.md#neovim-windows)). Closing its dock or switching to
another of its tabs is a blur.

## Methods

| Method | |
| --- | --- |
| `w:render()` | call `render` again and show the result |
| `w:set(tree)` | show an element tree directly |
| `w:update({ title, icon })` | change the tab |
| `w:show()` | open its dock on this tab |
| `w:hide()` | close its dock, if this is the tab showing |
| `w:focus(opts)` | show it and give it the keyboard (see below) |
| `w:focus_input(key)` | put the keyboard in the text field with that `key` |
| `w:move(side)` | move it to another dock, as if the user dragged it |
| `w:remove()` | remove it |
| `w.visible`, `w.focused` | whether it shows, and whether it has the keyboard |

`gui.get_widget(id)` finds a widget and `gui.widget_ids()` lists them.

Changes are sent to the window once per event-loop turn, so building a tree
and updating several models in one function costs one message.

## Focus

`w:focus()` gives the keyboard to the field with `autofocus`, if there is
one, else to the widget's lists and keys. In a widget that shows a Neovim
window, the cursor goes into the window instead; `w:focus({ view = false })`
gives the lists the keyboard anyway.

From a one-line text field, Down or Tab moves to the widget's list, as does
a click on a row. Escape goes back to the editor, and so does
`gui.focus_editor()`, which a panel usually wants after opening a file from
the keyboard:

```lua
on_open = function(args)
  vim.cmd.edit(args.key)
  if args.via == "key" then gui.focus_editor() end
end
```

## Keys

A widget's `keys` work while it has focus. Buttons, selects and row actions
can also take a `key`, which shows in their tooltip. The widget's own `keys`
come first, then its buttons', then list movement (`j`, `k`, `gg`, ...), so
don't take those in a widget with a list.

Ctrl and Alt chords also work while a text field in the widget has the
keyboard, unless the field uses them itself (Ctrl+U, Ctrl+W, Ctrl+arrows).
Cmd chords (Super, and Ctrl+Shift on Linux) that the widget doesn't take
run Neovim's mapping for them, so shortcuts work wherever the keyboard is.

## Docks

`gui.dock(action, side)`, with `"toggle"`, `"open"` or `"close"` and
`"left"`, `"right"` or `"bottom"`, does the same as `:Gpui toggle left`.

Users can pin widgets and status items from their config. Widgets named
here lead their dock and stay there; others go where the user last put
them:

```lua
vim.g.neovim_gpui = {
  layout = {
    left = { "my-plugin.panel" },                -- widgets, in order
    status = { right = { "search", "ruler" } },  -- status items, left to right
    titlebar = { left = { "project", "branch" }, center = { "title" } },
  },
}
```

`status` is the status bar along the bottom and `titlebar` the bar along the
top; each takes `left`, `center` and `right`. An item named in one zone
goes there, whatever its plugin asked for.

The built-in status items are `mode`, `showcmd`, `search` and `ruler` (in
the status bar), and `project` (the folder, click to open another),
`layouts` (Neovim's tab pages, when there are two or more), `title` (the
window's title, as the system's title bar would show it) and `docks`
(buttons that show and hide the docks), which start in the title bar.

## Remembering things between sessions

There's no state store in the API. Keep what you want to remember (nodes
the user opened, a toggle) in a file of your own under `stdpath("state")`,
and write it when it changes rather than on exit, since more than one
Neovim may be running:

```lua
local file = vim.fs.joinpath(vim.fn.stdpath("state"), "my_plugin.json")
local function load()
  local ok, state = pcall(function()
    return vim.json.decode(table.concat(vim.fn.readfile(file), "\n"))
  end)
  return ok and state or {}
end
local function save(state)
  vim.fn.writefile({ vim.json.encode(state) }, file)
end
```
