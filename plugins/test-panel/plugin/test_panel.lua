-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.test_panel_disable).
if vim.g.loaded_test_panel or vim.g.test_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_test_panel = true
require("test_panel").setup(vim.g.test_panel)
