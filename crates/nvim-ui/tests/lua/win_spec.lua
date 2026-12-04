-- is_normal_win and normal_win: which windows are the editor's own.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/win_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local W = require("neovim_gpui.win")
local api = vim.api

local failures = 0
local function test(name, fn)
  local ok, err = pcall(fn)
  if not ok then
    failures = failures + 1
    io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
  end
end

local function eq(a, b, what)
  if a ~= b then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

local function float(enter)
  return api.nvim_open_win(api.nvim_create_buf(false, true), enter or false, {
    relative = "editor", row = 1, col = 1, width = 10, height = 2,
  })
end

-- Headless Neovim can't open an external window, so make a split report
-- what Neovim reports for one: an empty `relative` and `external = true`.
local external = {}
local get_config = api.nvim_win_get_config
api.nvim_win_get_config = function(win)
  local cfg = get_config(win)
  if external[win == 0 and api.nvim_get_current_win() or win] then
    cfg.external = true
  end
  return cfg
end
local function external_win()
  vim.cmd("new")
  local win = api.nvim_get_current_win()
  external[win] = true
  vim.cmd("wincmd p")
  return win
end

-- A fresh tab page with one normal window.
local function fresh()
  vim.cmd("tabnew")
  return api.nvim_get_current_tabpage(), api.nvim_get_current_win()
end

test("a normal split is normal", function()
  local _, first = fresh()
  vim.cmd("vsplit")
  eq(W.is_normal_win(first), true, "first")
  eq(W.is_normal_win(api.nvim_get_current_win()), true, "split")
end)

test("a float is not", function()
  fresh()
  local f = float()
  eq(W.is_normal_win(f), false)
  api.nvim_win_close(f, true)
end)

test("an external window is not", function()
  fresh()
  eq(W.is_normal_win(external_win()), false)
end)

test("nil, a closed window and an invalid handle are not", function()
  fresh()
  vim.cmd("split")
  local win = api.nvim_get_current_win()
  vim.cmd("close")
  eq(W.is_normal_win(nil), false, "nil")
  eq(W.is_normal_win(win), false, "closed")
  eq(W.is_normal_win(99999), false, "invalid")
end)

test("normal_win is the current window when it's normal", function()
  local tab, first = fresh()
  vim.cmd("vsplit")
  local cur = api.nvim_get_current_win()
  eq(W.normal_win(), cur, "default tab")
  eq(W.normal_win(0), cur, "tab 0")
  eq(W.normal_win(tab), cur, "tab handle")
  api.nvim_set_current_win(first)
  eq(W.normal_win(), first, "after moving")
end)

test("normal_win is the last normal window entered while a float has focus", function()
  local _, first = fresh()
  vim.cmd("vsplit")
  local second = api.nvim_get_current_win()
  api.nvim_set_current_win(first)
  api.nvim_set_current_win(second)
  local f = float(true)
  eq(api.nvim_get_current_win(), f)
  eq(W.normal_win(), second, "the split left for the float, not the first")
  api.nvim_win_close(f, true)
end)

test("normal_win skips an external window for the last normal one", function()
  local _, first = fresh()
  vim.cmd("vsplit")
  local second = api.nvim_get_current_win()
  local ext = external_win()
  api.nvim_set_current_win(second)
  api.nvim_set_current_win(ext)
  eq(W.normal_win(), second)
  -- Leaving the external window doesn't make it the last normal one.
  local f = float(true)
  eq(W.normal_win(), second, "after a float from the external window")
  api.nvim_win_close(f, true)
  api.nvim_set_current_win(first)
  eq(W.normal_win(), first)
end)

test("normal_win is the first normal window if none was entered in the tab", function()
  -- A float entered without the split ever being left (WinLeave never
  -- fired in this tab): the first window, not the one the cursor was in.
  fresh()
  vim.cmd("noautocmd vsplit")
  vim.cmd("noautocmd wincmd l")
  local left, right = unpack(api.nvim_tabpage_list_wins(0))
  eq(api.nvim_get_current_win(), right)
  local f = api.nvim_open_win(api.nvim_create_buf(false, true), false, {
    relative = "editor", row = 1, col = 1, width = 10, height = 2, noautocmd = true,
  })
  vim.cmd("noautocmd call nvim_set_current_win(" .. f .. ")")
  eq(api.nvim_get_current_win(), f)
  eq(W.normal_win(), left)
  api.nvim_win_close(f, true)
end)

test("normal_win looks at the tab it's given, not the current one", function()
  local tab, first = fresh()
  fresh()
  eq(W.normal_win(tab), first)
end)

test("a normal window left in another tab isn't the answer here", function()
  local _, other = fresh()
  local tab = fresh()
  local f = float(true)
  local got = W.normal_win()
  eq(got ~= other, true, "not the other tab's window")
  eq(api.nvim_win_get_tabpage(got), tab)
  api.nvim_win_close(f, true)
end)

test("normal_win is nil in a tab with no normal window", function()
  local _, win = fresh()
  external[win] = true
  eq(W.normal_win(), nil)
  external[win] = nil
end)

if failures > 0 then
  io.stderr:write(failures .. " failed\n")
  os.exit(1)
end
print("win_spec: ok")
