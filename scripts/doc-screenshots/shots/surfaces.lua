-- shot: crop=right
gui.widget({
  id = "example.surfaces",
  title = "Surfaces",
  icon = "layers",
  render = function()
    return gui.col({ gap = 10, pad = 12,
      gui.col({ surface = "raised", pad = 10, gap = 4,
        gui.text("raised"), gui.text("A card", "gui.muted"),
      }),
      gui.col({ surface = "outline", pad = 10, gap = 4,
        gui.text("outline"), gui.text("A bordered box", "gui.muted"),
      }),
      gui.col({ surface = "sunken", pad = 10, gap = 4,
        gui.text("sunken"), gui.text("$ cargo build", nil, { mono = true }),
      }),
      gui.row({ justify = "between",
        gui.text("justify = \"between\""), gui.button({ label = "Action" }),
      }),
      gui.divider(),
      gui.text("Nothing here yet", "gui.muted", { align = "center" }),
    })
  end,
})
shot_layout({ right = { "example.surfaces" } })
