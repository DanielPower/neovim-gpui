-- shot: crop=bottom rect=0,511,1280,140
local runs = gui.list_model()
runs:set({
  { key = "build", text = "cargo build", icon = "circle-check", icon_hl = "gui.ok", desc = "4.2s" },
  { key = "test", text = "cargo test", icon = "circle-x", icon_hl = "gui.error", desc = "1 failed" },
  { key = "clippy", text = "cargo clippy", busy = true },
})
local log = gui.log_model()
log:set("running 2 tests\ntest scroll::lines_up ... \27[32mok\27[0m\ntest wrap::long_lines ... \27[31mFAILED\27[0m\n")

gui.widget({
  id = "example.split",
  title = "Tasks",
  icon = "list-checks",
  render = function()
    return gui.col({ grow = true,
      gui.split({
        id = "main",
        ratio = 0.3,
        first = gui.list({ model = runs }),
        second = gui.log({ model = log }),
      }),
    })
  end,
})
shot_layout({ bottom = { "example.split" } })
