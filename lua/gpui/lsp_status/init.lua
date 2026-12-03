-- Language servers: what's running and what it's doing. A status bar item
-- shows a server's progress while it works ("rust_analyzer: Indexing
-- 412/1830") and the current file's servers when they're idle; click it for
-- a panel with every server by root folder (restart, stop, details) and the
-- tail of the LSP log.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api
local uv = vim.uv

local config = {
  -- The status bar item (false for none), and where it goes.
  status = true,
  -- Redraw at most this often (ms) while servers report progress.
  throttle = 100,
  -- The servers' share of the panel, beside the log when the dock is wide
  -- and above it when it's narrow (until you drag the divider).
  split_ratio = 0.4,
  -- The log file to show, by default vim.lsp.log.get_filename().
  log_path = nil,
  -- Lines of the log kept in the panel, and how much of the file's end is
  -- read when the panel opens (bytes): the log can be huge.
  max_log_lines = 500,
  max_log_bytes = 128 * 1024,
  -- How often (ms) the log file and the list of servers are checked while
  -- the panel shows.
  poll = 1000,
  -- Lines longer than this are cut in the panel (a debug log can hold
  -- whole documents on one line).
  max_log_line_bytes = 2000,
}

-- Options' old names, which still work with a warning (gui.check_opts).
local RENAMED = {
  log_bytes = "max_log_bytes",
  log_line_max = "max_log_line_bytes",
  log_lines = "max_log_lines",
  max_log_line = "max_log_line_bytes",
}

local gui -- require("neovim_gpui")
local widget
local tree -- tree model of roots and their servers
local log -- log model
local details -- text model (Markdown)
local status -- status item

-- Every server we've seen, by key (name and root). Exited ones stay until
-- they're restarted or dismissed, so you can see why they went.
--   { key, name, root, id, config, bufs = { [buf] = true }, state =
--     "starting"|"running"|"stopping"|"exited"|"stopped", code, signal,
--     progress = { [token] = { title, message, percentage } }, order = { tokens } }
local servers = {}
local by_id = {} -- client id -> key
local view = "log" -- "log" | "details"
local selected -- key of the selected server row
local throttle_timer, throttled = nil, false
local poll_timer
local tail = { offset = 0, reading = false, path = nil }

local function plural(n, one, many)
  return n .. " " .. (n == 1 and one or many)
end

local function short_path(p)
  if not p or p == "" then
    return ""
  end
  return vim.fn.fnamemodify(p, ":~")
end

---------------------------------------------------------------------------
-- Tracking servers
---------------------------------------------------------------------------

local function key_for(name, root)
  return "c\31" .. name .. "\31" .. (root or "")
end

local function root_of(client)
  if client.root_dir and client.root_dir ~= "" then
    return client.root_dir
  end
  local wf = client.workspace_folders
  if type(wf) == "table" and wf[1] and wf[1].name then
    return wf[1].name
  end
  return nil
end

local schedule_render

local function on_exit(code, signal, id)
  vim.schedule(function()
    local key = by_id[id]
    local s = key and servers[key]
    if not s or s.id ~= id then
      return
    end
    s.code, s.signal = code, signal
    s.progress, s.order = {}, {}
    -- A stop we asked for (or SIGTERM) is "stopped"; anything else exited.
    if s.state == "stopping" or (code == 0 and (signal == 0 or signal == 15)) then
      s.state = "stopped"
    else
      s.state = "exited"
    end
    if s.restart then
      local again = s.restart
      s.restart = nil
      again()
    end
    schedule_render()
  end)
end

