-- shot: crop=window docks=right file=plugins/file-tree/lua/file_tree/init.lua scheme=tokyonight-day
-- The README's second screenshot: a light theme, the outline panel and the
-- command line with completion.
vim.opt.rtp:append(vim.fs.joinpath(vim.fn.getcwd(), "plugins", "outline-panel"))
vim.g.neovim_gpui = { layout = { right = { "outline" } } }
vim.o.cursorline = true
function _G.after_show()
  vim.cmd("normal! 95Gzt3j")
  vim.defer_fn(function()
    vim.api.nvim_input(":colorscheme tokyo<Tab>")
  end, 1500)
end
