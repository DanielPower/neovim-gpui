-- A Source Control panel, like VS Code's: staged and unstaged changes
-- (click one to see its diff), and the commit history of the current file.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local config = {
  -- Commits of the file history loaded at a time; more load as you scroll.
  history_page = 100,
  -- Wait this long (ms) after a change before asking git again.
  debounce = 150,
}

local gui
local widget
local staged, changes, history -- list models
local repo -- { root, gitdir } or nil
local state = {
  branch = nil,
  n_staged = 0,
  n_changes = 0,
  error = nil,
  history_file = nil, -- path relative to the root
  history_count = 0,
  history_done = false,
  history_loading = false,
}
local entries = {} -- key -> { path, orig, letter, kind = "staged"|"changes" }
local watcher
local timer

local function git(args, on_done, opts)
  opts = opts or {}
  local cmd = vim.list_extend({ "git", "--no-optional-locks", "-c", "core.quotepath=off" }, args)
  local cwd = opts.cwd or (repo and repo.root) or vim.fn.getcwd()
  -- vim.system throws when it can't start: no git, or the folder is gone.
  local ok, err = pcall(vim.system, cmd, { cwd = cwd, text = true, stdin = opts.stdin }, function(res)
    vim.schedule(function()
      on_done(res.code == 0, res.stdout or "", vim.trim(res.stderr or ""))
    end)
  end)
  if not ok then
    vim.schedule(function()
      on_done(false, "", vim.fn.executable("git") == 1 and tostring(err) or "git isn't installed")
    end)
  end
end

local function notify_err(what, err)
  say("Source control", what .. ": " .. err, vim.log.levels.ERROR)
end

-- Highlight groups for status letters.
local letter_hl = {
  M = "gui.changed",
  A = "gui.added",
  D = "gui.removed",
  R = "gui.changed",
  C = "gui.added",
  U = "gui.warn",
  ["?"] = "gui.added",
}

local icon_for = {
  M = "pencil",
  A = "plus",
  D = "minus",
  R = "arrow-right",
  C = "copy",
  U = "triangle-alert",
  ["?"] = "plus",
}

local function item_for(kind, path, letter, orig)
  local name = vim.fs.basename(path)
  local dir = vim.fs.dirname(path)
  local key = kind .. ":" .. path
  entries[key] = { path = path, orig = orig, letter = letter, kind = kind }
  return {
    key = key,
    text = { { name, letter == "D" and "gui.muted" or nil } },
    icon = icon_for[letter] or "file",
    icon_hl = letter_hl[letter],
    desc = (dir ~= "." and dir or "") .. (orig and ("  \u{2190} " .. orig) or ""),
    badge = { { letter == "?" and "U" or letter, letter_hl[letter] } },
    tooltip = path .. (orig and (" (renamed from " .. orig .. ")") or ""),
  }
end

