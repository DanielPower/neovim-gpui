_G._neovim_gpui_scroll = {}

function _neovim_gpui_scroll.window(...)
local win, n, chan, method = ...
if not vim.api.nvim_win_is_valid(win) then
  vim.rpcnotify(chan, method, win, false, n, 0, 0, 0, -1, false)
  return 0
end
local key = vim.keycode(n > 0 and "<C-e>" or "<C-y>")
local done, notified = 0, false
-- With 'smoothscroll' and 'wrap', <C-e> scrolls a screen row, not a line,
-- and Neovim redraws the window rather than moving its rows: the GUI keeps
-- the rows that scroll out itself, and counts the ends in rows.
local by_rows = vim.wo[win].smoothscroll and vim.wo[win].wrap
vim.api.nvim_win_call(win, function()
  local start = vim.fn.winsaveview()
  -- Scrolled sideways, the cursor dragged along onto a line too short to
  -- reach the left edge would make Neovim scroll sideways to show it (and
  -- redraw the whole window). So let it sit past the end of lines while
  -- scrolling, then put it on the nearest line that does reach.
  local keep = not vim.wo.wrap and start.leftcol > 0
  local ve = vim.api.nvim_get_option_value("virtualedit", { scope = "local" })
  if keep then vim.cmd("noautocmd setlocal virtualedit=all") end
  for _ = 1, math.abs(n) do
    local before = vim.fn.winsaveview()
    vim.cmd("normal! " .. key)
    local after = vim.fn.winsaveview()
    if after.topline == before.topline and after.topfill == before.topfill
      and (after.skipcol or 0) == (before.skipcol or 0) then
      break
    end
    done = done + 1
  end
  if not keep then return end
  -- Show the rows scrolled first, in a redraw of their own: moving the
  -- cursor below may move the window sideways, which redraws every line
  -- instead of scrolling them.
  done = n > 0 and done or -done
  vim.rpcnotify(chan, method, win, false, n, done, 0, 0, -1, false, by_rows)
  notified = true
  vim.cmd("redraw")
  local view = vim.fn.winsaveview()
  local so = math.min(vim.api.nvim_get_option_value("scrolloff", {}),
    math.floor((vim.api.nvim_win_get_height(0) - 1) / 2))
  local bottom, last = vim.fn.line("w$"), vim.fn.line("$")
  local lo = view.topline == 1 and 1 or view.topline + so
  local hi = bottom == last and last or bottom - so
  local best, best_width
  for d = 0, math.max(hi - lo, 0) do
    for _, l in ipairs({ view.lnum + d, view.lnum - d }) do
      if l >= lo and l <= hi and vim.fn.foldclosed(l) == -1 then
        local width = vim.fn.strdisplaywidth(vim.fn.getline(l))
        if width > start.leftcol then
          best, best_width = l, width
          goto found
        end
      end
    end
  end
  ::found::
  local vcol = vim.fn.virtcol(".") - 1
  vim.cmd("noautocmd setlocal virtualedit=" .. ve)
  if best then
    vcol = math.min(math.max(vcol, start.leftcol), best_width - 1)
  else
    -- None does: the end of the nearest line in view.
    best = math.min(math.max(view.lnum, lo), math.max(hi, lo))
    vcol = vim.fn.strdisplaywidth(vim.fn.getline(best)) - 1
  end
  vim.api.nvim_win_set_cursor(0, { best, math.max(vim.fn.virtcol2col(0, best, vcol + 1) - 1, 0) })
  -- Have Neovim bring the cursor into view now (wincol does), so any move
  -- sideways is known before the redraw.
  vim.fn.wincol()
  local now = vim.fn.winsaveview()
  if now.leftcol ~= start.leftcol then
    -- No line in view reaches that far: it had to move sideways after all.
    -- Say so before the redraw, which the GUI slides across.
    vim.cmd("normal! 99999zl")
    local max = vim.fn.winsaveview().leftcol
    vim.fn.winrestview(now)
    vim.rpcnotify(chan, method, win, true, 0, now.leftcol - start.leftcol,
      vim.fn.getwininfo(win)[1].textoff, now.leftcol, max, true)
  end
end)
if not notified then
  done = n > 0 and done or -done
  -- Before the redraw that shows it, so the GUI knows those rows are ours.
  vim.rpcnotify(chan, method, win, false, n, done, 0, 0, -1, false, by_rows)
end
return done
end

function _neovim_gpui_scroll.sideways(...)
local win, n, chan, method = ...
if not vim.api.nvim_win_is_valid(win) then
  vim.rpcnotify(chan, method, win, true, n, 0, 0, 0, -1, false)
  return { 0, 0, 0, 0 }
end
local done, leftcol, max = 0, 0, 0
-- Anything else pending is drawn first, in a redraw of its own, so the next
-- one is only this scroll.
vim.cmd("redraw")
vim.api.nvim_win_call(win, function()
  if vim.wo.wrap then return end
  local before = vim.fn.winsaveview().leftcol
  if n ~= 0 then
    vim.cmd("normal! " .. math.abs(n) .. (n > 0 and "zl" or "zh"))
  end
  local view = vim.fn.winsaveview()
  leftcol = view.leftcol
  done = leftcol - before
  -- How far it could go: `zl` stops at the end of the cursor line.
  vim.cmd("normal! 99999zl")
  max = vim.fn.winsaveview().leftcol
  vim.fn.winrestview(view)
end)
local textoff = vim.fn.getwininfo(win)[1].textoff
-- Say exactly how far it moved, then redraw it right away, so the GUI knows
-- which redraw is the scroll (and the grid as it was before).
vim.rpcnotify(chan, method, win, true, n, done, textoff, leftcol, max, false)
if done ~= 0 then vim.cmd("redraw") end
return { done, textoff, leftcol, max }
end
