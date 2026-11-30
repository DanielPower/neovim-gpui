-- An agent panel: chat with a coding agent that speaks the Agent Client
-- Protocol (Claude Code through claude-code-acp, Gemini CLI, ...). Answers
-- stream in as Markdown; tool calls, plans and permission requests show
-- inline; the agent reads and edits files through Neovim, so it sees unsaved
-- changes and its edits land in open buffers. It also gets a summary of the
-- editor with each prompt (context.lua), Neovim's tools as an MCP server
-- (tools.lua, mcp/bridge.lua), and runs its commands through the panel
-- (terminal.lua).
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local acp = require("agent_panel.acp")
local context = require("agent_panel.context")
local terminal = require("agent_panel.terminal")
local registry = require("agent_panel.registry")

local M = {}

local config = {
  location = "right",
  order = 10,
  -- Agents by name. `cmd` is the command line; `env` extra environment.
  agents = {
    ["Claude Code"] = { cmd = { "claude-code-acp" } },
    ["Gemini"] = { cmd = { "gemini", "--experimental-acp" } },
  },
  -- Which agent to use; nil picks the first one installed, in this order.
  agent = nil,
  prefer = { "Claude Code", "Gemini" },
  -- Attach the current file to each prompt (the agent can read it).
  include_file = true,
  -- Tell the agent about the editor with each prompt (when it changed): the
  -- working directory, current file and selection, splits, unsaved changes,
  -- diagnostics, language servers.
  context = true,
  -- Run the agent's shell commands through the panel (ACP terminals), so
  -- their output shows in the tool cards.
  terminal = true,
  -- Give the agent Neovim's tools (diagnostics, symbols, definitions, ...)
  -- as an MCP server.
  tools = true,
  -- More MCP servers for every agent, as in ACP's session/new:
  -- { name = "x", command = "x-mcp", args = {}, env = { KEY = "v" } } or
  -- { type = "http", name = "x", url = "https://...", headers = {} }.
  mcp_servers = {},
  -- Where to find more agents (the ACP Registry), or false to hide it.
  registry = registry.url,
}

local gui
local widget
local entries = {} -- what the conversation shows, in order
local tools = {} -- toolCallId -> entry
local state = {
  agent = nil, -- name
  client = nil,
  session = nil, -- session id
  status = "idle", -- idle | starting | running | auth | error
  auth_methods = {},
  queued = {}, -- functions waiting for a session
  include_file = true,
  last_file = nil,
  include_selection = true,
  pinned = nil, -- lines given with :'<,'>AgentPanel: { buf, first, last }
  selection = nil, -- the visual selection's label, while there is one
  view = "chat", -- chat | registry
  agent_caps = {}, -- the agent's capabilities, from initialize
  last_summary = nil, -- the editor summary last sent this session
}

-- The registry browser.
local reg = {
  agents = nil,
  loading = false,
  error = nil,
  filter = "",
  busy = {}, -- id -> progress text
}

local render_scheduled = false
local function render()
  if not widget or render_scheduled then
    return
  end
  render_scheduled = true
  vim.schedule(function()
    render_scheduled = false
    widget:render()
  end)
end

terminal.on_change(function()
  render()
end)

local function add(entry)
  table.insert(entries, entry)
  render()
  return entry
end

local function add_error(msg)
  add({ kind = "error", text = msg })
end

local function drop_models()
  for _, e in ipairs(entries) do
    if e.model then
      e.model:drop()
    end
  end
end

---------------------------------------------------------------------------
-- Files, for the agent
---------------------------------------------------------------------------

local function loaded_buf(path)
  local buf = vim.fn.bufnr(vim.fn.fnamemodify(path, ":p"))
  if buf ~= -1 and vim.api.nvim_buf_is_loaded(buf) then
    return buf
  end
end

-- What the agent last saw of each file (a hash of the whole text), so a
-- write based on an old read doesn't overwrite what the user typed since.
local seen = {}

local function key(path)
  return vim.fs.normalize(vim.fn.fnamemodify(path, ":p"))
end

local function hash(lines)
  return vim.fn.sha256(table.concat(lines, "\n"))
end

local function current_lines(path)
  local buf = loaded_buf(path)
  if buf then
    return vim.api.nvim_buf_get_lines(buf, 0, -1, false), buf
  end
  if vim.fn.filereadable(path) == 0 then
    return nil
  end
  local ok, res = pcall(vim.fn.readfile, path)
  return ok and res or nil
end

local function read_text_file(params, reply)
  local path = params.path
  local lines = current_lines(path)
  if not lines then
    return reply(nil, { code = -32002, message = "Cannot read " .. path })
  end
  seen[key(path)] = hash(lines)
  local first = math.max(params.line or 1, 1)
  local last = params.limit and (first + params.limit - 1) or #lines
  reply({ content = table.concat(vim.list_slice(lines, first, last), "\n") })
end

