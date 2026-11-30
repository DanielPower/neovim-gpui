-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.problems_panel_disable).
if vim.g.loaded_problems_panel or vim.g.problems_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_problems_panel = true
require("problems_panel").setup(vim.g.problems_panel)
