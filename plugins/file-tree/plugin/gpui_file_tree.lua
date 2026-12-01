-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.gpui_file_tree_disable).
if vim.g.loaded_gpui_file_tree or vim.g.gpui_file_tree_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_gpui_file_tree = true
require("gpui.file_tree").setup(vim.g.gpui_file_tree)
