-- A Tests panel: a front end for neotest (nvim-neotest/neotest). The test
-- tree of every adapter with each test's status, the selected test's
-- output and errors beside it, and buttons and keys to run all, the file,
-- the nearest test, the failed ones again, to debug (with nvim-dap), stop
-- and run on save. Failures become diagnostics, so they show in Problems.
--
-- neotest does the work: this is one of its consumers. Add it to
-- neotest's setup for the best result:
--
--   require("neotest").setup({
--     adapters = { ... },
--     consumers = { gpui_tests = require("gpui.tests").consumer },
--   })
--
-- Without that it finds neotest's client by itself (see attach() below).
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api
local uv = vim.uv
local S = vim.diagnostic.severity

local config = {
  -- A status bar item with the pass and fail counts, once tests have run.
  status = true,
  -- Failures as diagnostics (namespace "gpui.tests"), for the Problems
  -- panel. "auto" leaves the files neotest's own diagnostic consumer
  -- covers (open buffers) to it and does the rest; true does all of them;
  -- false none.
  diagnostics = "auto",
  -- Mark the test nearest the cursor in the tree.
  follow_cursor = true,
  -- Run on save, at startup.
  watch = false,
  -- Find neotest's client when the panel isn't in neotest's `consumers`.
  attach = true,
  -- Expand a test file when it has at most this many files in its
  -- adapter (bigger suites start folded).
  max_files_to_expand = 20,
  -- Largest output file read into the panel (bytes; the end is kept).
  max_output = 2 * 1024 * 1024,
}

-- Options' old names, which still work with a warning (gui.check_opts).
local RENAMED = { expand_files_max = "max_files_to_expand" }

local gui
local widget
local tree -- tree model
local errors_model -- the selected test's errors
local log -- the selected test's output
local status
local ns
local rebuild_timer, watch_timer

local state = {
  neotest = "missing", -- "missing" | "not_loaded" | "not_setup" | "ready"
  client = nil,
  raw_listeners = false, -- listening through the client's own table
  loading = false, -- asked neotest for its adapters, no answer yet
  adapters = {}, -- adapter ids, in order
  trees = {}, -- adapter -> plain position tree
  results = {}, -- adapter -> pos id -> result
  running = {}, -- adapter -> pos id -> root id
  roots = {}, -- adapter -> root id -> start time (runs in progress)
  last_at = {}, -- adapter -> time of the last result
  durations = {}, -- key -> ms
  nodes = {}, -- key -> { adapter, pos, parent }
  files = {}, -- path -> { adapter = key of file node }
  selected = nil,
  current = nil,
  watch = false,
  shown_output = nil, -- what the log holds: key .. result identity
  diag_bufs = {},
  editor_buf = nil,
  dirty = true,
}

local function now()
  return uv.hrtime() / 1e6
end

local function fmt_duration(ms)
  if not ms then
    return nil
  end
  if ms < 1000 then
    return ("%dms"):format(ms)
  end
  if ms < 60000 then
    return ("%.1fs"):format(ms / 1000)
  end
  return ("%d:%02d"):format(math.floor(ms / 60000), math.floor(ms / 1000) % 60)
end

local function plural(n, one, many)
  return n .. " " .. (n == 1 and one or (many or one .. "s"))
end

local function key_of(adapter, id)
  return adapter .. "\31" .. id
end

local function adapter_key(adapter)
  return "adapter\31" .. adapter
end

-- "neotest-python:/path/to/root" -> "python", "/path/to/root"
local function adapter_parts(adapter)
  local name, root = adapter:match("^(.-):(.*)$")
  name = name or adapter
  return (name:gsub("^neotest%-", "")), root
end

local function installed(mod)
  return package.loaded[mod] ~= nil or #api.nvim_get_runtime_file("lua/" .. mod .. "/init.lua", false) > 0
    or #api.nvim_get_runtime_file("lua/" .. mod .. ".lua", false) > 0
end

local function has_dap()
  return installed("dap")
end

local function async(fn)
  local ok, nio = pcall(require, "nio")
  if ok and nio.run then
    nio.run(function()
      local ok2, err = pcall(fn)
      if not ok2 then
        vim.schedule(function()
          say("Tests", tostring(err), vim.log.levels.ERROR)
        end)
      end
    end)
  else
    fn()
  end
end

-- File icons: nvim-web-devicons if it's installed.
local devicons_ok, devicons = pcall(require, "nvim-web-devicons")
local function file_icon(path)
  if devicons_ok and path then
    local icon, hl = devicons.get_icon(vim.fs.basename(path), vim.fn.fnamemodify(path, ":e"), { default = false })
    if icon then
      return icon, hl
    end
  end
  return "file-code", "gui.muted"
end

---------------------------------------------------------------------------
-- Reading neotest's state
---------------------------------------------------------------------------

