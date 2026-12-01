-- Set up with defaults in neovim-gpui, unless the user's config already did
-- (or asked us not to with vim.g.gpui_tests_disable).
if vim.g.loaded_gpui_tests or vim.g.gpui_tests_disable or not vim.g.neovim_gpui_running then
  return
end
vim.g.loaded_gpui_tests = true
require("gpui.tests").setup(vim.g.gpui_tests)
