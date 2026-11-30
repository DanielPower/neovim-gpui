# Status bar and notifications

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

`align` is the half of the bar it starts in and `priority` its place there:
lower sits nearer the bar's edge. Users can drag items to reorder them, but status
items never move into a dock.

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

