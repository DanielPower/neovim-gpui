-- gui.run and the log model's byte budget, with real processes.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/process_spec.lua
-- Unix only: it uses sh, perl and ps.

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local t = require("neovim_gpui.testing").start()
local gui = require("neovim_gpui")
local process = require("neovim_gpui.process")
local progress = require("neovim_gpui.progress")

if vim.fn.has("win32") == 1 then
  print("ok")
  vim.cmd("qa!")
end

local failures = 0
local function fail(name, err)
  failures = failures + 1
  io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
end

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
end

-- Whether a pid runs (a zombie doesn't: the container's init may not reap).
local function running(pid)
  local stat = vim.fn.system({ "ps", "-o", "stat=", "-p", tostring(pid) })
  return vim.v.shell_error == 0 and not stat:find("Z")
end

-- A shell command running `script` in a session (and process group) of its
-- own, as a container or `aoc run` would. macOS has no setsid(1).
local function detached(script)
  local file = vim.fn.tempname()
  vim.fn.writefile(vim.split(script, "\n"), file)
  return "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' sh " .. file
end

-- Every job a test starts, so it can be checked once the test ends.
local started = {}
local run = gui.run
gui.run = function(...)
  local job = run(...)
  started[#started + 1] = job
  return job
end

-- What of a job is still running: its own process and the descendants
-- found when it was stopped.
local function remains(job)
  local pids = {}
  if job.pid and running(job.pid) then
    pids[#pids + 1] = job.pid
  end
  for pid in pairs(job.pids or {}) do
    if pid ~= job.pid and running(pid) then
      pids[#pids + 1] = pid
    end
  end
  return pids
end

-- Each test ends with its jobs finished and their processes gone, then
-- _on_leave stops whatever is left (with nothing running, it just drops
-- any SIGKILL timer still to come). A test that leaves anything running
-- fails here, and what it left is stopped.
local function test(name, fn)
  started = {}
  local ok, err = xpcall(fn, debug.traceback)
  if not ok then
    fail(name, err)
  end
  vim.wait(2000, function()
    return vim.iter(started):all(function(job)
      return job.done and #remains(job) == 0
    end)
  end, 10)
  local left = {}
  for _, job in ipairs(started) do
    if not job.done or #remains(job) > 0 then
      left[#left + 1] = { cmd = job.cmd, done = job.done == true, pids = remains(job) }
    end
  end
  process._on_leave()
  if ok and #left > 0 then
    fail(name, "left jobs running: " .. vim.inspect(left))
  end
end

local function read_pid(file)
  vim.wait(3000, function()
    return vim.fn.filereadable(file) == 1 and #vim.fn.readfile(file) > 0
  end)
  return tonumber(vim.fn.readfile(file)[1])
end

test("lines come per stream, whole, without colours, as a terminal shows them", function()
  local lines = {}
  local log = gui.log_model()
  local job = gui.run({
    "sh",
    "-c",
    [[printf 'a\033[31mb\033[0m\nhal'; printf 'ERR\n' >&2; sleep 0.05; printf 'f\nx\rprog 50%%\rprog 100%%\r\nlast']],
  }, {
    log = log,
    on_line = function(line, stream)
      lines[#lines + 1] = stream .. ":" .. line
    end,
  })
  local res = job:wait(3000)
  eq(res, { code = 0, signal = 0 }, "the result")
  eq(
    vim.tbl_filter(function(l)
      return l:match("^stdout")
    end, lines),
    { "stdout:ab", "stdout:half", "stdout:prog 100%", "stdout:last" }
  )
  check(vim.tbl_contains(lines, "stderr:ERR"), "stderr apart", lines)
  t:flush()
  -- The log has it all, both streams, colours and all.
  eq(t.logs[log.id]:find("\27[31m", 1, true) ~= nil, true, "colours kept in the log")
  check(t.logs[log.id]:find("ERR", 1, true), "stderr in the log")
end)

test("a command that can't start ends with an error", function()
  local got
  local log = gui.log_model()
  local job = gui.run({ "no-such-command-xyz" }, {
    log = log,
    on_exit = function(res)
      got = res
    end,
  })
  check(job.error, "job.error is set at once")
  vim.wait(1000, function()
    return got
  end)
  check(got and got.code == -1 and got.error:find("no%-such%-command%-xyz"), "on_exit has the error", got)
  t:flush()
  check(t.logs[log.id]:find("Couldn't start", 1, true), "and the log says so")
end)

test("a flood is read in batches, keeps the loop free, and sends a bounded log", function()
  local count, bytes = 0, 0
  local started = vim.uv.now()
  local log = gui.log_model()
  local shows, show = 0, log.flush
  function log:flush()
    shows = shows + 1
    return show(self)
  end
  local job = gui.run({ "sh", "-c", "head -c 30000000 /dev/zero | tr '\\0' 'x' | fold -w 100" }, {
    log = log,
    on_line = function(line)
      count = count + 1
      bytes = bytes + #line + 1
    end,
  })
  -- How long each callback the flood puts on the main loop runs, entry to
  -- exit (draining output, the log's ticks), and how many bytes of lines
  -- it handed over: a busy loop or a blocking wait in one freezes the UI,
  -- but the machine stalling the process between them (macOS CI does, for
  -- 100 ms and more) isn't ours. Each turn stops handing output over after
  -- 8 ms, so one that took 250 ms either did too much (many bytes) or was
  -- stalled itself (few): the numbers say which.
  local slow = { ms = 0 }
  local most, calls, schedule = 0, 0, vim.schedule
  vim.schedule = function(fn)
    return schedule(function()
      local t0, b0 = vim.uv.hrtime(), bytes
      fn()
      local ms, b = (vim.uv.hrtime() - t0) / 1e6, bytes - b0
      calls = calls + 1
      most = math.max(most, b)
      if ms > slow.ms then
        slow = { ms = ms, bytes = b }
      end
    end)
  end
  local res = job:wait(60000)
  vim.schedule = schedule
  local elapsed = vim.uv.now() - started
  eq(res and res.code, 0)
  eq(count, 300000, "every line")
  local cbs = { slowest = slow, most_bytes = most, callbacks = calls }
  check(slow.ms < 250, "the loop stayed free", cbs)
  -- A turn stops once it has handed over 256 KB, so at most one 16 KB
  -- piece past that, and the line it ends in.
  check(most <= (256 + 16) * 1024 + 101, "each turn hands over a bounded share", cbs)
  t:flush()
  -- Its budget (1 MB), then at most the last 64 KB (and a "… not shown …"
  -- line) each time it shows what it held: once a second for as long as
  -- the flood lasts, and at each pause, so at most once a tick (200 ms)
  -- and once at the end.
  local sent = #t.logs[log.id]
  local info = { sent = sent, shows = shows, elapsed = elapsed }
  check(shows > 0 and shows <= elapsed / 200 + 2, "it shows what it held at most once a tick", info)
  check(sent <= 1024 * 1024 + shows * (64 * 1024 + 64), "the log sent about its budget", info)
  local lines = t:log(log)
  local marker = vim.iter(lines):find(function(l)
    return l:find("not shown", 1, true) ~= nil
  end)
  check(marker and marker:find("MB not shown"), "it says how much it skipped", marker)
  eq(lines[#lines], string.rep("x", 100), "and ends with the end")
end)

test("the queue keeps every chunk, in order, through pause and resume", function()
  -- Chunks fed to the job's readers by hand, as libuv would hand them over,
  -- in bursts past the pause mark (1 MB), each after the last has drained
  -- below the mark where reading starts again (256 KB). Each burst lands
  -- behind a queue whose front has been read and cleared: where a length
  -- (#) can't be trusted for the end.
  local got = { stdout = {}, stderr = {} }
  local job = gui.run({ "cat" }, {
    stdin = true,
    on_output = function(data, stream)
      got[stream][#got[stream] + 1] = data
    end,
  })
  local sent = { stdout = {}, stderr = {} }
  local total, n = 0, 0
  for _ = 1, 6 do
    while not job.paused do
      n = n + 1
      local stream = n % 7 == 0 and "stderr" or "stdout"
      local data = ("%07d:"):format(n) .. string.rep(string.char(97 + n % 26), 30000) .. "\n"
      sent[stream][#sent[stream] + 1] = data
      total = total + #data
      job.readers[stream](nil, data)
    end
    -- Drained until reading starts again (below 256 KB), so the next burst
    -- lands behind a queue that's mostly gone.
    vim.wait(2000, function()
      return not job.paused
    end, 1)
    check(not job.paused, "reading started again", job.out:waiting())
  end
  check(job:wait(1) == nil, "still running")
  vim.wait(5000, function()
    return not job.paused and job.out:waiting() == 0
  end, 10)
  eq(job.out:waiting(), 0, "nothing left waiting")
  job:write(nil)
  local res = job:wait(5000)
  eq(res and res.code, 0, "it finished")
  local bytes = #table.concat(got.stdout) + #table.concat(got.stderr)
  eq(bytes, total, "every byte")
  eq(table.concat(got.stdout) == table.concat(sent.stdout), true, "stdout whole and in order")
  eq(table.concat(got.stderr) == table.concat(sent.stderr), true, "stderr whole and in order")
end)

test("a slow on_output gets small pieces, and the loop a turn every 8 ms", function()
  -- Each call spins 5 ms: a turn makes a second call (5 ms in, under the
  -- 8 ms slice) and no third (a stall can make it stop after one). Chunks bigger than a piece (16 KB) are cut.
  local got, sizes = {}, {}
  local per_turn, most = 0, 0
  local job = gui.run({ "cat" }, {
    stdin = true,
    on_output = function(data)
      got[#got + 1] = data
      sizes[#sizes + 1] = #data
      per_turn = per_turn + 1
      local t0 = vim.uv.hrtime()
      while vim.uv.hrtime() - t0 < 5e6 do
      end
    end,
  })
  local schedule = vim.schedule
  vim.schedule = function(fn)
    return schedule(function()
      per_turn = 0
      fn()
      most = math.max(most, per_turn)
    end)
  end
  local sent = {}
  for n = 1, 8 do
    local data = ("%03d:"):format(n) .. string.rep(string.char(97 + n), 50000) .. "\n"
    sent[#sent + 1] = data
    job.readers.stdout(nil, data)
  end
  vim.wait(5000, function()
    return job.out:waiting() == 0
  end, 10)
  vim.schedule = schedule
  job:write(nil)
  eq(job:wait(5000).code, 0, "it finished")
  eq(table.concat(got) == table.concat(sent), true, "whole and in order")
  check(math.max(unpack(sizes)) <= 16 * 1024, "pieces of 16 KB at most", sizes)
  check(most > 0 and most <= 2, "two pieces a turn at most", most)
end)

-- Whether `s` is whole UTF-8 characters (the GUI drops a log append that
-- isn't, or did before it read them lossily).
local function utf8_ok(s)
  local i, n = 1, #s
  while i <= n do
    local b = s:byte(i)
    local len = b < 0x80 and 1 or b >= 0xF0 and 4 or b >= 0xE0 and 3 or b >= 0xC2 and 2 or 0
    if len == 0 or i + len - 1 > n then
      return false
    end
    for k = i + 1, i + len - 1 do
      local c = s:byte(k)
      if c < 0x80 or c > 0xBF then
        return false
      end
    end
    i = i + len
  end
  return true
end

test("a piece never ends inside a character or an escape", function()
  local log = gui.log_model()
  local pieces, appends = {}, {}
  local watched = log.id
  local take = t._take
  t._take = function(self, op)
    if op.op == "model" and op.id == watched then
      for _, c in ipairs(op.changes or {}) do
        if c.k == "log" then
          appends[#appends + 1] = c.text
        end
      end
    end
    return take(self, op)
  end
  local job = gui.run({ "cat" }, {
    stdin = true,
    log = log,
    on_output = function(data)
      pieces[#pieces + 1] = data
    end,
  })
  -- One chunk, no newline near the cuts: "é" across the first 16 KB
  -- boundary, a colour escape across the second.
  local data = string.rep("x", 16383) .. "é" .. string.rep("y", 16381) .. "\27[31m" .. string.rep("z", 20000) .. "\n"
  eq(data:sub(16384, 16385), "é", "the character straddles 16 KB")
  eq(data:sub(32767, 32768), "\27[", "the escape straddles 32 KB")
  job.readers.stdout(nil, data)
  vim.wait(2000, function()
    return job.out:waiting() == 0
  end, 10)
  job:write(nil)
  eq(job:wait(5000).code, 0, "it finished")
  t:flush()
  check(#pieces >= 3, "cut into pieces", #pieces)
  eq(table.concat(pieces) == data, true, "whole and in order")
  for i, p in ipairs(pieces) do
    check(utf8_ok(p), "piece " .. i .. " is whole characters", #p)
    check(not p:find("\27%[?[0-?]*[ -/]*$"), "piece " .. i .. " doesn't end in an escape", p:sub(-8))
  end
  for i, a in ipairs(appends) do
    check(utf8_ok(a), "log append " .. i .. " is whole characters", #a)
  end
  eq(t.logs[log.id] == data, true, "the log has it all")

  -- Cut by the pipe instead: the log holds a split character back.
  local log2 = gui.log_model()
  appends, watched = {}, log2.id
  log2:append("ab\195")
  t:flush()
  log2:append("\169c\n")
  t:flush()
  t._take = nil
  eq(t.logs[log2.id], "abéc\n", "the log has it whole")
  eq(appends, { "ab", "éc\n" }, "and sent whole characters")
end)

test("a 20 MB flood arrives whole", function()
  local bytes = 0
  local res = gui.run({ "sh", "-c", "yes 'a line of output, again and again' | head -c 20000000" }, {
    on_output = function(data)
      bytes = bytes + #data
    end,
  }):wait(30000)
  eq(res and res.code, 0, "it finished")
  eq(bytes, 20000000, "every byte")
end)

test("stopping kills the whole tree, across groups and sessions", function()
  local pidfile = vim.fn.tempname()
  local job = gui.run({
    "sh",
    "-c",
    detached("echo $$ > " .. pidfile .. "; while :; do sleep 0.05; done") .. " & sleep 1000",
  })
  local pid = read_pid(pidfile)
  check(pid and running(pid), "the setsid child runs")
  check(job:stop(), "stop says it stopped")
  check(not job:stop(), "and only once")
  local res = job:wait(3000)
  check(res and res.stopped, "stopped", res)
  vim.wait(1000, function()
    return not running(pid)
  end)
  check(not running(pid), "the child in its own session is gone")
end)

test("what ignores SIGTERM gets SIGKILL after the grace period", function()
  local pidfile = vim.fn.tempname()
  local job = gui.run({
    "sh",
    "-c",
    detached("trap '' TERM; echo $$ > " .. pidfile .. "; while :; do sleep 0.05; done")
      .. " & trap '' TERM; while :; do sleep 0.05; done",
  }, { grace = 300 })
  local pid = read_pid(pidfile)
  job:stop()
  local res = job:wait(3000)
  eq(res and res.signal, 9, "SIGKILL")
  vim.wait(1000, function()
    return not running(pid)
  end)
  check(not running(pid), "the stubborn grandchild too")
end)

test("stopping a flood is quick and drops what's waiting", function()
  local n = 0
  local log = gui.log_model()
  local job = gui.run({ "yes", "flood flood flood flood flood flood flood flood flood" }, {
    log = log,
    on_line = function()
      n = n + 1
    end,
  })
  vim.wait(300)
  local at
  vim.defer_fn(function()
    at = vim.uv.hrtime()
    job:stop()
  end, 0)
  local count_at_stop
  vim.wait(100, function()
    return at ~= nil
  end)
  count_at_stop = n
  local res = job:wait(5000)
  check(res and res.stopped, "stopped")
  check((vim.uv.hrtime() - at) / 1e6 < 1000, "quickly")
  eq(n, count_at_stop, "no lines after stop")
end)

test("stdin, a timeout, write", function()
  local out = {}
  gui.run({ "cat" }, {
    stdin = "hello\nworld",
    on_line = function(l)
      out[#out + 1] = l
    end,
  }):wait(2000)
  eq(out, { "hello", "world" })
  local res = gui.run({ "sleep", "10" }, { timeout = 200 }):wait(3000)
  check(res and res.timed_out and res.stopped, "timed out", res)
  out = {}
  local job = gui.run({ "cat" }, {
    stdin = true,
    on_line = function(l)
      out[#out + 1] = l
    end,
  })
  job:write("one\n")
  job:write("two")
  job:write(nil)
  eq(job:wait(2000).code, 0)
  eq(out, { "one", "two" })
end)

test("a progress item that cancels it, and ends with how it went", function()
  local job = gui.run({ "sleep", "10" }, { task = { title = "Sleeping" } })
  vim.wait(50)
  local list = t:progress("Sleeping")
  eq(#list, 1)
  eq(list[1].status, "running")
  check(list[1].cancellable, "it can be cancelled")
  t:cancel("Sleeping")
  local res = job:wait(3000)
  check(res and res.stopped, "the cancel stopped it")
  vim.wait(50)
  eq(#progress.running(), 0, "the item went")
  eq(t:progress("Sleeping")[1].status, "cancel", "the harness keeps how it ended")
  -- By the exit code.
  gui.run({ "false" }, { task = { title = "Failing", notify = false } }):wait(3000)
  gui.run({ "true" }, { task = { title = "Passing" } }):wait(3000)
  vim.wait(50)
  eq(t:progress("Failing")[1].status, "failed")
  eq(t:progress("Passing")[1].status, "success")
  -- Killed by a signal: libuv says code 0, but it failed (#361).
  local res = gui.run({ "sh", "-c", "kill -SEGV $$" }, { task = { title = "Crashing", notify = false } }):wait(3000)
  eq({ res.code, res.signal }, { 0, 11 }, "code 0 and the signal")
  vim.wait(50)
  eq(t:progress("Crashing")[1].status, "failed")
  -- Or by on_exit, for a program that exits 0 when it failed.
  gui.run({ "sh", "-c", "echo 'wrong answer'" }, {
    task = { title = "Wrong", notify = false },
    on_exit = function()
      return { status = "failed", text = "wrong answer" }
    end,
  }):wait(3000)
  gui.run({ "false" }, {
    task = { title = "Fine" },
    on_exit = function()
      return "success"
    end,
  }):wait(3000)
  vim.wait(50)
  eq(t:progress("Wrong")[1].status, "failed")
  eq(t:progress("Wrong")[1].text, "wrong answer")
  eq(t:progress("Fine")[1].status, "success")
end)

test("in the log, a stream taking over mid-line starts a line", function()
  local log = gui.log_model()
  gui.run({ "sh", "-c", "printf 'step 18446'; sleep 0.1; echo 'timed out' >&2; sleep 0.1; echo ' more'" }, { log = log })
    :wait(3000)
  t:flush()
  eq(t:log(log), { "step 18446", "timed out", " more" })
end)

test("quitting stops everything, and SIGKILLs it before Neovim exits", function()
  -- Only its own job: another's grace would set how long quitting waits.
  eq(#process._live(), 0, "nothing running from earlier tests")
  local pidfile = vim.fn.tempname()
  local job = gui.run({
    "sh",
    "-c",
    detached("trap '' TERM; echo $$ > " .. pidfile .. "; while :; do sleep 0.05; done")
      .. " & trap '' TERM; while :; do sleep 0.05; done",
  }, { grace = 300 })
  local pid = read_pid(pidfile)
  local root = job.pid
  local t0 = vim.uv.hrtime()
  process._on_leave()
  local took = (vim.uv.hrtime() - t0) / 1e6
  check(took < 1500, "it didn't wait long", took)
  vim.wait(500, function()
    return not running(pid) and not running(root)
  end)
  check(not running(root), "the job is gone")
  check(not running(pid), "and its stubborn grandchild")
  check(job:wait(1000), "and it finished")
end)

test("a stopped job that's gone doesn't make quitting wait for another's grace", function()
  -- Stopped and gone: its 3 s SIGKILL timer has nothing left to kill.
  local gone = gui.run({ "sleep", "1000" })
  gone:stop()
  check(gone:wait(3000), "the stopped job finished")
  eq(remains(gone), {}, "nothing of it left")
  -- Ignores SIGTERM, with a grace shorter than QUIT_WAIT (1000 ms).
  local ready = false
  local stubborn = gui.run({ "sh", "-c", "trap '' TERM; echo ready; while :; do sleep 0.05; done" }, {
    grace = 300,
    on_line = function()
      ready = true
    end,
  })
  check(vim.wait(3000, function()
    return ready
  end, 10), "the stubborn job started")
  local t0 = vim.uv.hrtime()
  process._on_leave()
  local took = (vim.uv.hrtime() - t0) / 1e6
  -- Its own grace (300 ms), not QUIT_WAIT's 1000.
  check(took < 750, "quitting waited the stubborn job's grace, not QUIT_WAIT", took)
  check(stubborn:wait(1000), "the stubborn job finished")
  eq(stubborn.result.signal, 9, "SIGKILL")
end)

test("a log's budget: a burst within it is sent whole, a new burst after a pause gets it again", function()
  local log = gui.log_model({ max_bytes = 100 })
  log:append(string.rep("a", 40) .. "\n")
  log:append(string.rep("b", 40) .. "\n")
  -- Over: the whole lines that fit go, the rest is held.
  log:append(string.rep("c", 9) .. "\n" .. string.rep("d", 40) .. "\n")
  t:flush()
  eq(t:log(log), { string.rep("a", 40), string.rep("b", 40), string.rep("c", 9) })
  log:append(string.rep("e", 40) .. "\n")
  -- It shows what it held when the output pauses.
  vim.wait(600, function()
    t:flush()
    return #t:log(log) > 3
  end)
  eq(t:log(log), { string.rep("a", 40), string.rep("b", 40), string.rep("c", 9), string.rep("d", 40), string.rep("e", 40) },
    "a small tail: nothing skipped")
  -- Quiet for a second: the budget starts again.
  vim.wait(1300)
  log:append(string.rep("f", 90) .. "\n")
  t:flush()
  eq(t:log(log)[6], string.rep("f", 90), "sent at once")
  log:clear()
  log:append("g\n")
  t:flush()
  eq(t:log(log), { "g" }, "clear starts again")
  -- 0: no budget.
  local all = gui.log_model({ max_bytes = 0 })
  all:append(string.rep("x", 3 * 1024 * 1024))
  t:flush()
  eq(#t.logs[all.id], 3 * 1024 * 1024)
end)

test("many appends in one turn go as one change", function()
  local log = gui.log_model({ max_bytes = 0 })
  t:flush()
  local before = #t.batches
  for i = 1, 20000 do
    log:append(i .. "\n")
  end
  t:flush()
  local changes = 0
  for b = before + 1, #t.batches do
    for _, op in ipairs(t.batches[b]) do
      if op.op == "model" and op.id == log.id then
        changes = changes + #op.changes
      end
    end
  end
  eq(changes, 1)
  local lines = t:log(log)
  eq(#lines, 20000)
  eq(lines[20000], "20000")
end)

eq(#process._live(), 0, "nothing left running")

if failures > 0 then
  vim.cmd("cquit 1")
end
print("ok")
vim.cmd("qa!")
