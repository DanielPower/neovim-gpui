-- The selected completion item's documentation, beside the completion menu.
--
-- With 'completeopt' containing "popup", Neovim shows the selected item's
-- `info` in a float next to the menu, but only for a menu it draws itself:
-- with ext_popupmenu (the GUI draws the menu) it leaves that to the UI. The
-- GUI reports where it drew the menu (nvim_ui_pum_set_bounds, then
-- `bounds()` here), and this module keeps a float with the info beside it:
-- to the right of the menu, or to the left when there's more room there,
-- level with its top (its bottom when the menu opens above the cursor).
-- The text is shown as markdown, as LSP documentation is, and the GUI draws
-- it in the hover docs' smaller font.

local api = vim.api

local M = {}

-- Where the menu is (cells of the global grid), the info to show, the float.
local bounds, info, win, buf
local pending = false
-- Tells the GUI a new float is completion docs (see `_setup`).
local report = function(_) end

-- Widest and tallest the float gets, in cells; less room hides it.
local MAX_WIDTH, MAX_HEIGHT, MIN_WIDTH = 80, 20, 10

local function wants_popup()
  local cot = api.nvim_get_option_value("completeopt", {})
  return ("," .. cot .. ","):find(",popup,", 1, true) ~= nil
end

local function close()
  if win and api.nvim_win_is_valid(win) then
    pcall(api.nvim_win_close, win, true)
  end
  win = nil
end

local function lines_of(text)
  local lines = vim.split(text:gsub("\r", ""), "\n", { plain = true })
  while #lines > 0 and lines[1]:match("^%s*$") do
    table.remove(lines, 1)
  end
  while #lines > 0 and lines[#lines]:match("^%s*$") do
    table.remove(lines)
  end
  return lines
end

local function show()
  pending = false
  if not info or info == "" or not bounds or vim.fn.pumvisible() == 0 or not wants_popup() then
    close()
    return
  end
  local lines = lines_of(info)
  if #lines == 0 then
    close()
    return
  end
  local text_w = 0
  for _, l in ipairs(lines) do
    text_w = math.max(text_w, vim.fn.strdisplaywidth(l))
  end
  local b = bounds
  local columns, rows = vim.o.columns, vim.o.lines - vim.o.cmdheight
  local right = columns - (b.col + b.width)
  local left = b.col
  local room = math.min(math.max(right, left), MAX_WIDTH)
  if room < MIN_WIDTH then
    close()
    return
  end
  local width = math.min(text_w, room)
  local on_right = right >= width or right >= left
  -- The menu opens above the cursor when there's no room below it.
  local cursor_row = vim.fn.screenrow() - 1
  local above = b.row < cursor_row
  local height_room = above and (b.row + b.height) or (rows - b.row)
  if height_room < 1 then
    close()
    return
  end
  local config = {
    relative = "editor",
    anchor = (above and "S" or "N") .. (on_right and "W" or "E"),
    row = above and (b.row + b.height) or b.row,
    col = on_right and (b.col + b.width) or b.col,
    width = width,
    height = math.min(#lines, MAX_HEIGHT, height_room),
  }
  if not (buf and api.nvim_buf_is_valid(buf)) then
    buf = api.nvim_create_buf(false, true)
    vim.bo[buf].bufhidden = "wipe"
    vim.bo[buf].filetype = "markdown"
    pcall(vim.treesitter.start, buf, "markdown")
  end
  vim.bo[buf].modifiable = true
  api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  local fresh = not (win and api.nvim_win_is_valid(win))
  if fresh then
    win = api.nvim_open_win(buf, false, vim.tbl_extend("force", config, {
      style = "minimal",
      border = "none",
      focusable = false,
      noautocmd = true,
    }))
    local wo = vim.wo[win]
    wo.wrap = true
    wo.linebreak = true
    wo.breakindent = true
    wo.smoothscroll = true
    wo.foldenable = false
    wo.conceallevel = 2
    wo.concealcursor = "n"
  else
    api.nvim_win_set_config(win, config)
    api.nvim_win_set_cursor(win, { 1, 0 })
    vim.fn.win_execute(win, "normal! zt")
  end
  -- Wrapped and concealed, the text may take more or fewer rows.
  -- Long docs stop counting at the most rows we'd show.
  local most = math.min(MAX_HEIGHT, height_room)
  local ok, h = pcall(api.nvim_win_text_height, win, { max_height = most })
  if ok and h.all ~= config.height then
    config.height = math.max(1, math.min(h.all, most))
    api.nvim_win_set_config(win, config)
  end
  if fresh then
    report(win)
  end
end

-- Show (or hide) after the event, outside its textlock.
local function later()
  if not pending then
    pending = true
    vim.schedule(show)
  end
end

--- The GUI drew the completion menu here (cells of the global grid).
function M.bounds(width, height, row, col)
  bounds = { width = width, height = height, row = row, col = col }
  later()
end

--- `on_open(win)` is called for each new docs float.
function M._setup(on_open)
  report = on_open
  local group = api.nvim_create_augroup("neovim_gpui.pum", { clear = true })
  api.nvim_create_autocmd("CompleteChanged", {
    group = group,
    callback = function()
      local item = vim.v.event.completed_item or {}
      info = type(item.info) == "string" and item.info or nil
      later()
    end,
  })
  api.nvim_create_autocmd({ "CompleteDone", "InsertLeave" }, {
    group = group,
    callback = function()
      -- The bounds stay: the GUI sends them again only when they change.
      info = nil
      later()
    end,
  })
end

return M
