-- A Tasks panel: the tasks a project defines (Cargo.toml, package.json
-- scripts, Makefile targets, justfile recipes, .vscode/tasks.json) and your
-- own, each with its last result, and the selected task's output beside
-- them. Compiler output becomes diagnostics in a "tasks" namespace, so it
-- shows in the Problems panel and in the editor.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api
local uv = vim.uv
local discover = require("gpui.tasks.discover")
local parse = require("gpui.tasks.parse")
local S = vim.diagnostic.severity

local config = {
  -- Your own tasks, shown first: a list or a map of name -> spec.
  -- A spec is a command string (run by the shell) or
  -- { cmd = "string" or { "list" }, name, cwd, env = {}, desc,
  --   interactive = true (run it in the terminal panel), prompt = "args" }.
  tasks = {},
  -- Where to look for tasks: false turns a source off.
  sources = { cargo = true, npm = true, make = true, just = true, vscode = true },
  -- Turn compiler output into diagnostics (namespace "tasks").
  diagnostics = true,
  -- When a task finishes while the panel is hidden, say so (with a
  -- button to show it).
  notify = true,
  -- A status bar item while tasks run, and after one fails.
  status = true,
  -- Lines of output kept per task.
  max_lines = 10000,
  -- Stopping a task sends SIGTERM to it and everything it started, then
  -- SIGKILL after this long (ms) to whatever is left. 0 never escalates.
  kill_after = 3000,
}

local gui
local widget
local list -- list model of tasks
local errors_model -- list model of the selected task's problems
local status
local ns
local timer -- ticks the elapsed time of running tasks
local diag_timer

local state = {
  root = nil,
  tasks = {}, -- in order
  by_id = {},
  skipped = {},
  selected = nil, -- task id
  last = nil, -- id of the task last started
  runs = {}, -- id -> run state (of tasks in root)
  away = {}, -- runs going on in a folder left with :cd, till it's back (#362)
  diag_bufs = {}, -- bufs we set diagnostics in
  stale = true,
  failed_unseen = nil, -- id of a task that failed while the panel was hidden
}

local source_icons = {
  cargo = "package",
  npm = "box",
  make = "hammer",
  just = "wand-sparkles",
  vscode = "code-xml",
  user = "user",
}

local function plural(n, one, many)
  return n .. " " .. (n == 1 and one or many)
end

local function fmt_duration(ms)
  if not ms then
    return nil
  end
  if ms < 1000 then
    return ("%dms"):format(ms)
  end
  local s = ms / 1000
  if s < 60 then
    return ("%.1fs"):format(s)
  end
  local m = math.floor(s / 60)
  s = math.floor(s - m * 60)
  if m < 60 then
    return ("%d:%02d"):format(m, s)
  end
  return ("%d:%02d:%02d"):format(math.floor(m / 60), m % 60, s)
end

local function now()
  return uv.hrtime() / 1e6
end

