-- Running commands for plugins: gui.run(cmd, opts). See docs/api/processes.md.
--
-- What it takes care of, so each plugin doesn't have to:
--
-- * Output is read in the background and handed to the plugin in pieces
--   of PIECE bytes, until SLICE has passed or TURN bytes have gone in one
--   event loop turn, each batch from a timer, so typing and the GUI's own
--   requests (a Stop click) get in between batches however much output is
--   waiting and however slow the plugin is with it. (A callback that
--   schedules itself again with vim.schedule never lets them in: Neovim
--   runs scheduled callbacks until there are none left.) Past HIGH bytes
--   waiting, reading pauses, so the program waits for us instead of
--   filling Neovim's memory.
-- * stdout and stderr have a line buffer each, so their lines never join.
-- * Stopping signals the whole process tree: every descendant found by
--   parent pid, whatever its process group, and the group too. They're
--   frozen (SIGSTOP) while they're found, so none can start another
--   between the search and the signal. SIGKILL follows after `grace`.
-- * Whatever is still running when Neovim quits is stopped, and killed
--   before it exits.

local M = {}

local say = require("neovim_gpui.message")

local api, uv = vim.api, vim.uv
local is_win = vim.fn.has("win32") == 1

local TURN = 256 * 1024 -- at most this many bytes handed over per loop turn
local SLICE = 8 * 1e6 -- and handing over stops once a turn has taken this (ns)
local PIECE = 16 * 1024 -- bytes per call to on_output, between the checks
local HIGH = 1024 * 1024 -- waiting bytes past which reading pauses
local LOW = 256 * 1024 -- and below which it starts again
local LINE_MAX = 1024 * 1024 -- a longer line is cut here
local EOF_WAIT = 500 -- ms to wait for output after the program exits
local QUIT_WAIT = 1000 -- ms Neovim waits on quitting for SIGTERM to work
local GRACE = 3000

local live = {} -- [job] = true while it runs
local stopping = {} -- [job] = its SIGKILL timer, from a stop until it's due

local function report(err)
  vim.schedule(function()
    say("neovim-gpui", tostring(err), vim.log.levels.ERROR)
  end)
end

local function call(fn, ...)
  if fn then
    local res = { xpcall(fn, debug.traceback, ...) }
    if not res[1] then
      report(res[2])
      return
    end
    return unpack(res, 2)
  end
end

--- Text without its terminal escapes (colours, cursor moves, titles).
function M.strip_ansi(s)
  if not s:find("\27", 1, true) then
    return s
  end
  return (
    s:gsub("\27%[[0-?]*[ -/]*[@-~]", "")
      :gsub("\27%][^\7\27]*\7", "")
      :gsub("\27%][^\7\27]*\27\\", "")
      :gsub("\27[%(%)%*%+].", "")
      :gsub("\27.", "")
  )
end

-- A line as it looks in a terminal: a carriage return starts it again.
local function clean_line(line)
  line = line:gsub("\r+$", "")
  local cr = line:find("\r[^\r]*$")
  if cr then
    line = line:sub(cr + 1)
  end
  return M.strip_ansi(line)
end

---------------------------------------------------------------------------
-- Process trees
---------------------------------------------------------------------------

local is_linux = vim.fn.has("linux") == 1

-- Whether a pid exists (a zombie does). Cheap: no /proc read, no ps.
-- EPERM means it exists but isn't ours to signal.
local function exists(pid)
  local ok, _, name = uv.kill(pid, 0)
  return ok == 0 or name == "EPERM"
end

-- /proc/<pid>/stat's fields after the name (Linux): [1] is the state
-- (field 3 of the file), [3] the process group, [6] the terminal's
-- foreground group, [20] the start time. nil when it's gone.
local function stat(pid)
  local f = io.open("/proc/" .. pid .. "/stat", "r")
  if not f then
    return nil
  end
  local line = f:read("*l") or ""
  f:close()
  local rest = line:match("^.*%)%s+(.*)$")
  return rest and vim.split(rest, " ", { plain = true }) or nil
end

