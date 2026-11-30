-- A Run and debug panel for nvim-dap (mfussenegger/nvim-dap), in place of
-- nvim-dap-ui: the session's state and a toolbar, the configuration and
-- thread, variables (loaded as you open them), watch expressions, the call
-- stack and breakpoints. The debug console (dap's REPL) is a second panel,
-- in the bottom dock, and the status bar shows where the session is.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing. Without
-- nvim-dap the panel says so.

local M = {}

local api = vim.api

local config = {
  location = "left",
  order = 30,
  -- The debug console (dap's REPL buffer) as a panel of its own.
  repl = true,
  repl_location = "bottom",
  -- Show the console when a session starts.
  repl_on_start = true,
  -- The status bar item while a session runs (false for none).
  status = true,
  status_align = "left",
  status_priority = 40,
  -- How many rows the short lists show before they scroll.
  max_rows = { watch = 8, stack = 10, breakpoints = 10 },
  -- Watch expressions to start with.
  watches = {},
  -- The sign for a breakpoint you've disabled in the panel ("" for none).
  disabled_sign = "○",
  -- How long (ms) the variables stay after the program continues before
  -- they're cleared, so stepping doesn't flicker.
  clear_delay = 400,
}

local gui -- require("neovim_gpui")
local widget, repl_widget, status
local vars, watch, stack, bps -- models
local ns = api.nvim_create_namespace("debug_panel")
local LISTENER = "debug_panel"

local st = {
  dap = nil, -- require("dap"), once it's there
  info = {}, -- session id -> { inited, reason, text, exit_code }
  last = nil, -- the last session that ended: { name, exit_code }
  thread_id = nil, -- the thread the call stack shows (nil: the stopped one)
  watches = {},
  configs = {}, -- the configurations for the editor's buffer
  config_name = nil, -- the one picked in the select
  config_buf = nil,
  disabled = {}, -- breakpoints disabled in the panel: { buf, mark, condition, hitCondition, logMessage }
  exc_filters = {}, -- adapter type -> exceptionBreakpointFilters, from the last session of that type
  exc_active = {}, -- adapter type -> { [filter] = true }
  stops = 0, -- stopped events so far
  shown = nil, -- the stop and frame the variables are from
  var_gen = 0, -- bumps on every refresh of the variables, so late answers are dropped
  rotate = false, -- the next refresh is for a new stop: what was shown becomes "before"
  stale_timer = nil,
  repl_bound = nil, -- the window dap's REPL was last opened in
}

-- Tree key -> what it stands for: { kind = "scope"|"var"|"watch", ref,
-- parent_ref, name, evaluate_name, value, expr }.
local refs = {}
-- Tree keys whose children were fetched (refreshed again at each stop).
local loaded = {}
-- Values by frame and key: this stop's, and the stop before's.
local values, prev_values = {}, {}
local frame_sig = ""

local render, render_soon, refresh_breakpoints

---------------------------------------------------------------------------
-- Helpers
---------------------------------------------------------------------------

local function notify(msg, level)
  vim.notify("Debug: " .. msg, level or vim.log.levels.INFO)
end

local function is_split(win)
  if not win or not api.nvim_win_is_valid(win) then
    return false
  end
  local cfg = api.nvim_win_get_config(win)
  return cfg.relative == "" and not cfg.external
end

-- The editor window to show things in: the current one if it's a split,
-- else the first split of the tab page.
local function editor_win()
  local win = api.nvim_get_current_win()
  if is_split(win) then
    return win
  end
  for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
    if is_split(w) then
      return w
    end
  end
end

local function editor_buf()
  local win = editor_win()
  return win and api.nvim_win_get_buf(win) or api.nvim_get_current_buf()
end

local function basename(path)
  return path and vim.fs.basename(path) or ""
end

local function one_line(s, max)
  s = tostring(s or ""):gsub("\r?\n%s*", " \u{21b5} ")
  max = max or 240
  if vim.fn.strchars(s) > max then
    s = vim.fn.strcharpart(s, 0, max) .. "\u{2026}"
  end
  return s
end

local function copy(text)
  if vim.fn.has("clipboard") == 1 then
    pcall(vim.fn.setreg, "+", text)
  end
  vim.fn.setreg('"', text)
end

-- Show a buffer (or a file) at a line in the editor.
local function goto_line(buf, line, focus)
  local win = editor_win()
  if not win then
    return
  end
  if type(buf) == "string" then
    buf = vim.fn.bufadd(buf)
    vim.fn.bufload(buf)
    vim.bo[buf].buflisted = true
  end
  if not api.nvim_buf_is_valid(buf) then
    return
  end
  api.nvim_set_current_win(win)
  if api.nvim_win_get_buf(win) ~= buf then
    api.nvim_win_set_buf(win, buf)
  end
  local last = api.nvim_buf_line_count(buf)
  pcall(api.nvim_win_set_cursor, win, { math.max(1, math.min(line or 1, last)), 0 })
  api.nvim_win_call(win, function()
    vim.cmd("normal! zv")
    vim.cmd("normal! zz")
  end)
  if focus then
    gui.focus_editor()
  end
end

-- Run fn in a coroutine; errors are reported, a stale refresh just stops.
local STALE = {}
local function run(fn)
  coroutine.wrap(function()
    local ok, err = xpcall(fn, function(e)
      if e == STALE then
        return e
      end
      return debug.traceback(e, 2)
    end)
    if not ok and err ~= STALE then
      notify(tostring(err), vim.log.levels.ERROR)
    end
  end)()
end

-- A request from inside run(): waits for the answer.
local function await(s, command, args)
  local co = coroutine.running()
  local answered, e, r = false, nil, nil
  local waiting = false
  s:request(command, args, function(err, resp)
    if waiting then
      coroutine.resume(co, err, resp)
    else
      answered, e, r = true, err, resp
    end
  end)
  if answered then
    return e, r
  end
  waiting = true
  return coroutine.yield()
end

local function err_text(err)
  if type(err) == "table" then
    local body = err.body and err.body.error
    if type(body) == "table" and body.format then
      return body.format
    end
    return err.message or tostring(err)
  end
  return tostring(err)
end

---------------------------------------------------------------------------
-- The session
---------------------------------------------------------------------------

local function session()
  return st.dap and st.dap.session() or nil
end

local function info(s)
  st.info[s.id] = st.info[s.id] or {}
  return st.info[s.id]
end

-- "idle", "starting", "running", "paused"; and for paused the reason.
local function phase(s)
  s = s or session()
  if not s or s.closed then
    return "idle"
  end
  if s.stopped_thread_id then
    return "paused", info(s).reason
  end
  if not info(s).inited and not s.initialized then
    return "starting"
  end
  return "running"
end

-- The thread the call stack shows.
local function shown_thread(s)
  if not s then
    return nil
  end
  if st.thread_id and s.threads[st.thread_id] then
    return st.thread_id
  end
  return s.stopped_thread_id
end

local function thread_paused(s, tid)
  local t = s and tid and s.threads[tid]
  return t and (t.stopped or s.stopped_thread_id == tid) or false
end

local stop_words = {
  breakpoint = "Paused on breakpoint",
  ["function breakpoint"] = "Paused on breakpoint",
  ["data breakpoint"] = "Paused on data breakpoint",
  ["instruction breakpoint"] = "Paused on breakpoint",
  exception = "Paused on exception",
  step = "Paused after step",
  pause = "Paused",
  entry = "Paused on entry",
  goto = "Paused",
}

-- The badge's words and colour.
local function state_label()
  local s = session()
  local p, reason = phase(s)
  if p == "paused" then
    return stop_words[reason or ""] or "Paused", reason == "exception" and "gui.error" or "gui.warn"
  elseif p == "running" then
    return "Running", "gui.ok"
  elseif p == "starting" then
    return "Starting", "gui.info"
  end
  if st.last then
    if st.last.exit_code and not st.last.stopped then
      return "Exited with code " .. st.last.exit_code, st.last.exit_code == 0 and "gui.muted" or "gui.error"
    end
    return "Stopped", "gui.muted"
  end
  return "Not running", "gui.muted"
end

-- Where the session is paused: "app.py:24", from the frame being shown.
local function paused_at(s)
  local tid = s and s.stopped_thread_id
  local frames = tid and s.threads[tid] and s.threads[tid].frames or {}
  local f
  for _, frame in ipairs(frames) do
    if frame.source then
      f = frame
      break
    end
  end
  f = f or (s and s.current_frame)
  if not f then
    return nil
  end
  local src = f.source and (f.source.name or basename(f.source.path)) or f.name
  return ("%s:%d"):format(src or "?", f.line or 0)
end

---------------------------------------------------------------------------
-- Variables and watch expressions
---------------------------------------------------------------------------

local function var_item(key, v, parent_ref)
  local value = tostring(v.value or v.result or "")
  local ref = tonumber(v.variablesReference) or 0
  refs[key] = {
    kind = "var",
    ref = ref,
    parent_ref = parent_ref,
    name = v.name,
    evaluate_name = v.evaluateName,
    value = value,
    type = v.type,
  }
  local sig = frame_sig .. "\30" .. key
  values[sig] = value
  local before = prev_values[sig]
  local changed = before ~= nil and before ~= value
  local tip = tostring(v.name) .. (v.type and v.type ~= "" and (": " .. v.type) or "") .. " = " .. value
  if changed then
    tip = tip .. "\n\nWas " .. before
  end
  -- A group the adapter makes (debugpy's "special variables"), not a
  -- variable: no value to set or watch.
  local name = tostring(v.name)
  local kind = type(v.presentationHint) == "table" and v.presentationHint.kind or nil
  if kind == "virtual" or (name:find(" ") and value == "" and (v.type or "") == "") then
    return {
      key = key,
      text = { { name, "gui.muted" } },
      tooltip = name,
      has_children = ref > 0,
      actions = {},
    }
  end
  return {
    key = key,
    text = tostring(v.name),
    mono = true,
    desc = { { one_line(value), changed and "gui.changed" or nil, mono = true } },
    badge = changed and { gui.dot("gui.changed", { tooltip = "Changed since the last stop" }) } or nil,
    tooltip = tip,
    has_children = ref > 0,
    actions = { "set", "watch" },
  }
end

local function var_items(prefix, list, parent_ref)
  local items, seen = {}, {}
  for _, v in ipairs(list or {}) do
    local name = tostring(v.name)
    seen[name] = (seen[name] or 0) + 1
    local key = prefix .. "\31" .. name .. (seen[name] > 1 and ("#" .. seen[name]) or "")
    items[#items + 1] = var_item(key, v, parent_ref)
  end
  return items
end

local function error_item(key, msg)
  return {
    key = key .. "\31!",
    text = { { one_line(msg), "gui.error" } },
    icon = "circle-x",
    icon_hl = "gui.error",
    tooltip = msg,
    actions = {},
  }
end

-- The tree's `load`: a variable's (or scope's, or watch's) children.
local function load_children(key, done)
  local r = refs[key]
  local s = session()
  if not r or not s or (r.ref or 0) <= 0 then
    done({})
    return
  end
  s:request("variables", { variablesReference = r.ref }, function(err, resp)
    if err then
      done({ error_item(key, err_text(err)) })
      return
    end
    loaded[key] = true
    done(var_items(key, resp and resp.variables, r.ref))
  end)
end

-- The children of `key` with fresh values, and theirs where the user had
-- them open (or loaded), from inside run().
local function fetch_children(s, model, key, ref, gen, depth)
  local err, resp = await(s, "variables", { variablesReference = ref })
  if gen ~= st.var_gen then
    error(STALE, 0)
  end
  if err then
    return { error_item(key, err_text(err)) }
  end
  loaded[key] = true
  local items = var_items(key, resp and resp.variables, ref)
  if depth < 12 then
    for _, item in ipairs(items) do
      if item.has_children and (model:is_expanded(item.key) or loaded[item.key]) then
        item.children = fetch_children(s, model, item.key, refs[item.key].ref, gen, depth + 1)
      end
    end
  end
  return items
end

local function frame_signature(s, frame)
  local tid = shown_thread(s)
  local frames = (tid and s.threads[tid] and s.threads[tid].frames) or {}
  local from_bottom = 0
  for i, f in ipairs(frames) do
    if f.id == frame.id then
      from_bottom = #frames - i
    end
  end
  return tostring(frame.name) .. "@" .. from_bottom
end

local function watch_items_idle()
  local items = {}
  for _, expr in ipairs(st.watches) do
    local key = "w\31" .. expr
    refs[key] = { kind = "watch", expr = expr, ref = 0 }
    items[#items + 1] = {
      key = key,
      text = expr,
      mono = true,
      tooltip = expr .. "\n\nEvaluated when the program pauses",
      actions = { "edit", "remove" },
    }
  end
  return items
end

-- Evaluate the watch expressions in a frame, from inside run().
local function fetch_watches(s, frame, gen)
  local items = {}
  for _, expr in ipairs(st.watches) do
    local key = "w\31" .. expr
    local err, resp = await(s, "evaluate", { expression = expr, frameId = frame.id, context = "watch" })
    if gen ~= st.var_gen then
      error(STALE, 0)
    end
    if err then
      refs[key] = { kind = "watch", expr = expr, ref = 0 }
      local msg = err_text(err)
      items[#items + 1] = {
        key = key,
        text = expr,
        mono = true,
        desc = { { one_line(msg), "gui.error" } },
        tooltip = expr .. "\n\n" .. msg,
        actions = { "edit", "remove" },
      }
    else
      local item = var_item(key, { name = expr, value = resp.result, type = resp.type, variablesReference = resp.variablesReference, evaluateName = expr })
      refs[key].kind = "watch"
      refs[key].expr = expr
      refs[key].parent_ref = nil
      item.actions = { "edit", "remove" }
      if item.has_children and (watch:is_expanded(key) or loaded[key]) then
        item.children = fetch_children(s, watch, key, refs[key].ref, gen, 1)
      end
      items[#items + 1] = item
    end
  end
  return items
end

-- Fill the variables and watches for the frame dap is showing, from its
-- scopes (dap asks for them when it stops and when the frame changes).
local function refresh_frame(s, frame, scopes)
  if st.stale_timer then
    st.stale_timer:stop()
  end
  st.var_gen = st.var_gen + 1
  st.frame_stale = false
  local gen = st.var_gen
  if st.rotate then
    st.rotate = false
    prev_values, values = values, {}
  end
  frame_sig = frame_signature(s, frame)
  local stop = st.stops
  run(function()
    local items = {}
    for i, scope in ipairs(scopes or {}) do
      local key = "s\31" .. tostring(scope.name)
      local ref = tonumber(scope.variablesReference) or 0
      refs[key] = { kind = "scope", ref = ref, name = scope.name }
      local item = {
        key = key,
        text = tostring(scope.name),
        icon = "variable",
        icon_hl = "gui.muted",
        has_children = ref > 0,
        expanded = i == 1 and not scope.expensive,
        actions = {},
        tooltip = scope.expensive and "Expensive to load: opens on request" or nil,
      }
      local open = vars:get(key) and vars:is_expanded(key) or (not vars:get(key) and item.expanded)
      if ref > 0 and (open or loaded[key]) then
        item.children = fetch_children(s, vars, key, ref, gen, 1)
      end
      items[#items + 1] = item
    end
    vars:set(items)
    watch:set(fetch_watches(s, frame, gen))
    -- What's showing, for tests: the stop and frame.
    st.shown = { stop = stop, frame = frame.id, line = frame.line }
    render_soon()
  end)
end

-- After the program continues: drop the variables, unless it stops again
-- soon (stepping).
local function clear_frame_later()
  st.stale_timer = st.stale_timer or vim.uv.new_timer()
  st.stale_timer:stop()
  local gen = st.var_gen
  st.stale_timer:start(
    config.clear_delay,
    0,
    vim.schedule_wrap(function()
      if gen == st.var_gen and phase() ~= "paused" then
        st.var_gen = st.var_gen + 1
        vars:set({})
        watch:set(watch_items_idle())
        render_soon()
      end
    end)
  )
end

local function refresh_current()
  local s = session()
  if s and s.current_frame and phase(s) == "paused" then
    local frame = s.current_frame
    if frame.scopes then
      refresh_frame(s, frame, frame.scopes)
    else
      s:_request_scopes(frame)
    end
  else
    watch:set(watch_items_idle())
    render_soon()
  end
end

local function set_value(key)
  local r = refs[key]
  local s = session()
  if not r or not s or phase(s) ~= "paused" then
    notify("Pause the program to change a value")
    return
  end
  local caps = s.capabilities or {}
  local frame = s.current_frame
  local function done(err)
    if err then
      notify("Couldn't set " .. tostring(r.name or r.expr) .. ": " .. err_text(err), vim.log.levels.WARN)
    end
    refresh_current()
  end
  local can_var = r.parent_ref and caps.supportsSetVariable
  local can_expr = r.evaluate_name and caps.supportsSetExpression
  if not can_var and not can_expr then
    notify("The debug adapter can't change this value", vim.log.levels.WARN)
    return
  end
  vim.ui.input({ prompt = "New value of " .. tostring(r.name or r.expr), default = r.value }, function(text)
    if text == nil then
      return
    end
    if can_var then
      s:request("setVariable", { variablesReference = r.parent_ref, name = r.name, value = text }, done)
    else
      s:request("setExpression", { expression = r.evaluate_name, value = text, frameId = frame and frame.id }, done)
    end
  end)
end

---------------------------------------------------------------------------
-- Watch expressions
---------------------------------------------------------------------------

function M.add_watch(expr)
  expr = vim.trim(expr or "")
  if expr == "" then
    return
  end
  if not vim.tbl_contains(st.watches, expr) then
    st.watches[#st.watches + 1] = expr
  end
  refresh_current()
end

function M.remove_watch(expr)
  for i, e in ipairs(st.watches) do
    if e == expr then
      table.remove(st.watches, i)
      break
    end
  end
  refresh_current()
end

local function ask_watch()
  vim.ui.input({ prompt = "Expression to watch" }, function(text)
    if text then
      M.add_watch(text)
    end
  end)
end

local function edit_watch(expr)
  vim.ui.input({ prompt = "Watch expression", default = expr }, function(text)
    if text == nil then
      return
    end
    text = vim.trim(text)
    for i, e in ipairs(st.watches) do
      if e == expr then
        if text == "" then
          table.remove(st.watches, i)
        elseif not vim.tbl_contains(st.watches, text) then
          st.watches[i] = text
        end
        break
      end
    end
    refresh_current()
  end)
end

---------------------------------------------------------------------------
-- Call stack and threads
---------------------------------------------------------------------------

local function is_subtle(frame)
  local src = frame.source
  return not src
    or frame.presentationHint == "subtle"
    or frame.presentationHint == "label"
    or src.presentationHint == "deemphasize"
    or (not src.path and (src.sourceReference or 0) == 0)
    -- A file that isn't here (libc's headers, say), and the adapter can't send.
    or (src.path and (src.sourceReference or 0) == 0 and not vim.uv.fs_stat(src.path))
end

local function refresh_stack()
  local s = session()
  local tid = shown_thread(s)
  local thread = s and tid and s.threads[tid]
  local items = {}
  if thread and thread_paused(s, tid) then
    local top_found = false
    for _, f in ipairs(thread.frames or {}) do
      local subtle = is_subtle(f)
      local src = f.source and (f.source.name or basename(f.source.path)) or nil
      local where = src and (src .. ":" .. tostring(f.line)) or nil
      local item = {
        key = tostring(f.id),
        text = subtle and { { tostring(f.name), "gui.muted" } } or tostring(f.name),
        mono = true,
        desc = where,
        tooltip = tostring(f.name) .. (f.source and f.source.path and ("\n" .. f.source.path .. ":" .. f.line) or "\nNo source"),
        frame = f,
      }
      if f.presentationHint == "label" then
        item.text = { { tostring(f.name), "gui.muted" } }
        item.mono = false
      end
      if not top_found and not subtle and tid == s.stopped_thread_id then
        top_found = true
        item.icon = "circle-pause"
        item.icon_hl = "gui.warn"
        item.tooltip = item.tooltip .. "\n\nWhere the program is paused"
      end
      items[#items + 1] = item
    end
  end
  stack:set(items)
  local cur = s and s.current_frame
  stack:set_current(cur and thread_paused(s, tid) and tostring(cur.id) or nil, { scroll = true })
end

-- Make a frame the one dap shows: the editor jumps to it, and the
-- variables follow.
local function select_frame(frame, focus)
  local s = session()
  if not s or not frame then
    return
  end
  if s._frame_set then
    s:_frame_set(frame)
  else
    s.current_frame = frame
    s:_request_scopes(frame)
  end
  refresh_stack()
  if focus and frame.source then
    vim.schedule(function()
      gui.focus_editor()
    end)
  end
end

local function select_thread(tid)
  local s = session()
  tid = tonumber(tid)
  if not s or not tid or not s.threads[tid] then
    return
  end
  st.thread_id = tid
  local thread = s.threads[tid]
  if not thread_paused(s, tid) then
    refresh_stack()
    render()
    return
  end
  run(function()
    if not thread.frames then
      local err, resp = await(s, "stackTrace", { threadId = tid, startFrame = 0 })
      if err then
        notify("Couldn't get the stack of " .. tostring(thread.name) .. ": " .. err_text(err), vim.log.levels.WARN)
        return
      end
      thread.frames = resp.stackFrames
    end
    -- Stepping and continuing act on the thread you're looking at.
    s.stopped_thread_id = tid
    local top
    for _, f in ipairs(thread.frames or {}) do
      if not is_subtle(f) then
        top = f
        break
      end
    end
    top = top or (thread.frames or {})[1]
    if top then
      select_frame(top)
    end
    refresh_stack()
    render()
  end)
end

---------------------------------------------------------------------------
-- Breakpoints
---------------------------------------------------------------------------

local function bp_mod()
  local ok, mod = pcall(require, "dap.breakpoints")
  return ok and mod or nil
end

-- Send a buffer's breakpoints to every session.
local function broadcast(buf)
  if not st.dap then
    return
  end
  local mod = bp_mod()
  local list = mod.get(buf)[buf] or {}
  local function each(sessions)
    for _, s in pairs(sessions or {}) do
      if not s.closed then
        s:set_breakpoints({ [buf] = list })
      end
      each(s.children)
    end
  end
  each(st.dap.sessions())
end

local function disabled_line(d)
  if not api.nvim_buf_is_valid(d.buf) then
    return nil
  end
  local ok, pos = pcall(api.nvim_buf_get_extmark_by_id, d.buf, ns, d.mark, {})
  if not ok or not pos or not pos[1] then
    return nil
  end
  return pos[1] + 1
end

local function all_breakpoints()
  local out = {}
  local mod = bp_mod()
  if mod then
    for buf, list in pairs(mod.get()) do
      for _, bp in ipairs(list) do
        out[#out + 1] = {
          buf = buf,
          line = bp.line,
          condition = bp.condition,
          hitCondition = bp.hitCondition,
          logMessage = bp.logMessage,
          state = bp.state,
          enabled = true,
        }
      end
    end
  end
  local keep = {}
  for _, d in ipairs(st.disabled) do
    local line = disabled_line(d)
    if line then
      keep[#keep + 1] = d
      out[#out + 1] = {
        buf = d.buf,
        line = line,
        condition = d.condition,
        hitCondition = d.hitCondition,
        logMessage = d.logMessage,
        enabled = false,
        disabled = d,
      }
    end
  end
  st.disabled = keep
  for _, bp in ipairs(out) do
    bp.name = api.nvim_buf_get_name(bp.buf)
  end
  table.sort(out, function(a, b)
    if a.name ~= b.name then
      return a.name < b.name
    end
    return a.line < b.line
  end)
  return out
end

local function bp_key(buf, line)
  return "b\31" .. buf .. "\31" .. line
end

local function nonempty(s)
  return s ~= nil and s ~= vim.NIL and s ~= ""
end

local function bp_item(bp)
  local desc = {}
  local function add(label, value)
    if #desc > 0 then
      desc[#desc + 1] = { "  " }
    end
    desc[#desc + 1] = { label .. " " }
    desc[#desc + 1] = { value, mono = true }
  end
  if nonempty(bp.condition) then
    add("if", bp.condition)
  end
  if nonempty(bp.hitCondition) then
    add("hits", bp.hitCondition)
  end
  if nonempty(bp.logMessage) then
    add("log", bp.logMessage)
  end
  local icon, icon_hl = "circle", "gui.error"
  local tip = vim.fn.fnamemodify(bp.name, ":~:.") .. ":" .. bp.line
  local src = api.nvim_buf_is_loaded(bp.buf) and api.nvim_buf_get_lines(bp.buf, bp.line - 1, bp.line, false)[1]
  if src then
    tip = tip .. "\n" .. vim.trim(src)
  end
  if nonempty(bp.logMessage) then
    icon, icon_hl = "message-square", "gui.info"
  elseif nonempty(bp.condition) or nonempty(bp.hitCondition) then
    icon = "circle-dot"
  end
  if not bp.enabled then
    icon_hl = "gui.muted"
    tip = tip .. "\n\nDisabled"
  elseif bp.state and bp.state.verified == false then
    icon, icon_hl = "circle-alert", "gui.warn"
    tip = tip .. "\n\nNot bound" .. (bp.state.message and (": " .. bp.state.message) or "")
  end
  return {
    key = bp_key(bp.buf, bp.line),
    text = { { basename(bp.name) ~= "" and basename(bp.name) or ("Buffer " .. bp.buf), not bp.enabled and "gui.muted" or nil }, { ":" .. bp.line, "gui.muted", mono = true } },
    desc = #desc > 0 and desc or nil,
    icon = icon,
    icon_hl = icon_hl,
    badge = { { icon = bp.enabled and "square-check" or "square", hl = bp.enabled and "gui.fg" or "gui.muted", tooltip = bp.enabled and "Enabled" or "Disabled" } },
    tooltip = tip,
    actions = { bp.enabled and "disable" or "enable", "remove" },
    kind = "bp",
    bp = bp,
  }
end

-- The exception filters of the session's adapter (or the last session of
-- the picked configuration's type), and which are on.
local function exception_filters()
  local s = session()
  local typ, filters
  if s and s.config then
    typ = s.config.type
    filters = s.capabilities and s.capabilities.exceptionBreakpointFilters
    if filters then
      st.exc_filters[typ] = filters
    end
  else
    for _, c in ipairs(st.configs) do
      if c.name == st.config_name then
        typ = c.type
      end
    end
    typ = typ or (st.configs[1] and st.configs[1].type)
    filters = typ and st.exc_filters[typ]
  end
  if not typ or not filters then
    return nil
  end
  local active = st.exc_active[typ]
  if not active then
    active = {}
    local want = st.dap.defaults[typ].exception_breakpoints
    for _, f in ipairs(filters) do
      if want == "default" then
        active[f.filter] = f.default and true or nil
      elseif type(want) == "table" then
        active[f.filter] = vim.tbl_contains(want, f.filter) or nil
      end
    end
  end
  return typ, filters, active
end

local function toggle_exception(filter)
  local typ, filters, active = exception_filters()
  if not typ then
    return
  end
  active = vim.deepcopy(active)
  active[filter] = not active[filter] or nil
  local list = {}
  for _, f in ipairs(filters) do
    if active[f.filter] then
      list[#list + 1] = f.filter
    end
  end
  st.exc_active[typ] = active
  -- Later sessions of this adapter start with the same choice.
  st.dap.defaults[typ].exception_breakpoints = list
  local s = session()
  if s and s.config and s.config.type == typ and s.capabilities.exceptionBreakpointFilters then
    s:set_exception_breakpoints(list)
  end
  refresh_breakpoints()
end

refresh_breakpoints = function()
  if not bps then
    return
  end
  local items = {}
  for _, bp in ipairs(all_breakpoints()) do
    items[#items + 1] = bp_item(bp)
  end
  local _, filters, active = exception_filters()
  for _, f in ipairs(filters or {}) do
    local on = active[f.filter] and true or false
    items[#items + 1] = {
      key = "x\31" .. f.filter,
      text = f.label or f.filter,
      icon = "zap",
      icon_hl = on and "gui.warn" or "gui.muted",
      badge = { { icon = on and "square-check" or "square", hl = on and "gui.fg" or "gui.muted", tooltip = on and "On" or "Off" } },
      tooltip = (f.description or f.label or f.filter) .. "\n\nEnter turns it " .. (on and "off" or "on"),
      actions = { on and "disable" or "enable" },
      kind = "exception",
      filter = f.filter,
    }
  end
  bps:set(items)
  render_soon()
end

local bp_timer
local function breakpoints_changed()
  bp_timer = bp_timer or vim.uv.new_timer()
  bp_timer:stop()
  bp_timer:start(30, 0, vim.schedule_wrap(refresh_breakpoints))
end

local function set_enabled(item, on)
  if not item then
    return
  end
  if item.kind == "exception" then
    local _, _, active = exception_filters()
    if (active and active[item.filter] and true or false) ~= on then
      toggle_exception(item.filter)
    end
    return
  end
  local bp = item.bp
  local mod = bp_mod()
  if not bp or not mod then
    return
  end
  if on and not bp.enabled then
    for i, d in ipairs(st.disabled) do
      if d == bp.disabled then
        table.remove(st.disabled, i)
        pcall(api.nvim_buf_del_extmark, d.buf, ns, d.mark)
        break
      end
    end
    mod.set({ condition = bp.condition, hit_condition = bp.hitCondition, log_message = bp.logMessage }, bp.buf, bp.line)
    broadcast(bp.buf)
  elseif not on and bp.enabled then
    mod.remove(bp.buf, bp.line)
    local opts = { right_gravity = false }
    if config.disabled_sign ~= "" then
      opts.sign_text = config.disabled_sign
      opts.sign_hl_group = "DapBreakpointDisabled"
    end
    local ok, mark = pcall(api.nvim_buf_set_extmark, bp.buf, ns, bp.line - 1, 0, opts)
    if ok then
      st.disabled[#st.disabled + 1] = {
        buf = bp.buf,
        mark = mark,
        condition = bp.condition,
        hitCondition = bp.hitCondition,
        logMessage = bp.logMessage,
      }
    end
    broadcast(bp.buf)
  end
  refresh_breakpoints()
end

local function toggle_enabled(item)
  if item and item.kind == "exception" then
    toggle_exception(item.filter)
  elseif item and item.bp then
    set_enabled(item, not item.bp.enabled)
  end
end

local function remove_breakpoint(item)
  local bp = item and item.bp
  if not bp then
    return
  end
  if bp.enabled then
    bp_mod().remove(bp.buf, bp.line)
    broadcast(bp.buf)
  else
    for i, d in ipairs(st.disabled) do
      if d == bp.disabled then
        table.remove(st.disabled, i)
        pcall(api.nvim_buf_del_extmark, d.buf, ns, d.mark)
        break
      end
    end
  end
  refresh_breakpoints()
end

local function remove_all_breakpoints()
  for _, d in ipairs(st.disabled) do
    pcall(api.nvim_buf_del_extmark, d.buf, ns, d.mark)
  end
  st.disabled = {}
  if st.dap then
    st.dap.clear_breakpoints()
  end
  refresh_breakpoints()
end

-- nvim-dap has no event for breakpoints changing (toggle_breakpoint,
-- breakpoints the adapter moves or rejects), so watch its module.
local function hook_breakpoints()
  local mod = bp_mod()
  if not mod or mod._debug_panel_hooked then
    return
  end
  mod._debug_panel_hooked = true
  for _, name in ipairs({ "toggle", "set", "remove", "remove_by_id", "clear", "update", "set_state" }) do
    local orig = mod[name]
    if type(orig) == "function" then
      mod[name] = function(...)
        breakpoints_changed()
        return orig(...)
      end
    end
  end
end

---------------------------------------------------------------------------
-- Configurations
---------------------------------------------------------------------------

-- dap's configurations for a buffer, from every provider (the
-- filetype's dap.configurations, launch.json, ...).
local function load_configs(buf)
  st.config_buf = buf
  local out = {}
  local providers = st.dap and st.dap.providers and st.dap.providers.configs
  if not providers then
    local ft = vim.bo[buf].filetype
    out = vim.deepcopy(st.dap and st.dap.configurations[ft] or {})
  else
    local names = vim.tbl_keys(providers)
    table.sort(names)
    for _, name in ipairs(names) do
      local ok, list = pcall(api.nvim_buf_call, buf, function()
        return providers[name](buf)
      end)
      if ok and type(list) == "table" then
        for _, c in ipairs(list) do
          if type(c) == "table" and c.name then
            out[#out + 1] = c
          end
        end
      end
    end
  end
  st.configs = out
  local found = false
  for _, c in ipairs(out) do
    found = found or c.name == st.config_name
  end
  if not found then
    st.config_name = out[1] and out[1].name or nil
  end
end

local function config_ft()
  local buf = st.config_buf
  if not buf or not api.nvim_buf_is_valid(buf) then
    buf = editor_buf()
  end
  return vim.bo[buf].filetype
end

local function chosen_config()
  for _, c in ipairs(st.configs) do
    if c.name == st.config_name then
      return c
    end
  end
end

---------------------------------------------------------------------------
-- The toolbar
---------------------------------------------------------------------------

local function need_dap()
  if not st.dap then
    notify("nvim-dap isn't installed", vim.log.levels.WARN)
    return false
  end
  return true
end

--- Start the configuration picked in the panel (or ask, like dap.continue).
function M.start()
  if not need_dap() then
    return
  end
  local win = editor_win()
  if win then
    api.nvim_set_current_win(win)
  end
  if st.config_buf ~= api.nvim_get_current_buf() then
    load_configs(api.nvim_get_current_buf())
  end
  local c = chosen_config()
  if not c then
    st.dap.continue()
    return
  end
  st.last = nil
  local ft = vim.bo.filetype
  st.dap.run(c, { filetype = ft })
end

function M.continue()
  if not need_dap() then
    return
  end
  local p = phase()
  if p == "idle" then
    M.start()
  elseif p == "paused" then
    st.dap.continue()
  end
end

function M.pause()
  local s = session()
  if not s or phase(s) ~= "running" then
    return
  end
  local tid = st.thread_id
  if not tid or not s.threads[tid] then
    local ids = vim.tbl_keys(s.threads)
    table.sort(ids)
    tid = ids[1]
  end
  st.dap.pause(tid)
end

local function step(fn)
  return function()
    if phase() == "paused" then
      st.dap[fn]()
    end
  end
end
M.step_over = step("step_over")
M.step_into = step("step_into")
M.step_out = step("step_out")

function M.restart()
  if session() then
    st.dap.restart()
  end
end

function M.stop()
  local s = session()
  if s then
    info(s).stopping = true
    st.dap.terminate()
  end
end

---------------------------------------------------------------------------
-- The panel
---------------------------------------------------------------------------

local function header()
  local s = session()
  local p = phase(s)
  local label, hl = state_label()
  local paused = p == "paused"
  local active = p ~= "idle"
  local main
  if p == "running" or p == "starting" then
    main = gui.button({ icon = "pause", tooltip = "Pause", key = "<F6>", disabled = p ~= "running", on_click = M.pause })
  elseif paused then
    main = gui.button({ icon = "play", tooltip = "Continue", key = "<F5>", on_click = M.continue })
  else
    main = gui.button({ icon = "play", tooltip = "Start debugging", key = "<F5>", disabled = not st.dap, on_click = M.start })
  end
  return gui.row({
    pad = 4,
    gap = 4,
    wrap = true,
    gui.badge({ text = { gui.dot(hl), { " " .. label } } }),
    p == "starting" and gui.spinner() or nil,
    gui.spacer(),
    gui.row({
      gap = 0,
      main,
      gui.button({ icon = "step-forward", tooltip = "Step over", key = "<F10>", disabled = not paused, on_click = M.step_over }),
      gui.button({ icon = "arrow-down", tooltip = "Step into", key = "<F11>", disabled = not paused, on_click = M.step_into }),
      gui.button({ icon = "arrow-up", tooltip = "Step out", key = "<S-F11>", disabled = not paused, on_click = M.step_out }),
      gui.button({ icon = "rotate-cw", tooltip = "Restart", key = "<C-S-F5>", disabled = not active, on_click = M.restart }),
      gui.button({ icon = "circle-stop", tooltip = "Stop", key = "<S-F5>", disabled = not active, on_click = M.stop }),
    }),
  })
end

local function selects()
  local s = session()
  local config_select
  if s and s.config then
    config_select = gui.select({
      value = s.config.name,
      items = { { value = s.config.name, label = s.config.name, icon = "rocket" } },
      tooltip = "The running configuration",
      disabled = true,
    })
  else
    local items = {}
    for _, c in ipairs(st.configs) do
      items[#items + 1] = { value = c.name, label = c.name, icon = "rocket", tooltip = c.type and ("Adapter: " .. c.type) or nil }
    end
    local ft = config_ft()
    config_select = gui.select({
      value = st.config_name,
      items = items,
      placeholder = #items == 0 and ("No configurations" .. (ft ~= "" and (" for " .. ft) or "")) or "Configuration",
      tooltip = "Configuration to start (dap.configurations." .. (ft ~= "" and ft or "<filetype>") .. ", launch.json)",
      disabled = #items == 0,
      on_change = function(value)
        st.config_name = value
        refresh_breakpoints()
        render()
      end,
    })
  end
  local thread_select
  if s and next(s.threads or {}) then
    local ids = vim.tbl_keys(s.threads)
    table.sort(ids)
    local items = {}
    for _, id in ipairs(ids) do
      local t = s.threads[id]
      local paused = thread_paused(s, id)
      items[#items + 1] = {
        value = id,
        label = tostring(t.name or ("Thread " .. id)),
        icon = paused and "circle-pause" or "play",
        tooltip = ("Thread %d, %s"):format(id, paused and "paused" or "running"),
      }
    end
    thread_select = gui.select({
      value = shown_thread(s) or ids[1],
      items = items,
      tooltip = "Thread",
      on_change = select_thread,
    })
  end
  return gui.row({ pad = 4, gap = 4, wrap = true, config_select, thread_select })
end

local function vars_empty()
  local p = phase()
  if p == "paused" then
    return "No variables in this frame"
  elseif p == "running" or p == "starting" then
    return "Pause the program to see variables"
  end
  return "Start debugging to see variables"
end

local function stack_empty()
  local s = session()
  local p = phase(s)
  if p == "paused" then
    local tid = shown_thread(s)
    if tid and not thread_paused(s, tid) then
      return "This thread is running"
    end
    return "Loading the call stack"
  elseif p == "running" or p == "starting" then
    return "Running"
  end
  return "Not running"
end

-- Before a session: what to do to start one.
local function idle_state()
  local c = chosen_config()
  local ft = config_ft()
  local what
  if c then
    local f9 = vim.fn.maparg("<F9>", "n") ~= ""
    what = (f9 and "Set breakpoints with F9, then start " or "Set breakpoints, then start ") .. c.name .. " with F5"
  else
    what = "Add a configuration to dap.configurations." .. (ft ~= "" and ft or "<filetype>") .. " or .vscode/launch.json to debug this file"
  end
  return gui.col({
    grow = true,
    align = "center",
    justify = "center",
    gap = 8,
    pad = 16,
    gui.icon("bug-play", "gui.muted"),
    gui.text(what, "gui.muted"),
    c and gui.row({
      gui.button({ label = "Start debugging", icon = "play", hl = "gui.primary", on_click = M.start }),
    }) or nil,
  })
end

local function body()
  return gui.col({
    grow = true,
    gui.section({
      id = "variables",
      title = "Variables",
      grow = true,
      phase() == "idle" and idle_state() or gui.tree({
        model = vars,
        empty = vars_empty(),
        row_actions = {
          { id = "set", icon = "pencil", label = "Set value", key = "e", on_click = function(a) set_value(a.key) end },
          {
            id = "watch",
            icon = "eye",
            label = "Watch",
            key = "w",
            on_click = function(a)
              local r = refs[a.key]
              M.add_watch(r and (r.evaluate_name or r.name))
            end,
          },
        },
        menu = function(args)
          local r = refs[args.key]
          if not r or r.kind ~= "var" then
            return {}
          end
          return {
            { label = "Set value", icon = "pencil", key = "e", on_click = function(a) set_value(a.key) end },
            { label = "Add to watch", icon = "eye", key = "w", on_click = function() M.add_watch(r.evaluate_name or r.name) end },
            { label = "Copy value", icon = "copy", on_click = function() copy(r.value or "") end },
            { label = "Copy as expression", icon = "clipboard-copy", disabled = not r.evaluate_name, on_click = function() copy(r.evaluate_name or "") end },
          }
        end,
      }),
    }),
    gui.section({
      id = "watch",
      title = "Watch",
      actions = {
        gui.button({ icon = "plus", tooltip = "Add expression", key = "a", on_click = ask_watch }),
        gui.button({
          icon = "trash-2",
          tooltip = "Remove all expressions",
          disabled = #st.watches == 0,
          on_click = function()
            st.watches = {}
            refresh_current()
          end,
        }),
      },
      gui.tree({
        model = watch,
        max_rows = config.max_rows.watch,
        empty = "Add an expression to watch it",
        row_actions = {
          { id = "edit", icon = "pencil", label = "Edit expression", key = "e", on_click = function(a) edit_watch(refs[a.key] and refs[a.key].expr) end },
          { id = "set", icon = "pencil", label = "Set value", key = "e", on_click = function(a) set_value(a.key) end },
          { id = "remove", icon = "x", label = "Remove", key = "x", on_click = function(a) M.remove_watch(refs[a.key] and refs[a.key].expr) end },
        },
      }),
    }),
    gui.section({
      id = "stack",
      title = "Call stack",
      gui.list({
        model = stack,
        max_rows = config.max_rows.stack,
        empty = stack_empty(),
        on_select = function(args)
          if args.item and args.item.frame then
            select_frame(args.item.frame, false)
          end
        end,
        on_open = function(args)
          if args.item and args.item.frame then
            select_frame(args.item.frame, args.via == "key")
          end
        end,
        menu = function(args)
          local f = args.item and args.item.frame
          if not f then
            return {}
          end
          local s = session()
          return {
            { label = "Show frame", icon = "arrow-right", on_click = function() select_frame(f, false) end },
            {
              label = "Restart frame",
              icon = "rotate-ccw",
              disabled = not (s and s.capabilities.supportsRestartFrame) or f.canRestart == false,
              on_click = function()
                select_frame(f, false)
                vim.schedule(function()
                  st.dap.restart_frame()
                end)
              end,
            },
            {
              label = "Copy name",
              icon = "copy",
              on_click = function()
                copy(tostring(f.name))
              end,
            },
          }
        end,
      }),
    }),
    gui.section({
      id = "breakpoints",
      title = "Breakpoints",
      actions = {
        gui.button({ icon = "circle-minus", tooltip = "Remove all breakpoints", key = "X", on_click = remove_all_breakpoints }),
      },
      gui.list({
        model = bps,
        max_rows = config.max_rows.breakpoints,
        empty = "Toggle a breakpoint in a file to stop there",
        on_open = function(args)
          local item = args.item
          if not item then
            return
          end
          if item.kind == "exception" then
            toggle_exception(item.filter)
          elseif item.bp then
            goto_line(item.bp.buf, item.bp.line, args.via == "key")
          end
        end,
        row_actions = {
          { id = "enable", icon = "circle-check", label = "Enable", key = "t", on_click = function(a) set_enabled(a.item, true) end },
          { id = "disable", icon = "circle-slash", label = "Disable", key = "t", on_click = function(a) set_enabled(a.item, false) end },
          { id = "remove", icon = "x", label = "Remove", key = "x", on_click = function(a) remove_breakpoint(a.item) end },
        },
        menu = function(args)
          local item = args.item
          if not item then
            return {}
          end
          if item.kind == "exception" then
            return { { label = "Turn on or off", icon = "zap", key = "t", on_click = function() toggle_enabled(item) end } }
          end
          return {
            { label = "Go to breakpoint", icon = "arrow-right", on_click = function() goto_line(item.bp.buf, item.bp.line, true) end },
            { label = item.bp.enabled and "Disable" or "Enable", icon = item.bp.enabled and "circle-slash" or "circle-check", key = "t", on_click = function() toggle_enabled(item) end },
            { label = "Remove", icon = "x", key = "x", on_click = function() remove_breakpoint(item) end },
            { label = "Remove all", icon = "circle-minus", key = "X", on_click = remove_all_breakpoints },
          }
        end,
      }),
    }),
  })
end

local function missing()
  return gui.col({
    grow = true,
    align = "center",
    justify = "center",
    gap = 6,
    pad = 16,
    gui.icon("bug", "gui.muted"),
    gui.text("nvim-dap isn't installed", "gui.muted"),
    gui.text("Install mfussenegger/nvim-dap and set up a debug adapter to debug here", "gui.muted", { size = "small" }),
  })
end

local function update_status()
  if not config.status or not gui then
    return
  end
  local s = session()
  local p = phase(s)
  if p == "idle" then
    if status then
      status:remove()
      status = nil
    end
    return
  end
  status = status or gui.status_item({ id = "debug", align = config.status_align, priority = config.status_priority })
  local name = s.config and s.config.name or "Debugging"
  local function focus()
    widget:focus()
  end
  if p == "paused" then
    local where = paused_at(s)
    status:set({
      icon = info(s).reason == "exception" and "circle-x" or "circle-pause",
      icon_hl = info(s).reason == "exception" and "gui.error" or "gui.warn",
      text = where and ("Paused at " .. where) or "Paused",
      tooltip = name .. ": " .. (stop_words[info(s).reason or ""] or "Paused") .. (where and (" at " .. where) or "") .. "\nClick to show Run and debug",
      on_click = focus,
    })
  else
    status:set({
      icon = "bug",
      busy = true,
      text = p == "starting" and ("Starting " .. name) or name,
      tooltip = name .. (p == "starting" and ": starting" or ": running") .. "\nClick to show Run and debug",
      on_click = focus,
    })
  end
end

-- What the program stopped on, when it's an exception.
local function exception_note()
  local s = session()
  local e = s and phase(s) == "paused" and info(s).exception
  if not e then
    return nil
  end
  local text = {}
  if e.id and e.id ~= "" then
    text[#text + 1] = { e.id, "gui.error", mono = true }
  end
  if e.description and e.description ~= "" then
    text[#text + 1] = { (#text > 0 and ": " or "") .. e.description }
  end
  if #text == 0 then
    return nil
  end
  return gui.row({
    pad = 4,
    gap = 6,
    gui.icon("circle-x", "gui.error"),
    gui.text(text, nil, { grow = true }),
  })
end

render = function()
  if not widget then
    return
  end
  update_status()
  if not st.dap then
    widget:set(missing())
    return
  end
  widget:set(gui.col({ grow = true, header(), exception_note(), selects(), body() }))
end

local pending = false
render_soon = function()
  if pending then
    return
  end
  pending = true
  vim.schedule(function()
    pending = false
    render()
  end)
end

---------------------------------------------------------------------------
-- The debug console
---------------------------------------------------------------------------

local function repl_buf()
  for _, b in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_valid(b) and vim.bo[b].filetype == "dap-repl" then
      return b
    end
  end
end

-- Make dap's REPL buffer (dap only makes it when it opens a window for it):
-- open it in a throwaway float and close that.
local function ensure_repl_buf()
  local buf = repl_buf()
  if buf or not st.dap then
    return buf
  end
  local cur = api.nvim_get_current_win()
  M._scratch_win = nil
  local ok, err = pcall(st.dap.repl.open, {}, "lua require('debug_panel')._open_scratch_win()")
  local win = M._scratch_win
  M._scratch_win = nil
  if win and api.nvim_win_is_valid(win) then
    pcall(api.nvim_win_close, win, true)
  end
  if api.nvim_win_is_valid(cur) then
    api.nvim_set_current_win(cur)
  end
  if not ok then
    notify("Couldn't open the debug console: " .. tostring(err), vim.log.levels.WARN)
  end
  st.repl_bound = nil
  return repl_buf()
end

function M._open_scratch_win()
  local b = api.nvim_create_buf(false, true)
  vim.bo[b].bufhidden = "wipe"
  M._scratch_win = api.nvim_open_win(b, true, { relative = "editor", row = 0, col = 0, width = 1, height = 1, hide = true, style = "minimal", noautocmd = true })
end

-- Tell dap the console's window is ours, so it scrolls it as output comes.
local function bind_repl_window()
  local win = repl_widget and repl_widget:view_win("repl")
  if not win or st.repl_bound == win or not st.dap then
    return
  end
  st.repl_bound = win
  local cur = api.nvim_get_current_win()
  pcall(st.dap.repl.open, {}, ("lua vim.api.nvim_set_current_win(%d)"):format(win))
  if api.nvim_win_is_valid(cur) then
    api.nvim_set_current_win(cur)
  end
  -- dap's window options; the panel's own look wins.
  pcall(function()
    vim.wo[win].number = false
    vim.wo[win].relativenumber = false
    vim.wo[win].signcolumn = "no"
    vim.wo[win].foldcolumn = "0"
  end)
end

local function render_repl()
  if not repl_widget then
    return
  end
  local buf = repl_buf()
  if buf then
    repl_widget:set(gui.buffer({
      key = "repl",
      buf = buf,
      wo = { number = false, relativenumber = false, signcolumn = "no", wrap = true },
      on_close = function(i)
        if i.current then
          repl_widget:hide()
        else
          vim.schedule(render_repl)
        end
      end,
    }))
    vim.schedule(bind_repl_window)
  else
    repl_widget:set(gui.col({
      grow = true,
      align = "center",
      justify = "center",
      gap = 6,
      pad = 16,
      gui.icon("terminal", "gui.muted"),
      gui.text(st.dap and "The debug console opens when a session starts" or "nvim-dap isn't installed", "gui.muted"),
      st.dap and gui.row({
        gui.button({
          label = "Open console",
          on_click = function()
            ensure_repl_buf()
            render_repl()
          end,
        }),
      }) or nil,
    }))
  end
end

--- Show the debug console and put the cursor in it.
function M.focus_repl()
  if not repl_widget then
    return
  end
  ensure_repl_buf()
  render_repl()
  repl_widget:focus_view("repl")
end

---------------------------------------------------------------------------
-- Listening to nvim-dap
---------------------------------------------------------------------------

local function on_session_change()
  local s = session()
  if not s then
    st.thread_id = nil
    st.var_gen = st.var_gen + 1
    loaded = {}
    refs = {}
    vars:set({})
    watch:set(watch_items_idle())
    stack:set({})
    stack:set_current(nil)
  else
    st.last = nil
  end
  refresh_breakpoints()
  refresh_stack()
  render()
end

local function attach()
  if st.dap then
    return true
  end
  local ok, dap = pcall(require, "dap")
  if not ok or type(dap) ~= "table" or not dap.listeners then
    return false
  end
  st.dap = dap
  hook_breakpoints()
  pcall(api.nvim_set_hl, 0, "DapBreakpointDisabled", { link = "Comment", default = true })
  local before, after = dap.listeners.before, dap.listeners.after

  dap.listeners.on_session[LISTENER] = function()
    vim.schedule(on_session_change)
  end
  after.event_initialized[LISTENER] = function(s)
    info(s).inited = true
    if config.repl and config.repl_on_start and repl_widget then
      ensure_repl_buf()
      render_repl()
      repl_widget:show()
    end
    render_soon()
  end
  before.event_stopped[LISTENER] = function(s, body)
    local i = info(s)
    i.reason = body and body.reason
    i.text = body and body.text
    st.rotate = true
    st.stops = st.stops + 1
    if body and body.threadId and (not st.thread_id or not s.threads[st.thread_id]) then
      st.thread_id = nil
    end
  end
  after.event_stopped[LISTENER] = function(s, body)
    info(s).exception = nil
    if body and body.reason == "exception" and body.threadId and (s.capabilities or {}).supportsExceptionInfoRequest then
      s:request("exceptionInfo", { threadId = body.threadId }, function(err, resp)
        if not err and resp then
          info(s).exception = { id = resp.exceptionId, description = resp.description }
          render_soon()
        end
      end)
    elseif body and body.reason == "exception" and body.text then
      info(s).exception = { description = body.text }
    end
    render_soon()
  end
  after.stackTrace[LISTENER] = function()
    refresh_stack()
    render_soon()
  end
  after.scopes[LISTENER] = function(s, err, resp, args)
    if err or s ~= session() then
      return
    end
    local frame = s.current_frame
    if frame and args and args.frameId == frame.id then
      if widget and not widget.visible then
        -- Nobody's looking: fetch the variables when the panel shows.
        st.frame_stale = true
        return
      end
      refresh_frame(s, frame, resp and resp.scopes or {})
      refresh_stack()
    end
  end
  local function running(s)
    info(s).exception = nil
    if s == session() then
      clear_frame_later()
      refresh_stack()
      render_soon()
    end
  end
  after.event_continued[LISTENER] = running
  for _, req in ipairs({ "continue", "next", "stepIn", "stepOut", "stepBack", "reverseContinue", "restartFrame", "goto" }) do
    after[req][LISTENER] = function(s)
      running(s)
    end
  end
  -- dap names a thread "Unknown" until it asks for the threads, which it
  -- only does when the program stops; ask now, so the select has names.
  local threads_timer
  after.event_thread[LISTENER] = function(s, body)
    render_soon()
    if not body or body.reason ~= "started" or s.closed then
      return
    end
    threads_timer = threads_timer or vim.uv.new_timer()
    threads_timer:stop()
    threads_timer:start(
      200,
      0,
      vim.schedule_wrap(function()
        if not s.closed and s.update_threads and not s.stopped_thread_id then
          s:update_threads(function()
            render_soon()
          end)
        end
      end)
    )
  end
  after.threads[LISTENER] = function()
    render_soon()
  end
  after.event_exited[LISTENER] = function(s, body)
    info(s).exit_code = body and body.exitCode
  end
  -- Stopped from here (or dap.terminate): say "Stopped", not the exit code
  -- the kill gave.
  local function stopping(s)
    info(s).stopping = true
    if st.last and st.last.id == s.id then
      st.last.stopped = true
      render_soon()
    end
  end
  after.terminate[LISTENER] = stopping
  local function ended(s)
    if not (st.last and st.last.id == s.id) then
      st.last = { id = s.id, name = s.config and s.config.name }
    end
    st.last.exit_code = info(s).exit_code
    st.last.stopped = info(s).stopping
    vim.schedule(on_session_change)
  end
  after.event_terminated[LISTENER] = ended
  after.disconnect[LISTENER] = function(s)
    stopping(s)
    ended(s)
  end
  after.setExceptionBreakpoints[LISTENER] = function(s, err, _, args)
    if err or not s.config or not args then
      return
    end
    local active = {}
    for _, f in ipairs(args.filters or {}) do
      active[f] = true
    end
    st.exc_active[s.config.type] = active
    breakpoints_changed()
  end
  after.setBreakpoints[LISTENER] = function()
    breakpoints_changed()
  end
  after.event_breakpoint[LISTENER] = function()
    breakpoints_changed()
  end
  after.initialize[LISTENER] = function()
    breakpoints_changed()
    render_soon()
  end
  load_configs(editor_buf())
  return true
end

---------------------------------------------------------------------------
-- Setup
---------------------------------------------------------------------------

--- Show the panel and give it the keyboard.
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

--- Global keys like VS Code's (in Normal mode): F5 continue or start, F6
--- pause, F9 toggle a breakpoint, F10 step over, F11 step into, Shift+F11
--- step out, Shift+F5 stop, Ctrl+Shift+F5 restart.
function M.default_keymaps()
  local map = function(lhs, fn, desc)
    vim.keymap.set("n", lhs, fn, { desc = desc })
  end
  map("<F5>", M.continue, "Debug: continue or start")
  map("<F6>", M.pause, "Debug: pause")
  map("<F9>", function()
    if need_dap() then
      st.dap.toggle_breakpoint()
    end
  end, "Debug: toggle breakpoint")
  map("<F10>", M.step_over, "Debug: step over")
  map("<F11>", M.step_into, "Debug: step into")
  map("<S-F11>", M.step_out, "Debug: step out")
  map("<S-F5>", M.stop, "Debug: stop")
  map("<C-S-F5>", M.restart, "Debug: restart")
end

--- Read the breakpoints and the session again.
function M.refresh()
  if refresh_breakpoints then
    refresh_breakpoints()
  end
  render_soon()
end

-- For tests.
function M._state()
  return st, { vars = vars, watch = watch, stack = stack, bps = bps }, refs
end

local function command(o)
  local sub = o.fargs[1]
  local rest = vim.trim((o.args or ""):gsub("^%S+", "", 1))
  if not sub then
    M.focus()
  elseif sub == "toggle" then
    M.toggle()
  elseif sub == "repl" or sub == "console" then
    M.focus_repl()
  elseif sub == "watch" then
    if rest == "" then
      ask_watch()
    else
      M.add_watch(rest)
    end
    widget:show()
  elseif sub == "start" then
    M.start()
  else
    notify("unknown argument " .. sub .. " (toggle, repl, watch, start)", vim.log.levels.ERROR)
  end
end

function M.setup(opts)
  vim.g.loaded_debug_panel = true
  config = vim.tbl_deep_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  st.watches = vim.deepcopy(config.watches or {})
  vars = gui.tree_model({ load = load_children })
  watch = gui.tree_model({ load = load_children })
  stack = gui.list_model()
  bps = gui.list_model()
  -- A model that was never set shows no empty text.
  vars:set({})
  stack:set({})
  attach()
  watch:set(watch_items_idle())

  widget = gui.widget({
    id = "debug",
    title = "Run and debug",
    icon = "bug",
    location = config.location,
    order = config.order,
    on_show = function()
      if attach() then
        if phase() == "idle" then
          load_configs(editor_buf())
        end
        refresh_breakpoints()
        refresh_stack()
        if st.frame_stale then
          st.frame_stale = false
          refresh_current()
        end
      end
      render()
    end,
  })
  if config.repl then
    repl_widget = gui.widget({
      id = "debug.repl",
      title = "Debug console",
      icon = "terminal",
      location = config.repl_location,
      order = 40,
      on_show = function()
        attach()
        render_repl()
      end,
    })
    render_repl()
  end
  refresh_breakpoints()
  render()

  local group = api.nvim_create_augroup("debug_panel", { clear = true })
  -- The configurations follow the file in the editor.
  api.nvim_create_autocmd({ "BufEnter", "FileType" }, {
    group = group,
    callback = function(args)
      if st.dap and vim.bo[args.buf].buftype == "" and is_split(api.nvim_get_current_win()) and phase() == "idle" then
        if st.config_buf ~= args.buf or args.event == "FileType" then
          load_configs(args.buf)
          render_soon()
        end
      end
    end,
  })
  -- Breakpoint lines move with the text.
  api.nvim_create_autocmd({ "TextChanged", "InsertLeave", "BufWipeout" }, {
    group = group,
    callback = function()
      if st.dap and (#st.disabled > 0 or next(bp_mod().get())) then
        breakpoints_changed()
      end
    end,
  })
  -- nvim-dap loaded later (by a plugin manager).
  api.nvim_create_autocmd({ "SourcePost" }, {
    group = group,
    pattern = "*/plugin/dap.lua",
    callback = function()
      if attach() then
        refresh_breakpoints()
        render()
        render_repl()
      end
    end,
  })
  api.nvim_create_user_command("DebugPanel", command, {
    nargs = "*",
    complete = function(lead, line)
      if line:match("^%s*%S+%s+%S*$") then
        return vim.tbl_filter(function(s)
          return s:find(lead, 1, true) == 1
        end, { "toggle", "repl", "watch", "start" })
      end
      return {}
    end,
    desc = "The Run and debug panel",
  })
end

return M
