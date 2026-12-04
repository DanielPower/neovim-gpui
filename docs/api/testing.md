# Testing

`require("neovim_gpui.testing")` stands in for the window, so a plugin can
be tested in `nvim --headless` without the GUI. It records what the plugin
sends and acts as the user would:

```lua
-- test/panel_spec.lua: nvim --headless -l test/panel_spec.lua
vim.opt.rtp:prepend("path/to/neovim-gpui/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(".")
local t = require("neovim_gpui.testing").start() -- before loading the plugin
local panel = require("my_plugin")
panel.setup()

t:show("my-plugin.panel")                       -- on_show
t:click("my-plugin.panel", { label = "Run" })   -- or { tooltip = "Run" }, { icon = "play" }
assert(t:key("my-plugin.panel", "t"))           -- a widget key, or a button's `key`
t:expand(panel.tree, "2025")                    -- loads children, calls on_expand
assert(vim.deep_equal(t:outline(panel.tree), { "2025", "  2025/1", "  2025/2", "2024" }))
t:open(panel.tree, "2025/1")                    -- on_select, then on_open (via = "key")
assert(t:find("my-plugin.panel", { t = "text", text = "Day 1" }))
```

| Method | Does |
| --- | --- |
| `testing.start()` | starts recording (and sets `vim.g.neovim_gpui_running`): call it before loading the plugin |
| `t:show(id, visible)` | the widget's tab is shown (or hidden, with `false`) |
| `t:tree(id)` | the widget's element tree as the GUI got it: text props are chunks, functions `{ ["$fn"] = id }` |
| `t:find(id, want)`, `t:find_all(id, want)` | elements whose props match `want` (text props as plain text), or for which `want(el)` is true |
| `t:click(id, want)` | click the element that matches (a string matches a `label`); a button gets `via = "mouse"`, a checkbox toggles |
| `t:choose(id, want, value)` | pick a value in a `gui.select` |
| `t:type(id, key, text, submit)` | type in a `gui.input` (by its `key`): `on_change`, and `on_submit` if `submit` |
| `t:key(id, lhs)` | press a key in the widget (its `keys`, a button's `key`, or a row action's `key` on the selected row); returns whether anything took it |
| `t:focus(id)` | move the keyboard into a widget as the user would (`on_blur` for the one that had it, `on_focus` for this one); `nil` gives it back to the editor |
| `t.focused`, `t.focused_input`, `t.focus_to` | the widget with the keyboard, the input `key` that `widget:focus_input` asked for, and where the last `widget:focus()` put it: `"normal"`, `"list"`, `"insert"` (the main field) or `"input"` |
| `t:select(model, key)`, `t:open(model, key, via)` | select or open a list or tree item (`via`: `"key"` by default, `"click"` or `"double_click"`) |
| `t:expand(model, key, expanded)` | open (or close, with `false`) a tree node as the user would |
| `t:rows(model)`, `t:outline(model)` | the visible rows (`{ key, depth, item }`), or their keys indented two spaces a level |
| `t:menu(model, key)`, `t:menu_click(model, key, label)` | an item's context menu (fixed or from a function), and picking from it |
| `t:selected(model)` | the selected item's key (from `t:select`, `t:open` or a reveal), or `nil` |
| `t:current(model)` | the key `model:set_current()` marked, or `nil` (its parents are opened as in the window) |
| `t:actions(model, key)`, `t:action(model, key, which)` | the row actions an item shows, and clicking one (by `id` or label) |
| `t:sort(id, column)` | click a table's column header: `on_sort` with `{ key, desc }` |
| `t:move(model, key, index)` | drag a row to place `index`: `on_move` with `{ key, index, target }` |
| `t:status_menu(id)`, `t:status_menu_click(id, label)` | a status item's right-click menu, and picking from it |
| `t:tab(id, key)`, `t:close_tab(id, key)` | pick or close a tab in a `gui.tab_view` (`on_select`, `on_close`) |
| `t:log(model)` | a log's text as lines, without its colours, carriage returns played out |
| `t:link(model, path, line, col)` | click a source location in a log, as if it were in the text |
| `t:md_link(id, url, want)` | click a link in the widget's `gui.markdown` (the first, or the one matching `want`): `on_link`, or the default; returns `"on_link"`, `"web"`, `"anchor"` or `"path"` |
| `t:notices()`, `t:notice_click(label)` | the `gui.notify` notifications showing (`{ id, text, level, actions }`), and clicking a button on one |
| `t:badge(id)` | the badge on the widget's dock tab: its text (or `true` for a dot) and highlight group, or `nil` |
| `t:status_click(id)` | click a status bar item |
| `t:progress(title)`, `t:cancel(title_or_id)` | the tasks reported as progress messages (`gui.task`, `gui.run`'s `task`), in the order they started, with `{ id, title, text, percent, source, status, cancellable }` (finished ones keep their last status: `"success"`, `"failed"` or `"cancel"`), and cancelling one from the progress item as the user would |
| `t:answer(answer)` | answer the oldest `vim.ui.select` (an index) or `vim.ui.input` (text) waiting, or cancel it with `nil` |
| `t:models(id)` | the models of the widget's lists, trees and logs, in order, for a plugin that keeps them to itself |
| `t:wait(cond, ms)` | run the event loop until `cond()` is true, for async work (fails after `ms`, 5000 by default) |
| `t:ops(kind)` | every op sent so far (of one kind: `"widget"`, `"tree"`, `"model"`, `"status"`) |
| `t:flush()` | send what's queued now (the others do this first) |

A `model:reveal()` plays out as in the window: its parents open (loading
through `load`, calling `on_expand` with `via = "reveal"`) and the node is
selected once it's there, so `t:outline()` and `t:selected()` show it.
With a slow `load`, use `t:wait`. Status items are in `t.status[id]`. A
`gui.buffer` opens its window as a hidden float (headless Neovim has no
external windows), so the buffer is in a window while the widget shows and
`vim.fn.win_findbuf` finds it. [`plugins/test/git-explorer`](../../plugins/test/git-explorer)
tests a plugin this way.
