-- shot: crop=right hover=1100,76
local tests = gui.list_model()
tests:set({
  { key = "parse", text = "parses_empty_input", icon = "circle-check", icon_hl = "gui.ok", desc = "4 ms" },
  { key = "scroll", text = "smooth_scroll_lines_up", icon = "circle-check", icon_hl = "gui.ok", desc = "12 ms" },
  { key = "tabs", text = "tab_moves_between_windows", busy = true, desc = "running" },
  {
    key = "wrap", text = "wraps_long_lines", icon = "circle-x", icon_hl = "gui.error", wrap = true,
    desc = "assertion failed: left == right (left: 3, right: 4) at src/wrap.rs:88",
    badge = { { "1", "gui.error" } },
  },
  { key = "unicode", text = "measures_wide_glyphs", icon = "circle", icon_hl = "gui.muted", desc = "skipped" },
})
tests:set_current("tabs")

gui.widget({
  id = "example.list",
  title = "Tests",
  icon = "flask-conical",
  render = function()
    return gui.list({
      model = tests,
      row_actions = {
        { id = "run", icon = "play", label = "Run", key = "r", on_click = function(args) end },
        { id = "debug", icon = "bug-play", label = "Debug", key = "d", on_click = function(args) end },
      },
      on_open = function(args) end,
      empty = "No tests",
    })
  end,
})
shot_layout({ right = { "example.list" } })
