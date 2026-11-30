-- A stand-in agent for tests, run with `nvim -l fake_agent.lua`. It speaks
-- just enough of the Agent Client Protocol: it streams an answer, reads the
-- attached file through the client, asks permission for an edit, and writes
-- the file if allowed.

local next_id = 1000
local mcp_servers = {}

-- Sessions are kept in a file (FAKE_AGENT_STORE) so another run can list
-- and reload them. FAKE_AGENT_CAPS picks what it can do: "load" (session/load
-- with replay, the default), "resume" (session/resume only) or "none".
local store_path = os.getenv("FAKE_AGENT_STORE")
local caps_mode = os.getenv("FAKE_AGENT_CAPS") or "load"
local sessions = {}

local function load_store()
  local f = store_path and io.open(store_path, "r")
  if f then
    local ok, data = pcall(vim.json.decode, f:read("*a"))
    f:close()
    if ok and type(data) == "table" then
      sessions = data
    end
  end
end

local function save_store()
  if not store_path then
    return
  end
  local f = io.open(store_path, "w")
  f:write(vim.json.encode(next(sessions) and sessions or vim.empty_dict()))
  f:close()
end

load_store()

local function send(msg)
  msg.jsonrpc = "2.0"
  io.stdout:write(vim.json.encode(msg) .. "\n")
  io.stdout:flush()
end

local function read()
  local line = io.stdin:read("l")
  if not line then
    os.exit(0)
  end
  return vim.json.decode(line, { luanil = { object = true, array = true } })
end

-- Ask the client something and wait for its answer.
local function ask(method, params)
  next_id = next_id + 1
  send({ id = next_id, method = method, params = params })
  while true do
    local msg = read()
    if msg.id == next_id and not msg.method then
      return msg.result, msg.error
    end
  end
end

-- The "neovim" MCP server from session/new, started on first use.
local mcp
local function mcp_request(method, params)
  mcp.id = mcp.id + 1
  mcp.proc:write(vim.json.encode({ jsonrpc = "2.0", id = mcp.id, method = method, params = params }) .. "\n")
  local line
  vim.wait(20000, function()
    local nl = mcp.buf:find("\n")
    if nl then
      line = mcp.buf:sub(1, nl - 1)
      mcp.buf = mcp.buf:sub(nl + 1)
      return true
    end
  end, 10)
  return line and vim.json.decode(line) or { error = { message = "no answer: " .. mcp.err } }
end

local function mcp_call(name, args)
  if not mcp then
    local server
    for _, s in ipairs(mcp_servers) do
      if s.name == "neovim" then
        server = s
      end
    end
    if not server then
      return "no neovim server"
    end
    mcp = { id = 0, buf = "", err = "" }
    mcp.proc = vim.system(vim.list_extend({ server.command }, server.args), {
      stdin = true,
      stdout = function(_, d)
        mcp.buf = mcp.buf .. (d or "")
      end,
      stderr = function(_, d)
        mcp.err = mcp.err .. (d or "")
      end,
    })
    mcp_request("initialize", { protocolVersion = "2025-06-18", capabilities = vim.empty_dict(),
      clientInfo = { name = "fake", version = "1" } })
    mcp.proc:write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
  end
  if name == "list" then
    local res = mcp_request("tools/list", vim.empty_dict())
    return table.concat(vim.tbl_map(function(t) return t.name end, res.result.tools), ",")
  end
  local res = mcp_request("tools/call", { name = name, arguments = args })
  if res.error then
    return "rpc error: " .. res.error.message
  end
  return (res.result.isError and "ERROR " or "") .. res.result.content[1].text
end

local function update(session, u)
  send({ method = "session/update", params = { sessionId = session, update = u } })
end

local function chunk(session, text)
  update(session, { sessionUpdate = "agent_message_chunk", content = { type = "text", text = text } })
end

