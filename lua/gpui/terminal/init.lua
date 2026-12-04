-- Terminals in a dock (the bottom one by default), like VS Code's terminal
-- panel. Each is a Neovim :terminal buffer, so Normal mode, search, yanking
-- into registers and macros all work in its scrollback; the panel only
-- decides where it shows. Several terminals are tabs: down the right side
-- when the panel is wide, along the top when it's narrow.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api

local config = {
  -- The shell to start (a string or a list), by default 'shell'.
  shell = nil,
  -- Toggles the panel from any mode, like VS Code's Ctrl+`: shows and
  -- focuses the terminal, or hides the panel when the terminal has focus.
  -- false for no mapping.
  toggle_key = "<C-`>",
  -- Go to Terminal mode (typing goes to the shell) when the cursor enters
  -- the terminal.
  start_insert = true,
  -- A plain click in the terminal keeps typing going to the shell, rather
  -- than dropping to Normal mode as Neovim does; dragging or double-clicking
  -- still selects text in Normal mode.
  click_keeps_terminal_mode = true,
  -- Close a terminal's tab when its process exits.
  close_on_exit = true,
  -- With tabs on the right once the panel is this wide (pixels); narrower,
  -- they go along the top. true or false to always use one or the other.
  vertical_tabs = "auto",
  vertical_min_width = 560,
}

local gui -- require("neovim_gpui")
local widget
local terms = {} -- { { buf = , name = } } in tab order
local active -- buf of the selected terminal
local title_timer

local VIEW = "term"

local function index_of(buf)
  for i, t in ipairs(terms) do
    if t.buf == buf then
      return i
    end
  end
end

-- What a tab is called: the title the program set (OSC 0/2), else its
-- command's name.
local function title(t)
  local term_title = vim.b[t.buf].term_title
  if type(term_title) == "string" and term_title ~= "" and not term_title:match("^term://") then
    return term_title
  end
  return t.name
end

-- Kill a terminal (the selected one by default) and close its tab, asking
-- first while something other than the shell's prompt runs in it, as
-- closing a busy terminal's editor tab does.
local function kill(buf)
  buf = buf or active
  if not buf or not index_of(buf) then
    return
  end
  gui.confirm_stop_terminal(buf, function()
    if index_of(buf) then
      M.close(buf)
    end
  end)
end

local function render()
  if not widget then
    return
  end
  local items = {}
  for _, t in ipairs(terms) do
    t.shown_title = title(t)
    local item = {
      key = tostring(t.buf),
      label = t.shown_title,
      icon = "square-terminal",
      tooltip = t.cmd_text,
    }
    -- Its program exited and the tab stayed (close_on_exit = false): say
    -- how it went.
    if t.exit_code then
      local ok = t.exit_code == 0
      item.icon = ok and "circle-check" or "circle-x"
      item.icon_hl = ok and "gui.ok" or "gui.error"
      item.tooltip = t.cmd_text .. "\n" .. (ok and "Exited" or ("Exited with code " .. t.exit_code))
    end
    items[#items + 1] = item
  end
  local body
  if active and api.nvim_buf_is_valid(active) then
    body = gui.buffer({
      key = VIEW,
      buf = active,
      on_close = function(info)
        -- :q in the terminal hides the panel, like closing it; anything
        -- else (:only, say) leaves the panel as it was.
        if info.current then
          widget:hide()
        else
          render()
        end
      end,
    })
  else
    body = gui.col({
      pad = 8,
      gap = 6,
      grow = true,
      gui.text("No terminals", "gui.muted"),
      gui.row({ gui.button({ label = "New terminal", on_click = function()
        M.new()
      end }) }),
    })
  end
  local vertical = config.vertical_tabs
  if type(vertical) ~= "boolean" then
    -- "auto", or a wrong value setup() warned about.
    vertical = nil
  end
  widget:set(gui.tab_view({
    items = items,
    active = active and tostring(active) or nil,
    vertical = vertical,
    min_width = config.vertical_min_width,
    on_select = function(args)
      M.select(tonumber(args.key))
    end,
    on_close = function(args)
      kill(tonumber(args.key))
    end,
    actions = {
      gui.button({ icon = "plus", tooltip = "New terminal", on_click = function()
        M.new()
      end }),
      gui.button({ icon = "trash-2", tooltip = "Kill terminal", on_click = function()
        kill()
      end }),
    },
    body,
  }))
end

-- Keep tab titles up to date with what the programs set, while showing.
local function watch_titles(on)
  if title_timer then
    title_timer:stop()
    title_timer:close()
    title_timer = nil
  end
  if not on then
    return
  end
  title_timer = vim.uv.new_timer()
  title_timer:start(1000, 1000, vim.schedule_wrap(function()
    for _, t in ipairs(terms) do
      if api.nvim_buf_is_valid(t.buf) and title(t) ~= t.shown_title then
        render()
        return
      end
    end
  end))
end

-- Neovim leaves Terminal mode on a click. Note when a click starts there,
-- and go back once the button is up if it didn't become a selection (a drag
-- or double-click goes to Visual mode). The note lasts one click, so a
-- missed release can't send a later click in Normal mode back.
local function keep_terminal_mode_on_click(buf)
  local clicked_at
  vim.keymap.set("t", "<LeftMouse>", function()
    clicked_at = vim.uv.now()
    -- A program taking mouse events gets the click (and its release)
    -- itself, and Terminal mode carries on.
    vim.schedule(function()
      if api.nvim_get_mode().mode == "t" then
        clicked_at = nil
      end
    end)
    return "<LeftMouse>"
  end, { buf = buf, expr = true, desc = "Click (stays in Terminal mode)" })
  vim.keymap.set({ "n", "x" }, "<LeftRelease>", function()
    local recent = clicked_at and vim.uv.now() - clicked_at < 1500
    clicked_at = nil
    if recent then
      vim.schedule(function()
        if api.nvim_get_current_buf() == buf and api.nvim_get_mode().mode == "nt" then
          vim.cmd.startinsert()
        end
      end)
    end
    return "<LeftRelease>"
  end, { buf = buf, expr = true, desc = "Back to Terminal mode after a click" })