-- Replace a buffer's text with `lines`, changing only the lines that differ
-- (so the cursor, marks and folds elsewhere stay put), as one undo step.
local function apply_lines(buf, lines)
  local old = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  local a, b = table.concat(old, "\n") .. "\n", table.concat(lines, "\n") .. "\n"
  if a == b then
    return
  end
  local hunks = vim.diff(a, b, { result_type = "indices" }) or {}
  vim.api.nvim_buf_call(buf, function()
    -- Bottom up, so earlier hunks' line numbers stay right.
    for i = #hunks, 1, -1 do
      local sa, ca, sb, cb = unpack(hunks[i])
      local start = ca == 0 and sa or sa - 1
      if i < #hunks then
        pcall(vim.cmd, "undojoin")
      end
      vim.api.nvim_buf_set_lines(buf, start, start + ca, false, vim.list_slice(lines, sb, sb + cb - 1))
    end
  end)
end

local function write_text_file(params, reply)
  local path, content = params.path, params.content or ""
  local before, buf = current_lines(path)
  local last = seen[key(path)]
  if before and last and last ~= hash(before) then
    return reply(nil, {
      code = -32603,
      message = ("%s changed in the editor since you last read it; read it again before writing"):format(path),
    })
  end
  if buf and not last and vim.bo[buf].modified then
    return reply(nil, {
      code = -32603,
      message = ("%s has unsaved changes in the editor that you haven't seen; read it before writing"):format(path),
    })
  end
  if buf then
    local lines = vim.split(content, "\n", { plain = true })
    if lines[#lines] == "" then
      table.remove(lines)
    end
    apply_lines(buf, lines)
    local ok, err = pcall(vim.api.nvim_buf_call, buf, function()
      vim.cmd("silent noautocmd write!")
    end)
    seen[key(path)] = hash(vim.api.nvim_buf_get_lines(buf, 0, -1, false))
    if not ok then
      return reply(nil, { code = -32603, message = tostring(err) })
    end
  else
    vim.fn.mkdir(vim.fn.fnamemodify(path, ":h"), "p")
    local f, err = io.open(path, "w")
    if not f then
      return reply(nil, { code = -32603, message = tostring(err) })
    end
    f:write(content)
    f:close()
    local lines = current_lines(path)
    seen[key(path)] = lines and hash(lines) or nil
  end
  vim.cmd("checktime")
  reply(nil)
end

---------------------------------------------------------------------------
-- The conversation
---------------------------------------------------------------------------

local function text_of(content)
  if type(content) ~= "table" then
    return ""
  end
  if content.type == "text" then
    return content.text or ""
  elseif content.type == "resource_link" then
    return ("[%s](%s)"):format(content.name or content.uri, content.uri)
  elseif content.type == "resource" and content.resource then
    return content.resource.text or ""
  end
  return ""
end

-- Streamed text: added to the last entry of its kind, or a new one.
local function stream(kind, text)
  local last = entries[#entries]
  if last and last.kind == kind then
    last.model:append(text)
    return
  end
  local model = gui.text_model()
  model:set(text)
  add({ kind = kind, model = model })
end

local function merge_tool(u)
  local e = tools[u.toolCallId]
  if not e then
    e = add({ kind = "tool", id = u.toolCallId, title = "Tool", status = "pending" })
    tools[u.toolCallId] = e
  end
  for _, field in ipairs({ "title", "status", "content", "locations", "rawInput" }) do
    if u[field] ~= nil then
      e[field] = u[field]
    end
  end
  if u.kind ~= nil then
    e.tool_kind = u.kind
  end
  render()
  return e
end

local function on_update(params)
  if params.sessionId ~= state.session then
    return
  end
  local u = params.update or {}
  local kind = u.sessionUpdate
  if kind == "agent_message_chunk" then
    stream("agent", text_of(u.content))
  elseif kind == "agent_thought_chunk" then
    stream("thought", text_of(u.content))
  elseif kind == "user_message_chunk" then
    -- Replayed history; our own prompts are already shown.
  elseif kind == "tool_call" or kind == "tool_call_update" then
    merge_tool(u)
  elseif kind == "plan" then
    -- One plan per prompt, updated in place.
    for i = #entries, 1, -1 do
      local e = entries[i]
      if e.kind == "user" then
        break
      elseif e.kind == "plan" then
        e.items = u.entries or {}
        return render()
      end
    end
    add({ kind = "plan", items = u.entries or {} })
  end
end

local function request_permission(params, reply)
  local tc = params.toolCall or {}
  if tc.toolCallId then
    merge_tool(tc)
  end
  local title = tc.title or (tools[tc.toolCallId] and tools[tc.toolCallId].title) or "a tool"
  add({ kind = "permission", title = title, options = params.options or {}, reply = reply })
  if widget then
    widget:show()
  end
end

local function answer_permission(e, option)
  if not e.reply then
    return
  end
  if option then
    e.reply({ outcome = { outcome = "selected", optionId = option.optionId } })
    e.answer = option.name
  else
    e.reply({ outcome = { outcome = "cancelled" } })
    e.answer = "Cancelled"
  end
  e.reply = nil
  render()
end

local function cancel_permissions()
  for _, e in ipairs(entries) do
    if e.kind == "permission" and e.reply then
      answer_permission(e, nil)
    end
  end
end

---------------------------------------------------------------------------
-- The agent process and session
---------------------------------------------------------------------------

local function pick_agent()
  if state.agent and config.agents[state.agent] then
    return state.agent
  end
  if config.agent and config.agents[config.agent] then
    return config.agent
  end
  local chosen = registry.selected()
  if chosen and config.agents[chosen] then
    return chosen
  end
  local names = vim.deepcopy(config.prefer)
  for name in vim.spairs(config.agents) do
    if not vim.tbl_contains(names, name) then
      table.insert(names, name)
    end
  end
  for _, name in ipairs(names) do
    local a = config.agents[name]
    if a and a.cmd and vim.fn.executable(a.cmd[1]) == 1 then
      return name
    end
  end
end

local function run_queued()
  local queued = state.queued
  state.queued = {}
  for _, fn in ipairs(queued) do
    fn()
  end
end

local function fail(msg)
  state.status = "error"
  state.queued = {}
  add_error(msg)
end

local new_session

local function start_client(name)
  local agent = config.agents[name]
  local client, err = acp.start({
    cmd = agent.cmd,
    env = agent.env,
    cwd = vim.fn.getcwd(),
    handlers = vim.tbl_extend("error", {
      ["fs/read_text_file"] = read_text_file,
      ["fs/write_text_file"] = write_text_file,
      ["session/request_permission"] = request_permission,
    }, config.terminal and terminal.handlers or {}),
    on_notification = function(method, params)
      if method == "session/update" then
        on_update(params)
      end
    end,
    on_exit = function(code, stderr)
      if state.client and state.client.closed then
        local was = state.status
        state.client, state.session = nil, nil
        cancel_permissions()
        terminal.kill_all()
        if was ~= "idle" or code ~= 0 then
          local tail = vim.trim(stderr or ""):sub(-600)
          fail(("%s exited (code %d)%s"):format(name, code, tail ~= "" and (":\n\n```\n" .. tail .. "\n```") or ""))
        end
        state.status = state.status == "error" and "error" or "idle"
        render()
      end
    end,
  })
  if not client then
    return nil, err
  end
  return client
end

local BRIDGE = vim.fs.normalize(
  vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h") .. "/mcp/bridge.lua"
)

-- ACP wants env as a list of { name, value }; config may give a map.
local function env_list(env)
  if type(env) ~= "table" or vim.islist(env) then
    return env or {}
  end
  local out = {}
  for name, value in vim.spairs(env) do
    table.insert(out, { name = name, value = tostring(value) })
  end
  return out
end

local function mcp_servers()
  local out = {}
  local caps = state.agent_caps.mcpCapabilities or {}
  if config.tools and vim.v.servername ~= "" and vim.uv.fs_stat(BRIDGE) then
    table.insert(out, {
      name = "neovim",
      command = vim.v.progpath,
      args = { "--clean", "--headless", "-l", BRIDGE, vim.v.servername },
      env = {},
    })
  end
  for _, s in ipairs(config.mcp_servers or {}) do
    local server = vim.deepcopy(s)
    if server.url then
      -- Only if the agent can talk to it.
      if (server.type == "sse" and caps.sse) or (server.type ~= "sse" and caps.http) then
        server.type = server.type or "http"
        server.headers = env_list(server.headers)
        table.insert(out, server)
      end
    elseif server.command then
      server.args = server.args or {}
      server.env = env_list(server.env)
      table.insert(out, server)
    end
  end
  return out
end

M._mcp_servers = mcp_servers

new_session = function()
  local params = { cwd = vim.fn.getcwd(), mcpServers = mcp_servers() }
  local extra = context.extra_dirs()
  if #extra > 0 then
    params.additionalDirectories = extra
  end
  state.last_summary = nil
  seen = {}
  state.client:request("session/new", params, function(res, err)
    if err then
      if err.code == -32000 and #state.auth_methods > 0 then
        state.status = "auth"
        render()
        return
      end
      return fail("Could not start a session: " .. (err.message or vim.inspect(err)))
    end
    state.session = res.sessionId
    state.status = "idle"
    run_queued()
    render()
  end)
end

--- Run `fn` once there's a session, starting the agent if needed.
local function with_session(fn)
  if state.session and state.client then
    return fn()
  end
  table.insert(state.queued, fn)
  if state.status == "starting" or state.status == "auth" then
    return
  end
  local name = pick_agent()
  if not name then
    state.queued = {}
    return fail(
      "No agent yet. Pick one from the registry with the download button above, "
        .. "or configure `agents` in `require('agent_panel').setup()`."
    )
  end
  state.agent = name
  state.status = "starting"
  render()
  if not state.client then
    local client, err = start_client(name)
    if not client then
      return fail(("Could not start %s: %s"):format(name, err))
    end
    state.client = client
    client:request("initialize", {
      protocolVersion = 1,
      clientCapabilities = { fs = { readTextFile = true, writeTextFile = true }, terminal = config.terminal and true or false },
      clientInfo = { name = "neovim-gpui", title = "Neovim GPUI", version = "0.1" },
    }, function(res, err2)
      if err2 then
        return fail(("%s did not start: %s"):format(name, err2.message or vim.inspect(err2)))
      end
      state.auth_methods = (res and res.authMethods) or {}
      state.agent_caps = (res and res.agentCapabilities) or {}
      new_session()
    end)
  else
    new_session()
  end
end

--- Terminal sign-in: run the agent's login in a terminal tab, then start
--- it again.
local function terminal_auth(method)
  local agent = config.agents[state.agent] or {}
  local cmd = vim.list_extend(vim.deepcopy(agent.base or agent.cmd or {}), method.args or {})
  local env = vim.tbl_extend("force", agent.env or {}, method.env or {})
  vim.cmd("tabnew")
  local buf = vim.api.nvim_get_current_buf()
  vim.fn.jobstart(cmd, {
    term = true,
    env = next(env) and env or nil,
    on_exit = function()
      vim.schedule(function()
        if vim.api.nvim_buf_is_valid(buf) then
          pcall(vim.api.nvim_buf_delete, buf, { force = true })
        end
        -- Start fresh, signed in, with whatever was waiting.
        if state.client then
          local old = state.client
          state.client = nil
          old:stop()
        end
        state.session = nil
        state.status = "idle"
        local queued = state.queued
        state.queued = {}
        for _, fn in ipairs(queued) do
          M._with_session(fn)
        end
        render()
      end)
    end,
  })
  vim.cmd("startinsert")
  gui.focus_editor()
end

M._with_session = with_session

local function authenticate(method)
  if method.type == "terminal" then
    return terminal_auth(method)
  end
  state.status = "starting"
  render()
  state.client:request("authenticate", { methodId = method.id }, function(_, err)
    if err then
      state.status = "auth"
      add_error("Sign-in failed: " .. (err.message or ""))
      return
    end
    new_session()
  end)
end

-- The lines to send with the prompt: the visual selection, or the lines
-- given to :AgentPanel.
local function current_selection()
  local sel = context.selection()
  if sel then
    return sel
  end
  local p = state.pinned
  if p and vim.api.nvim_buf_is_valid(p.buf) then
    local count = vim.api.nvim_buf_line_count(p.buf)
    return { buf = p.buf, first = math.min(p.first, count), last = math.min(p.last, count) }
  end
end

-- Update the selection chip.
local function refresh_selection()
  local sel = current_selection()
  local label
  if sel then
    label = sel.first == sel.last and ("Line " .. sel.first) or ("Lines %d-%d"):format(sel.first, sel.last)
    if sel.buf ~= vim.api.nvim_get_current_buf() then
      label = label .. " of " .. vim.fn.fnamemodify(vim.api.nvim_buf_get_name(sel.buf), ":t")
    end
  end
  if label ~= state.selection then
    state.selection = label
    render()
  end
end

function M.send(text)
  text = vim.trim(text or "")
  if text == "" then
    return
  end
  if state.status == "running" then
    vim.notify("The agent is still working; stop it first", vim.log.levels.WARN)
    return
  end
  local prompt = { { type = "text", text = text } }
  local embedded = (state.agent_caps.promptCapabilities or {}).embeddedContext
  local sel = state.include_selection and current_selection() or nil
  state.pinned = nil
  refresh_selection()
  if sel then
    local name = vim.api.nvim_buf_get_name(sel.buf)
    local lines = vim.api.nvim_buf_get_lines(sel.buf, sel.first - 1, sel.last, false)
    local uri = (name ~= "" and vim.uri_from_fname(name) or "buffer://" .. sel.buf)
      .. ("#L%d-%d"):format(sel.first, sel.last)
    if embedded then
      table.insert(prompt, {
        type = "resource",
        resource = { uri = uri, mimeType = "text/plain", text = table.concat(lines, "\n") },
      })
    else
      table.insert(prompt, {
        type = "text",
        text = ("Selected in %s, lines %d-%d:\n```%s\n%s\n```"):format(
          context.short(name), sel.first, sel.last, vim.bo[sel.buf].filetype, table.concat(lines, "\n")),
      })
    end
  end
  if config.context then
    local summary = context.summary({ selection = sel })
    if summary ~= state.last_summary then
      state.pending_summary = summary
      table.insert(prompt, {
        type = "text",
        text = "<editor-state>\nThe user's Neovim, as of this message (only sent when it changes; "
          .. "the neovim MCP tools give more):\n" .. summary .. "\n</editor-state>",
      })
    end
  end
  local file = state.include_file and state.last_file
  if file and vim.fn.filereadable(file) == 1 then
    table.insert(prompt, {
      type = "resource_link",
      uri = vim.uri_from_fname(file),
      name = vim.fn.fnamemodify(file, ":t"),
    })
  end
  add({
    kind = "user",
    text = text,
    file = file and vim.fn.fnamemodify(file, ":~:."),
    selection = sel and ("lines %d-%d"):format(sel.first, sel.last),
  })
  with_session(function()
    state.status = "running"
    render()
    local session = state.session
    state.client:request("session/prompt", { sessionId = session, prompt = prompt }, function(res, err)
      if state.session ~= session then
        return
      end
      if not err and state.pending_summary then
        state.last_summary = state.pending_summary
      end
      state.pending_summary = nil
      state.status = "idle"
      if err then
        add_error(err.message or vim.inspect(err))
      elseif res and res.stopReason and res.stopReason ~= "end_turn" then
        add({ kind = "note", text = "Stopped: " .. res.stopReason:gsub("_", " ") })
      end
      render()
    end)
  end)
end

function M.stop()
  if state.status == "running" and state.client and state.session then
    state.client:notify("session/cancel", { sessionId = state.session })
  end
  cancel_permissions()
  terminal.kill_all()
end

--- Start over: a new session with the same agent.
function M.new_session()
  M.stop()
  drop_models()
  terminal.clear()
  entries, tools = {}, {}
  state.session = nil
  state.queued = {}
  state.status = "idle"
  render()
end

--- Use another agent from now on (also after a restart).
function M.use_agent(name)
  if not config.agents[name] then
    return
  end
  registry.select(name)
  state.view = "chat"
  if name == state.agent then
    return render()
  end
  if state.client then
    local old = state.client
    state.client = nil
    old:stop()
  end
  M.new_session()
  state.agent = name
  render()
end

local BROWSE = "Get more agents…"

--- Switch to another configured agent.
function M.pick_agent()
  local names = {}
  for name, a in pairs(config.agents) do
    -- Only agents that can run here.
    if a.cmd and (vim.fn.executable(a.cmd[1]) == 1) then
      table.insert(names, name)
    end
  end
  table.sort(names)
  if config.registry then
    table.insert(names, BROWSE)
  end
  vim.ui.select(names, { prompt = "Agent" }, function(name)
    if name == BROWSE then
      M.browse()
    elseif name then
      M.use_agent(name)
    end
  end)
end

---------------------------------------------------------------------------
-- The registry
---------------------------------------------------------------------------

local function add_installed(entry)
  config.agents[entry.name] = {
    cmd = entry.cmd,
    base = entry.base,
    env = entry.env,
    registry_id = entry.id,
    version = entry.version,
  }
end

local function load_registry()
  reg.loading, reg.error = true, nil
  render()
  registry.fetch(config.registry, function(agents, err)
    reg.loading = false
    reg.error = err
    if agents then
      table.sort(agents, function(a, b)
        return (a.name or a.id):lower() < (b.name or b.id):lower()
      end)
      reg.agents = agents
    end
    render()
  end)
end

--- Show the registry of agents.
function M.browse()
  state.view = "registry"
  if not reg.agents and not reg.loading then
    load_registry()
  end
  render()
  if widget then
    widget:show()
  end
end

--- Install an agent from the registry (by id) and switch to it.
function M.install(id)
  local agent
  for _, a in ipairs(reg.agents or {}) do
    if a.id == id then
      agent = a
    end
  end
  if not agent or reg.busy[id] then
    return
  end
  reg.busy[id] = "Installing…"
  render()
  registry.install(agent, function(text)
    reg.busy[id] = text
    render()
  end, function(entry, err)
    reg.busy[id] = nil
    if not entry then
      reg.error = err
      vim.notify(err, vim.log.levels.ERROR)
      return render()
    end
    reg.error = nil
    add_installed(entry)
    M.use_agent(entry.name)
  end)
end

function M.uninstall(id)
  for name, a in pairs(config.agents) do
    if a.registry_id == id then
      if state.agent == name then
        if state.client then
          local old = state.client
          state.client = nil
          old:stop()
        end
        state.agent = nil
        M.new_session()
      end
      config.agents[name] = nil
    end
  end
  registry.uninstall(id)
  render()
end

---------------------------------------------------------------------------
-- Drawing
---------------------------------------------------------------------------

local tool_icons = {
  read = "book-open",
  edit = "pencil",
  delete = "trash-2",
  move = "arrow-right-left",
  search = "search",
  execute = "terminal",
  think = "lightbulb",
  fetch = "globe",
}

local status_hl = {
  pending = "gui.muted",
  in_progress = "gui.info",
  completed = "gui.ok",
  failed = "gui.error",
}

local show_output

local function open_location(loc)
  vim.cmd("wincmd p")
  vim.cmd.edit(vim.fn.fnameescape(loc.path))
  if loc.line then
    pcall(vim.api.nvim_win_set_cursor, 0, { loc.line, 0 })
  end
  gui.focus_editor()
end

-- A command's whole output, in a scratch buffer in a new tab page.
show_output = function(term)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, vim.split(term.output, "\n", { plain = true }))
  pcall(vim.api.nvim_buf_set_name, buf, "agent://output/" .. term.id)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].modifiable = false
  vim.cmd("tab sbuffer " .. buf)
  gui.focus_editor()
