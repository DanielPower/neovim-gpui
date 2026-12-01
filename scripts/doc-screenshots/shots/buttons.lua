-- shot: crop=right
gui.widget({
  id = "example.buttons",
  title = "Buttons",
  icon = "square-play",
  render = function()
    return gui.col({ gap = 8, pad = 12,
      gui.row({ gap = 6,
        gui.button({ label = "Run", icon = "play", hl = "gui.primary" }),
        gui.button({ label = "Stop", icon = "circle-stop" }),
        gui.button({ label = "Disabled", disabled = true }),
      }),
      gui.row({ gap = 2,
        gui.button({ icon = "refresh-cw", tooltip = "Refresh", key = "R" }),
        gui.button({ icon = "case-sensitive", tooltip = "Match case", pressed = true }),
        gui.button({ icon = "whole-word", tooltip = "Whole word" }),
        gui.button({ icon = "regex", tooltip = "Regex" }),
      }),
    })
  end,
})
shot_layout({ right = { "example.buttons" } })
