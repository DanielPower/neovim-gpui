-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.debug_panel_disable).
if vim.g.loaded_debug_panel or vim.g.debug_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_debug_panel = true
require("debug_panel").setup(vim.g.debug_panel)