end

local function show_diff(d)
  local function scratch(lines, name)
    local buf = vim.api.nvim_create_buf(false, true)
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    pcall(vim.api.nvim_buf_set_name, buf, name)
    vim.bo[buf].bufhidden = "wipe"
    vim.bo[buf].modifiable = false
    local ft = vim.filetype.match({ filename = d.path })
    if ft then
      vim.bo[buf].filetype = ft
    end
    return buf
  end
  local short = vim.fn.fnamemodify(d.path, ":~:.")
  local before = scratch(vim.split(d.oldText or "", "\n", { plain = true }), "agent://before/" .. short)
  local after = scratch(vim.split(d.newText or "", "\n", { plain = true }), "agent://after/" .. short)
  vim.cmd("tab sbuffer " .. before)
  vim.cmd("diffthis")
  vim.cmd("rightbelow vertical sbuffer " .. after)
  vim.cmd("diffthis")
  gui.focus_editor()
end

local TERMINAL_LINES = 12

local function terminal_view(term, title)
  local lines = vim.split(vim.trim(term.output), "\n", { plain = true })
  local hidden = #lines - TERMINAL_LINES
  if hidden > 0 then
    lines = vim.list_slice(lines, hidden + 1)
  end
  local status
  if not term.exit then
    status = gui.row({ gap = 4, gui.spinner(), gui.text("Running", "gui.muted", { size = "small" }) })
  elseif term.exit.code == 0 then
    status = gui.text("Exited 0", "gui.ok", { size = "small" })
  else
    status = gui.text(
      term.exit.signal and term.exit.signal ~= 0 and ("Killed (signal " .. term.exit.signal .. ")")
        or ("Exited " .. tostring(term.exit.code)),
      "gui.error",
      { size = "small" }
    )
  end
  local output = (hidden > 0 or term.truncated) and ("…\n" .. table.concat(lines, "\n")) or table.concat(lines, "\n")
  -- The tool's title is usually the command already.
  local shown = title and title ~= "" and (term.command:find(title, 1, true) or title:find(term.command, 1, true))
  return gui.col({
    gap = 4,
    gui.row({
      gap = 6,
      not shown and gui.text("$ " .. term.command, "gui.fg", { mono = true, size = "small", grow = true })
        or gui.spacer(),
      status,
    }),
    output ~= "" and gui.col({
      surface = "sunken",
      pad = 6,
      gui.text(output, "gui.muted", { mono = true, size = "small" }),
    }) or nil,
    (hidden > 0 or term.truncated) and gui.row({
      gui.button({
        label = "Show all output",
        icon = "terminal",
        on_click = function()
          show_output(term)
        end,
      }),
    }) or nil,
  })