-- Who a pid is, so a number reused by a new process isn't mistaken for one
-- we found: its start time on Linux, its name elsewhere. nil when it's
-- gone (or a zombie).
local function lookup(pid)
  if is_linux then
    local fields = stat(pid)
    -- fields[1] is the state (field 3 of the file); the start time is 22.
    if not fields or fields[1] == "Z" or fields[1] == "X" then
      return nil
    end
    return fields[20]
  end
  local ok, p = pcall(api.nvim_get_proc, pid)
  return ok and type(p) == "table" and p.name or nil
end

-- `cache` holds ident's answers during one signal_tree ([pid] = id, or
-- false), so each pid is looked up once rather than once per round. Off
-- Linux each lookup runs ps, and a dozen of them made quitting take
-- seconds. It's a local of that call, so it can't outlive it.
local function ident(pid, cache)
  if not cache then
    return lookup(pid)
  end
  local id = cache[pid]
  if id == nil then
    id = lookup(pid) or false
    cache[pid] = id
  end
  return id or nil
end

local function children(pid)
  local ok, kids = pcall(api.nvim_get_proc_children, pid)
  return ok and kids or {}
end

local function kill(pid, sig)
  pcall(uv.kill, pid, sig)
end

--- A process's name: from /proc on Linux; elsewhere from nvim_get_proc,
--- which runs ps, unless `opts.ps` is false (then nil).
function M.name(pid, opts)
  if is_linux then
    local f = io.open("/proc/" .. pid .. "/comm", "r")
    if f then
      local name = f:read("*l")
      f:close()
      return name ~= "" and name or nil
    end
    return nil
  end
  if opts and opts.ps == false then
    return nil
  end
  local ok, p = pcall(api.nvim_get_proc, pid)
  return ok and type(p) == "table" and p.name or nil
end

local function base(path)
  return (vim.fs.basename(path:gsub("\\", "/")):gsub("%.[eE][xX][eE]$", ""))
end

--- The program a command line runs: its first word that isn't `env`, one
--- of env's flags or a `NAME=value`, without its folder or `.exe`, nor a
--- plugin's marker after it (toggleterm's `zsh;#toggleterm#1`). "env" when
--- that's all there is, nil for none.
function M.command_name(cmd)
  local env
  cmd = (cmd or ""):gsub(";#%w+#%d+%s*$", "")
  for word in cmd:gmatch("%S+") do
    if word:match("^[%a_][%w_]*=") or (env and word:match("^%-")) then
      -- `FOO=1` or one of env's flags: not the command.
    elseif base(word) == "env" and not env then
      env = true
    else
      return base(word)
    end
  end
  return env and "env" or nil
end

local SHELLS = {
  sh = true,
  bash = true,
  zsh = true,
  fish = true,
  dash = true,
  ksh = true,
  mksh = true,
  csh = true,
  tcsh = true,
  nu = true,
  xonsh = true,
  elvish = true,
  ion = true,
  pwsh = true,
  powershell = true,
  cmd = true,
}

-- The program a terminal's job runs, from its command line: `sh -c prog`
-- runs prog (and `:term env FOO=1 python3` python3, as its tab says).
local function terminal_program(argv)
  if argv[1] and SHELLS[base(argv[1])] and #argv >= 3 and argv[#argv - 1]:match("^[-/]") then
    return M.command_name(argv[#argv])
  end
  return M.command_name(table.concat(argv, " "))
end

-- The process group of `pid` and its terminal's foreground group, or nil
-- when they can't be found. On Linux from /proc; elsewhere (macOS, the
-- BSDs) from one ps call. Not on Windows, which has neither.
local function groups(pid)
  if is_linux then
    local fields = stat(pid)
    if fields then
      return tonumber(fields[3]), tonumber(fields[6])
    end
    return nil
  end
  if is_win then
    return nil
  end
  local ok, res = pcall(function()
    return vim.system({ "ps", "-o", "pgid=,tpgid=", "-p", tostring(pid) }, { text = true }):wait(500)
  end)
  if not ok or res.code ~= 0 then
    return nil
  end
  local pgrp, fg = (res.stdout or ""):match("^%s*(%-?%d+)%s+(%-?%d+)")
  return tonumber(pgrp), tonumber(fg)
end

-- What a shell at `pid` runs in the foreground, by name, or nil at its
-- prompt: the terminal's foreground process group, when it isn't the
-- shell's own, so background children (`cmd &`, a prompt's gitstatusd)
-- don't count. On Windows, which has no process groups, or when ps can't
-- say: any child that's alive. A shell started from it is looked into the
-- same way.
local function shell_foreground(pid, depth)
  depth = depth or 0
  local pgrp, fg = groups(pid)
  if pgrp or is_linux then
    -- On Linux no /proc entry means it's gone. Elsewhere, when ps can't
    -- say (it failed or timed out), fall through to the child check
    -- below, which errs towards asking.
    if not pgrp or not fg or fg <= 0 or fg == pgrp then
      return nil
    end
    local name = M.name(fg)
    -- A shell the job's shell started (toggleterm's `zsh -c 'zsh;…'`):
    -- what runs in it.
    if name and SHELLS[base(name)] and depth < 3 then
      return shell_foreground(fg, depth + 1)
    end
    return name or "the running program"
  end
  for _, c in ipairs(children(pid)) do
    if exists(c) then
      local name = M.name(c)
      if name and SHELLS[base(name)] and depth < 3 then
        return shell_foreground(c, depth + 1)
      end
      return name or "the running program"
    end
  end
  return nil
