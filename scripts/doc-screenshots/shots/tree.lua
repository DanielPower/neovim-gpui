-- shot: crop=right click=3,1010,100
local tree = gui.tree_model()
tree:set({
  { key = "src", text = "src", icon = "folder-open", expanded = true, children = {
    { key = "src/main.rs", text = "main.rs", icon = "file-code" },
    { key = "src/editor.rs", text = "editor.rs", icon = "file-code", badge = { { "M", "gui.changed" } } },
    { key = "src/ui", text = "ui", icon = "folder", has_children = true },
  } },
  { key = "docs", text = "docs", icon = "folder", expanded = true, children = {
    { key = "docs/plugins.md", text = "plugins.md", icon = "file-text", badge = { { "A", "gui.added" } } },
  } },
  { key = "Cargo.toml", text = "Cargo.toml", icon = "file", desc = "workspace" },
})
tree:reveal("src/editor.rs")

gui.widget({
  id = "example.tree",
  title = "Files",
  icon = "folder-tree",
  render = function()
    return gui.tree({
      model = tree,
      on_open = function(args) vim.cmd.edit(args.key) end,
      menu = {
        { label = "Open", icon = "file", on_click = function(args) vim.cmd.edit(args.key) end },
        { label = "Copy path", icon = "copy", key = "y", on_click = function(args) vim.fn.setreg("+", args.key) end },
        { label = "Delete", icon = "trash-2", on_click = function(args) end },
      },
    })
  end,
})
shot_layout({ right = { "example.tree" } })
