-- A client for the Agent Client Protocol (https://agentclientprotocol.com):
-- JSON-RPC 2.0, one message per line, over an agent's stdin and stdout.
--
-- The agent asks the client for things too (permission to run a tool,
-- reading and writing files); `handlers` answers those.

local M = {}

local Client = {}
Client.__index = Client

local json_opts = { luanil = { object = true, array = true } }

--- Start an agent. `opts`:
---   cmd: the command line (a list)
---   cwd, env
---   handlers: { [method] = function(params, reply) end } for the agent's
---     requests; call reply(result) or reply(nil, { code, message }).
---   on_notification(method, params)
---   on_exit(code, stderr_tail)
local function new(opts)
  return setmetatable({
    next_id = 1,
    pending = {}, -- id -> callback(result, err)
    handlers = opts.handlers or {},
    on_notification = opts.on_notification or function() end,
    on_exit = opts.on_exit or function() end,
    -- A line that's still arriving, in the pieces it came in.
    partial = {},
    stderr = {},
    closed = false,
  }, Client)
end

-- For tests: a client with no agent behind it, fed through `_receive`.
M._new = new

function M.start(opts)
  local self = new(opts)
  -- gui.run: output in batches, and stopping the agent stops whatever it
  -- started; Neovim quitting stops it too.
  local job
  job = require("neovim_gpui").run(opts.cmd, {
    cwd = opts.cwd,
    env = opts.env,
    stdin = true,
    on_output = function(data, stream)
      if stream == "stdout" then
        self:_receive(data)
      else
        table.insert(self.stderr, data)
        if #self.stderr > 50 then
          table.remove(self.stderr, 1)
        end
      end
    end,
    on_exit = function(res)
      if job.error then
        return -- start() said so
      end
      self.closed = true
      for _, cb in pairs(self.pending) do
        cb(nil, { code = -32099, message = "the agent exited" })
      end
      self.pending = {}
      self.on_exit(res.code, table.concat(self.stderr))
    end,
  })
  if job.error then
    self.closed = true
    return nil, job.error
  end
  self.job = job
  return self
end

function Client:_write(msg)
  if self.closed then
    return
  end
  msg.jsonrpc = "2.0"
  self.job:write(vim.json.encode(msg) .. "\n")
end

-- Output comes in pieces (at most 16 KB each from gui.run), and one long
-- message can span many: a piece with no newline is only kept, and the
-- pieces are joined once a line ends, so a long line isn't copied and
-- searched again with every piece.
function Client:_receive(data)
  local partial = self.partial
  if not data:find("\n", 1, true) then
    if data ~= "" then
      partial[#partial + 1] = data
    end
    return
  end
  local buf = data
  if #partial > 0 then
    partial[#partial + 1] = data
    buf = table.concat(partial)
  end
  local start = 1
  while true do
    local nl = buf:find("\n", start, true)
    if not nl then
      break
    end
    local line = buf:sub(start, nl - 1)
    start = nl + 1
    if line:match("%S") then
      local ok, msg = pcall(vim.json.decode, line, json_opts)
      if ok and type(msg) == "table" then
        self:_dispatch(msg)
      end
    end
  end
  self.partial = start <= #buf and { buf:sub(start) } or {}
end

function Client:_dispatch(msg)
  if msg.method and msg.id ~= nil then
    -- A request from the agent.
    local handler = self.handlers[msg.method]
    local id = msg.id
    local replied = false
    local function reply(result, err)
      if replied then
        return
      end
      replied = true
      if err then
        self:_write({ id = id, error = err })
      else
        self:_write({ id = id, result = result == nil and vim.NIL or result })
      end
    end
    if not handler then
      return reply(nil, { code = -32601, message = "Method not found: " .. msg.method })
    end
    local ok, err = pcall(handler, msg.params or {}, reply)
    if not ok then
      reply(nil, { code = -32603, message = tostring(err) })
    end
  elseif msg.method then
    self.on_notification(msg.method, msg.params or {})
  elseif msg.id ~= nil then
    local cb = self.pending[msg.id]
    self.pending[msg.id] = nil
    if cb then
      cb(msg.result, msg.error)
    end
  end
end

--- Send a request; `cb(result, err)` gets the answer.
function Client:request(method, params, cb)
  local id = self.next_id
  self.next_id = id + 1
  self.pending[id] = cb or function() end
  self:_write({ id = id, method = method, params = params or vim.empty_dict() })
  return id
end

function Client:notify(method, params)
  self:_write({ method = method, params = params or vim.empty_dict() })
end

function Client:stop()
  if self.job and not self.closed then
    self.job:stop()
  end
end

return M
