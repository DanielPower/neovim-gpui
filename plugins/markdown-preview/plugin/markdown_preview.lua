-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.markdown_preview_disable).
if vim.g.loaded_markdown_preview or vim.g.markdown_preview_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_markdown_preview = true
require("markdown_preview").setup(vim.g.markdown_preview)