end

--- What closing terminal buffer `buf` would stop, by name ("python3"), or
--- nil when there's nothing: its job has exited, or it's a shell at its
--- prompt. A program other than a shell (`:term python3`) counts until it
--- exits. Cheap: /proc on Linux; elsewhere one ps call, and another to
--- name what's found.
function M.terminal_busy(buf)
  local chan = vim.bo[buf].channel
  if not chan or chan <= 0 or vim.fn.jobwait({ chan }, 0)[1] ~= -1 then
    return nil
  end
  local ok, info = pcall(api.nvim_get_chan_info, chan)
  local argv = ok and info.argv or {}
  local pid = vim.b[buf].terminal_job_pid
  local prog = terminal_program(argv)
  if prog and not SHELLS[prog] then
    return prog
  end
  return pid and shell_foreground(pid) or nil
end

-- Whether a pid is still running as the process we noted. The job's own
-- process can't be mistaken: its number isn't reused until we've seen it
-- exit. One that's gone is ruled out without asking who it is.
local function alive(job, pid, cache)
  if pid == job.pid then
    return not job.exited
  end
  local id = job.pids[pid]
  return id ~= nil and exists(pid) and ident(pid, cache) == id
end

-- Note the descendants of the running pids we know that we don't know yet,
-- freezing each as it's found so it can't start more. Returns how many
-- were new.
local function find_new(job, freeze, cache)
  local new = 0
  local function walk(pid)
    for _, c in ipairs(children(pid)) do
      if job.pids[c] == nil then
        if freeze then
          kill(c, "sigstop")
        end
        local id = exists(c) and ident(c, cache)
        if id then
          job.pids[c] = id
          new = new + 1
          walk(c)
        end
      end
    end
  end
  local known = vim.tbl_keys(job.pids)
  for _, pid in ipairs(known) do
    if alive(job, pid, cache) then
      walk(pid)
    end
  end
  return new
end

