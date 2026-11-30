-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.search_panel_disable).
if vim.g.loaded_search_panel or vim.g.search_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_search_panel = true
require("search_panel").setup(vim.g.search_panel)
