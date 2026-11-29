-- An agent panel: chat with a coding agent that speaks the Agent Client
-- Protocol (Claude Code through claude-code-acp, Gemini CLI, ...). Answers
-- stream in as Markdown; tool calls, plans and permission requests show
-- inline; the agent reads and edits files through Neovim, so it sees unsaved
-- changes and its edits land in open buffers.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local acp = require("agent_panel.acp")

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

local function read_text_file(params, reply)
  local path = params.path
  local lines
  local buf = loaded_buf(path)
  if buf then
    lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  else
    local ok, res = pcall(vim.fn.readfile, path)
    if not ok or vim.fn.filereadable(path) == 0 then
      return reply(nil, { code = -32002, message = "Cannot read " .. path })
    end
    lines = res
  end
  local first = math.max(params.line or 1, 1)
  local last = params.limit and (first + params.limit - 1) or #lines
  reply({ content = table.concat(vim.list_slice(lines, first, last), "\n") })
end

local function write_text_file(params, reply)
  local path, content = params.path, params.content or ""
  local buf = loaded_buf(path)
  if buf then
    local lines = vim.split(content, "\n", { plain = true })
    if lines[#lines] == "" then
      table.remove(lines)
    end
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    local ok, err = pcall(vim.api.nvim_buf_call, buf, function()
      vim.cmd("silent noautocmd write!")
    end)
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
    handlers = {
      ["fs/read_text_file"] = read_text_file,
      ["fs/write_text_file"] = write_text_file,
      ["session/request_permission"] = request_permission,
    },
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

new_session = function()
  state.client:request("session/new", { cwd = vim.fn.getcwd(), mcpServers = {} }, function(res, err)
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
      "No agent found. Install one that speaks the Agent Client Protocol, such as "
        .. "`claude-code-acp` or `gemini`, or configure `agents` in "
        .. "`require('agent_panel').setup()`."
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
      clientCapabilities = { fs = { readTextFile = true, writeTextFile = true }, terminal = false },
    }, function(res, err2)
      if err2 then
        return fail(("%s did not start: %s"):format(name, err2.message or vim.inspect(err2)))
      end
      state.auth_methods = (res and res.authMethods) or {}
      new_session()
    end)
  else
    new_session()
  end
end

