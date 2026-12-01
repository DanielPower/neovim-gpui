-- shot: crop=right
local clicks = 0
local w
w = gui.widget({
  id = "example.counter",
  title = "Counter",
  icon = "info",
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
shot_layout({ right = { "example.counter" } })