-- Learn about a client: note its root and buffers, and hook its exit so we
-- know the exit code (Neovim forgets the client when it exits).
local function track(client)
  local known = by_id[client.id] and servers[by_id[client.id]]
  if known and known.id ~= client.id then
    -- An old client of a server that has started again since.
    return { bufs = {}, last_bufs = {}, progress = {}, order = {} }
  end
  local root = root_of(client)
  local key = by_id[client.id] or key_for(client.name, root)
  local s = servers[key]
  if s and s.id ~= client.id then
    local other = s.id and vim.lsp.get_client_by_id(s.id)
    if other and not other:is_stopped() then
      -- Two live clients with one name and root: tell them apart.
      key = key .. "\31" .. client.id
      s = servers[key]
    end
  end
  if not s then
    s = { key = key, name = client.name, root = root, progress = {}, order = {} }
    servers[key] = s
  end
  if s.id ~= client.id then
    -- A new client for the same server (restarted): it starts afresh.
    s.id = client.id
    s.code, s.signal = nil, nil
    s.progress, s.order = {}, {}
    if s.state ~= "stopping" then
      s.state = nil
    end
  end
  s.config = client.config
  s.bufs = {}
  -- The buffers to start it again for: those it had when it went.
  s.last_bufs = s.last_bufs or {}
  for buf in pairs(client.attached_buffers or {}) do
    s.bufs[buf] = true
    s.last_bufs[buf] = true
  end
  if s.state ~= "stopping" then
    s.state = client:is_stopped() and "stopped" or (client.initialized and "running" or "starting")
  end
  by_id[client.id] = key
  -- Neovim forgets a client when it exits; to say why it went, add to its
  -- exit callbacks (a private field: without it, exits show as "stopped").
  local cbs = rawget(client, "_on_exit_cbs")
  if type(cbs) == "table" and s.hooked ~= client.id then
    s.hooked = client.id
    -- The list may be the config's own on_exit: don't add to that.
    if cbs == client.config.on_exit then
      cbs = vim.list_extend({}, cbs)
      client._on_exit_cbs = cbs
    end
    table.insert(cbs, on_exit)
  end
  return s
end

-- Look at every client again (cheap): new ones, and ones that went without
-- us hearing the exit.
local function scan()
  local live = {}
  for _, client in ipairs(vim.lsp.get_clients({ _uninitialized = true })) do
    live[client.id] = true
    track(client)
  end
  for _, s in pairs(servers) do
    if (s.state == "running" or s.state == "starting") and not live[s.id] then
      s.state = "stopped"
      s.progress, s.order = {}, {}
    end
  end
end

