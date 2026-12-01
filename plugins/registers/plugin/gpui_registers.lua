-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.gpui_registers_disable).
if vim.g.loaded_gpui_registers or vim.g.gpui_registers_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_gpui_registers = true
require("gpui.registers").setup(vim.g.gpui_registers)
