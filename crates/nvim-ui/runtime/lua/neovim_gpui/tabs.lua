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

local say = require("neovim_gpui.message")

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
local is_split = require("neovim_gpui.win").is_normal_win

-- A plugin's stand-in for "no file here" (diffview's `diffview://null` in
-- a diff pane with nothing on one side, or an empty unnamed scratch buffer
-- it hasn't filled yet): it never gets a tab.
local function is_stand_in(buf)
  local name = api.nvim_buf_get_name(buf)
  if name:match("^%a[%w+.-]*://null$") then
    return true
  end
  local bt = vim.bo[buf].buftype
  return name == ""
    and (bt == "nofile" or bt == "nowrite")
    and not vim.bo[buf].buflisted
    and not vim.bo[buf].modified
    and api.nvim_buf_line_count(buf) == 1
    and api.nvim_buf_get_lines(buf, 0, 1, false)[1] == ""
end

-- Side panels plugins open as splits, by filetype, and the title their
-- strip shows instead of a tab (whose × would close the panel).
local SIDEBARS = {
  NvimTree = "Files",
  ["neo-tree"] = "Files",
  DiffviewFiles = "Changed files",
  DiffviewFileHistory = "File history",
  undotree = "Undo tree",
  Outline = "Outline",
  aerial = "Outline",
  Trouble = "Trouble",
  trouble = "Trouble",
  tagbar = "Tags",
  vista = "Tags",
  fugitiveblame = "Blame",
  dbui = "Databases",
  ["dapui_scopes"] = "Scopes",
  ["dapui_breakpoints"] = "Breakpoints",
  ["dapui_stacks"] = "Call stack",
  ["dapui_watches"] = "Watches",
  ["dap-repl"] = "Debug console",
}

-- Whether `buf` in `win` is a side panel rather than something to edit:
-- one of the filetypes above, or a scratch buffer in a window with a fixed
-- width or height (as tree and outline plugins make theirs). A buffer can
-- say for itself with `b:neovim_gpui_tabs` (false: a panel, no tab; true:
-- a tab after all).
local function sidebar(buf, win)
  local own = vim.b[buf].neovim_gpui_tabs
  if own ~= nil then
    return own == false
  end
  if SIDEBARS[vim.bo[buf].filetype] then
    return true
  end
  local bt = vim.bo[buf].buftype
  return win ~= nil
    and (bt == "nofile" or bt == "nowrite")
    and api.nvim_win_is_valid(win)
    and (vim.wo[win].winfixwidth or vim.wo[win].winfixheight)
end

-- Buffers that get a tab in `win`: anything shown in a split except the
-- quickfix list, prompts, side panels and plugins' stand-ins, and except
-- the empty buffer left when the last tab of the last window closes.
-- An eligible buffer's tab can still go once it's hidden: see gone().
local function eligible(buf, win)
  if not api.nvim_buf_is_valid(buf) then
    return false
  end
  local bt = vim.bo[buf].buftype
  if bt == "quickfix" or bt == "prompt" or is_stand_in(buf) or sidebar(buf, win) then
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

-- Whether a name is a directory, remembered per buffer while its name
-- stays the same: sync asks for each hidden tab, and a stat each time
-- adds up.
local dirs = {} -- buf -> { name, is_dir }
local function is_dir(buf)
  local name = api.nvim_buf_get_name(buf)
  if name == "" or name:match("^%a[%w+.-]*://") then
    return false
  end
  local d = dirs[buf]
  if not d or d[1] ~= name then
    d = { name, vim.fn.isdirectory(name) == 1 }
    dirs[buf] = d
  end
  return d[2]
end

