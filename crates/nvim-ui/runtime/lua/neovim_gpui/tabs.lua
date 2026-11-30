-- Buffer tabs for each window (split), like VS Code's editor groups.
--
-- Each non-floating window keeps a list of the buffers opened in it, in
-- w:neovim_gpui_tabs. The list grows as buffers are shown in the window
-- (:edit, :buffer, a picker...) and shrinks when a tab is closed or a buffer
-- deleted. The GUI draws the list as a tab strip above the window, in room
-- it makes by moving the window down (the winbar stays yours), and sends
-- clicks and drags back here as calls, so tabs work from keymaps and plugins
-- too.
--
-- Turn them off with vim.g.neovim_gpui = { tabs = false }.

local M = {}

local api = vim.api
local VAR = "neovim_gpui_tabs"
-- The winbar earlier versions reserved for the strip; cleared where a
-- session or a moved window still has it.
local OLD_WINBAR = "%#Normal# "

local mru = {} -- win -> buffers, most recently shown last

local function config()
  local g = vim.g.neovim_gpui
  return type(g) == "table" and g or {}
end

function M.enabled()
  return config().tabs ~= false
end

-- Floats and external windows (a buffer shown in a dock) don't get tabs.
local function is_split(win)
  if not api.nvim_win_is_valid(win) then
    return false
  end
  local c = api.nvim_win_get_config(win)
  return c.relative == "" and not c.external
end

-- Buffers that get a tab: anything shown in a split except the quickfix
-- list and prompts, and except the empty buffer left when the last tab of
-- the last window closes.
local function eligible(buf)
  if not api.nvim_buf_is_valid(buf) then
    return false
  end
  local bt = vim.bo[buf].buftype
  if bt == "quickfix" or bt == "prompt" then
    return false
  end
  if vim.b[buf].neovim_gpui_placeholder then
    if api.nvim_buf_get_name(buf) == "" and not vim.bo[buf].modified then
      return false
    end
    vim.b[buf].neovim_gpui_placeholder = nil
  end
  return true
end

--- The buffers with tabs in `win` (default: the current window), in order.
function M.list(win)
  win = win or api.nvim_get_current_win()
  local ok, l = pcall(api.nvim_win_get_var, win, VAR)
  return ok and type(l) == "table" and l or {}
end

local function set_list(win, l)
  if api.nvim_win_is_valid(win) then
    api.nvim_win_set_var(win, VAR, l)
  end
end

local function index_of(l, buf)
  for i, b in ipairs(l) do
    if b == buf then
      return i
    end
  end
end

