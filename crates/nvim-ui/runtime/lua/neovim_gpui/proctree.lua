-- A gui.run job's process tree: signalling it whole, and whether any of it
-- is still running. process.lua decides when (a stop, its SIGKILL after
-- `grace`, quitting); this decides what gets the signal.
--
-- From the job it reads `pid` (nil before it started), `exited` (its own
-- process has exited) and `pids`, the processes noted so far: [pid] = who
-- it is (see lookup), or "self" for the job's own. signal_tree adds the
-- descendants it finds to `pids`, so a later signal still reaches them
-- after their parent has gone.
--
-- Everything that asks the system goes through M.sys, which the spec
-- replaces to walk made-up trees.

local M = {}

local api, uv = vim.api, vim.uv

M.is_linux = vim.fn.has("linux") == 1

-- Whether a pid exists (a zombie does). Cheap: no /proc read, no ps.
-- EPERM means it exists but isn't ours to signal.
function M.exists(pid)
  local ok, _, name = uv.kill(pid, 0)
  return ok == 0 or name == "EPERM"
end

-- /proc/<pid>/stat's fields after the name (Linux): [1] is the state
-- (field 3 of the file), [3] the process group, [6] the terminal's
-- foreground group, [20] the start time. nil when it's gone.
function M.stat(pid)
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
  if M.is_linux then
    local fields = M.stat(pid)
    -- fields[1] is the state (field 3 of the file); the start time is 22.
    if not fields or fields[1] == "Z" or fields[1] == "X" then
      return nil
    end
    return fields[20]
  end
  local ok, p = pcall(api.nvim_get_proc, pid)
  return ok and type(p) == "table" and p.name or nil
end

function M.children(pid)
  local ok, kids = pcall(api.nvim_get_proc_children, pid)
  return ok and kids or {}
end

local function kill(pid, sig)
  pcall(uv.kill, pid, sig)
end

-- What the tree code asks the system: replaceable, for the spec. The
-- code below holds this table from when the module loads, so a test
-- replaces its fields (proctree.sys.kill = ...), never the whole table.
M.sys = {
  is_win = vim.fn.has("win32") == 1,
  exists = M.exists,
  lookup = lookup,
  children = M.children,
  kill = kill,
}
local sys = M.sys

-- `cache` holds ident's answers during one signal_tree ([pid] = id, or
-- false), so each pid is looked up once rather than once per round. Off
-- Linux each lookup runs ps, and a dozen of them made quitting take
-- seconds. It's a local of that call, so it can't outlive it.
local function ident(pid, cache)
  if not cache then
    return sys.lookup(pid)
  end
  local id = cache[pid]
  if id == nil then
    id = sys.lookup(pid) or false
    cache[pid] = id
  end
  return id or nil
end

-- Whether a pid is still running as the process we noted. The job's own
-- process can't be mistaken: its number isn't reused until we've seen it
-- exit. One that's gone is ruled out without asking who it is.
local function alive(job, pid, cache)
  if pid == job.pid then
    return not job.exited
  end
  local id = job.pids[pid]
  return id ~= nil and sys.exists(pid) and ident(pid, cache) == id
end

-- Note the descendants of the running pids we know that we don't know yet,
-- freezing each as it's found so it can't start more. Returns how many
-- were new.
local function find_new(job, freeze, cache)
  local new = 0
  local function walk(pid)
    for _, c in ipairs(sys.children(pid)) do
      if job.pids[c] == nil then
        if freeze then
          sys.kill(c, "sigstop")
        end
        local id = sys.exists(c) and ident(c, cache)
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

--- Send `sig` to the job's process, all its descendants, and its group.
function M.signal_tree(job, sig)
  if not job.pid then
    return
  end
  job.pids[job.pid] = job.pids[job.pid] or "self"
  local is_win = sys.is_win
  local freeze = not is_win and sig ~= "sigkill"
  if freeze and not job.exited then
    sys.kill(job.pid, "sigstop")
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
    sys.kill(pid, sig)
  end
  if not is_win then
    -- What the tree can't show: children whose parent has exited (now
    -- under init) but are still in the group the job started.
    sys.kill(-job.pid, sig)
    if freeze then
      for _, pid in ipairs(list) do
        sys.kill(pid, "sigcont")
      end
      sys.kill(-job.pid, "sigcont")
    end
  end
end

--- Whether anything of the job is still running.
function M.tree_alive(job)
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

return M
