-- shot: crop=right
local active = "output"
local w
w = gui.widget({
  id = "example.tabs",
  title = "Tab view",
  icon = "panels-top-left",
  render = function()
    return gui.tab_view({
      items = {
        { key = "output", label = "Output", icon = "scroll-text" },
        { key = "problems", label = "Problems", icon = "circle-alert", icon_hl = "gui.warn" },
      },
      active = active,
      on_select = function(args) active = args.key; w:render() end,
      actions = { gui.button({ icon = "plus", tooltip = "New" }) },
      gui.col({ pad = 12, gui.text("The active tab's content goes here.") }),
    })
  end,
})
shot_layout({ right = { "example.tabs" } })
