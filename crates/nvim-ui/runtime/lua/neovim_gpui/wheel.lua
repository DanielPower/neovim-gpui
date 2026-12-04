-- Tells the GUI which wheel keys are mapped in the current mode (#195).
--
-- Over a window the GUI scrolls smoothly itself instead of sending the wheel
-- to Neovim. A wheel mapping (`<ScrollWheelDown>`, `<C-ScrollWheelUp>`, a
-- buffer's own) must still win, as in the TUI, so the GUI sends a mapped
-- wheel to Neovim. It can't ask on each scroll (a trackpad scrolls every
-- frame), and Neovim has no event for a changed mapping, so this tells it
-- when the answer may have changed: after the config has loaded, on a mode
-- change (leaving the command line after `:map`), on entering a buffer, and
-- on CursorHold for the rest. It sends only when the set changes.
local M = {}

-- Every wheel key the GUI can send: each direction with each combination of
-- Ctrl, Shift, Alt and Cmd. `key` is how the GUI names it (modifiers as
-- nvim_input_mouse takes them, then the direction), `lhs` how a mapping does.
local KEYS = {}
do
  local mods = { { "C", "C-" }, { "S", "S-" }, { "A", "A-" }, { "D", "D-" } }
  for combo = 0, 15 do
    local key, prefix = "", ""
    for i, m in ipairs(mods) do
      if bit.band(combo, bit.lshift(1, i - 1)) ~= 0 then
        key, prefix = key .. m[1], prefix .. m[2]
      end
    end
    if key ~= "" then key = key .. "-" end
    for _, dir in ipairs({ { "up", "Up" }, { "down", "Down" }, { "left", "Left" }, { "right", "Right" } }) do
      table.insert(KEYS, { key = key .. dir[1], lhs = "<" .. prefix .. "ScrollWheel" .. dir[2] .. ">" })
    end
  end
end

-- The mapping mode that applies in `mode` (from nvim_get_mode), or nil for
-- one where the GUI keeps its own scrolling (Terminal mode, prompts).
local function map_mode(mode)
  if mode:sub(1, 2) == "no" then return "o" end
  local c = mode:sub(1, 1)
  if c == "n" then return "n" end
  if c == "v" or c == "V" or c == "\22" then return "x" end
  if c == "s" or c == "S" or c == "\19" then return "s" end
  if c == "i" or c == "R" then return "i" end
  if c == "c" then return "c" end
  return nil
end

local chan, method, last, pending

-- The wheel keys mapped now (maparg sees the current buffer's own mappings
-- too), as the GUI names them.
function M.mapped()
  local mode = map_mode(vim.api.nvim_get_mode().mode)
  local keys = {}
  if mode then
    for _, k in ipairs(KEYS) do
      if vim.fn.maparg(k.lhs, mode) ~= "" then table.insert(keys, k.key) end
    end
  end
  return keys
end

-- Tell the GUI, if the set has changed since it was last told.
function M.refresh()
  pending = false
  if not chan then return end
  local keys = M.mapped()
  local sig = table.concat(keys, " ")
  if sig == last then return end
  last = sig
  vim.rpcnotify(chan, method, keys)
end

-- Refresh once the current batch of events is over: a plugin running
-- `:normal` in a loop changes mode many times, and only the last one counts.
local function soon()
  if not pending then
    pending = true
    vim.schedule(M.refresh)
  end
end

-- Start telling the GUI on `channel`, in `group` (the config hook's, which a
-- later run clears). Call after the config has loaded.
function M.setup(channel, notification, group)
  chan, method, last = channel, notification, nil
  vim.api.nvim_create_autocmd({ "ModeChanged", "BufEnter", "CursorHold", "CursorHoldI" }, {
    group = group,
    callback = soon,
  })
  M.refresh()
end

-- Stop telling the GUI: its window has gone.
function M.stop()
  chan = nil
end

return M