-- neotest's trees are objects with methods; keep a plain copy.
local function snapshot(node)
  local d = node:data()
  local out = { id = d.id, type = d.type, name = d.name, path = d.path, range = d.range, children = {} }
  for _, child in ipairs(node:children()) do
    out.children[#out.children + 1] = snapshot(child)
  end
  return out
end

local function copy_results(results)
  local out = {}
  for id, r in pairs(results or {}) do
    out[id] = { status = r.status, short = r.short, output = r.output, errors = r.errors }
  end
  return out
end

local schedule_rebuild -- forward

local function index_tree(adapter, root)
  local files = 0
  local function walk(node, parent)
    local key = key_of(adapter, node.id)
    state.nodes[key] = { adapter = adapter, pos = node, parent = parent }
    if node.type == "file" then
      files = files + 1
      state.files[node.path] = state.files[node.path] or {}
      state.files[node.path][adapter] = key
    end
    for _, c in ipairs(node.children) do
      walk(c, key)
    end
  end
  walk(root, adapter_key(adapter))
  return files
end

local function reindex()
  state.nodes, state.files = {}, {}
  for _, a in ipairs(state.adapters) do
    if state.trees[a] then
      state.trees[a].file_count = index_tree(a, state.trees[a])
    end
  end
end

local function set_tree(adapter, snap)
  if not vim.tbl_contains(state.adapters, adapter) then
    state.adapters[#state.adapters + 1] = adapter
    table.sort(state.adapters)
  end
  state.trees[adapter] = snap
  state.results[adapter] = state.results[adapter] or {}
  state.running[adapter] = state.running[adapter] or {}
  state.roots[adapter] = state.roots[adapter] or {}
  reindex()
  schedule_rebuild()
end

-- Load every adapter's tree and results (on attaching, and when asked).
local function load_all()
  local client = state.client
  if not client then
    return
  end
  state.loading = true
  async(function()
    local ids = client:get_adapters() or {}
    local got = {}
    for _, a in ipairs(ids) do
      local t = client:get_position(nil, { adapter = a })
      got[#got + 1] = { a, t and snapshot(t), copy_results(client:get_results(a)) }
    end
    vim.schedule(function()
      state.loading = false
      for _, g in ipairs(got) do
        if g[2] then
          state.results[g[1]] = vim.tbl_extend("force", state.results[g[1]] or {}, g[3])
          set_tree(g[1], g[2])
        end
      end
      schedule_rebuild()
    end)
  end)
end

---------------------------------------------------------------------------
-- Diagnostics
---------------------------------------------------------------------------

local function neotest_diagnostics_on()
  local ok, cfg = pcall(require, "neotest.config")
  return ok and type(cfg) == "table" and cfg.diagnostic and cfg.diagnostic.enabled ~= false
end

local function publish()
  if not config.diagnostics or not ns then
    return
  end
  local by_path = {}
  local leave_open = config.diagnostics == "auto" and neotest_diagnostics_on()
  for _, a in ipairs(state.adapters) do
    for id, r in pairs(state.results[a] or {}) do
      local n = state.nodes[key_of(a, id)]
      if n and n.pos.type == "test" and r.status == "failed" and n.pos.path then
        local path = n.pos.path
        if not (leave_open and vim.fn.bufloaded(path) == 1) then
          local errs = r.errors or {}
          if #errs == 0 then
            errs = { { message = "Test failed: " .. n.pos.name } }
          end
          for _, e in ipairs(errs) do
            by_path[path] = by_path[path] or {}
            table.insert(by_path[path], {
              lnum = e.line or (n.pos.range and n.pos.range[1]) or 0,
              col = 0,
              severity = e.severity or S.ERROR,
              message = vim.trim(e.message or "failed"),
              source = n.pos.name,
            })
          end
        end
      end
    end
  end
  local bufs = {}
  for path, list in pairs(by_path) do
    local buf = vim.fn.bufadd(path)
    bufs[buf] = true
    vim.diagnostic.set(ns, buf, list)
  end
  for buf in pairs(state.diag_bufs) do
    if not bufs[buf] and api.nvim_buf_is_valid(buf) then
      vim.diagnostic.reset(ns, buf)
    end
  end
  state.diag_bufs = bufs
end

---------------------------------------------------------------------------
-- Building the tree
---------------------------------------------------------------------------

local function result_of(key)
  local n = state.nodes[key]
  if not n then
    return nil
  end
  return state.results[n.adapter] and state.results[n.adapter][n.pos.id]
end

local function is_running(key)
  local n = state.nodes[key]
  if not n then
    return false
  end
  return state.running[n.adapter] and state.running[n.adapter][n.pos.id] ~= nil and not result_of(key)
end

local status_look = {
  passed = { icon = "circle-check", hl = "gui.ok", word = "passed" },
  failed = { icon = "circle-x", hl = "gui.error", word = "failed" },
  skipped = { icon = "circle-slash", hl = "gui.muted", word = "skipped" },
}

-- Counts of the tests under a node: { passed, failed, skipped, running, total }.
local function count(adapter, node, acc)
  acc = acc or { passed = 0, failed = 0, skipped = 0, running = 0, total = 0 }
  if node.type == "test" then
    acc.total = acc.total + 1
    local key = key_of(adapter, node.id)
    local r = result_of(key)
    if r and acc[r.status] then
      acc[r.status] = acc[r.status] + 1
    elseif is_running(key) then
      acc.running = acc.running + 1
    end
  end
  for _, c in ipairs(node.children) do
    count(adapter, c, acc)
  end
  return acc
end

local function counts_badge(c)
  local out = {}
  local function add(n, hl, word)
    if n > 0 then
      if #out > 0 then
        out[#out + 1] = { "  " }
      end
      out[#out + 1] = gui.dot(hl, { tooltip = plural(n, "test") .. " " .. word })
      out[#out + 1] = { " " .. n }
    end
  end
  add(c.failed, "gui.error", "failed")
  add(c.passed, "gui.ok", "passed")
  add(c.skipped, "gui.muted", "skipped")
  if #out == 0 and c.running == 0 and c.total > 0 then
    out[#out + 1] = { plural(c.total, "test"), "gui.muted" }
  end
  return out
end

local function counts_tip(c)
  local parts = {}
  for _, k in ipairs({ "failed", "passed", "skipped", "running" }) do
    if c[k] > 0 then
      parts[#parts + 1] = c[k] .. " " .. k
    end
  end
  local s = plural(c.total, "test")
  if #parts > 0 then
    s = s .. ": " .. table.concat(parts, ", ")
  end
  return s
end

local function node_item(adapter, node, small_suite)
  local key = key_of(adapter, node.id)
  local r = result_of(key)
  local running = is_running(key)
  local item = {
    key = key,
    text = node.name,
    adapter = adapter,
    pos_id = node.id,
    actions = running and { "stop" } or (has_dap() and { "run", "debug" } or { "run" }),
  }
  if node.type == "test" then
    item.icon, item.icon_hl = "flask-conical", "gui.muted"
    item.mono = true
    local badge = {}
    local look = r and status_look[r.status]
    if look then
      local dur = fmt_duration(state.durations[key])
      if dur then
        badge[#badge + 1] = { dur .. " ", "gui.muted" }
      end
      badge[#badge + 1] = { icon = look.icon, hl = look.hl, tooltip = look.word:gsub("^%l", string.upper) }
    end
    item.badge = badge
    local tip = { node.name }
    if running then
      tip[#tip + 1] = "Running"
    elseif look then
      tip[#tip + 1] = look.word:gsub("^%l", string.upper) .. (state.durations[key] and (" in " .. fmt_duration(state.durations[key])) or "")
    else
      tip[#tip + 1] = "Not run yet"
    end
    for _, e in ipairs(r and r.errors or {}) do
      tip[#tip + 1] = vim.trim(e.message or "")
    end
    if node.range then
      tip[#tip + 1] = vim.fn.fnamemodify(node.path, ":~:.") .. ":" .. (node.range[1] + 1)
    end
    item.tooltip = table.concat(tip, "\n")
  else
    local c = count(adapter, node)
    if node.type == "file" then
      item.icon, item.icon_hl = file_icon(node.path)
      item.expanded = small_suite
    elseif node.type == "namespace" then
      item.icon, item.icon_hl = "braces", "gui.muted"
      item.mono = true
      item.expanded = true
    else
      item.icon, item.icon_hl = "folder", "gui.muted"
      item.expanded = true
    end
    item.badge = counts_badge(c)
    item.tooltip = (node.type == "namespace" and node.name or vim.fn.fnamemodify(node.path, ":~:.")) .. "\n" .. counts_tip(c)
    running = running or c.running > 0
    item.children = {}
    for _, child in ipairs(node.children) do
      item.children[#item.children + 1] = node_item(adapter, child, small_suite)
    end
  end
  item.busy = running or nil
  return item
end

local function build_items()
  local items = {}
  for _, a in ipairs(state.adapters) do
    local root = state.trees[a]
    if root then
      local name, path = adapter_parts(a)
      local c = count(a, root)
      local small = (root.file_count or 0) <= config.max_files_to_expand
      local children = {}
      for _, child in ipairs(root.children) do
        children[#children + 1] = node_item(a, child, small)
      end
      items[#items + 1] = {
        key = adapter_key(a),
        text = vim.fs.basename(path or root.path or a),
        desc = name,
        icon = "package",
        icon_hl = "gui.muted",
        expanded = true,
        busy = c.running > 0 or nil,
        badge = counts_badge(c),
        tooltip = (path and vim.fn.fnamemodify(path, ":~") or a) .. " (" .. name .. ")\n" .. counts_tip(c),
        children = children,
        adapter = a,
        pos_id = root.id,
        actions = { "run" },
      }
    end
  end
  return items
end

local function total_counts()
  local c = { passed = 0, failed = 0, skipped = 0, running = 0, total = 0 }
  for _, a in ipairs(state.adapters) do
    if state.trees[a] then
      count(a, state.trees[a], c)
    end
  end
  return c
end

---------------------------------------------------------------------------
-- The editor's file and the nearest test
---------------------------------------------------------------------------

local function is_editor_buf(buf)
  return buf and api.nvim_buf_is_valid(buf) and vim.bo[buf].buftype == "" and api.nvim_buf_get_name(buf) ~= ""
end

local function editor_file()
  local buf = state.editor_buf
  if not is_editor_buf(buf) then
    buf = api.nvim_get_current_buf()
    if not is_editor_buf(buf) then
      return nil
    end
  end
  local path = vim.fs.normalize(api.nvim_buf_get_name(buf))
  local real = uv.fs_realpath(path) or path
  local win = vim.fn.bufwinid(buf)
  local row = win ~= -1 and api.nvim_win_get_cursor(win)[1] - 1 or 0
  return real, row, path
end

-- The file node of a path (in its first adapter).
local function file_node(path)
  local by = path and state.files[path]
  if not by then
    return nil
  end
  for _, a in ipairs(state.adapters) do
    if by[a] then
      return by[a], a
    end
  end
end

-- neotest's "nearest": the last position starting at or above the row
-- (in tree order, so the deepest), or the file.
local function nearest(path, row)
  local fkey, adapter = file_node(path)
  if not fkey then
    return nil
  end
  local best = fkey
  local function walk(node)
    if node.range and node.range[1] <= row then
      best = key_of(adapter, node.id)
    end
    for _, c in ipairs(node.children) do
      walk(c)
    end
  end
  local n = state.nodes[fkey]
  for _, c in ipairs(n.pos.children) do
    walk(c)
  end
  return best, adapter
end

local function follow_cursor()
  if not config.follow_cursor or not tree then
    return
  end
  local path, row = editor_file()
  local key = path and nearest(path, row) or nil
  if key and state.nodes[key] and state.nodes[key].pos.type == "file" then
    key = nil -- only tests and namespaces are "current"
  end
  if key ~= state.current then
    state.current = key
    tree:set_current(key, key and { scroll = true } or nil)
  end
end

---------------------------------------------------------------------------
-- Running
---------------------------------------------------------------------------

local function neotest()
  local ok, nt = pcall(require, "neotest")
  if ok and nt.run then
    return nt
  end
  say("Tests", "neotest isn't set up", vim.log.levels.WARN)
end

local function run_key(key, extra)
  local nt = neotest()
  local n = state.nodes[key]
  if not nt or not n then
    return
  end
  local args = vim.tbl_extend("force", { n.pos.id, adapter = n.adapter }, extra or {})
  nt.run.run(args)
end

function M.run_all()
  local nt = neotest()
  if not nt then
    return
  end
  if #state.adapters == 0 then
    say("Tests", "no tests found", vim.log.levels.INFO)
    return
  end
  for _, a in ipairs(state.adapters) do
    nt.run.run({ suite = true, adapter = a })
  end
end

function M.run_file()
  local path = editor_file()
  local key = file_node(path)
  if not key then
    say("Tests", "the current file has no tests", vim.log.levels.INFO)
    return
  end
  run_key(key)
end

function M.run_nearest(extra)
  local path, row = editor_file()
  local key = path and nearest(path, row)
  if not key then
    say("Tests", "no test near the cursor", vim.log.levels.INFO)
    return
  end
  run_key(key, extra)
end

function M.debug_nearest()
  if not has_dap() then
    say("Tests", "debugging needs nvim-dap", vim.log.levels.WARN)
    return
  end
  M.run_nearest({ strategy = "dap" })
end

local function failed_keys()
  local out = {}
  for _, a in ipairs(state.adapters) do
    for id, r in pairs(state.results[a] or {}) do
      local key = key_of(a, id)
      local n = state.nodes[key]
      if r.status == "failed" and n and n.pos.type == "test" then
        out[#out + 1] = key
      end
    end
  end
  table.sort(out)
  return out
end

-- Like neotest's summary "run marked": one run per failed test.
function M.run_failed()
  local keys = failed_keys()
  if #keys == 0 then
    say("Tests", "no failed tests", vim.log.levels.INFO)
    return
  end
  for _, key in ipairs(keys) do
    run_key(key)
  end
end

local function any_running()
  for _, a in ipairs(state.adapters) do
    if next(state.roots[a] or {}) then
      return true
    end
  end
  return false
end

function M.stop()
  local nt = neotest()
  if not nt then
    return
  end
  for _, a in ipairs(state.adapters) do
    for root in pairs(state.roots[a] or {}) do
      nt.run.stop({ root, adapter = a })
    end
  end
end

local function stop_key(key)
  local nt = neotest()
  local n = state.nodes[key]
  if not nt or not n then
    return
  end
  -- Stop the run this position is part of.
  local root = state.running[n.adapter] and state.running[n.adapter][n.pos.id] or n.pos.id
  nt.run.stop({ root, adapter = n.adapter })
end

---------------------------------------------------------------------------
-- The panel
---------------------------------------------------------------------------

local render

local function read_output(path)
  if not path then
    return nil
  end
  local fd = io.open(path, "rb")
  if not fd then
    return nil
  end
  local size = fd:seek("end")
  local from = math.max(0, size - config.max_output)
  fd:seek("set", from)
  local text = fd:read("*a")
  fd:close()
  if from > 0 then
    text = "\27[2m(the first " .. from .. " bytes are left out)\27[0m\n" .. text:gsub("^[^\n]*\n", "")
  end
  return text
end

local function update_output()
  if not log then
    return
  end
  local key = state.selected
  local n = key and state.nodes[key]
  local r = key and result_of(key)
  local ident = tostring(key) .. "\31" .. tostring(r and (r.output or "") .. (r.short and #r.short or 0) .. r.status)
  if ident == state.shown_output then
    return
  end
  state.shown_output = ident
  if n then
    local _, root = adapter_parts(n.adapter)
    log.cwd = root or vim.fn.getcwd()
  end
  local text
  if r then
    if n and n.pos.type == "test" and r.short and r.short ~= "" then
      text = r.short
    else
      text = read_output(r.output) or r.short
    end
  end
  log:set(text or "")
  local errs = {}
  for i, e in ipairs(r and r.errors or {}) do
    local line = e.line or (n and n.pos.range and n.pos.range[1])
    errs[#errs + 1] = {
      key = tostring(i),
      text = vim.trim(e.message or ""):match("^[^\n]*"),
      tooltip = vim.trim(e.message or ""),
      icon = "circle-x",
      icon_hl = "gui.error",
      badge = line and { { "line " .. (line + 1), "gui.muted" } } or nil,
      path = n and n.pos.path,
      line = line,
    }
  end
  errors_model:set(errs)
end

-- Show a file at a line in the editor. gui.open_location also gives the
-- editor the keyboard, which is right from the keyboard (Enter) but not
-- for a click, where the keyboard stays in the panel.
local function show_location(path, line, col, focus)
  if focus then
    return gui.open_location(path, line, col)
  end
  local function is_split(win)
    local cfg = api.nvim_win_get_config(win)
    return cfg.relative == "" and not cfg.external
  end
  local win = api.nvim_get_current_win()
  if not is_split(win) then
    win = nil
    for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
      if is_split(w) then
        win = w
        break
      end
    end
  end
  if not win then
    return
  end
  api.nvim_set_current_win(win)
  if not pcall(vim.cmd.edit, vim.fn.fnameescape(path)) then
    return
  end
  local last = api.nvim_buf_line_count(0)
  pcall(api.nvim_win_set_cursor, win, { math.max(1, math.min(line or 1, last)), math.max(0, (col or 1) - 1) })
  vim.cmd("normal! zv")
  local top, bot = vim.fn.line("w0"), vim.fn.line("w$")
  if (line or 1) < top or (line or 1) > bot then
    vim.cmd("normal! zz")
  end
end

local function open_pos(key, focus)
  local n = state.nodes[key]
  if not n or not n.pos.path or n.pos.type == "dir" then
    return
  end
  show_location(n.pos.path, n.pos.range and (n.pos.range[1] + 1) or 1, 1, focus)
end

-- A run in progress, in the status bar's progress item, where it can be
-- cancelled. false once we know this Neovim has no progress messages.
local progress, progress_text

local function update_progress(running, c)
  if running and progress ~= false then
    local text = c.running .. " running"
    if c.failed > 0 then
      text = text .. ", " .. c.failed .. " failed"
    end
    if not progress then
      local p = gui.task and gui.task({
        title = "Tests",
        text = text,
        source = "gpui.tests",
        -- The panel and our own item show the results.
        notify = false,
        on_cancel = function()
          M.stop()
        end,
      }) or {}
      progress = p.id and p or false
    elseif text ~= progress_text then
      progress:update(text)
    end
    progress_text = text
  elseif not running and progress then
    progress:done(c.failed > 0 and "failed" or "success")
    progress, progress_text = nil, nil
  end
end

-- The count on the panel's dock tab, sent only when it changes.
local tab_badge = {}
local function set_badge(badge, hl)
  if widget and (tab_badge[1] ~= badge or tab_badge[2] ~= hl) then
    tab_badge = { badge, hl }
    widget:update({ badge = badge or false, badge_hl = hl or false })
  end
end

local function update_status()
  if not gui then
    return
  end
  local c = total_counts()
  local running = any_running()
  -- Failures on the tab, so they show with the panel closed or behind
  -- another tab.
  set_badge(c.failed > 0 and c.failed or nil, c.failed > 0 and "gui.error" or nil)
  -- The progress item shows a run (and can stop it) without our own item.
  update_progress(running, c)
  if not config.status then
    return
  end
  if c.passed + c.failed + c.skipped == 0 and not running then
    if status then
      status:remove()
      status = nil
    end
    return
  end
  local text = {}
  if c.failed > 0 then
    text[#text + 1] = gui.dot("gui.error", { tooltip = c.failed .. " failed" })
    text[#text + 1] = { " " .. c.failed .. "  " }
  end
  text[#text + 1] = gui.dot("gui.ok", { tooltip = c.passed .. " passed" })
  text[#text + 1] = { " " .. c.passed }
  -- A run reported as progress shows in the progress item instead.
  local busy = running and not progress
  if busy then
    text[#text + 1] = { "  running " .. c.running, "gui.muted" }
  end
  if not status then
    status = gui.status_item({ id = "tests" })
  end
  status:set({
    icon = "flask-conical",
    busy = busy or nil,
    text = text,
    tooltip = counts_tip(c) .. "\nClick to " .. ((widget and widget.visible) and "hide" or "show") .. " Tests",
    on_click = function()
      M.toggle()
    end,
  })
end

local function rebuild()
  if tree then
    tree:set(build_items())
  end
  publish()
  update_status()
  if widget and widget.visible then
    state.dirty = false
    update_output()
    follow_cursor()
    render()
  else
    state.dirty = true
  end
end

schedule_rebuild = function()
  rebuild_timer = rebuild_timer or uv.new_timer()
  rebuild_timer:stop()
  rebuild_timer:start(40, 0, vim.schedule_wrap(rebuild))
end

-- Renders asked for in one turn (on_select, then on_open for the same
-- click) are drawn once.
local render_pending = false
local function render_soon()
  if render_pending then
    return
  end
  render_pending = true
  vim.schedule(function()
    render_pending = false
    render()
  end)
end

local function empty(icon, text, sub, button)
  return gui.col({
    grow = true,
    align = "center",
    justify = "center",
    gap = 6,
    pad = 16,
    gui.icon(icon, "gui.muted"),
    gui.text(text, "gui.muted"),
    sub and gui.text(sub, "gui.muted", { size = "small" }),
    button,
  })
end

local function output_pane()
  local key = state.selected
  local n = key and state.nodes[key]
  if not n then
    return empty("scroll-text", "Select a test to see its output")
  end
  local r = result_of(key)
  local running = is_running(key)
  local word, hl
  if running then
    word, hl = "Running", "gui.muted"
  elseif r and status_look[r.status] then
    word = status_look[r.status].word:gsub("^%l", string.upper)
    hl = r.status == "failed" and "gui.error" or "gui.muted"
    if state.durations[key] then
      word = word .. " in " .. fmt_duration(state.durations[key])
    end
  else
    word, hl = "Not run yet", "gui.muted"
  end
  local has_errors = r and r.errors and #r.errors > 0
  return gui.col({
    grow = true,
    pad = 4,
    gap = 4,
    gui.row({
      gap = 6,
      running and gui.spinner(),
      gui.text({ { n.pos.name, "gui.fg", mono = n.pos.type ~= "dir" and n.pos.type ~= "file" } }, nil, { wrap = false }),
      gui.text(word, hl, { size = "small", wrap = false, grow = true }),
    }),
    has_errors and gui.list({
      model = errors_model,
      max_rows = 4,
      on_open = function(args)
        local it = args.item
        if it and it.path then
          show_location(it.path, (it.line or 0) + 1, 1, args.via == "key")
        end
      end,
    }) or nil,
    gui.log({
      model = log,
      empty = running and "Running\u{2026} the output shows when it finishes" or "Not run yet: press r to run it",
    }),
  })
end

local function tree_pane()
  if state.neotest == "missing" then
    return empty("flask-conical", "neotest isn't installed", "Install nvim-neotest/neotest and an adapter for your language to see and run tests here")
  elseif state.neotest == "not_loaded" then
    return empty("flask-conical", "neotest isn't loaded yet", "It's installed: start it to find your tests", gui.button({
      label = "Start neotest",
      icon = "play",
      on_click = function()
        pcall(require, "neotest")
        M.attach()
      end,
    }))
  elseif state.neotest == "not_setup" then
    return empty("flask-conical", "neotest isn't set up", 'Call require("neotest").setup({ adapters = { ... } }) in your config')
  elseif state.neotest == "no_client" then
    return empty("flask-conical", "Couldn't connect to neotest", 'Add consumers = { gpui_tests = require("gpui.tests").consumer } to neotest\'s setup')
  end
  if #state.adapters == 0 then
    if state.loading then
      return gui.col({ grow = true, align = "center", justify = "center", gap = 6, pad = 16, gui.spinner(), gui.text("Looking for tests\u{2026}", "gui.muted") })
    end
    return empty("flask-conical", "No tests found in " .. vim.fn.fnamemodify(vim.fn.getcwd(), ":~"), "No neotest adapter matches this folder", gui.button({
      label = "Look again",
      icon = "refresh-cw",
      key = "R",
      on_click = function()
        load_all()
      end,
    }))
  end
  local dap = has_dap()
  return gui.tree({
    model = tree,
    on_select = function(args)
      state.selected = args.key
      update_output()
      render_soon()
    end,
    on_open = function(args)
      state.selected = args.key
      update_output()
      render_soon()
      open_pos(args.key, args.via == "key")
    end,
    row_actions = {
      { id = "run", icon = "play", label = "Run", key = "r", on_click = function(a)
        state.selected = a.key
        run_key(a.key)
      end },
      { id = "debug", icon = "bug-play", label = "Debug", key = "D", disabled = not dap, on_click = function(a)
        state.selected = a.key
        run_key(a.key, { strategy = "dap" })
      end },
      { id = "stop", icon = "circle-stop", label = "Stop", key = "x", on_click = function(a)
        stop_key(a.key)
      end },
    },
    menu = function(args)
      local n = state.nodes[args.key]
      local running = is_running(args.key) or (args.item and args.item.busy)
      return {
        { label = "Run", icon = "play", key = "r", disabled = running, on_click = function(a)
          run_key(a.key)
        end },
        { label = "Debug", icon = "bug-play", key = "D", disabled = running or not dap, on_click = function(a)
          run_key(a.key, { strategy = "dap" })
        end },
        { label = "Stop", icon = "circle-stop", key = "x", disabled = not running, on_click = function(a)
          stop_key(a.key)
        end },
        { label = "Go to", icon = "arrow-right", disabled = not (n and n.pos.path and n.pos.type ~= "dir"), on_click = function(a)
          open_pos(a.key, true)
        end },
        { label = "Copy position id", icon = "copy", disabled = not n, on_click = function()
          vim.fn.setreg('"', n.pos.id)
          if vim.fn.has("clipboard") == 1 then
            pcall(vim.fn.setreg, "+", n.pos.id)
          end
        end },
      }
    end,
  })
end

render = function()
  if not widget then
    return
  end
  if not widget.visible then
    state.dirty = true
    return
  end
  local ready = state.neotest == "ready" and #state.adapters > 0
  local path, row = editor_file()
  local fkey = path and file_node(path)
  local near = path and nearest(path, row)
  local c = total_counts()
  local running = any_running()
  local dap = has_dap()
  local toolbar = gui.row({
    pad = 4,
    gap = 4,
    wrap = true,
    gui.button({ icon = "play", tooltip = "Run all tests", key = "a", disabled = not ready, on_click = M.run_all }),
    gui.button({ icon = "square-play", tooltip = "Run the current file", key = "F", disabled = not fkey, on_click = M.run_file }),
    gui.button({ icon = "step-forward", tooltip = "Run the nearest test", key = "n", disabled = not near, on_click = function()
      M.run_nearest()
    end }),
    gui.button({ icon = "rotate-ccw", tooltip = "Run failed tests again", key = "f", disabled = c.failed == 0, on_click = M.run_failed }),
    gui.button({
      icon = "bug-play",
      tooltip = dap and "Debug the nearest test" or "Debug the nearest test (needs nvim-dap)",
      key = "d",
      disabled = not dap or not near,
      on_click = M.debug_nearest,
    }),
    gui.button({ icon = "circle-stop", tooltip = "Stop", key = "x", disabled = not running, on_click = M.stop }),
    gui.button({
      icon = "eye",
      tooltip = "Run on save",
      key = "w",
      pressed = state.watch,
      disabled = state.neotest ~= "ready",
      on_click = function()
        M.toggle_watch()
      end,
    }),
    gui.spacer(),
    (c.passed + c.failed + c.skipped > 0) and gui.badge({ text = counts_badge(c) }) or nil,
  })
  if not ready then
    -- Nothing to show output for: the empty state takes the whole panel,
    -- and the toolbar only while neotest is there to act on.
    widget:set(gui.col({ grow = true, state.neotest == "ready" and toolbar or nil, tree_pane() }))
    return
  end
  widget:set(gui.col({
    grow = true,
    toolbar,
    gui.split({
      id = "main",
      ratio = 0.45,
      first = gui.col({ grow = true, tree_pane() }),
      second = output_pane(),
    }),
  }))
end

---------------------------------------------------------------------------
-- Attaching to neotest
---------------------------------------------------------------------------

local listeners = {}

listeners.discover_positions = function(adapter)
  local client = state.client
  local t = client:get_position(nil, { adapter = adapter })
  if not t then
    return
  end
  local snap = snapshot(t)
  vim.schedule(function()
    set_tree(adapter, snap)
  end)
end

listeners.run = function(adapter, root_id, ids)
  vim.schedule(function()
    state.running[adapter] = state.running[adapter] or {}
    state.results[adapter] = state.results[adapter] or {}
    state.roots[adapter] = state.roots[adapter] or {}
    local t = now()
    state.roots[adapter][root_id] = t
    -- The first result of a run also took the runner's start-up: it gets
    -- no time of its own (unless it's the whole run).
    state.last_at[adapter] = nil
    for _, id in ipairs(ids or {}) do
      state.running[adapter][id] = root_id
      state.results[adapter][id] = nil
      state.durations[key_of(adapter, id)] = nil
    end
    schedule_rebuild()
  end)
end

listeners.results = function(adapter, results, partial)
  local copy = copy_results(results)
  vim.schedule(function()
    local t = now()
    state.results[adapter] = state.results[adapter] or {}
    state.running[adapter] = state.running[adapter] or {}
    state.roots[adapter] = state.roots[adapter] or {}
    local mine = state.results[adapter]
    -- A test's time is the time since the result before it, when results
    -- come one test at a time (adapters that stream them, like pytest's).
    -- It's measured here: neotest's results carry no durations.
    local new_tests = {}
    for id in pairs(copy) do
      local key = key_of(adapter, id)
      local n = state.nodes[key]
      if n and n.pos.type == "test" and not mine[id] then
        new_tests[#new_tests + 1] = key
      end
    end
    -- Under a millisecond means the runner reported it with the one
    -- before: no time worth showing.
    if #new_tests == 1 and state.last_at[adapter] and t - state.last_at[adapter] >= 1 then
      state.durations[new_tests[1]] = t - state.last_at[adapter]
    end
    if #new_tests > 0 then
      state.last_at[adapter] = t
    end
    local newly_failed = {}
    for id, r in pairs(copy) do
      if r.status == "failed" and not (mine[id] and mine[id].status == "failed") then
        newly_failed[#newly_failed + 1] = key_of(adapter, id)
      end
      mine[id] = r
    end
    if not partial then
      for id in pairs(copy) do
        local root = state.running[adapter][id]
        state.running[adapter][id] = nil
        if root and state.roots[adapter][root] and root == id then
          state.durations[key_of(adapter, id)] = t - state.roots[adapter][root]
        end
      end
      for root in pairs(state.roots[adapter]) do
        local still = false
        for _, r in pairs(state.running[adapter]) do
          if r == root then
            still = true
            break
          end
        end
        if not still then
          state.roots[adapter][root] = nil
        end
      end
      -- Open the files of tests that just failed.
      for _, key in ipairs(newly_failed) do
        local n = state.nodes[key]
        if n and n.pos.type == "test" then
          local p = n.parent
          while p and state.nodes[p] do
            if state.nodes[p].pos.type == "file" then
              tree:expand(p, true)
            end
            p = state.nodes[p].parent
          end
        end
      end
    end
    schedule_rebuild()
  end)
end

listeners.started = function()
  vim.schedule(load_all)
end

local function listen(client, raw)
  for event, fn in pairs(listeners) do
    if raw then
      client._events.listeners[event]["gpui.tests"] = fn
    else
      client.listeners[event] = fn
    end
  end
end

local function attach(client, raw)
  if state.client then
    return
  end
  state.client = client
  state.raw_listeners = raw
  state.neotest = "ready"
  listen(client, raw)
  load_all()
  if widget then
    render()
  end
end

--- neotest consumer: put it in neotest's setup, `consumers = { gpui_tests
--- = require("gpui.tests").consumer }`.
function M.consumer(client)
  -- Kept until setup() has run (neotest's setup may come first).
  state.pending_client = client
  vim.schedule(function()
    if gui then
      M.attach()
    end
  end)
  return {}
end

-- neotest's client when the panel isn't one of its consumers: its run
-- consumer keeps it in an upvalue. Its events go to a table of
-- listeners by consumer name, which we add ourselves to.
local function find_client()
  local ok, run = pcall(require, "neotest.consumers.run")
  if not ok or type(run) ~= "table" or type(run.get_tree_from_args) ~= "function" then
    return nil
  end
  for i = 1, 60 do
    local name, value = debug.getupvalue(run.get_tree_from_args, i)
    if not name then
      break
    end
    if name == "client" and type(value) == "table" then
      local ok2, events = pcall(function()
        return value._events.listeners
      end)
      if ok2 and type(events) == "table" and events.results then
        return value
      end
    end
  end
end

--- Connect to neotest if it's there (called on showing the panel).
function M.attach()
  if state.client then
    return true
  end
  if state.pending_client then
    local c = state.pending_client
    state.pending_client = nil
    attach(c, false)
    return true
  end
  local nt = package.loaded["neotest"]
  if not nt then
    state.neotest = installed("neotest") and "not_loaded" or "missing"
    render()
    return false
  end
  if rawget(nt, "setup") and nt.run == nil then
    -- Loaded but not set up yet: join in when it is.
    state.neotest = "not_setup"
    if not state.wrapped then
      state.wrapped = true
      local orig = nt.setup
      nt.setup = function(cfg)
        cfg = cfg or {}
        cfg.consumers = vim.tbl_extend("force", cfg.consumers or {}, { gpui_tests = M.consumer })
        return orig(cfg)
      end
    end
    render()
    return false
  end
  if config.attach then
    local client = find_client()
    if client then
      attach(client, true)
      return true
    end
  end
  state.neotest = "no_client"
  render()
  return false
end

---------------------------------------------------------------------------
-- Public
---------------------------------------------------------------------------

function M.toggle_watch()
  state.watch = not state.watch
  render()
end

--- Show the panel with a position selected: a neotest position id (a
--- test's "path::name"), or the test nearest the cursor by default.
function M.reveal(pos_id)
  if not widget then
    return
  end
  local key
  if pos_id then
    for _, a in ipairs(state.adapters) do
      if state.nodes[key_of(a, pos_id)] then
        key = key_of(a, pos_id)
        break
      end
    end
  else
    local path, row = editor_file()
    key = path and nearest(path, row)
  end
  widget:show()
  if key then
    state.selected = key
    tree:reveal(key)
    update_output()
    render()
  end
end

function M.focus()
  if widget then
    widget:focus()
  end
end

function M.toggle()
  if not widget then
    return
  end
  if widget.visible then
    widget:hide()
  else
    widget:show()
  end
end

-- For tests.
function M._state()
  return state, tree, errors_model, log
end

local function on_save(path)
  if not state.watch or state.neotest ~= "ready" then
    return
  end
  watch_timer = watch_timer or uv.new_timer()
  watch_timer:stop()
  watch_timer:start(150, 0, vim.schedule_wrap(function()
    local key = file_node(uv.fs_realpath(path) or path)
    local nt = neotest()
    if not nt then
      return
    end
    if key then
      run_key(key)
    elseif nt.run.get_last_run and nt.run.get_last_run() then
      nt.run.run_last()
    end
  end))
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    local _, moved = gpui.check_opts("gpui.tests.setup", config, opts, { diagnostics = { "string", "boolean" } }, RENAMED)
    opts = moved
  end
  config = vim.tbl_deep_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  ns = api.nvim_create_namespace("gpui.tests")
  state.watch = config.watch and true or false
  tree = gui.tree_model()
  errors_model = gui.list_model()
  log = gui.log_model({ max_lines = 5000 })
  widget = gui.widget({
    id = "tests",
    title = "Tests",
    icon = "flask-conical",
    on_show = function()
      M.attach()
      -- Rebuild anyway: whether nvim-dap is there decides the rows' actions.
      rebuild()
    end,
    on_hide = function()
      update_status()
    end,
  })
  local cur = api.nvim_get_current_buf()
  if is_editor_buf(cur) then
    state.editor_buf = cur
  end
  M.attach()
  render()

  local group = api.nvim_create_augroup("gpui.tests", { clear = true })
  api.nvim_create_autocmd("BufEnter", {
    group = group,
    callback = function(args)
      if is_editor_buf(args.buf) and vim.fn.win_gettype() == "" then
        state.editor_buf = args.buf
        if widget.visible then
          follow_cursor()
          render()
        end
      end
    end,
  })
  api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI" }, {
    group = group,
    callback = function(args)
      if args.buf == state.editor_buf and widget.visible and state.neotest == "ready" then
        local before = state.current
        follow_cursor()
        if before ~= state.current then
          render()
        end
      end
    end,
  })
  api.nvim_create_autocmd("BufWritePost", {
    group = group,
    callback = function(args)
      on_save(api.nvim_buf_get_name(args.buf))
    end,
  })

  local subs = {
    all = M.run_all,
    file = M.run_file,
    nearest = function()
      M.run_nearest()
    end,
    failed = M.run_failed,
    debug = M.debug_nearest,
    stop = M.stop,
    watch = M.toggle_watch,
    toggle = M.toggle,
    reveal = function()
      M.reveal()
    end,
  }
  -- Every subcommand finds neotest first, in case it loaded after setup().
  for name, fn in pairs(subs) do
    subs[name] = function()
      M.attach()
      fn()
    end
  end
  require("gpui.panel_command")("Tests", {
    widget = widget,
    focus = function()
      M.attach()
      M.focus()
    end,
    subs = subs,
    desc = "Tests panel: focus it, or all, file, nearest, failed, debug, stop, watch, toggle, close, reveal",
  })
end

return M
