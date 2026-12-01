-- shot: crop=right
local target, mode = "release", "file"
local w
w = gui.widget({
  id = "example.select",
  title = "Select",
  icon = "sliders-horizontal",
  render = function()
    return gui.col({ gap = 8, pad = 12,
      gui.select({
        items = { { value = "debug", label = "Debug" }, { value = "release", label = "Release" } },
        value = target,
        on_change = function(v) target = v; w:render() end,
      }),
      gui.select({
        segmented = true,
        items = {
          { value = "file", label = "File", icon = "file" },
          { value = "project", label = "Project", icon = "folder" },
        },
        value = mode,
        on_change = function(v) mode = v; w:render() end,
      }),
    })
  end,
})
shot_layout({ right = { "example.select" } })
