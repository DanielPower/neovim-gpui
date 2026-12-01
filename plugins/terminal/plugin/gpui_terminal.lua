-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.gpui_terminal_disable).
if vim.g.loaded_gpui_terminal or vim.g.gpui_terminal_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_gpui_terminal = true
require("gpui.terminal").setup(vim.g.gpui_terminal)
