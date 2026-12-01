-- shot: crop=bottom rect=0,511,760,170
local log = gui.log_model()
log:set(table.concat({
  "\27[1m\27[32m   Compiling\27[0m app v0.1.0",
  "\27[1m\27[33mwarning\27[0m: unused variable: `count`",
  "  \27[1m\27[34m-->\27[0m crates/app/src/editor.rs:120:9",
  "\27[1m\27[32m    Finished\27[0m `test` profile in 4.21s",
  "\27[1m\27[32m     Running\27[0m unittests src/lib.rs",
  "test scroll::tests::lines_up ... \27[32mok\27[0m",
  "test wrap::tests::long_lines ... \27[31mFAILED\27[0m",
  "",
}, "\n"))

gui.widget({
  id = "example.log",
  title = "Output",
  icon = "scroll-text",
  render = function()
    return gui.col({ grow = true, gui.log({ model = log }) })
  end,
})
shot_layout({ bottom = { "example.log" } })
