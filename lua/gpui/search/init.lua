-- Search and replace across the project, like VS Code's search view.
--
-- ripgrep (`rg --json`) searches Neovim's current directory as you type,
-- streaming into a tree of files and their matching lines. Toggles for
-- match case, whole word and regular expressions, and globs for the files
-- to include and exclude. With a replacement, each row previews the
-- change; replacing goes through buffers (nvim_buf_set_text), so `u`
-- undoes it in a file you have open, and a file with unsaved changes is
-- changed but not saved. A line that changed since the search is left
-- alone, and so is an open, unchanged buffer whose file changed on disk
-- after it was read (compared by content, not time).
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api

local config = {
  -- The ripgrep executable, and arguments added to every search (say
  -- { "--hidden" } to search hidden files, or { "--no-ignore" }).
  rg = "rg",
  rg_args = {},
  -- Wait this long (ms) after typing before searching.
  debounce = 200,
  -- Stop searching after this many matches.
  max_results = 10000,
  -- Matches added to the tree at a time; more come as you scroll down.
  page = 1000,
  -- A long line shows this many characters before its first match, and
  -- this many bytes in all.
  context = 16,
  max_line_bytes = 240,
  -- Search again when a file is saved (while the panel shows), so fixed
  -- results go away.
  refresh_on_write = true,
  -- Redraw the panel's controls only after typing pauses this long (ms);
  -- 0 redraws at once.
  typing_pause = 0,
  -- Sort the files by path. Off is faster in a big tree, but the order
  -- changes from search to search.
  sort = true,
  -- Moving through the results (j/k, a click) shows each one in the
  -- editor, keeping the keyboard in the panel.
  jump_on_select = true,
  -- The toggles at startup.
  match_case = false,
  whole_word = false,
  regex = false,
}

-- Options' old names, which still work with a warning (gui.check_opts).
local RENAMED = { max_line = "max_line_bytes", preview_on_select = "jump_on_select" }

local gui
local widget
local tree -- tree model

local state = {
  -- The jump back to where the editor was is in the jumplist for this
  -- browse (cleared when the keyboard leaves the panel).
  marked = false,
  query = "",
  replace = "",
  include = "",
  exclude = "",
  case = false,
  word = false,
  regex = false,
  -- The fields' text is the user's; a value is sent only when we set it
  -- ourselves (open{ query = ... }). Each time, the fields get new keys,
  -- so the value is taken even if it's the one sent last time.
  gen = 0,
  values = {},
  run = nil, -- the current search, see start()
  limit = 0, -- matches the tree may show (grows on scroll)
  shown_files = 0, -- run.files[1..shown_files] are in the tree
  dismissed = {}, -- "path" or "path\31lnum" -> true, until the query changes
  -- Files a replace left alone because they changed on disk after they
  -- were opened (absolute paths), shown above the results until the
  -- query changes or the bar is closed.
  stale = nil,
  reps = nil, -- regex replacements: { key, files = { path -> true }, at = { path -> { lnum -> { col -> text } } } }
  reveal_first = false, -- select the first match when it arrives
  reveal_key = nil, -- or this row, if it comes back (after a replace)
  -- What each field held when it was used (Enter, or a result opened),
  -- oldest first: Up and Down in the field walk it.
  history = { query = {}, replace = {}, include = {}, exclude = {} },
}

local HISTORY_MAX = 50