end

local function tool_view(e)
  local rows = {
    gui.row({
      gap = 6,
      gui.icon(tool_icons[e.tool_kind] or "wrench", status_hl[e.status] or "gui.muted"),
      gui.text(e.title or "Tool", nil, { wrap = true, grow = true }),
      gui.text((e.status or "pending"):gsub("_", " "), status_hl[e.status] or "gui.muted", { size = "small", wrap = false }),
    }),
  }
  local actions = {}
  for _, c in ipairs(e.content or {}) do
    if c.type == "diff" and c.path then
      table.insert(actions, gui.button({
        label = "Diff " .. vim.fn.fnamemodify(c.path, ":t"),
        icon = "file-diff",
        on_click = function()
          show_diff(c)
        end,
      }))
    elseif c.type == "terminal" and c.terminalId then
      local term = terminal.get(c.terminalId)
      if term then
        table.insert(rows, terminal_view(term, e.title))
      end
    elseif c.type == "content" then
      local t = vim.trim(text_of(c.content))
      if t ~= "" then
        local lines = vim.split(t, "\n", { plain = true })
        if #lines > 8 then
          lines = vim.list_slice(lines, 1, 8)
          table.insert(lines, "…")
        end
        table.insert(rows, gui.col({
          surface = "sunken",
          pad = 6,
          gui.text(table.concat(lines, "\n"), "gui.muted", { mono = true, size = "small" }),
        }))
      end
    end
  end
  for _, loc in ipairs(e.locations or {}) do
    if loc.path then
      table.insert(actions, gui.button({
        label = vim.fn.fnamemodify(loc.path, ":t") .. (loc.line and (":" .. loc.line) or ""),
        icon = "file",
        tooltip = loc.path,
        on_click = function()
          open_location(loc)
        end,
      }))
    end
  end
  if #actions > 0 then
    actions.gap = 4
    table.insert(rows, gui.row(actions))
  end
  rows.gap = 6
  rows.pad = 8
  rows.surface = "outline"
  return gui.col(rows)