local function touch(win, buf)
  local m = mru[win] or {}
  local i = index_of(m, buf)
  if i then
    table.remove(m, i)
  end
  m[#m + 1] = buf
  mru[win] = m
end

local function listed_elsewhere(buf, win)
  for _, w in ipairs(api.nvim_list_wins()) do
    if w ~= win and is_split(w) and index_of(M.list(w), buf) then
      return true
    end
  end
  return false
end

-- Add the window's current buffer to its list, after the tab that was
-- showing before (like VS Code opens a file next to the active one).
local function add_current(win)
  if not is_split(win) then
    return
  end
  local buf = api.nvim_win_get_buf(win)
  local l = M.list(win)
  if eligible(buf) and not index_of(l, buf) then
    local prev = mru[win] and mru[win][#mru[win]]
    local at = prev and index_of(l, prev)
    table.insert(l, at and at + 1 or #l + 1, buf)
    set_list(win, l)
  end
  touch(win, buf)
end

local pending = false
local sync

local function schedule_sync()
  if not pending then
    pending = true
    vim.schedule(function()
      pending = false
      sync()
    end)
  end
end

---------------------------------------------------------------------------
-- What the GUI draws
---------------------------------------------------------------------------

local devicons_ok, devicons
local function icon_for(name)
  if devicons_ok == nil then
    devicons_ok, devicons = pcall(require, "nvim-web-devicons")
  end
  if devicons_ok and name ~= "" then
    return devicons.get_icon(vim.fs.basename(name), vim.fn.fnamemodify(name, ":e"), { default = true })
  end
end

local function title(buf)
  local name = api.nvim_buf_get_name(buf)
  local bt = vim.bo[buf].buftype
  if bt == "terminal" then
    local t = vim.b[buf].term_title
    return (t and t ~= "") and t or "Terminal", ""
  elseif name == "" then
    return "[No Name]", ""
  elseif bt == "help" then
    return vim.fn.fnamemodify(name, ":t:r") .. " (help)", ""
  end
  return vim.fs.basename(name), vim.fn.fnamemodify(name, ":~:.:h")
end

-- Folders whose files get a label on their tabs when the tab page works in
-- another one (git worktrees of one repo, say), longest first.
local roots = {}

local function root_of(path)
  for _, r in ipairs(roots) do
    if path == r.path or vim.startswith(path, r.path .. "/") then
      return r
    end
  end
end

--- Label the tabs of files under these folders (`{ [path] = label }`)
--- when the tab page's working directory is in another of them, so that
--- `main.rs` from two checkouts can be told apart.
function M.set_roots(map)
  roots = {}
  for path, label in pairs(map or {}) do
    roots[#roots + 1] = { path = vim.fs.normalize(path), label = label }
  end
  table.sort(roots, function(a, b)
    return #a.path > #b.path
  end)
  schedule_sync()
end

--- Send the tabs again (after changing `t:neovim_gpui_label`, say).
function M.refresh()
  schedule_sync()
end

sync = function()
  if not M.enabled() then
    return
  end
  local gui = require("neovim_gpui")
  local cur = api.nvim_get_current_win()
  local wins = {}
  for _, win in ipairs(api.nvim_tabpage_list_wins(0)) do
    if is_split(win) then
      if vim.wo[win].winbar == OLD_WINBAR then
        vim.wo[win].winbar = ""
      end
      add_current(win)
      local l = {}
      for _, b in ipairs(M.list(win)) do
        if eligible(b) then
          l[#l + 1] = b
        end
      end
      set_list(win, l)
      wins[#wins + 1] = { win = win, bufs = l }
    end
  end
  -- Two tabs called main.rs get their folders as a hint.
  local count = {}
  for _, w in ipairs(wins) do
    for _, b in ipairs(w.bufs) do
      local t = title(b)
      count[t] = (count[t] or 0) + 1
    end
  end
  local here = #roots > 0 and root_of(vim.fs.normalize(vim.fn.getcwd())) or nil
  local out = {}
  for _, w in ipairs(wins) do
    local tabs = {}
    for _, b in ipairs(w.bufs) do
      local t, dir = title(b)
      local icon, icon_hl = icon_for(api.nvim_buf_get_name(b))
      local desc = count[t] > 1 and dir ~= "." and dir or nil
      if #roots > 0 and vim.bo[b].buftype == "" then
        local r = root_of(vim.fs.normalize(api.nvim_buf_get_name(b)))
        if r and r ~= here then
          desc = r.label
        end
      end
      tabs[#tabs + 1] = {
        buf = b,
        name = t,
        desc = desc,
        tooltip = vim.fn.fnamemodify(api.nvim_buf_get_name(b), ":~:."),
        modified = vim.bo[b].modified,
        icon = icon,
        icon_hl = icon_hl,
      }
      if icon_hl then
        gui._use_group(icon_hl)
      end
    end
    out[#out + 1] = { win = w.win, active = api.nvim_win_get_buf(w.win), tabs = tabs }
  end
  local labels = {}
  for _, tp in ipairs(api.nvim_list_tabpages()) do
    local label = vim.t[tp].neovim_gpui_label
    if type(label) == "string" and label ~= "" then
      labels[#labels + 1] = { tab = tp, label = label }
    end
  end
  gui._send({ op = "tabs", current = cur, wins = out, labels = labels })
end

---------------------------------------------------------------------------
-- Changing tabs
---------------------------------------------------------------------------

local function remove_everywhere(buf)
  for _, win in ipairs(api.nvim_list_wins()) do
    local l = M.list(win)
    local i = index_of(l, buf)
    if i then
      table.remove(l, i)
      set_list(win, l)
    end
    if mru[win] then
      local j = index_of(mru[win], buf)
      if j then
        table.remove(mru[win], j)
      end
    end
  end
end

-- Take `buf` out of `win`'s list. If the window was showing it, show the
-- tab used before it; with no tabs left, close the window (or, if it's the
-- last one, show an empty buffer).
local function remove(win, buf)
  local l = M.list(win)
  local i = index_of(l, buf)
  if i then
    table.remove(l, i)
    set_list(win, l)
  end
  if mru[win] then
    local j = index_of(mru[win], buf)
    if j then
      table.remove(mru[win], j)
    end
  end
  if not api.nvim_win_is_valid(win) or api.nvim_win_get_buf(win) ~= buf then
    return
  end
  local next_buf
  for k = #(mru[win] or {}), 1, -1 do
    if index_of(l, mru[win][k]) then
      next_buf = mru[win][k]
      break
    end
  end
  next_buf = next_buf or l[i] or l[i - 1]
  if next_buf then
    api.nvim_win_set_buf(win, next_buf)
    return
  end
  local splits = vim.tbl_filter(is_split, api.nvim_tabpage_list_wins(api.nvim_win_get_tabpage(win)))
  if #splits > 1 then
    api.nvim_win_close(win, true)
  elseif #api.nvim_list_tabpages() > 1 then
    vim.cmd("tabclose " .. api.nvim_tabpage_get_number(api.nvim_win_get_tabpage(win)))
  else
    local empty = api.nvim_create_buf(true, false)
    vim.b[empty].neovim_gpui_placeholder = true
    api.nvim_win_set_buf(win, empty)
  end
end

-- Forget a buffer no tab shows any more, unless the user keeps buffers
-- (tabs_close = "hide").
local function drop_if_unused(buf, force)
  if config().tabs_close == "hide" or not api.nvim_buf_is_valid(buf) then
    return
  end
  if listed_elsewhere(buf) or #vim.fn.win_findbuf(buf) > 0 then
    return
  end
  pcall(vim.cmd, ("silent %dbdelete%s"):format(buf, force and "!" or ""))
end

--- Close the tab of `buf` (default: the current buffer) in `win` (default:
--- the current window). Unsaved changes to a buffer no other tab shows ask
--- whether to save first.
function M.close(buf, win)
  win = win or api.nvim_get_current_win()
  buf = buf or api.nvim_win_get_buf(win)
  local function finish(force)
    remove(win, buf)
    drop_if_unused(buf, force)
    schedule_sync()
  end
  local bt = vim.bo[buf].buftype
  if vim.bo[buf].modified and (bt == "" or bt == "acwrite") and not listed_elsewhere(buf, win) then
    local name = title(buf)
    vim.ui.select({ "Save", "Don't save", "Cancel" }, {
      prompt = ("Save changes to %s?"):format(name),
    }, function(choice)
      if choice == "Save" then
        local function write(name)
          local ok, err = pcall(api.nvim_buf_call, buf, function()
            vim.cmd(name and ("write " .. vim.fn.fnameescape(name)) or "write")
          end)
          if ok and not vim.bo[buf].modified then
            finish(false)
          elseif not ok then
            vim.notify(tostring(err), vim.log.levels.ERROR)
          end
        end
        if api.nvim_buf_get_name(buf) == "" then
          vim.ui.input({ prompt = "Save as: ", completion = "file" }, function(name)
            if name and name ~= "" then
              write(name)
            end
          end)
        else
          write()
        end
      elseif choice == "Don't save" then
        finish(true)
      end
    end)
  else
    finish(bt == "terminal")
  end
end

--- Show the tab of `buf` in `win`.
function M.select(buf, win)
  win = win or api.nvim_get_current_win()
  if api.nvim_win_is_valid(win) and api.nvim_buf_is_valid(buf) then
    api.nvim_set_current_win(win)
    api.nvim_win_set_buf(win, buf)
  end
end

local function step(delta)
  local win = api.nvim_get_current_win()
  local l = M.list(win)
  local i = index_of(l, api.nvim_win_get_buf(win))
  if i and #l > 1 then
    M.select(l[(i - 1 + delta) % #l + 1], win)
  end
end

--- The next or previous tab in the current window, wrapping around.
function M.next()
  step(1)
end
function M.prev()
  step(-1)
end

--- Move the tab of `buf` from window `from` to position `index` (1-based)
--- of window `to`'s strip; the same window reorders it.
function M.move(buf, from, to, index)
  if not api.nvim_win_is_valid(to) then
    return
  end
  local l = M.list(to)
  local old = index_of(l, buf)
  if old then
    table.remove(l, old)
    if from == to and old < index then
      index = index - 1
    end
  end
  index = math.max(1, math.min(index, #l + 1))
  table.insert(l, index, buf)
  set_list(to, l)
  if from ~= to then
    touch(to, buf)
    api.nvim_win_set_buf(to, buf)
    api.nvim_set_current_win(to)
    if api.nvim_win_is_valid(from) then
      remove(from, buf)
    end
  else
    M.select(buf, to)
  end
  schedule_sync()
end

--- Move the tab of `buf` from window `from` to the current window of tab
--- page number `tabnr` (as `:tabnext` counts them), and go there.
function M.to_tabpage(buf, from, tabnr)
  local page = api.nvim_list_tabpages()[tabnr]
  if not page or not api.nvim_buf_is_valid(buf) then
    return
  end
  local to = api.nvim_tabpage_get_win(page)
  if to == from then
    return
  end
  M.move(buf, from, to, #M.list(to) + 1)
end

--- Open `buf` in a new split beside window `target`: dir is "left",
--- "right", "above" or "below". The tab moves there from window `from`,
--- unless it's the only tab of the window being split.
function M.split(buf, from, target, dir)
  if not api.nvim_win_is_valid(target) or not api.nvim_buf_is_valid(buf) then
    return
  end
  local new = api.nvim_open_win(buf, true, { split = dir, win = target })
  set_list(new, { buf })
  touch(new, buf)
  if api.nvim_win_is_valid(from) and not (from == target and #M.list(from) <= 1) then
    remove(from, buf)
  end
  schedule_sync()
end

--- Close every tab in `win` but the one of `buf`.
function M.close_others(buf, win)
  win = win or api.nvim_get_current_win()
  for _, b in ipairs(vim.deepcopy(M.list(win))) do
    if b ~= buf then
      M.close(b, win)
    end
  end
end

---------------------------------------------------------------------------
-- Moving a tab to another window of the app (another Neovim)
---------------------------------------------------------------------------

--- What another Neovim needs to take over `buf`: its file, view, and if it
--- has unsaved changes, its text and undo history (in a temporary undo
--- file). Or { error = ... } for buffers that can't move.
function M._export(buf)
  if not api.nvim_buf_is_valid(buf) then
    return { error = "That buffer is gone" }
  end
  local bt = vim.bo[buf].buftype
  if bt ~= "" and bt ~= "acwrite" then
    return { error = "Only file tabs can move to another window" }
  end
  local name = api.nvim_buf_get_name(buf)
  local out = {
    path = name ~= "" and name or nil,
    filetype = vim.bo[buf].filetype,
    cwd = vim.fn.getcwd(),
  }
  local win = vim.fn.bufwinid(buf)
  if win ~= -1 then
    out.view = api.nvim_win_call(win, vim.fn.winsaveview)
  end
  if vim.bo[buf].modified or not out.path then
    out.lines = api.nvim_buf_get_lines(buf, 0, -1, false)
    local undo = vim.fn.tempname()
    local ok = pcall(api.nvim_buf_call, buf, function()
      vim.cmd("silent wundo! " .. vim.fn.fnameescape(undo))
    end)
    out.undofile = ok and undo or nil
  end
  return out
end

--- The tab moved to another window: let go of the buffer (and its swap
--- file, so the other Neovim can open it).
function M._release(buf)
  if not api.nvim_buf_is_valid(buf) then
    return
  end
  for _, win in ipairs(api.nvim_list_wins()) do
    if index_of(M.list(win), buf) or api.nvim_win_get_buf(win) == buf then
      remove(win, buf)
    end
  end
  pcall(vim.cmd, ("silent bwipeout! %d"):format(buf))
  schedule_sync()
end

-- An empty, unnamed, unchanged buffer: what a new window starts with.
local function is_blank(buf)
  return api.nvim_buf_is_valid(buf)
    and api.nvim_buf_get_name(buf) == ""
    and vim.bo[buf].buftype == ""
    and not vim.bo[buf].modified
    and api.nvim_buf_line_count(buf) == 1
    and api.nvim_buf_get_lines(buf, 0, 1, false)[1] == ""
end

--- Take over a buffer another window exported (see _export). `action` is
--- { kind = "move", win, index } or { kind = "split", win, dir }, or nil for
--- the current window.
function M._import(data, action)
  if action == vim.NIL then
    action = nil
  end
  local function run()
    local buf
    if data.path then
      -- Relative to our folder, as `:edit` would name it.
      buf = vim.fn.bufadd(vim.fn.fnamemodify(data.path, ":."))
      vim.bo[buf].buflisted = true
      if vim.b[buf].neovim_gpui_borrowed then
        -- Open read-only while the other window had it: now it's ours.
        vim.b[buf].neovim_gpui_borrowed = nil
        api.nvim_buf_call(buf, function()
          vim.cmd("silent edit!")
        end)
        vim.bo[buf].readonly = false
      end
      vim.fn.bufload(buf)
    else
      buf = api.nvim_create_buf(true, false)
    end
    if data.lines then
      -- Put the unsaved text back without an undo step of its own, then
      -- the undo history, which matches that text.
      local levels = vim.bo[buf].undolevels
      vim.bo[buf].undolevels = -1
      api.nvim_buf_set_lines(buf, 0, -1, false, data.lines)
      vim.bo[buf].undolevels = levels
      if data.undofile then
        api.nvim_buf_call(buf, function()
          pcall(vim.cmd, "silent rundo " .. vim.fn.fnameescape(data.undofile))
        end)
        os.remove(data.undofile)
      end
    end
    if data.filetype and data.filetype ~= "" and vim.bo[buf].filetype == "" then
      vim.bo[buf].filetype = data.filetype
    end
    local win
    if action and action.kind == "split" and api.nvim_win_is_valid(action.win) then
      M.split(buf, -1, action.win, action.dir)
      win = api.nvim_get_current_win()
    else
      win = action and action.win and api.nvim_win_is_valid(action.win) and action.win
        or api.nvim_get_current_win()
      local prev = api.nvim_win_get_buf(win)
      M.move(buf, -1, win, action and action.index or 1e6)
      -- A new window's empty buffer makes way.
      if prev ~= buf and is_blank(prev) then
        remove(win, prev)
        pcall(vim.cmd, ("silent bwipeout %d"):format(prev))
      end
    end
    if data.view then
      api.nvim_win_call(win, function()
        vim.fn.winrestview(data.view)
      end)
    end
    schedule_sync()
  end
  if vim.v.vim_did_enter == 1 then
    run()
  else
    api.nvim_create_autocmd("VimEnter", {
      once = true,
      callback = function()
        vim.schedule(run)
      end,
    })
  end
end

-- Another window of this app has the file open: a sibling Neovim, started
-- by the same parent.
local function from_sibling(pid)
  if not pid or pid == 0 then
    return false
  end
  local ok, other = pcall(api.nvim_get_proc, pid)
  local ok2, me = pcall(api.nvim_get_proc, vim.fn.getpid())
  return ok and ok2 and other and me and other.ppid == me.ppid and pid ~= vim.fn.getpid()
end

-- From the GUI: what the user did to a tab.
function M._action(action, buf, win, a, b)
  if action == "select" then
    M.select(buf, win)
  elseif action == "close" then
    M.close(buf, win)
  elseif action == "close_others" then
    M.close_others(buf, win)
  elseif action == "move" then
    M.move(buf, win, a, b)
  elseif action == "split" then
    M.split(buf, win, a, b)
  elseif action == "to_layout" then
    M.to_tabpage(buf, win, a)
  end
end

---------------------------------------------------------------------------
-- Keeping the lists
---------------------------------------------------------------------------

function M._setup()
  local group = api.nvim_create_augroup("neovim_gpui_tabs", { clear = true })
  local function on(events, fn)
    api.nvim_create_autocmd(events, {
      group = group,
      callback = function(args)
        if M.enabled() then
          fn(args)
        end
      end,
    })
  end
  on({ "BufWinEnter", "BufEnter" }, function()
    add_current(api.nvim_get_current_win())
    schedule_sync()
  end)
  on({ "BufDelete", "BufWipeout" }, function(args)
    remove_everywhere(args.buf)
    schedule_sync()
  end)
  on("WinClosed", function(args)
    mru[tonumber(args.match)] = nil
    schedule_sync()
  end)
  on({
    "WinNew",
    "WinEnter",
    "TabEnter",
    "BufModifiedSet",
    "BufFilePost",
    "TermRequest",
    "VimEnter",
    "VimResized",
  }, schedule_sync)
  -- The same file open in two windows of the app: open it read-only here
  -- rather than ask about the swap file.
  api.nvim_create_autocmd("SwapExists", {
    group = group,
    callback = function(args)
      local info = vim.fn.swapinfo(vim.v.swapname)
      if from_sibling(info.pid) then
        vim.v.swapchoice = "o"
        vim.b[args.buf].neovim_gpui_borrowed = true
        local name = vim.fn.fnamemodify(vim.fn.expand("<afile>"), ":~:.")
        vim.schedule(function()
          vim.notify(
            name .. " is open in another neovim-gpui window, so it opened read-only here."
              .. " Drag its tab into this window to edit it here."
          )
        end)
      end
    end,
  })
  -- `neovim-gpui a.rs b.rs` opens a tab for each file.
  on("VimEnter", function()
    local win = api.nvim_get_current_win()
    if not is_split(win) then
      return
    end
    add_current(win)
    local l = M.list(win)
    for _, arg in ipairs(vim.fn.argv()) do
      local b = vim.fn.bufnr(arg)
      if b > 0 and eligible(b) and not index_of(l, b) then
        l[#l + 1] = b
      end
    end
    set_list(win, l)
    schedule_sync()
  end)
  on("OptionSet", function(args)
    if args.match == "buftype" then
      schedule_sync()
    end
  end)
  -- Turned off in the config (read once it has run): no strips.
  api.nvim_create_autocmd("VimEnter", {
    group = group,
    once = true,
    callback = function()
      if not M.enabled() then
        require("neovim_gpui")._send({ op = "tabs", wins = {} })
      end
    end,
  })
  schedule_sync()
end

return M
