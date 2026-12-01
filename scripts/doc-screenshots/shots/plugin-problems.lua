-- shot: crop=window rect=0,512,640,260 docks=bottom file=lua/gpui/problems/init.lua
-- plugins/README.md: the problems panel, fed by a namespace of our own.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.problems").setup()
shot_layout({ bottom = { "problems" } })
vim.o.wrap = false
function _G.after_show()
  local ns = vim.api.nvim_create_namespace("doc-shot")
  local S = vim.diagnostic.severity
  vim.diagnostic.set(ns, 0, {
    { lnum = 41, col = 8, severity = S.ERROR, source = "lua_ls", message = "Undefined global `widgt`." },
    { lnum = 118, col = 2, severity = S.WARN, source = "lua_ls", message = "Unused local `old`." },
    { lnum = 260, col = 10, severity = S.INFO, source = "lua_ls", message = "Missing parameter documentation." },
  })
  vim.cmd("vsplit lua/gpui/tasks/init.lua")
  vim.diagnostic.set(ns, 0, {
    { lnum = 88, col = 4, severity = S.WARN, source = "luacheck", message = "line is too long (142 > 120)" },
  })
  require("gpui.problems").focus()
end
