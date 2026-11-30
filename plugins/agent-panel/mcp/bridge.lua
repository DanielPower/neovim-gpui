-- An MCP server (stdio, one JSON message per line) that gives the agent
-- Neovim's tools. The agent starts it from the `mcpServers` the panel sends
-- with each session, as `nvim --clean -l bridge.lua <address>`; each tool
-- call runs in the editor's Neovim over its RPC socket at <address> (see
-- lua/agent_panel/tools.lua).

local address = arg[1]
-- The thread's working directory, for tools given relative paths.
local cwd = arg[2]
local chan

local function write(s)
  io.stdout:write(s, "\n")
  io.stdout:flush()
end

local function reply(id, result_json)
  write('{"jsonrpc":"2.0","id":' .. vim.json.encode(id) .. ',"result":' .. result_json .. "}")
end

local function reply_error(id, code, message)
  write(vim.json.encode({ jsonrpc = "2.0", id = id, error = { code = code, message = message } }))
end

-- Run `code` in the editor; the JSON string it returns.
local function editor(code, args)
  if not chan then
    local ok, c = pcall(vim.fn.sockconnect, "pipe", address, { rpc = true })
    if not ok or c == 0 then
      return nil, "Can't reach the editor at " .. tostring(address)
    end
    chan = c
  end
  local ok, res = pcall(vim.rpcrequest, chan, "nvim_exec_lua", code, args or {})
  if not ok then
    chan = nil
    return nil, tostring(res)
  end
  return res
end

local handlers = {}

function handlers.initialize(params)
  return vim.json.encode({
    protocolVersion = params.protocolVersion or "2025-06-18",
    capabilities = { tools = vim.empty_dict() },
    serverInfo = { name = "neovim", version = "1" },
    instructions = "Tools for the Neovim editor the user is working in: its open files, splits and unsaved "
      .. "changes, diagnostics, and language server lookups (symbols, definitions, references, hover). "
      .. "Prefer these to guessing or to running a compiler just to find errors.",
  })
end

function handlers.ping()
  return "{}"
end

handlers["tools/list"] = function()
  return editor("return require('agent_panel.tools').list()")
end

handlers["tools/call"] = function(params)
  local args = params.arguments
  if type(args) ~= "table" or vim.tbl_isempty(args) then
    args = vim.empty_dict()
  end
  return editor("return require('agent_panel.tools').call(...)", { params.name, args, cwd or vim.NIL })
end

while true do
  local line = io.stdin:read("l")
  if not line then
    break
  end
  local ok, msg = pcall(vim.json.decode, line, { luanil = { object = true } })
  if ok and type(msg) == "table" and msg.method then
    local handler = handlers[msg.method]
    if msg.id ~= nil then
      if not handler then
        reply_error(msg.id, -32601, "Method not found: " .. msg.method)
      else
        local hok, res, err = pcall(handler, msg.params or {})
        if not hok then
          reply_error(msg.id, -32603, tostring(res))
        elseif not res then
          reply_error(msg.id, -32603, err or "failed")
        else
          reply(msg.id, res)
        end
      end
    end
  end
end
