-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.agent_panel_disable).
if vim.g.loaded_agent_panel or vim.g.agent_panel_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_agent_panel = true
require("agent_panel").setup(vim.g.agent_panel)