-- What a server's progress says, briefly: "Indexing 412/1830".
local function progress_text(s)
  local token = s.order[#s.order]
  local p = token and s.progress[token]
  if not p then
    return nil
  end
  local parts = {}
  if p.title and p.title ~= "" then
    parts[#parts + 1] = p.title
  end
  if p.message and p.message ~= "" then
    parts[#parts + 1] = p.message
  end
  if p.percentage and not (p.message and p.message:find("%d")) then
    parts[#parts + 1] = ("%d%%"):format(p.percentage)
  end
  local text = table.concat(parts, " ")
  if text == "" then
    text = "working"
  end
  return text
end

local function on_progress(args)
  local data = args.data or {}
  local params = data.params or {}
  local value = params.value
  local client = vim.lsp.get_client_by_id(data.client_id)
  if not client or type(value) ~= "table" then
    return
  end
  local s = track(client)
  local token = tostring(params.token)
  if value.kind == "end" then
    s.progress[token] = nil
    for i, tk in ipairs(s.order) do
      if tk == token then
        table.remove(s.order, i)
        break
      end
    end
  else
    local p = s.progress[token]
    if not p then
      p = {}
      s.progress[token] = p
      s.order[#s.order + 1] = token
    end
    p.title = value.title or p.title
    if value.message ~= nil then
      p.message = value.message
    end
    if value.percentage ~= nil then
      p.percentage = value.percentage
    end
  end
  schedule_render()
end

local function busy(s)
  return (s.state == "running" or s.state == "starting") and (s.state == "starting" or #s.order > 0)
end

local function sorted_servers()
  local list = vim.tbl_values(servers)
  table.sort(list, function(a, b)
    if (a.root or "") ~= (b.root or "") then
      return (a.root or "\255") < (b.root or "\255")
    end
    if a.name ~= b.name then
      return a.name < b.name
    end
    return (a.id or 0) < (b.id or 0)
  end)
  return list
end

---------------------------------------------------------------------------
-- Acting on servers
---------------------------------------------------------------------------

local function live_client(s)
  local c = s and s.id and vim.lsp.get_client_by_id(s.id)
  if c and not c:is_stopped() then
    return c
  end
end

local actions = {}

function actions.stop(key)
  local s = servers[key]
  local c = live_client(s)
  if not c then
    return
  end
  s.state = "stopping"
  c:stop()
  -- A server that ignores shutdown gets killed.
  vim.defer_fn(function()
    if not c:is_stopped() then
      c:stop(true)
    end
  end, 3000)
  schedule_render()
end

function actions.restart(key)
  local s = servers[key]
  if not s or not s.config then
    return
  end
  local cfg = s.config
  local function start()
    local bufs = {}
    for buf in pairs(s.last_bufs or {}) do
      if api.nvim_buf_is_valid(buf) and api.nvim_buf_is_loaded(buf) then
        bufs[#bufs + 1] = buf
      end
    end
    table.sort(bufs)
    if #bufs == 0 then
      say("Language servers", s.name .. " had no open buffers to restart for", vim.log.levels.WARN)
      return
    end
    s.state = "starting"
    s.code, s.signal = nil, nil
    for _, buf in ipairs(bufs) do
      local ok, id = pcall(vim.lsp.start, cfg, { bufnr = buf })
      if not ok then
        say("Language servers", "Couldn't restart " .. s.name .. ": " .. tostring(id), vim.log.levels.ERROR)
        s.state = "exited"
        break
      end
      if id then
        local c = vim.lsp.get_client_by_id(id)
        if c then
          track(c)
        end
      end
    end
    schedule_render()
  end
  local c = live_client(s)
  if c then
    s.state = "stopping"
    s.restart = start
    c:stop()
    vim.defer_fn(function()
      if not c:is_stopped() then
        c:stop(true)
      end
    end, 3000)
    schedule_render()
  else
    start()
  end
end

function actions.dismiss(key)
  local s = servers[key]
  if s and not live_client(s) then
    servers[key] = nil
    if s.id then
      by_id[s.id] = nil
    end
    if selected == key then
      selected = nil
    end
    schedule_render()
  end
end

M.actions = actions

---------------------------------------------------------------------------
-- Details (like :checkhealth vim.lsp, for one server)
---------------------------------------------------------------------------

local function code(s)
  s = tostring(s):gsub("`", "'")
  return "`" .. s .. "`"
end

local function details_md(s)
  if not s then
    return "*Select a server to see its details.*"
  end
  local c = live_client(s) or (s.id and vim.lsp.get_client_by_id(s.id))
  local cfg = s.config or {}
  local out = { "## " .. s.name, "" }
  local function field(name, value)
    if value ~= nil and value ~= "" then
      out[#out + 1] = "- **" .. name .. ":** " .. value
    end
  end
  local st = s.state
  if busy(s) and st == "running" then
    st = "working: " .. (progress_text(s) or "")
  elseif st == "exited" then
    st = "exited with code " .. tostring(s.code) .. ((s.signal or 0) ~= 0 and (", signal " .. s.signal) or "")
  end
  field("State", st)
  field("Client id", s.id and tostring(s.id))
  if c and c.server_info then
    field("Server", (c.server_info.name or "") .. (c.server_info.version and (" " .. c.server_info.version) or ""))
  end
  field("Root", s.root and code(short_path(s.root)) or "none (single file)")
  if c and type(c.workspace_folders) == "table" and #c.workspace_folders > 1 then
    local names = {}
    for _, f in ipairs(c.workspace_folders) do
      names[#names + 1] = code(short_path(f.name))
    end
    field("Workspace folders", table.concat(names, ", "))
  end
  if type(cfg.cmd) == "table" then
    field("Command", code(table.concat(cfg.cmd, " ")))
  elseif type(cfg.cmd) == "function" then
    field("Command", "a Lua function")
  end
  if type(cfg.filetypes) == "table" then
    field("Filetypes", table.concat(cfg.filetypes, ", "))
  end
  if c then
    field("Position encoding", c.offset_encoding)
  end
  local bufs = {}
  for buf in pairs((c and c.attached_buffers) or s.bufs or {}) do
    if api.nvim_buf_is_valid(buf) then
      local name = api.nvim_buf_get_name(buf)
      bufs[#bufs + 1] = code(name ~= "" and vim.fn.fnamemodify(name, ":~:.") or ("buffer " .. buf))
    end
  end
  table.sort(bufs)
  field("Buffers", #bufs > 0 and table.concat(bufs, ", ") or "none")
  if c and type(c.server_capabilities) == "table" then
    local caps = {}
    for k, v in pairs(c.server_capabilities) do
      if v and v ~= vim.NIL and k:match("Provider$") then
        caps[#caps + 1] = k:gsub("Provider$", "")
      end
    end
    table.sort(caps)
    if #caps > 0 then
      out[#out + 1] = ""
      out[#out + 1] = "**Capabilities:** " .. table.concat(caps, ", ")
    end
  end
  if type(cfg.settings) == "table" and next(cfg.settings) then
    local ok, json = pcall(vim.json.encode, cfg.settings)
    if ok then
      if #json > 4000 then
        json = json:sub(1, 4000) .. "..."
      end
      out[#out + 1] = ""
      out[#out + 1] = "**Settings:**"
      out[#out + 1] = ""
      out[#out + 1] = "```json"
      out[#out + 1] = json
      out[#out + 1] = "```"
    end
  end
  return table.concat(out, "\n")
end

---------------------------------------------------------------------------
-- The LSP log
---------------------------------------------------------------------------

local level_colour = {
  ERROR = "\27[31m",
  WARN = "\27[33m",
  INFO = "\27[36m",
  DEBUG = "\27[2m",
  TRACE = "\27[2m",
  START = "\27[2m",
}

local function colour(text)
  local lines = vim.split(text, "\n", { plain = true })
  for i, line in ipairs(lines) do
    if #line > config.max_log_line_bytes then
      line = line:sub(1, config.max_log_line_bytes) .. " \u{2026}"
    end
    local tag = line:match("^%[(%u+)%]")
    if tag and level_colour[tag] then
      line = level_colour[tag] .. "[" .. tag .. "]\27[0m" .. line:sub(#tag + 3)
    end
    lines[i] = line
  end
  return table.concat(lines, "\n")
end

local function log_path()
  return config.log_path or vim.lsp.log.get_filename()
end

-- Read bytes [from, to) of the log without blocking, then on_done(text).
local function read_range(path, from, to, on_done)
  uv.fs_open(path, "r", 438, function(err, fd)
    if err or not fd then
      return vim.schedule(function()
        on_done(nil)
      end)
    end
    uv.fs_read(fd, to - from, from, function(rerr, data)
      uv.fs_close(fd)
      vim.schedule(function()
        on_done(not rerr and data or nil)
      end)
    end)
  end)
end

-- Catch up with the log file: the last max_log_bytes when we start (or after
-- it was truncated), then whatever was added.
local function poll_log()
  if tail.reading or view ~= "log" then
    return
  end
  local path = log_path()
  tail.reading = true
  uv.fs_stat(path, function(err, st)
    if err or not st then
      tail.reading = false
      vim.schedule(function()
        if tail.path ~= path or tail.offset > 0 then
          tail.path, tail.offset = path, 0
          log:clear()
        end
      end)
      return
    end
    local size = st.size
    local from = tail.offset
    local fresh = tail.path ~= path or size < from or size - from > config.max_log_bytes * 4
    if fresh then
      from = math.max(0, size - config.max_log_bytes)
    end
    if not fresh and size == from then
      tail.reading = false
      return
    end
    read_range(path, from, size, function(data)
      tail.reading = false
      if not data then
        return
      end
      tail.offset = from + #data
      if fresh then
        log:clear()
        if from > 0 then
          -- Start at a whole line.
          data = data:gsub("^[^\n]*\n", "", 1)
        end
        -- Only the last max_log_lines lines (the model would drop the rest).
        local starts, at = {}, 1
        while at do
          starts[#starts + 1] = at
          at = data:find("\n", at, true)
          at = at and at + 1 or nil
          if at and at > #data then
            break
          end
        end
        if #starts > config.max_log_lines then
          data = data:sub(starts[#starts - config.max_log_lines + 1])
        end
        tail.path = path
      end
      if data ~= "" then
        log:append(colour(data))
      end
    end)
  end)
end

M._poll_log = poll_log

---------------------------------------------------------------------------
-- Drawing
---------------------------------------------------------------------------

local function row_for(s)
  local item = {
    key = s.key,
    text = s.name,
    kind = "server",
  }
  local nbufs = vim.tbl_count(s.bufs or {})
  if s.state == "exited" then
    item.icon, item.icon_hl = "circle-x", "gui.error"
    item.desc = "exited with code " .. tostring(s.code) .. ((s.signal or 0) ~= 0 and (", signal " .. s.signal) or "")
    item.actions = { "restart", "info", "dismiss" }
  elseif s.state == "stopped" then
    item.icon, item.icon_hl = "circle-stop", "gui.muted"
    item.desc = "stopped"
    item.actions = { "restart", "info", "dismiss" }
  elseif s.state == "stopping" then
    item.icon, item.busy = "server", true
    item.desc = s.restart and "restarting" or "stopping"
    item.actions = { "info" }
  elseif s.state == "starting" then
    item.icon, item.busy = "server", true
    item.desc = "starting"
    item.actions = { "stop", "info" }
  elseif #s.order > 0 then
    item.icon, item.busy = "server", true
    item.desc = progress_text(s)
    item.actions = { "restart", "stop", "info" }
  else
    item.icon, item.icon_hl = "circle-check", "gui.ok"
    item.desc = "ready \u{b7} " .. plural(nbufs, "buffer", "buffers")
    item.actions = { "restart", "stop", "info" }
  end
  local c = live_client(s)
  if c and c.server_info and c.server_info.version then
    item.badge = { { tostring(c.server_info.version), "gui.muted", mono = true } }
  end
  item.tooltip = s.name .. (s.id and (" (client " .. s.id .. ")") or "") .. "\n" .. (s.root and short_path(s.root) or "No root folder")
  return item
end

local function build_tree()
  local roots, order = {}, {}
  for _, s in ipairs(sorted_servers()) do
    local rk = "r\31" .. (s.root or "")
    if not roots[rk] then
      roots[rk] = {
        key = rk,
        text = s.root and vim.fs.basename(s.root) or "No root folder",
        desc = s.root and vim.fn.fnamemodify(s.root, ":~:h") or "single files",
        icon = "folder",
        icon_hl = "gui.muted",
        tooltip = s.root and short_path(s.root) or "Servers started without a root folder",
        expanded = true,
        actions = {},
        kind = "root",
        children = {},
      }
      order[#order + 1] = roots[rk]
    end
    table.insert(roots[rk].children, row_for(s))
  end
  return order
end

local function status_content()
  local list = sorted_servers()
  if #list == 0 then
    return {}
  end
  -- neovim-gpui shows servers' progress in its own status item (unless
  -- g:neovim_gpui.lsp_progress is false): don't say it twice.
  local gpui = vim.g.neovim_gpui
  local progress_elsewhere = not (type(gpui) == "table" and gpui.lsp_progress == false)
  local cur = api.nvim_get_current_buf()
  local tip = {}
  local working, failed = {}, {}
  local here = {}
  local running = 0
  for _, s in ipairs(list) do
    local line
    if busy(s) then
      line = s.name .. ": " .. (s.state == "starting" and "starting" or progress_text(s))
      if s.state == "starting" or not progress_elsewhere then
        working[#working + 1] = s
      end
    elseif s.state == "exited" then
      line = s.name .. ": exited with code " .. tostring(s.code)
      failed[#failed + 1] = s
    elseif s.state == "stopped" then
      line = s.name .. ": stopped"
    else
      line = s.name .. ": ready"
    end
    if s.state == "running" or s.state == "starting" then
      running = running + 1
      if s.bufs and s.bufs[cur] then
        here[#here + 1] = s.name
      end
    end
    tip[#tip + 1] = line
  end
  local shown = widget and widget.visible
  tip[#tip + 1] = "Click to " .. (shown and "hide" or "show") .. " Language servers"
  local content = { tooltip = table.concat(tip, "\n"), on_click = function()
    M.toggle()
  end }
  if #working > 0 then
    local s = working[#working]
    local text = s.name .. ": " .. (s.state == "starting" and "starting" or progress_text(s))
    if #text > 60 then
      text = text:sub(1, 59) .. "\u{2026}"
    end
    if #working > 1 then
      text = text .. " (+" .. (#working - 1) .. ")"
    end
    content.icon, content.busy = "server", true
    content.text = text
  elseif #failed > 0 then
    content.icon, content.icon_hl = "circle-x", "gui.error"
    content.text = #failed == 1 and (failed[1].name .. " exited") or plural(#failed, "server exited", "servers exited")
  elseif running == 0 then
    content.icon, content.icon_hl = "server", "gui.muted"
  else
    content.icon, content.icon_hl = "server", "gui.muted"
    content.text = #here > 0 and table.concat(here, ", ") or nil
  end
  return content
end

local function update_status()
  if status then
    status:set(status_content())
  end
end

local render

local function level_select()
  local names = { "TRACE", "DEBUG", "INFO", "WARN", "ERROR", "OFF" }
  local items = {}
  for _, n in ipairs(names) do
    items[#items + 1] = { value = vim.log.levels[n], label = n:sub(1, 1) .. n:sub(2):lower() }
  end
  return gui.select({
    items = items,
    value = vim.lsp.log.get_level(),
    tooltip = "What the LSP log records",
    key = "L",
    on_change = function(level)
      vim.lsp.log.set_level(level)
      render()
    end,
  })
end

render = function()
  if not widget or not widget.visible then
    return
  end
  local any = next(servers) ~= nil
  local list
  if any then
    list = gui.tree({
      model = tree,
      grow = true,
      on_select = function(args)
        if args.item and args.item.kind == "server" then
          selected = args.key
          if view == "details" then
            details:set(details_md(servers[selected]))
          end
        end
      end,
      on_open = function(args)
        if args.item and args.item.kind == "server" then
          selected = args.key
          view = "details"
          details:set(details_md(servers[selected]))
          render()
        end
      end,
      row_actions = {
        { id = "restart", icon = "rotate-cw", label = "Restart", key = "r", on_click = function(a) actions.restart(a.key) end },
        { id = "stop", icon = "circle-stop", label = "Stop", key = "s", on_click = function(a) actions.stop(a.key) end },
        {
          id = "info",
          icon = "info",
          label = "Details",
          key = "i",
          on_click = function(a)
            selected = a.key
            view = "details"
            details:set(details_md(servers[selected]))
            render()
          end,
        },
        { id = "dismiss", icon = "x", label = "Dismiss", key = "x", on_click = function(a) actions.dismiss(a.key) end },
      },
      menu = function(args)
        if not args.item or args.item.kind ~= "server" then
          return {}
        end
        local s = servers[args.key]
        local live = live_client(s) ~= nil
        return {
          { label = "Restart", icon = "rotate-cw", key = "r", on_click = function(a) actions.restart(a.key) end },
          { label = "Stop", icon = "circle-stop", key = "s", disabled = not live, on_click = function(a) actions.stop(a.key) end },
          { label = "Details", icon = "info", key = "i", on_click = function(a)
            selected = a.key
            view = "details"
            details:set(details_md(servers[selected]))
            render()
          end },
          { label = "Dismiss", icon = "x", key = "x", disabled = live, on_click = function(a) actions.dismiss(a.key) end },
        }
      end,
    })
  else
    list = gui.col({
      grow = true,
      align = "center",
      justify = "center",
      gap = 6,
      pad = 16,
      gui.icon("server", "gui.muted"),
      gui.text("No language servers running. Open a file a server is set up for (:help lsp-quickstart)", "gui.muted"),
    })
  end
  local lower
  if view == "details" then
    lower = gui.col({
      grow = true,
      scroll = true,
      pad = 8,
      gui.markdown({ model = details }),
    })
  else
    lower = gui.col({
      grow = true,
      pad = 4,
      gui.log({ model = log, empty = "Nothing logged at this level yet (" .. short_path(log_path()) .. ")" }),
    })
  end
  -- Servers beside the log (or above it in a narrow dock): a split, so a
  -- couple of servers don't take half the panel, and the user can resize it.
  widget:set(gui.split({
    id = "servers",
    ratio = config.split_ratio,
    min_size = 160,
    first = list,
    second = gui.col({
      grow = true,
      gui.row({
        pad = 4,
        gap = 6,
        wrap = true,
        gui.select({
          segmented = true,
          value = view,
          key = "v",
          tooltip = "Show the log or the selected server's details",
          items = {
            { value = "log", label = "Log" },
            { value = "details", label = "Details" },
          },
          on_change = function(v)
            view = v
            if v == "details" then
              details:set(details_md(servers[selected or ""]))
            else
              poll_log()
            end
            render()
          end,
        }),
        gui.spacer(),
        view == "log" and level_select(),
        view == "log" and gui.button({
          icon = "file-text",
          tooltip = "Open the log file",
          key = "O",
          on_click = function()
            gui.open_location(log_path(), math.huge)
          end,
        }),
      }),
      lower,
    }),
  }))
end

local function refresh_now()
  scan()
  update_status()
  if widget and widget.visible then
    tree:set(build_tree())
    if view == "details" and selected then
      details:set(details_md(servers[selected]))
    end
    render()
  end
end

-- Redraw soon, at most once per `throttle` ms: progress can arrive many
-- times a second.
schedule_render = function()
  if throttled then
    return
  end
  throttled = true
  throttle_timer = throttle_timer or uv.new_timer()
  throttle_timer:start(config.throttle, 0, function()
    vim.schedule(function()
      throttled = false
      refresh_now()
    end)
  end)
end

M.refresh = refresh_now

local function start_polling()
  poll_timer = poll_timer or uv.new_timer()
  poll_timer:start(0, config.poll, function()
    vim.schedule(function()
      if not widget or not widget.visible then
        poll_timer:stop()
        return
      end
      local before = vim.tbl_count(by_id)
      scan()
      if vim.tbl_count(by_id) ~= before then
        refresh_now()
      end
      poll_log()
    end)
  end)
end

---------------------------------------------------------------------------
-- Setup
---------------------------------------------------------------------------

function M.focus()
  if widget then
    widget:focus()
  end
end

function M.toggle()
  if not widget then
    return
  end
  if widget.visible then
    widget:hide()
  else
    widget:show()
  end
end

-- For tests.
function M._state()
  return { servers = servers, view = view, selected = selected, tail = tail }, tree, log, details
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    local _, moved = gpui.check_opts("gpui.lsp_status.setup", config, opts, { log_path = "string" }, RENAMED)
    opts = moved
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  tree = gui.tree_model()
  log = gui.log_model({
    max_lines = config.max_log_lines,
    -- The log names Neovim's own files by shortened paths ("...m/lsp/
    -- client.lua:579"): open only locations that exist.
    on_link = function(args)
      if args.abs then
        gui.open_location(args.abs, args.line, args.col)
      end
    end,
  })
  details = gui.text_model()
  widget = gui.widget({
    id = "lsp-status",
    title = "Language servers",
    icon = "server",
    on_show = function()
      refresh_now()
      start_polling()
    end,
    on_hide = function()
      if poll_timer then
        poll_timer:stop()
      end
      update_status()
    end,
  })
  if config.status then
    status = gui.status_item({ id = "lsp-status" })
  end
  scan()
  update_status()

  local group = api.nvim_create_augroup("gpui.lsp_status", { clear = true })
  api.nvim_create_autocmd("LspProgress", { group = group, callback = on_progress })
  api.nvim_create_autocmd({ "LspAttach", "LspDetach" }, {
    group = group,
    callback = function(args)
      local c = args.data and vim.lsp.get_client_by_id(args.data.client_id)
      if c then
        local s = track(c)
        if args.event == "LspDetach" then
          -- The client still lists the buffer while LspDetach runs. A
          -- buffer detached from a running server isn't one to restart it
          -- for; one it had when it stopped is.
          s.bufs[args.buf] = nil
          if not c:is_stopped() and s.state ~= "stopping" then
            s.last_bufs[args.buf] = nil
          end
        end
      end
      schedule_render()
    end,
  })
  api.nvim_create_autocmd("BufEnter", {
    group = group,
    callback = function()
      update_status()
    end,
  })

  local function show_view(name)
    return function()
      view = name
      if name == "details" then
        details:set(details_md(servers[selected or ""]))
      end
      widget:focus()
      render()
    end
  end
  local function each_server(what)
    return function(o)
      local name = o.fargs[2]
      local n = 0
      for key, s in pairs(servers) do
        if (name == nil or s.name == name) and (what == "restart" or live_client(s)) then
          local cur = api.nvim_get_current_buf()
          if name ~= nil or s.bufs[cur] or (what == "restart" and s.last_bufs[cur]) then
            actions[what](key)
            n = n + 1
          end
        end
      end
      if n == 0 then
        say("Language servers", "No language server " .. (name and ("named " .. name) or "for this buffer") .. " to " .. what, vim.log.levels.WARN)
      end
    end
  end
  require("gpui.panel_command")("LspStatus", {
    title = "Language servers",
    widget = widget,
    subs = {
      toggle = M.toggle,
      log = show_view("log"),
      details = show_view("details"),
      restart = each_server("restart"),
      stop = each_server("stop"),
    },
    -- After restart or stop: a server's name.
    complete = function(lead)
      local names = {}
      for _, s in pairs(servers) do
        names[s.name] = true
      end
      return vim.tbl_filter(function(s)
        return s:find(lead, 1, true) == 1
      end, vim.tbl_keys(names))
    end,
    desc = "Language servers: focus the panel, or toggle, close, log, details, restart or stop a server",
  })
end

return M
