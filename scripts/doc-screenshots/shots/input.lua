-- shot: crop=right
local files = { "README.md", "Cargo.toml", "src/main.rs", "src/editor.rs", "src/theme.rs" }
local results = gui.list_model()
local function filter(query)
  local items = {}
  for _, path in ipairs(files) do
    if path:find(query, 1, true) then
      items[#items + 1] = { key = path, text = path, icon = "file" }
    end
  end
  results:set(items)
end
filter("src")

gui.widget({
  id = "example.input",
  title = "Filter",
  icon = "list-filter",
  render = function()
    return gui.col({ gap = 8, pad = 8, grow = true,
      gui.input({ key = "filter", value = "src", placeholder = "Filter files", on_change = filter }),
      gui.list({ model = results, max_rows = 6, empty = "No matches" }),
      gui.input({ key = "message", multiline = true, placeholder = "Message (Enter to send)" }),
    })
  end,
})
shot_layout({ right = { "example.input" } })
