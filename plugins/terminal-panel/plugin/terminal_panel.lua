-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.terminal_panel_disable).
if vim.g.loaded_terminal_panel or vim.g.terminal_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_terminal_panel = true
require("terminal_panel").setup(vim.g.terminal_panel)