while true do
  local msg = read()
  local p = msg.params or {}
  if msg.method == "initialize" then
    local sc = { list = vim.empty_dict(), close = vim.empty_dict(), delete = vim.empty_dict(), title = vim.empty_dict() }
    if caps_mode == "resume" then
      sc.resume = vim.empty_dict()
    elseif caps_mode == "none" then
      sc = vim.empty_dict()
    end
    send({ id = msg.id, result = { protocolVersion = 1, agentCapabilities = {
      promptCapabilities = { embeddedContext = true },
      loadSession = caps_mode == "load",
      sessionCapabilities = sc,
    }, authMethods = {} } })
  elseif msg.method == "session/new" then
    mcp_servers = p.mcpServers or {}
    load_store()
    local id = ("fake-%d-%d"):format(vim.uv.os_getpid(), vim.tbl_count(sessions) + 1)
    sessions[id] = { cwd = p.cwd, history = {}, mcp = mcp_servers }
    save_store()
    send({ id = msg.id, result = { sessionId = id } })
  elseif msg.method == "session/list" then
    load_store()
    local list = {}
    for id, ss in pairs(sessions) do
      if not p.cwd or ss.cwd == p.cwd then
        table.insert(list, { sessionId = id, cwd = ss.cwd, title = ss.title, updatedAt = "2026-11-30T00:00:00Z" })
      end
    end
    send({ id = msg.id, result = { sessions = list } })
  elseif msg.method == "session/load" or msg.method == "session/resume" then
    load_store()
    local ss = sessions[p.sessionId]
    if not ss or ss.cwd ~= p.cwd then
      send({ id = msg.id, error = { code = -32002, message = ss and "cwd doesn't match" or "no such session" } })
    else
      mcp_servers = p.mcpServers or {}
      ss.mcp = mcp_servers
      save_store()
      if msg.method == "session/load" then
        for _, h in ipairs(ss.history) do
          update(p.sessionId, { sessionUpdate = h.role == "user" and "user_message_chunk" or "agent_message_chunk",
            content = { type = "text", text = h.text } })
        end
      end
      send({ id = msg.id, result = vim.empty_dict() })
    end
  elseif msg.method == "session/close" then
    send({ id = msg.id, result = vim.empty_dict() })
  elseif msg.method == "session/delete" then
    load_store()
    sessions[p.sessionId] = nil
    save_store()
    send({ id = msg.id, result = vim.empty_dict() })
  elseif msg.method == "session/set_title" then
    load_store()
    if sessions[p.sessionId] then
      sessions[p.sessionId].title = p.title
      save_store()
    end
    send({ id = msg.id, result = vim.empty_dict() })
  elseif msg.method == "session/prompt" then
    local s = p.sessionId
    load_store()
    local ss = sessions[s]
    if ss then
      -- What the user typed, the way a real agent keeps it.
      table.insert(ss.history, { role = "user", text = (p.prompt[1] or {}).text or "" })
      if not ss.title then
        ss.title = ((p.prompt[1] or {}).text or ""):sub(1, 30)
        update(s, { sessionUpdate = "session_info_update", title = "Fake: " .. ss.title })
      end
      table.insert(ss.history, { role = "agent", text = "Answer to " .. ((p.prompt[1] or {}).text or "") })
      save_store()
    end
    local text, file, extra = "", nil, {}
    for i, block in ipairs(p.prompt or {}) do
      if block.type == "text" and i == 1 then
        text = text .. block.text
      elseif block.type == "text" then
        table.insert(extra, block.text)
      elseif block.type == "resource" then
        table.insert(extra, "resource " .. block.resource.uri .. "\n" .. block.resource.text)
      elseif block.type == "resource_link" then
        file = vim.uri_to_fname(block.uri)
      end
    end
    -- Tests read back what came with the prompt, and what the Neovim tools say.
    if text:find("context") then
      chunk(p.sessionId, table.concat(extra, "\n---\n"))
      send({ id = msg.id, result = { stopReason = "end_turn" } })
      goto continue
    end
    if text:find("^tool ") then
      local name, args = text:match("^tool (%S+)%s*(.*)$")
      chunk(p.sessionId, mcp_call(name, args ~= "" and vim.json.decode(args) or vim.empty_dict()))
      send({ id = msg.id, result = { stopReason = "end_turn" } })
      goto continue
    end
    if text:find("^run ") then
      local cmd = text:match("^run (.*)$")
      local t = ask("terminal/create", { sessionId = p.sessionId, command = "sh", args = { "-c", cmd }, outputByteLimit = 64 })
      update(p.sessionId, { sessionUpdate = "tool_call", toolCallId = "run-" .. t.terminalId, title = cmd, kind = "execute",
        status = "in_progress", content = { { type = "terminal", terminalId = t.terminalId } } })
      local exit = ask("terminal/wait_for_exit", { sessionId = p.sessionId, terminalId = t.terminalId })
      local out = ask("terminal/output", { sessionId = p.sessionId, terminalId = t.terminalId })
      ask("terminal/release", { sessionId = p.sessionId, terminalId = t.terminalId })
      update(p.sessionId, { sessionUpdate = "tool_call_update", toolCallId = "run-" .. t.terminalId, status = "completed" })
      chunk(p.sessionId, ("exit %s truncated %s output %s"):format(tostring(exit.exitCode), tostring(out.truncated), out.output))
      send({ id = msg.id, result = { stopReason = "end_turn" } })
      goto continue
    end
    if text:find("^write ") then
      local path, content = text:match("^write (%S+) (.*)$")
      local _, e = ask("fs/write_text_file", { sessionId = p.sessionId, path = path, content = content })
      chunk(p.sessionId, e and ("error: " .. e.message) or "written")
      send({ id = msg.id, result = { stopReason = "end_turn" } })
      goto continue
    end
    update(s, { sessionUpdate = "agent_thought_chunk", content = { type = "text", text = "Thinking about it" } })
    update(s, { sessionUpdate = "plan", entries = {
      { content = "Read the file", priority = "high", status = "in_progress" },
      { content = "Answer", priority = "medium", status = "pending" },
    } })
    chunk(s, "You said **")
    chunk(s, text)
    chunk(s, "**.")
    if file then
      update(s, { sessionUpdate = "tool_call", toolCallId = "t1", title = "Read " .. vim.fs.basename(file),
        kind = "read", status = "in_progress", locations = { { path = file, line = 1 } } })
      local res = ask("fs/read_text_file", { sessionId = s, path = file, line = 1, limit = 1 })
      update(s, { sessionUpdate = "tool_call_update", toolCallId = "t1", status = "completed",
        content = { { type = "content", content = { type = "text", text = res and res.content or "?" } } } })
      chunk(s, "\n\nFirst line: `" .. (res and res.content or "?") .. "`")
      if text:find("edit") then
        update(s, { sessionUpdate = "tool_call", toolCallId = "t2", title = "Edit " .. vim.fs.basename(file),
          kind = "edit", status = "pending" })
        local perm = ask("session/request_permission", { sessionId = s,
          toolCall = { toolCallId = "t2", title = "Edit " .. vim.fs.basename(file) },
          options = {
            { optionId = "yes", name = "Allow", kind = "allow_once" },
            { optionId = "no", name = "Reject", kind = "reject_once" },
          } })
        local outcome = perm and perm.outcome or {}
        if outcome.outcome == "selected" and outcome.optionId == "yes" then
          ask("fs/write_text_file", { sessionId = s, path = file, content = "edited by agent\n" })
          update(s, { sessionUpdate = "tool_call_update", toolCallId = "t2", status = "completed",
            content = { { type = "diff", path = file, oldText = res and res.content or "", newText = "edited by agent" } } })
        else
          update(s, { sessionUpdate = "tool_call_update", toolCallId = "t2", status = "failed" })
        end
      end
    end
    update(s, { sessionUpdate = "plan", entries = {
      { content = "Read the file", priority = "high", status = "completed" },
      { content = "Answer", priority = "medium", status = "completed" },
    } })
    send({ id = msg.id, result = { stopReason = "end_turn" } })
  elseif msg.id and msg.method then
    send({ id = msg.id, error = { code = -32601, message = "unknown method" } })
  end
  ::continue::
end
