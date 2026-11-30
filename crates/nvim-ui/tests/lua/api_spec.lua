-- The Lua API through neovim_gpui.testing: what plugin authors rely on.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/api_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local t = require("neovim_gpui.testing").start()
local gui = require("neovim_gpui")

local failures = 0
local function test(name, fn)
  local ok, err = xpcall(fn, debug.traceback)
  if not ok then
    failures = failures + 1
    io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
  end
end

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

test("a whole tree given again keeps what the user opened, in Lua too", function()
  local seen = {}
  local tree = gui.tree_model({
    on_expand = function(a)
      seen[#seen + 1] = ("%s %s %s %s"):format(a.key, tostring(a.expanded), a.via, a.item and a.item.text)
    end,
  })
  local function give(badge)
    tree:set({
      {
        key = "2025",
        text = "2025",
        expanded = true,
        children = {
          { key = "2025/1", text = "Day 1", children = { { key = "2025/1/a", badge = badge } } },
          { key = "2025/2", text = "Day 2", children = {} },
        },
      },
      { key = 2024, text = "2024", has_children = true },
    })
  end
  gui.widget({ id = "spec.tree", render = function()
    return gui.tree({ model = tree })
  end })
  give({ gui.dot("gui.ok") })
  eq(t:outline(tree), { "2025", "  2025/1", "  2025/2", "2024" })
  t:expand(tree, "2025/1")
  give({ gui.dot("gui.error") })
  eq(t:outline(tree), { "2025", "  2025/1", "    2025/1/a", "  2025/2", "2024" })
  t:expand(tree, "2025", false)
  give({ gui.dot("gui.error") })
  eq(t:outline(tree), { "2025", "2024" })
  assert(not tree:is_expanded("2025") and tree:is_expanded("2025/1"))
  eq(seen, { "2025/1 true user Day 1", "2025 false user 2025" })
  -- get(), parent(), and a number key as a string.
  eq(tree:get("2025/1/a").badge, { { dot = true, hl = "gui.error" } })
  eq(tree:parent("2025/1/a"), "2025/1")
  eq(tree:get(2024).text, "2024")
  eq(tree:parent("2025"), nil)
  -- An unloaded node with no load function gets no children.
  t:expand(tree, 2024)
  eq(t:outline(tree), { "2025", "2024" })
end)

test("reveal works out the path, or takes one for nodes not loaded yet", function()
  local tree = gui.tree_model({
    load = function(key, done)
      done({ { key = key .. "/x", has_children = true }, { key = key .. "/y" } })
    end,
  })
  gui.widget({ id = "spec.reveal", render = function()
    return gui.tree({ model = tree })
  end })
  tree:set({ { key = "r", has_children = true } })
  tree:reveal("r/x/y", { path = { "r", "r/x" } })
  local reveal = t:ops("model")
  local last = reveal[#reveal].changes
  eq(last[#last], { k = "reveal", key = "r/x/y", path = { "r", "r/x" } })
  -- The GUI then loads r and r/x; once Lua has them, the path is known.
  t:expand(tree, "r")
  t:expand(tree, "r/x")
  tree:reveal("r/x/y")
  reveal = t:ops("model")
  last = reveal[#reveal].changes
  eq(last[#last].path, { "r", "r/x" })
end)

test("handlers get the item, and menus can be made per item", function()
  local list = gui.list_model()
  local got = {}
  list:set({ { key = 1, text = "one", kind = "year" }, { key = "d1", text = "Day 1", kind = "day" } })
  gui.widget({ id = "spec.list", render = function()
    return gui.list({
      model = list,
      on_open = function(a)
        got[#got + 1] = "open " .. a.key .. " " .. a.item.text .. " " .. a.via
      end,
      on_select = function(a)
        got[#got + 1] = "select " .. a.item.text
      end,
      menu = function(a)
        if a.item.kind ~= "day" then
          return {}
        end
        return { { label = "Test", on_click = function(x)
          got[#got + 1] = "test " .. x.item.text
        end }, { label = "Run", disabled = true } }
      end,
    })
  end })
  t:open(list, "d1")
  eq(#t:menu(list, 1), 0)
  local menu = t:menu(list, "d1")
  eq({ menu[1].label, menu[2].label, menu[2].disabled }, { "Test", "Run", true })
  t:menu_click(list, "d1", "Test")
  eq(got, { "select Day 1", "open d1 Day 1 key", "test Day 1" })
end)

test("buttons and selects: pressed, keys, values as given", function()
  local mode, runs = 2, 0
  local w
  w = gui.widget({ id = "spec.buttons", render = function()
    return gui.row({
      wrap = true,
      gui.button({ icon = "play", tooltip = "Run", key = "r", on_click = function()
        runs = runs + 1
      end }),
      gui.button({ label = "Test on save", pressed = mode == 2 }),
      gui.select({
        key = "m",
        value = mode,
        items = { { value = 1, label = "Host" }, { value = 2, label = "Container", icon = "container" } },
        on_change = function(v)
          mode = v
          w:render()
        end,
      }),
    })
  end })
  assert(t:key("spec.buttons", "r"))
  eq(runs, 1)
  t:click("spec.buttons", { tooltip = "Run" })
  eq(runs, 2)
  local sel = t:find("spec.buttons", { t = "select" })
  eq(sel.value, "2")
  eq(sel.items[2].value, "2")
  assert(t:find("spec.buttons", { label = "Test on save" }).pressed)
  assert(t:key("spec.buttons", "m"))
  eq(mode, 1) -- a number again, and the key wrapped around
  t:choose("spec.buttons", nil, 2)
  eq(mode, 2)
  assert(not t:key("spec.buttons", "z"))
  eq(t:find("spec.buttons", { t = "row" }).wrap, true)
end)

test("logs coalesce appends and send their limit", function()
  local log = gui.log_model({ max_lines = 50 })
  log:append("a\n")
  log:append("\27[31mb")
  log:append("")
  local ops = t:ops("model")
  local mine = vim.tbl_filter(function(op)
    return op.id == log.id
  end, ops)
  eq(mine[#mine].changes, { { k = "log_max", max = 50 }, { k = "log", text = "a\n\27[31mb" } })
  log:set("x\n")
  ops = t:ops("model")
  eq(ops[#ops].changes, { { k = "log_clear" }, { k = "log", text = "x\n" } })
end)

test("badge chunks: icons and dots", function()
  local w = gui.widget({ id = "spec.badge" })
  w:set(gui.badge({ text = { { "2", "gui.muted" }, gui.icon("star", "gui.warn"), gui.dot("gui.ok") } }))
  eq(t:tree("spec.badge").text, {
    { "2", "gui.muted" },
    { icon = "star", hl = "gui.warn" },
    { dot = true, hl = "gui.ok" },
  })
end)

if failures > 0 then
  os.exit(1)
end
print("ok")