end

local plan_marks = { pending = "○", in_progress = "◐", completed = "●" }

local function entry_view(e, i)
  if e.kind == "user" then
    return gui.col({
      gap = 2,
      pad = 8,
      surface = "raised",
      gui.text({
        { "You", "gui.muted" },
        e.file and { "  @" .. e.file, "gui.muted" } or nil,
        e.selection and { "  selection, " .. e.selection, "gui.muted" } or nil,
      }, { size = "small" }),
      gui.text(e.text),
    })
  elseif e.kind == "agent" then
    return gui.markdown({ model = e.model })
  elseif e.kind == "thought" then
    return gui.section({ id = "thought-" .. i, title = "Thinking", collapsed = true, gui.markdown({ model = e.model }) })
  elseif e.kind == "tool" then
    return tool_view(e)
  elseif e.kind == "plan" then
    local rows = { gap = 2, gui.text("Plan", "gui.muted", { size = "small" }) }
    for _, item in ipairs(e.items) do
      table.insert(rows, gui.text({
        { (plan_marks[item.status] or "○") .. " ", status_hl[item.status] or "gui.muted" },
        { item.content or "" },
      }))
    end
    return gui.col(rows)
  elseif e.kind == "permission" then
    if not e.reply then
      return gui.row({
        gap = 6,
        gui.icon("lock", "gui.muted"),
        gui.text({ { e.title .. ": " }, { e.answer or "", "gui.muted" } }, nil, { grow = true }),
      })
    end
    local buttons = { gap = 4 }
    for _, option in ipairs(e.options) do
      local allow = (option.kind or ""):match("^allow")
      table.insert(buttons, gui.button({
        label = option.name,
        hl = allow and "gui.primary" or nil,
        on_click = function()
          answer_permission(e, option)
        end,
      }))
    end
    return gui.col({
      gap = 6,
      pad = 8,
      surface = "outline",
      gui.row({
        gap = 6,
        gui.icon("lock", "gui.warn"),
        gui.text({ { "Allow ", "gui.warn" }, { e.title }, { "?", "gui.warn" } }, nil, { grow = true }),
      }),
      gui.row(buttons),
    })
  elseif e.kind == "note" then
    return gui.text(e.text, "gui.muted")
  elseif e.kind == "error" then
    return gui.markdown({ model = e.model or (function()
      e.model = gui.text_model()
      e.model:set(e.text)
      return e.model
    end)() })
  end
