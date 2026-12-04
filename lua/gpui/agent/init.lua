-- An agent panel: chat with a coding agent that speaks the Agent Client
-- Protocol (Claude Code through claude-agent-acp, Gemini CLI, ...). Answers
-- stream in as Markdown; tool calls, plans and permission requests show
-- inline; the agent reads and edits files through Neovim, so it sees unsaved
-- changes and its edits land in open buffers. It also gets a summary of the
-- editor with each prompt (context.lua), Neovim's tools as an MCP server
-- (tools.lua, mcp/bridge.lua), and runs its commands through the panel
-- (terminal.lua).
--
-- Conversations are threads: several can run at once, they're kept between
-- runs (the agent keeps the conversation, store.lua where it ran), and a
-- thread can work in a git worktree of its own, shown in a tab page of its
-- own (worktree.lua).
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local acp = require("gpui.agent.acp")
local context = require("gpui.agent.context")
local terminal = require("gpui.agent.terminal")
local registry = require("gpui.agent.registry")
local store = require("gpui.agent.store")
local worktree = require("gpui.agent.worktree")

local M = {}

local say = require("gpui.message")

local config = {
  -- Agents by name. `cmd` is the command line; `env` extra environment.
  agents = {
    ["Claude Code"] = { cmd = { "claude-agent-acp" } },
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
  -- Threads in their own git worktree.
  worktree = {
    -- Where worktrees go, in the repository's main checkout.
    folder = ".worktrees",
    -- What new branches are called, before the name you give.
    branch_prefix = "agent/",
    -- Set up a new worktree: files git doesn't track to copy over from the
    -- main checkout (paths or globs, such as ".env"), and a shell command to
    -- run in it (such as "npm install").
    setup = { copy = {}, run = nil },
  },
  -- Where threads are kept (default: Neovim's data folder).
  store = nil,
}

local gui
local widget
local attention -- the status item for threads that wait on you
local tab_dot = false -- the panel's tab shows that a thread waits on you

-- The panel, whichever thread it shows.
local state = {
  view = "chat", -- chat | registry | history
  include_file = true,
  last_file = nil,
  include_selection = true,
  pinned = nil, -- lines given with :'<,'>AgentPanel: { buf, first, last }
  selection = nil, -- the visual selection's label, while there is one
  history_filter = "",
  history_all = false, -- every project's threads, not just this one's
  listed = {}, -- sessions the agent listed: sessionId -> { agent, sessionId, cwd, title, updatedAt }
  listing = false,
}

-- Running agents, by name: { client, caps, auth_methods, status, waiting }.
local agents = {}
-- Threads open in this Neovim, by id, and which thread has which session.
local threads = {}
local by_session = {}
local cur -- the thread the panel shows
local last_plain -- the last thread shown that isn't in a worktree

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

local update_attention

local function render_thread(T)
  if T == cur then
    render()
  end
end

local function add(T, entry)
  table.insert(T.entries, entry)
  render_thread(T)
  return entry
end

local function add_error(T, msg)
  add(T, { kind = "error", text = msg })
end

local function drop_models(T)
  for _, e in ipairs(T.entries) do
    if e.model then
      e.model:drop()
    end
  end
end

local function current_agent()
  return cur and cur.agent
end

---------------------------------------------------------------------------
-- Threads
---------------------------------------------------------------------------

math.randomseed(vim.uv.hrtime())

local function new_id()
  return ("%x-%06x"):format(os.time(), math.random(0, 0xffffff))
end

-- The project a directory belongs to: its repository's main checkout, so
-- the threads of all its worktrees go together.
local function project_of(dir)
  local info = worktree.info(dir)
  return info and info.main or vim.fs.normalize(dir)
end

local pick_agent

local function new_thread(opts)
  opts = opts or {}
  local T = {
    id = opts.id or new_id(),
    agent = opts.agent,
    cwd = opts.cwd or vim.fn.getcwd(),
    worktree = opts.worktree,
    title = opts.title,
    status = "idle", -- idle | starting | loading | running | auth | error
    entries = {},
    tools = {},
    queued = {},
    unread = false,
  }
  T.project = opts.project or project_of(T.cwd)
  threads[T.id] = T
  return T
end

-- A light copy of the conversation, for agents that can't reload one.
local function transcript(T)
  local out = {}
  for _, e in ipairs(T.entries) do
    local text = e.text or (e.model and e.model.text)
    if e.kind == "user" then
      table.insert(out, { kind = "user", text = text, file = e.file, selection = e.selection })
    elseif e.kind == "agent" or e.kind == "thought" or e.kind == "note" or e.kind == "error" then
      table.insert(out, { kind = e.kind, text = text })
    elseif e.kind == "tool" then
      table.insert(out, { kind = "tool", title = e.title, status = e.status, tool_kind = e.tool_kind,
        locations = e.locations })
    elseif e.kind == "plan" then
      table.insert(out, { kind = "plan", items = e.items })
    elseif e.kind == "permission" then
      table.insert(out, { kind = "note", text = e.title .. ": " .. (e.answer or "no answer") })
    end
  end
  return out
end

local function from_transcript(list)
  local out = {}
  for _, e in ipairs(list or {}) do
    if (e.kind == "agent" or e.kind == "thought") and gui then
      e.model = gui.text_model()
      e.model:set(e.text or "")
      e.text = nil
    end
    e.replayed = true
    table.insert(out, e)
  end
  return out
end

-- A save that fails mustn't stop what saved the thread (such as the prompt
-- that waits for a new session), but say so once per thread: it won't be
-- there after a restart.
local function save_failed(T, err)
  if T.save_warned then
    return
  end
  T.save_warned = true
  local which = T.title and ("agent thread %q"):format(T.title) or "the agent thread"
  say(
    "Agent",
    ("Couldn't save %s in %s, so it won't be there after a restart: %s"):format(
      which,
      store.dir(),
      tostring(err or "unknown error")
    ),
    vim.log.levels.WARN
  )
end

-- Record the thread, so other windows and later runs know it.
local function persist(T)
  if not T.session and not T.saved_session and not T.worktree then
    return -- nothing to come back to yet
  end
  local a = agents[T.agent]
  local caps = a and a.caps or {}
  local sc = caps.sessionCapabilities or {}
  local ok, rec, err = pcall(store.put, T.id, {
    agent = T.agent or vim.NIL,
    session = T.session or T.saved_session or vim.NIL,
    cwd = T.cwd,
    project = T.project,
    title = T.title or vim.NIL,
    updated = os.time(),
    worktree = T.worktree or vim.NIL,
    owner = vim.fn.getpid(),
    reload = a and (caps.loadSession and "load" or (sc.resume and "resume") or "none") or nil,
  })
  if not ok or err then
    save_failed(T, ok and err or rec)
  end
end

local function save(T)
  if T.session or T.saved_session or T.worktree then
    persist(T)
    if not T.readonly then
      local ok, saved, err = pcall(function()
        return store.save_transcript(T.id, transcript(T))
      end)
      if not ok or not saved then
        save_failed(T, ok and err or saved)
      end
    end
  end
end

-- Folders that get a label on buffer tabs: each worktree by its branch,
-- and the main checkouts they came from.
local function update_roots()
  if not gui or not gui.tabs or not gui.tabs.set_roots then
    return
  end
  local map = {}
  for _, T in pairs(threads) do
    if T.worktree then
      map[T.worktree.path] = T.worktree.branch
      if not map[T.worktree.root] then
        local info = worktree.info(T.worktree.root)
        map[T.worktree.root] = (info and info.branch) or vim.fs.basename(T.worktree.root)
      end
    end
  end
  gui.tabs.set_roots(map)
end

local opening_tab = false

-- A worktree thread's tab page: switch to it, opening it if needed.
local function goto_tab(T)
  if T.tab and vim.api.nvim_tabpage_is_valid(T.tab) then
    if vim.api.nvim_get_current_tabpage() ~= T.tab then
      vim.api.nvim_set_current_tabpage(T.tab)
    end
    return
  end
  if vim.fn.isdirectory(T.cwd) == 0 then
    return
  end
  opening_tab = true
  vim.cmd("tabnew")
  T.tab = vim.api.nvim_get_current_tabpage()
  -- The empty buffer goes away once a file is opened here.
  vim.bo.bufhidden = "wipe"
  vim.t.agent_panel_thread = T.id
  vim.t.neovim_gpui_label = T.worktree.branch
  vim.cmd.tcd(vim.fn.fnameescape(T.cwd))
  opening_tab = false
  update_roots()
  if gui.tabs and gui.tabs.refresh then
    gui.tabs.refresh()
  end
end

local last_plain_tab

-- Leave a worktree thread's tab page for the one used before it.
local function leave_worktree_tab()
  if not vim.t.agent_panel_thread then
    return
  end
  local target = last_plain_tab
  if not (target and vim.api.nvim_tabpage_is_valid(target)) then
    target = nil
    for _, tp in ipairs(vim.api.nvim_list_tabpages()) do
      if not vim.t[tp].agent_panel_thread then
        target = tp
        break
      end
    end
  end
  if target then
    vim.api.nvim_set_current_tabpage(target)
  end
end

local function refresh_changes(T)
  if T.worktree then
    T.changes = worktree.changes(T.worktree)
  end
end

--- Show a thread in the panel (and a worktree thread's tab page).
local function show(T, opts)
  opts = opts or {}
  if cur and cur ~= T and not cur.worktree then
    last_plain = cur
  end
  cur = T
  T.unread = false
  if not T.worktree then
    last_plain = T
  end
  state.view = "chat"
  if not opts.keep_tab then
    if T.worktree then
      goto_tab(T)
    else
      leave_worktree_tab()
    end
  end
  refresh_changes(T)
  update_attention()
  render()
end

-- Forget a thread in this Neovim (it stays in the store).
local function close(T)
  if T.session and agents[T.agent] then
    local a = agents[T.agent]
    if a.client and (a.caps.sessionCapabilities or {}).close then
      a.client:request("session/close", { sessionId = T.session })
    elseif a.client and T.status == "running" then
      a.client:notify("session/cancel", { sessionId = T.session })
    end
    terminal.kill_session(T.session)
  end
  for _, e in ipairs(T.entries) do
    if e.kind == "permission" and e.reply then
      e.reply({ outcome = { outcome = "cancelled" } })
      e.reply = nil
    end
  end
  if T.session then
    by_session[T.session] = nil
  end
  drop_models(T)
  if T.tab and vim.api.nvim_tabpage_is_valid(T.tab) and #vim.api.nvim_list_tabpages() > 1 then
    local nr = vim.api.nvim_tabpage_get_number(T.tab)
    pcall(vim.cmd, "tabclose! " .. nr)
  end
  threads[T.id] = nil
  if last_plain == T then
    last_plain = nil
  end
  if cur == T then
    cur = nil
  end
  update_roots()
end

-- Some thread to show: the last plain one, or a new one.
local function fallback()
  if last_plain and threads[last_plain.id] then
    return last_plain
  end
  for _, T in pairs(threads) do
    if not T.worktree then
      return T
    end
  end
  return new_thread({ agent = pick_agent and pick_agent() })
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
  local hunks = vim.text.diff(a, b, { result_type = "indices" }) or {}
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
local function stream(T, kind, text)
  local last = T.entries[#T.entries]
  if last and last.kind == kind and last.model then
    last.model:append(text)
    return
  end
  local model = gui.text_model()
  model:set(text)
  add(T, { kind = kind, model = model, replayed = T.replaying or nil })
  if T ~= cur and kind == "agent" then
    T.unread = true
  end
end

-- A prompt replayed by session/load: only what the user typed, not the
-- context the panel sent along.
local function replayed_user(T, content)
  if type(content) ~= "table" or content.type ~= "text" then
    return
  end
  local text = content.text or ""
  if text:find("^<editor%-state>") or text:find("^Selected in ") or text:find("^<earlier%-thread>") then
    return
  end
  local last = T.entries[#T.entries]
  if last and last.kind == "user" and last.replayed and not last.closed then
    last.text = last.text .. text
  else
    add(T, { kind = "user", text = text, replayed = true })
  end
  render_thread(T)
end

local function merge_tool(T, u)
  local e = T.tools[u.toolCallId]
  if not e then
    e = add(T, { kind = "tool", id = u.toolCallId, title = "Tool", status = "pending", replayed = T.replaying or nil })
    T.tools[u.toolCallId] = e
  end
  for _, field in ipairs({ "title", "status", "content", "locations", "rawInput" }) do
    if u[field] ~= nil then
      e[field] = u[field]
    end
  end
  if u.kind ~= nil then
    e.tool_kind = u.kind
  end
  render_thread(T)
  return e
end

local function on_update(params)
  local T = by_session[params.sessionId]
  if not T then
    return
  end
  local u = params.update or {}
  local kind = u.sessionUpdate
  if kind ~= "user_message_chunk" then
    -- The user's prompt ended where the agent's answer starts.
    local last = T.entries[#T.entries]
    if last and last.kind == "user" then
      last.closed = true
    end
  end
  if kind == "agent_message_chunk" then
    stream(T, "agent", text_of(u.content))
  elseif kind == "agent_thought_chunk" then
    stream(T, "thought", text_of(u.content))
  elseif kind == "user_message_chunk" then
    -- Only in a replay; our own prompts are already shown.
    if T.replaying then
      replayed_user(T, u.content)
    end
  elseif kind == "tool_call" or kind == "tool_call_update" then
    merge_tool(T, u)
  elseif kind == "plan" then
    -- One plan per prompt, updated in place.
    for i = #T.entries, 1, -1 do
      local e = T.entries[i]
      if e.kind == "user" then
        break
      elseif e.kind == "plan" then
        e.items = u.entries or {}
        return render_thread(T)
      end
    end
    add(T, { kind = "plan", items = u.entries or {} })
  elseif kind == "session_info_update" then
    if type(u.title) == "string" and u.title ~= "" then
      T.title = u.title
      persist(T)
      render()
    end
  end
end

local function waiting(T)
  for _, e in ipairs(T.entries) do
    if e.kind == "permission" and e.reply then
      return e
    end
  end
end

local function request_permission(params, reply)
  local T = by_session[params.sessionId]
  if not T then
    return reply({ outcome = { outcome = "cancelled" } })
  end
  local tc = params.toolCall or {}
  if tc.toolCallId then
    merge_tool(T, tc)
  end
  local title = tc.title or (T.tools[tc.toolCallId] and T.tools[tc.toolCallId].title) or "a tool"
  add(T, { kind = "permission", title = title, options = params.options or {}, reply = reply })
  if T == cur then
    if widget then
      widget:show()
    end
  else
    say("Agent", ("Agent thread %q is waiting for you: %s"):format(T.title or "Untitled", title), vim.log.levels.INFO)
  end
  update_attention()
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
  update_attention()
  render()
end

local function cancel_permissions(T)
  for _, e in ipairs(T.entries) do
    if e.kind == "permission" and e.reply then
      answer_permission(e, nil)
    end
  end
end

-- The status bar item that says a thread you aren't looking at waits on you.
update_attention = function()
  if not gui then
    return
  end
  local list = {}
  for _, T in pairs(threads) do
    if (T ~= cur or not (widget and widget.visible)) and waiting(T) then
      table.insert(list, T)
    end
  end
  -- A dot on the panel's tab too, for a dock that shows another tab.
  local dot = #list > 0
  if widget and tab_dot ~= dot then
    tab_dot = dot
    widget:update({ badge = dot, badge_hl = dot and "gui.warn" or false })
  end
  if #list == 0 then
    if attention then
      attention:remove()
      attention = nil
    end
    return
  end
  attention = attention or gui.status_item({ id = "agent" })
  local T = list[1]
  attention:set({
    icon = "lock",
    icon_hl = "gui.warn",
    text = #list == 1 and ((T.title or "Agent") .. " needs you") or (#list .. " agent threads need you"),
    hl = "gui.warn",
    tooltip = "An agent is waiting for permission. Click to go to it.",
    on_click = function()
      show(T)
      if widget then
        widget:focus()
      end
    end,
  })
end

---------------------------------------------------------------------------
-- Agent processes and sessions
---------------------------------------------------------------------------

pick_agent = function()
  if cur and cur.agent and config.agents[cur.agent] then
    return cur.agent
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

local function run_queued(T)
  local queued = T.queued
  T.queued = {}
  for _, fn in ipairs(queued) do
    fn()
  end
end

local function fail(T, msg)
  T.status = "error"
  T.queued = {}
  add_error(T, msg)
end

local function bind(T, session)
  if T.session and T.session ~= session then
    by_session[T.session] = nil
  end
  T.session = session
  T.saved_session = nil
  by_session[session] = T
end

local function stop_agent(name)
  local a = agents[name]
  agents[name] = nil
  if a and a.client then
    a.client:stop()
  end
end

local function start_client(name)
  local spec = config.agents[name]
  local client
  client = acp.start({
    cmd = spec.cmd,
    env = spec.env,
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
      local a = agents[name]
      if a and a.client == client then
        agents[name] = nil
      end
      for _, T in pairs(threads) do
        -- Only threads on this process (a new one may have started since).
        if T.client == client and (T.session or T.status ~= "idle") then
          local was = T.status
          if T.session then
            -- It can be picked up again when the agent restarts.
            by_session[T.session] = nil
            terminal.kill_session(T.session)
            T.saved_session, T.session = T.session, nil
          end
          cancel_permissions(T)
          T.replaying = nil
          if was ~= "idle" or code ~= 0 then
            local tail = vim.trim(stderr or ""):sub(-600)
            fail(T, ("%s exited (code %d)%s"):format(name, code,
              tail ~= "" and (":\n\n```\n" .. tail .. "\n```") or ""))
          end
          T.status = T.status == "error" and "error" or "idle"
        end
      end
      render()
    end,
  })
  return client
end

local function flush(a, err)
  local waiting_fns = a.waiting
  a.waiting = {}
  for _, fn in ipairs(waiting_fns) do
    if err then
      fn(nil, err)
    else
      fn(a)
    end
  end
end

--- Run `fn(agent)` once the agent `name` is running and initialized
--- (`fn(nil, err)` if it can't start).
local function agent_ready(name, fn)
  local a = agents[name]
  if a and a.client and not a.client.closed and a.status == "ready" then
    return fn(a)
  elseif a and a.status == "starting" then
    table.insert(a.waiting, fn)
    return
  end
  if not config.agents[name] then
    return fn(nil, ("%s isn't set up"):format(name))
  end
  a = { status = "starting", waiting = { fn }, caps = {}, auth_methods = {} }
  agents[name] = a
  local client, err = start_client(name)
  if not client then
    agents[name] = nil
    return flush(a, ("Could not start %s: %s"):format(name, err))
  end
  a.client = client
  client:request("initialize", {
    protocolVersion = 1,
    clientCapabilities = { fs = { readTextFile = true, writeTextFile = true }, terminal = config.terminal and true or false },
    clientInfo = { name = "neovim-gpui", title = "Neovim GPUI", version = "0.1" },
  }, function(res, err2)
    if err2 then
      a.status = "error"
      agents[name] = nil
      return flush(a, ("%s did not start: %s"):format(name, err2.message or vim.inspect(err2)))
    end
    a.auth_methods = (res and res.authMethods) or {}
    a.caps = (res and res.agentCapabilities) or {}
    a.status = "ready"
    flush(a)
  end)
end

M._agent_ready = agent_ready

local BRIDGE = vim.fs.normalize(
  vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h") .. "/mcp/bridge.lua"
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

local function mcp_servers(caps, cwd)
  local out = {}
  caps = (caps or {}).mcpCapabilities or {}
  if config.tools and vim.v.servername ~= "" and vim.uv.fs_stat(BRIDGE) then
    table.insert(out, {
      name = "neovim",
      command = vim.v.progpath,
      args = { "--clean", "--headless", "-l", BRIDGE, vim.v.servername, cwd or vim.fn.getcwd() },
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

M._mcp_servers = function(cwd)
  local a = cur and agents[cur.agent]
  return mcp_servers(a and a.caps, cwd)
end

-- Folders the agent may use besides the thread's: other tab pages' and
-- windows' (:tcd, :lcd), but not other threads' worktrees.
local function extra_dirs(T)
  if T.worktree then
    return {}
  end
  local skip = {}
  for _, other in pairs(threads) do
    if other.worktree then
      skip[other.worktree.path] = true
    end
  end
  local folder = "/" .. (config.worktree.folder or ".worktrees") .. "/"
  return vim.tbl_filter(function(d)
    if d == T.cwd then
      return false
    end
    for path in pairs(skip) do
      if d == path or vim.startswith(d, path .. "/") then
        return false
      end
    end
    return not d:find(folder, 1, true)
  end, context.extra_dirs())
end

local function new_session(T, a)
  local params = { cwd = T.cwd, mcpServers = mcp_servers(a.caps, T.cwd) }
  local extra = extra_dirs(T)
  if #extra > 0 then
    params.additionalDirectories = extra
  end
  T.last_summary = nil
  a.client:request("session/new", params, function(res, err)
    if err then
      if err.code == -32000 and #a.auth_methods > 0 then
        T.status = "auth"
        render_thread(T)
        return
      end
      return fail(T, "Could not start a session: " .. (err.message or vim.inspect(err)))
    end
    bind(T, res.sessionId)
    T.status = "idle"
    persist(T)
    run_queued(T)
    render_thread(T)
  end)
end

-- Reopen a thread's session: replayed by session/load, or picked up by
-- session/resume (the panel shows the saved copy), or, when the agent can do
-- neither, read-only.
local function open_session(T, a)
  local sc = a.caps.sessionCapabilities or {}
  local sid = T.saved_session
  local params = { sessionId = sid, cwd = T.cwd, mcpServers = mcp_servers(a.caps, T.cwd) }
  local function failed(why)
    by_session[sid] = nil
    T.replaying = nil
    T.status = "idle"
    T.queued = {}
    T.readonly = why
    if not T.from_store then
      drop_models(T)
      T.entries = from_transcript(store.load_transcript(T.id))
    end
    render_thread(T)
  end
  if a.caps.loadSession then
    T.status = "loading"
    drop_models(T)
    T.entries, T.tools = {}, {}
    T.replaying = true
    T.from_store = nil
    by_session[sid] = T
    render_thread(T)
    a.client:request("session/load", params, function(_, err)
      if err then
        return failed(("%s couldn't reopen this conversation: %s"):format(T.agent, err.message or "error"))
      end
      T.replaying = nil
      bind(T, sid)
      T.status = "idle"
      for _, e in ipairs(T.entries) do
        e.closed = true
      end
      persist(T)
      run_queued(T)
      render_thread(T)
    end)
  elseif sc.resume then
    T.status = "loading"
    render_thread(T)
    a.client:request("session/resume", params, function(_, err)
      if err then
        return failed(("%s couldn't reopen this conversation: %s"):format(T.agent, err.message or "error"))
      end
      bind(T, sid)
      T.status = "idle"
      persist(T)
      run_queued(T)
      render_thread(T)
    end)
  else
    failed(("%s can't reopen past conversations, so this one can only be read."):format(T.agent))
  end
end

--- Run `fn` once the thread has a session, starting the agent if needed.
local function with_session(T, fn)
  if T.session and T.client and not T.client.closed then
    return fn()
  end
  if T.readonly then
    return
  end
  table.insert(T.queued, fn)
  if T.status == "starting" or T.status == "auth" or T.status == "loading" then
    return
  end
  T.agent = T.agent or pick_agent()
  if not T.agent then
    T.queued = {}
    return fail(T,
      "No agent yet. Pick one from the registry with the download button above, "
        .. "or configure `agents` in `require('gpui.agent').setup()`."
    )
  end
  T.status = "starting"
  render_thread(T)
  agent_ready(T.agent, function(ready, err)
    if not ready then
      return fail(T, err)
    end
    T.client = ready.client
    if T.saved_session then
      open_session(T, ready)
    else
      new_session(T, ready)
    end
  end)
end

M._with_session = function(fn)
  return with_session(cur, fn)
end

--- Terminal sign-in: run the agent's login in a terminal tab, then start
--- it again.
local function terminal_auth(T, method)
  local spec = config.agents[T.agent] or {}
  local cmd = vim.list_extend(vim.deepcopy(spec.base or spec.cmd or {}), method.args or {})
  local env = vim.tbl_extend("force", spec.env or {}, method.env or {})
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
        stop_agent(T.agent)
        T.status = "idle"
        local queued = T.queued
        T.queued = {}
        for _, fn in ipairs(queued) do
          with_session(T, fn)
        end
        render()
      end)
    end,
  })
  vim.cmd("startinsert")
  gui.focus_editor()
end

local function authenticate(T, method)
  if method.type == "terminal" then
    return terminal_auth(T, method)
  end
  local a = agents[T.agent]
  if not a then
    return
  end
  T.client = a.client
  T.status = "starting"
  render()
  a.client:request("authenticate", { methodId = method.id }, function(_, err)
    if err then
      T.status = "auth"
      add_error(T, "Sign-in failed: " .. (err.message or ""))
      return
    end
    if T.saved_session then
      open_session(T, a)
    else
      new_session(T, a)
    end
  end)
end

---------------------------------------------------------------------------
-- Prompts
---------------------------------------------------------------------------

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

local function ensure_cur()
  if not cur then
    cur = fallback()
  end
  return cur
end

-- The start of a thread's conversation as text, to carry it into a new one.
local function seed_of(T)
  local parts = {}
  for _, e in ipairs(T.entries) do
    local text = e.text or (e.model and e.model.text)
    if e.kind == "user" and text then
      table.insert(parts, "User: " .. text)
    elseif e.kind == "agent" and text then
      table.insert(parts, "Agent: " .. text)
    elseif e.kind == "tool" then
      table.insert(parts, ("Tool: %s (%s)"):format(e.title or "tool", e.status or "?"))
    end
  end
  local s = table.concat(parts, "\n\n")
  if #s > 12000 then
    s = "…" .. s:sub(-12000)
  end
  return s
end

function M.send(text)
  text = vim.trim(text or "")
  if text == "" then
    return
  end
  local T = ensure_cur()
  if T.readonly then
    say("Agent", "This thread can only be read. Continue it in a new thread to keep going.", vim.log.levels.WARN)
    return
  end
  if T.status == "running" then
    say("Agent", "The agent is still working; stop it first", vim.log.levels.WARN)
    return
  end
  if not T.title then
    T.title = vim.split(text, "\n", { plain = true })[1]:sub(1, 60)
  end
  local prompt = { { type = "text", text = text } }
  if T.seed then
    table.insert(prompt, {
      type = "text",
      text = "<earlier-thread>\nThis continues an earlier conversation with the user:\n" .. T.seed .. "\n</earlier-thread>",
    })
    T.seed = nil
  end
  local caps = agents[T.agent] and agents[T.agent].caps or {}
  local embedded = (caps.promptCapabilities or {}).embeddedContext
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
  local summary
  if config.context then
    summary = context.summary({ selection = sel })
  end
  local file = state.include_file and state.last_file
  if file and vim.fn.filereadable(file) == 1 then
    table.insert(prompt, {
      type = "resource_link",
      uri = vim.uri_from_fname(file),
      name = vim.fn.fnamemodify(file, ":t"),
    })
  end
  add(T, {
    kind = "user",
    text = text,
    closed = true,
    file = file and vim.fn.fnamemodify(file, ":~:."),
    selection = sel and ("lines %d-%d"):format(sel.first, sel.last),
  })
  with_session(T, function()
    -- After the session starts: a new session starts without a summary.
    if summary and summary ~= T.last_summary then
      T.pending_summary = summary
      table.insert(prompt, 2, {
        type = "text",
        text = "<editor-state>\nThe user's Neovim, as of this message (only sent when it changes; "
          .. "the neovim MCP tools give more):\n" .. summary .. "\n</editor-state>",
      })
    end
    T.status = "running"
    render_thread(T)
    local session = T.session
    T.client:request("session/prompt", { sessionId = session, prompt = prompt }, function(res, err)
      if T.session ~= session then
        return
      end
      if not err and T.pending_summary then
        T.last_summary = T.pending_summary
      end
      T.pending_summary = nil
      T.status = "idle"
      if err then
        add_error(T, err.message or vim.inspect(err))
      elseif res and res.stopReason and res.stopReason ~= "end_turn" then
        add(T, { kind = "note", text = "Stopped: " .. res.stopReason:gsub("_", " ") })
      end
      if T ~= cur then
        T.unread = true
      end
      refresh_changes(T)
      save(T)
      render()
    end)
  end)
end

function M.stop()
  local T = cur
  if not T then
    return
  end
  local a = agents[T.agent]
  if T.status == "running" and a and a.client and T.session then
    a.client:notify("session/cancel", { sessionId = T.session })
  end
  cancel_permissions(T)
  if T.session then
    terminal.kill_session(T.session)
  end
end

---------------------------------------------------------------------------
-- Threads: new, switch, history
---------------------------------------------------------------------------

--- A new thread with the same agent, in the editor's working directory.
function M.new_thread(opts)
  opts = opts or {}
  local T = new_thread({ agent = opts.agent or current_agent() or pick_agent(), cwd = opts.cwd })
  T.seed = opts.seed
  show(T)
  return T
end

-- The old name.
function M.new_session()
  return M.new_thread()
end

--- Show a thread: one open here, or one from the store (reopening its
--- session, its worktree and the worktree's tab page).
function M.open(id)
  if threads[id] then
    return show(threads[id])
  end
  local rec = store.get(id)
  if not rec then
    -- A session the agent listed that this panel didn't start.
    local listed = state.listed[id]
    if not listed then
      return
    end
    rec = {
      id = new_id(),
      agent = listed.agent,
      session = listed.sessionId,
      cwd = listed.cwd,
      title = listed.title,
      project = project_of(listed.cwd),
    }
    store.put(rec.id, rec)
  end
  if store.alive(rec.owner) then
    say("Agent", "That thread is open in another window. Close it there to open it here.", vim.log.levels.WARN)
    return
  end
  local T = new_thread({
    id = rec.id,
    agent = rec.agent,
    cwd = rec.cwd,
    worktree = rec.worktree,
    title = rec.title,
    project = rec.project,
  })
  T.saved_session = rec.session
  T.entries = from_transcript(store.load_transcript(rec.id))
  T.from_store = true
  store.put(rec.id, { owner = vim.fn.getpid(), archived = vim.NIL })
  if rec.worktree then
    local ok, err = worktree.restore(rec.worktree)
    if not ok then
      T.readonly = "The worktree couldn't be put back: " .. (err or "?")
    end
  end
  if not T.readonly and not (rec.agent and config.agents[rec.agent]) then
    T.readonly = ("%s isn't set up any more, so this thread can only be read."):format(rec.agent or "Its agent")
  end
  show(T)
  if T.saved_session and not T.readonly then
    -- Reopen it now, so the conversation shows.
    with_session(T, function() end)
  elseif not T.saved_session and not T.readonly and #T.entries > 0 then
    T.readonly = "This thread never got a session from its agent."
  end
  render()
  return T
end

local function relative_time(t)
  if not t then
    return ""
  end
  local d = os.time() - t
  if d < 60 then
    return "now"
  elseif d < 3600 then
    return math.floor(d / 60) .. "m"
  elseif d < 86400 then
    return math.floor(d / 3600) .. "h"
  elseif d < 86400 * 30 then
    return math.floor(d / 86400) .. "d"
  end
  return os.date("%Y-%m-%d", t)
end

-- Threads for the switcher and the history: open ones and stored ones,
-- newest first, this project's only unless `all`.
local function thread_rows(all)
  local here = project_of(vim.fn.getcwd())
  local rows, seen = {}, {}
  local stored = store.all()
  local sessions = {}
  for id, rec in pairs(stored) do
    if rec.session then
      sessions[rec.session] = true
    end
    local T = threads[id]
    if all or (rec.project or project_of(rec.cwd or "")) == here or T then
      seen[id] = true
      table.insert(rows, {
        id = id,
        title = (T and T.title) or rec.title or "Untitled",
        updated = rec.updated or rec.created,
        agent = rec.agent,
        worktree = rec.worktree,
        archived = rec.archived and not T,
        live = T,
        elsewhere = not T and store.alive(rec.owner),
        reload = rec.reload,
      })
    end
  end
  for id, T in pairs(threads) do
    if not seen[id] and (#T.entries > 0 or T.worktree) then
      table.insert(rows, { id = id, title = T.title or "Untitled", updated = os.time(), agent = T.agent,
        worktree = T.worktree, live = T })
    end
  end
  for sid, l in pairs(state.listed) do
    if not sessions[sid] and not by_session[sid] and (all or project_of(l.cwd) == here) then
      local t
      if type(l.updatedAt) == "string" then
        local y, mo, dd, h, mi, s = l.updatedAt:match("^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)")
        if y then
          t = os.time({ year = y, month = mo, day = dd, hour = h, min = mi, sec = s })
        end
      end
      table.insert(rows, { id = sid, title = l.title or "Untitled", updated = t, agent = l.agent, listed = true })
    end
  end
  table.sort(rows, function(a, b)
    if (a.archived or false) ~= (b.archived or false) then
      return not a.archived
    end
    return (a.updated or 0) > (b.updated or 0)
  end)
  return rows
end

M._thread_rows = thread_rows

-- The sessions the agent knows for this project (some started outside the
-- panel, in the agent's own CLI), for the history.
local function list_sessions()
  local name = current_agent() or pick_agent()
  if not name or state.listing then
    return
  end
  state.listing = true
  agent_ready(name, function(a)
    if not a or not (a.caps.sessionCapabilities or {}).list then
      state.listing = false
      return render()
    end
    -- The agent matches cwd exactly, so ask for each checkout of the repo.
    local dirs = { [vim.fn.getcwd()] = true }
    local here = project_of(vim.fn.getcwd())
    dirs[here] = true
    for _, rec in pairs(store.all()) do
      if rec.worktree and rec.project == here then
        dirs[rec.cwd] = true
      end
    end
    local pending = vim.tbl_count(dirs)
    for dir in pairs(dirs) do
      a.client:request("session/list", { cwd = dir }, function(res)
        for _, s in ipairs(res and res.sessions or {}) do
          if s.sessionId then
            state.listed[s.sessionId] = vim.tbl_extend("force", s, { agent = name })
          end
        end
        pending = pending - 1
        if pending == 0 then
          state.listing = false
          render()
        end
      end)
    end
  end)
end

--- The history of threads, in the panel.
function M.history()
  state.view = "history"
  list_sessions()
  render()
  if widget then
    widget:show()
  end
end

--- Pick a thread from a list.
function M.switch()
  local rows = {}
  for _, r in ipairs(thread_rows(false)) do
    if not r.archived and #rows < 15 then
      table.insert(rows, r)
    end
  end
  local items = {}
  for _, r in ipairs(rows) do
    table.insert(items, { row = r })
  end
  table.insert(items, { action = "new", label = "New thread" })
  table.insert(items, { action = "worktree", label = "New thread in a worktree…" })
  if cur and #cur.entries > 0 then
    table.insert(items, { action = "continue", label = "Continue this thread in a worktree…" })
  end
  table.insert(items, { action = "history", label = "All threads…" })
  vim.ui.select(items, {
    prompt = "Agent threads",
    format_item = function(item)
      if item.action then
        return item.label
      end
      local r = item.row
      local marks = {}
      if r.live and waiting(r.live) then
        table.insert(marks, "waiting for you")
      elseif r.live and r.live.status == "running" then
        table.insert(marks, "working")
      elseif r.elsewhere then
        table.insert(marks, "in another window")
      end
      if r.worktree then
        table.insert(marks, r.worktree.branch)
      end
      return (r.live == cur and "● " or "") .. r.title .. (#marks > 0 and ("  (" .. table.concat(marks, ", ") .. ")") or "")
    end,
  }, function(item)
    if not item then
      return
    elseif item.action == "new" then
      M.new_thread()
    elseif item.action == "worktree" then
      M.new_worktree_thread()
    elseif item.action == "continue" then
      M.new_worktree_thread({ seed = seed_of(cur) })
    elseif item.action == "history" then
      M.history()
    else
      M.open(item.row.id)
    end
  end)
end

function M.rename(id, title)
  local function apply(t)
    t = vim.trim(t or "")
    if t == "" then
      return
    end
    local T = threads[id]
    if T then
      T.title = t
      local a = agents[T.agent]
      if T.session and a and (a.caps.sessionCapabilities or {}).title then
        a.client:request("session/set_title", { sessionId = T.session, title = t })
      end
    end
    if store.get(id) then
      store.put(id, { title = t })
    end
    render()
  end
  if title then
    return apply(title)
  end
  local T = threads[id]
  local rec = store.get(id)
  vim.ui.input({ prompt = "Rename thread", default = (T and T.title) or (rec and rec.title) or "" }, apply)
end

---------------------------------------------------------------------------
-- Worktree threads
---------------------------------------------------------------------------

local function start_worktree_thread(opts)
  local wt, err = worktree.create({
    dir = vim.fn.getcwd(),
    branch = opts.branch,
    carry = opts.carry,
    folder = config.worktree.folder,
  })
  if not wt then
    say("Agent", "Couldn't make the worktree: " .. err, vim.log.levels.ERROR)
    return nil, err
  end
  local T = new_thread({
    agent = current_agent() or pick_agent(),
    cwd = wt.cwd,
    worktree = { path = wt.path, branch = wt.branch, base = wt.base, root = wt.root },
  })
  T.seed = opts.seed
  if opts.seed then
    T.title = (cur and cur.title) and ("Continued: " .. cur.title) or nil
  end
  persist(T)
  show(T)
  if wt.carry_error then
    add(T, { kind = "note", text = "Your uncommitted changes didn't apply cleanly: " .. wt.carry_error })
  end
  local setup = config.worktree.setup or {}
  if (setup.copy and #setup.copy > 0) or (setup.run and setup.run ~= "") then
    local e = add(T, { kind = "setup", running = true, text = "" })
    worktree.setup(wt, setup, function(ok, out)
      e.running, e.ok, e.text = false, ok, out
      refresh_changes(T)
      render()
    end)
  end
  if widget then
    -- A new thread: type its first prompt.
    widget:focus({ insert = true })
  end
  return T
end

--- Start a thread in a new git worktree on its own branch, in a tab page of
--- its own. `opts`: branch, carry (bring uncommitted changes); asks for
--- what isn't given.
function M.new_worktree_thread(opts)
  opts = opts or {}
  local info = worktree.info(vim.fn.getcwd())
  if not info then
    say("Agent", "Worktree threads need a git repository, and this folder isn't in one.", vim.log.levels.WARN)
    return
  end
  if opts.branch then
    return start_worktree_thread(opts)
  end
  local default = (config.worktree.branch_prefix or "") .. os.date("%m%d-%H%M")
  vim.ui.input({ prompt = "Branch for the new worktree", default = default }, function(branch)
    branch = vim.trim(branch or "")
    if branch == "" then
      return
    end
    opts.branch = branch
    if opts.carry ~= nil or not worktree.dirty(info.top) then
      return start_worktree_thread(opts)
    end
    local base = info.branch or "HEAD"
    vim.ui.select({ "clean", "carry" }, {
      prompt = "You have uncommitted changes",
      format_item = function(c)
        return c == "clean" and ("Start clean from " .. base) or ("Start from " .. base .. " with my uncommitted changes")
      end,
    }, function(choice)
      if choice then
        opts.carry = choice == "carry"
        start_worktree_thread(opts)
      end
    end)
  end)
end

-- What the thread changed, in a diff buffer in its tab page.
function M.review(id)
  local T = threads[id or (cur and cur.id)]
  if not T or not T.worktree then
    return
  end
  goto_tab(T)
  local diff = worktree.diff(T.worktree)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false,
    diff ~= "" and vim.split(diff, "\n", { plain = true }) or { "No changes yet." })
  pcall(vim.api.nvim_buf_set_name, buf, "agent://changes/" .. T.worktree.branch .. "/" .. buf)
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].modifiable = false
  vim.bo[buf].filetype = "diff"
  vim.cmd("botright sbuffer " .. buf)
  gui.focus_editor()
end

function M.commit(id, message)
  local T = threads[id or (cur and cur.id)]
  if not T or not T.worktree then
    return
  end
  local function go(msg)
    msg = vim.trim(msg or "")
    if msg == "" then
      return
    end
    vim.cmd("silent! wall")
    local ok, err = worktree.commit(T.worktree, msg)
    if ok then
      add(T, { kind = "note", text = "Committed on " .. T.worktree.branch .. ": " .. msg })
    else
      add_error(T, "Commit failed: " .. (err or "?"))
    end
    refresh_changes(T)
    render()
  end
  if message then
    return go(message)
  end
  vim.ui.input({ prompt = "Commit message", default = T.title or "" }, go)
end

function M.merge(id, confirmed)
  local T = threads[id or (cur and cur.id)]
  if not T or not T.worktree then
    return
  end
  local wt = T.worktree
  local function go()
    vim.cmd("silent! wall")
    local ok, out = worktree.merge(wt)
    if ok then
      add(T, { kind = "note", text = ("Merged %s into %s. Archive the thread to remove its worktree."):format(wt.branch, wt.base) })
      vim.cmd("checktime")
    else
      add_error(T, out)
    end
    refresh_changes(T)
    render()
  end
  if confirmed then
    return go()
  end
  vim.ui.select({ "merge", "cancel" }, {
    prompt = ("Merge %s into %s?"):format(wt.branch, wt.base),
    format_item = function(c)
      return c == "merge" and ("Merge into " .. wt.base .. " in " .. vim.fn.fnamemodify(wt.root, ":~")) or "Cancel"
    end,
  }, function(c)
    if c == "merge" then
      go()
    end
  end)
end

---------------------------------------------------------------------------
-- Archive and delete
---------------------------------------------------------------------------

local function after_close()
  if not cur then
    show(fallback())
  else
    render()
  end
end

--- Put a thread away: it leaves this window and the switcher but stays in
--- the history. A worktree thread's worktree comes off disk if nothing in
--- it would be lost (the branch stays, and reopening puts it back).
--- `opts.dirty`: "commit" or "keep", for a worktree with uncommitted work.
function M.archive(id, opts)
  opts = opts or {}
  id = id or (cur and cur.id)
  local T = threads[id]
  local rec = store.get(id)
  local wt = (T and T.worktree) or (rec and rec.worktree)
  local function finish(dirty)
    if T then
      save(T)
      close(T)
    end
    local remove_wt = wt and vim.fn.isdirectory(wt.path) == 1
    if remove_wt and dirty == "commit" then
      local ok, err = worktree.commit(wt, "WIP: " .. ((T and T.title) or (rec and rec.title) or "agent thread"))
      if not ok then
        say("Agent", "Couldn't commit the worktree's changes, so it stays: " .. (err or "?"), vim.log.levels.WARN)
        remove_wt = false
      end
    elseif dirty == "keep" then
      remove_wt = false
    end
    if remove_wt then
      local ok, err = worktree.remove(wt)
      if not ok then
        say("Agent", "The worktree stays: " .. (err or "?"), vim.log.levels.WARN)
      end
    end
    if store.get(id) then
      store.put(id, { archived = true, owner = vim.NIL })
    end
    after_close()
  end
  if wt and vim.fn.isdirectory(wt.path) == 1 and worktree.dirty(wt.path) and not opts.dirty then
    vim.ui.select({ "commit", "keep" }, {
      prompt = "The worktree has uncommitted changes",
      format_item = function(c)
        return c == "commit" and ("Commit them on " .. wt.branch .. " and remove the worktree")
          or "Keep the worktree as it is"
      end,
    }, function(c)
      if c then
        finish(c)
      end
    end)
  else
    finish(opts.dirty)
  end
end

--- Delete a thread for good: the agent's session, the saved copy, and a
--- worktree thread's worktree and branch. Asks first unless `confirmed`.
function M.delete(id, confirmed)
  id = id or (cur and cur.id)
  local T = threads[id]
  local rec = store.get(id)
  local wt = (T and T.worktree) or (rec and rec.worktree)
  local title = (T and T.title) or (rec and rec.title) or "Untitled"
  local agent = (T and T.agent) or (rec and rec.agent)
  local session = (T and (T.session or T.saved_session)) or (rec and rec.session)
  local function go()
    if T then
      close(T)
    end
    local a = agents[agent]
    if session and a and a.client and (a.caps.sessionCapabilities or {}).delete then
      a.client:request("session/delete", { sessionId = session })
    end
    if wt then
      worktree.remove(wt, true)
      worktree.delete_branch(wt, true)
    end
    store.remove(id)
    state.listed[session or ""] = nil
    after_close()
  end
  if confirmed then
    return go()
  end
  local what = ("Delete %q"):format(title)
  if wt then
    local unmerged = not worktree.merged(wt)
    local dirty = vim.fn.isdirectory(wt.path) == 1 and worktree.dirty(wt.path)
    what = what .. ", its worktree" .. (dirty and " with uncommitted changes" or "")
      .. " and its branch " .. wt.branch .. (unmerged and " (not merged)" or "")
  end
  vim.ui.select({ "delete", "cancel" }, {
    prompt = what .. "? This can't be undone.",
    format_item = function(c)
      return c == "delete" and "Delete" or "Cancel"
    end,
  }, function(c)
    if c == "delete" then
      go()
    end
  end)
end

--- Use another agent from now on: in the current thread if it hasn't
--- started, else in a new one.
function M.use_agent(name)
  if not config.agents[name] then
    return
  end
  registry.select(name)
  state.view = "chat"
  local T = ensure_cur()
  if T.agent == name then
    return render()
  end
  if T.session or T.saved_session or #T.entries > 0 then
    M.new_thread({ agent = name })
  else
    T.agent = name
  end
  render()
end

---------------------------------------------------------------------------
-- The registry
---------------------------------------------------------------------------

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
      say("Agent", err, vim.log.levels.ERROR)
      return render()
    end
    reg.error = nil
    add_installed(entry)
    M.use_agent(entry.name)
  end)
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

-- In the window the user was editing; the editor gets the keyboard only
-- from the keyboard, not on a click.
local function open_location(loc, focus)
  gui.open_location(loc.path, loc.line, nil, { focus = focus })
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
      elseif e.replayed then
        table.insert(rows, gui.text("The command's output wasn't kept.", "gui.muted", { size = "small" }))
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
        on_click = function(args)
          open_location(loc, args.via == "key")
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
          current_agent() == have.name and gui.badge({ text = "In use", hl = "gui.ok" })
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
      gui.text("Agent registry", "gui.fg", { grow = true }),
      gui.button({ icon = "refresh-cw", tooltip = "Refresh", on_click = load_registry }),
    }),
    gui.input({
      key = "registry-filter",
      placeholder = "Search agents",
      autofocus = true,
      clear_on_submit = false,
      on_change = function(text)
        reg.filter = text
        render()
      end,
    }),
    gui.divider(),
    gui.col(rows),
  })
end

function M.uninstall(id)
  for name, a in pairs(config.agents) do
    if a.registry_id == id then
      stop_agent(name)
      if cur and cur.agent == name then
        cur.agent = nil
      end
      config.agents[name] = nil
    end
  end
  registry.uninstall(id)
  render()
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
      gui.text(e.text or ""),
    })
  elseif e.kind == "agent" then
    return gui.markdown({ model = e.model })
  elseif e.kind == "thought" then
    return gui.section({ id = "thought-" .. i, title = "Thinking", collapsed = true, gui.markdown({ model = e.model }) })
  elseif e.kind == "tool" then
    return tool_view(e)
  elseif e.kind == "plan" then
    local rows = { gap = 2, gui.text("Plan", "gui.muted", { size = "small" }) }
    for _, item in ipairs(e.items or {}) do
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
    -- Alt+A allows and Alt+R rejects (the first option of each kind), so
    -- the prompt can be answered without leaving the input.
    local keyed = {}
    for _, option in ipairs(e.options) do
      local allow = (option.kind or ""):match("^allow")
      local kind = allow and "allow" or ((option.kind or ""):match("^reject") and "reject")
      local key
      if kind and not keyed[kind] then
        keyed[kind] = true
        key = kind == "allow" and "<M-a>" or "<M-r>"
      end
      table.insert(buttons, gui.button({
        label = option.name,
        hl = allow and "gui.primary" or nil,
        key = key,
        -- The keyboard is in the prompt, where `?` types: show the key.
        show_key = key ~= nil,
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
  elseif e.kind == "setup" then
    return gui.col({
      gap = 4,
      pad = 8,
      surface = "outline",
      gui.row({
        gap = 6,
        e.running and gui.spinner() or gui.icon(e.ok and "circle-check" or "circle-x", e.ok and "gui.ok" or "gui.error"),
        gui.text(e.running and "Setting up the worktree…" or (e.ok and "Worktree set up" or "Worktree setup failed"),
          nil, { grow = true }),
      }),
      (e.text or "") ~= "" and gui.col({
        surface = "sunken",
        pad = 6,
        gui.text(e.text, "gui.muted", { mono = true, size = "small" }),
      }) or nil,
    })
  elseif e.kind == "note" then
    return gui.text(e.text, "gui.muted")
  elseif e.kind == "error" then
    return gui.markdown({ model = e.model or (function()
      e.model = gui.text_model()
      e.model:set(e.text or "")
      return e.model
    end)() })
  end
end

-- The worktree's state under the conversation, with what to do with it.
local function worktree_bar(T)
  local wt = T.worktree
  local ch = T.changes
  local text
  if not ch then
    text = "Worktree removed"
  else
    local n = #ch.committed + #ch.uncommitted
    if n == 0 then
      text = "No changes against " .. wt.base
    else
      local parts = {}
      if #ch.committed > 0 then
        table.insert(parts, #ch.committed .. " committed")
      end
      if #ch.uncommitted > 0 then
        table.insert(parts, #ch.uncommitted .. " uncommitted")
      end
      text = table.concat(parts, ", ") .. " against " .. wt.base
    end
  end
  return gui.col({
    gap = 4,
    pad = 6,
    surface = "sunken",
    gui.row({
      gap = 6,
      gui.icon("git-branch", "gui.accent"),
      gui.text(wt.branch, "gui.fg", { wrap = false }),
      gui.text(text, "gui.muted", { size = "small", grow = true }),
    }),
    gui.row({
      gap = 4,
      gui.button({ label = "Review", icon = "file-diff", tooltip = "Show the diff in this thread's tab page",
        on_click = function()
          M.review(T.id)
        end }),
      ch and #ch.uncommitted > 0 and gui.button({ label = "Commit", icon = "git-commit-horizontal",
        tooltip = "Commit everything in the worktree on " .. wt.branch,
        on_click = function()
          M.commit(T.id)
        end }) or nil,
      ch and #ch.committed > 0 and gui.button({ label = "Merge", icon = "git-merge",
        tooltip = "Merge " .. wt.branch .. " into " .. wt.base .. " in the main checkout",
        on_click = function()
          M.merge(T.id)
        end }) or nil,
      gui.spacer(),
      gui.button({ icon = "archive", tooltip = "Archive: close the thread and remove the worktree (the branch stays)",
        on_click = function()
          M.archive(T.id)
        end }),
    }),
  })
end

local function readonly_bar(T)
  return gui.col({
    gap = 6,
    pad = 8,
    surface = "outline",
    gui.row({
      gap = 6,
      gui.icon("triangle-alert", "gui.warn"),
      gui.text(T.readonly, nil, { grow = true }),
    }),
    gui.row({
      gap = 4,
      gui.button({ label = "Continue in a new thread", icon = "plus", hl = "gui.primary", on_click = function()
        local seed = seed_of(T)
        local nt = M.new_thread({ cwd = vim.fn.isdirectory(T.cwd) == 1 and not T.worktree and T.cwd or nil, seed = seed })
        nt.title = T.title and ("Continued: " .. T.title) or nil
        render()
      end }),
      gui.button({ label = "Delete", icon = "trash-2", on_click = function()
        M.delete(T.id)
      end }),
    }),
  })
end

local function short_title(s, n)
  if vim.fn.strchars(s) <= n then
    return s
  end
  return vim.fn.strcharpart(s, 0, n - 1) .. "…"
end

local history_models

local function history_view()
  if not history_models then
    history_models = { open = gui.list_model(), archived = gui.list_model() }
  end
  local filter = vim.trim(state.history_filter):lower()
  local items = { open = {}, archived = {} }
  for _, r in ipairs(thread_rows(state.history_all)) do
    if filter == "" or r.title:lower():find(filter, 1, true) then
      local marks = {}
      local badge
      if r.live and waiting(r.live) then
        badge = { { "waiting", "gui.warn" } }
      elseif r.live and r.live.status == "running" then
        badge = { { "working", "gui.info" } }
      elseif r.elsewhere then
        table.insert(marks, "other window")
      elseif r.reload == "none" then
        table.insert(marks, "read only")
      end
      if r.worktree then
        table.insert(marks, r.worktree.branch)
      end
      if r.listed then
        table.insert(marks, "from " .. (r.agent or "the agent"))
      end
      table.insert(marks, relative_time(r.updated))
      table.insert(items[r.archived and "archived" or "open"], {
        key = r.id,
        text = r.title,
        desc = table.concat(marks, " · "),
        icon = r.worktree and "git-branch" or (r.live == cur and "circle-dot" or "message-square"),
        icon_hl = (r.live == cur and "gui.accent") or (r.live and "gui.fg") or "gui.muted",
        badge = badge,
        tooltip = table.concat(vim.tbl_filter(function(x)
          return x ~= false
        end, {
          r.agent and ("Agent: " .. r.agent) or false,
          r.worktree and ("Worktree: " .. vim.fn.fnamemodify(r.worktree.path, ":~")) or false,
          r.elsewhere and "Open in another window" or false,
          r.live and "Open in this window" or false,
        }), "\n"),
        listed = r.listed,
      })
    end
  end
  history_models.open:set(items.open)
  history_models.archived:set(items.archived)
  local menu = {
    { label = "Rename", on_click = function(item)
      M.rename(item.key)
    end },
    { label = "Archive", on_click = function(item)
      M.archive(item.key)
    end },
    { label = "Delete", on_click = function(item)
      M.delete(item.key)
    end },
  }
  local function open(item)
    M.open(item.key)
  end
  return gui.col({
    gap = 6,
    pad = 4,
    grow = true,
    gui.row({
      gap = 6,
      gui.button({ icon = "arrow-left", tooltip = "Back to the thread", on_click = function()
        state.view = "chat"
        render()
      end }),
      gui.text("Threads", "gui.fg", { grow = true }),
      state.listing and gui.spinner() or nil,
      gui.button({
        label = state.history_all and "All projects" or "This project",
        icon = "folder",
        tooltip = "Show this project's threads or every project's",
        on_click = function()
          state.history_all = not state.history_all
          render()
        end,
      }),
    }),
    gui.input({
      key = "history-filter",
      placeholder = "Search threads",
      autofocus = true,
      clear_on_submit = false,
      on_change = function(text)
        state.history_filter = text
        render()
      end,
    }),
    gui.divider(),
    gui.list({
      model = history_models.open,
      on_open = open,
      menu = menu,
      empty = state.listing and "Looking for threads…"
        or (filter ~= "" and "No threads match." or "No threads yet in this project."),
    }),
    #items.archived > 0 and gui.section({
      id = "agent-archived",
      title = "Archived",
      collapsed = true,
      gui.list({
        model = history_models.archived,
        on_open = open,
        menu = { menu[1], menu[3] },
      }),
    }) or nil,
    gui.text("Right-click a thread to rename, archive or delete it.", "gui.muted", { size = "small" }),
  })
end

local function view()
  if state.view == "registry" then
    return registry_view()
  elseif state.view == "history" then
    return history_view()
  end
  local T = ensure_cur()
  local has_agent = (T.agent or pick_agent()) ~= nil
  local name = T.agent or pick_agent() or "Choose an agent"
  local busy = T.status == "running" or T.status == "starting" or T.status == "loading"
  local others_waiting = 0
  for _, o in pairs(threads) do
    if o ~= T and waiting(o) then
      others_waiting = others_waiting + 1
    end
  end
  local header = gui.row({
    gap = 4,
    gui.button({
      label = short_title(T.title or "Untitled thread", 22),
      icon = T.worktree and "git-branch" or "chevron-down",
      tooltip = "Switch thread",
      on_click = M.switch,
    }),
    others_waiting > 0 and gui.badge({ text = tostring(others_waiting), hl = "gui.warn" }) or nil,
    gui.spacer(),
    T.status == "running" and gui.button({ icon = "square", tooltip = "Stop", on_click = M.stop }) or nil,
    -- Ctrl chords, so they work from the prompt too.
    gui.button({ icon = "history", tooltip = "All threads", key = "<C-t>", on_click = function()
      M.history()
    end }),
    gui.button({ icon = "plus", tooltip = "New thread", key = "<C-n>", on_click = function()
      M.new_thread()
    end }),
  })
  -- Where a plain thread works, when that isn't where the editor is.
  local here = vim.fs.normalize(vim.fn.getcwd())
  local where = not T.worktree and vim.fs.normalize(T.cwd) ~= here and vim.fn.fnamemodify(T.cwd, ":~") or nil
  local subheader = gui.row({
    gap = 6,
    gui.button({
      label = name,
      icon = "bot",
      tooltip = "Switch agent",
      on_click = M.pick_agent,
    }),
    busy and gui.spinner() or nil,
    busy and gui.text(T.status == "starting" and "Starting…" or (T.status == "loading" and "Opening…" or "Working…"),
      "gui.muted", { wrap = false }) or nil,
    gui.spacer(),
    where and gui.text(where, "gui.muted", { size = "small", wrap = false }) or nil,
    config.registry and gui.button({ icon = "download", tooltip = "Get more agents", on_click = M.browse }) or nil,
    gui.button({ icon = "git-fork", tooltip = "New thread in a git worktree, on a branch of its own", on_click = function()
      M.new_worktree_thread()
    end }),
  })
  local body = { gap = 10, scroll = true, follow = true, grow = true, pad = 2 }
  if #T.entries == 0 and not pick_agent() then
    table.insert(body, gui.text("No agent yet. Pick one from the ACP Registry to get started.", "gui.muted"))
    if config.registry then
      table.insert(body, gui.row({ gui.button({ label = "Browse agents", icon = "download", on_click = M.browse }) }))
    end
  elseif #T.entries == 0 and T.status ~= "loading" then
    table.insert(body, gui.text(
      T.worktree and ("Ask " .. name .. " to work on " .. T.worktree.branch
        .. ". It works in its own checkout, so your files stay as they are until you merge.")
        or ("Ask " .. name .. " about this project. It can read and edit files, and asks before running tools."),
      "gui.muted"
    ))
  end
  for i, e in ipairs(T.entries) do
    local v = entry_view(e, i)
    if v then
      table.insert(body, v)
    end
  end
  if T.status == "auth" then
    local buttons = { gap = 4 }
    local a = agents[T.agent]
    for _, m in ipairs(a and a.auth_methods or {}) do
      table.insert(buttons, gui.button({ label = m.name or m.id, tooltip = m.description, on_click = function()
        authenticate(T, m)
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
    subheader,
    gui.divider(),
    gui.col(body),
    T.readonly and readonly_bar(T) or nil,
    T.worktree and worktree_bar(T) or nil,
    not T.readonly and (file or state.selection) and gui.row({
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
    not T.readonly and gui.input({
      key = "prompt-" .. T.id,
      multiline = true,
      autofocus = true,
      placeholder = has_agent and ("Ask " .. name .. " (Enter sends, Shift+Enter for a new line)")
        or "Choose an agent above to start",
      on_submit = M.send,
    }) or nil,
  })
end

---------------------------------------------------------------------------

--- For tests: what the panel holds.
function M._state()
  local T = cur or {}
  local a = agents[T.agent]
  local out = {
    status = T.status,
    agent = T.agent,
    session = T.session,
    thread = T.id,
    title = T.title,
    cwd = T.cwd,
    readonly = T.readonly,
    worktree = T.worktree,
    changes = T.changes,
    view = state.view,
    caps = a and a.caps,
    registry = { loading = reg.loading, error = reg.error, count = reg.agents and #reg.agents, busy = reg.busy },
    entries = {},
    threads = {},
  }
  for _, e in ipairs(T.entries or {}) do
    table.insert(out.entries, {
      kind = e.kind,
      text = e.text or (e.model and e.model.text),
      title = e.title,
      status = e.status,
      replayed = e.replayed,
      answered = e.kind == "permission" and e.reply == nil or nil,
      options = e.options and vim.tbl_map(function(o)
        return o.optionId
      end, e.options),
    })
  end
  for id, t in pairs(threads) do
    out.threads[id] = { title = t.title, status = t.status, session = t.session, waiting = waiting(t) ~= nil,
      unread = t.unread, worktree = t.worktree and t.worktree.branch, tab = t.tab }
  end
  return out
end

--- For tests: what happens when Neovim quits, without quitting: every
--- thread saved and closed, every agent stopped.
function M._forget_all()
  for _, T in pairs(threads) do
    save(T)
    if store.get(T.id) then
      store.put(T.id, { owner = vim.NIL })
    end
  end
  for _, T in pairs(threads) do
    close(T)
  end
  for name in pairs(agents) do
    stop_agent(name)
  end
  cur, last_plain = nil, nil
  state.listed = {}
  render()
end

--- For tests: answer the open permission request (of the shown thread, or
--- of thread `id`).
function M._answer(option_id, id)
  local T = id and threads[id] or cur
  for _, e in ipairs(T and T.entries or {}) do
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
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.agent.setup", config, opts, {
      -- Agents by name, any you like.
      agents = "table",
      agent = "string",
      store = "string",
      registry = { "string", "boolean" },
    })
  end
  opts = opts or {}
  if opts.agents then
    config.agents = opts.agents
    opts.agents = nil
  end
  config = vim.tbl_deep_extend("force", config, opts)
  if config.store then
    store.set_dir(config.store)
  end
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
    id = "agent",
    title = "Agent",
    icon = "message-square",
    render = view,
    on_show = function()
      update_attention()
    end,
    on_hide = function()
      update_attention()
    end,
  })
  local group = vim.api.nvim_create_augroup("gpui.agent", { clear = true })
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
  -- A worktree thread's tab page and the thread go together: entering the
  -- tab page shows its thread, leaving it for another shows a plain one.
  vim.api.nvim_create_autocmd("TabEnter", {
    group = group,
    callback = function()
      if opening_tab then
        return
      end
      local id = vim.t.agent_panel_thread
      if id and threads[id] then
        if cur ~= threads[id] then
          show(threads[id], { keep_tab = true })
        end
      else
        last_plain_tab = vim.api.nvim_get_current_tabpage()
        if cur and cur.worktree then
          show(fallback(), { keep_tab = true })
        end
      end
    end,
  })
  vim.api.nvim_create_autocmd("TabClosed", {
    group = group,
    callback = function()
      for _, T in pairs(threads) do
        if T.tab and not vim.api.nvim_tabpage_is_valid(T.tab) then
          T.tab = nil
        end
      end
    end,
  })
  -- Keep a worktree thread's change count current as files are written.
  vim.api.nvim_create_autocmd({ "BufWritePost", "FocusGained" }, {
    group = group,
    callback = function()
      if cur and cur.worktree then
        refresh_changes(cur)
        render()
      end
    end,
  })
  vim.api.nvim_create_autocmd("VimLeavePre", {
    group = group,
    callback = function()
      for _, T in pairs(threads) do
        save(T)
        if store.get(T.id) then
          store.put(T.id, { owner = vim.NIL })
        end
      end
      for _, a in pairs(agents) do
        if a.client then
          a.client:stop()
        end
      end
    end,
  })
  local function rest_or_nil(rest)
    return rest ~= "" and rest or nil
  end
  -- Each one then focuses the panel.
  local subs = {
    new = function()
      M.new_thread()
    end,
    worktree = function(a)
      M.new_worktree_thread({ branch = a.fargs[2] })
    end,
    threads = function()
      M.history()
    end,
    rename = function(_, rest)
      M.rename(ensure_cur().id, rest_or_nil(rest))
    end,
    archive = function()
      M.archive()
    end,
    delete = function()
      M.delete()
    end,
    commit = function(_, rest)
      M.commit(nil, rest_or_nil(rest))
    end,
    merge = function()
      M.merge()
    end,
    stop = function()
      M.stop()
    end,
    agent = function()
      M.pick_agent()
    end,
    browse = function()
      M.browse()
    end,
  }
  for name, fn in pairs(subs) do
    subs[name] = function(a, rest)
      fn(a, rest)
      widget:focus()
    end
  end
  -- These pick something first, and leave the focus to what they open.
  subs.switch = function()
    return M.switch()
  end
  subs.review = function()
    return M.review()
  end
  require("gpui.panel_command")("AgentPanel", {
    title = "Agent",
    widget = widget,
    -- :AgentPanel starts typing a prompt (Insert mode); :Gpui focus agent
    -- lands in Normal mode.
    focus = function()
      widget:focus({ insert = true })
    end,
    -- :'<,'>AgentPanel: send these lines with the next prompt.
    bare = function(a)
      if a.range > 0 then
        state.pinned = { buf = vim.api.nvim_get_current_buf(), first = a.line1, last = a.line2 }
        state.include_selection = true
        refresh_selection()
      end
    end,
    subs = subs,
    -- Anything else is a prompt to send.
    fallback = function(a)
      M.send(a.args)
      widget:focus({ insert = true })
    end,
    range = true,
    desc = "Agent panel: focus it, or new, worktree, threads, switch, rename, archive, delete, review, commit, merge, "
      .. "stop, agent, browse, toggle, close, or a prompt to send; with a range, attach those lines",
  })
end

return M
