-- Which windows are the editor's own: not floats, and not external windows
-- (a buffer a widget shows in a dock). Exported through
-- require("neovim_gpui") as is_normal_win and normal_win.

local M = {}

--- Whether `win` is a normal window: valid, not a float (`relative` is
--- empty) and not an external window. An external window's `relative` is
--- empty too, so both are checked.
---@param win integer?
---@return boolean
function M.is_normal_win(win)
  if not win or not vim.api.nvim_win_is_valid(win) then
    return false
  end
  local cfg = vim.api.nvim_win_get_config(win)
  return cfg.relative == "" and not cfg.external
end

-- The normal window last left in each tab page, by tab handle. A normal
-- window being left was the last normal one entered; remembering it as
-- it's left covers entering a float in the same turn.
local last = {}
local group = vim.api.nvim_create_augroup("neovim_gpui.win", { clear = true })
vim.api.nvim_create_autocmd("WinLeave", {
  group = group,
  callback = function()
    local win = vim.api.nvim_get_current_win()
    if M.is_normal_win(win) then
      last[vim.api.nvim_win_get_tabpage(win)] = win
    end
  end,
})
-- TabClosed names the tab by number, not handle: drop every closed one.
vim.api.nvim_create_autocmd("TabClosed", {
  group = group,
  callback = function()
    for tab in pairs(last) do
      if not vim.api.nvim_tabpage_is_valid(tab) then
        last[tab] = nil
      end
    end
  end,
})

--- The normal window to act on in tab page `tab` (the current one by
--- default): the current window if it's normal and in that tab, else the
--- last normal window entered there, else the tab's first normal window.
--- Nil if the tab has none.
---@param tab integer?
---@return integer?
function M.normal_win(tab)
  if not tab or tab == 0 then
    tab = vim.api.nvim_get_current_tabpage()
  end
  local cur = vim.api.nvim_tabpage_get_win(tab)
  if M.is_normal_win(cur) then
    return cur
  end
  local prev = last[tab]
  if M.is_normal_win(prev) and vim.api.nvim_win_get_tabpage(prev) == tab then
    return prev
  end
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
    if M.is_normal_win(w) then
      return w
    end
  end
end

return M
