-- A job's process tree, walked over made-up processes: what signal_tree
-- signals, and what tree_alive says, with M.sys stubbed.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/proctree_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local T = require("neovim_gpui.proctree")
local real = T.sys

local failures = 0
local function test(name, fn)
  local saved = vim.deepcopy(real)
  local ok, err = pcall(fn)
  for k, v in pairs(saved) do
    real[k] = v
  end
  if not ok then
    failures = failures + 1
    io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
  end
end

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

local function check(cond, what)
  if not cond then
    error(what, 2)
  end
end

-- A made-up system. `procs` is { [pid] = { parent = pid, id = "who" } };
-- a process with no `id` is a zombie (it exists, but lookup says nil).
-- `on_kill(pid, sig)` runs for each signal, so a test can change the tree
-- as it's walked. Returns the system, with `.signals` ({ pid, sig } in
-- order) and `.lookups` ([pid] = how many times it was looked up).
local function fake(procs, opts)
  opts = opts or {}
  local sys = { signals = {}, lookups = {} }
  real.is_win = opts.is_win or false
  real.exists = function(pid)
    return procs[pid] ~= nil
  end
  real.lookup = function(pid)
    sys.lookups[pid] = (sys.lookups[pid] or 0) + 1
    if opts.lookup_error then
      error("ps failed")
    end
    return procs[pid] and procs[pid].id or nil
  end
  real.children = function(pid)
    local kids = {}
    for c, p in pairs(procs) do
      if p.parent == pid then
        kids[#kids + 1] = c
      end
    end
    table.sort(kids)
    return kids
  end
  real.kill = function(pid, sig)
    sys.signals[#sys.signals + 1] = { pid, sig }
    if opts.on_kill then
      opts.on_kill(pid, sig)
    end
  end
  return sys
end

-- The pids that got `sig`, sorted (the group's negative pid included).
local function got(sys, sig)
  local out = {}
  for _, s in ipairs(sys.signals) do
    if s[2] == sig then
      out[#out + 1] = s[1]
    end
  end
  table.sort(out)
  return out
end

local function job(pid, extra)
  return vim.tbl_extend("force", { pid = pid, exited = false, pids = {} }, extra or {})
end

test("signal_tree reaches every descendant, and the group", function()
  local sys = fake({
    [10] = { id = "a" },
    [11] = { parent = 10, id = "b" },
    [12] = { parent = 11, id = "c" },
    [13] = { parent = 10, id = "d" },
    [99] = { id = "other" },
  })
  local j = job(10)
  T.signal_tree(j, "sigterm")
  eq(got(sys, "sigterm"), { -10, 10, 11, 12, 13 })
  eq(j.pids, { [10] = "self", [11] = "b", [12] = "c", [13] = "d" }, "noted")
end)

test("signal_tree freezes the tree while it's searched, then resumes it", function()
  local sys = fake({
    [10] = { id = "a" },
    [11] = { parent = 10, id = "b" },
    [12] = { parent = 11, id = "c" },
  })
  T.signal_tree(job(10), "sigterm")
  eq(sys.signals[1], { 10, "sigstop" }, "the job first")
  eq(got(sys, "sigstop"), { 10, 11, 12 })
  eq(got(sys, "sigcont"), { -10, 10, 11, 12 })
  -- Every process is frozen before any gets the signal, and resumed after.
  local last_stop, first_term, last_term, first_cont = 0, math.huge, 0, math.huge
  for i, s in ipairs(sys.signals) do
    if s[2] == "sigstop" then
      last_stop = i
    elseif s[2] == "sigterm" then
      first_term, last_term = math.min(first_term, i), i
    elseif s[2] == "sigcont" then
      first_cont = math.min(first_cont, i)
    end
  end
  check(last_stop < first_term and last_term < first_cont, vim.inspect(sys.signals))
end)

test("sigkill doesn't freeze or resume", function()
  local sys = fake({ [10] = { id = "a" }, [11] = { parent = 10, id = "b" } })
  T.signal_tree(job(10), "sigkill")
  eq(got(sys, "sigstop"), {})
  eq(got(sys, "sigcont"), {})
  eq(got(sys, "sigkill"), { -10, 10, 11 })
end)

test("on Windows only the processes are signalled: no freezing, no group", function()
  local sys = fake({ [10] = { id = "a" }, [11] = { parent = 10, id = "b" } }, { is_win = true })
  T.signal_tree(job(10), "sigterm")
  eq(sys.signals, { { 10, "sigterm" }, { 11, "sigterm" } }, nil)
end)

test("a job that hasn't started is left alone", function()
  local sys = fake({ [10] = { id = "a" } })
  local j = job(nil)
  T.signal_tree(j, "sigterm")
  eq(sys.signals, {})
  eq(j.pids, {})
  eq(T.tree_alive(j), false)
end)

test("an exited job's own pid isn't signalled, but its group and children are", function()
  -- 11 was reparented when 10 exited, but it was noted by an earlier stop.
  local procs = { [11] = { parent = 1, id = "b" }, [12] = { parent = 11, id = "c" } }
  local sys = fake(procs)
  local j = job(10, { exited = true, pids = { [10] = "self", [11] = "b" } })
  T.signal_tree(j, "sigterm")
  eq(got(sys, "sigterm"), { -10, 11, 12 })
  check(not vim.tbl_contains(got(sys, "sigstop"), 10), "10 not frozen")
end)

test("a pid that's gone isn't looked up (#45)", function()
  -- 11 and 12 were noted, then exited; 13 is listed as a child but gone
  -- by the time it's checked.
  local procs = { [10] = { id = "a" } }
  local sys = fake(procs)
  local kids = real.children
  real.children = function(pid)
    local k = kids(pid)
    if pid == 10 then
      k[#k + 1] = 13
    end
    return k
  end
  local j = job(10, { pids = { [10] = "self", [11] = "b", [12] = "c" } })
  T.signal_tree(j, "sigterm")
  eq(sys.lookups, {}, "no lookups")
  eq(got(sys, "sigterm"), { -10, 10 })
  eq(j.pids[13], nil, "13 not noted")
end)

test("a pid reused by another process isn't signalled", function()
  local procs = { [10] = { id = "a" }, [11] = { parent = 1, id = "someone else" } }
  local sys = fake(procs)
  local j = job(10, { pids = { [10] = "self", [11] = "b" } })
  T.signal_tree(j, "sigterm")
  eq(got(sys, "sigterm"), { -10, 10 })
  eq(T.tree_alive(job(10, { exited = true, pids = { [11] = "b" } })), false)
end)

test("a zombie child is frozen with the rest but not noted", function()
  local sys = fake({ [10] = { id = "a" }, [11] = { parent = 10 } })
  local j = job(10)
  T.signal_tree(j, "sigterm")
  eq(got(sys, "sigstop"), { 10, 11 })
  eq(got(sys, "sigterm"), { -10, 10 })
  eq(j.pids[11], nil)
end)

test("each pid is looked up once per signal_tree", function()
  local procs = {
    [10] = { id = "a" },
    [11] = { parent = 10, id = "b" },
    [12] = { parent = 11, id = "c" },
    [13] = { parent = 12, id = "d" },
  }
  local sys = fake(procs)
  T.signal_tree(job(10), "sigterm")
  eq(sys.lookups, { [11] = 1, [12] = 1, [13] = 1 })
  -- A second call has a fresh cache.
  local j = job(10)
  T.signal_tree(j, "sigterm")
  sys.lookups = {}
  T.signal_tree(j, "sigterm")
  eq(sys.lookups, { [11] = 1, [12] = 1, [13] = 1 })
end)

test("a child started while the tree is searched is found in a later round", function()
  local procs = { [10] = { id = "a" }, [11] = { parent = 10, id = "b" } }
  local sys = fake(procs)
  local kids = real.children
  local walked = {}
  -- 11 starts 12 between the first round's walk of it and the second's.
  real.children = function(pid)
    walked[pid] = (walked[pid] or 0) + 1
    if pid == 11 and walked[11] == 2 then
      procs[12] = { parent = 11, id = "c" }
    end
    return kids(pid)
  end
  local j = job(10)
  T.signal_tree(j, "sigterm")
  eq(got(sys, "sigterm"), { -10, 10, 11, 12 })
end)

test("the search stops after five rounds of new pids", function()
  -- Every round finds 10 has started another child: one that outruns
  -- the freezing.
  local procs = { [10] = { id = "a" } }
  local rounds, nextpid = 0, 11
  local sys = fake(procs)
  local kids = real.children
  real.children = function(pid)
    if pid == 10 then
      rounds = rounds + 1
      procs[nextpid] = { parent = 10, id = "p" .. nextpid }
      nextpid = nextpid + 1
    end
    return kids(pid)
  end
  T.signal_tree(job(10), "sigterm")
  eq(rounds, 5)
  eq(got(sys, "sigterm"), { -10, 10, 11, 12, 13, 14, 15 })
end)

test("a lookup error leaves no cache behind", function()
  local sys = fake({ [10] = { id = "a" }, [11] = { parent = 10, id = "b" } }, { lookup_error = true })
  local j = job(10)
  check(not pcall(T.signal_tree, j, "sigterm"), "it errors")
  -- The next call starts afresh and looks 11 up again.
  real.lookup = function(pid)
    sys.lookups[pid] = (sys.lookups[pid] or 0) + 1
    return pid == 11 and "b" or nil
  end
  sys.lookups = {}
  sys.signals = {}
  T.signal_tree(j, "sigterm")
  eq(sys.lookups, { [11] = 1 })
  eq(got(sys, "sigterm"), { -10, 10, 11 })
end)

test("tree_alive", function()
  local procs = { [11] = { parent = 1, id = "b" } }
  local sys = fake(procs)
  eq(T.tree_alive(job(10)), true, "running")
  eq(T.tree_alive(job(10, { exited = true, pids = { [10] = "self" } })), false, "exited")
  local j = job(10, { exited = true, pids = { [10] = "self", [11] = "b" } })
  eq(T.tree_alive(j), true, "a child left")
  procs[11] = nil
  eq(T.tree_alive(j), false, "the child gone")
  eq(sys.signals, {}, "no signals")
end)

if failures > 0 then
  vim.cmd("cquit 1")
end
print("ok")
vim.cmd("qa!")
