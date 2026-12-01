-- shot: crop=right docks=right file=lua/gpui/branch_picker/init.lua
-- plugins/README.md: the outline of a Lua file, from Treesitter.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.outline").setup()
shot_layout({ right = { "outline" } })
vim.o.cursorline = true
function _G.after_show()
  vim.cmd("normal! 60G")
end
