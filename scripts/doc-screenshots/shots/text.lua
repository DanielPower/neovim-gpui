-- shot: crop=right
gui.widget({
  id = "example.text",
  title = "Text",
  icon = "type",
  render = function()
    return gui.col({ gap = 6, pad = 12,
      gui.text("Plain text in the UI font, which wraps when it reaches the edge of the panel."),
      gui.text("A hint in the muted colour", "gui.muted"),
      gui.text("src/editor.rs:120", nil, { mono = true }),
      gui.text("Small secondary text", "gui.muted", { size = "small" }),
      gui.text({
        { "let " }, { "count", "gui.match", mono = true }, { " = " },
        { "total", "gui.removed", strike = true }, { " sum", "gui.added" },
      }),
      gui.row({ gap = 6,
        gui.icon("circle-check", "gui.ok"), gui.text("Passed", "gui.ok"),
        gui.icon("triangle-alert", "gui.warn"), gui.text("2 warnings", "gui.warn"),
        gui.icon("circle-x", "gui.error"), gui.text("1 failed", "gui.error"),
      }),
      gui.row({ gap = 6,
        gui.badge({ text = "12" }),
        gui.badge({ text = { { "M", "gui.changed" } } }),
        gui.badge({ text = { gui.dot("gui.ok"), gui.dot("gui.muted") } }),
        gui.spinner(),
      }),
    })
  end,
})
shot_layout({ right = { "example.text" } })