-- Tabs that go once their buffer isn't shown, though it's still loaded:
-- an unlisted buffer (netrw's listing, a help page, an explorer's view)
-- while no window shows it, and a directory's buffer once something (an
-- explorer) has taken its place in `win`, as `:ls` doesn't count them
-- either (#179).
local function gone(buf, win)
  if api.nvim_win_get_buf(win) == buf then
    return false
  end
  if not vim.bo[buf].buflisted then
    return #vim.fn.win_findbuf(buf) == 0
  end
  return is_dir(buf)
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

-- An empty, unnamed, unchanged buffer: what a new window starts with.
local function is_blank(buf)
  return api.nvim_buf_is_valid(buf)
    and api.nvim_buf_get_name(buf) == ""
    and vim.bo[buf].buftype == ""
    and not vim.bo[buf].modified
    and api.nvim_buf_line_count(buf) == 1
    and api.nvim_buf_get_lines(buf, 0, 1, false)[1] == ""
end

-- Add the window's current buffer to its list, after the tab that was
-- showing before (like VS Code opens a file next to the active one). A new
-- window's empty buffer (`:tabnew`, `:vnew`) makes way for the first file
-- opened in it, so `:tabnew` then `:edit` reads as "open it in a new
-- layout"; picking another tab that was already there keeps it.
local function add_current(win)
  if not is_split(win) then
    return
  end
  local buf = api.nvim_win_get_buf(win)
  local l = M.list(win)
  if eligible(buf, win) and not index_of(l, buf) then
    local prev = mru[win] and mru[win][#mru[win]]
    local at = prev and index_of(l, prev)
    if at and prev ~= buf and is_blank(prev) then
      table.remove(l, at)
      table.remove(mru[win])
      at = at - 1
      vim.schedule(function()
        if api.nvim_buf_is_valid(prev) and is_blank(prev) and #vim.fn.win_findbuf(prev) == 0 then
          local listed = false
          for _, w in ipairs(api.nvim_list_wins()) do
            listed = listed or (is_split(w) and index_of(M.list(w), prev) ~= nil)
          end
          if not listed and config().tabs_close ~= "hide" then
            pcall(vim.cmd, ("silent %dbdelete"):format(prev))
          end
        end
      end)
    end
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
local function icon_for(name, filetype)
  if devicons_ok == nil then
    devicons_ok, devicons = pcall(require, "nvim-web-devicons")
  end
  if not devicons_ok then
    return
  end
  if name ~= "" then
    return devicons.get_icon(vim.fs.basename(name), vim.fn.fnamemodify(name, ":e"), { default = true })
  elseif filetype and filetype ~= "" and devicons.get_icon_by_filetype then
    return devicons.get_icon_by_filetype(filetype)
  end
end

-- The last part of a path, ignoring trailing slashes.
local function base(path)
  return vim.fs.basename((path:gsub("/+$", "")))
end

-- What a git revision is called on a tab: an index stage or a short hash.
local STAGES = { ["0"] = "index", ["1"] = "base", ["2"] = "ours", ["3"] = "theirs" }
local function rev_label(rev)
  if STAGES[rev] then
    return STAGES[rev]
  elseif rev:match("^%x+$") and #rev >= 7 then
    return rev:sub(1, 7)
  end
  return rev
end

-- Names for buffers of `scheme://...` URLs: (title, hint, file the title
-- names, whether the hint always shows). Fugitive's are
-- `fugitive://<gitdir>//<rev>/<path>`, diffview's
-- `diffview://<gitdir>/<rev>/<path>` with rev an 11-digit hash, `:N:` or
-- `[custom]`, the Git panel's `git://<rev>/<path>`. Anything else is named after the last part of its path, or
-- failing that its filetype; a raw URL is never a hint.
local function url_title(buf, scheme, rest)
  if scheme == "fugitive" then
    local at = rest:find("//", 1, true)
    if at then
      local rev, path = rest:sub(at + 2):match("^([^/]*)/?(.*)$")
      if rev == "" then
        return "Git", nil, "", false
      elseif path == "" then
        return rev_label(rev), nil, "", false
      end
      return base(path), rev_label(rev), path, true
    end
  elseif scheme == "git" then
    -- The Git panel's revisions: `git://<rev>/<path>`, rev `index` or a hash.
    local rev, path = rest:match("^([^/]+)/(.+)$")
    if rev then
      return base(path), rev_label(rev), path, true
    end
  elseif scheme == "diffview" then
    local parts = vim.split(rest, "/", { trimempty = true })
    local from
    for i, p in ipairs(parts) do
      if p == ".git" then
        from = parts[i + 1] == "worktrees" and i + 3 or i + 1
      end
    end
    local rev = from and parts[from]
    if rev and from < #parts and (rev:match("^%x+$") or rev:match("^:%d:$") or rev == "[custom]") then
      local path = table.concat(parts, "/", from + 1)
      local stage = rev:match("^:(%d):$")
      return base(path), stage and STAGES[stage] or rev_label(rev), path, true
    end
  end
  local name = base(rest)
  if name ~= "" then
    return name, nil, name, false
  end
  local ft = vim.bo[buf].filetype
  return ft ~= "" and ft or ("[" .. scheme .. "]"), nil, "", false
end

-- A terminal's title and folder. The title is the one its program set
-- (OSC 0/2), else its command's name from the buffer's
-- `term://{cwd}//{pid}:{cmd}` name, with toggleterm's number
-- (`;#toggleterm#1`) after it: `sh #1`. `env` and `NAME=value` words before
-- the command are skipped. Neovim starts `b:term_title` as that raw name, so
-- a title like it doesn't count. The folder (`~/proj`) tells two terminals
-- with the same title apart.
local function terminal_title(buf, name)
  local cwd, cmd = name:match("^term://(.-)//%d+:(.*)$")
  local dir = cwd and cwd ~= "" and vim.fn.fnamemodify(vim.fs.normalize(cwd), ":~") or nil
  local t = vim.b[buf].term_title
  if type(t) == "string" and t ~= "" and not t:match("^term://") then
    return t, dir
  end
  local num = name:match(";#toggleterm#(%d+)$")
  local label = require("neovim_gpui.process").command_name(cmd) or "Terminal"
  return num and ("%s #%s"):format(label, num) or label, dir
end

-- A tab's title, a hint that tells it from others with the same title (a
-- folder or a revision), the file its icon is for, and whether the hint
-- shows even when no other tab has the title.
local function title(buf)
  local name = api.nvim_buf_get_name(buf)
  local bt = vim.bo[buf].buftype
  if bt == "terminal" then
    local t, dir = terminal_title(buf, name)
    return t, dir, "", false
  elseif name == "" then
    -- The command-line window (q:, q/): only one, and it has the keyboard.
    local cmdwin = vim.fn.getcmdwintype()
    if cmdwin ~= "" and buf == api.nvim_get_current_buf() then
      return cmdwin == ":" and "Command history" or "Search history", nil, "", false
    end
    return "[No Name]", nil, "", false
  elseif bt == "help" then
    return vim.fn.fnamemodify(name, ":t:r") .. " (help)", nil, name, false
  end
  local scheme, rest = name:match("^(%a[%w+.-]*)://(.*)$")
  if scheme then
    return url_title(buf, scheme, rest)
  end
  local dir = vim.fn.fnamemodify(name, ":~:.:h")
  return vim.fs.basename(name), dir ~= "." and dir or nil, name, false
end

-- What a window with no tabs shows in its strip instead: the quickfix or
-- location list (with the command that filled it), side panels and prompts
-- get a title,
-- so the strip above them reads as a header rather than an empty bar; a
-- plugin's stand-in gets none.
local function window_title(win, buf)
  local bt = vim.bo[buf].buftype
  if bt == "quickfix" then
    local info = vim.fn.getwininfo(win)[1]
    local loc = info ~= nil and info.loclist == 1
    local what = loc and vim.fn.getloclist(win, { title = 0 }) or vim.fn.getqflist({ title = 0 })
    local t = type(what) == "table" and what.title or ""
    return {
      name = loc and "Location list" or "Quickfix list",
      desc = t ~= "" and t or nil,
      tooltip = t ~= "" and t or nil,
      ft = "qf",
      icon = "\xee\xac\x97", -- codicon list-unordered, without devicons' own
    }
  elseif sidebar(buf, win) then
    local ft = vim.bo[buf].filetype
    return { name = SIDEBARS[ft] or (ft ~= "" and ft) or "Panel", ft = ft }
  elseif bt == "prompt" then
    local name = api.nvim_buf_get_name(buf)
    local ft = vim.bo[buf].filetype
    return {
      name = name ~= "" and vim.fs.basename(name) or (ft ~= "" and ft) or "Prompt",
      ft = ft,
    }
  end
end

--- What `buf` is called on its tab, with the revision a tab always shows
--- (`menu.rs (index)`). Shown in `win` without a tab (the quickfix list, a
--- prompt, a side panel), it's the title its strip shows instead
--- (`Quickfix list (References)`, `Changed files`). The window title uses
--- it for buffers that aren't files (terminals, `fugitive://` and other
--- URLs), so the two agree.
function M.name(buf, win)
  if win and api.nvim_win_is_valid(win) and api.nvim_buf_is_valid(buf) and not eligible(buf, win) then
    local w = window_title(win, buf)
    if w then
      return w.desc and ("%s (%s)"):format(w.name, w.desc) or w.name
    end
  end
  local t, hint, _, always = title(buf)
  return (always and hint) and ("%s (%s)"):format(t, hint) or t
