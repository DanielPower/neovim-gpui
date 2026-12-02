-- ACP terminals: commands the agent runs through the client (terminal/*),
-- so their output shows in the panel and Stop can end them. They run
-- without a pty, with stdout and stderr together.

local M = {}

local terminals = {} -- id -> terminal
local next_id = 1
local on_change = function() end

local DEFAULT_LIMIT = 1024 * 1024

--- `fn(term)` is called when a terminal's output or state changes.
function M.on_change(fn)
  on_change = fn
end

function M.get(id)
  return terminals[id]
end

-- Keep the last `limit` bytes, cut at a character boundary.
local function trim(term)
  local limit = term.limit
  if #term.output <= limit then
    return
  end
  local start = #term.output - limit + 1
  -- Skip UTF-8 continuation bytes.
  while start <= #term.output do
    local b = term.output:byte(start)
    if b < 0x80 or b >= 0xC0 then
      break
    end
    start = start + 1
  end
  term.output = term.output:sub(start)
  term.truncated = true
end

local function exit_status(term)
  if not term.exit then
    return nil
  end
  return { exitCode = term.exit.code, signal = term.exit.signal ~= 0 and tostring(term.exit.signal) or vim.NIL }
end

local function env_map(env)
  if type(env) ~= "table" or #env == 0 then
    return nil
  end
  local out = {}
  for _, e in ipairs(env) do
    if e.name then
      out[e.name] = e.value or ""
    end
  end
  return out
end

local function create(params, reply)
  local cmd = params.command
  if type(cmd) ~= "string" or cmd == "" then
    return reply(nil, { code = -32602, message = "command is required" })
  end
  local argv
  if params.args and #params.args > 0 then
    argv = vim.list_extend({ cmd }, params.args)
  elseif cmd:find("%s") then
    -- A whole command line.
    argv = { vim.o.shell ~= "" and vim.o.shell or "sh", "-c", cmd }
  else
    argv = { cmd }
  end
  local id = "term-" .. next_id
  next_id = next_id + 1
  local term = {
    id = id,
    session = params.sessionId,
    command = params.args and #params.args > 0 and (cmd .. " " .. table.concat(params.args, " ")) or cmd,
    output = "",
    truncated = false,
    limit = params.outputByteLimit or DEFAULT_LIMIT,
    waiters = {},
  }
  -- gui.run hands output over in batches, and stopping it stops whatever
  -- the command started too (a shell's children, a test runner's workers).
  local job
  job = require("neovim_gpui").run(argv, {
    cwd = params.cwd,
    env = env_map(params.env),
    on_output = function(data)
      term.output = term.output .. data
      trim(term)
      on_change(term)
    end,
    on_exit = function(res)
      if job.error then
        return
      end
      term.exit = { code = res.code, signal = res.signal }
      for _, w in ipairs(term.waiters) do
        w(exit_status(term))
      end
      term.waiters = {}
      on_change(term)
    end,
  })
  if job.error then
    return reply(nil, { code = -32603, message = job.error })
  end
  term.job = job
  terminals[id] = term
  reply({ terminalId = id })
  on_change(term)
end

local function find(params, reply)
  local term = terminals[params.terminalId]
  if not term then
    reply(nil, { code = -32602, message = "No terminal " .. tostring(params.terminalId) })
  end
  return term
end

local function kill(term)
  if term.job and not term.exit then
    term.job:stop()
  end
end

M.handlers = {
  ["terminal/create"] = create,
  ["terminal/output"] = function(params, reply)
    local term = find(params, reply)
    if term then
      reply({ output = term.output, truncated = term.truncated, exitStatus = exit_status(term) })
    end
  end,
  ["terminal/wait_for_exit"] = function(params, reply)
    local term = find(params, reply)
    if not term then
      return
    elseif term.exit then
      return reply(exit_status(term))
    end
    table.insert(term.waiters, reply)
  end,
  ["terminal/kill"] = function(params, reply)
    local term = find(params, reply)
    if term then
      kill(term)
      reply({})
    end
  end,
  ["terminal/release"] = function(params, reply)
    local term = find(params, reply)
    if term then
      kill(term)
      -- The output stays for the tool card that shows it.
      term.released = true
      reply({})
    end
  end,
}

--- Kill every running command (Stop, a new session, the agent exiting).
function M.kill_all()
  for _, term in pairs(terminals) do
    kill(term)
  end
end

--- Kill the commands of one session (Stop in its thread).
function M.kill_session(session)
  for _, term in pairs(terminals) do
    if term.session == session then
      kill(term)
    end
  end
end

--- Forget them all.
function M.clear()
  M.kill_all()
  terminals = {}
end

return M