local function display_cmd(task, args)
  local parts = {}
  local cmd = task.cmd
  if cmd[1] == "sh" and cmd[2] == "-c" and #cmd == 3 then
    parts = { cmd[3] }
  else
    for _, c in ipairs(cmd) do
      if c ~= "--color=always" then
        parts[#parts + 1] = c
      end
    end
  end
  local s = table.concat(parts, " ")
  if args and args ~= "" then
    s = s .. " " .. args
  end
  return s
end

local function terminal_panel()
  if not gui or not gui.get_widget("terminal") then
    return nil
  end
  local ok, tp = pcall(require, "gpui.terminal")
  if ok and type(tp.new) == "function" then
    return tp
  end
end

local function run_state(id)
  local r = state.runs[id]
  if not r then
    local task = state.by_id[id]
    r = {
      log = gui.log_model({ max_lines = config.max_lines, cwd = task and task.cwd or state.root }),
      items = {},
      -- Task ids don't say which folder: a same-named task elsewhere is
      -- another task (#362).
      root = state.root,
    }
    state.runs[id] = r
  end
  return r
end

local function any_running(unreported)
  local names = {}
  for _, t in ipairs(state.tasks) do
    local r = state.runs[t.id]
    if r and r.running and not (unreported and r.progress) then
      names[#names + 1] = display_cmd(t, r.args)
    end
  end
  return names
end

---------------------------------------------------------------------------
-- Diagnostics
---------------------------------------------------------------------------

local function publish_now()
  if not config.diagnostics then
    return
  end
  local by_path = {}
  for id, r in pairs(state.runs) do
    local task = state.by_id[id]
    for _, d in ipairs(r.items or {}) do
      by_path[d.path] = by_path[d.path] or {}
      table.insert(by_path[d.path], {
        lnum = d.lnum,
        col = d.col,
        end_lnum = d.end_lnum,
        end_col = d.end_col,
        severity = d.severity,
        message = d.message,
        code = d.code,
        source = d.source or (task and task.name) or "tasks",
      })
    end
  end
  local now_bufs = {}
  for path, diags in pairs(by_path) do
    local buf = vim.fn.bufadd(path)
    now_bufs[buf] = true
    vim.diagnostic.set(ns, buf, diags)
  end
  for buf in pairs(state.diag_bufs) do
    if not now_bufs[buf] and api.nvim_buf_is_valid(buf) then
      vim.diagnostic.reset(ns, buf)
    end
  end
  state.diag_bufs = now_bufs
end

-- Whether a run that ended passed: exit code 0, and not killed by a signal
-- (libuv reports code 0 for one, #361).
local function passed(r)
  return r.code == 0 and (r.signal or 0) == 0
end

local function counts(r)
  local e, w = 0, 0
  for _, d in ipairs(r.items or {}) do
    if d.severity == S.ERROR then
      e = e + 1
    elseif d.severity == S.WARN then
      w = w + 1
    end
  end
  return e, w
end

---------------------------------------------------------------------------
-- Rows
---------------------------------------------------------------------------

local function result_badge(r)
  if not r then
    return nil
  end
  local e, w = counts(r)
  if r.running then
    return { { fmt_duration(now() - r.started) or "", "gui.muted" } }
  end
  if not r.finished then
    return nil
  end
  local out = {}
  local dur = fmt_duration(r.duration)
  if e > 0 then
    out[#out + 1] = { plural(e, "error", "errors") .. "  ", "gui.error" }
  elseif w > 0 then
    out[#out + 1] = { plural(w, "warning", "warnings") .. "  ", "gui.warn" }
  end
  if dur then
    out[#out + 1] = { dur .. " ", "gui.muted" }
  end
  if r.stopped then
    out[#out + 1] = { icon = "circle-stop", hl = "gui.muted", tooltip = "Stopped" }
  elseif passed(r) and w > 0 then
    out[#out + 1] = { icon = "triangle-alert", hl = "gui.warn", tooltip = "Passed with warnings" }
  elseif passed(r) then
    out[#out + 1] = { icon = "circle-check", hl = "gui.ok", tooltip = "Passed" }
  else
    local why = r.error and ("Couldn't start: " .. r.error)
      or ((r.signal or 0) ~= 0 and ("Killed by signal " .. r.signal))
      or ("Failed with exit code " .. tostring(r.code))
    out[#out + 1] = { icon = "circle-x", hl = "gui.error", tooltip = why }
  end
  return out
end

local function status_word(r)
  if not r then
    return "Not run yet"
  end
  if r.in_terminal and not r.running then
    return "Started in the terminal panel"
  end
  if r.running then
    return "Running for " .. (fmt_duration(now() - r.started) or "0ms")
  end
  if r.error then
    return "Couldn't start: " .. r.error
  end
  if not r.finished then
    return "Not run yet"
  end
  local dur = fmt_duration(r.duration) or ""
  if r.stopped then
    return "Stopped after " .. dur
  end
  if r.signal and r.signal ~= 0 then
    return ("Killed by signal %d after %s"):format(r.signal, dur)
  end
  if r.code == 0 then
    return "Finished in " .. dur
  end
  return ("Failed in %s (exit code %d)"):format(dur, r.code or -1)
end

local function task_item(task)
  local r = state.runs[task.id]
  local running = r and r.running
  local actions
  if running then
    actions = { "stop" }
  elseif r and r.finished then
    actions = { "rerun" }
  else
    actions = { "run" }
  end
  local tip = { task.name }
  tip[#tip + 1] = "$ " .. display_cmd(task, r and r.args)
  if task.cwd and task.cwd ~= state.root then
    tip[#tip + 1] = "in " .. vim.fn.fnamemodify(task.cwd, ":~")
  end
  if task.file then
    tip[#tip + 1] = "from " .. task.file
  end
  if task.interactive then
    tip[#tip + 1] = "Interactive: runs in the terminal panel"
  end
  tip[#tip + 1] = status_word(r)
  return {
    key = task.id,
    text = task.name,
    icon = source_icons[task.source] or "play",
    icon_hl = "gui.muted",
    desc = task.file or "setup()",
    badge = result_badge(r),
    busy = running or nil,
    actions = actions,
    tooltip = table.concat(tip, "\n"),
  }
end

local function refresh_rows()
  if not list then
    return
  end
  local items = {}
  for _, t in ipairs(state.tasks) do
    items[#items + 1] = task_item(t)
  end
  list:set(items)
end

local function update_row(id)
  local task = state.by_id[id]
  if task and list and list:get(id) then
    list:update(task_item(task))
  end
end

local function error_items(r)
  local items = {}
  for _, d in ipairs(r and r.items or {}) do
    local rel = vim.fn.fnamemodify(d.path, ":.")
    local look = d.severity == S.ERROR and { "circle-x", "gui.error" }
      or d.severity == S.WARN and { "triangle-alert", "gui.warn" }
      or { "info", "gui.info" }
    items[#items + 1] = {
      -- By arrival, not row: a problem sorted in above keeps the selection.
      key = tostring(d.n),
      text = d.message:match("^[^\n]*"),
      icon = look[1],
      icon_hl = look[2],
      desc = d.code and tostring(d.code) or nil,
      badge = { { ("%s:%d:%d"):format(vim.fs.basename(rel), d.lnum + 1, d.col + 1), "gui.muted", mono = true } },
      tooltip = ("%s:%d:%d\n%s"):format(rel, d.lnum + 1, d.col + 1, d.message),
      diag = d,
    }
  end
  return items
end

---------------------------------------------------------------------------
-- The panel
---------------------------------------------------------------------------

local render

-- Output only marks a run's problems stale: sorting them (and the list
-- and diagnostics after) happens here, at most five times a second
-- however fast a build prints, and once more when it finishes.
local function refresh_items()
  for _, r in pairs(state.runs) do
    if r.items_stale then
      r.items_stale = false
      r.items = r.parser:list()
      if state.selected == r.id and widget and widget.visible then
        errors_model:set(error_items(r))
        render()
      end
    end
  end
  publish_now()
end

local function publish()
  diag_timer = diag_timer or uv.new_timer()
  if not diag_timer:is_active() then
    diag_timer:start(200, 0, vim.schedule_wrap(refresh_items))
  end
end

local function selected_task()
  return state.selected and state.by_id[state.selected]
end

-- Show a file at a line in the editor. gui.open_location also gives the
-- editor the keyboard, which is right from the keyboard (Enter) but not
-- for a click, where the keyboard stays in the panel.
local function show_location(path, line, col, focus)
  if focus then
    return gui.open_location(path, line, col)
  end
  local win = gui.normal_win()
  if not win then
    return
  end
  api.nvim_set_current_win(win)
  if not pcall(gui.edit_file, path) then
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

local function open_diag(d, focus)
  if d then
    show_location(d.path, d.lnum + 1, d.col + 1, focus)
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
  -- On the tab: how many run, or a red dot for a failure you haven't seen.
  local running = #any_running()
  if running > 0 then
    set_badge(running)
  elseif state.failed_unseen then
    set_badge(true, "gui.error")
  else
    set_badge(nil)
  end
  if not config.status then
    return
  end
  -- Runs reported as progress messages show in the shared progress item.
  local names = any_running(true)
  local content
  if #names > 0 then
    content = {
      icon = "list-checks",
      busy = true,
      text = #names == 1 and names[1] or plural(#names, "task", "tasks"),
      tooltip = "Running: " .. table.concat(names, ", ") .. "\nClick to show Tasks",
    }
  elseif state.failed_unseen and state.by_id[state.failed_unseen] then
    local t = state.by_id[state.failed_unseen]
    content = {
      icon = "circle-x",
      icon_hl = "gui.error",
      text = t.name,
      tooltip = t.name .. ": " .. status_word(state.runs[t.id]) .. "\nClick to show Tasks",
    }
  end
  if content then
    content.on_click = function()
      M.show(content.busy and nil or state.failed_unseen)
    end
    if not status then
      status = gui.status_item({ id = "tasks" })
    end
    status:set(content)
  elseif status then
    status:remove()
    status = nil
  end
end

local function tick()
  local running = #any_running() > 0
  if not running then
    if timer then
      timer:stop()
    end
    return
  end
  if widget and widget.visible then
    for _, t in ipairs(state.tasks) do
      local r = state.runs[t.id]
      if r and r.running then
        update_row(t.id)
      end
    end
    if state.selected and state.runs[state.selected] and state.runs[state.selected].running then
      render()
    end
  end
end

local function ensure_timer()
  timer = timer or uv.new_timer()
  if not timer:is_active() then
    timer:start(1000, 1000, vim.schedule_wrap(tick))
  end
end

---------------------------------------------------------------------------
-- Running
---------------------------------------------------------------------------

local start, stop -- forward

local function append(r, text)
  if text ~= "" then
    r.log:append(text)
  end
end

-- Output arrives in chunks: show it as it comes (so progress bars move),
-- and parse whole lines, each stream's apart (so a stderr line never joins
-- a half-printed stdout one). A line that starts with "{" waits until it's
-- whole, as it may be cargo's JSON, shown as its rendered text instead.
--
-- Each stream has a line buffer (neovim_gpui.linebuf) that keeps the line
-- not yet ended; what to show is decided here. What a chunk shows goes in
-- r.out and is appended at once, after the chunk.
local function stream_buf(r, stream)
  local buf = r.bufs[stream]
  if buf then
    return buf
  end
  -- How much of the unfinished line is shown (0: none yet, or it's held),
  -- and whether the next partial piece begins a line.
  local shown, fresh = 0, true
  buf = require("neovim_gpui.linebuf").new({
    on_line = function(line)
      local out = r.out
      if shown > 0 then
        out[#out + 1] = line:sub(shown + 1) .. "\n"
        r.parser:feed(line, stream)
      else
        local display = r.parser:feed(line, stream)
        if display ~= false then
          out[#out + 1] = display:sub(-1) == "\n" and display or (display .. "\n")
        end
      end
      shown, fresh = 0, true
    end,
    on_partial = function(piece)
      if fresh then
        -- Whether a line shows as it comes is decided by its first piece.
        fresh = false
        if parse.strip_ansi(piece):match("^{") then
          return
        end
      elseif shown == 0 then
        return
      end
      r.out[#r.out + 1] = piece
      shown = shown + #piece
    end,
  })
  r.bufs[stream] = buf
  return buf
end

local function show_out(r)
  local out = r.out
  if #out > 0 then
    append(r, #out == 1 and out[1] or table.concat(out))
    r.out = {}
  end
  if r.parser.changed then
    r.parser.changed = false
    r.items_stale = true
    publish()
  end
end

local function on_output(r, data, stream)
  stream_buf(r, stream or "stdout"):push(data)
  show_out(r)
end

-- What a task's record keeps from one run to the next; start replaces the
-- rest with new_run's fields. The record itself stays (the panel's log view
-- holds its log, and run() can hold the record across an arguments prompt).
-- notice: the last run's notification, replaced by the next one's.
-- restart: a run asked for while this one stops or starts (taken by finish,
-- dropped when it couldn't start).
-- root: the folder the task is in (see run_state).
local KEEP = { log = true, notice = true, restart = true, root = true }

-- A run's fields as it starts. Ones it doesn't set yet (job, progress,
-- error, code, signal, duration, in_terminal) are nil.
local function new_run(task, args)
  return {
    id = task.id,
    args = args,
    items = {},
    items_stale = false,
    parser = parse.new(task.cwd),
    -- Per-stream line buffers (stream_buf), and what a chunk shows.
    bufs = {},
    out = {},
    running = true,
    finished = false,
    stopped = false,
    started = now(),
  }
end

local function reset_run(r, fresh)
  for k in pairs(r) do
    if not KEEP[k] then
      r[k] = nil
    end
  end
  for k, v in pairs(fresh) do
    r[k] = v
  end
end

-- A run has ended, whether it ran (finish) or couldn't start (start).
-- fields: code, signal, duration, error, and items (the problems to list;
-- leaves the list as it is when absent).
local function end_run(r, fields)
  r.running, r.finished, r.job, r.progress = false, true, nil, nil
  r.code, r.signal, r.duration, r.error = fields.code, fields.signal, fields.duration, fields.error
  if fields.items then
    r.items, r.items_stale = fields.items, false
  end
end

local function finish(r, code, signal)
  for _, buf in pairs(r.bufs) do
    if buf:pending() then
      buf:flush()
      show_out(r)
    end
  end
  -- end_run clears progress: the job ended its progress item.
  end_run(r, { code = code, signal = signal, duration = now() - r.started, items = r.parser:list() })
  local e, w = counts(r)
  local tail = r.stopped and "Stopped" or status_word(r)
  append(r, "\n\27[2m" .. tail .. "\27[0m\n")
  -- Show what the log's budget held back (and that line) now, as gui.run
  -- does for its own logs, not at the next pause.
  r.log:flush()
  publish_now()
  -- A run in a folder left with :cd: its task here is another one (#362).
  local here = state.runs[r.id] == r
  local task = here and state.by_id[r.id] or nil
  local failed = here and not r.stopped and not passed(r)
  if failed and not (widget and widget.visible) then
    state.failed_unseen = r.id
  elseif here and state.failed_unseen == r.id and not failed then
    state.failed_unseen = nil
  end
  update_row(r.id)
  if here and state.selected == r.id then
    errors_model:set(error_items(r))
  end
  render()
  update_status()
  if config.notify and task and not r.stopped and not (widget and widget.visible) then
    local parts = {}
    if e > 0 then
      parts[#parts + 1] = plural(e, "error", "errors")
    end
    if w > 0 then
      parts[#parts + 1] = plural(w, "warning", "warnings")
    end
    local msg = display_cmd(task, r.args) .. ": " .. status_word(r):gsub("^%u", string.lower)
    if #parts > 0 then
      msg = msg .. ", " .. table.concat(parts, ", ")
    end
    local level = failed and vim.log.levels.ERROR or (w > 0 and vim.log.levels.WARN or vim.log.levels.INFO)
    r.notice = gui.notify(msg, level, {
      replace = r.notice and r.notice:is_open() and r.notice or nil,
      timeout = (not failed) and 6000 or nil,
      actions = { { label = "Show", icon = "list-checks", on_click = function()
        M.show(r.id)
      end } },
    })
  end
  if r.restart then
    local args = r.restart
    r.restart = nil
    if here then
      start(state.by_id[r.id], args.args)
    end
  end
end

local function with_args(task, args)
  local cmd = vim.deepcopy(task.cmd)
  if args and args ~= "" then
    if cmd[1] == "sh" and cmd[2] == "-c" and #cmd == 3 then
      cmd[3] = cmd[3] .. " " .. args
    else
      vim.list_extend(cmd, vim.split(args, "%s+", { trimempty = true }))
    end
  end
  return cmd
end

start = function(task, args)
  local r = run_state(task.id)
  if r.running then
    return
  end
  r.log.cwd = task.cwd
  r.log:clear()
  reset_run(r, new_run(task, args))
  state.last = task.id
  publish_now()
  local cmd = with_args(task, args)
  append(r, "\27[2m$ " .. display_cmd(task, args) .. "\27[0m\n")
  local job
  job = gui.run(cmd, {
    cwd = task.cwd,
    env = task.env,
    on_output = function(data, stream)
      if r.job == job then
        on_output(r, data, stream)
      end
    end,
    on_exit = function(res)
      if r.job ~= job then
        return
      end
      if res.error then
        append(r, "\27[31m" .. res.error .. "\27[0m\n")
        -- Nothing ran: no time, and no problems (the parser saw nothing,
        -- so the list stays empty). Unlike finish: no end line, notice,
        -- diagnostics or restart. A restart asked for while it started is
        -- dropped, not kept for the next run to take when it finishes: it
        -- would most likely fail the same way (#215).
        r.restart = nil
        end_run(r, { code = -1, duration = 0, error = (res.error:gsub("^Couldn't start [^:]*: ", "")) })
        update_row(task.id)
        render()
        update_status()
        return
      end
      r.stopped = r.stopped or res.stopped == true
      finish(r, res.code, res.signal)
    end,
    -- In the status bar's progress item, where it can be cancelled. We
    -- tell the user how it went ourselves.
    task = { title = display_cmd(task, args), source = "gpui.tasks", notify = false },
    grace = (config.kill_after and config.kill_after > 0) and config.kill_after or false,
  })
  r.job = job
  r.progress = job.task
  update_row(task.id)
  render()
  update_status()
  ensure_timer()
end

local function stop_run(r)
  if not r or not r.running or not r.job then
    return false
  end
  r.stopped = true
  r.restart = nil
  return r.job:stop()
end

stop = function(id)
  return stop_run(id and state.runs[id])
end

local function run_in_terminal(task, args)
  local tp = terminal_panel()
  if not tp then
    say("Tasks", "the terminal panel isn't installed", vim.log.levels.WARN)
    return
  end
  local cmd = with_args(task, args)
  cmd = vim.tbl_filter(function(c)
    return c ~= "--color=always"
  end, cmd)
  if task.env and next(task.env) and vim.fn.has("win32") == 0 then
    local pre = { "env" }
    for k, v in pairs(task.env) do
      pre[#pre + 1] = k .. "=" .. v
    end
    cmd = vim.list_extend(pre, cmd)
  end
  if vim.fn.has("win32") == 0 then
    -- The terminal panel closes a terminal when its program exits, which
    -- would take the output with it: wait for Enter first.
    local line = table.concat(vim.tbl_map(function(c)
      return "'" .. c:gsub("'", "'\\''") .. "'"
    end, cmd), " ")
    cmd = {
      "sh",
      "-c",
      line .. '; s=$?; printf "\\n\\033[2m[exited with %d: press Enter to close]\\033[0m" "$s"; read _; exit $s',
    }
  end
  state.last = task.id
  local r = run_state(task.id)
  if not r.running then
    r.in_terminal = true
    update_row(task.id)
    render()
  end
  tp.new({ cmd = cmd, cwd = task.cwd, name = task.name })
end

-- Run a task (asking for its arguments first if it has any to ask).
-- opts: rerun (use the last arguments), terminal (in the terminal panel).
local function run(id, opts)
  opts = opts or {}
  local task = state.by_id[id]
  if not task then
    return
  end
  state.selected = state.selected or id
  local r = state.runs[id]
  local function go(args)
    if opts.terminal or (task.interactive and terminal_panel()) then
      return run_in_terminal(task, args)
    end
    if r and r.running then
      -- Running already: stop it and start again when it's gone.
      stop(id)
      r.restart = { args = args }
      return
    end
    start(task, args)
  end
  if task.prompt and not (opts.rerun and r and r.args ~= nil) then
    vim.ui.input({ prompt = task.name .. " " .. task.prompt .. ": ", default = r and r.args or "" }, function(input)
      if input then
        go(input)
      end
    end)
    return
  end
  go(opts.rerun and r and r.args or nil)
end

---------------------------------------------------------------------------
-- Discovering
---------------------------------------------------------------------------

local function user_tasks(root)
  local out = {}
  local tasks = config.tasks or {}
  if vim.islist(tasks) then
    for i, spec in ipairs(tasks) do
      out[#out + 1] = discover.user_task(spec, i, root)
    end
  else
    local names = vim.tbl_keys(tasks)
    table.sort(names)
    for _, name in ipairs(names) do
      out[#out + 1] = discover.user_task(tasks[name], name, root)
    end
  end
  return out
end

local function editor_file()
  local buf = api.nvim_get_current_buf()
  if vim.bo[buf].buftype == "" then
    return api.nvim_buf_get_name(buf), api.nvim_win_get_cursor(0)[1]
  end
end

local function refresh()
  local root = vim.fn.getcwd()
  state.root = root
  local file, line = editor_file()
  local found, skipped = discover.discover(root, config.sources, { file = file, line = line })
  local tasks = user_tasks(root)
  vim.list_extend(tasks, found)
  local by_id = {}
  local uniq = {}
  for _, t in ipairs(tasks) do
    if not by_id[t.id] then
      by_id[t.id] = t
      uniq[#uniq + 1] = t
    end
  end
  state.tasks, state.by_id, state.skipped = uniq, by_id, skipped
  -- Keep runs of tasks that still exist (and ones still running). A run
  -- in another folder (after :cd) goes, and its problems with it; one
  -- still running carries on out of sight, and is back with its folder.
  for id, r in pairs(state.runs) do
    if r.root ~= root then
      state.runs[id] = nil
      if r.running then
        table.insert(state.away, r)
      end
      if state.last == id then
        state.last = nil
      end
      if state.failed_unseen == id then
        state.failed_unseen = nil
        update_status()
      end
    elseif not by_id[id] and not r.running then
      state.runs[id] = nil
    end
  end
  for i = #state.away, 1, -1 do
    local r = state.away[i]
    if r.root == root then
      table.remove(state.away, i)
      if not state.runs[r.id] then
        state.runs[r.id] = r
      else
        -- The task has another run here: one dropped is never left going,
        -- where it couldn't be seen or stopped.
        stop_run(r)
      end
    end
  end
  if state.selected and not by_id[state.selected] then
    state.selected = nil
  end
  state.stale = false
  refresh_rows()
  publish_now()
  if errors_model then
    errors_model:set(error_items(state.selected and state.runs[state.selected]))
  end
  render()
end

---------------------------------------------------------------------------
-- Render
---------------------------------------------------------------------------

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

local function select_task(id)
  if state.selected == id then
    return
  end
  state.selected = id
  errors_model:set(error_items(state.runs[id]))
  render_soon()
end

local function empty_state()
  local where = vim.fn.fnamemodify(state.root or vim.fn.getcwd(), ":~")
  return gui.col({
    grow = true,
    align = "center",
    justify = "center",
    gap = 6,
    pad = 16,
    gui.icon("list-checks", "gui.muted"),
    gui.text("No tasks in " .. where, "gui.muted"),
    gui.text("Tasks come from Cargo.toml, package.json, a Makefile, a justfile, .vscode/tasks.json and setup()", "gui.muted", { size = "small" }),
  })
end

local function skipped_note()
  if #state.skipped == 0 then
    return nil
  end
  local lines = {}
  for _, s in ipairs(state.skipped) do
    lines[#lines + 1] = ("%s (%s): %s"):format(s.name, s.file, s.reason)
  end
  local files = {}
  for _, s in ipairs(state.skipped) do
    files[s.file] = true
  end
  local where = vim.tbl_count(files) == 1 and (" in " .. next(files)) or ""
  return gui.row({
    pad = 4,
    gap = 6,
    gui.icon("info", "gui.muted", { tooltip = table.concat(lines, "\n") }),
    gui.text(plural(#state.skipped, "task", "tasks") .. where .. " can't run here: " .. table.concat(vim.tbl_map(function(s)
      return s.name .. " (" .. s.reason .. ")"
    end, state.skipped), ", "), "gui.muted", { size = "small", wrap = false, grow = true }),
  })
end

local function output_pane()
  local task = selected_task()
  if not task then
    return gui.col({
      grow = true,
      align = "center",
      justify = "center",
      gap = 6,
      pad = 16,
      gui.icon("scroll-text", "gui.muted"),
      gui.text("Select a task to see its output", "gui.muted"),
    })
  end
  local r = state.runs[task.id]
  local e, w = 0, 0
  if r then
    e, w = counts(r)
  end
  local word = status_word(r)
  local word_hl = "gui.muted"
  if r and r.finished and not r.stopped then
    word_hl = passed(r) and "gui.muted" or "gui.error"
  end
  local badge
  if e + w > 0 then
    local parts = {}
    if e > 0 then
      parts[#parts + 1] = gui.dot("gui.error")
      parts[#parts + 1] = { " " .. e .. (w > 0 and "  " or "") }
    end
    if w > 0 then
      parts[#parts + 1] = gui.dot("gui.warn")
      parts[#parts + 1] = { " " .. w }
    end
    badge = gui.badge({ text = parts })
  end
  return gui.col({
    grow = true,
    pad = 4,
    gap = 4,
    gui.row({
      gap = 6,
      r and r.running and gui.spinner(),
      gui.text({ { display_cmd(task, r and r.args), "gui.fg", mono = true } }, nil, { wrap = false }),
      gui.text(word, word_hl, { size = "small", wrap = false, grow = true }),
      badge,
    }),
    (e + w > 0) and gui.list({
      model = errors_model,
      max_rows = 4,
      on_open = function(args)
        open_diag(args.item and args.item.diag, args.via == "key")
      end,
    }) or nil,
    gui.log({
      model = run_state(task.id).log,
      empty = task.interactive and "Interactive: run it in the terminal (t)" or "Not run yet: press r to run it",
    }),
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
  state.dirty = false
  local task = selected_task()
  local r = task and state.runs[task.id]
  local running = r and r.running
  local has_terminal = terminal_panel() ~= nil
  local toolbar = gui.row({
    pad = 4,
    gap = 4,
    wrap = true,
    gui.button({
      icon = "play",
      tooltip = task and ("Run " .. task.name) or "Run the selected task",
      key = "r",
      disabled = not task,
      on_click = function()
        local cur = selected_task()
        if cur then
          run(cur.id)
        end
      end,
    }),
    gui.button({
      icon = "circle-stop",
      tooltip = "Stop",
      key = "x",
      disabled = not running,
      on_click = function()
        local cur = selected_task()
        if cur then
          stop(cur.id)
        end
      end,
    }),
    gui.button({
      icon = "rotate-ccw",
      tooltip = state.last and state.by_id[state.last] and ("Run " .. state.by_id[state.last].name .. " again") or "Run the last task again",
      key = ".",
      disabled = not (state.last and state.by_id[state.last]),
      on_click = function()
        M.rerun()
      end,
    }),
    gui.button({
      icon = "square-terminal",
      tooltip = has_terminal and "Run in terminal" or "Run in terminal (needs the terminal panel)",
      key = "t",
      disabled = not task or not has_terminal,
      on_click = function()
        local cur = selected_task()
        if cur then
          run(cur.id, { terminal = true })
        end
      end,
    }),
    gui.spacer(),
    gui.button({
      icon = "trash-2",
      tooltip = "Clear output",
      key = "C",
      disabled = not (r and not r.running and (r.finished or r.error)),
      on_click = function()
        M.clear()
      end,
    }),
    gui.button({
      icon = "refresh-cw",
      tooltip = "Look for tasks again",
      key = "R",
      on_click = refresh,
    }),
  })
  local tasks_pane
  if #state.tasks == 0 then
    tasks_pane = gui.col({ grow = true, empty_state(), skipped_note() })
  else
    tasks_pane = gui.col({
      grow = true,
      gui.list({
        model = list,
        on_select = function(args)
          select_task(args.key)
        end,
        on_open = function(args)
          select_task(args.key)
          if args.via == "key" then
            run(args.key)
          end
        end,
        row_actions = {
          { id = "run", icon = "play", label = "Run", key = "r", on_click = function(a)
            select_task(a.key)
            run(a.key)
          end },
          { id = "rerun", icon = "rotate-ccw", label = "Run again", key = "r", on_click = function(a)
            select_task(a.key)
            run(a.key, { rerun = true })
          end },
          { id = "stop", icon = "circle-stop", label = "Stop", key = "x", on_click = function(a)
            stop(a.key)
          end },
        },
        menu = function(args)
          local t = state.by_id[args.key]
          if not t then
            return {}
          end
          local rr = state.runs[t.id]
          return {
            { label = "Run", icon = "play", key = "r", disabled = rr and rr.running, on_click = function(a)
              select_task(a.key)
              run(a.key)
            end },
            { label = "Run in terminal", icon = "square-terminal", key = "t", disabled = not has_terminal, on_click = function(a)
              run(a.key, { terminal = true })
            end },
            { label = "Stop", icon = "circle-stop", key = "x", disabled = not (rr and rr.running), on_click = function(a)
              stop(a.key)
            end },
            { label = "Open " .. (t.file or "definition"), icon = "file", disabled = not t.file, on_click = function()
              if t.file then
                gui.open_location(state.root .. "/" .. t.file, 1, 1)
              end
            end },
            { label = "Copy command", icon = "copy", on_click = function()
              local s = display_cmd(t, rr and rr.args)
              vim.fn.setreg('"', s)
              if vim.fn.has("clipboard") == 1 then
                pcall(vim.fn.setreg, "+", s)
              end
            end },
          }
        end,
      }),
      skipped_note(),
    })
  end
  if #state.tasks == 0 then
    widget:set(gui.col({ grow = true, toolbar, tasks_pane }))
    return
  end
  widget:set(gui.col({
    grow = true,
    toolbar,
    gui.split({
      id = "main",
      ratio = 0.4,
      first = tasks_pane,
      second = output_pane(),
    }),
  }))
end

---------------------------------------------------------------------------
-- Public
---------------------------------------------------------------------------

local function find(name)
  if not name or name == "" then
    return nil
  end
  if state.by_id[name] then
    return state.by_id[name]
  end
  for _, t in ipairs(state.tasks) do
    if t.name == name then
      return t
    end
  end
end

--- Run a task by name or id.
function M.run(name, opts)
  if state.stale then
    refresh()
  end
  local t = find(name)
  if not t then
    say("Tasks", "no task " .. tostring(name), vim.log.levels.WARN)
    return
  end
  state.selected = t.id
  run(t.id, opts)
  if errors_model then
    errors_model:set(error_items(state.runs[t.id]))
  end
  render()
end

--- Stop a task by name or id (the selected one by default).
function M.stop(name)
  local t = name and find(name) or selected_task()
  return t and stop(t.id) or false
end

--- Run the last task again, with the same arguments.
function M.rerun()
  if not state.last or not state.by_id[state.last] then
    say("Tasks", "nothing run yet", vim.log.levels.INFO)
    return
  end
  state.selected = state.last
  errors_model:set(error_items(state.runs[state.last]))
  run(state.last, { rerun = true })
  render()
end

--- Clear the selected task's output and its problems.
function M.clear()
  local t = selected_task()
  local r = t and state.runs[t.id]
  if not r or r.running then
    return
  end
  r.log:clear()
  r.items, r.items_stale = {}, false
  r.finished, r.code, r.duration, r.error = false, nil, nil, nil
  if r.parser then
    r.parser:clear()
  end
  publish_now()
  errors_model:set({})
  update_row(t.id)
  if state.failed_unseen == t.id then
    state.failed_unseen = nil
    update_status()
  end
  render()
end

--- Show the panel, selecting a task (by id or name).
function M.show(name)
  if not widget then
    return
  end
  widget:show()
  if state.failed_unseen then
    state.failed_unseen = nil
    update_status()
  end
  local t = find(name)
  if t then
    state.selected = t.id
    errors_model:set(error_items(state.runs[t.id]))
    list:reveal(t.id)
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

function M.refresh()
  refresh()
end

--- The tasks found, for scripting: { id, name, source, file, cmd, cwd }.
function M.list()
  if state.stale then
    refresh()
  end
  return vim.deepcopy(state.tasks)
end

-- For tests.
function M._state()
  return state, list, errors_model
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.tasks.setup", config, opts, {
      -- A list or a map of name -> spec.
      tasks = "table",
    })
  end
  config = vim.tbl_deep_extend("force", config, opts or {})
  if opts and opts.tasks then
    config.tasks = opts.tasks
  end
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  state.stale = true
  ns = api.nvim_create_namespace("tasks")
  list = gui.list_model()
  errors_model = gui.list_model()
  widget = gui.widget({
    id = "tasks",
    title = "Tasks",
    icon = "list-checks",
    on_show = function()
      if state.failed_unseen then
        state.failed_unseen = nil
        update_status()
      end
      if state.stale then
        refresh()
      elseif state.dirty then
        refresh_rows()
        render()
      end
    end,
  })
  render()

  local group = api.nvim_create_augroup("gpui.tasks", { clear = true })
  api.nvim_create_autocmd("DirChanged", {
    group = group,
    callback = function()
      state.stale = true
      if widget.visible then
        refresh()
      end
    end,
  })
  api.nvim_create_autocmd("BufWritePost", {
    group = group,
    pattern = discover.file_patterns(),
    callback = function()
      state.stale = true
      if widget.visible then
        refresh()
      end
    end,
  })

  require("gpui.panel_command")("Tasks", {
    widget = widget,
    focus = M.focus,
    subs = {
      run = function(_, rest)
        if rest ~= "" then
          return M.run(rest)
        end
        local t = selected_task()
        if t then
          run(t.id)
        else
          vim.ui.select(state.tasks, {
            prompt = "Run task",
            format_item = function(t2)
              return t2.name .. "  (" .. (t2.file or "setup()") .. ")"
            end,
          }, function(t2)
            if t2 then
              M.run(t2.id)
            end
          end)
        end
      end,
      stop = function(_, rest)
        M.stop(rest ~= "" and rest or nil)
      end,
      rerun = function()
        M.rerun()
      end,
      toggle = M.toggle,
      refresh = function()
        refresh()
      end,
      show = function(_, rest)
        M.show(rest ~= "" and rest or nil)
      end,
    },
    -- After run, stop or show: a task's name.
    complete = function(lead)
      if state.stale then
        refresh()
      end
      return vim.tbl_filter(function(n)
        return n:find(lead, 1, true) == 1
      end, vim.tbl_map(function(t)
        return t.name
      end, state.tasks))
    end,
    desc = "Tasks panel: focus it, or run, stop, rerun, toggle, close, refresh, show",
  })
end

return M
