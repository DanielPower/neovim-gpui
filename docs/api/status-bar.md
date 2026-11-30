# Status bar, title bar and notifications

## Status bar items

<img src="../images/status.png" alt="Status items: a branch, a busy build and diagnostics counts" width="1280">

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

Items go in one of two bars: the status bar along the bottom of the window
(`bar = "bottom"`, the default) or the title bar along the top
(`bar = "top"`). Each bar has three zones, `align = "left"`, `"center"` or
`"right"`, and `priority` is an item's place in its zone: lower sits nearer
the bar's edge (in the centre, further left). These are only where an item
starts: users choose the bar and zone for each item in their config (see
[Widgets](widgets.md#docks)) and can drag items between zones, but status
items never move into a dock.

```lua
-- Something to glance at while working, not to act on: the title bar.
gui.status_item({ id = "my-plugin.agent", bar = "top", align = "right", priority = 20 })
```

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

A task that ends with `status = "failed"` becomes an error notification.
Language servers' `$/progress` is shown the same way (turn it off with the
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

To show that a buffer is being worked on (formatted, reloaded, written by
an agent), set its `'busy'` option: its buffer tab's dot pulses until you
set it back to 0.

## Notifications

<img src="../images/notify.png" alt="A notification with two actions" width="420">

`vim.notify()` works as usual. When a message has an obvious next step,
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

