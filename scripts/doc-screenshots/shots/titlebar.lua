-- shot: crop=window docks=left,bottom file=crates/app/src/editor.rs
-- The title bar holding status items, with the docks and two splits.
shot_layout({
  left = { "file-tree", "git-explorer" },
  bottom = { "terminal-panel", "problems-panel" },
  titlebar = {
    left = { "project", "branch-picker", "tabpages" },
    center = { "title" },
    right = { "problems-panel", "docks" },
  },
})
local plugins = vim.fs.joinpath(vim.fn.getcwd(), "plugins")
for _, name in ipairs({ "file-tree", "git-explorer", "terminal-panel", "branch-picker", "problems-panel" }) do
  vim.opt.rtp:append(vim.fs.joinpath(plugins, name))
end
vim.o.shell = "bash"
vim.o.wrap = false
vim.o.cursorline = true
function _G.after_show()
  vim.cmd("normal! 412Gzt5j")
  vim.cmd("vsplit plugins/file-tree/lua/file_tree/init.lua")
  vim.cmd("normal! 84Gzt")
  vim.cmd("wincmd =")
  vim.cmd("tabnew Cargo.toml")
  vim.cmd("tabprevious")
  vim.defer_fn(function()
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
      if vim.bo[buf].buftype == "terminal" then
        vim.fn.chansend(vim.bo[buf].channel, "PS1='$ '; clear; git log --oneline -6\n")
      end
    end
  end, 1000)
end
