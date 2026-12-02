-- Progress messages (Neovim 0.12, `:help progress-message`) in one status
-- bar item: any plugin that calls nvim_echo with kind = "progress" shows up
-- there with a spinner, and language servers' $/progress too (unless
-- g:neovim_gpui.lsp_progress is false). A task that fails becomes an error
-- notification. A task whose owner passed data = { cancellable = true }
-- can be cancelled from the item: we send the same message with
-- status = "cancel", and the owner, which listens for the Progress event,
-- stops it.

local M = {}
local api = vim.api

local ITEM = "progress"
local MAX_TEXT = 60

local tasks = {} -- [id] = { id, title, text, percent, source, cancellable, seq }
local owners = {} -- [id] = fn(status), for tasks started with M.task()
local seq = 0
local item

-- nvim_echo without printing: the GUI shows progress in its item (and
-- drops the message), and headless Neovim (a plugin's tests) would print
-- every message. The Progress event still fires.
local function quiet_echo(...)
  local args = { ... }
  return vim._with({ silent = true }, function()
    return pcall(api.nvim_echo, unpack(args))
  end)
end

local function gui()
  return require("neovim_gpui")
end

local function chunks_text(chunks)
  if type(chunks) == "string" then
    return vim.trim(chunks)
  end
  local out = {}
  for _, c in ipairs(type(chunks) == "table" and chunks or {}) do
    out[#out + 1] = type(c) == "table" and tostring(c[1] or "") or tostring(c)
  end
  return vim.trim(table.concat(out))
end

--- "title: text 40%", for the item and its tooltip.
function M.label(t)
  local head = t.title ~= "" and t.title or t.source
  local s = head
  if t.text ~= "" and t.text ~= head then
    s = s ~= "" and (s .. ": " .. t.text) or t.text
  end
  -- Neovim reports 0 when no percentage was given, so 0 says nothing.
  if t.percent and t.percent > 0 then
    s = s .. " " .. t.percent .. "%"
  end
  return s
end

--- Running tasks, oldest first.
function M.running()
  local list = vim.tbl_values(tasks)
  table.sort(list, function(a, b)
    return a.seq < b.seq
  end)
  return list
end

local function cancellable()
  return vim.tbl_filter(function(t)
    return t.cancellable
  end, M.running())
end

--- Ask the owner of `t` to stop it.
function M.cancel(t)
  quiet_echo({ { t.text } }, false, {
    id = t.id,
    kind = "progress",
    title = t.title,
    source = t.source,
    percent = t.percent,
    status = "cancel",
  })
end

local function pick_cancel()
  local list = cancellable()
  vim.ui.select(list, {
    prompt = "Cancel a task",
    format_item = M.label,
  }, function(t)
    if t then
      M.cancel(t)
    end
  end)
end

local function render()
  local list = M.running()
  if #list == 0 then
    if item then
      item:remove()
      item = nil
    end
    return
  end
  local newest = list[#list]
  local text = M.label(newest)
  if vim.fn.strchars(text) > MAX_TEXT then
    text = vim.fn.strcharpart(text, 0, MAX_TEXT - 1) .. "\u{2026}"
  end
  if #list > 1 then
    text = text .. " (+" .. (#list - 1) .. ")"
  end
  local tip = vim.tbl_map(M.label, list)
  local can_cancel = #cancellable() > 0
  if can_cancel then
    tip[#tip + 1] = "Click to cancel"
  end
  item = item or gui().status_item({ id = ITEM })
  item:set({
    icon = "loader-circle",
    busy = true,
    text = text,
    tooltip = table.concat(tip, "\n"),
    on_click = can_cancel and pick_cancel or nil,
  })
end

local render_pending = false
local function schedule_render()
  if not render_pending then
    render_pending = true
    vim.schedule(function()
      render_pending = false
      render()
    end)
  end
end

--- A Progress event: a task started, moved on or ended.
function M._on_progress(data)
  if type(data) ~= "table" or data.id == nil then
    return
  end
  local id = data.id
  local t = tasks[id]
  if data.status == "running" then
    if not t then
      seq = seq + 1
      t = { id = id, seq = seq }
      tasks[id] = t
    end
    t.title = type(data.title) == "string" and data.title or (t.title or "")
    t.source = type(data.source) == "string" and data.source or (t.source or "")
    t.text = chunks_text(data.text)
    t.percent = type(data.percent) == "number" and math.floor(data.percent) or nil
    local extra = type(data.data) == "table" and data.data or {}
    t.cancellable = t.cancellable or extra.cancellable == true
  else
    -- success, failed or cancel: it's over.
    tasks[id] = nil
    local extra = type(data.data) == "table" and data.data or {}
    -- A task of M.task() that someone else ended: tell its handle.
    local owner = owners[id]
    if owner then
      owners[id] = nil
      owner(data.status)
    end
    -- An owner that tells the user itself passes data = { notify = false }.
    if data.status == "failed" and extra.notify ~= false then
      local label = M.label({
        title = type(data.title) == "string" and data.title or (t and t.title or ""),
        source = type(data.source) == "string" and data.source or "",
        text = chunks_text(data.text),
      })
      gui().notify(label ~= "" and label or "A task failed", vim.log.levels.ERROR)
    end
  end
  schedule_render()
end

-- Language servers' $/progress, as progress messages. [client:token] = { id, title }
local lsp = {}

local function lsp_enabled()
  local config = vim.g.neovim_gpui
  return not (type(config) == "table" and config.lsp_progress == false)
end

function M._on_lsp_progress(data)
  if not lsp_enabled() or type(data) ~= "table" or type(data.params) ~= "table" then
    return
  end
  local value = data.params.value
  if type(value) ~= "table" or not value.kind then
    return
  end
  local key = tostring(data.client_id) .. ":" .. tostring(data.params.token)
  local t = lsp[key]
  if value.kind == "begin" or not t then
    local client = vim.lsp.get_client_by_id(data.client_id)
    t = { name = client and client.name or "LSP", title = "" }
    lsp[key] = t
  end
  if type(value.title) == "string" then
    t.title = value.title
  end
  if type(value.message) == "string" then
    t.message = value.message
  end
  local done = value.kind == "end"
  local ok, id = quiet_echo({ { t.message or "" } }, false, {
    id = t.id,
    kind = "progress",
    title = t.title ~= "" and (t.name .. ": " .. t.title) or t.name,
    source = "vim.lsp",
    percent = type(value.percentage) == "number" and math.floor(value.percentage) or nil,
    status = done and "success" or "running",
  })
  if ok then
    t.id = id
  end
  if done then
    lsp[key] = nil
  end
end

--- A server went away: whatever it was doing is over.
function M._on_lsp_detach(client_id)
  local prefix = tostring(client_id) .. ":"
  for key, t in pairs(lsp) do
    if vim.startswith(key, prefix) then
      lsp[key] = nil
      if t.id then
        quiet_echo({ { t.message or "" } }, false, {
          id = t.id,
          kind = "progress",
          title = t.title ~= "" and (t.name .. ": " .. t.title) or t.name,
          source = "vim.lsp",
          status = "success",
        })
      end
    end
  end
end

--- Report a long task as a progress message (see M.task in init.lua).
function M.task(opts)
  opts = opts or {}
  local base = {
    kind = "progress",
    title = opts.title,
    -- Neovim requires one.
    source = opts.source or "neovim_gpui",
    data = { cancellable = opts.on_cancel ~= nil or nil, notify = opts.notify },
  }
  local function echo(text, extra)
    local o = vim.tbl_extend("force", base, extra)
    local ok, id = quiet_echo({ { text or "" } }, false, o)
    return ok and id or nil
  end
  local id = echo(opts.text, { status = "running", percent = opts.percent })
  if id == nil then
    -- Not a Neovim with progress messages: a handle that does nothing.
    return { update = function() end, done = function() end }
  end
  base.id = id
  local over = false
  owners[id] = function(status)
    over = true
    if status == "cancel" and opts.on_cancel then
      opts.on_cancel()
    end
  end
  local handle = { id = id }
  function handle:update(text, percent)
    if not over then
      echo(text, { status = "running", percent = percent })
    end
  end
  function handle:done(status, text)
    if not over then
      over = true
      owners[id] = nil
      echo(text, { status = status or "success" })
    end
  end
  return handle
end

function M._setup()
  local group = api.nvim_create_augroup("neovim_gpui_progress", { clear = true })
  api.nvim_create_autocmd("Progress", {
    group = group,
    callback = function(ev)
      M._on_progress(ev.data)
    end,
  })
  api.nvim_create_autocmd("LspProgress", {
    group = group,
    callback = function(ev)
      M._on_lsp_progress(ev.data)
    end,
  })
  api.nvim_create_autocmd("LspDetach", {
    group = group,
    callback = function(ev)
      -- Detached from one buffer isn't stopped: check once it settles.
      local id = ev.data and ev.data.client_id
      vim.defer_fn(function()
        local c = id and vim.lsp.get_client_by_id(id)
        if id and (not c or c:is_stopped()) then
          M._on_lsp_detach(id)
        end
      end, 100)
    end,
  })
end

return M
