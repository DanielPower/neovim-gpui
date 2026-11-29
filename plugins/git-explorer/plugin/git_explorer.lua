-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.git_explorer_disable).
if vim.g.loaded_git_explorer or vim.g.git_explorer_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_git_explorer = true
require("git_explorer").setup(vim.g.git_explorer)