local function authenticate(method)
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
  local file = state.include_file and state.last_file
  if file and vim.fn.filereadable(file) == 1 then
    table.insert(prompt, {
      type = "resource_link",
      uri = vim.uri_from_fname(file),
      name = vim.fn.fnamemodify(file, ":t"),
    })
  end
  add({ kind = "user", text = text, file = file and vim.fn.fnamemodify(file, ":~:.") })
  with_session(function()
    state.status = "running"
    render()
    local session = state.session
    state.client:request("session/prompt", { sessionId = session, prompt = prompt }, function(res, err)
      if state.session ~= session then
        return
      end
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
end

--- Start over: a new session with the same agent.
function M.new_session()
  M.stop()
  drop_models()
  entries, tools = {}, {}
  state.session = nil
  state.queued = {}
  state.status = "idle"
  render()
end

--- Switch to another configured agent.
function M.pick_agent()
  local names = vim.tbl_keys(config.agents)
  table.sort(names)
  vim.ui.select(names, { prompt = "Agent" }, function(name)
    if not name or name == state.agent then
      return
    end
    if state.client then
      state.client:stop()
      state.client = nil
    end
    M.new_session()
    state.agent = name
    render()
  end)
end

---------------------------------------------------------------------------
-- Drawing
---------------------------------------------------------------------------

local tool_icons = {
  read = "\u{f02d}",
  edit = "\u{f040}",
  delete = "\u{f1f8}",
  move = "\u{f0ec}",
  search = "\u{f002}",
  execute = "\u{f120}",
  think = "\u{f0eb}",
  fetch = "\u{f0ac}",
}

local status_hl = {
  pending = "Comment",
  in_progress = "DiagnosticInfo",
  completed = "DiagnosticOk",
  failed = "DiagnosticError",
}

local function open_location(loc)
  vim.cmd("wincmd p")
  vim.cmd.edit(vim.fn.fnameescape(loc.path))
  if loc.line then
    pcall(vim.api.nvim_win_set_cursor, 0, { loc.line, 0 })
  end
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

local function tool_view(e)
  local rows = {
    gui.row({
      gap = 6,
      gui.icon(tool_icons[e.tool_kind] or "\u{f0ad}", "Special"),
      gui.text(e.title or "Tool", nil, { wrap = true, grow = true }),
      gui.badge({ text = (e.status or "pending"):gsub("_", " "), hl = status_hl[e.status] or "Comment" }),
    }),
  }
  local actions = {}
  for _, c in ipairs(e.content or {}) do
    if c.type == "diff" and c.path then
      table.insert(actions, gui.button({
        label = "Diff " .. vim.fn.fnamemodify(c.path, ":t"),
        icon = "\u{f440}",
        on_click = function()
          show_diff(c)
        end,
      }))
    elseif c.type == "content" then
      local t = vim.trim(text_of(c.content))
      if t ~= "" then
        local lines = vim.split(t, "\n", { plain = true })
        if #lines > 8 then
          lines = vim.list_slice(lines, 1, 8)
          table.insert(lines, "…")
        end
        table.insert(rows, gui.text(table.concat(lines, "\n"), "Comment"))
      end
    end
  end
  for _, loc in ipairs(e.locations or {}) do
    if loc.path then
      table.insert(actions, gui.button({
        label = vim.fn.fnamemodify(loc.path, ":t") .. (loc.line and (":" .. loc.line) or ""),
        icon = "\u{f15b}",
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
  rows.gap = 4
  return gui.col(rows)
end

local plan_marks = { pending = "○", in_progress = "◐", completed = "●" }

local function entry_view(e, i)
  if e.kind == "user" then
    return gui.col({
      gap = 2,
      gui.text({ { "You", "Title" }, e.file and { "  @" .. e.file, "Comment" } or nil }),
      gui.text(e.text),
    })
  elseif e.kind == "agent" then
    return gui.markdown({ model = e.model })
  elseif e.kind == "thought" then
    return gui.section({ id = "thought-" .. i, title = "Thinking", collapsed = true, gui.markdown({ model = e.model }) })
  elseif e.kind == "tool" then
    return tool_view(e)
  elseif e.kind == "plan" then
    local rows = { gap = 2, gui.text("Plan", "Title") }
    for _, item in ipairs(e.items) do
      table.insert(rows, gui.text({
        { (plan_marks[item.status] or "○") .. " ", status_hl[item.status] or "Comment" },
        { item.content or "" },
      }))
    end
    return gui.col(rows)
  elseif e.kind == "permission" then
    if not e.reply then
      return gui.text({ { "\u{f023} ", "Comment" }, { e.title .. ": " }, { e.answer or "", "Comment" } })
    end
    local buttons = { gap = 4 }
    for _, option in ipairs(e.options) do
      local allow = (option.kind or ""):match("^allow")
      table.insert(buttons, gui.button({
        label = option.name,
        hl = allow and "DiffAdd" or nil,
        on_click = function()
          answer_permission(e, option)
        end,
      }))
    end
    return gui.col({
      gap = 4,
      gui.text({ { "\u{f023} Allow ", "WarningMsg" }, { e.title }, { "?", "WarningMsg" } }),
      gui.row(buttons),
    })
  elseif e.kind == "note" then
    return gui.text(e.text, "Comment")
  elseif e.kind == "error" then
    return gui.markdown({ model = e.model or (function()
      e.model = gui.text_model()
      e.model:set(e.text)
      return e.model
    end)() })
  end
end

local function view()
  local name = state.agent or pick_agent() or "No agent"
  local busy = state.status == "running" or state.status == "starting"
  local header = gui.row({
    gap = 6,
    gui.button({
      label = name,
      icon = "\u{f0e6}",
      tooltip = "Switch agent",
      on_click = M.pick_agent,
    }),
    busy and gui.spinner() or nil,
    busy and gui.text(state.status == "starting" and "Starting…" or "Working…", "Comment") or nil,
    gui.spacer(),
    state.status == "running" and gui.button({ icon = "\u{f04d}", tooltip = "Stop", on_click = M.stop }) or nil,
    gui.button({ icon = "\u{f067}", tooltip = "New session", on_click = M.new_session }),
  })
  local body = { gap = 10, scroll = true, follow = true, grow = true, pad = 2 }
  if #entries == 0 then
    table.insert(body, gui.text(
      "Ask " .. name .. " about this project. It can read and edit files, and asks before running tools.",
      "Comment"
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
    table.insert(body, gui.col({ gap = 4, gui.text(name .. " needs you to sign in:", "WarningMsg"), gui.row(buttons) }))
  end
  local file = state.last_file and vim.fn.fnamemodify(state.last_file, ":~:.")
  return gui.col({
    gap = 6,
    pad = 4,
    grow = true,
    header,
    gui.divider(),
    gui.col(body),
    file and gui.row({
      gap = 4,
      gui.button({
        label = "@" .. file,
        tooltip = state.include_file and "Sent with each prompt; click to leave it out"
          or "Click to send the current file with each prompt",
        hl = state.include_file and "Visual" or "Comment",
        on_click = function()
          state.include_file = not state.include_file
          render()
        end,
      }),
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
  local out = { status = state.status, agent = state.agent, session = state.session, entries = {} }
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
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  widget = gui.widget({
    id = "agent-panel",
    title = "Agent",
    icon = "\u{f0e6}",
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
    elseif sub and sub ~= "" then
      M.send(a.args)
    end
    widget:focus()
  end, {
    nargs = "*",
    complete = function()
      return { "new", "stop", "agent" }
    end,
    desc = "Focus the agent panel (new, stop, agent, or a prompt to send)",
  })
end

return M