-- Send `sig` to the job's process, all its descendants, and its group.
local function signal_tree(job, sig)
  if not job.pid then
    return
  end
  job.pids[job.pid] = job.pids[job.pid] or "self"
  local freeze = not is_win and sig ~= "sigkill"
  if freeze and not job.exited then
    kill(job.pid, "sigstop")
  end
  local cache = {}
  -- Until no new ones turn up (a round or two: they're frozen).
  for _ = 1, 5 do
    if find_new(job, freeze, cache) == 0 then
      break
    end
  end
  local list = {}
  for pid in pairs(job.pids) do
    if alive(job, pid, cache) then
      list[#list + 1] = pid
    end
  end
  -- On Windows uv.kill terminates each process; there are no groups.
  for _, pid in ipairs(list) do
    kill(pid, sig)
  end
  if not is_win then
    -- What the tree can't show: children whose parent has exited (now
    -- under init) but are still in the group the job started.
    kill(-job.pid, sig)
    if freeze then
      for _, pid in ipairs(list) do
        kill(pid, "sigcont")
      end
      kill(-job.pid, "sigcont")
    end
  end
end

-- Whether anything of the job is still running.
local function tree_alive(job)
  if job.pid and not job.exited then
    return true
  end
  for pid in pairs(job.pids) do
    if alive(job, pid) then
      return true
    end
  end
  return false
end

---------------------------------------------------------------------------
-- Output
---------------------------------------------------------------------------

local Job = {}
Job.__index = Job

local finish, kick

-- A stopped job's SIGKILL is no longer needed: nothing of it is left.
local function unstop(job)
  local t = stopping[job]
  stopping[job] = nil
  if t and not t:is_closing() then
    t:stop()
    t:close()
  end
end

local function read_start(job)
  for _, s in ipairs({ "stdout", "stderr" }) do
    local pipe = job.pipes[s]
    if pipe and job.open[s] then
      pipe:read_start(job.readers[s])
    end
  end
end

local function read_stop(job)
  for _, s in ipairs({ "stdout", "stderr" }) do
    local pipe = job.pipes[s]
    if pipe and job.open[s] then
      pipe:read_stop()
    end
  end
end

local function close_pipe(job, s)
  local pipe = job.pipes[s]
  job.open[s] = false
  if pipe and not pipe:is_closing() then
    pipe:read_stop()
    pipe:close()
  end
end

-- Runs in libuv's callback (a fast event): only queue.
local function reader(job, s)
  return function(err, data)
    job.activity = true
    if data and not err then
      if job.stopped then
        return -- dropped unread
      end
      -- Appended at an explicit tail: drain clears entries from the head,
      -- and `#` on a table with nils in front can return any border.
      local tail = job.tail
      job.q[tail + 1] = s
      job.q[tail + 2] = data
      job.tail = tail + 2
      job.waiting = job.waiting + #data
      if job.waiting > HIGH and not job.paused then
        job.paused = true
        read_stop(job)
      end
    else
      close_pipe(job, s)
    end
    kick(job)
  end
end

-- Whole lines of one stream to on_line.
local function lines(job, s, text, last)
  local parts = job.partial[s]
  local from = 1
  while true do
    local nl = text:find("\n", from, true)
    if not nl then
      break
    end
    local line = text:sub(from, nl - 1)
    if #parts > 0 then
      parts[#parts + 1] = line
      line = table.concat(parts):sub(1, LINE_MAX)
      parts = {}
      job.partial[s] = parts
      job.partial_bytes[s] = 0
    end
    call(job.on_line, clean_line(line), s)
    if job.stopped then
      return
    end
    from = nl + 1
  end
  if from <= #text and job.partial_bytes[s] < LINE_MAX then
    local rest = text:sub(from)
    parts[#parts + 1] = rest
    job.partial_bytes[s] = job.partial_bytes[s] + #rest
  end
  if last and #parts > 0 then
    job.partial[s] = {}
    job.partial_bytes[s] = 0
    call(job.on_line, clean_line(table.concat(parts):sub(1, LINE_MAX)), s)
  end
end

-- Hand one run of one stream's output to the log and the plugin.
local function deliver(job, s, text)
  if job.log then
    -- Two pipes merged after the fact: when the other stream takes over
    -- in the middle of a line, it starts a line of its own.
    local logged = text
    if job.log_stream and job.log_stream ~= s and not job.log_bol then
      logged = "\n" .. text
    end
    job.log:append(logged)
    job.log_stream, job.log_bol = s, text:sub(-1) == "\n"
  end
  call(job.on_output, text, s)
  if job.on_line and not job.stopped then
    lines(job, s, text, false)
  end
end

-- Where to cut a chunk to fit `room` bytes: after its last newline that
-- fits, or failing that not inside a UTF-8 character or a CSI escape, so
-- each piece is text a consumer can use on its own (the GUI drops a log
-- append that isn't valid UTF-8). 0: nothing fits.
local function cut_at(data, room)
  for at = room, math.max(1, room - 4096), -1 do
    if data:byte(at) == 10 then
      return at
    end
  end
  local cut = room
  -- Not before a continuation byte (0x80-0xBF): back to the lead byte.
  while cut > 0 and cut > room - 4 do
    local b = data:byte(cut + 1)
    if not b or b < 0x80 or b > 0xBF then
      break
    end
    cut = cut - 1
  end
  -- Not inside an escape: one that starts near the end and isn't complete
  -- by the cut waits for the next piece.
  local from = math.max(1, cut - 64)
  local esc
  local at = data:find("\27", from, true)
  while at and at <= cut do
    esc = at
    at = data:find("\27", at + 1, true)
  end
  if esc then
    local _, e = data:find("^\27%[[0-?]*[ -/]*[@-~]", esc)
    if data:byte(esc + 1) == 91 and (not e or e > cut) or esc == cut then
      cut = esc - 1
    end
  end
  return cut
end

-- One turn's share of what's waiting: pieces of at most PIECE bytes, one
-- after another until SLICE has passed or TURN bytes have gone, so each
-- turn is short however slow the plugin's callbacks are per byte. The
-- rest waits for the next turn.
local function drain(job)
  job.armed = false
  if job.done then
    return
  end
  local start, sent = uv.hrtime(), 0
  while job.head < job.tail and not job.stopped do
    -- Read again each time: a callback that waits (vim.wait) lets a turn
    -- run inside it, which may have drained some.
    local q, i = job.q, job.head
    -- The next piece: whole chunks of one stream, and the front of a chunk
    -- that would take it past PIECE (its rest stays at the head).
    local s = q[i]
    local parts, size = {}, 0
    while i < job.tail and q[i] == s and size < PIECE do
      local data = q[i + 1]
      local room = PIECE - size
      if #data > room then
        local cut = cut_at(data, room)
        if cut == 0 and size > 0 then
          break -- this piece ends before the chunk
        end
        cut = math.max(cut, 1)
        parts[#parts + 1] = data:sub(1, cut)
        q[i + 1] = data:sub(cut + 1)
        size = size + cut
        break
      else
        parts[#parts + 1] = data
        size = size + #data
        q[i], q[i + 1] = nil, nil
        i = i + 2
      end
    end
    job.head = i
    job.waiting = job.waiting - size
    sent = sent + size
    deliver(job, s, #parts == 1 and parts[1] or table.concat(parts))
    if sent >= TURN or uv.hrtime() - start >= SLICE then
      break
    end
  end
  if not job.stopped and job.head > job.tail then
    job.q, job.head, job.tail = {}, 1, 0
  end
  if job.paused and job.waiting < LOW then
    job.paused = false
    read_start(job)
  end
  if job.head <= job.tail then
    kick(job)
  elseif job.exited and not job.open.stdout and not job.open.stderr then
    finish(job)
  end
end

-- Hand what's waiting over on a later turn, after whatever the GUI sent.
kick = function(job)
  if job.armed or job.done then
    return
  end
  job.armed = true
  job.timer:start(0, 0, function()
    vim.schedule(function()
      drain(job)
    end)
  end)
end

finish = function(job)
  if job.done then
    return
  end
  job.done = true
  live[job] = nil
  for _, t in ipairs({ job.timer, job.eof_timer, job.timeout_timer }) do
    if t and not t:is_closing() then
      t:stop()
      t:close()
    end
  end
  close_pipe(job, "stdout")
  close_pipe(job, "stderr")
  if job.stdin and not job.stdin:is_closing() then
    job.stdin:close()
  end
  if not job.stopped and job.on_line then
    lines(job, "stdout", "", true)
    lines(job, "stderr", "", true)
  end
  if job.log then
    job.log:flush()
  end
  local res = {
    code = job.code,
    signal = job.signal,
    stopped = job.stopped or nil,
    timed_out = job.timed_out or nil,
    error = job.error,
  }
  job.result = res
  -- on_exit may say how it went, for a program that exits 0 when it failed
  -- (or the other way): a status, or { status = ..., text = ... }.
  local verdict = call(job.on_exit, res)
  if job.task then
    local status, text = verdict, job.error
    if type(verdict) == "table" then
      status, text = verdict.status, verdict.text or text
    end
    if not (status == "success" or status == "failed" or status == "cancel") then
      status = job.stopped and "cancel" or (res.code == 0 and "success" or "failed")
    end
    job.task:done(status, text)
  end
  -- A SIGKILL to come (after `grace`) keeps its own timer, unless nothing
  -- is left for it: then the job stops counting as stopping, so quitting
  -- doesn't wait out a grace it has no use for.
  if stopping[job] and not tree_alive(job) then
    unstop(job)
  end
end

-- The program exited (a fast event). Its output may still be in the pipes,
-- and a child of it may hold them open: wait for them to close while
-- they're being read, then give up on them.
local function on_exit(job, code, signal)
  job.exited = true
  job.code = code
  job.signal = signal
  if job.handle and not job.handle:is_closing() then
    job.handle:close()
  end
  job.eof_timer = uv.new_timer()
  job.eof_timer:start(EOF_WAIT, EOF_WAIT, function()
    if (job.activity or job.paused) and not job.stopped then
      job.activity = false
      return
    end
    job.eof_timer:stop()
    close_pipe(job, "stdout")
    close_pipe(job, "stderr")
    kick(job)
  end)
  kick(job)
end

---------------------------------------------------------------------------
-- The API
---------------------------------------------------------------------------

local function env_list(env, clear)
  if not env and not clear then
    return nil
  end
  env = env or {}
  local merged = clear and {} or vim.fn.environ()
  for k, v in pairs(env) do
    merged[k] = v ~= false and tostring(v) or nil
  end
  local out = {}
  for k, v in pairs(merged) do
    out[#out + 1] = k .. "=" .. v
  end
  return out
end

--- Run `cmd` (a list: { "cargo", "test" }) without blocking. See
--- docs/api/processes.md.
function M.run(cmd, opts)
  opts = opts or {}
  if type(cmd) == "string" then
    local line = cmd
    cmd = { vim.o.shell ~= "" and vim.o.shell or "sh" }
    vim.list_extend(cmd, vim.split(vim.o.shellcmdflag ~= "" and vim.o.shellcmdflag or "-c", " ", { trimempty = true }))
    cmd[#cmd + 1] = line
  end
  assert(type(cmd) == "table" and type(cmd[1]) == "string", "gui.run takes a command as a list of strings")
  local job = setmetatable({
    cmd = cmd,
    log = opts.log,
    on_output = opts.on_output,
    on_line = opts.on_line,
    on_exit = opts.on_exit,
    grace = opts.grace == nil and GRACE or opts.grace,
    q = {}, -- stream, data, stream, data, ... from head to tail
    head = 1,
    tail = 0,
    waiting = 0,
    open = { stdout = true, stderr = true },
    partial = { stdout = {}, stderr = {} },
    partial_bytes = { stdout = 0, stderr = 0 },
    pids = {},
    readers = {},
    pipes = {},
  }, Job)
  if job.log and job.log.cwd == nil and opts.cwd then
    job.log.cwd = opts.cwd
  end
  job.timer = uv.new_timer()
  job.pipes.stdout = uv.new_pipe(false)
  job.pipes.stderr = uv.new_pipe(false)
  if opts.stdin then
    job.stdin = uv.new_pipe(false)
  end
  local args = {}
  for i = 2, #cmd do
    args[#args + 1] = tostring(cmd[i])
  end
  local file = cmd[1]
  if is_win then
    file = vim.fn.exepath(file) ~= "" and vim.fn.exepath(file) or file
  end
  local handle, pid = uv.spawn(file, {
    args = args,
    stdio = { job.stdin, job.pipes.stdout, job.pipes.stderr },
    cwd = opts.cwd,
    env = env_list(opts.env, opts.clear_env),
    -- Its own process group (and session), so a terminal's Ctrl+C doesn't
    -- reach it and stopping it can signal the group.
    detached = not is_win,
    hide = true,
  }, function(code, signal)
    on_exit(job, code, signal)
  end)
  if not handle then
    job.error = ("Couldn't start %s: %s"):format(cmd[1], tostring(pid))
    job.code = -1
    job.exited = true
    job.open = { stdout = false, stderr = false }
    for _, p in pairs(job.pipes) do
      p:close()
    end
    if job.stdin then
      job.stdin:close()
      job.stdin = nil
    end
    if job.log then
      job.log:append("\27[31m" .. job.error .. "\27[0m\n")
    end
    vim.schedule(function()
      finish(job)
    end)
    return job
  end
  job.handle, job.pid = handle, pid
  job.pids[pid] = "self"
  live[job] = true
  job.readers.stdout = reader(job, "stdout")
  job.readers.stderr = reader(job, "stderr")
  read_start(job)
  if type(opts.stdin) == "string" then
    job.stdin:write(opts.stdin)
    job.stdin:shutdown()
  end
  if opts.task then
    local t = type(opts.task) == "table" and opts.task or {}
    local handle_ = require("neovim_gpui.progress").task({
      title = t.title or table.concat(cmd, " "),
      text = t.text,
      source = t.source,
      percent = t.percent,
      notify = t.notify,
      on_cancel = function()
        job:stop()
      end,
    })
    if handle_.id then
      job.task = handle_
    end
  end
  if opts.timeout and opts.timeout > 0 then
    job.timeout_timer = uv.new_timer()
    job.timeout_timer:start(opts.timeout, 0, vim.schedule_wrap(function()
      if not job.done and not job.stopped then
        job.timed_out = true
        job:stop()
      end
    end))
  end
  return job
end

--- Stop it: SIGTERM to the whole process tree, SIGKILL after `grace` ms
--- for whatever is left. Output still waiting is dropped. Returns false if
--- it had finished (or was stopped) already.
function Job:stop()
  if self.done or self.stopped then
    return false
  end
  self.stopped = true
  self.q, self.head, self.tail, self.waiting = {}, 1, 0, 0
  if self.paused then
    -- Keep reading (and dropping), so nothing blocks writing while it
    -- cleans up.
    self.paused = false
    read_start(self)
  end
  signal_tree(self, "sigterm")
  if self.grace and self.grace > 0 then
    local t = uv.new_timer()
    stopping[self] = t
    t:start(self.grace, 0, function()
      vim.schedule(function()
        if stopping[self] == t then
          unstop(self)
          if tree_alive(self) then
            signal_tree(self, "sigkill")
          end
        end
      end)
    end)
  end
  -- Finishing waits for it to exit, and its pipes to close.
  if self.exited then
    kick(self)
  end
  return true
end

--- Whether it's still running (stopping counts: it hasn't exited yet).
function Job:is_running()
  return not self.done
end

--- Write to its stdin (started with stdin = true); nil closes it.
function Job:write(data)
  if not self.stdin or self.stdin:is_closing() then
    return false
  end
  if data == nil then
    self.stdin:shutdown()
  else
    self.stdin:write(data)
  end
  return true
end

--- Block until it's done or `ms` have passed (for tests and scripts; a
--- plugin should use on_exit). Returns the result, or nil on a timeout.
function Job:wait(ms)
  vim.wait(ms or 10000, function()
    return self.done
  end, 10)
  return self.result
end

--- Neovim is quitting: stop everything, wait a little for SIGTERM to work,
--- then SIGKILL what's left. From VimLeavePre, so before Neovim exits.
function M._on_leave()
  local jobs = vim.tbl_keys(live)
  for job in pairs(stopping) do
    if not live[job] then
      jobs[#jobs + 1] = job
    end
  end
  if #jobs == 0 then
    return
  end
  local wait = 0
  for _, job in ipairs(jobs) do
    local grace = job.grace
    -- Its SIGKILL timer wouldn't fire once Neovim has exited: it's sent
    -- below instead.
    job.grace = false
    unstop(job)
    job:stop()
    -- A job with nothing left running needs no time to stop.
    if grace and grace > 0 and tree_alive(job) then
      wait = math.max(wait, math.min(grace, QUIT_WAIT))
    end
  end
  vim.wait(wait, function()
    for _, job in ipairs(jobs) do
      if tree_alive(job) then
        return false
      end
    end
    return true
  end, 20)
  for _, job in ipairs(jobs) do
    if tree_alive(job) then
      signal_tree(job, "sigkill")
    end
  end
end

--- Jobs still running (for tests).
function M._live()
  return vim.tbl_keys(live)
end

function M._setup()
  api.nvim_create_autocmd("VimLeavePre", {
    group = api.nvim_create_augroup("neovim_gpui_process", { clear = true }),
    callback = M._on_leave,
  })
end

return M
