-- #294: a window that attaches to a Neovim another window drew (`:connect`
-- after a detach) gets everything the plugins set up, as the first one did.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/resend_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local testing = require("neovim_gpui.testing")
local first = testing.start()
local gui = require("neovim_gpui")

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

-- What the first window was sent: a panel with a tree, one folder loaded
-- and opened, another loaded and closed again, a current item, a text
-- model, a status item and a layout.
vim.api.nvim_set_hl(0, "ResendIcon", { fg = 0x123456 })
local tree = gui.tree_model({
  load = function(key, done)
    done({ { key = key .. "/x" }, { key = key .. "/y" } })
  end,
})
tree:set({
  { key = "a", has_children = true },
  { key = "b", has_children = true, expanded = true },
  { key = "c", icon = "file", icon_hl = "ResendIcon" },
})
tree:children("a", { { key = "a/1" }, { key = "a/2", has_children = true } })
tree:expand("a", true)
tree:children("b", { { key = "b/1" } })
tree:expand("b", false)
tree:set_current("a/1")
local text = gui.text_model()
text:set("some text")
local panel = gui.widget({ id = "panel", title = "Panel", icon = "folder" })
panel:set({ t = "tree", model = tree })
gui.status_item({ id = "count", content = { text = "3 items" } })
gui.layout({ left = { "panel" }, status = { right = { "count" } } })
-- #297: the row the user selected (or a reveal did), and in another tree a
-- selected row the user then hid by closing its parent.
first:select(tree, "a/2")
local hidden = gui.tree_model()
hidden:set({ { key = "p", expanded = true, children = { { key = "p/1" } } } })
gui.widget({ id = "hidden", title = "Hidden" }):set({ t = "tree", model = hidden })
first:select(hidden, "p/1")
first:expand(hidden, "p", false)
-- #313: the first window shows the panel with the keyboard in it.
first:show("panel")
first:focus("panel")
first:flush()

-- The next window: nothing it gets is left over from the first.
local next = testing.start()
next:flush()
local ops = {}
for _, batch in ipairs(next.batches) do
  vim.list_extend(ops, batch)
end
local function find(kind, id)
  for _, op in ipairs(ops) do
    if op.op == kind and (id == nil or op.id == id) then
      return op
    end
  end
end

-- Everything the first window has, the next has too, the same but for
-- handler ids (each send makes new ones): whatever a widget, tree or status
-- item gains later, a resend that leaves it out fails here.
local function without_handlers(v)
  if type(v) ~= "table" then
    return v
  end
  if v["$fn"] then
    return "$fn"
  end
  local out = {}
  for k, x in pairs(v) do
    out[k] = without_handlers(x)
  end
  return out
end
for _, what in ipairs({ "widgets", "trees", "status" }) do
  eq(without_handlers(next[what]), without_handlers(first[what]), what)
end
eq(next.widgets.panel and next.widgets.panel.title, "Panel", "the panel")
-- The next window hasn't shown the panel, and has the keyboard in its
-- editor (#313).
eq({ panel.visible, panel.focused }, { false, false }, "the panel's visible and focused")
assert(next.trees.panel, "the panel's tree")
eq(next.status.count and next.status.count.text[1][1], "3 items", "the status item")
local layout = find("layout")
eq(layout and layout.left, { "panel" }, "the layout")
local theme = find("theme")
assert(theme and theme.groups.ResendIcon, "the highlight groups: " .. vim.inspect(theme))

local changes = {}
for _, op in ipairs(ops) do
  if op.op == "model" and op.id == tree.id then
    for _, c in ipairs(op.changes) do
      changes[#changes + 1] = c
    end
  end
end
local function keys(items)
  return vim.tbl_map(function(i)
    return i.key
  end, items)
end
local summary = {}
for _, c in ipairs(changes) do
  if c.k == "set" then
    summary[#summary + 1] = "set " .. table.concat(keys(c.items), ",")
  elseif c.k == "children" then
    summary[#summary + 1] = "children " .. c.parent .. " " .. table.concat(keys(c.items), ",")
  elseif c.k == "expand" then
    summary[#summary + 1] = "expand " .. c.key .. " " .. tostring(c.expanded)
  elseif c.k == "current" then
    summary[#summary + 1] = "current " .. c.key
  end
end
eq(summary, {
  "set a,b,c",
  "children a a/1,a/2",
  "expand a true",
  "children b b/1",
  "expand b false",
  "current a/1",
}, "the tree, as the window had it")

-- The selected row comes back (#297), but not by opening a node the user
-- closed to hide it.
eq(next:selected(tree), "a/2", "the selected row")
eq(next:selected(hidden), nil, "a hidden selected row")
assert(not hidden:is_expanded("p"), "the closed node stays closed")

local text_sent
for _, op in ipairs(ops) do
  if op.op == "model" and op.id == text.id then
    text_sent = op.changes[1]
  end
end
eq(text_sent, { k = "set_text", text = "some text" }, "the text model")

-- The model goes before the tree that shows it, the widget before the
-- layout that places it.
local function index(kind, id)
  for i, op in ipairs(ops) do
    if op.op == kind and (id == nil or op.id == id) then
      return i
    end
  end
end
assert(index("model", tree.id) < index("tree", "panel"), "model before tree")
assert(index("widget", "panel") < index("layout"), "widget before layout")

print("ok")
