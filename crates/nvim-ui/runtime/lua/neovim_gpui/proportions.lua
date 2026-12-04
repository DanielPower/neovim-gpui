-- Keeping a restored session's splits in proportion (#184).
--
-- Neovim starts at the size the window had last time (#210), and a session
-- loaded at startup (`-S`, `source Session.vim` at VimEnter, a session
-- plugin) lays its windows out for that size. When the window manager then
-- gives the window another size, Neovim gives the whole difference to the
-- rightmost (or bottom) window, where a terminal Neovim, started at the
-- real size, would have kept the session's proportions.
--
-- So for that one resize the app calls `arm()` first, which notes every
-- tab page's layout, and `finish()` once Neovim has the new size. Each
-- window's width and height are then scaled from what they were, the way
-- the session's own `resize` commands would have sized them at the new
-- size: in proportion, except that 'winfixwidth' and 'winfixheight'
-- windows keep theirs while the others share the rest. The current tab
-- page is scaled as soon as Neovim has resized (in VimResized, before it
-- redraws); the others when they are next entered, since Neovim resizes a
-- tab page's windows only then.

local M = {}

local api = vim.api

-- A tab page's layout: { kind = "leaf", win, w, h, fixw, fixh }, or
-- { kind = "row" | "col", children }, from winlayout().
local function read(tab)
  local function node(l)
    if l[1] == "leaf" then
      local win = l[2]
      return {
        kind = "leaf",
        win = win,
        w = api.nvim_win_get_width(win),
        h = api.nvim_win_get_height(win),
        fixw = vim.wo[win].winfixwidth,
        fixh = vim.wo[win].winfixheight,
      }
    end
    local children = {}
    for i, c in ipairs(l[2]) do
      children[i] = node(c)
    end
    return { kind = l[1], children = children }
  end
  return node(vim.fn.winlayout(api.nvim_tabpage_get_number(tab)))
end
M._read = read

-- Whether `node` lays its children out along `axis` ("w": side by side).
local function along(node, axis)
  return (node.kind == "row") == (axis == "w")
end

-- Whether `node` keeps its size along `axis`, as Neovim decides it
-- (frame_fixed_width/height): a window with 'winfixwidth' (or height); a
-- frame whose children are all fixed side by side, or any is fixed across.
local function fixed(node, axis)
  if node.kind == "leaf" then
    if axis == "w" then return node.fixw end
    return node.fixh
  end
  local is_along = along(node, axis)
  for _, c in ipairs(node.children) do
    local f = fixed(c, axis)
    if is_along and not f then return false end
    if not is_along and f then return true end
  end
  return is_along
end

-- The text size of `node` along `axis`, leaving out the separators and
-- status lines between its children, which a resize doesn't change. Across
-- its children, it's the first one's: they all change by the same amount.
local function size(node, axis)
  if node.kind == "leaf" then return node[axis] end
  if not along(node, axis) then return size(node.children[1], axis) end
  local sum = 0
  for _, c in ipairs(node.children) do
    sum = sum + size(c, axis)
  end
  return sum
end

--- Share `total` among parts in proportion to `sizes`, in whole cells that
--- add up to `total`: each gets the whole part of its share, and what's
--- left goes one each to the largest remainders (the earliest on a tie).
--- No part gets less than 1 while there's room for it.
function M.share(sizes, total)
  local n, sum = #sizes, 0
  for _, s in ipairs(sizes) do
    sum = sum + s
  end
  local out, rest = {}, {}
  local given = 0
  for i, s in ipairs(sizes) do
    local exact = sum > 0 and s * total / sum or total / n
    out[i] = math.floor(exact)
    rest[i] = exact - out[i]
    given = given + out[i]
  end
  local order = {}
  for i = 1, n do
    order[i] = i
  end
  table.sort(order, function(a, b)
    if rest[a] ~= rest[b] then return rest[a] > rest[b] end
    return a < b
  end)
  for k = 1, total - given do
    local i = order[(k - 1) % n + 1]
    out[i] = out[i] + 1
  end
  -- Too small a share rounds down to nothing: take a cell from the
  -- largest part for it, while that leaves the largest more than one.
  for i = 1, n do
    if out[i] < 1 then
      local big = 1
      for j = 2, n do
        if out[j] > out[big] then big = j end
      end
      if out[big] <= 1 then break end
      out[big] = out[big] - 1
      out[i] = out[i] + 1
    end
  end
  return out
end

-- Grow (or shrink) `node` by `delta` along `axis`, writing each window's
-- new size into `out[win][axis]`.
local function scale(node, axis, delta, out)
  if node.kind == "leaf" then
    out[node.win] = out[node.win] or {}
    out[node.win][axis] = math.max(1, node[axis] + delta)
    return
  end
  if not along(node, axis) then
    for _, c in ipairs(node.children) do
      scale(c, axis, delta, out)
    end
    return
  end
  -- The children that aren't fixed share the change in proportion; if
  -- they all are, they all share it, as Neovim does.
  local flex, sizes, total = {}, {}, delta
  for i, c in ipairs(node.children) do
    if not fixed(c, axis) then
      flex[#flex + 1] = i
    end
  end
  if #flex == 0 then
    for i = 1, #node.children do
      flex[i] = i
    end
  end
  for k, i in ipairs(flex) do
    sizes[k] = size(node.children[i], axis)
    total = total + sizes[k]
  end
  local shares = M.share(sizes, math.max(total, 0))
  local new = {}
  for k, i in ipairs(flex) do
    new[i] = shares[k]
  end
  for i, c in ipairs(node.children) do
    local old = size(c, axis)
    scale(c, axis, (new[i] or old) - old, out)
  end
end

--- Each window's new size when `layout` (as read from a tab page) grows by
--- `dw` columns and `dh` rows: `{ [win] = { w = w, h = h } }`.
function M.scale(layout, dw, dh)
  local out = {}
  scale(layout, "w", dw, out)
  scale(layout, "h", dh, out)
  return out
end

-- The windows of `layout`, in order.
local function leaves(node, list)
  list = list or {}
  if node.kind == "leaf" then
    list[#list + 1] = node.win
  else
    for _, c in ipairs(node.children) do
      leaves(c, list)
    end
  end
  return list
end

-- Whether two layouts are the same windows split the same way.
local function same_shape(a, b)
  if a.kind ~= b.kind then return false end
  if a.kind == "leaf" then return a.win == b.win end
  if #a.children ~= #b.children then return false end
  for i, c in ipairs(a.children) do
    if not same_shape(c, b.children[i]) then return false end
  end
  return true
end

--- Scale `tab`'s windows from `old`, the layout it had before the resize,
--- to the size it has now. Nothing if its windows changed since.
function M.apply(tab, old)
  if not api.nvim_tabpage_is_valid(tab) then return end
  local now = read(tab)
  if not same_shape(old, now) then return end
  local dw, dh = size(now, "w") - size(old, "w"), size(now, "h") - size(old, "h")
  if dw == 0 and dh == 0 then return end
  local want = M.scale(old, dw, dh)
  local wins = leaves(old)
  -- Each change takes from or gives to the windows beside it, so a second
  -- pass puts back what the first one moved (as winrestcmd() does).
  for _ = 1, 2 do
    for _, win in ipairs(wins) do
      local w = want[win]
      if api.nvim_win_get_width(win) ~= w.w then
        pcall(api.nvim_win_set_width, win, w.w)
      end
      if api.nvim_win_get_height(win) ~= w.h then
        pcall(api.nvim_win_set_height, win, w.h)
      end
    end
  end
end

-- Tab pages still to scale, with their layouts from before: [tab] = layout.
local pending = {}
local group = api.nvim_create_augroup("neovim_gpui_proportions", { clear = true })

local function scale_current()
  local tab = api.nvim_get_current_tabpage()
  local old = pending[tab]
  pending[tab] = nil
  if old then
    M.apply(tab, old)
  end
  -- Tab pages closed meanwhile are never entered.
  for t in pairs(pending) do
    if not api.nvim_tabpage_is_valid(t) then
      pending[t] = nil
    end
  end
  if next(pending) == nil then
    api.nvim_clear_autocmds({ group = group })
  end
end

--- Note every tab page's layout before the resize the app is about to ask
--- for, and scale the current one once Neovim has resized.
function M.arm()
  pending = {}
  api.nvim_clear_autocmds({ group = group })
  for _, tab in ipairs(api.nvim_list_tabpages()) do
    pending[tab] = read(tab)
  end
  api.nvim_create_autocmd("VimResized", { group = group, once = true, callback = scale_current })
end

--- The resize has been answered: scale the current tab page if VimResized
--- didn't (Neovim had nothing to change), and the others when entered.
function M.finish()
  api.nvim_clear_autocmds({ group = group })
  scale_current()
  if next(pending) ~= nil then
    api.nvim_create_autocmd("TabEnter", { group = group, callback = scale_current })
  end
end

return M
