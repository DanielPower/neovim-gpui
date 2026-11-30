-- shot: crop=status
local branch = gui.status_item({ id = "example.branch", align = "left", priority = 10 })
branch:set({ icon = "git-branch", text = "main", tooltip = "Switch branch" })

local build = gui.status_item({ id = "example.build", align = "left", priority = 20 })
build:set({ icon = "hammer", text = "Building", busy = true })

local diagnostics = gui.status_item({ id = "example.diagnostics", align = "right", priority = 90 })
diagnostics:set({
  text = { gui.icon("circle-x", "gui.error"), { " 1 " }, gui.icon("triangle-alert", "gui.warn"), { " 4" } },
  tooltip = "1 error, 4 warnings",
})
