-- shot: crop=window docks=left,bottom file=crates/app/src/editor.rs
-- The README's screenshot: some of the example plugins, and two splits.
vim.opt.rtp:append(vim.fn.getcwd())
for _, name in ipairs({ "file_tree", "git_explorer", "terminal", "branch_picker", "problems" }) do
  require("gpui." .. name).setup()
end
shot_layout({
  left = { "file-tree", "git-explorer" },
  bottom = { "terminal", "problems" },
  status = { left = { "mode", "branch-picker", "problems" }, right = { "progress", "showcmd", "search", "ruler" } },
})
vim.o.shell = "bash"
vim.o.wrap = false
vim.o.cursorline = true
function _G.after_show()
  vim.cmd("normal! 412Gzt5j")
  vim.cmd("vsplit lua/gpui/file_tree/init.lua")
  vim.cmd("normal! 84Gzt")
  vim.cmd("wincmd =")
  vim.defer_fn(function()
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
      if vim.bo[buf].buftype == "terminal" then
        vim.fn.chansend(vim.bo[buf].channel, "PS1='$ '; clear; git log --oneline -6\n")
      end
    end
  end, 1000)
end
