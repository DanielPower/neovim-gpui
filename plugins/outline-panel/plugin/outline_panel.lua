-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.outline_panel_disable).
if vim.g.loaded_outline_panel or vim.g.outline_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_outline_panel = true
require("outline_panel").setup(vim.g.outline_panel)
