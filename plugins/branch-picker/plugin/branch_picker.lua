-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.branch_picker_disable).
if vim.g.loaded_branch_picker or vim.g.branch_picker_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_branch_picker = true
require("branch_picker").setup(vim.g.branch_picker)