end

local function registry_view()
  local installed = registry.installed()
  local rows = { gap = 10, scroll = true, grow = true, pad = 2 }
  if reg.loading then
    table.insert(rows, gui.row({ gap = 6, gui.spinner(), gui.text("Loading the registry…", "gui.muted") }))
  end
  if reg.error then
    table.insert(rows, gui.text(reg.error, "gui.error"))
  end
  local filter = vim.trim(reg.filter):lower()
  for _, a in ipairs(reg.agents or {}) do
    local hay = ((a.name or "") .. " " .. (a.description or "") .. " " .. a.id):lower()
    if filter == "" or hay:find(filter, 1, true) then
      local have = installed[a.id]
      local how, why = registry.method(a)
      local action
      if reg.busy[a.id] then
        action = gui.row({ gap = 4, gui.spinner(), gui.text(reg.busy[a.id], "gui.muted") })
      elseif have and have.version == a.version then
        action = gui.row({
          gap = 4,
          state.agent == have.name and gui.badge({ text = "In use", hl = "gui.ok" })
            or gui.button({ label = "Use", on_click = function()
              M.use_agent(have.name)
            end }),
          gui.button({ icon = "trash-2", tooltip = "Remove", on_click = function()
            M.uninstall(a.id)
          end }),
        })
      elseif have then
        action = gui.button({ label = "Update to " .. a.version, hl = "gui.primary", on_click = function()
          M.install(a.id)
        end })
      elseif how then
        action = gui.button({
          label = "Install",
          icon = "download",
          hl = "gui.primary",
          tooltip = how.kind == "binary" and "Downloads it" or ("Runs it with " .. how.kind),
          on_click = function()
            M.install(a.id)
          end,
        })
      else
        action = gui.text("Can't install: " .. why, "gui.muted")
      end
      table.insert(rows, gui.col({
        gap = 2,
        gui.row({
          gap = 6,
          gui.text(a.name or a.id, "gui.fg", { wrap = false, grow = true }),
          gui.text(a.version or "", "gui.muted", { wrap = false }),
        }),
        a.description and gui.text(a.description, "gui.muted") or nil,
        gui.row({ action }),
      }))
    end
  end
  return gui.col({
    gap = 6,
    pad = 4,
    grow = true,
    gui.row({
      gap = 6,
      gui.button({ icon = "arrow-left", tooltip = "Back to the chat", on_click = function()
        state.view = "chat"
        render()
      end }),
      gui.text("Agent Registry", "gui.fg", { grow = true }),
      gui.button({ icon = "refresh-cw", tooltip = "Refresh", on_click = load_registry }),
    }),
    gui.input({
      key = "registry-filter",
      placeholder = "Search agents",
      autofocus = true,
      on_change = function(text)
        reg.filter = text
        render()
      end,
    }),
    gui.divider(),
    gui.col(rows),
  })
