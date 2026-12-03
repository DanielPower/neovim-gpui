# Status bar, title bar and notifications

## Status bar items

<img src="../images/status.png" alt="Status items: a branch, a busy build and diagnostics counts" width="1280">

```lua
local item = gui.status_item({ id = "my-plugin.branch" })
item:set({
  icon = "git-branch",
  text = "main",            -- or chunks
  hl = "Normal",
  tooltip = "Switch branch",
  on_click = function() ... end,
})
item:remove()
```

`text` takes the same chunks as a badge, so one item can hold icons and
status dots between its words, each in its own colour (and with its own
`tooltip`):

```lua
diagnostics:set({
  text = { gui.icon("circle-x", "gui.error"), { " 1 " }, gui.icon("triangle-alert", "gui.warn"), { " 4" } },
  tooltip = "1 error, 4 warnings",
  on_click = function() gui.get_widget("problems"):show() end,
})
```

While work runs, `busy = true` shows a spinner in place of the icon (the
same as a busy list row), with the text beside it:

```lua
item:set({ icon = "hammer", text = "Building", busy = true })
-- later
item:set({ icon = "circle-check", icon_hl = "gui.ok", text = "Built" })
```

Secondary actions go in a right-click menu, in a list menu's shape:

```lua
timer:set({
  icon = "timer", text = "24:13",
  on_click = toggle,
  menu = {
    { label = "Reset", icon = "rotate-ccw", on_click = reset },
    { label = "Skip break", icon = "skip-forward", disabled = not on_break },
  },
})
```

Items go where the user's [layout](../layout.md) puts them: in a zone
(`left`, `center` or `right`) of the status bar along the bottom of the
window or the title bar along the top, by their id. An item the layout
doesn't list doesn't show, and one with nothing set yet takes no room, so
an item that comes and goes (a running task, a debug session) can be
listed once and left there. Name your panels and items after your plugin
(`my-plugin`, or `my-plugin.something` for a second one), so users can
guess them.

## Progress

For a long task, report progress the way Neovim does (`:help
progress-message`) rather than with your own status item. Any progress
message shows in one shared item at the right of the status bar, with a
spinner, the newest task's title, text and percent, and "(+N)" when
others are running; its tooltip lists them all.

```lua
local id = vim.api.nvim_echo({ { "src/main.rs" } }, false, {
  kind = "progress", title = "Indexing", percent = 40, status = "running",
  source = "my-plugin",
})
-- later: the same id moves it on, and a status other than "running" ends it
vim.api.nvim_echo({ { "done" } }, false, { id = id, kind = "progress", status = "success" })
```

A task that ends with `status = "failed"` becomes an error notification,
unless its messages pass `data = { notify = false }` because you tell the
user yourself. Language servers' `$/progress` is shown the same way (turn it off with the
`lsp_progress` [option](../configuration.md)).

A task can be cancelled from the item when its first message passes
`data = { cancellable = true }`. Clicking the item then offers it in a quick
pick, and picking it sends the same message again with `status = "cancel"`.
Stop the work when you see that in the `Progress` event:

```lua
vim.api.nvim_create_autocmd("Progress", {
  callback = function(ev)
    if ev.data.id == id and ev.data.status == "cancel" then
      job:kill()
    end
  end,
})
```

`gui.task(opts)` does the bookkeeping for you. It takes `title`, `text`,
`percent`, `source` (`"neovim_gpui"` by default), `notify` (false to skip the failure notification) and
`on_cancel`, which makes the task cancellable and is called when the user
cancels it from the item. It returns a handle:

```lua
local task = gui.task({
  title = "Indexing", source = "my-plugin",
  on_cancel = function() job:kill() end,
})
task:update("src/main.rs", 40)
task:done()            -- or task:done("failed", "rg exited with 2")
```

For a command, [`gui.run`](processes.md) does all of it: pass `task = {
title = "cargo test" }` and its item cancels the command, and ends with
how it went.

**Progress and your own item.** The progress item is for work while it
runs; it goes when the work ends. Show what lasts (the last run failed, 3
problems) in your own status item. While a run is in progress, hide your
item or leave it saying what the last run found, but don't show a spinner
of your own beside the progress item's. When your result isn't the exit
code's (a tool that exits 0 on a wrong answer), have `gui.run`'s
`on_exit` return it, so the progress item and your item agree.

`done` takes `"success"` (the default), `"failed"` or `"cancel"`, and the
handle does nothing after it. On a Neovim without progress messages (before
0.12) the handle does nothing at all and its `id` is nil. The bundled Tasks,
Tests and Search plugins report their runs this way (Search only once a
search has taken half a second).

To show that a buffer is being worked on (formatted, reloaded, written by
an agent), set its `'busy'` option: its buffer tab's dot pulses until you
set it back to 0.

## Notifications

<img src="../images/notify.png" alt="A notification with two actions" width="420">

`vim.notify()` works as usual. To say where a message comes from, as in
`:messages` or with nvim-notify and noice, send it through
`gui.message(source, msg, level)`: it prefixes `<source>: ` and passes
`{ title = source }`, so `gui.message("Counter", "can't reach the server",
vim.log.levels.WARN)` says `Counter: can't reach the server`. Use your
panel's title as the source. `level` defaults to `INFO`. The bundled plugins
use it (through `require("gpui.message")`, which does the same outside the
app).

When a message has an obvious next step,
`gui.notify(msg, level, opts)` shows it with buttons, at the bottom right
of the editor:

```lua
gui.notify("Day 3 part 1 passed", vim.log.levels.INFO, {
  actions = {
    { label = "Scaffold part 2", icon = "plus", on_click = function() scaffold(3, 2) end },
    { label = "Submit", on_click = function() submit(3, 1) end },
  },
})
```

The first action is drawn as the main one. Clicking a button runs it and
closes the notification. A notification with buttons stays until it's
answered or closed; one without goes after a few seconds, as do both when
you give `opts.timeout` (milliseconds). `level` is a `vim.log.levels` value
(`WARN` and `ERROR` show an icon). It returns a handle: `n:close()`,
`n:is_open()`, and `gui.notify(msg, level, { replace = n, ... })` updates it
in place. Keep the buttons to one or two: a notification is a shortcut, so
whatever it offers should also be in your panel or commands.

