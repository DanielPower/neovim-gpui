-- Keeping a restored session's splits in proportion (#184).
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/proportions_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local P = require("neovim_gpui.proportions")

local failures = 0
local function test(name, fn)
  local ok, err = pcall(fn)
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

local function leaf(win, w, h, fixw, fixh)
  return { kind = "leaf", win = win, w = w, h = h, fixw = fixw or false, fixh = fixh or false }
end
local function row(...) return { kind = "row", children = { ... } } end
local function col(...) return { kind = "col", children = { ... } } end

local function widths(out, wins)
  local got = {}
  for i, win in ipairs(wins) do got[i] = out[win].w end
  return got
end
local function heights(out, wins)
  local got = {}
  for i, win in ipairs(wins) do got[i] = out[win].h end
  return got
end
local function sum(list)
  local s = 0
  for _, n in ipairs(list) do s = s + n end
  return s
end

test("share rounds to whole cells that add up, largest remainders first", function()
  eq(P.share({ 66, 66, 65 }, 158), { 53, 53, 52 })
  eq(P.share({ 66, 66, 65 }, 197), { 66, 66, 65 })
  eq(P.share({ 1, 1, 1 }, 10), { 4, 3, 3 })
  eq(P.share({ 0, 0 }, 5), { 3, 2 })
  for total = 3, 300, 7 do
    eq(sum(P.share({ 66, 66, 65 }, total)), total, "total " .. total)
    eq(sum(P.share({ 30, 1, 120, 7 }, total)), total, "total " .. total)
  end
end)

test("share keeps every part at least a cell while there's room", function()
  eq(P.share({ 100, 1, 1 }, 10), { 8, 1, 1 })
  eq(P.share({ 1, 1 }, 1), { 1, 0 })
end)

test("three equal splits saved at 199 columns come back even at 160 and 120", function()
  -- 199 columns: 197 of text, 2 separators.
  local l = row(leaf(1, 66, 40), leaf(2, 66, 40), leaf(3, 65, 40))
  local out = P.scale(l, 160 - 199, 0)
  eq(widths(out, { 1, 2, 3 }), { 53, 53, 52 })
  eq(heights(out, { 1, 2, 3 }), { 40, 40, 40 })
  eq(widths(P.scale(l, 120 - 199, 0), { 1, 2, 3 }), { 40, 39, 39 })
  -- Back up from 160 (as [53, 53, 52]) to 199.
  local small = row(leaf(1, 53, 40), leaf(2, 53, 40), leaf(3, 52, 40))
  eq(widths(P.scale(small, 39, 0), { 1, 2, 3 }), { 66, 66, 65 })
end)

test("stacked splits share the rows", function()
  local l = col(leaf(1, 80, 30), leaf(2, 80, 10))
  local out = P.scale(l, 0, -20)
  eq(heights(out, { 1, 2 }), { 15, 5 })
  eq(widths(out, { 1, 2 }), { 80, 80 })
end)

test("nested splits scale on both axes", function()
  -- | 1 | 2 |
  -- |   |---|
  -- |   | 3 |
  local l = row(leaf(1, 99, 41), col(leaf(2, 100, 20), leaf(3, 100, 20)))
  local out = P.scale(l, -100, 20)
  eq(widths(out, { 1, 2, 3 }), { 49, 50, 50 })
  eq(heights(out, { 1, 2, 3 }), { 61, 30, 30 })
  -- The column's windows all take the row's change in height, its own
  -- split shares it.
  local deep = col(row(leaf(1, 40, 10), leaf(2, 39, 10)), leaf(3, 80, 10))
  out = P.scale(deep, 80, 10)
  eq(widths(out, { 1, 2, 3 }), { 81, 78, 160 })
  eq(heights(out, { 1, 2, 3 }), { 15, 15, 15 })
end)

test("fixed-width and fixed-height windows keep their size", function()
  local l = row(leaf(1, 30, 40, true), leaf(2, 100, 40), leaf(3, 66, 40), leaf(4, 40, 40, true))
  local out = P.scale(l, -39, 0)
  eq(widths(out, { 1, 2, 3, 4 }), { 30, 77, 50, 40 })
  local stack = col(leaf(1, 80, 10, false, true), leaf(2, 80, 30))
  eq(heights(P.scale(stack, 0, 10), { 1, 2 }), { 10, 40 })
  -- A column is fixed in width if any of its windows is, a row only if
  -- all are.
  local nested = row(col(leaf(1, 30, 10, true), leaf(2, 30, 10)), leaf(3, 100, 21))
  eq(widths(P.scale(nested, 20, 0), { 1, 2, 3 }), { 30, 30, 120 })
  -- All fixed: they all share it, as Neovim does.
  local all = row(leaf(1, 50, 10, true), leaf(2, 50, 10, true))
  eq(widths(P.scale(all, 20, 0), { 1, 2 }), { 60, 60 })
end)

-- Applying them to real windows is tested against `nvim --embed`, which
-- can be resized (crates/nvim-ui/tests/embed.rs).

-- A tab page whose windows changed before it was entered is left as
-- Neovim lays it out: the old sizes no longer fit it.
test("a tab page changed before it's entered is left alone", function()
  local api = vim.api
  local function widths(tab)
    local got = {}
    for i, win in ipairs(api.nvim_tabpage_list_wins(tab)) do
      got[i] = api.nvim_win_get_width(win)
    end
    return got
  end
  local function run(armed)
    vim.cmd("silent! tabonly")
    vim.cmd("silent! only")
    vim.o.columns = 100
    vim.cmd("tabnew | vsplit | vsplit | wincmd =")
    local tab = api.nvim_get_current_tabpage()
    vim.cmd("tabfirst")
    if armed then P.arm() end
    vim.o.columns = 140
    if armed then P.finish() end
    api.nvim_win_close(api.nvim_tabpage_list_wins(tab)[3], true)
    vim.cmd("tabnext 2")
    return widths(tab)
  end
  eq(run(true), run(false), "as Neovim has it")
end)

if failures > 0 then
  io.stderr:write(failures .. " failed\n")
  os.exit(1)
end
print("proportions_spec: ok")
