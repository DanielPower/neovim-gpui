-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.file_tree_disable).
if vim.g.loaded_file_tree or vim.g.file_tree_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_file_tree = true
require("file_tree").setup(vim.g.file_tree)
