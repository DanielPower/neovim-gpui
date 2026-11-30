-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.registers_panel_disable).
if vim.g.loaded_registers_panel or vim.g.registers_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_registers_panel = true
require("registers_panel").setup(vim.g.registers_panel)
