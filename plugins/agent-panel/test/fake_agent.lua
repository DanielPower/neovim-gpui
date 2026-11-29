-- A stand-in agent for tests, run with `nvim -l fake_agent.lua`. It speaks
-- just enough of the Agent Client Protocol: it streams an answer, reads the
-- attached file through the client, asks permission for an edit, and writes
-- the file if allowed.

local next_id = 1000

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
    send({ id = msg.id, result = { protocolVersion = 1, agentCapabilities = vim.empty_dict(), authMethods = {} } })
  elseif msg.method == "session/new" then
    send({ id = msg.id, result = { sessionId = "fake-1" } })
  elseif msg.method == "session/prompt" then
    local s = p.sessionId
    local text, file = "", nil
    for _, block in ipairs(p.prompt or {}) do
      if block.type == "text" then
        text = text .. block.text
      elseif block.type == "resource_link" then
        file = vim.uri_to_fname(block.uri)
      end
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
end