-- Note what's in the fields now in their histories.
local function remember()
  for name, list in pairs(state.history) do
    local text = state[name]
    if text ~= "" and list[#list] ~= text then
      for i = #list, 1, -1 do
        if list[i] == text then
          table.remove(list, i)
        end
      end
      list[#list + 1] = text
      if #list > HISTORY_MAX then
        table.remove(list, 1)
      end
    end
  end
end

local run_id = 0
local timer -- debounce
local flush_timer -- throttles tree updates while results stream in
local render_timer
local typed_at = -math.huge -- when a field last changed (vim.uv.now())
local render

---------------------------------------------------------------------------
-- Helpers
---------------------------------------------------------------------------

local devicons_ok, devicons = pcall(require, "nvim-web-devicons")
local function file_icon(name)
  if devicons_ok then
    local icon, hl = devicons.get_icon(vim.fs.basename(name), vim.fn.fnamemodify(name, ":e"), { default = true })
    if icon then
      return icon, hl
    end
  end
  return "file", nil
end

local function commas(n)
  local s = tostring(n)
  local out = s:reverse():gsub("(%d%d%d)", "%1,"):reverse()
  return (out:gsub("^,", ""))
end

local function plural(n, one, many)
  return commas(n) .. " " .. (n == 1 and one or many)
end

local function is_split(win)
  return require("neovim_gpui").is_normal_win(win)
end

-- The window to open a result in: the current one if it's an editor
-- split showing a normal buffer, else the first such split.
local function editor_win()
  local cur = api.nvim_get_current_win()
  local function ok(win)
    return is_split(win) and vim.bo[api.nvim_win_get_buf(win)].buftype == ""
  end
  if ok(cur) then
    return cur
  end
  for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
    if ok(w) then
      return w
    end
  end
  return is_split(cur) and cur or nil
end

-- Text from rg's JSON: { text = ... } or, for bytes that aren't UTF-8,
-- { bytes = base64 }.
local function rg_text(v)
  if type(v) ~= "table" then
    return "", false
  end
  if v.text then
    return v.text, false
  end
  if v.bytes then
    local ok, s = pcall(vim.base64.decode, v.bytes)
    return ok and s or "", true
  end
  return "", false
end

-- Bytes that aren't UTF-8 drawn as U+FFFD, for display only.
local function displayable(s)
  local out, i, n = {}, 1, #s
  while i <= n do
    local c = s:byte(i)
    local len = c < 0x80 and 1 or (c >= 0xC2 and c <= 0xDF) and 2 or (c >= 0xE0 and c <= 0xEF) and 3 or (c >= 0xF0 and c <= 0xF4) and 4 or 0
    local good = len > 0 and i + len - 1 <= n
    for j = i + 1, i + len - 1 do
      if not good then
        break
      end
      local b = s:byte(j)
      good = b >= 0x80 and b <= 0xBF
    end
    if good then
      out[#out + 1] = s:sub(i, i + len - 1)
      i = i + len
    else
      out[#out + 1] = "\u{FFFD}"
      i = i + 1
    end
  end
  return table.concat(out)
end

-- Split "a, b/{c,d}" on the commas outside braces.
local function split_globs(text)
  local out, depth, cur = {}, 0, {}
  for ch in text:gmatch(".") do
    if ch == "{" then
      depth = depth + 1
    elseif ch == "}" then
      depth = math.max(0, depth - 1)
    end
    if ch == "," and depth == 0 then
      out[#out + 1] = table.concat(cur)
      cur = {}
    else
      cur[#cur + 1] = ch
    end
  end
  out[#out + 1] = table.concat(cur)
  return out
end

-- rg --glob arguments for "files to include" (or exclude, negated). A
-- plain name or path ("src", "crates/app") means that file or folder.
local function glob_args(text, negate)
  local out = {}
  for _, g in ipairs(split_globs(text)) do
    g = vim.trim(g)
    local neg = negate
    if g:sub(1, 1) == "!" then
      neg = not neg
      g = g:sub(2)
    end
    g = g:gsub("^%./", ""):gsub("/+$", "")
    if g ~= "" then
      local list
      if neg or g:find("[%*%?%[{]") then
        list = { g }
      elseif g:find("/") then
        list = { g, g .. "/**" }
      else
        list = { g, "**/" .. g .. "/**" }
      end
      for _, p in ipairs(list) do
        out[#out + 1] = "--glob"
        out[#out + 1] = (neg and "!" or "") .. p
      end
    end
  end
  return out
end

-- The arguments that decide what matches.
local function match_args()
  -- --no-config: a user's ripgreprc could change the output (say
  -- --max-columns); add to rg_args instead.
  local a = { config.rg, "--no-config" }
  vim.list_extend(a, config.rg_args or {})
  a[#a + 1] = state.case and "--case-sensitive" or "--ignore-case"
  if state.word then
    a[#a + 1] = "--word-regexp"
  end
  if not state.regex then
    a[#a + 1] = "--fixed-strings"
  end
  return a
end

local function signature()
  return table.concat({
    state.query,
    tostring(state.case),
    tostring(state.word),
    tostring(state.regex),
    state.include,
    state.exclude,
  }, "\31")
end

local function dismissed(path, lnum)
  return state.dismissed[path] or (lnum and state.dismissed[path .. "\31" .. lnum]) or false
end

---------------------------------------------------------------------------
-- Results
---------------------------------------------------------------------------

-- The replacement for a file's match `m`'s i-th submatch, or nil (nothing
-- to replace with, or a regex replacement that isn't known yet).
local function replacement(path, m, i)
  if state.replace == "" then
    return nil
  end
  if not state.regex then
    return state.replace
  end
  local at = state.reps and state.reps.at[path]
  local line = at and at[m.lnum]
  return line and line[m.subs[i][1]]
end

-- Cut `a` back to the start of a UTF-8 character.
local function char_start(s, a)
  while a > 1 and a <= #s do
    local b = s:byte(a)
    if b < 0x80 or b >= 0xC0 then
      break
    end
    a = a - 1
  end
  return a
end

-- A matching line's text as chunks: trimmed of its indent, cut around the
-- first match when it's long, the matches highlighted (or, with a
-- replacement, struck through beside the new text).
local function line_chunks(path, m)
  local s = m.text
  local first = m.subs[1][1] -- 0-based byte
  -- The part of the line shown, as 1-based byte positions [from, to].
  local from = (s:find("%S") or 1)
  from = math.min(from, first + 1)
  local lead = ""
  local ctx = config.context
  if first + 1 - from > ctx + 4 then
    -- Roughly `ctx` characters before the match.
    local n, a = 0, first + 1
    while a > from and n < ctx do
      a = char_start(s, a - 1)
      n = n + 1
    end
    from = a
    lead = "\u{2026}"
  end
  local to = #s
  local tail = ""
  if to - from + 1 > config.max_line_bytes then
    to = char_start(s, from + config.max_line_bytes) - 1
    tail = "\u{2026}"
  end
  local out = {}
  if lead ~= "" then
    out[#out + 1] = { lead, "gui.muted" }
  end
  local function plain(a, b) -- 1-based inclusive, clipped
    a, b = math.max(a, from), math.min(b, to)
    if b >= a then
      out[#out + 1] = { m.display(s:sub(a, b)) }
    end
  end
  local at = from
  for i, sub in ipairs(m.subs) do
    local a, b = sub[1] + 1, sub[2] -- 1-based inclusive
    if a > to then
      break
    end
    plain(at, a - 1)
    local old = s:sub(math.max(a, from), math.min(b, to))
    local rep = replacement(path, m, i)
    if rep ~= nil then
      if old ~= "" then
        out[#out + 1] = { m.display(old), "gui.removed", strike = true }
      end
      if rep ~= "" then
        out[#out + 1] = { m.display((rep:gsub("\n", "\u{21b5}"))), "gui.added" }
      end
    elseif old ~= "" then
      out[#out + 1] = { m.display(old), "gui.match" }
    end
    at = b + 1
  end
  plain(at, to)
  if tail ~= "" then
    out[#out + 1] = { tail, "gui.muted" }
  end
  if #out == 0 then
    out[1] = { " " }
  end
  return out
end

local function match_key(path, lnum)
  return "m\31" .. path .. "\31" .. lnum
end

local function file_key(path)
  return "f\31" .. path
end

local function replacing()
  return state.replace ~= ""
end

local function match_item(f, m)
  return {
    key = match_key(f.path, m.lnum),
    text = line_chunks(f.path, m),
    mono = true,
    badge = { { tostring(m.lnum), "gui.muted" } },
    actions = replacing() and { "replace", "dismiss" } or { "dismiss" },
    kind = "match",
    file = f,
    m = m,
  }
end

-- How many matches of a file are left (not dismissed).
local function live(f)
  if dismissed(f.path) then
    return 0
  end
  local n = 0
  for _, m in ipairs(f.matches) do
    if not dismissed(f.path, m.lnum) then
      n = n + #m.subs
    end
  end
  return n
end

local function file_item(f)
  local children = {}
  for _, m in ipairs(f.matches) do
    if not dismissed(f.path, m.lnum) then
      children[#children + 1] = match_item(f, m)
    end
  end
  local icon, icon_hl = file_icon(f.path)
  local dir = vim.fs.dirname(f.path)
  local n = live(f)
  return {
    key = file_key(f.path),
    text = vim.fs.basename(f.path),
    icon = icon,
    icon_hl = icon_hl,
    desc = dir ~= "." and dir or nil,
    badge = { { commas(n) } },
    tooltip = f.path .. "\n" .. plural(n, "result", "results"),
    expanded = true,
    children = children,
    actions = replacing() and { "replace", "dismiss" } or { "dismiss" },
    kind = "file",
    file = f,
  }
end

-- Counts after dismissals: matches, files.
local function totals(run)
  local n, files = 0, 0
  for _, f in ipairs(run.files) do
    local k = live(f)
    if k > 0 then
      n, files = n + k, files + 1
    end
  end
  return n, files
end

local ensure_reps

-- Add the next files to the tree, up to state.limit matches.
local function add_more(run)
  if run ~= state.run then
    return
  end
  local items, paths = {}, {}
  local shown = 0
  for i = 1, state.shown_files do
    shown = shown + live(run.files[i])
  end
  local i = state.shown_files
  while i < #run.files and shown < state.limit do
    i = i + 1
    local f = run.files[i]
    local n = live(f)
    if n > 0 then
      items[#items + 1] = file_item(f)
      paths[#paths + 1] = f.path
      shown = shown + n
    end
  end
  state.shown_files = i
  if not run.shown then
    -- The first results of a search replace the last one's (which stay
    -- until then, so typing doesn't flash an empty panel).
    if #items > 0 or run.status ~= "running" then
      tree:set(items)
      run.shown = true
    end
  elseif #items > 0 then
    tree:append(items)
  end
  if state.reveal_key and tree:get(state.reveal_key) then
    tree:reveal(state.reveal_key)
    state.reveal_key, state.reveal_first = nil, false
  elseif state.reveal_first and items[1] and items[1].children[1] then
    tree:reveal(items[1].children[1].key)
    state.reveal_first = false
  end
  if run.status ~= "running" then
    state.reveal_key = nil
  end
  if #paths > 0 and state.regex and replacing() then
    ensure_reps(paths)
  end
end

-- Rebuild the rows already in the tree (after a dismissal, or when the
-- replace preview changes).
local function rebuild_shown()
  local run = state.run
  if not run or not run.shown then
    return
  end
  local items = {}
  for i = 1, state.shown_files do
    local f = run.files[i]
    if live(f) > 0 then
      items[#items + 1] = file_item(f)
    end
  end
  tree:set(items)
end

---------------------------------------------------------------------------
-- Searching
---------------------------------------------------------------------------

-- A search that takes a while shows in the status bar's progress item.
local PROGRESS_AFTER = 500

local function end_progress(run, status)
  if run.progress then
    run.progress:done(status)
    run.progress = nil
  end
end

local function cancel()
  local run = state.run
  if run and run.job and run.status == "running" then
    end_progress(run, "cancel")
    run.status = "cancelled"
    run.job:stop()
  end
end

local function schedule_flush(run)
  if run.flush_pending then
    return
  end
  run.flush_pending = true
  flush_timer = flush_timer or vim.uv.new_timer()
  flush_timer:start(
    60,
    0,
    vim.schedule_wrap(function()
      run.flush_pending = false
      if run == state.run then
        add_more(run)
        render()
      end
    end)
  )
end

local function push_file(run)
  local f = run.cur
  run.cur = nil
  if f and #f.matches > 0 then
    run.files[#run.files + 1] = f
    run.matches = run.matches + f.count
  end
end

local function take(run, line)
  if run.capped or line == "" then
    return
  end
  local ok, ev = pcall(vim.json.decode, line, { luanil = { object = true, array = true } })
  if not ok or type(ev) ~= "table" or type(ev.data) ~= "table" then
    return
  end
  local d = ev.data
  if ev.type == "begin" then
    local path = rg_text(d.path)
    run.cur = { path = (path:gsub("^%./", "")), matches = {}, count = 0 }
  elseif ev.type == "match" and run.cur then
    local text, raw = rg_text(d.lines)
    text = text:gsub("\r?\n$", "")
    local subs = {}
    for _, s in ipairs(d.submatches or {}) do
      local a, b = s.start, math.min(s["end"], #text)
      if a < b or (a == b and a <= #text) then
        subs[#subs + 1] = { a, b }
      end
    end
    if #subs == 0 then
      return
    end
    local room = config.max_results - run.matches - run.cur.count
    if #subs >= room then
      for k = #subs, room + 1, -1 do
        subs[k] = nil
      end
      run.capped = true
    end
    if #subs > 0 then
      run.cur.matches[#run.cur.matches + 1] = {
        lnum = d.line_number,
        text = text,
        subs = subs,
        display = raw and displayable or function(x)
          return x
        end,
      }
      run.cur.count = run.cur.count + #subs
    end
    if run.capped then
      push_file(run)
      -- Enough: what's still coming is dropped.
      run.job:stop()
    end
  elseif ev.type == "end" then
    push_file(run)
  end
end

local function finish(run, obj)
  if run ~= state.run or run.status == "cancelled" then
    end_progress(run, "cancel")
    return
  end
  push_file(run)
  local err = vim.trim(table.concat(run.stderr, ""))
  if obj.code == 2 and run.matches == 0 and err ~= "" then
    run.status = "error"
    run.error = err
  else
    run.status = "done"
  end
  end_progress(run, run.status == "error" and "failed" or "success")
  add_more(run)
  render()
end

-- Search now. Unless `force`, nothing happens if the query and options are
-- what the current search was run with.
local function start(force)
  if timer then
    timer:stop()
  end
  local sig = signature()
  local old = state.run
  if not force and old and old.sig == sig and old.status ~= "error" then
    return
  end
  if not old or old.sig ~= sig then
    state.dismissed = {}
    state.stale = nil
  end
  cancel()
  state.reps = nil
  state.limit = config.page
  state.shown_files = 0
  run_id = run_id + 1
  if state.query == "" then
    state.run = nil
    tree:set({})
    render()
    return
  end
  local run = {
    id = run_id,
    sig = sig,
    root = vim.fn.getcwd(),
    status = "running",
    files = {},
    matches = 0,
    stderr = {},
    chunks = {},
    rest = "",
  }
  state.run = run
  if vim.fn.executable(config.rg) ~= 1 then
    run.status = "error"
    run.missing = true
    tree:set({})
    render()
    return
  end
  local args = match_args()
  vim.list_extend(args, { "--json" })
  if config.sort then
    vim.list_extend(args, { "--sort", "path" })
  end
  vim.list_extend(args, glob_args(state.include, false))
  vim.list_extend(args, glob_args(state.exclude, true))
  vim.list_extend(args, { "-e", state.query, "--", "." })
  local job
  job = gui.run(args, {
    cwd = run.root,
    on_line = function(line, stream)
      if run ~= state.run or run.status ~= "running" then
        return
      end
      if stream == "stderr" then
        table.insert(run.stderr, line .. "\n")
        return
      end
      take(run, line)
      schedule_flush(run)
    end,
    on_exit = function(res)
      if run.job == job and not res.error then
        finish(run, res)
      end
    end,
  })
  run.job = job
  local ok, proc = job.error == nil, job.error
  if not ok then
    run.status = "error"
    run.error = tostring(proc)
    tree:set({})
  else
    vim.defer_fn(function()
      if run ~= state.run or run.status ~= "running" or not (gui and gui.task) then
        return
      end
      run.progress = gui.task({
        title = "Search",
        text = state.query,
        source = "gpui.search",
        -- The panel shows what went wrong.
        notify = false,
        on_cancel = function()
          run.progress = nil
          if run == state.run then
            cancel()
            render()
          end
        end,
      })
    end, PROGRESS_AFTER)
  end
  render()
end

local function search_soon()
  timer = timer or vim.uv.new_timer()
  timer:stop()
  timer:start(config.debounce, 0, vim.schedule_wrap(function()
    start(false)
  end))
end

---------------------------------------------------------------------------
-- Regex replacements: rg works out "$1" and the like itself
---------------------------------------------------------------------------

-- Ask rg for the replacement of each match in `paths` (rg --replace with
-- --only-matching prints each match replaced, with its column), then call
-- `done`. Only for regex searches; a literal replacement is the text.
ensure_reps = function(paths, done)
  local run = state.run
  local key = (run and run.sig or "") .. "\31" .. state.replace
  if not state.reps or state.reps.key ~= key then
    state.reps = { key = key, files = {}, at = {}, waiting = {} }
  end
  local reps = state.reps
  local todo = {}
  for _, p in ipairs(paths) do
    if not reps.files[p] then
      todo[#todo + 1] = p
      reps.files[p] = "pending"
    end
  end
  if #todo == 0 then
    -- Maybe some are still on their way.
    local pending = false
    for _, p in ipairs(paths) do
      if reps.files[p] == "pending" then
        pending = true
      end
    end
    if done then
      if pending then
        table.insert(reps.waiting, done)
      else
        done()
      end
    end
    return
  end
  if done then
    table.insert(reps.waiting, done)
  end
  local batches = {}
  for i = 1, #todo, 200 do
    batches[#batches + 1] = vim.list_slice(todo, i, i + 199)
  end
  local function next_batch(b)
    if state.reps ~= reps then
      return
    end
    local batch = batches[b]
    if not batch then
      -- All in: show them, and run what waited.
      local waiting = reps.waiting
      reps.waiting = {}
      local all_done = true
      for _, v in pairs(reps.files) do
        if v == "pending" then
          all_done = false
        end
      end
      rebuild_shown()
      render()
      if all_done then
        for _, fn in ipairs(waiting) do
          fn()
        end
      else
        reps.waiting = waiting
      end
      return
    end
    local args = match_args()
    vim.list_extend(args, { "--vimgrep", "--null", "--only-matching", "--replace", state.replace, "-e", state.query, "--" })
    vim.list_extend(args, batch)
    local ok = pcall(vim.system, args, { cwd = run.root, stdin = false }, function(obj)
      vim.schedule(function()
        if state.reps ~= reps then
          return
        end
        for _, p in ipairs(batch) do
          reps.files[p] = true
          reps.at[p] = reps.at[p] or {}
        end
        for line in vim.gsplit(obj.stdout or "", "\n", { plain = true }) do
          local path, rest = line:match("^(.-)%z(.*)$")
          if path then
            local lnum, col, text = rest:match("^(%d+):(%d+):(.*)$")
            if lnum then
              path = path:gsub("^%./", "")
              local at = reps.at[path]
              if at then
                lnum = tonumber(lnum)
                at[lnum] = at[lnum] or {}
                at[lnum][tonumber(col) - 1] = text:gsub("\r$", "")
              end
            end
          end
        end
        next_batch(b + 1)
      end)
    end)
    if not ok then
      for _, p in ipairs(batch) do
        reps.files[p] = true
      end
      next_batch(b + 1)
    end
  end
  next_batch(1)
end

---------------------------------------------------------------------------
-- Replacing
---------------------------------------------------------------------------

local function find_buf(abs)
  abs = vim.fs.normalize(abs)
  for _, b in ipairs(api.nvim_list_bufs()) do
    local name = api.nvim_buf_get_name(b)
    if name ~= "" and vim.fs.normalize(name) == abs then
      return b
    end
  end
end

-- Whether an open buffer holds what's in its file on disk, as it would
-- be read now. Compares the text, not the times: a file changed in the
-- same tick it was read in, on a file system with coarse times, or by a
-- tool that keeps the time (cp -p, rsync -t) has the time it had.
local function same_as_disk(buf, abs)
  local ok, disk = pcall(vim.fn.readfile, abs, "b")
  if not ok then
    return false
  end
  local bo = vim.bo[buf]
  if bo.fileformat == "mac" then
    disk = vim.split(table.concat(disk, "\n"), "\r", { plain = true })
  end
  local eol = disk[#disk] == ""
  if eol then
    disk[#disk] = nil
  end
  if #disk == 0 then
    disk[1] = ""
    eol = bo.eol
  end
  local lines = api.nvim_buf_get_lines(buf, 0, -1, false)
  if #lines ~= #disk or eol ~= bo.eol then
    return false
  end
  local fenc = bo.fileencoding
  local convert = fenc ~= "" and fenc ~= "utf-8" and fenc ~= vim.o.encoding
  for i, line in ipairs(disk) do
    if bo.fileformat == "dos" and (i < #disk or eol) then
      line = line:gsub("\r$", "")
    end
    if i == 1 and bo.bomb then
      line = line:gsub("^\239\187\191", "")
    end
    if convert then
      line = vim.iconv(line, fenc, vim.o.encoding) or line
    end
    if line ~= lines[i] then
      return false
    end
  end
  return true
end

local function count_subs(matches)
  local n = 0
  for _, m in ipairs(matches) do
    n = n + #m.subs
  end
  return n
end

-- Replace in one file. `matches` are the file's matches to replace.
-- Returns replaced, skipped, and how the file was left ("saved",
-- "unsaved", "stale" when it changed on disk after it was opened, or an
-- error message).
local function replace_in_file(run, f, matches)
  local abs = vim.fs.joinpath(run.root, f.path)
  local buf = find_buf(abs)
  local was_loaded = buf and api.nvim_buf_is_loaded(buf)
  local was_modified = was_loaded and vim.bo[buf].modified
  local created = false
  if not buf then
    buf = vim.fn.bufadd(abs)
    created = true
  end
  if not was_loaded then
    -- A file that isn't open: read it without autocommands (no filetype,
    -- no language server) or a swap file, change it, write it, let it go.
    pcall(function()
      vim.bo[buf].swapfile = false
    end)
    local ok, err = pcall(vim.cmd, ("noautocmd noswapfile call bufload(%d)"):format(buf))
    if not ok then
      if created then
        pcall(api.nvim_buf_delete, buf, { force = true })
      end
      return 0, 0, tostring(err)
    end
  end
  if not vim.bo[buf].modifiable then
    return 0, 0, "the buffer can't be changed ('modifiable' is off)"
  end
  if was_loaded and not was_modified and not same_as_disk(buf, abs) then
    -- Open, unchanged, but the file changed since it was read: writing
    -- the buffer would put back what was there before. Leave it; the
    -- user reloads it and replaces again.
    return 0, count_subs(matches), "stale"
  end
  local done, skipped = 0, 0
  local sorted = vim.list_slice(matches)
  table.sort(sorted, function(a, b)
    return a.lnum > b.lnum
  end)
  local first = true
  for _, m in ipairs(sorted) do
    local cur = api.nvim_buf_get_lines(buf, m.lnum - 1, m.lnum, false)[1]
    if cur ~= m.text then
      -- The line changed since the search.
      skipped = skipped + #m.subs
    else
      for i = #m.subs, 1, -1 do
        local rep = replacement(f.path, m, i)
        if rep == nil then
          skipped = skipped + 1
        else
          local s = m.subs[i]
          api.nvim_buf_call(buf, function()
            -- One undo step for the whole file.
            if first then
              -- Start a new undo step (setting 'undolevels' does that),
              -- apart from the user's own last change.
              vim.bo[buf].undolevels = vim.bo[buf].undolevels
            else
              pcall(vim.cmd, "undojoin")
            end
            api.nvim_buf_set_text(buf, m.lnum - 1, s[1], m.lnum - 1, s[2], vim.split(rep, "\n", { plain = true }))
          end)
          first = false
          done = done + 1
        end
      end
    end
  end
  local how
  if done > 0 then
    if was_modified then
      how = "unsaved"
    else
      local ok, err = pcall(api.nvim_buf_call, buf, function()
        if was_loaded then
          vim.cmd("silent keepalt keepjumps write")
        else
          vim.bo[buf].fixendofline = false
          vim.cmd("silent noautocmd keepalt keepjumps write")
        end
      end)
      how = ok and "saved" or tostring(err)
    end
  end
  if not was_loaded then
    if created then
      pcall(api.nvim_buf_delete, buf, { force = true })
    else
      pcall(api.nvim_buf_delete, buf, { force = true, unload = true })
    end
  end
  return done, skipped, how
end

-- Replace `targets` ({ { file, matches }, ... }), then search again.
local function apply(run, targets)
  if run ~= state.run then
    return
  end
  state.replacing = true
  local done, skipped, files = 0, 0, 0
  local unsaved, errors, stale = {}, {}, {}
  for _, t in ipairs(targets) do
    local ok, d, s, how = pcall(replace_in_file, run, t.file, t.matches)
    if not ok then
      -- Just the message, without the traceback and the file it came from.
      d, s, how = 0, 0, (tostring(d):match("^[^\n]*"):gsub("^.-:%d+: ", ""))
    end
    if how == "stale" then
      stale[#stale + 1] = t.file.path
    else
      skipped = skipped + s
    end
    done = done + d
    if d > 0 then
      files = files + 1
    end
    if how == "stale" then
      -- Told below, and in the panel.
    elseif how == "unsaved" then
      unsaved[#unsaved + 1] = vim.fs.joinpath(run.root, t.file.path)
    elseif how and how ~= "saved" then
      errors[#errors + 1] = t.file.path .. ": " .. how
    end
  end
  state.replacing = false
  local msg = ("Replaced %s in %s"):format(plural(done, "result", "results"), plural(files, "file", "files"))
  if skipped > 0 then
    local why = ("%s skipped: %s changed since the search"):format(
      plural(skipped, "result", "results"),
      skipped == 1 and "its line" or "their lines"
    )
    msg = done == 0 and ("Nothing replaced: " .. why) or (msg .. ". " .. why:gsub("^%l", string.upper))
  end
  if #stale > 0 then
    local why = ("Skipped %s: changed on disk after %s opened"):format(
      table.concat(stale, ", "),
      #stale == 1 and "it was" or "they were"
    )
    msg = (done == 0 and skipped == 0) and ("Nothing replaced. " .. why) or (msg .. ". " .. why)
    state.stale = { root = run.root, paths = stale }
  elseif done == 0 and skipped == 0 then
    msg = "Nothing replaced"
  end
  if #errors > 0 then
    say("Search", msg .. "\nFailed in:\n" .. table.concat(errors, "\n"), vim.log.levels.ERROR)
  elseif #unsaved > 0 then
    local names = vim.tbl_map(function(p)
      return vim.fn.fnamemodify(p, ":t")
    end, unsaved)
    gui.notify(
      msg .. ". " .. plural(#unsaved, "file", "files") .. " had unsaved changes and wasn't saved: " .. table.concat(names, ", "),
      vim.log.levels.WARN,
      {
        actions = {
          {
            label = "Save " .. (#unsaved == 1 and "it" or "them"),
            icon = "save",
            on_click = function()
              for _, p in ipairs(unsaved) do
                local b = find_buf(p)
                if b and api.nvim_buf_is_loaded(b) then
                  pcall(api.nvim_buf_call, b, function()
                    vim.cmd("silent write")
                  end)
                end
              end
            end,
          },
        },
      }
    )
  elseif skipped > 0 or #stale > 0 then
    say("Search", msg, vim.log.levels.WARN)
  else
    say("Search", msg, vim.log.levels.INFO)
  end
  start(true)
end

local function replace(targets)
  local run = state.run
  if not run or not replacing() or #targets == 0 then
    return
  end
  if state.regex then
    local paths = vim.tbl_map(function(t)
      return t.file.path
    end, targets)
    ensure_reps(paths, function()
      apply(run, targets)
    end)
  else
    apply(run, targets)
  end
end

local function live_matches(f)
  if dismissed(f.path) then
    return {}
  end
  return vim.tbl_filter(function(m)
    return not dismissed(f.path, m.lnum)
  end, f.matches)
end

local neighbour

local function replace_item(item)
  if not item then
    return
  end
  -- Keep the keyboard's place: the row after this one, once the search
  -- has run again.
  local nxt = neighbour(item.key, item.kind == "file")
  if nxt and vim.startswith(nxt, "f\31") and nxt ~= file_key(item.file.path) then
    -- The next file: its first result, if it's open.
    nxt = neighbour(nxt) or nxt
  end
  state.reveal_key = nxt
  if item.kind == "match" then
    replace({ { file = item.file, matches = { item.m } } })
  elseif item.kind == "file" then
    replace({ { file = item.file, matches = live_matches(item.file) } })
  end
end

local function replace_all()
  local run = state.run
  if not run or not replacing() or run.status == "running" then
    return
  end
  local targets = {}
  for _, f in ipairs(run.files) do
    local ms = live_matches(f)
    if #ms > 0 then
      targets[#targets + 1] = { file = f, matches = ms }
    end
  end
  if #targets == 0 then
    return
  end
  local n, files = totals(run)
  local prompt = ("Replace %s in %s with “%s”?"):format(plural(n, "result", "results"), plural(files, "file", "files"), state.replace)
  if run.capped then
    prompt = prompt .. " (only the first " .. commas(config.max_results) .. " found)"
  end
  vim.ui.select({ "Replace", "Cancel" }, { prompt = prompt }, function(choice)
    if choice == "Replace" then
      replace(targets)
    end
  end)
end

---------------------------------------------------------------------------
-- Opening and dismissing
---------------------------------------------------------------------------

local function open_item(item, focus)
  if not item or not state.run then
    return
  end
  local f, m = item.file, item.m
  if item.kind == "file" then
    m = live_matches(f)[1]
  end
  if not f or not m then
    return
  end
  local win = editor_win()
  if not win then
    return
  end
  api.nvim_set_current_win(win)
  -- One jump per browse, from where the editor was before it, so Ctrl+O
  -- comes back there and not to each match passed with jump_on_select.
  if not state.marked then
    state.marked = true
    vim.cmd("normal! m'")
  end
  local abs = vim.fs.joinpath(state.run.root, f.path)
  local buf = find_buf(abs)
  if buf and api.nvim_win_get_buf(win) == buf then
    -- already there
  elseif buf and api.nvim_buf_is_loaded(buf) then
    -- keepjumps: switching buffers records a jump, and the browse has one.
    vim.cmd("keepjumps buffer " .. buf)
  else
    -- keepjumps: the jump is recorded above, once per browse.
    local ok, err = pcall(vim.cmd, "keepjumps edit " .. vim.fn.fnameescape(abs))
    if not ok then
      say("Search", tostring(err), vim.log.levels.ERROR)
      return
    end
  end
  buf = api.nvim_win_get_buf(win)
  local row = math.max(1, math.min(m.lnum, api.nvim_buf_line_count(buf)))
  pcall(api.nvim_win_set_cursor, win, { row, m.subs[1][1] })
  api.nvim_win_call(win, function()
    vim.cmd("normal! zv")
    local top, bot = vim.fn.line("w0"), vim.fn.line("w$")
    if row < top or row > bot then
      vim.cmd("normal! zz")
    end
  end)
  tree:set_current(match_key(f.path, m.lnum))
  if focus then
    gui.focus_editor()
  end
end

-- The visible rows' keys, as the tree shows them: { key, depth }.
local function visible_rows()
  local rows = {}
  local run = state.run
  if not run or not run.shown then
    return rows
  end
  for i = 1, state.shown_files do
    local f = run.files[i]
    if live(f) > 0 then
      local fk = file_key(f.path)
      rows[#rows + 1] = { key = fk, depth = 0 }
      if tree:is_expanded(fk) then
        for _, m in ipairs(f.matches) do
          if not dismissed(f.path, m.lnum) then
            rows[#rows + 1] = { key = match_key(f.path, m.lnum), depth = 1 }
          end
        end
      end
    end
  end
  return rows
end

-- The row after `key` among the visible rows (or before it, at the end).
neighbour = function(key, skip_children)
  local rows = visible_rows()
  for i, r in ipairs(rows) do
    if r.key == key then
      local j = i + 1
      if skip_children then
        while rows[j] and rows[j].depth > r.depth do
          j = j + 1
        end
      end
      if rows[j] then
        return rows[j].key
      end
      return rows[i - 1] and rows[i - 1].key
    end
  end
end

local function dismiss(item)
  if not item or not state.run then
    return
  end
  local f = item.file
  local nxt = neighbour(item.key, item.kind == "file")
  if item.kind == "file" then
    state.dismissed[f.path] = true
  else
    state.dismissed[f.path .. "\31" .. item.m.lnum] = true
  end
  rebuild_shown()
  if live(f) == 0 and nxt == file_key(f.path) then
    nxt = nil
  end
  if nxt and tree:get(nxt) then
    tree:reveal(nxt)
  end
  -- Fill up the tree if it dropped below a page.
  add_more(state.run)
  render()
end

---------------------------------------------------------------------------
-- The panel
---------------------------------------------------------------------------

local function set_toggle(name)
  return function()
    state[name] = not state[name]
    start(false)
    render()
  end
end

local function any_expanded()
  local run = state.run
  if not run then
    return false
  end
  for i = 1, state.shown_files do
    if tree:is_expanded(file_key(run.files[i].path)) then
      return true
    end
  end
  return false
end

local function collapse_or_expand()
  local run = state.run
  if not run then
    return
  end
  local open = not any_expanded()
  for i = 1, state.shown_files do
    if live(run.files[i]) > 0 then
      tree:expand(file_key(run.files[i].path), open)
    end
  end
  render()
end

-- Enter in a field: search now, and move the keyboard to the results.
local function to_results()
  local run = state.run
  start(false)
  run = state.run
  if not run then
    return
  end
  local rows = visible_rows()
  if rows[2] then
    tree:reveal(rows[2].key)
  else
    state.reveal_first = true
  end
  render()
  widget:focus({ list = true })
end

local function field(name, props)
  props.key = name .. "#" .. state.gen
  props.value = state.values[name]
  props.clear_on_submit = false
  props.on_change = function(text)
    typed_at = vim.uv.now()
    state[name] = text
    if name == "replace" then
      if state.regex and text ~= "" and state.run and state.run.shown then
        local paths = {}
        for i = 1, state.shown_files do
          paths[#paths + 1] = state.run.files[i].path
        end
        ensure_reps(paths)
      end
      rebuild_shown()
      render()
    else
      search_soon()
    end
  end
  props.on_submit = function(text)
    state[name] = text
    remember()
    to_results()
  end
  props.history = state.history[name]
  return gui.input(props)
end

local function summary()
  local run = state.run
  if not run then
    return nil
  end
  if run.status == "error" then
    return nil -- the body says what failed
  end
  local n, files = totals(run)
  local shown = 0
  for i = 1, state.shown_files do
    shown = shown + live(run.files[i])
  end
  if run.status == "running" and n == 0 then
    return "Searching\u{2026}"
  end
  if n == 0 then
    return "No results"
  end
  local text = plural(n, "result", "results") .. " in " .. plural(files, "file", "files")
  if run.capped then
    -- The search stopped, so there are more files too.
    text = "More than " .. plural(n, "result", "results")
  end
  if shown < n or run.capped then
    text = text .. ": first " .. commas(shown) .. " shown"
  end
  if run.status == "cancelled" then
    text = text .. " (stopped)"
  end
  return text
end

local function centered(icon, hl, lines)
  local col = { grow = true, align = "center", justify = "center", gap = 6, pad = 16, gui.icon(icon, hl) }
  for _, l in ipairs(lines) do
    col[#col + 1] = l
  end
  return gui.col(col)
end

local function body()
  local run = state.run
  if not run then
    return centered("search", "gui.muted", {
      gui.text("Type to search the files in " .. vim.fn.fnamemodify(vim.fn.getcwd(), ":~"), "gui.muted"),
    })
  end
  if run.status == "error" then
    if run.missing then
      return centered("circle-x", "gui.error", {
        gui.text("ripgrep isn't installed, so there's nothing to search with", "gui.fg"),
        gui.text({ { "Install it (" }, { "apt install ripgrep", mono = true }, { ", " }, { "brew install ripgrep", mono = true }, { ") or set " }, { "rg", mono = true }, { " in the options to its path" } }, "gui.muted"),
      })
    end
    local msg = run.error or "rg failed"
    -- rg's messages: "regex parse error:\n    (foo\n    ^\nerror: unclosed group"
    return gui.col({
      grow = true,
      gap = 6,
      pad = 8,
      gui.row({ gap = 6, gui.icon("circle-x", "gui.error"), gui.text("The search failed", "gui.error", { grow = true }) }),
      gui.col({ surface = "sunken", pad = 6, gui.text(msg, nil, { mono = true, size = "small" }) }),
      state.regex and gui.text("Check the regular expression, or turn regular expressions off", "gui.muted", { size = "small" }) or nil,
    })
  end
  local n = totals(run)
  if n == 0 and run.status ~= "running" then
    local hint
    if state.include ~= "" or state.exclude ~= "" then
      hint = "Check the files to include and exclude"
    elseif state.case or state.word or state.regex then
      hint = "Try with fewer options turned on"
    else
      hint = "Files ignored by git and hidden files aren't searched"
    end
    return centered("search", "gui.muted", {
      gui.text({ { "No results for " }, { state.query, mono = true } }, "gui.muted"),
      gui.text(hint, "gui.muted", { size = "small" }),
    })
  end
  if not run.shown then
    return gui.col({ grow = true })
  end
  return gui.tree({
    model = tree,
    grow = true,
    on_select = function(args)
      if config.jump_on_select and args.item and args.item.kind == "match" then
        open_item(args.item, false)
      end
    end,
    on_open = function(args)
      remember()
      open_item(args.item, args.via == "key")
    end,
    on_near_end = function()
      local r = state.run
      if r and state.shown_files < #r.files then
        state.limit = state.limit + config.page
        add_more(r)
        render()
      end
    end,
    row_actions = {
      {
        id = "replace",
        icon = "replace",
        label = "Replace",
        key = "r",
        on_click = function(a)
          replace_item(a.item)
        end,
      },
      {
        id = "dismiss",
        icon = "x",
        label = "Dismiss",
        key = "x",
        on_click = function(a)
          dismiss(a.item)
        end,
      },
    },
    menu = function(args)
      local item = args.item
      if not item then
        return {}
      end
      local file = item.kind == "file"
      return {
        { label = file and "Open file" or "Go to result", icon = "arrow-right", on_click = function(a)
          open_item(a.item, true)
        end },
        { label = file and "Replace in this file" or "Replace", icon = "replace", key = "r", disabled = not replacing(), on_click = function(a)
          replace_item(a.item)
        end },
        { label = "Dismiss", icon = "x", key = "x", on_click = function(a)
          dismiss(a.item)
        end },
        { label = "Copy path", icon = "copy", on_click = function(a)
          local p = a.item.file.path
          vim.fn.setreg('"', p)
          if vim.fn.has("clipboard") == 1 then
            pcall(vim.fn.setreg, "+", p)
          end
        end },
      }
    end,
  })
end

-- Draw the panel, or with `typing_pause` set, wait until typing pauses.
local draw
render = function()
  if not widget then
    return
  end
  local wait = typed_at + config.typing_pause - vim.uv.now()
  if wait > 0 then
    render_timer = render_timer or vim.uv.new_timer()
    render_timer:stop()
    render_timer:start(wait, 0, vim.schedule_wrap(function()
      render()
    end))
    return
  end
  draw()
end

-- Files the last replace left alone because they changed on disk after
-- they were opened: what happened, and a way to pick up the change.
local function stale_bar()
  local stale = state.stale
  if not stale then
    return nil
  end
  local n = #stale.paths
  local names = vim.list_slice(stale.paths, 1, 3)
  local list = table.concat(names, ", ")
  if n > 3 then
    list = ("%s and %d more"):format(list, n - 3)
  end
  local text = n == 1 and ("%s changed on disk since it was opened, so it was skipped. Reload it, then replace again"):format(list)
    or ("%s changed on disk since they were opened, so they were skipped. Reload them, then replace again"):format(list)
  return gui.col({
    pad = 4,
    gui.col({
      gap = 6,
      pad = 8,
      surface = "outline",
      gui.row({
        gap = 6,
        gui.icon("triangle-alert", "gui.warn"),
        gui.text(text, nil, { grow = true, tooltip = n > 3 and table.concat(stale.paths, "\n") or nil }),
        gui.button({ icon = "x", tooltip = "Close", on_click = function()
          state.stale = nil
          render()
        end }),
      }),
      gui.row({
        gap = 4,
        gui.button({
          label = "Reload and search again",
          icon = "refresh-cw",
          hl = "gui.primary",
          tooltip = "Saving the old buffer would undo the change on disk",
          on_click = function()
            for _, p in ipairs(stale.paths) do
              local b = find_buf(vim.fs.joinpath(stale.root, p))
              if b and api.nvim_buf_is_loaded(b) and not vim.bo[b].modified then
                -- :edit, not :checktime: the time may not have changed.
                pcall(api.nvim_buf_call, b, function()
                  vim.cmd("silent edit")
                end)
              end
            end
            state.stale = nil
            start(true)
          end,
        }),
      }),
    }),
  })
end

draw = function()
  local run = state.run
  local has_results = run and run.shown and totals(run) > 0
  local text = summary()
  local expanded = any_expanded()
  widget:set(gui.col({
    grow = true,
    gui.col({
      pad = 4,
      gap = 4,
      gui.row({
        gap = 4,
        field("query", { placeholder = "Search", grow = true, mono = true, autofocus = true }),
        gui.button({ icon = "case-sensitive", tooltip = "Match case", pressed = state.case, key = "<M-c>", on_click = set_toggle("case") }),
        gui.button({ icon = "whole-word", tooltip = "Match whole word", pressed = state.word, key = "<M-w>", on_click = set_toggle("word") }),
        gui.button({ icon = "regex", tooltip = "Use regular expression", pressed = state.regex, key = "<M-r>", on_click = set_toggle("regex") }),
      }),
      gui.row({
        gap = 4,
        field("replace", { placeholder = state.regex and "Replace ($1 for a group)" or "Replace", grow = true, mono = true }),
        gui.button({
          icon = "replace",
          tooltip = "Replace all",
          key = "R",
          disabled = not (replacing() and has_results and run.status ~= "running"),
          on_click = replace_all,
        }),
      }),
      field("include", { placeholder = "Files to include (src, *.lua)", mono = true }),
      field("exclude", { placeholder = "Files to exclude", mono = true }),
    }),
    run and gui.row({
      pad = 4,
      gap = 6,
      run and run.status == "running" and gui.spinner() or nil,
      gui.text(text or "", "gui.muted", { size = "small", wrap = false, grow = true }),
      gui.button({ icon = "refresh-cw", tooltip = "Search again", key = "<F5>", on_click = function()
        start(true)
      end }),
      gui.button({
        icon = expanded and "chevrons-down-up" or "chevrons-up-down",
        tooltip = expanded and "Collapse all" or "Expand all",
        key = "W",
        disabled = not has_results,
        on_click = collapse_or_expand,
      }),
      gui.button({ icon = "x", tooltip = "Clear search", key = "<C-l>", on_click = function()
        M.clear()
      end }),
    }) or nil,
    stale_bar(),
    body(),
  }))
end

---------------------------------------------------------------------------
-- API
---------------------------------------------------------------------------

local function escape_regex(s)
  return (s:gsub("[%^%$%(%)%%%.%[%]%*%+%-%?%{%}|\\]", "\\%0"))
end

--- Show the panel and give the query field the keyboard. opts (all
--- optional): query, replace, include, exclude (text for the fields);
--- match_case, whole_word, regex (the toggles). A query is escaped when
--- regex is on and wasn't asked for, so a selection is searched as text.
function M.open(opts)
  if not widget then
    return
  end
  opts = opts or {}
  local set = false
  if opts.match_case ~= nil then
    state.case = opts.match_case and true or false
  end
  if opts.whole_word ~= nil then
    state.word = opts.whole_word and true or false
  end
  if opts.regex ~= nil then
    state.regex = opts.regex and true or false
  end
  for _, name in ipairs({ "query", "replace", "include", "exclude" }) do
    local v = opts[name]
    if v ~= nil then
      v = tostring(v):gsub("\n.*", "")
      if name == "query" and state.regex and opts.regex == nil then
        v = escape_regex(v)
      end
      state[name] = v
      set = true
    end
  end
  if set then
    state.gen = state.gen + 1
    state.values = { query = state.query, replace = state.replace, include = state.include, exclude = state.exclude }
  end
  start(false)
  render()
  -- Typing goes on in the query, as from Telescope's prompt.
  widget:focus({ insert = true })
end

--- The visual selection (its first line) in visual mode, else the word
--- under the cursor, as the query: for a mapping in both modes.
function M.open_cursor(opts)
  local text
  local mode = api.nvim_get_mode().mode
  if mode:match("^[vV\22]") then
    local ok, lines = pcall(vim.fn.getregion, vim.fn.getpos("v"), vim.fn.getpos("."), { type = mode })
    text = ok and lines[1] or nil
    api.nvim_feedkeys(api.nvim_replace_termcodes("<Esc>", true, false, true), "nx", false)
  else
    text = vim.fn.expand("<cword>")
  end
  M.open(vim.tbl_extend("force", opts or {}, { query = text }))
end

--- Clear the query, replacement and results.
function M.clear()
  cancel()
  state.query, state.replace = "", ""
  state.gen = state.gen + 1
  state.values = { query = "", replace = "", include = state.include, exclude = state.exclude }
  start(true)
  render()
end

--- Search again with the same query.
function M.refresh()
  start(true)
end

-- For tests.
function M._state()
  return state, tree
end

M._config = function()
  return config
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    local _, moved = gpui.check_opts("gpui.search.setup", config, opts, nil, RENAMED)
    opts = moved
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  state.case = config.match_case and true or false
  state.word = config.whole_word and true or false
  state.regex = config.regex and true or false
  state.limit = config.page
  tree = gui.tree_model()
  widget = gui.widget({
    id = "search",
    title = "Search",
    icon = "search",
    on_blur = function()
      state.marked = false
    end,
  })
  render()

  local group = api.nvim_create_augroup("gpui.search", { clear = true })
  local again = vim.uv.new_timer()
  local function search_again()
    again:stop()
    again:start(300, 0, vim.schedule_wrap(function()
      local run = state.run
      if run and widget.visible and run.status ~= "running" then
        start(true)
      end
    end))
  end
  -- Another folder: search there.
  api.nvim_create_autocmd("DirChanged", { group = group, callback = search_again })
  api.nvim_create_autocmd("BufWritePost", {
    group = group,
    callback = function()
      if config.refresh_on_write and not state.replacing then
        search_again()
      end
    end,
  })

  api.nvim_create_user_command("Search", function(o)
    local text = o.args
    if text == "" and o.range > 0 then
      local lines = api.nvim_buf_get_lines(0, o.line1 - 1, o.line1, false)
      local s, e = vim.fn.getpos("'<"), vim.fn.getpos("'>")
      if s[2] == e[2] and lines[1] then
        text = lines[1]:sub(s[3], math.min(e[3], #lines[1]))
      else
        text = lines[1] or ""
      end
    end
    M.open(text ~= "" and { query = text } or nil)
  end, { nargs = "*", range = true, desc = "Search panel: open it, searching for the text given or the selection" })
end

return M
