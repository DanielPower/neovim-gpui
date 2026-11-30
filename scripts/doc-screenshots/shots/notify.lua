-- shot: crop=window rect=860,670,420,110
function _G.after_show()
  gui.notify("Day 3 part 1 passed", vim.log.levels.INFO, {
    actions = {
      { label = "Scaffold part 2", icon = "plus", on_click = function() end },
      { label = "Submit", on_click = function() end },
    },
  })
end
