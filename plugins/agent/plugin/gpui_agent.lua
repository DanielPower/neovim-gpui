-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.gpui_agent_disable).
if vim.g.loaded_gpui_agent or vim.g.gpui_agent_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_gpui_agent = true
require("gpui.agent").setup(vim.g.gpui_agent)
