-- The terminal panel without the GUI. Run from the repository's root:
--   nvim --headless --clean -l plugins/test/terminal/terminal_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local ID = "terminal"
local term = require("gpui.terminal")

local function step(what)
  print("  " .. what)
end
local function tabs()
  local tv = t:find(ID, { t = "tab_view" })
  return tv and tv.items or {}
end

term.setup({ shell = { "sh" } })

step("showing the panel starts a terminal")
t:show(ID)
t:wait(function()
  return #term.list() == 1 and #tabs() == 1
end)
assert(plain(tabs()[1].label) == "sh", vim.inspect(tabs()))

step("new terminals are tabs, and the newest is active")
local b2 = term.new({ cmd = { "sh" }, name = "two" })
t:wait(function()
  return #tabs() == 2
end)
assert(t:find(ID, { t = "tab_view" }).active == tostring(b2))

step("next and previous go round")
term.step(1)
assert(t:find(ID, { t = "tab_view" }).active == tostring(term.list()[1].buf))
term.step(-1)
assert(t:find(ID, { t = "tab_view" }).active == tostring(b2))

step("a program that exits closes its tab")
term.new({ cmd = { "sh", "-c", "exit 0" } })
t:wait(function()
  return #term.list() == 2 and #tabs() == 2
end)

step("unless it should stay: then the tab says how it went")
local b4 = term.new({ cmd = { "sh", "-c", "exit 3" }, name = "fails", close_on_exit = false })
t:wait(function()
  for _, it in ipairs(tabs()) do
    if it.key == tostring(b4) and it.icon == "circle-x" then
      return true
    end
  end
end)
assert(vim.api.nvim_buf_is_valid(b4))

step("closing a tab kills its terminal")
t:close_tab(ID, tostring(b4))
t:wait(function()
  return #tabs() == 2
end)
assert(not vim.api.nvim_buf_is_valid(b4))

step("wiping a terminal's buffer elsewhere drops its tab")
vim.api.nvim_buf_delete(b2, { force = true })
t:wait(function()
  return #tabs() == 1
end)

step("closing the last one hides the panel")
term.close()
t:wait(function()
  return #term.list() == 0
end)

print("ok")
