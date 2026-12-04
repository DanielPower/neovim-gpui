# Widgets

A widget is a panel for the left, right or bottom dock. You give it a
`render` function that returns a tree of [elements](elements.md), and call
`w:render()` when its state changes. It shows where the user's
[layout](../layout.md) puts it, by its id, and nowhere else.

<img src="../images/counter.png" alt="A counter widget in the right dock" width="361">

```lua
local gui = require("neovim_gpui")

local clicks = 0
local w
w = gui.widget({
  id = "example.counter",   -- stable: the user's layout names it
  title = "Counter",        -- the dock tab's tooltip
  icon = "info",            -- the dock tab: a bundled icon or a Nerd Font glyph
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

with `right = { "example.counter" }` in the layout. A plugin doesn't choose
its dock. Name a panel after your plugin (`my-plugin`, or
`my-plugin.something` for a second one), so users can guess its id.

## Options

| Option | |
| --- | --- |
| `id` | unique and stable, e.g. `"my-plugin.panel"` |
| `title`, `icon` | the dock tab |
| `render()` | returns the element tree |
| `keys` | `{ [lhs] = function() end }`, keys while the widget has focus (Neovim notation: `"r"`, `"<C-r>"`, `"<CR>"`). An entry can be `{ function() end, desc = "Rename" }`: the desc lists it in the key help |
| `badge`, `badge_hl` | a count (a number or short text) or a dot (`true`) on its dock tab, and its colour |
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
| `w:update({ title, icon, badge, badge_hl })` | change the tab; `badge = false` (or `0`) takes the badge off |
| `w:show()` | open its dock on this tab (if the layout has it: otherwise the user gets a one-time notice to add it) |
| `w:hide()` | close its dock, if this is the tab showing |
| `w:focus(opts)` | show it and give it the keyboard (see below) |
| `w:focus_input(key)` | put the keyboard in the text field with that `key`, its text selected (a filter field's `/` key) |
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
can also take a `key`, which shows in their tooltip. Prefer a button's `key`
to a widget key that does the same, so the key is visible; give the rest a
`desc`. To act on the selected row, a key can ask the list's model
(`model:selected()`). `?` in a dock lists all of them (widget keys with a `desc`, then
buttons' and row actions' keys named by their tooltips) with the dock's own
keys, and picking one presses it. The widget's own `keys`
come first, then its buttons', then list movement (`j`, `k`, `gg`, ...), so
don't take those in a widget with a list. The dock also takes `?`, `gt`,
`gT`, `<C-w>`, Shift+F10, Esc and `q` (close the dock), and with a list `/`
(find a row) and `n`/`N`, after the widget's keys: a widget that takes one
of them gets it instead.

Ctrl and Alt chords also work while a text field in the widget has the
keyboard, unless the field uses them itself (Ctrl+H, Ctrl+U, Ctrl+W, Ctrl+arrows).
Cmd chords (Super, and Ctrl+Shift on Linux) that the widget doesn't take
run Neovim's mapping for them, so shortcuts work wherever the keyboard is.

## Docks

`gui.dock(action, side)`, with `"toggle"`, `"open"` or `"close"` and
`"left"`, `"right"` or `"bottom"`, does the same as `:Gpui toggle left`.
`gui.focus_dock(side)` opens a dock and gives the keyboard to its panel,
and `gui.wincmd(dir)` is `<C-w>` with the docks as neighbours (see
[Keys](../configuration.md#keys)). Each widget gets a
`<Plug>(gpui-focus-{id})` mapping; a key the user maps to it shows in its
tab's tooltip.

A dock the user's layout puts no loaded widget in can't be opened.

Where widgets and status items go is up to the user: see
[Laying out the window](../layout.md), which also lists the built-in
status items.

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
