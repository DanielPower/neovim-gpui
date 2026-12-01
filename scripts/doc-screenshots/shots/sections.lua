-- shot: crop=right
gui.widget({
  id = "example.sections",
  title = "Sections",
  icon = "rows-2",
  render = function()
    return gui.col({
      gui.section({
        title = "Staged",
        actions = { gui.button({ icon = "minus", tooltip = "Unstage all" }) },
        gui.col({ pad = 8, gui.text("Nothing staged", "gui.muted") }),
      }),
      gui.section({
        title = "Changes",
        actions = {
          gui.badge({ text = "3" }),
          gui.button({ icon = "plus", tooltip = "Stage all" }),
        },
        gui.col({ pad = 8, gap = 4,
          gui.text({ { "M ", "gui.changed" }, { "src/main.rs" } }),
          gui.text({ { "A ", "gui.added" }, { "src/theme.rs" } }),
          gui.text({ { "D ", "gui.removed" }, { "src/old.rs" } }),
        }),
      }),
      gui.section({ title = "History", collapsed = true }),
    })
  end,
})
shot_layout({ right = { "example.sections" } })
