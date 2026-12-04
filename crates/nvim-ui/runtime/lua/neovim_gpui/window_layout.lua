-- Sent whole over RPC, so it can't require neovim_gpui.win: the test
-- below is "not is_normal_win" written out. Keep the two the same.
local layout, floats = {}, false
for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
  local config = vim.api.nvim_win_get_config(win)
  if config.relative ~= "" or config.external then
    floats = true
    pcall(vim.api.nvim_win_set_config, win, {})
  else
    local pos = vim.api.nvim_win_get_position(win)
    layout[#layout + 1] = { win, pos[1], pos[2] }
  end
end
-- A float keeps its grid even without ext_multigrid (see
-- renew_window_grids); a full redraw has Neovim send it all again, and
-- sends the new positions now.
if floats then vim.cmd("redraw!") end
return layout