-- Parse `git status --porcelain=v1 -z`.
local function parse_status(out)
  local st, ch = {}, {}
  local fields = vim.split(out, "\0", { plain = true })
  local i = 1
  entries = {}
  while i <= #fields do
    local f = fields[i]
    if #f >= 4 then
      local x, y, path = f:sub(1, 1), f:sub(2, 2), f:sub(4)
      local orig
      if x == "R" or x == "C" or y == "R" or y == "C" then
        orig = fields[i + 1]
        i = i + 1
      end
      if x == "?" then
        ch[#ch + 1] = item_for("changes", path, "?")
      elseif x == "U" or y == "U" or (x == "A" and y == "A") or (x == "D" and y == "D") then
        ch[#ch + 1] = item_for("changes", path, "U")
      else
        if x ~= " " then
          st[#st + 1] = item_for("staged", path, x, orig)
        end
        if y ~= " " then
          ch[#ch + 1] = item_for("changes", path, y)
        end
      end
    end
    i = i + 1
  end
  local function by_path(a, b)
    return a.key < b.key
  end
  table.sort(st, by_path)
  table.sort(ch, by_path)
  return st, ch
end

local render

-- The branch from status's "## main...origin/main [ahead 1]" line. Branch
-- names can have dots in them ("release-1.2"), so cut at "..." only.
function M._branch_name(line)
  line = line:gsub("^No commits yet on ", ""):gsub("^Initial commit on ", "")
  if line:match("^HEAD %(no branch%)") then
    return "HEAD (detached)"
  end
  return line:match("^(.-)%.%.%.") or line:match("^(%S+)") or line
end

local function find_repo(on_done)
  git({ "rev-parse", "--absolute-git-dir", "--show-toplevel" }, function(ok, out)
    if not ok then
      return on_done(nil)
    end
    local gitdir, root = unpack(vim.split(vim.trim(out), "\n"))
    on_done({ gitdir = gitdir, root = root })
  end, { cwd = vim.fn.getcwd() })
end

local function watch(gitdir)
  if watcher then
    watcher:stop()
    watcher:close()
    watcher = nil
  end
  if not gitdir then
    return
  end
  watcher = vim.uv.new_fs_event()
  watcher:start(gitdir, {}, function(err, name)
    -- The index and HEAD change by renaming lock files over them.
    if not err and name and (name:match("^index") or name:match("^HEAD") or name == "ORIG_HEAD") then
      vim.schedule(function()
        M.refresh()
      end)
    end
  end)
end

local function load_status()
  git({ "status", "--porcelain=v1", "-z", "--untracked-files=all", "--branch" }, function(ok, out, err)
    if not ok then
      state.error = err
      staged:set({})
      changes:set({})
      render()
      return
    end
    state.error = nil
    -- The first record is "## branch...upstream [ahead 1]".
    local first, rest = out:match("^## ([^%z]*)%z(.*)$")
    if first then
      state.branch = M._branch_name(first)
      out = rest
    end
    local st, ch = parse_status(out)
    state.n_staged, state.n_changes = #st, #ch
    staged:set(st)
    changes:set(ch)
    render()
  end)
end

--- Look at the repository again. Changes come in bursts (a checkout writes
--- many files), so this waits for them to settle.
function M.refresh()
  if not widget or not widget.visible then
    -- Hidden: catch up when shown.
    state.stale = true
    return
  end
  timer = timer or vim.uv.new_timer()
  timer:stop()
  timer:start(config.debounce, 0, function()
    vim.schedule(function()
      find_repo(function(r)
        state.looked = true
        if not r then
          if repo then
            repo = nil
            watch(nil)
          end
          staged:set({})
          changes:set({})
          state.error = vim.fn.executable("git") == 0 and "git isn't installed, so there's nothing to show." or nil
          render()
          return
        end
        if not repo or repo.gitdir ~= r.gitdir then
          repo = r
          watch(r.gitdir)
        end
        load_status()
      end)
    end)
  end)
end

---------------------------------------------------------------------------
-- File history
---------------------------------------------------------------------------

local function load_history_page()
  if not repo or not state.history_file or state.history_done or state.history_loading then
    return
  end
  state.history_loading = true
  local file = state.history_file
  local skip = state.history_count
  git({
    "log",
    "--follow",
    "--format=%H%x1f%h%x1f%an%x1f%ar%x1f%s",
    "-n",
    tostring(config.history_page),
    "--skip",
    tostring(skip),
    "--",
    file,
  }, function(ok, out)
    if state.history_file ~= file then
      return -- moved on to another file meanwhile
    end
    state.history_loading = false
    if not ok then
      state.history_done = true
      render()
      return
    end
    local items = {}
    for line in vim.gsplit(out, "\n", { trimempty = true }) do
      local sha, short, author, when, subject = unpack(vim.split(line, "\31", { plain = true }))
      items[#items + 1] = {
        key = sha,
        text = subject,
        icon = "git-commit-horizontal",
        icon_hl = "Comment",
        desc = author .. ", " .. when,
        badge = { { short, "gui.muted" } },
        tooltip = short .. " " .. subject .. "\n" .. author .. ", " .. when,
      }
    end
    if #items < config.history_page then
      state.history_done = true
    end
    if skip == 0 then
      history:set(items)
    else
      history:append(items)
    end
    state.history_count = skip + #items
    render()
  end)
end

-- Show the history of the current buffer's file.
local function follow_buffer()
  if not repo or not widget or not widget.visible then
    return
  end
  local name = vim.api.nvim_buf_get_name(0)
  if name == "" or vim.bo.buftype ~= "" then
    return
  end
  name = vim.fs.normalize(name)
  if not vim.startswith(name, repo.root .. "/") then
    return
  end
  local rel = name:sub(#repo.root + 2)
  if rel == state.history_file then
    return
  end
  state.history_file = rel
  state.history_count = 0
  state.history_done = false
  state.history_loading = false
  history:set({})
  load_history_page()
  render()
end

---------------------------------------------------------------------------
-- Diffs
---------------------------------------------------------------------------

-- A read-only buffer with a file's content at a revision ("HEAD", "" for
-- the index), named so it can be found again.
local function revision_buffer(rev, path, on_done)
  local name = "git://" .. (rev == "" and "index" or rev) .. "/" .. path
  local existing = vim.fn.bufnr(name)
  if existing > 0 then
    vim.api.nvim_buf_delete(existing, { force = true })
  end
  git({ "show", rev .. ":" .. path }, function(ok, out)
    local buf = vim.api.nvim_create_buf(false, true)
    vim.api.nvim_buf_set_name(buf, name)
    local lines = vim.split(ok and out or "", "\n", { plain = true })
    if lines[#lines] == "" then
      table.remove(lines)
    end
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    vim.bo[buf].modifiable = false
    vim.bo[buf].bufhidden = "wipe"
    local ft = vim.filetype.match({ filename = path, buf = buf })
    if ft then
      vim.bo[buf].filetype = ft
    end
    on_done(buf)
  end)
end

-- Side by side in a new tab: the old version on the left, the new on the
-- right, in Neovim's diff mode.
local diff_tab -- the tab page of the last diff, which the next one replaces

-- `focus` gives the editor the keyboard: from a key or a menu, not a click.
local function open_diff(entry, focus)
  local path = entry.path
  local abs = repo.root .. "/" .. path
  local function show(left_buf, right)
    local previous = diff_tab
    vim.cmd("tabnew")
    diff_tab = vim.api.nvim_get_current_tabpage()
    -- Like VS Code's preview, going down the list of changes reuses one tab
    -- rather than opening a tab per file. (Unless it can't close: a buffer
    -- with unsaved changes and 'nohidden'.)
    if previous and previous ~= diff_tab and vim.api.nvim_tabpage_is_valid(previous) then
      pcall(vim.cmd.tabclose, vim.api.nvim_tabpage_get_number(previous))
    end
    local tab_win = vim.api.nvim_get_current_win()
    if type(right) == "string" then
      vim.cmd.edit(vim.fn.fnameescape(vim.fn.fnamemodify(right, ":.")))
    else
      vim.api.nvim_win_set_buf(tab_win, right)
    end
    vim.cmd("diffthis")
    if left_buf then
      vim.cmd("leftabove vsplit")
      vim.api.nvim_win_set_buf(0, left_buf)
      vim.cmd("diffthis")
      vim.api.nvim_set_current_win(tab_win)
    end
    -- Name the layout for what it compares, not the file it shows twice.
    vim.t.neovim_gpui_label = ("%s (%s)"):format(vim.fs.basename(path), entry.kind == "staged" and "staged" or "changes")
    pcall(function()
      require("neovim_gpui").tabs.refresh()
    end)
    pcall(vim.cmd, "normal! ]c")
    if focus then
      gui.focus_editor()
    end
  end
  if entry.letter == "?" or entry.letter == "U" or entry.letter == "A" and entry.kind == "changes" then
    -- New file: nothing to compare with. A conflict: the file has the
    -- markers, and the index has no single version to compare with.
    vim.api.nvim_set_current_win(gui.normal_win() or 0)
    vim.cmd.edit(vim.fn.fnameescape(vim.fn.fnamemodify(abs, ":.")))
    if focus then
      gui.focus_editor()
    end
  elseif entry.kind == "staged" then
    -- HEAD against the index.
    revision_buffer("HEAD", entry.orig or path, function(left)
      if entry.letter == "D" then
        return show(nil, left)
      end
      revision_buffer("", path, function(right)
        show(entry.letter ~= "A" and left or nil, right)
      end)
    end)
  else
    -- The index against the working tree.
    revision_buffer("", path, function(left)
      if entry.letter == "D" then
        return show(nil, left)
      end
      show(left, abs)
    end)
  end
end

-- A commit's change to the history file, as a patch.
local function show_commit(sha, focus)
  local file = state.history_file
  git({ "show", "--format=commit %H%nAuthor: %an <%ae>%nDate:   %ad%n%n%w(0,4,4)%B", sha, "--", file }, function(ok, out, err)
    if not ok then
      return notify_err("git show", err)
    end
    local name = "git://" .. sha:sub(1, 12) .. "/" .. file
    local buf = vim.fn.bufnr(name)
    if buf <= 0 then
      buf = vim.api.nvim_create_buf(true, true)
      vim.api.nvim_buf_set_name(buf, name)
      vim.bo[buf].bufhidden = "wipe"
    end
    vim.bo[buf].modifiable = true
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, vim.split(out, "\n", { plain = true }))
    vim.bo[buf].modifiable = false
    vim.bo[buf].filetype = "git"
    vim.api.nvim_set_current_win(gui.normal_win() or 0)
    vim.api.nvim_set_current_buf(buf)
    if focus then
      gui.focus_editor()
    end
  end)
end

---------------------------------------------------------------------------
-- Actions
---------------------------------------------------------------------------

local actions = {}

local function paths_of(keys)
  local out = {}
  for _, key in ipairs(keys) do
    local e = entries[key]
    if e then
      out[#out + 1] = e.path
      if e.orig then
        out[#out + 1] = e.orig
      end
    end
  end
  return out
end

local function run(args, what)
  git(args, function(ok, _, err)
    if not ok then
      notify_err(what, err)
    end
    M.refresh()
  end)
end

function actions.stage(key)
  run(vim.list_extend({ "add", "--all", "--" }, paths_of({ key })), "git add")
end

function actions.unstage(key)
  -- reset rather than restore --staged, which fails before the first
  -- commit ("could not resolve HEAD").
  run(vim.list_extend({ "reset", "-q", "--" }, paths_of({ key })), "git reset")
end

function actions.stage_all()
  run({ "add", "--all" }, "git add")
end

function actions.unstage_all()
  run({ "reset", "-q" }, "git reset")
end

function actions.discard(key)
  local e = entries[key]
  if not e then
    return
  end
  local untracked = e.letter == "?"
  local prompt = untracked and ("Delete the untracked file " .. e.path .. "?")
    or ("Discard your changes to " .. e.path .. "?")
  vim.ui.select({ untracked and "Delete" or "Discard", "Cancel" }, { prompt = prompt }, function(choice)
    if choice == nil or choice == "Cancel" then
      return
    end
    if untracked then
      vim.fn.delete(repo.root .. "/" .. e.path)
      M.refresh()
    else
      run({ "restore", "--", e.path }, "git restore")
      vim.schedule(function()
        vim.cmd("checktime")
      end)
    end
  end)
end

function actions.open_file(key)
  local e = entries[key]
  if e and e.letter ~= "D" then
    vim.api.nvim_set_current_win(gui.normal_win() or 0)
    vim.cmd.edit(vim.fn.fnameescape(vim.fn.fnamemodify(repo.root .. "/" .. e.path, ":.")))
    gui.focus_editor()
  end
end

function actions.commit()
  if state.n_staged == 0 then
    say("Source control", "Nothing staged to commit", vim.log.levels.WARN)
    return
  end
  vim.ui.input({ prompt = "Commit message: " }, function(msg)
    if not msg or vim.trim(msg) == "" then
      return
    end
    -- With gui.run: hooks can run for long (a pre-commit hook running the
    -- tests), so the commit shows as progress and can be cancelled.
    local lines = {}
    gui.run({ "git", "commit", "-F", "-" }, {
      cwd = repo.root,
      stdin = msg,
      on_line = function(line)
        if #lines < 200 then
          lines[#lines + 1] = line
        end
      end,
      task = { title = "git commit", source = "gpui.git_explorer", notify = false },
      on_exit = function(res)
        local out = vim.trim(table.concat(lines, "\n"))
        if res.stopped then
          say("Source control", "Commit cancelled", vim.log.levels.WARN)
        elseif res.code ~= 0 then
          notify_err("git commit", out ~= "" and out or (res.error or ("exit code " .. res.code)))
        else
          say("Source control", vim.split(out, "\n")[1])
        end
        M.refresh()
        -- The history of the current file may have a new commit.
        state.history_file = nil
        follow_buffer()
      end,
    })
  end)
end

M.actions = actions

---------------------------------------------------------------------------
-- The panel
---------------------------------------------------------------------------

local function change_list(model, kind)
  return gui.list({
    model = model,
    grow = false,
    on_open = function(args)
      local e = entries[args.key]
      if e then
        open_diff(e, args.via == "key")
      end
    end,
    -- Buttons on the row, which its keys press too.
    row_actions = kind == "staged" and {
      { id = "unstage", icon = "minus", label = "Unstage", key = "u", on_click = function(a) actions.unstage(a.key) end },
    } or {
      { id = "discard", icon = "undo-2", label = "Discard changes", key = "X", on_click = function(a) actions.discard(a.key) end },
      { id = "stage", icon = "plus", label = "Stage", key = "s", on_click = function(a) actions.stage(a.key) end },
    },
    menu = kind == "staged" and {
      { label = "Open changes", on_click = function(item) open_diff(entries[item.key], true) end },
      { label = "Open file", on_click = function(item) actions.open_file(item.key) end },
      { label = "Unstage", key = "u", on_click = function(item) actions.unstage(item.key) end },
    } or {
      { label = "Open changes", on_click = function(item) open_diff(entries[item.key], true) end },
      { label = "Open file", on_click = function(item) actions.open_file(item.key) end },
      { label = "Stage", key = "s", on_click = function(item) actions.stage(item.key) end },
      { label = "Discard changes", key = "X", on_click = function(item) actions.discard(item.key) end },
    },
  })
end

local function count_badge(n)
  return gui.badge({ text = tostring(n) })
end

render = function()
  if not widget then
    return
  end
  if not repo and not state.looked then
    -- Before git has answered the first time: don't say there's no repository.
    widget:set(gui.row({
      pad = 8,
      gap = 6,
      gui.spinner(),
      gui.text("Looking for a repository\u{2026}", "gui.muted"),
    }))
    return
  end
  if not repo then
    widget:set(gui.col({
      pad = 8,
      gap = 6,
      gui.text(state.error or "The current folder isn't in a Git repository.", "gui.muted"),
      gui.button({ label = "Refresh", key = "R", on_click = function() M.refresh() end }),
    }))
    return
  end
  local history_title = state.history_file and ("History: " .. vim.fs.basename(state.history_file))
    or "History"
  widget:set(gui.col({
    grow = true,
    gui.row({
      pad = 4,
      gap = 6,
      gui.icon("git-branch", "Comment"),
      gui.text(state.branch or "", nil, { wrap = false, grow = true }),
      gui.button({
        label = "Commit",
        icon = "check",
        disabled = state.n_staged == 0,
        tooltip = "Commit the staged changes",
        key = "c",
        on_click = function() actions.commit() end,
      }),
    }),
    gui.col({
      grow = true,
      scroll = true,
      -- Like VS Code, staged changes show only when there are some.
      state.n_staged > 0 and gui.section({
        title = "Staged changes",
        actions = {
          count_badge(state.n_staged),
          gui.button({ icon = "minus", tooltip = "Unstage all", key = "U", on_click = function() actions.unstage_all() end }),
        },
        change_list(staged, "staged"),
      }),
      gui.section({
        title = "Changes",
        -- No "0" badge beside "No changes", and nothing to stage.
        actions = vim.tbl_filter(function(a)
          return a ~= false
        end, {
          state.n_changes > 0 and count_badge(state.n_changes),
          gui.button({ icon = "refresh-cw", tooltip = "Refresh", key = "R", on_click = function() M.refresh() end }),
          gui.button({
            icon = "plus",
            tooltip = "Stage all",
            key = "A",
            disabled = state.n_changes == 0,
            on_click = function() actions.stage_all() end,
          }),
        }),
        state.n_changes == 0 and gui.text("  No changes", "gui.muted") or change_list(changes, "changes"),
      }),
    }),
    gui.divider(),
    gui.section({
      id = "history",
      title = history_title,
      grow = true,
      actions = state.history_loading and { gui.spinner() } or {},
      gui.list({
        model = history,
        empty = state.history_file and (state.history_loading and "Loading..." or "No commits")
          or "Open a file to see its history",
        on_open = function(args)
          show_commit(args.key, args.via == "key")
        end,
        on_near_end = load_history_page,
        menu = {
          { label = "Show commit", on_click = function(item) show_commit(item.key, true) end },
          {
            label = "Copy commit hash",
            on_click = function(item)
              vim.fn.setreg("+", item.key)
              vim.fn.setreg('"', item.key)
            end,
          },
        },
      }),
    }),
  }))
end


function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.git_explorer.setup", config, opts)
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  staged, changes, history = gui.list_model(), gui.list_model(), gui.list_model()
  widget = gui.widget({
    id = "git-explorer",
    title = "Source control",
    icon = "git-branch",
    on_show = function()
      M.refresh()
      vim.defer_fn(follow_buffer, config.debounce * 2)
    end,
  })
  render()
  local group = vim.api.nvim_create_augroup("gpui.git_explorer", { clear = true })
  vim.api.nvim_create_autocmd({ "BufWritePost", "FocusGained", "ShellCmdPost", "DirChanged" }, {
    group = group,
    callback = function()
      M.refresh()
    end,
  })
  vim.api.nvim_create_autocmd("BufEnter", {
    group = group,
    callback = function()
      follow_buffer()
    end,
  })
  require("gpui.panel_command")("GitExplorer", {
    title = "Source control",
    widget = widget,
    desc = "Source control panel: focus it, or toggle, close",
  })
  M.refresh()
end

return M