end

local function shell_cmd(cmd)
  cmd = cmd or config.shell or vim.o.shell
  if type(cmd) == "table" and #cmd == 0 then
    cmd = config.shell or vim.o.shell
  end
  return cmd
end

--- Start a terminal in a new tab and focus it.
--- opts: cmd (string or list; the shell by default), cwd (the current
--- directory by default), name (the tab's title until the program sets
--- one), focus (default true), close_on_exit (close its tab when the
--- process exits; the config's close_on_exit by default: false keeps a
--- task's output to read).
function M.new(opts)
  if not widget then
    return
  end
  opts = opts or {}
  local cmd = shell_cmd(opts.cmd)
  local cmd_text = type(cmd) == "table" and table.concat(cmd, " ") or cmd
  local buf = api.nvim_create_buf(false, true)
  local ok, err = pcall(api.nvim_buf_call, buf, function()
    return vim.fn.jobstart(cmd, { cwd = opts.cwd or vim.fn.getcwd(), term = true })
  end)
  if not ok then
    pcall(api.nvim_buf_delete, buf, { force = true })
    say("Terminal", tostring(err), vim.log.levels.ERROR)
    return
  end
  vim.bo[buf].buflisted = false
  if config.click_keeps_terminal_mode then
    keep_terminal_mode_on_click(buf)
  end
  local first = type(cmd) == "table" and cmd[1] or vim.split(cmd, " ", { trimempty = true })[1]
  terms[#terms + 1] = {
    buf = buf,
    name = opts.name or vim.fn.fnamemodify(first or "terminal", ":t"),
    cmd_text = cmd_text,
    close_on_exit = opts.close_on_exit,
  }
  active = buf
  render()
  if opts.focus ~= false then
    widget:focus_view(VIEW)
  end
  return buf
end

--- Show a terminal (by buffer) in the panel.
function M.select(buf)
  if not buf or not index_of(buf) then
    return
  end
  local was_in_terminal = widget:view_win(VIEW) == api.nvim_get_current_win()
  active = buf
  render()
  if was_in_terminal or widget.visible then
    widget:focus_view(VIEW)
  end
end

--- Select the next (or with -1 the previous) terminal.
function M.step(delta)
  local i = index_of(active)
  if not i or #terms < 2 then
    return
  end
  M.select(terms[(i - 1 + delta) % #terms + 1].buf)
end

-- Forget a terminal whose buffer is gone or going: show another one first,
-- so its window isn't closed with it.
local function forget(buf)
  local i = index_of(buf)
  if not i then
    return
  end
  table.remove(terms, i)
  if active == buf then
    local next_term = terms[i] or terms[i - 1]
    active = next_term and next_term.buf or nil
  end
  render()
  if not active then
    widget:hide()
  end
end

--- Kill a terminal (by buffer; the selected one by default) and close its
--- tab. The panel hides after the last one.
function M.close(buf)
  buf = buf or active
  if not buf or not index_of(buf) then
    return
  end
  local in_terminal = widget:view_win(VIEW) == api.nvim_get_current_win()
  forget(buf)
  if api.nvim_buf_is_valid(buf) then
    local chan = vim.bo[buf].channel
    if chan and chan > 0 then
      pcall(vim.fn.jobstop, chan)
    end
    pcall(api.nvim_buf_delete, buf, { force = true })
  end
  if in_terminal and active then
    widget:focus_view(VIEW)
  end
end

--- Show the panel and put the cursor in the terminal, starting one if
--- there are none.
function M.focus()
  if not widget then
    return
  end
  if #terms == 0 then
    M.new()
  else
    widget:focus_view(VIEW)
  end
end

--- Like VS Code's Ctrl+`: hide the panel when the terminal has the cursor,
--- else show it and focus the terminal.
function M.toggle()
  if not widget then
    return
  end
  local win = widget:view_win(VIEW)
  if widget.visible and win and win == api.nvim_get_current_win() then
    if vim.fn.mode() == "t" then
      vim.cmd.stopinsert()
    end
    widget:hide()
  else
    M.focus()
  end
end

--- The terminals, in tab order: { { buf = , name = } }.
function M.list()
  return vim.deepcopy(terms)
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.terminal.setup", config, opts, {
      shell = { "string", "table" },
      toggle_key = { "string", "boolean", values = { false }, strings = true },
      vertical_tabs = { "string", "boolean", values = { "auto", true, false } },
    })
  end
  config = vim.tbl_deep_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  widget = gui.widget({
    id = "terminal",
    title = "Terminal",
    icon = "square-terminal",
    on_show = function()
      watch_titles(true)
      if #terms == 0 then
        M.new({ focus = false })
      end
    end,
    on_hide = function()
      watch_titles(false)
    end,
  })
  render()

  local group = api.nvim_create_augroup("gpui.terminal", { clear = true })
  api.nvim_create_autocmd("TermClose", {
    group = group,
    callback = function(args)
      local i = index_of(args.buf)
      local close = i and terms[i].close_on_exit
      if close == nil then
        close = config.close_on_exit
      end
      if i and close then
        vim.schedule(function()
          M.close(args.buf)
        end)
      elseif i then
        terms[i].exit_code = vim.v.event.status
        vim.schedule(render)
      end
    end,
  })
  -- Someone else wiped a terminal's buffer.
  api.nvim_create_autocmd("BufWipeout", {
    group = group,
    callback = function(args)
      if index_of(args.buf) then
        local buf = args.buf
        vim.schedule(function()
          forget(buf)
        end)
      end
    end,
  })
  if config.start_insert then
    -- Entering its window, or another terminal showing in it.
    api.nvim_create_autocmd({ "WinEnter", "BufEnter" }, {
      group = group,
      callback = function()
        local function in_terminal()
          local win = api.nvim_get_current_win()
          return win == widget:view_win(VIEW) and vim.bo.buftype == "terminal"
        end
        if in_terminal() then
          vim.cmd.startinsert()
          -- Switched from a terminal that was taking keys (its process
          -- just exited, say), Terminal mode ends after this and takes the
          -- startinsert with it; check again once it has.
          vim.defer_fn(function()
            if in_terminal() and api.nvim_get_mode().mode ~= "t" then
              vim.cmd.startinsert()
            end
          end, 20)
        end
      end,
    })
  end
  -- Through a <Plug>, so the app knows the key and it works from the
  -- other panels too, even while typing in one.
  vim.keymap.set({ "n", "i", "t", "x" }, "<Plug>(gpui-terminal-toggle)", M.toggle, { desc = "Toggle the terminal panel" })
  -- Not true, which setup() warned about.
  if type(config.toggle_key) == "string" then
    vim.keymap.set({ "n", "i", "t", "x" }, config.toggle_key, "<Plug>(gpui-terminal-toggle)", { desc = "Toggle the terminal panel" })
  end
  require("gpui.panel_command")("Terminal", {
    widget = widget,
    focus = M.focus,
    subs = {
      new = function(_, rest)
        M.new({ cmd = rest ~= "" and rest or nil })
      end,
      toggle = M.toggle,
      -- Kill the selected terminal (the panel hides after the last one),
      -- asking first while something runs in it.
      kill = function()
        kill()
      end,
      next = function()
        M.step(1)
      end,
      prev = function()
        M.step(-1)
      end,
    },
    desc = "The terminal panel: focus it, or new [cmd], toggle, close, kill (the selected terminal), next, prev",
  })
end

return M