end

local function view()
  if state.view == "registry" then
    return registry_view()
  end
  local name = state.agent or pick_agent() or "No agent"
  local busy = state.status == "running" or state.status == "starting"
  local header = gui.row({
    gap = 6,
    gui.button({
      label = name,
      icon = "message-square",
      tooltip = "Switch agent",
      on_click = M.pick_agent,
    }),
    busy and gui.spinner() or nil,
    busy and gui.text(state.status == "starting" and "Starting…" or "Working…", "gui.muted", { wrap = false }) or nil,
    gui.spacer(),
    state.status == "running" and gui.button({ icon = "square", tooltip = "Stop", on_click = M.stop }) or nil,
    config.registry and gui.button({ icon = "download", tooltip = "Get more agents", on_click = M.browse }) or nil,
    gui.button({ icon = "plus", tooltip = "New session", on_click = M.new_session }),
  })
  local body = { gap = 10, scroll = true, follow = true, grow = true, pad = 2 }
  if #entries == 0 and not pick_agent() then
    table.insert(body, gui.text("No agent yet. Pick one from the ACP Registry to get started.", "gui.muted"))
    if config.registry then
      table.insert(body, gui.row({ gui.button({ label = "Browse agents", icon = "download", on_click = M.browse }) }))
    end
  elseif #entries == 0 then
    table.insert(body, gui.text(
      "Ask " .. name .. " about this project. It can read and edit files, and asks before running tools.",
      "gui.muted"
    ))
  end
  for i, e in ipairs(entries) do
    local v = entry_view(e, i)
    if v then
      table.insert(body, v)
    end
  end
  if state.status == "auth" then
    local buttons = { gap = 4 }
    for _, m in ipairs(state.auth_methods) do
      table.insert(buttons, gui.button({ label = m.name or m.id, tooltip = m.description, on_click = function()
        authenticate(m)
      end }))
    end
    table.insert(body, gui.col({ gap = 4, gui.text(name .. " needs you to sign in:", "gui.warn"), gui.row(buttons) }))
  end
  local file = state.last_file and vim.fn.fnamemodify(state.last_file, ":~:.")
  return gui.col({
    gap = 6,
    pad = 4,
    grow = true,
    header,
    gui.divider(),
    gui.col(body),
    (file or state.selection) and gui.row({
      gap = 4,
      file and gui.button({
        label = "@" .. file,
        tooltip = state.include_file and "Sent with each prompt; click to leave it out"
          or "Click to send the current file with each prompt",
        hl = state.include_file and "gui.accent" or "gui.muted",
        on_click = function()
          state.include_file = not state.include_file
          render()
        end,
      }) or nil,
      state.selection and gui.button({
        label = state.selection,
        icon = "text",
        tooltip = state.include_selection and "The selected lines go with the prompt; click to leave them out"
          or "Click to send the selected lines with the prompt",
        hl = state.include_selection and "gui.accent" or "gui.muted",
        on_click = function()
          state.include_selection = not state.include_selection
          render()
        end,
      }) or nil,
    }) or nil,
    gui.input({
      key = "prompt",
      multiline = true,
      autofocus = true,
      placeholder = "Ask " .. name .. " (Enter sends, Shift+Enter for a new line)",
      on_submit = M.send,
    }),
  })