end

--- The file or folder on disk `buf` stands for, as its name says: a
--- terminal's folder (`term://{cwd}//...`), the work-tree file behind a
--- fugitive or diffview revision, the path of another `scheme:///path` URL
--- (oil's folders). nil when the name says none. It may not exist. The
--- window title puts its folder after the dash.
function M.path(buf)
  local name = api.nvim_buf_get_name(buf)
  if vim.bo[buf].buftype == "terminal" then
    local cwd = name:match("^term://(.-)//%d+:")
    return cwd and cwd ~= "" and vim.fs.normalize(cwd) or nil
  end
  local scheme, rest = name:match("^(%a[%w+.-]*)://(.*)$")
  local path, root
  if not scheme or scheme == "git" then
    return nil
  elseif scheme == "fugitive" then
    -- `fugitive://<root>/.git//<rev>/<path>`
    local gitdir, tail = rest:match("^(.-)//(.*)$")
    root = gitdir and gitdir:match("^(/.*)/%.git$")
    path = tail and tail:match("^[^/]*/(.+)$")
  elseif scheme == "diffview" then
    -- `diffview://<root>/.git/<rev>/<path>`; a linked worktree's files
    -- aren't under <root>.
    local tail
    root, tail = rest:match("^(/.-)/%.git/(.*)$")
    path = tail and not vim.startswith(tail, "worktrees/") and tail:match("^[^/]+/(.+)$") or nil
  elseif rest:sub(1, 1) == "/" then
    local p = rest:gsub("/+$", "")
    return p ~= "" and p or nil
  end
  return root and path and root .. "/" .. path or nil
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

-- The buffer a tab page is named after in the status bar's layouts: its
-- current window's, unless that's a side panel (a nofile buffer such as
-- diffview's file list or a tree), then the first window showing a file,
-- in layout order.
local function page_buf(tp)
  local function content(b)
    local bt = vim.bo[b].buftype
    return bt ~= "nofile" and bt ~= "quickfix" and bt ~= "prompt" and not is_stand_in(b)
  end
  local cur = api.nvim_tabpage_get_win(tp)
  local b = api.nvim_win_get_buf(cur)
  if is_split(cur) and content(b) then
    return b
  end
  for _, win in ipairs(api.nvim_tabpage_list_wins(tp)) do
    if is_split(win) and content(api.nvim_win_get_buf(win)) then
      return api.nvim_win_get_buf(win)
    end
  end
  return b
end

-- Names for the layouts (tab pages): the title of the buffer each shows,
-- with its revision (`menu.rs (index)`), and its folder where two would
-- read the same (`src/main.rs`).
local function page_names()
  local pages = {}
  local count = {}
  for _, tp in ipairs(api.nvim_list_tabpages()) do
    local t, hint, file, always = title(page_buf(tp))
    local name = (always and hint) and ("%s (%s)"):format(t, hint) or t
    local dir = not always and hint or (file:find("/", 1, true) and vim.fs.dirname(file)) or nil
    pages[#pages + 1] = { tab = tp, name = name, dir = dir }
    count[name] = (count[name] or 0) + 1
  end
  -- Folders only tell same-named pages apart when they differ.
  local dirs = {}
  for _, p in ipairs(pages) do
    if count[p.name] > 1 then
      dirs[p.name] = dirs[p.name] or {}
      dirs[p.name][p.dir or ""] = true
    end
  end
  local out = {}
  for _, p in ipairs(pages) do
    local name = p.name
    if p.dir and count[name] > 1 and vim.tbl_count(dirs[name]) > 1 then
      name = base(p.dir) .. "/" .. name
    end
    out[#out + 1] = { tab = p.tab, label = name }
  end
  return out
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
        if eligible(b, win) and not gone(b, win) then
          l[#l + 1] = b
        end
      end
      set_list(win, l)
      wins[#wins + 1] = { win = win, bufs = l }
    end
  end
  -- Two buffers called main.rs get their folders as a hint. A buffer
  -- listed in two splits is still one file, so it counts once.
  local count, same, seen = {}, {}, {}
  for _, w in ipairs(wins) do
    for _, b in ipairs(w.bufs) do
      if not seen[b] then
        seen[b] = true
        local t, hint = title(b)
        count[t] = (count[t] or 0) + 1
        local k = t .. "\0" .. (hint or "")
        same[k] = (same[k] or 0) + 1
      end
    end
  end
  local here = #roots > 0 and root_of(vim.fs.normalize(vim.fn.getcwd())) or nil
  local out = {}
  for _, w in ipairs(wins) do
    local tabs = {}
    for _, b in ipairs(w.bufs) do
      local t, hint, file, always = title(b)
      local icon, icon_hl = icon_for(file, vim.bo[b].filetype)
      local desc = (always or count[t] > 1) and hint or nil
      -- Two terminals with the same title in the same folder: their pids.
      if desc and vim.bo[b].buftype == "terminal" and same[t .. "\0" .. desc] > 1 then
        desc = ("pid %s"):format(vim.b[b].terminal_job_pid or b)
      end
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
        busy = vim.bo[b].busy > 0,
        icon = icon,
        icon_hl = icon_hl,
      }
      if icon_hl then
        gui._use_group(icon_hl)
      end
    end
    local shown = api.nvim_win_get_buf(w.win)
    local header
    if #tabs == 0 then
      local t = window_title(w.win, shown)
      if t then
        local icon, icon_hl = icon_for("", t.ft)
        icon = icon or t.icon
        if icon_hl then
          gui._use_group(icon_hl)
        end
        header = { name = t.name, desc = t.desc, tooltip = t.tooltip, icon = icon, icon_hl = icon_hl }
      end
    end
    out[#out + 1] = { win = w.win, active = shown, tabs = tabs, title = header }
  end
  local labels = {}
  for _, tp in ipairs(api.nvim_list_tabpages()) do
    local label = vim.t[tp].neovim_gpui_label
    if type(label) == "string" and label ~= "" then
      labels[#labels + 1] = { tab = tp, label = label }
    end
  end
  gui._send({ op = "tabs", current = cur, wins = out, labels = labels, names = page_names() })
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
-- last editor split in its tab page, close the tab page, or in the last tab
-- page show an empty buffer).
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
  -- Only editor splits count: closing the last one beside a side panel or
  -- the quickfix list would leave that filling the screen.
  local editors = vim.tbl_filter(function(w)
    if w == win then
      return true
    end
    if not is_split(w) then
      return false
    end
    local b = api.nvim_win_get_buf(w)
    local bt = vim.bo[b].buftype
    return bt ~= "quickfix" and bt ~= "prompt" and not sidebar(b, w)
  end, api.nvim_tabpage_list_wins(api.nvim_win_get_tabpage(win)))
  if #editors > 1 then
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
--- the current window). When closing it deletes the buffer (no other tab
--- shows it, and tabs_close isn't "hide"), unsaved changes ask whether to
--- save first, and so does a terminal running something: a shell with a
--- program running in it, or a program that hasn't exited.
function M.close(buf, win)
  win = win or api.nvim_get_current_win()
  buf = buf or api.nvim_win_get_buf(win)
  local function finish(force)
    remove(win, buf)
    drop_if_unused(buf, force)
    schedule_sync()
  end
  local bt = vim.bo[buf].buftype
  -- Only when closing the tab deletes the buffer: a hidden one keeps its
  -- changes, so there's nothing to ask.
  local deletes = config().tabs_close ~= "hide" and not listed_elsewhere(buf, win)
  if vim.bo[buf].modified and (bt == "" or bt == "acwrite") and deletes then
    local name = title(buf)
    -- The same dialog as closing the window with unsaved changes (Neovim's
    -- confirm(), drawn as the command palette with its keys as hints).
    -- Scheduled, so a click's RPC call doesn't wait on the answer.
    vim.schedule(function()
      local ok, answer = pcall(vim.fn.confirm, ("Save changes to %s?"):format(name), "&Save\n&Don't save\n&Cancel", 1)
      local choice = ok and ({ "Save", "Don't save" })[answer] or nil
      if not api.nvim_buf_is_valid(buf) then
        return
      end
      if choice == "Save" then
        local function write(name)
          local ok, err = pcall(api.nvim_buf_call, buf, function()
            vim.cmd(name and ("write " .. vim.fn.fnameescape(name)) or "write")
          end)
          if ok and not vim.bo[buf].modified then
            finish(false)
          elseif not ok then
            say("neovim-gpui", tostring(err), vim.log.levels.ERROR)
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
  elseif bt == "terminal" then
    if not deletes then
      return finish(true)
    end
    require("neovim_gpui").confirm_stop_terminal(buf, function()
      if api.nvim_buf_is_valid(buf) then
        finish(true)
      end
    end)
  else
    finish(false)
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

--- Close the tabs after `buf`'s in `win`.
function M.close_right(buf, win)
  win = win or api.nvim_get_current_win()
  local l = vim.deepcopy(M.list(win))
  local i = index_of(l, buf)
  for k = #l, (i or #l) + 1, -1 do
    M.close(l[k], win)
  end
end

--- Close the tabs in `win` without unsaved changes.
function M.close_saved(win)
  win = win or api.nvim_get_current_win()
  for _, b in ipairs(vim.deepcopy(M.list(win))) do
    if api.nvim_buf_is_valid(b) and not vim.bo[b].modified then
      M.close(b, win)
    end
  end
end

--- Show `buf` in a new split beside `win` too ("right" or "below"),
--- keeping its tab where it is.
function M.split_copy(buf, win, dir)
  if not api.nvim_win_is_valid(win) or not api.nvim_buf_is_valid(buf) then
    return
  end
  local new = api.nvim_open_win(buf, true, { split = dir, win = win })
  set_list(new, { buf })
  touch(new, buf)
  schedule_sync()
end

--- Put `buf`'s path on the clipboard: absolute, or relative to the
--- working directory.
function M.copy_path(buf, relative)
  local name = api.nvim_buf_get_name(buf)
  if name == "" then
    return say("neovim-gpui", "This buffer has no file", vim.log.levels.WARN)
  end
  local path = relative and vim.fn.fnamemodify(name, ":.") or name
  vim.fn.setreg("+", path)
  vim.fn.setreg('"', path)
  say("neovim-gpui", "Copied " .. path)
end

--- Select `buf`'s file in the file tree, and give it the keyboard.
function M.reveal(buf, win)
  local ok, tree = pcall(require, "gpui.file_tree")
  if not ok then
    return
  end
  M.select(buf, win)
  tree.reveal_current()
  local w = require("neovim_gpui").get_widget("file-tree")
  if w then
    w:focus()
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
  elseif action == "close_right" then
    M.close_right(buf, win)
  elseif action == "close_saved" then
    M.close_saved(win)
  elseif action == "split_right" then
    M.split_copy(buf, win, "right")
  elseif action == "split_down" then
    M.split_copy(buf, win, "below")
  elseif action == "copy_path" or action == "copy_relative_path" then
    M.copy_path(buf, action == "copy_relative_path")
  elseif action == "reveal" then
    M.reveal(buf, win)
  elseif action == "move" then
    M.move(buf, win, a, b)
  elseif action == "split" then
    M.split(buf, win, a, b)
  elseif action == "to_layout" then
    M.to_tabpage(buf, win, a)
  elseif action == "focus" then
    if api.nvim_win_is_valid(win) then
      api.nvim_set_current_win(win)
    end
  end
end

---------------------------------------------------------------------------
-- Sessions
---------------------------------------------------------------------------

-- :mksession doesn't keep window variables, so the lists go at the end of
-- the session file (not in <session>x.vim, which is the user's), behind a
-- guard that keeps plain nvim out. Each window is found again by tab page
-- and window number, checked against the buffer it shows.
local function vim_str(s)
  return "'" .. s:gsub("'", "''") .. "'"
end

-- A file's name for the session: relative to the folder the session
-- changes to, as the session's own names are.
local function file_of(buf, base)
  local name = api.nvim_buf_get_name(buf)
  if name == "" or vim.bo[buf].buftype ~= "" or name:find("\n") then
    return nil
  end
  return vim_str(base and vim.fs.relpath(base, name) or vim.fn.fnamemodify(name, ":~"))
end

local function write_session()
  local file = vim.v.this_session
  local ssop = vim.o.sessionoptions
  local base = ssop:find("sesdir") and vim.fs.dirname(vim.fn.fnamemodify(file, ":p"))
    or ssop:find("curdir") and vim.fn.getcwd(-1, -1)
    or nil
  local pages = ssop:find("tabpages") and api.nvim_list_tabpages()
    or { api.nvim_get_current_tabpage() }
  local wins = {}
  for t, tp in ipairs(pages) do
    for _, win in ipairs(api.nvim_tabpage_list_wins(tp)) do
      local shown = file_of(api.nvim_win_get_buf(win), base)
      if is_split(win) and shown then
        local files = {}
        for _, b in ipairs(M.list(win)) do
          files[#files + 1] = file_of(b, base)
        end
        wins[#wins + 1] = ("[%d, %d, %s, [%s]]"):format(
          t,
          api.nvim_win_get_number(win),
          shown,
          table.concat(files, ", ")
        )
      end
    end
  end
  local f = file ~= "" and #wins > 0 and io.open(file, "a")
  if f then
    f:write(
      "\n\" neovim-gpui: each split's buffer tabs\n",
      "if get(g:, 'neovim_gpui_running')\n",
      "  call luaeval('require(\"neovim_gpui.tabs\")._restore(_A)', [",
      table.concat(wins, ", "),
      "])\nendif\n"
    )
    f:close()
  end
end

local function find_buf(name, load)
  local path = vim.fs.normalize(name, { expand_env = false })
  if not vim.startswith(path, "/") and not path:match("^%a:") then
    path = vim.fs.joinpath(vim.fn.getcwd(-1, -1), path)
  end
  local b = vim.fn.bufnr(path)
  if b < 0 and load and vim.fn.filereadable(path) == 1 then
    b = vim.fn.bufadd(path)
    vim.bo[b].buflisted = true
  end
  return b > 0 and b or nil
end

-- From the session file: { { tab page, window number, shown, files }, ... }.
function M._restore(spec)
  local pages = api.nvim_list_tabpages()
  local done = {}
  for _, s in ipairs(spec) do
    local tp, shown = pages[s[1]], find_buf(s[3])
    local wins = tp and shown and api.nvim_tabpage_list_wins(tp) or {}
    local function fits(w)
      return w and not done[w] and api.nvim_win_get_buf(w) == shown
    end
    local win = wins[s[2]]
    if not fits(win) then
      win = vim.iter(wins):find(fits)
    end
    if win then
      done[win] = true
      local l = {}
      for _, name in ipairs(s[4]) do
        local b = find_buf(name, true)
        if b and not index_of(l, b) and eligible(b, win) and not gone(b, win) then
          l[#l + 1] = b
        end
      end
      if not index_of(l, shown) then
        l[#l + 1] = shown
      end
      set_list(win, l)
      mru[win] = { shown }
    end
  end
  schedule_sync()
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
    dirs[args.buf] = nil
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
    -- A new list in the quickfix window: its title changes.
    "QuickFixCmdPost",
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
          say(
            "neovim-gpui",
            name .. " is open in another neovim-gpui window, so it opened read-only here."
              .. " Drag its tab into this window to edit it here."
          )
        end)
      end
    end,
  })
  -- `neovim-gpui a.rs b.rs` opens a tab for each file, in the window that
  -- shows the first of them. Not after `-S`: the session's arglist belongs
  -- to no split in particular.
  on("VimEnter", function()
    local win = api.nvim_get_current_win()
    if not is_split(win) then
      return
    end
    add_current(win)
    local args = vim.fn.argv()
    local shown = api.nvim_win_get_buf(win)
    if vim.v.this_session ~= "" or not vim.tbl_contains(args, vim.fn.bufname(shown)) then
      return
    end
    local l = M.list(win)
    for _, arg in ipairs(args) do
      local b = vim.fn.bufnr(arg)
      if b > 0 and eligible(b, win) and not index_of(l, b) then
        l[#l + 1] = b
      end
    end
    set_list(win, l)
    schedule_sync()
  end)
  on("SessionWritePost", write_session)
  on("OptionSet", function(args)
    if vim.tbl_contains({ "buftype", "busy", "winfixwidth", "winfixheight" }, args.match) then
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
