-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.gpui_lsp_status_disable).
if vim.g.loaded_gpui_lsp_status or vim.g.gpui_lsp_status_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_gpui_lsp_status = true
require("gpui.lsp_status").setup(vim.g.gpui_lsp_status)
