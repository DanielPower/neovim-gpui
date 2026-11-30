-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.task_panel_disable).
if vim.g.loaded_task_panel or vim.g.task_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_task_panel = true
require("task_panel").setup(vim.g.task_panel)
