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
| `keys` | `{ [lhs] = function() end }`, keys while the widget has the keyboard in Normal mode (Neovim notation: `"r"`, `"<C-r>"`, `"<CR>"`). An entry can be `{ function() end, desc = "Rename" }`: the desc lists it in the key help |
| `badge`, `badge_hl` | a count (a number or short text) or a dot (`true`) on its dock tab, and its colour |
| `on_show()`, `on_hide()` | its tab became visible or hidden (a dock the window is too narrow for is hidden while it is left out): skip expensive updates while hidden |
| `on_focus(w)`, `on_blur(w)` | the keyboard came into the widget or left it |

The keyboard comes into a widget when its dock gets focus, a text field in
it does, or the cursor goes into a Neovim window it shows
([`gui.buffer`](layout.md#neovim-windows)). Closing its dock or switching to
another of its tabs is a blur. When the window detaches and another one
`:connect`s, a widget the old window showed hears `on_blur` (if it had the
keyboard) and `on_hide`: the new window starts with its docks as it draws
them and the keyboard in the editor.

## Methods

| Method | |
| --- | --- |
| `w:render()` | call `render` again and show the result |
| `w:set(tree)` | show an element tree directly |
| `w:update({ title, icon, badge, badge_hl })` | change the tab; `badge = false` (or `0`) takes the badge off |
| `w:show()` | open its dock on this tab (if the layout has it: otherwise the user gets a one-time notice to add it) |
| `w:hide()` | close its dock, if this is the tab showing |
| `w:focus(opts)` | show it and give it the keyboard (see below) |
| `w:focus_input(key)` | put the keyboard in the text field with that `key`, in Insert mode with its text selected |
| `w:remove()` | remove it |
| `w.visible`, `w.focused` | whether it shows, and whether it has the keyboard |

`gui.get_widget(id)` finds a widget and `gui.widget_ids()` lists them.

Changes are sent to the window once per event-loop turn, so building a tree
and updating several models in one function costs one message.

## Focus

A widget with the keyboard is in Normal mode or Insert mode, as a Neovim
window is (`:help neovim-gpui-panel-modes`). In Insert mode a text field
has the keyboard and keys type into it; in Normal mode the keyboard is on
one of the widget's stops, and keys are the widget's.
Esc in a field goes to Normal mode on it; `i`, `a`, `I`, `A`, `cc`, `S`,
`c` and a motion (`cw`, `c$`) or Enter there go back to Insert mode;
`h`, `j`, `k` and `l` move to the nearest stop that way as they're laid
out (`j` below, `k` above, `h` and `l` on the same row; on a field `h`
and `l` move in the text first, leaving it at the start or end of the
line; on a list's rows `j` and `k` move by row); Tab and Shift+Tab (off
the rows) move between the stops in order, top to bottom; and Esc in
Normal mode goes back to the editor. Tab and Shift+Tab in a one-line
field go to Normal mode on the next or previous stop (nothing, with none
that way); a multiline field doesn't take them.

`:` in Normal mode (Ctrl+O `:` from Insert mode) opens Neovim's command
line with the keyboard. When its command has run (and anything it asks,
such as `input()` or `:s///c`, is answered), or Esc cancelled it, the
keyboard comes back to the widget, on the stop it left (in Insert mode
after Ctrl+O). A command that moves the keyboard itself wins: one that
calls `w:focus()`, `gui.focus_editor()` or `gui.wincmd()`, or puts the
cursor in another Neovim window of the same tab page (one that changes the
tab page, such as `:tabnext` or `:tabnew`, comes back). One that closes the
widget's dock leaves the keyboard in the editor. While the command line is open the widget
doesn't have the keyboard, so it hears `on_blur`, then `on_focus` when the
keyboard comes back.

The stops, in the order of the tree:

- text fields (`gui.input`);
- toggles (a `gui.button` given `pressed`, `true` or `false`), checkboxes
  and selects that aren't disabled. Enter or Space presses the toggle,
  ticks the checkbox, picks the next choice of a segmented select, or
  opens a dropdown's menu. The keyboard's toggle or select has the accent
  edge, and its checkbox the selected row's look;
- lists with rows (`j` and `k` go through the rows, and off the first or
  last to the stop above or below);
- each entry of a scrolling `gui.col` that has none of those in it, as the
  Agent panel's messages are: drawn with the selected row's look and
  scrolled into view. Ctrl+D/U and `gg`/`G` still scroll the column, and
  Enter on an entry that's a `gui.section` opens or shuts it.

Plain buttons, a section's actions, a tab bar's and a list's row actions
aren't stops: they keep their `key`. A row action's `key` acts only with
Normal mode on the rows; on a text field a key that types a character is
Vim's, so a button's, select's or checkbox's letter `key`, or one of the
widget's own `keys`, doesn't act there, though a Ctrl, Alt or function
key does.

The field with `autofocus` is the widget's main field: `/` types in it,
and the keyboard starts on it the first time the widget gets it.

- `w:focus()` gives the widget the keyboard in Normal mode, on the field or
  row that had it last. A widget that already has it keeps it where it is.
- `w:focus({ insert = true })` puts it in the main field in Insert mode
  (Normal mode if there's none), for a command that starts typing, as
  `:Search` does.
- `w:focus({ list = true })`: Normal mode on the rows, say after Enter in
  a search field.
- `w:focus_input(key)`: Insert mode in the field with that `key`, its text selected.

In a widget that shows a Neovim window, the cursor goes into the window
instead; `w:focus({ view = false })` gives the lists the keyboard anyway.

A click on a row gives the rows the keyboard in Normal mode, and a click in
a field starts Insert mode there. `gui.focus_editor()` gives the keyboard
back to the editor, which a panel usually wants after opening a file from
the keyboard:

```lua
on_open = function(args)
  vim.cmd.edit(args.key)
  if args.via == "key" then gui.focus_editor() end
end
```

## Keys

A widget's `keys` work while it has focus. Buttons, checkboxes, selects and row actions
can also take a `key`, which shows in their tooltip. Prefer a button's `key`
to a widget key that does the same, so the key is visible; give the rest a
`desc`. To act on the selected row, a key can ask the list's model
(`model:selected()`). `?` in a dock lists all of them (widget keys with a `desc`, then
buttons' and row actions' keys named by their tooltips) with the dock's own
keys, and picking one presses it. The widget's own `keys`
come first, then its buttons', then list movement (`j`, `k`, `gg`, ...), so
don't take those in a widget with a list. The dock also takes `?`, `gt`,
`gT`, `<C-w>`, Shift+F10, Esc, `:` (Neovim's command line) and `q` (close the dock), and with a list `/`
(find a row) and `n`/`N`, after the widget's keys: a widget that takes one
of them gets it instead. With a main field, `/` types in it instead of
finding a row. Ctrl+[ is Esc, as in Vim: it comes as `<Esc>`, so
an `<Esc>` key takes both.

A widget's keys work in Normal mode only, its Ctrl and Alt chords too.
While a text field has the keyboard (Insert mode) keys type, and only the
field's own keys act (Enter, Ctrl+W, Ctrl+U, Ctrl+H, the arrows; Esc, Ctrl+[ and
Ctrl+C go to Normal mode; Tab and Shift+Tab in a one-line field go to the
next or previous stop); Ctrl+O runs one Normal-mode key. The one
exception is a button with `show_key`, whose key shows beside its label:
it works from the widget's fields too, as the Agent panel's Alt+A and Alt+R
do while it asks permission. Keep `show_key` for a key the user needs while
typing.

Keys the user mapped to the app's `<Plug>(gpui-…)` mappings work in a dock
in both modes, as do Cmd chords (Super, and Ctrl+Shift on Linux) that the
widget doesn't take: they run Neovim's mapping for them, so shortcuts work
wherever the keyboard is.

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
