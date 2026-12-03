-- Where threads are kept between runs: an index of every thread (which
-- agent and session, its working directory, its worktree, which window has
-- it open) and a light copy of each conversation, so a thread the agent
-- can't reload can still be read. Every window of the app shares these
-- files, so each change reads the index again first.

local M = {}

local dir = vim.fn.stdpath("data") .. "/neovim-gpui/agent-threads"

function M.set_dir(d)
  dir = d
end

function M.dir()
  return dir
end

local function index_path()
  return dir .. "/index.json"
end

local function read_json(path)
  local f = io.open(path, "r")
  if not f then
    return nil
  end
  local text = f:read("*a")
  f:close()
  local ok, data = pcall(vim.json.decode, text, { luanil = { object = true, array = true } })
  return ok and type(data) == "table" and data or nil
end

-- Make a folder. Another window can make it (or a parent) at the same
-- moment, and then mkdir() fails with E739 although the folder is there, so
-- try again rather than raise: an error here would stop whatever saved the
-- thread, such as the prompt that waits for a new session.
local function ensure_dir(d)
  for _ = 1, 5 do
    if vim.fn.isdirectory(d) == 1 then
      return true
    end
    pcall(vim.fn.mkdir, d, "p")
  end
  return vim.fn.isdirectory(d) == 1
end

-- Write through a temporary file, so another window never reads half a file.
local function write_json(path, data)
  if not ensure_dir(vim.fn.fnamemodify(path, ":h")) then
    return false
  end
  local tmp = path .. ".tmp" .. vim.fn.getpid()
  local f = io.open(tmp, "w")
  if not f then
    return false
  end
  f:write(vim.json.encode(data))
  f:close()
  return os.rename(tmp, path)
end

--- Every thread, by id.
function M.all()
  local data = read_json(index_path()) or {}
  return type(data.threads) == "table" and data.threads or {}
end

function M.get(id)
  return M.all()[id]
end

--- Change one thread: `fn(record)` returns the new record (nil removes it).
function M.update(id, fn)
  local all = M.all()
  all[id] = fn(all[id] and vim.deepcopy(all[id]) or nil)
  write_json(index_path(), { version = 1, threads = next(all) and all or vim.empty_dict() })
  return all[id]
end

--- Merge `fields` into a thread's record (creating it).
function M.put(id, fields)
  return M.update(id, function(rec)
    rec = rec or { id = id, created = os.time() }
    for k, v in pairs(fields) do
      if v == vim.NIL then
        rec[k] = nil
      else
        rec[k] = v
      end
    end
    return rec
  end)
end

function M.remove(id)
  M.update(id, function()
    return nil
  end)
  os.remove(dir .. "/" .. id .. ".json")
end

function M.save_transcript(id, entries)
  write_json(dir .. "/" .. id .. ".json", { version = 1, entries = entries })
end

function M.load_transcript(id)
  local data = read_json(dir .. "/" .. id .. ".json")
  return data and data.entries or {}
end

--- Is the Neovim with this pid still running (and not this one)?
function M.alive(pid)
  if type(pid) ~= "number" or pid == vim.fn.getpid() then
    return false
  end
  local ok, res = pcall(vim.uv.kill, pid, 0)
  return ok and res == 0
end

return M
