-- shot: crop=window docks=right file=lua/gpui/file_tree/init.lua scheme=tokyonight-day
-- The README's second screenshot: a light theme, the outline panel and the
-- command line with completion.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.outline").setup()
shot_layout({ right = { "outline" } })
vim.o.cursorline = true
function _G.after_show()
  vim.cmd("normal! 95Gzt3j")
  vim.defer_fn(function()
    vim.api.nvim_input(":colorscheme tokyo<Tab>")
  end, 1500)
end
