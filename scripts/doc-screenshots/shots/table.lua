-- shot: crop=right hover=1100,108
local rows = {
  { key = 1, name = "ada", email = "ada@example.com", posts = 12 },
  { key = 2, name = "grace", email = "grace@example.com", posts = 148 },
  { key = 3, name = "linus", email = "linus@example.org", posts = 3 },
  { key = 4, name = "margaret", email = "mh@example.com", posts = 57 },
}
local users = gui.list_model()
local sort = { key = "posts", desc = true }
local w

local function fill()
  table.sort(rows, function(a, b)
    if sort.desc then return a[sort.key] > b[sort.key] end
    return a[sort.key] < b[sort.key]
  end)
  users:set(vim.tbl_map(function(r)
    return {
      key = r.key,
      icon = "user",
      cells = { name = r.name, email = { { r.email, "gui.muted" } }, posts = tostring(r.posts) },
    }
  end, rows))
end
fill()

w = gui.widget({
  id = "example.table",
  title = "Users",
  icon = "database",
  badge = 4,
  render = function()
    return gui.table({
      id = "users",
      model = users,
      columns = {
        { key = "name", label = "Name", width = 110 },
        { key = "email", label = "Email" },
        { key = "posts", label = "Posts", width = 48, align = "end" },
      },
      sort = sort,
      on_sort = function(args)
        sort = { key = args.key, desc = args.desc }
        fill()
        w:render()
      end,
      row_actions = {
        { id = "copy", icon = "copy", label = "Copy row", key = "y", on_click = function(args) end },
      },
    })
  end,
})
shot_layout({ right = { "example.table" } })