end

---------------------------------------------------------------------------

--- For tests: what the panel holds.
function M._state()
  local out = {
    status = state.status,
    agent = state.agent,
    session = state.session,
    view = state.view,
    registry = { loading = reg.loading, error = reg.error, count = reg.agents and #reg.agents, busy = reg.busy },
    entries = {},
  }
  for _, e in ipairs(entries) do
    table.insert(out.entries, {
      kind = e.kind,
      text = e.text or (e.model and e.model.text),
      title = e.title,
      status = e.status,
      answered = e.kind == "permission" and e.reply == nil or nil,
      options = e.options and vim.tbl_map(function(o)
        return o.optionId
      end, e.options),
    })
  end
  return out
end

--- For tests: answer the open permission request.
function M._answer(option_id)
  for _, e in ipairs(entries) do
    if e.kind == "permission" and e.reply then
      for _, o in ipairs(e.options) do
        if o.optionId == option_id then
          return answer_permission(e, o)
        end
      end
    end
  end
end

function M.setup(opts)
  opts = opts or {}
  if opts.agents then
    config.agents = opts.agents
    opts.agents = nil
  end
  config = vim.tbl_deep_extend("force", config, opts)
  state.include_file = config.include_file
  -- Agents installed from the registry, unless configured by name.
  for _, entry in pairs(registry.installed()) do
    if entry.name and entry.cmd and not config.agents[entry.name] then
      add_installed(entry)
    end
  end
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  widget = gui.widget({
    id = "agent-panel",
    title = "Agent",
    icon = "message-square",
    location = config.location,
    order = config.order,
    render = view,
  })
  local group = vim.api.nvim_create_augroup("agent_panel", { clear = true })
  local function track(buf)
    if vim.bo[buf].buftype == "" then
      local name = vim.api.nvim_buf_get_name(buf)
      if name ~= "" and name ~= state.last_file then
        state.last_file = name
        render()
      end
    end
  end
  vim.api.nvim_create_autocmd("BufEnter", {
    group = group,
    callback = function(args)
      track(args.buf)
    end,
  })
  track(vim.api.nvim_get_current_buf())
  -- The selection chip follows visual mode.
  vim.api.nvim_create_autocmd({ "ModeChanged", "CursorMoved", "BufEnter" }, {
    group = group,
    callback = function(args)
      if args.event == "CursorMoved" and not state.selection then
        return
      end
      refresh_selection()
    end,
  })
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = group,
    callback = function()
      if state.client then
        state.client:stop()
      end
    end,
  })
  vim.api.nvim_create_user_command("AgentPanel", function(a)
    local sub = a.fargs[1]
    if sub == "new" then
      M.new_session()
    elseif sub == "stop" then
      M.stop()
    elseif sub == "agent" then
      M.pick_agent()
    elseif sub == "browse" then
      M.browse()
    elseif sub and sub ~= "" then
      M.send(a.args)
    elseif a.range > 0 then
      -- :'<,'>AgentPanel: send these lines with the next prompt.
      state.pinned = { buf = vim.api.nvim_get_current_buf(), first = a.line1, last = a.line2 }
      state.include_selection = true
      refresh_selection()
    end
    widget:focus()
  end, {
    nargs = "*",
    range = true,
    complete = function()
      return { "new", "stop", "agent", "browse" }
    end,
    desc = "Focus the agent panel (new, stop, agent, browse, or a prompt to send); with a range, attach those lines",
  })
end

return M
