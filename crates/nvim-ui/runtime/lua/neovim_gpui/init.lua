-- neovim-gpui's Lua API: widgets in the docks around the editor, status bar
-- items, and the plumbing that sends them to the GUI.
--
-- Only exists when running inside neovim-gpui, so plugins should load it with
--   local ok, gui = pcall(require, "neovim_gpui")
--
-- Everything sent to the GUI is queued and flushed once per event loop turn,
-- so a plugin can update freely without flooding the channel.

local M = {}

local say = require("neovim_gpui.message")
local is_normal_win = require("neovim_gpui.win").is_normal_win

local chan, ui_method
-- Instead of a channel: a function that takes each batch of ops (see
-- neovim_gpui.testing).
local transport
-- The window has gone (M._detach): ops are dropped until one attaches,
-- whose M._setup sends what it needs again.
local detached = false
local queue = {}
local flush_scheduled = false
-- Text changes merged in this turn: [change] = { pieces }, joined at the
-- flush (joining at each merge would copy all of it every time).
local merged = {}

-- Handlers: functions in element trees and status items are replaced by ids
-- the GUI sends back when something is clicked. Each owner (a widget or a
-- status item) has its own set, dropped when it sets new content.
local handlers = {}
local owner_handlers = {}
local next_handler = 1

-- Highlight groups the GUI has been told about, with what was sent, so each
-- is sent once, and again when it changes (a colorscheme, or a plugin's
-- nvim_set_hl). Groups used again since the last flush are checked then.
local sent_groups = {}
local pending_groups = {}
local used_groups = {}
-- The colorscheme's terminal colours (for ANSI colours in logs) need sending.
local pending_terminal = true

local widgets = {}
local status_items = {}
local report -- (defined with the functions the GUI calls)

-- A highlight group's attributes as the GUI takes them.
local function group_attrs(name)
  local hl = vim.api.nvim_get_hl(0, { name = name, link = false })
  return {
    fg = hl.fg,
    bg = hl.bg,
    sp = hl.sp,
    bold = hl.bold or nil,
    italic = hl.italic or nil,
    underline = (hl.underline or hl.undercurl) or nil,
    strikethrough = hl.strikethrough or nil,
    reverse = hl.reverse or nil,
  }
end

local function flush()
  flush_scheduled = false
  if not chan and not transport then
    return
  end
  for name in pairs(used_groups) do
    if not vim.deep_equal(group_attrs(name), sent_groups[name]) then
      pending_groups[name] = true
    end
  end
  used_groups = {}
  if next(pending_groups) then
    local groups = {}
    for name in pairs(pending_groups) do
      groups[name] = group_attrs(name)
      sent_groups[name] = groups[name]
    end
    pending_groups = {}
    -- Ahead of the ops that use them.
    table.insert(queue, 1, { op = "theme", groups = groups })
  end
  if pending_terminal then
    pending_terminal = false
    local colors = {}
    for i = 0, 15 do
      local c = vim.g["terminal_color_" .. i]
      colors[i + 1] = type(c) == "string" and tonumber(c:gsub("^#", ""), 16) or vim.NIL
    end
    table.insert(queue, 1, { op = "terminal_colors", colors = colors })
  end
  if #queue == 0 then
    return
  end
  for c, parts in pairs(merged) do
    c.text = table.concat(parts)
  end
  merged = {}
  local ops = queue
  queue = {}
  if transport then
    transport(ops)
  else
    vim.rpcnotify(chan, ui_method, ops)
  end
end

-- The ops that move the keyboard (each `Op` in gui-model's protocol.rs
-- that does says so). Each one sent counts in focus_moves, so M._cmdline
-- can tell whether a command moved it.
local moves_focus = { focus = true, focus_editor = true, wincmd = true, focus_dock = true }
local focus_moves = 0

--- Queue an operation for the GUI. Internal, but plugins extending the GUI
--- protocol may use it.
function M._send(op)
  if detached then
    return
  end
  if moves_focus[op.op] then
    focus_moves = focus_moves + 1
  end
  queue[#queue + 1] = op
  if not flush_scheduled then
    flush_scheduled = true
    vim.schedule(flush)
  end
end

--- Send everything queued now instead of at the end of this event loop turn.
--- Tests use it; plugins shouldn't need to.
M._flush = flush

local function use_group(name)
  if type(name) ~= "string" or name == "" then
    return
  end
  if sent_groups[name] then
    used_groups[name] = true
  else
    pending_groups[name] = true
  end
end

local handler_owner = {}
-- A widget's handlers from its older trees, kept alive until the GUI has
-- the newer ones: until then, a click or a key comes with the old ids
-- (a click on a leaf calls on_select and on_open with the same tree's ids,
-- and on_select may well render). [owner] = { { gen = n, ids = {...} } },
-- oldest first. The GUI says when it has a tree (M._applied); the tree
-- before that one stays too, for the frame drawn before it arrived. At
-- most MAX_GENS are kept, for a window that never answers.
local owner_prev = {}
local MAX_GENS = 16
-- Handlers of elements that keep their identity across renders (a text
-- field's on_change and on_submit, by the field's key): [id] = slot, and
-- [owner][slot] = the newest id. An event for a retired id goes to the
-- newest handler of its slot, so typing into a field whose on_change
-- re-renders the widget loses no keystrokes, however far the GUI is
-- behind. Old ids are forgotten once they're far behind. A slot names the
-- widget too: "<widget id>\0input\0<key>\0on_change".
local slot_of = {}
local slot_latest = {}

local function drop(ids)
  for _, id in ipairs(ids or {}) do
    handlers[id] = nil
    handler_owner[id] = nil
  end
end

local function release(owner)
  drop(owner_handlers[owner])
  for _, g in ipairs(owner_prev[owner] or {}) do
    drop(g.ids)
  end
  owner_prev[owner] = nil
  owner_handlers[owner] = {}
end

--- Like release, for a widget setting a new tree: the handlers of tree
--- `gen` (the one being replaced) stay alive until the GUI has a newer
--- tree (see owner_prev and M._applied).
local function retire(owner, gen)
  local gens = owner_prev[owner] or {}
  owner_prev[owner] = gens
  gens[#gens + 1] = { gen = gen, ids = owner_handlers[owner] }
  while #gens > MAX_GENS do
    drop(table.remove(gens, 1).ids)
  end
  owner_handlers[owner] = {}
end

--- The GUI has tree `gen` of an owner: drop the handlers of the trees
--- before the one before it.
local function applied(owner, gen)
  local gens = owner_prev[owner]
  while gens and gens[1] and gens[1].gen < gen - 1 do
    drop(table.remove(gens, 1).ids)
  end
end

local function handler(owner, fn, slot)
  local id = next_handler
  next_handler = next_handler + 1
  handlers[id] = fn
  handler_owner[id] = owner
  table.insert(owner_handlers[owner], id)
  if slot then
    slot_of[id] = slot
    slot_latest[slot] = id
  end
  if id % 1000 == 0 then
    for old in pairs(slot_of) do
      if old < id - 20000 then
        slot_of[old] = nil
      end
    end
  end
  return { ["$fn"] = id }
end

-- The handler an event's id names: its own, or for a retired field
-- handler, the newest in its slot.
local function find_handler(id)
  local fn = handlers[id]
  if fn then
    return fn, handler_owner[id]
  end
  local slot = slot_of[id]
  if not slot then
    return nil
  end
  local cur = slot_latest[slot]
  if cur and handlers[cur] then
    return handlers[cur], handler_owner[cur]
  end
end

-- Text: a string, or a list of { text, hl_group } chunks. In badges a
-- chunk can also be an icon or a dot: { icon = "star", hl = "gui.warn" },
-- gui.icon("star", "gui.warn") or gui.dot("gui.ok"), each with an optional
-- tooltip. A text chunk can be styled: { "x", "gui.match", mono = true },
-- { "old", "gui.removed", strike = true }.
local function spans(text, hl)
  if text == nil then
    return nil
  end
  if type(text) ~= "table" then
    use_group(hl)
    return { { tostring(text), hl } }
  end
  local out = {}
  for _, chunk in ipairs(text) do
    if type(chunk) == "string" then
      chunk = { chunk, hl }
    end
    if type(chunk) == "table" and chunk.t == "icon" then
      chunk = { icon = chunk.glyph, hl = chunk.hl, tooltip = chunk.tooltip }
    end
    if type(chunk) == "table" and (chunk.icon or chunk.dot) then
      local group = chunk.hl or hl
      use_group(group)
      out[#out + 1] = {
        icon = chunk.icon,
        dot = chunk.dot and true or nil,
        hl = group,
        tooltip = chunk.tooltip and tostring(chunk.tooltip) or nil,
      }
    elseif chunk.mono or chunk.strike then
      -- A styled run goes as { text, hl, { mono, strike } }.
      local group = chunk[2] or hl
      use_group(group)
      out[#out + 1] = {
        tostring(chunk[1] or ""),
        group or vim.NIL,
        { mono = chunk.mono and true or nil, strike = chunk.strike and true or nil },
      }
    else
      local group = chunk[2] or hl
      use_group(group)
      out[#out + 1] = { tostring(chunk[1] or ""), group }
    end
  end
  return out
end
M._spans = spans

-- Props whose values are text, highlight groups or handlers, by name.
local text_props = { text = true, label = true, title = true, desc = true, placeholder = true, tooltip = true }

---------------------------------------------------------------------------
-- Neovim windows in widgets (gui.buffer{}): each is an external window
-- (ext_multigrid) that the GUI draws in the widget and sizes to fit. It's
-- open while the widget shows and closed while it's hidden; the buffer
-- lives on either way.
---------------------------------------------------------------------------

local views = {} -- [widget] = { [key] = { win = , buf = , el = } }
local closing = {} -- [win] = true while we close it ourselves

local function view_key(el)
  return el.key or "buffer"
end

local function close_view(v)
  if v.win and vim.api.nvim_win_is_valid(v.win) then
    closing[v.win] = true
    pcall(vim.api.nvim_win_close, v.win, true)
    closing[v.win] = nil
  end
  v.win = nil
end

local function close_views(w, keep)
  for key, v in pairs(views[w] or {}) do
    if not (keep and keep[key]) then
      close_view(v)
      views[w][key] = nil
    end
  end
end

-- How a gui.buffer window opens. neovim_gpui.testing swaps it for a hidden
-- float, since headless Neovim has no external windows.
M._view_config = {
  external = true,
  width = 80,
  height = 12,
  style = "minimal",
}

local default_wo = {
  winhighlight = "NormalFloat:Normal,FloatBorder:WinSeparator",
  winfixbuf = true,
}

-- The window for a gui.buffer element, opened (or switched to its buffer)
-- when the widget is showing.
local function view_win(w, el)
  local key = view_key(el)
  views[w] = views[w] or {}
  local v = views[w][key] or {}
  views[w][key] = v
  v.el = el
  local buf = el.buf
  if not w.visible or type(buf) ~= "number" or not vim.api.nvim_buf_is_valid(buf) then
    close_view(v)
    return nil
  end
  if v.win and vim.api.nvim_win_is_valid(v.win) then
    if vim.api.nvim_win_get_buf(v.win) ~= buf then
      vim.wo[v.win].winfixbuf = false
      vim.api.nvim_win_set_buf(v.win, buf)
    end
  else
    -- The GUI resizes it to fit as soon as it's drawn.
    local ok, win = pcall(vim.api.nvim_open_win, buf, false, M._view_config)
    if not ok then
      report("can't show a buffer in " .. w.id .. ": " .. tostring(win), w)
      return nil
    end
    v.win = win
  end
  for name, value in pairs(vim.tbl_extend("force", default_wo, el.wo or {})) do
    pcall(function()
      vim.wo[v.win][name] = value
    end)
  end
  v.buf = buf
  if w._focus_view == key then
    w._focus_view = nil
    local win = v.win
    vim.schedule(function()
      if vim.api.nvim_win_is_valid(win) then
        vim.api.nvim_set_current_win(win)
        M.focus_editor()
      end
    end)
  end
  return v.win
end

local serialize

-- A list's or tree's handlers get the item (args.item) as well as its key,
-- and a `menu` function is called on right-click to make that item's menu.
local function with_items(owner, el)
  local model = el.model
  -- Its load and on_expand errors name the panel that shows it.
  model._widget = owner
  local function wrap(fn)
    if type(fn) ~= "function" then
      return fn
    end
    return function(args)
      if type(args) == "table" and args.key ~= nil then
        args.item = model:get(args.key)
      end
      return fn(args)
    end
  end
  local copy = {}
  for k, v in pairs(el) do
    copy[k] = v
  end
  local open = wrap(el.on_open)
  copy.on_open = type(open) == "function"
      and function(args)
        -- args.via is "click", "double_click" or "key"; args.mouse says it
        -- was a click of either kind (before "click" and "double_click",
        -- via was "mouse").
        if type(args) == "table" then
          args.mouse = args.via == "click" or args.via == "double_click"
        end
        return open(args)
      end
    or open
  copy.on_select = wrap(el.on_select)
  copy.on_move = wrap(el.on_move)
  if type(el.row_actions) == "table" then
    local actions = {}
    for i = 1, table.maxn(el.row_actions) do
      local entry = el.row_actions[i]
      if entry then
        local e = {}
        for k, v in pairs(entry) do
          e[k] = v
        end
        e.id = e.id ~= nil and tostring(e.id) or nil
        e.on_click = wrap(entry.on_click)
        actions[#actions + 1] = e
      end
    end
    copy.row_actions = actions
  end
  if type(el.menu) == "table" then
    local menu = {}
    for i = 1, table.maxn(el.menu) do
      local entry = el.menu[i]
      if entry then
        local e = {}
        for k, v in pairs(entry) do
          e[k] = v
        end
        e.on_click = wrap(entry.on_click)
        menu[#menu + 1] = e
      end
    end
    copy.menu = menu
  elseif type(el.menu) == "function" then
    local make = el.menu
    copy.menu = function(args)
      -- The entries' handlers live until the next menu opens.
      local menu_owner = owner._menu_owner or { _widget = owner }
      owner._menu_owner = menu_owner
      release(menu_owner)
      local item = model:get(args.key)
      -- An error still answers, with no entries, so the GUI isn't left
      -- waiting for the menu (a Ctrl+O there would never end).
      local ok, entries = xpcall(make, function(e)
        report(debug.traceback(e, 2), owner)
      end, { key = args.key, item = item })
      entries = ok and entries or {}
      local list = {}
      for i = 1, table.maxn(entries) do
        local entry = entries[i]
        if entry then
          local e = {}
          for k, v in pairs(entry) do
            e[k] = v
          end
          e.on_click = wrap(entry.on_click)
          list[#list + 1] = serialize(menu_owner, e)
        end
      end
      M._send({ op = "menu", widget = owner.id, key = args.key, items = list })
    end
  end
  return copy
end

-- A select's values go to the GUI as strings; on_change gets back the value
-- the plugin gave (a number stays a number).
local function with_choices(el)
  local copy, by_string, items = {}, {}, {}
  for k, v in pairs(el) do
    copy[k] = v
  end
  for i, item in ipairs(el.items or {}) do
    local c = {}
    for k, v in pairs(item) do
      c[k] = v
    end
    if c.value == nil then
      c.value = c.label
    end
    by_string[tostring(c.value)] = c.value
    -- Numbers go as numbers (the GUI compares values as text); anything
    -- else that isn't a string as its text.
    if type(c.value) ~= "number" then
      c.value = tostring(c.value)
    end
    items[i] = c
  end
  copy.items = items
  if el.value ~= nil and type(el.value) ~= "number" then
    copy.value = tostring(el.value)
  end
  if type(el.on_change) == "function" then
    local fn = el.on_change
    copy.on_change = function(value)
      local v = by_string[tostring(value)]
      if v == nil then
        v = value
      end
      return fn(v)
    end
  end
  return copy
end

-- gui.markdown{ text = "..." }: Markdown that isn't streamed, shown from
-- a text model the widget keeps (the nth such element in its tree has the
-- nth model), so a render that doesn't change the text sends nothing.
local function static_markdown(owner, el)
  owner._md_used = owner._md_used + 1
  local m = owner._md[owner._md_used]
  if not m then
    m = M.text_model()
    owner._md[owner._md_used] = m
  end
  if m.text ~= el.text then
    m:set_text(el.text)
  end
  local out = {}
  for k, v in pairs(el) do
    out[k] = v
  end
  out.text, out.model = nil, m
  return out
end

-- Drop the text models of static Markdown a widget's tree no longer has.
local function drop_markdown(w, keep)
  for i = #w._md, keep + 1, -1 do
    w._md[i]:drop()
    w._md[i] = nil
  end
end

-- Turn an element tree into what the GUI reads: functions become handler
-- ids, text becomes chunks, highlight groups are noted for the theme.
serialize = function(owner, el)
  if type(el) == "string" then
    return { t = "text", text = spans(el) }
  end
  if type(el) ~= "table" then
    return nil
  end
  if el.t == "buffer" then
    if owner._wanted then
      owner._wanted[view_key(el)] = true
      return { t = "buffer", win = view_win(owner, el) }
    end
    return { t = "buffer" }
  end
  if el.t == "markdown" and el.model == nil and type(el.text) == "string" and owner._md then
    el = static_markdown(owner, el)
  end
  if (el.t == "list" or el.t == "tree") and type(el.model) == "table" then
    el = with_items(owner, el)
  elseif el.t == "select" then
    el = with_choices(el)
  end
  local out = {}
  local children = {}
  local n = 0 -- highest child index: children may be nil or false (skipped)
  for k, v in pairs(el) do
    if type(k) == "number" then
      children[k] = v
      n = math.max(n, k)
    elseif type(v) == "function" then
      -- A text field's handlers keep their slot across renders (see
      -- slot_of), so typing that re-renders the widget loses nothing.
      local slot = el.t == "input"
        and el.key ~= nil
        and type(owner.id) == "string"
        and table.concat({ owner.id, "input", tostring(el.key), k }, "\0")
      out[k] = handler(owner, v, slot or nil)
    elseif text_props[k] then
      out[k] = spans(v, el.hl)
    elseif k == "hl" or k:match("_hl$") then
      use_group(v)
      out[k] = v
    elseif k == "actions" or k == "items" or k == "menu" or k == "row_actions" or k == "columns" then
      local list = {}
      for i = 1, table.maxn(v) do
        list[#list + 1] = v[i] and serialize(owner, v[i]) or nil
      end
      out[k] = list
    elseif k == "model" and type(v) == "table" then
      out[k] = v.id
    elseif k == "base" and el.t == "markdown" then
      out[k] = vim.fn.fnamemodify(vim.fn.expand(v), ":p")
    else
      out[k] = v
    end
  end
  if el.t == "markdown" and out.base == nil then
    out.base = vim.fn.getcwd()
  end
  if n > 0 then
    local c = {}
    for i = 1, n do
      if children[i] then
        c[#c + 1] = serialize(owner, children[i])
      end
    end
    out.c = c
  end
  return out
end
M._serialize = serialize

---------------------------------------------------------------------------
-- Element constructors. Each takes a table of props, with children (if it
-- has any) in its list part: gui.col{ gap = 4, gui.text("a"), gui.text("b") }
-- A nil or false child is skipped: gui.col{ show and gui.text("a") }
---------------------------------------------------------------------------

local function element(t)
  return function(props)
    props = props or {}
    if type(props) ~= "table" then
      props = { props }
    end
    props.t = t
    return props
  end
end

--- A column of children. Props: gap, pad, align ("start"|"center"|"end"),
--- grow (fill the space left), scroll (scroll when too tall), follow (with
--- scroll: while at the bottom, stay there as content is added).
M.col = element("col")
--- A row of children. Props: gap, pad, align ("center" by default, "start",
--- "end", or "stretch": as tall as the row), justify ("start"|"center"|
--- "end"|"between"), grow.
M.row = element("row")
--- A collapsible section with a header, like the views in VS Code's side bar.
--- Props: title, collapsed, actions (a list of buttons in the header),
--- on_toggle(collapsed), grow, id (remembers collapsing when the title
--- changes; defaults to the title).
M.section = element("section")
--- A clickable label or icon. Props: label, icon, on_click, tooltip, disabled,
--- hl, pressed (true or false makes it a toggle, on or off: a stop for
--- j/k in the dock's Normal mode), key (a key that clicks it while the
--- widget has focus; shown in the tooltip), show_key (also show the key
--- after the label, for a key that works while typing in a prompt).
M.button = element("button")
--- A choice of one value: a dropdown, or with segmented = true a row of
--- toggles. Props: items ({ value, label, icon, tooltip }), value,
--- on_change(value), placeholder, tooltip, disabled, key (a key that moves
--- to the next choice while the widget has focus).
M.select = element("select")
--- A process's output from a log_model, in the editor's font, with its
--- ANSI colours; only the lines in view are drawn. Props: model, follow
--- (default true: stay at the end unless scrolled up), grow (default true),
--- empty (text while there's nothing).
M.log = element("log")
--- Fills the space left in a row or column.
M.spacer = element("spacer")
--- A thin line between things.
M.divider = element("divider")
--- A small highlighted label, e.g. a count. Props: text, hl.
M.badge = element("badge")
--- Report a long task in the status bar's progress item: a progress
--- message (`:help progress-message`) without the bookkeeping. opts: title,
--- text, percent, source, on_cancel (offers the task to cancel from the
--- item, and is called when it is), notify (false when the plugin tells the
--- user about a failure itself). Returns a handle with
--- handle:update(text, percent) and handle:done(status, text), status being
--- "success" (the default), "failed" or "cancel".
function M.task(opts)
  return require("neovim_gpui.progress").task(opts)
end

--- Run a command without blocking: its output streams into a log model
--- and to callbacks in batches, and stopping it stops everything it
--- started. opts: cwd, env, clear_env, stdin (a string, or true for
--- job:write()), log (a log_model), on_output(text, stream), on_line(line,
--- stream) (whole lines, colours taken out, stdout and stderr apart),
--- on_exit(res) (res.code, res.signal, res.stopped, res.timed_out,
--- res.error; with task it may return "success"/"failed"/"cancel" or
--- { status, text } to end the progress item with), task (true or
--- { title, text, source, notify }: a progress item that can cancel it), timeout (ms), grace (ms from SIGTERM to
--- SIGKILL; 3000, false never). Returns a job: job:stop(),
--- job:is_running(), job:write(data), job:wait(ms), job.pid, job.task.
--- See docs/api/processes.md.
function M.run(cmd, opts)
  return require("neovim_gpui.process").run(cmd, opts)
end

--- Text without its terminal escapes (colours, cursor moves, titles).
function M.strip_ansi(text)
  return require("neovim_gpui.process").strip_ansi(text)
end

--- Before closing a terminal buffer: on_stop() at once when nothing runs
--- in it but the shell's prompt; else (scheduled, so a click's RPC call
--- doesn't wait on the answer) asks "Stop {program}?", like Neovim's E89
--- but asked rather than refused, and calls on_stop() on Stop.
function M.confirm_stop_terminal(buf, on_stop)
  local running = require("neovim_gpui.process").terminal_busy(buf)
  if not running then
    return on_stop()
  end
  vim.schedule(function()
    local ok, answer = pcall(vim.fn.confirm, ("Stop %s?"):format(running), "&Stop\n&Cancel", 1)
    if ok and answer == 1 then
      on_stop()
    end
  end)
end

--- A pulsing dot, for work in progress.
M.spinner = element("spinner")
--- A list showing a list_model, drawing only the rows in view. Props:
--- model, on_open(item) (click or Enter), on_select(item), on_near_end()
--- (scrolled near the bottom: load more), menu (right-click items:
--- { { label = "Stage", on_click = function(item) end } }), empty (text when
--- there are no items), grow (default true: fill the space left), max_rows
--- (as tall as its rows up to this many, then it scrolls; doesn't grow).
--- Handlers get { key = item_key }; on_open also gets via = "click" (a
--- leaf opens on one), "double_click" or "key" (opening from the keyboard
--- usually moves focus too), and mouse = true for either click.
M.list = element("list")
--- A tree showing a tree_model. Same props as gui.list; clicking a node
--- with children expands it, double-clicking opens it.
M.tree = element("tree")

--- A table: a list_model's items in columns, under a header. Props are a
--- list's, and: columns ({ key, label, width (pixels), align = "end",
--- grow }), id (names it, so the widths the user drags are kept), sort
--- ({ key, desc }: an arrow on that column) and on_sort(args) (a header was
--- clicked: args.key and args.desc; sort the model and set `sort`). Items
--- give each column's text in `cells`: { name = "a.rs", size = "4 KB" }.
function M.table(props)
  props = props or {}
  props.t = "list"
  return props
end

--- A bar that fills as work gets done. Props: value (0 to 1, or nil for
--- work of unknown length), label (above it, with the percent), hl (its
--- colour; the accent by default).
M.progress = element("progress")

--- A checkbox. Props: label, desc (quieter text under it), checked,
--- on_change(checked), disabled, tooltip, key (toggles it while the widget
--- has focus).
M.checkbox = element("checkbox")
--- Rendered Markdown from a text_model, or from `text` (a string) for
--- Markdown that isn't streamed. Props: model or text, grow, scroll (fill
--- the space left and scroll by itself), scroll_to_line (scroll so the
--- block from that line of the text, 1-based, is at the top: applied when
--- it changes and when the text does), scroll_token (a number: change it
--- to scroll to scroll_to_line again when the line is the same), base (the
--- folder relative image and link paths are in; Neovim's current directory
--- by default), on_link (called with { url, via = "click" } when a link is
--- clicked; without it web links open in the browser, #anchors scroll to
--- their heading and paths open in the editor).
function M.markdown(props)
  props = props or {}
  props.t = "markdown"
  return props
end

--- Two panes with a divider the user can drag: side by side when the
--- element is at least min_width pixels wide (560 by default), stacked
--- when it's narrower; vertical = true (side by side) or false (stacked)
--- fixes it. Props: id (remembers the dragged ratio), first, second (or
--- the two children in the list part), ratio (the first pane's share, 0.5
--- by default), min_size (the smallest a pane can be dragged to, 120).
function M.split(props)
  props = props or {}
  assert(type(props) == "table", "gui.split takes a table of props")
  local first, second = props.first, props.second
  if first == nil and second == nil then
    first, second = props[1], props[2]
  end
  local out = {}
  for k, v in pairs(props) do
    if type(k) ~= "number" and k ~= "first" and k ~= "second" then
      out[k] = v
    end
  end
  out.t = "split"
  -- An empty pane stays a pane, so the other doesn't take its place.
  out[1] = first or { t = "col" }
  out[2] = second or { t = "col" }
  return out
end
--- A text field. Props: key (keeps its text across re-renders), value (a
--- new value replaces what's typed), placeholder, multiline (wraps; Enter
--- submits, Shift+Enter adds a line), on_change(text), on_submit(text) (the
--- field clears), autofocus (the widget's main field: `/` and
--- widget:focus({ insert = true }) type in it, and the keyboard starts on it
--- the first time the widget gets it), grow, mono (the typed text is in
--- the editor's font: keys, code), clear_on_submit (default true; false
--- keeps the text after on_submit).
M.input = element("input")

--- Text: gui.text("plain"), gui.text("warn", "WarningMsg"), or chunks
--- gui.text{ { "M ", "DiffChange" }, { "src/main.rs" } }. Wraps by default;
--- pass { wrap = false } as the third argument to truncate instead.
function M.text(text, hl, opts)
  local el = { t = "text", text = text, hl = hl }
  if type(hl) == "table" then
    el.hl, opts = nil, hl
  end
  for k, v in pairs(opts or {}) do
    el[k] = v
  end
  return el
end

--- A tab bar over its children (the body): down the right side when it's
--- at least `min_width` pixels wide (560 by default), otherwise along the
--- top; `vertical = true` or `false` fixes it. Props: items ({ key, label,
--- icon, icon_hl, tooltip }), active (a key), on_select(args) and
--- on_close(args) with args.key, actions (buttons beside the tabs).
M.tab_view = element("tab_view")

--- A Neovim window showing a buffer, filling the space left: a terminal,
--- help, a scratch buffer. It's a real window (an external one), so
--- everything works in it as in a split; clicking it moves the cursor
--- there. It's open while the widget shows. Props: buf, key (tells two
--- apart in one widget; "buffer" by default), wo (window options, e.g.
--- { number = true }), on_close(info) (called when something other than the
--- widget closes the window, e.g. :q in it (info.current) or :only; by
--- default it opens again).
function M.buffer(props)
  props = props or {}
  props.t = "buffer"
  return props
end

--- One glyph (a Nerd Font icon works without installing a Nerd Font).
--- Also works as a badge chunk.
--- opts.tooltip is shown on hovering it.
function M.icon(glyph, hl, opts)
  return { t = "icon", glyph = glyph, hl = hl, tooltip = opts and opts.tooltip }
end

--- A status dot in a highlight group's colour, for a badge:
--- badge = { gui.dot("gui.ok"), gui.dot("gui.error", { tooltip = "Part 2 failed" }) }.
function M.dot(hl, opts)
  return { dot = true, hl = hl, tooltip = opts and opts.tooltip }
end

-- LSP kinds: the bundled icon and the token it's drawn in. Types are
-- gui.warn, callables gui.info, members and values gui.ok, the rest muted.
local symbol_kinds = {
  File = { "file", "gui.muted" },
  Module = { "package", "gui.muted" },
  Namespace = { "boxes", "gui.muted" },
  Package = { "package", "gui.muted" },
  Class = { "box", "gui.warn" },
  Method = { "square-function", "gui.info" },
  Property = { "wrench", "gui.ok" },
  Field = { "tag", "gui.ok" },
  Constructor = { "hammer", "gui.info" },
  Enum = { "list", "gui.warn" },
  Interface = { "component", "gui.warn" },
  Function = { "square-function", "gui.info" },
  Variable = { "variable", "gui.ok" },
  Constant = { "hash", "gui.ok" },
  String = { "quote", "gui.muted" },
  Number = { "binary", "gui.muted" },
  Boolean = { "toggle-left", "gui.muted" },
  Array = { "brackets", "gui.muted" },
  Object = { "braces", "gui.muted" },
  Key = { "key", "gui.ok" },
  Null = { "circle-slash", "gui.muted" },
  EnumMember = { "list-minus", "gui.ok" },
  Struct = { "box", "gui.warn" },
  Event = { "zap", "gui.info" },
  Operator = { "sigma", "gui.muted" },
  TypeParameter = { "type", "gui.warn" },
  -- CompletionItemKind's others
  Text = { "text", "gui.muted" },
  Unit = { "ruler", "gui.muted" },
  Value = { "hash", "gui.ok" },
  Keyword = { "key", "gui.muted" },
  Snippet = { "scissors", "gui.muted" },
  Color = { "palette", "gui.muted" },
  Reference = { "link", "gui.muted" },
  Folder = { "folder", "gui.muted" },
}
-- SymbolKind's numbers (LSP 3.17), 1 to 26.
local symbol_names = {
  "File", "Module", "Namespace", "Package", "Class", "Method", "Property",
  "Field", "Constructor", "Enum", "Interface", "Function", "Variable",
  "Constant", "String", "Number", "Boolean", "Array", "Object", "Key",
  "Null", "EnumMember", "Struct", "Event", "Operator", "TypeParameter",
}
-- CompletionItemKind's numbers, 1 to 25, where they differ.
local completion_names = {
  "Text", "Method", "Function", "Constructor", "Field", "Variable", "Class",
  "Interface", "Module", "Property", "Unit", "Value", "Enum", "Keyword",
  "Snippet", "Color", "File", "Reference", "Folder", "EnumMember",
  "Constant", "Struct", "Event", "Operator", "TypeParameter",
}

--- The icon and highlight for an LSP symbol kind: a SymbolKind number
--- (`vim.lsp.protocol.SymbolKind`, as documentSymbol gives it) or a name
--- ("Class", "Method", also CompletionItemKind's names such as "Snippet").
--- With opts.completion = true a number is a CompletionItemKind. Returns
--- icon, hl (a gui.* token): { key = ..., icon = icon, icon_hl = hl }.
--- Unknown kinds get a muted circle.
function M.symbol_icon(kind, opts)
  if type(kind) == "number" then
    kind = ((opts and opts.completion) and completion_names or symbol_names)[kind]
  end
  local found = kind and symbol_kinds[kind]
  if not found and type(kind) == "string" then
    -- "enum_member", "typeparameter", "class": match ignoring case and _.
    local want = kind:lower():gsub("[_%s-]", "")
    for name, v in pairs(symbol_kinds) do
      if name:lower() == want then
        found = v
        break
      end
    end
  end
  if not found then
    return "circle", "gui.muted"
  end
  return found[1], found[2]
end

---------------------------------------------------------------------------
-- Widgets
---------------------------------------------------------------------------

local Widget = {}
Widget.__index = Widget

local function register(w)
  M._send({
    op = "widget",
    id = w.id,
    title = w.title,
    icon = w.icon,
    keys = w._keys,
    key_descs = next(w._key_descs) and w._key_descs or vim.empty_dict(),
    badge = w.badge,
    badge_hl = w.badge_hl,
  })
  use_group(w.badge_hl)
end

-- A dock tab's badge as the GUI takes it: a count as text, true for a
-- dot, nothing for false, nil, 0 or "".
local function tab_badge(b)
  if b == true then
    return true
  elseif type(b) == "number" then
    return b ~= 0 and tostring(b) or nil
  elseif type(b) == "string" and b ~= "" then
    return b
  end
end

--- Make a widget (a panel) for the docks around the editor. It shows
--- where the user's layout (M.layout) puts it, and nowhere else.
---
--- spec:
---   id        stable id; the user's layout can name it by this
---   title     tab title
---   icon      a glyph for the tab
---   keys      { [lhs] = function() end } for when the widget has focus,
---             in Neovim key notation ("<CR>", "j", "<C-r>"); an entry can
---             also be { function() end, desc = "Rename" }, and the desc
---             lists the key in the widget's key help (`?`)
---   on_show   called when the widget's tab becomes visible
---   on_hide   called when it's hidden
---   on_focus  called when the keyboard comes into the widget (its dock,
---             a text field in it, or a Neovim window it shows)
---   on_blur   called when the keyboard leaves it
---   render    optional function(widget) returning the element tree; called
---             by widget:render()
---
--- Returns a widget with :set(tree), :render(), :focus(), :show(), :remove()
--- and a `visible` field.
function M.widget(spec)
  assert(type(spec) == "table" and type(spec.id) == "string", "widget needs an id")
  local old = widgets[spec.id]
  if old then
    old:remove()
  end
  local w = setmetatable({
    id = spec.id,
    title = spec.title or spec.id,
    icon = spec.icon,
    on_show = spec.on_show,
    on_hide = spec.on_hide,
    on_focus = spec.on_focus,
    on_blur = spec.on_blur,
    focused = false,
    render_fn = spec.render,
    visible = false,
    _key_fns = {},
    _keys = {},
    badge = tab_badge(spec.badge),
    badge_hl = spec.badge_hl,
    _md = {},
    _key_descs = {},
  }, Widget)
  for lhs, fn in pairs(spec.keys or {}) do
    if type(fn) == "table" then
      w._key_descs[lhs] = fn.desc
      fn = fn[1]
    end
    w._key_fns[lhs] = fn
    w._keys[#w._keys + 1] = lhs
  end
  table.sort(w._keys)
  widgets[w.id] = w
  owner_handlers[w] = {}
  register(w)
  local id = w.id
  vim.keymap.set({ "n", "v", "i", "t" }, "<Plug>(gpui-focus-" .. id .. ")", function()
    local current = widgets[id]
    if current then
      current:focus()
    end
  end, { desc = "neovim-gpui: focus " .. id })
  M._shortcuts_changed()
  if w.render_fn then
    w:render()
  end
  return w
end

--- Replace the widget's content with an element tree.
function Widget:set(tree)
  self._gen = (self._gen or 0) + 1
  retire(self, self._gen - 1)
  self._tree = tree
  self._wanted = {}
  self._md_used = 0
  local out = serialize(self, tree)
  close_views(self, self._wanted)
  drop_markdown(self, self._md_used)
  M._send({ op = "tree", id = self.id, tree = out, gen = self._gen })
end

--- The window of a gui.buffer element (by its key), while it's open.
function Widget:view_win(key)
  local v = (views[self] or {})[key or "buffer"]
  return v and v.win and vim.api.nvim_win_is_valid(v.win) and v.win or nil
end

--- Show the widget and put the cursor in its gui.buffer window (by key),
--- with the keyboard on it.
function Widget:focus_view(key)
  key = key or "buffer"
  local win = self:view_win(key)
  if win and self.visible then
    vim.api.nvim_set_current_win(win)
    M.focus_editor()
  else
    self._focus_view = key
    self:show()
  end
end

--- Close the widget's dock, if this widget is the tab showing there.
function Widget:hide()
  M._send({ op = "hide", id = self.id })
end

--- Call the widget's render function and show the result.
function Widget:render()
  if self.render_fn then
    self:set(self.render_fn(self))
  end
end

--- Change the title or icon shown on the widget's tab.
function Widget:update(props)
  self.title = props.title or self.title
  self.icon = props.icon or self.icon
  if props.badge ~= nil then
    self.badge = tab_badge(props.badge)
  end
  if props.badge_hl ~= nil then
    self.badge_hl = props.badge_hl or nil
  end
  register(self)
end

local unplaced_told = {}

-- A widget the layout doesn't list can't show: say so, once.
local function placed(w)
  if M._listed(w.id) then
    return true
  end
  if not unplaced_told[w.id] then
    unplaced_told[w.id] = true
    say(
      "neovim-gpui",
      ("%q isn't in your layout, so it can't show. Add it to a dock in "
        .. "require(\"neovim_gpui\").layout(...)."):format(w.id),
      vim.log.levels.WARN
    )
  end
  return false
end

--- Show the widget's dock and select its tab.
function Widget:show()
  if placed(self) then
    M._send({ op = "show", id = self.id })
  end
end

--- Show the widget and give it keyboard focus, in Normal mode on the field
--- or row that had it last. opts.insert = true: Insert mode in its main
--- field (the autofocus one), for a command that starts typing, as
--- :Search does. opts.list = true: Normal mode on its list's rows. In a
--- widget that shows a Neovim window (gui.buffer), the cursor goes into the
--- window, unless opts.view = false: then the widget's lists and keys get
--- the keyboard.
function Widget:focus(opts)
  opts = opts or {}
  -- A widget showing a Neovim window: the keyboard goes there.
  local key = next(self._wanted or {})
  if key and opts.view ~= false then
    return self:focus_view(key)
  end
  if placed(self) then
    M._send({ op = "focus", id = self.id, insert = opts.insert or nil, list = opts.list or nil })
  end
end

--- Show the widget and put the keyboard in its text field (gui.input) with
--- this key, in Insert mode. Its text is selected, so typing replaces it.
function Widget:focus_input(key)
  if placed(self) then
    M._send({ op = "focus", id = self.id, input = tostring(key) })
  end
end

function Widget:remove()
  close_views(self)
  drop_markdown(self, 0)
  views[self] = nil
  release(self)
  if self._menu_owner then
    release(self._menu_owner)
  end
  owner_handlers[self] = nil
  if widgets[self.id] == self then
    widgets[self.id] = nil
  end
  M._send({ op = "unwidget", id = self.id })
end

function M.get_widget(id)
  return widgets[id]
end

--- Give the editor keyboard focus (from a widget), e.g. after opening a file.
function M.focus_editor()
  M._send({ op = "focus_editor" })
end

-- A path with its symlinks resolved, normalized; for a file that doesn't
-- exist yet, its folder resolved instead.
local function real_path(path)
  local real = vim.uv.fs_realpath(path)
  if not real then
    local dir = vim.uv.fs_realpath(vim.fs.dirname(path))
    real = dir and vim.fs.joinpath(dir, vim.fs.basename(path)) or path
  end
  return vim.fs.normalize(real)
end

-- The buffer named for file `path`, or nil. Neovim names a buffer with its
-- folders' symlinks resolved, so a path through a link (or macOS's /var,
-- behind /private/var) is resolved too when no name matches as written.
local function buf_for_file(path)
  local abs = vim.fs.normalize(vim.fn.fnamemodify(path, ":p"))
  local files = {}
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    local name = vim.api.nvim_buf_get_name(b)
    if name ~= "" then
      name = vim.fs.normalize(name)
      if name == abs then
        return b
      elseif vim.bo[b].buftype == "" then
        files[#files + 1] = { b, name }
      end
    end
  end
  -- Resolving looks at the disk: the target once, then each file buffer.
  local real = real_path(abs)
  for _, f in ipairs(files) do
    if real_path(f[2]) == real then
      return f[1]
    end
  end
end

--- Show file `path` in the current window as `:edit {path}` does, but
--- without `:edit`'s reload, which refuses a modified buffer (E37): when
--- the window already shows the file, leave it; when the file is loaded
--- in another buffer, switch to it with `:buffer`. Errors as `:edit` does.
function M.edit_file(path)
  local b = buf_for_file(path)
  if b == vim.api.nvim_get_current_buf() then
    return
  elseif b and vim.api.nvim_buf_is_loaded(b) then
    vim.cmd.buffer(b)
    return
  end
  vim.cmd.edit(vim.fn.fnameescape(path))
end

--- Open a file in the editor at a line (and column, from 1), in the
--- window last used for editing, and give the editor the keyboard (unless
--- opts.focus = false, as for a click that should leave the keyboard in
--- the panel).
function M.open_location(path, line, col, opts)
  local win = vim.api.nvim_get_current_win()
  if not is_normal_win(win) then
    win = nil
    for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
      if is_normal_win(w) then
        win = w
        break
      end
    end
  end
  if not win then
    return
  end
  vim.api.nvim_set_current_win(win)
  M.edit_file(path)
  if line then
    local last = vim.api.nvim_buf_line_count(0)
    line = math.max(1, math.min(line, last))
    pcall(vim.api.nvim_win_set_cursor, win, { line, math.max(0, (col or 1) - 1) })
    vim.cmd("normal! zz")
  end
  if not (opts and opts.focus == false) then
    M.focus_editor()
  end
end

-- A heading's anchor as GitHub makes it (markdown.rs does the same).
local function slug(text)
  return (vim.trim(text):lower():gsub("[^%w%s_-]", ""):gsub("%s", "-"))
end

local outside = {
  png = true, jpg = true, jpeg = true, gif = true, svg = true, webp = true,
  pdf = true, mp4 = true, mov = true, zip = true,
}

--- A link in gui.markdown to a file, with no on_link to say what to do:
--- open it in the editor (at the heading `anchor` names, if any), or with
--- the system for images and the like.
function M._open_path(path, anchor)
  path = vim.fs.normalize(path)
  if not vim.uv.fs_stat(path) then
    say("neovim-gpui", "Can't find " .. vim.fn.fnamemodify(path, ":~:."), vim.log.levels.WARN)
    return
  end
  local ext = (path:match("%.(%w+)$") or ""):lower()
  if outside[ext] then
    vim.ui.open(path)
    return
  end
  local line
  if anchor and anchor ~= "" and vim.fn.isdirectory(path) == 0 then
    local seen, fence = {}, false
    for i, l in ipairs(vim.fn.readfile(path)) do
      if l:match("^%s*```") or l:match("^%s*~~~") then
        fence = not fence
      end
      local text = not fence and l:match("^#+%s+(.-)%s*#*$")
      if text then
        local s = slug(text)
        local name = seen[s] and (s .. "-" .. seen[s]) or s
        seen[s] = (seen[s] or 0) + 1
        if name == anchor:lower() then
          line = i
          break
        end
      end
    end
  end
  M.open_location(path, line)
end

--- Check a plugin's setup() options against its defaults: unknown keys
--- (with a "did you mean" for a near miss) and values of the wrong type,
--- one level into tables of named fields. Each problem warns once per
--- Neovim, and this never throws. `extra` names options with no default
--- (true for any value, or the types they take) or overrides a default's
--- type. `renamed` maps options' old names to their new ones: an old name
--- warns that it "is now" the new one, and its value moves there (the new
--- name's wins if both are given). Returns the problems, and the options to
--- use: `opts` with the old names moved.
---@param name string e.g. "myplugin.setup"
---@param defaults table
---@param opts any
---@param extra? table<string, true|string|string[]>
---@param renamed? table<string, string>
---@return string[]
---@return any opts
function M.check_opts(name, defaults, opts, extra, renamed)
  return require("neovim_gpui.options").check(name, defaults, opts, extra, renamed)
end

--- A message that says where it comes from: "<source>: <msg>" through
--- vim.notify, with { title = source } for nvim-notify and noice. The
--- source is the panel's title ("Terminal", "Tests"), or "neovim-gpui" for
--- the app itself. level is a vim.log.levels value, INFO by default.
---@param source string
---@param msg any
---@param level? integer
M.message = require("neovim_gpui.message")

--- Whether `win` is a normal editor window: valid, not a float and not an
--- external window (a buffer a widget shows in a dock).
---@param win integer?
---@return boolean
M.is_normal_win = is_normal_win

--- The normal window to act on in tab page `tab` (the current one by
--- default): the current window if it's normal, else the last normal
--- window entered in that tab, else its first. Nil if it has none.
---@param tab integer?
---@return integer?
M.normal_win = require("neovim_gpui.win").normal_win

--- The ids of all widgets, sorted.
function M.widget_ids()
  local ids = vim.tbl_keys(widgets)
  table.sort(ids)
  return ids
end

---------------------------------------------------------------------------
-- Status bar items
---------------------------------------------------------------------------

local StatusItem = {}
StatusItem.__index = StatusItem
local project_item

--- The `project` item: the folder Neovim is in, at the left of the title
--- bar. Click it to open another folder.
project_item = function()
  local item = M.status_item({ id = "project" })
  local function update()
    local cwd = vim.fn.getcwd()
    item:set({
      icon = "folder",
      text = { { vim.fn.fnamemodify(cwd, ":t"), "gui.fg" } },
      tooltip = vim.fn.fnamemodify(cwd, ":~") .. " (click for recent folders)",
      on_click = function()
        M.open_recent()
      end,
    })
  end
  update()
  vim.api.nvim_create_autocmd("DirChanged", {
    group = vim.api.nvim_create_augroup("neovim_gpui_project", { clear = true }),
    callback = update,
  })
end

--- Make an item for the status bar or the title bar. It shows where the
--- user's layout (M.layout) puts it, and nowhere else.
---
--- spec: id (the user's layout can name it by this), content (as :set).
---
--- Returns an item with :set{ icon, text, hl, icon_hl, tooltip, on_click,
--- busy } (busy: a spinner in place of the icon; text: chunks, icons and
--- dots as in a badge) and :remove().
function M.status_item(spec)
  assert(type(spec) == "table" and type(spec.id) == "string", "status item needs an id")
  local old = status_items[spec.id]
  if old then
    old:remove()
  end
  local item = setmetatable({ id = spec.id }, StatusItem)
  status_items[item.id] = item
  owner_handlers[item] = {}
  item:set(spec.content or {})
  return item
end

function StatusItem:set(content)
  release(self)
  self.content = content
  use_group(content.hl)
  use_group(content.icon_hl)
  M._send({
    op = "status",
    id = self.id,
    icon = content.icon,
    icon_hl = content.icon_hl,
    text = spans(content.text, content.hl),
    tooltip = content.tooltip,
    on_click = content.on_click and handler(self, content.on_click) or nil,
    busy = content.busy and true or nil,
    menu = content.menu and serialize(self, { t = "status_menu", menu = content.menu }).menu or nil,
  })
end

function StatusItem:remove()
  release(self)
  owner_handlers[self] = nil
  if status_items[self.id] == self then
    status_items[self.id] = nil
  end
  M._send({ op = "unstatus", id = self.id })
end

---------------------------------------------------------------------------
-- Docks
---------------------------------------------------------------------------

-- The widget showing a Neovim window, if it's one of theirs.
local function view_owner(win)
  for w, list in pairs(views) do
    for _, v in pairs(list) do
      if v.win == win then
        return w
      end
    end
  end
end

-- The last window the cursor was in that isn't a widget's, for going back
-- to the editor from one.
local editor_win
vim.api.nvim_create_autocmd("WinEnter", {
  group = vim.api.nvim_create_augroup("neovim_gpui.editor_win", { clear = true }),
  callback = function()
    local win = vim.api.nvim_get_current_win()
    if not view_owner(win) and is_normal_win(win) then
      editor_win = win
    end
  end,
})

--- `<C-w>` and a direction ("h", "j", "k", "l"), with the docks as
--- neighbours: where Neovim has no window that way, the keyboard goes to
--- the dock on that side (the bottom dock below). In a Neovim window a
--- widget shows (a terminal in the bottom dock), it leaves toward the
--- editor or the dock that way. Otherwise it's `:wincmd`, with the count.
--- The GUI maps <C-w>h/j/k/l (and <C-w><C-h>, <C-w><Left>, ...) to this
--- unless you've mapped them; call it from your own mappings
--- (`<C-h>` = `function() gui.wincmd("h") end`) to keep the docks in reach.
--- With a panel's keyboard (a panel runs a Ctrl or Alt chord you mapped
--- that it doesn't use itself), it moves from that panel, as the panel's
--- own <C-w> does (#375).
--- From Visual mode, going into a dock keeps the selection (as a click
--- does, so the agent panel still has it); anything else ends Visual mode
--- first, as Neovim's own v_CTRL-W does.
function M.wincmd(dir)
  local count = vim.v.count1
  local win = vim.api.nvim_get_current_win()
  local function end_visual()
    if vim.fn.mode():find("^[vV\22]") then
      vim.cmd("normal! \27")
    end
  end
  local owner = view_owner(win)
  if owner then
    end_visual()
    M._send({ op = "wincmd", dir = dir, widget = owner.id })
    return
  end
  -- A panel has the keyboard: the move is from its dock, as its own <C-w>.
  for id, w in pairs(widgets) do
    if w.focused and w.visible then
      M._send({ op = "wincmd", dir = dir, widget = id })
      return
    end
  end
  if count == 1 and is_normal_win(win)
    and vim.fn.winnr(dir) == vim.fn.winnr() then
    M._send({ op = "wincmd", dir = dir })
    return
  end
  end_visual()
  vim.cmd(count .. "wincmd " .. dir)
end

--- The GUI moved the keyboard to a widget with <C-w> (M.wincmd).
-- Out of a widget's Neovim window, to the editor window the cursor was in
-- before.
local function leave_view()
  if not view_owner(vim.api.nvim_get_current_win()) then
    return
  end
  local win = editor_win
  if not (win and vim.api.nvim_win_is_valid(win)
    and vim.api.nvim_win_get_tabpage(win) == vim.api.nvim_get_current_tabpage()) then
    -- None yet (the first window gets no WinEnter): the first of the
    -- tab page's windows.
    win = nil
    for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
      if not view_owner(w) and is_normal_win(w) then
        win = w
        break
      end
    end
  end
  if win then
    vim.api.nvim_set_current_win(win)
  end
end

--- The GUI moved the keyboard to a widget with <C-w> (M.wincmd), maybe
--- from another widget's Neovim window (a terminal), which it leaves.
function M._focus(id)
  local w = widgets[id]
  if w then
    if view_owner(vim.api.nvim_get_current_win()) ~= w then
      leave_view()
    end
    w:focus()
  end
end

--- The GUI moved the keyboard back to the editor with <C-w>: out of a
--- widget's Neovim window too.
function M._to_editor()
  leave_view()
  M.focus_editor()
end

-- <C-w> and the key after it, spelled as gui.wincmd takes them.
local term_dirs = {
  h = "h", ["\8"] = "h", ["<Left>"] = "h",
  j = "j", ["\10"] = "j", ["<Down>"] = "j",
  k = "k", ["\11"] = "k", ["<Up>"] = "k",
  l = "l", ["\12"] = "l", ["<Right>"] = "l",
  w = "w", ["\23"] = "w", p = "p", c = "c", q = "q",
}

--- <C-w> in Terminal mode. In a terminal a widget shows (the terminal
--- panel), the next key is a window command as in Normal mode (h, j, k, l,
--- w, p, c); `<C-w>.` sends <C-w> itself, and any other key goes to the
--- terminal after <C-w>. Elsewhere <C-w> goes to the terminal.
function M.term_ctrl_w()
  local chan = vim.b.terminal_job_id
  local function send(keys)
    if chan then
      pcall(vim.api.nvim_chan_send, chan, keys)
    end
  end
  if not view_owner(vim.api.nvim_get_current_win()) then
    send("\23")
    return
  end
  local ok, key = pcall(vim.fn.getcharstr)
  if not ok then
    return
  end
  local named = vim.fn.keytrans(key)
  local dir = term_dirs[key] or term_dirs[named]
  if dir then
    M.wincmd(dir)
  elseif key == "." then
    send("\23")
  elseif named ~= "<Esc>" then
    send("\23" .. key)
  end
end


-- Keys for the docks and widgets, shown in the tooltips of their buttons
-- and tabs: normal-mode mappings to <Plug>(gpui-toggle-left),
-- <Plug>(gpui-focus-{widget}) and so on, or to the same :Gpui commands.
local shortcuts_pending = false
-- The last shortcuts op sent.
local last_shortcuts

local function shortcut_action(rhs)
  if type(rhs) ~= "string" then
    return nil
  end
  local plug = rhs:match("^<Plug>%(gpui%-(.+)%)$")
  if plug then
    return plug
  end
  local verb, arg = rhs:match("^<[Cc][Mm][Dd]>Gpui (%a+) ([%w%-_%.]+)<[Cc][Rr]>$")
  if not verb then
    verb, arg = rhs:match("^:Gpui (%a+) ([%w%-_%.]+)<[Cc][Rr]>$")
  end
  return verb and (verb .. "-" .. arg) or nil
end

-- Whether `lhs` (as keytrans() writes it) is one Ctrl or Alt chord:
-- `<C-H>`, `<M-x>`, `<C-S-Tab>`, not `<D-b>` or `<C-x><C-r>`.
local function is_chord(lhs)
  local mods = lhs:match("^<(%a%-[%a%-]*).+>$")
  return mods ~= nil and lhs:find("><", 1, true) == nil
    and (mods:find("[CcMmAa]%-") ~= nil)
end

local function send_shortcuts()
  shortcuts_pending = false
  local keys, ours, mapped, chords = {}, {}, {}, {}
  for _, m in ipairs(vim.api.nvim_get_keymap("n")) do
    local lhs = m.lhsraw and vim.fn.keytrans(m.lhsraw) or m.lhs
    -- Any Normal-mode mapping of a Ctrl or Alt chord, which a panel runs
    -- when it doesn't use the chord itself (#375).
    if is_chord(lhs) then
      table.insert(chords, lhs)
    end
    local action = shortcut_action(m.rhs)
    if action then
      -- Every key for the app's keys, which a panel runs (#369); `keys`
      -- has one per action, for the tooltips.
      table.insert(mapped, lhs)
      -- The user's own key wins over the app's default, then the shortest:
      -- <D-b> over <Leader>tb.
      local default = (m.desc or ""):find("^neovim%-gpui: ") ~= nil
      local old = keys[action]
      if not old or (ours[action] and not default)
        or (ours[action] == default and #lhs < #old) then
        keys[action], ours[action] = lhs, default
      end
    end
  end
  local op = {
    op = "shortcuts",
    keys = next(keys) and keys or vim.empty_dict(),
    mapped = mapped,
    chords = chords,
    -- How long a panel waits for the rest of a key like <Leader>e.
    timeoutlen = vim.o.timeout and vim.o.timeoutlen or nil,
  }
  -- A panel getting the keyboard looks again: send only what changed.
  if vim.deep_equal(op, last_shortcuts) then
    return
  end
  last_shortcuts = op
  M._send(op)
end

--- Mappings may have changed: tell the GUI the docks' and widgets' keys
--- again, once this event-loop turn is over.
function M._shortcuts_changed()
  if not shortcuts_pending then
    shortcuts_pending = true
    vim.schedule(send_shortcuts)
  end
end

local shortcuts_group = vim.api.nvim_create_augroup("neovim_gpui.shortcuts", { clear = true })
vim.api.nvim_create_autocmd({ "SourcePost", "FocusGained" }, {
  group = shortcuts_group,
  callback = function()
    M._shortcuts_changed()
  end,
})
vim.api.nvim_create_autocmd("OptionSet", {
  group = shortcuts_group,
  pattern = { "timeout", "timeoutlen" },
  callback = function()
    M._shortcuts_changed()
  end,
})

for _, side in ipairs({ "left", "right", "bottom" }) do
  for _, action in ipairs({ "toggle", "open", "close" }) do
    vim.keymap.set({ "n", "v", "i", "c", "t" }, ("<Plug>(gpui-%s-%s)"):format(action, side), function()
      M.dock(action, side)
    end, { desc = ("neovim-gpui: %s the %s dock"):format(action, side) })
  end
  vim.keymap.set({ "n", "v", "i", "c", "t" }, "<Plug>(gpui-focus-" .. side .. ")", function()
    M.focus_dock(side)
  end, { desc = "neovim-gpui: focus the " .. side .. " dock" })
end

--- Open a dock (left, right or bottom) and give the keyboard to the panel
--- showing in it, as `:Gpui focus left` does.
function M.focus_dock(side)
  M._send({ op = "focus_dock", side = side })
end

--- Show, hide or toggle a dock: action is "toggle" | "open" | "close", side
--- is "left" | "right" | "bottom".
function M.dock(action, side)
  M._send({ op = "dock", action = action, side = side })
end

---------------------------------------------------------------------------
-- The user's layout: what goes in each dock and bar zone
---------------------------------------------------------------------------

local DOCKS = { left = true, right = true, bottom = true }
local ZONES = { left = true, center = true, right = true }
local BARS = { status = true, titlebar = true }

-- The layout in use: its module (nil for a table), the widget ids its docks
-- list, and what's being watched to load it again.
local current = { module = nil, widgets = {} }
local watchers = {}
local reload_timer
local error_notice

--- Whether the user's layout puts a widget in a dock.
function M._listed(id)
  return current.widgets[id] == true
end

--- What a g:neovim_gpui table does to the ext_* options: the one rule the
--- app, the startup wait and :checkhealth all go by. `off` lists the options
--- the app turns off (it sends them on with the config); `warning` says what
--- it can't do as asked.
---
--- An ext_* option's own value wins; without one, native_ui = false turns
--- off ext_cmdline, ext_popupmenu and ext_messages (not ext_tabline).
--- ext_cmdline stays on while ext_messages is on, since Neovim's
--- ext_messages implies it: Neovim would go on sending the command line to
--- the app and draw none of its own.
---@param config table
---@return { off: string[], warning: string? }
function M._ext_plan(config)
  local function off(name)
    if type(config[name]) == "boolean" then return not config[name] end
    return config.native_ui == false and name ~= "ext_tabline"
  end
  local plan = { off = {} }
  for _, name in ipairs({ "ext_cmdline", "ext_popupmenu", "ext_messages", "ext_tabline" }) do
    if off(name) and (name ~= "ext_cmdline" or off("ext_messages")) then
      plan.off[#plan.off + 1] = name
    end
  end
  if off("ext_cmdline") and not off("ext_messages") then
    plan.warning = "The command line can't be turned off while ext_messages is on"
      .. " (Neovim's ext_messages needs it)."
  end
  return plan
end

-- The ids the bars list (a set) that are neither a built-in item nor one a
-- plugin has made, sorted, each with the id it's a near miss of, if any
-- (#305). A bundled plugin's item may just not be made yet, so it's no
-- near miss of anything.
local function unknown_items(items)
  local options = require("neovim_gpui.options")
  local known = vim.list_extend(vim.tbl_keys(status_items), options.BUILTIN_ITEMS)
  vim.list_extend(known, options.BUNDLED_ITEMS)
  local out = {}
  for id in pairs(items or {}) do
    if not status_items[id] and not vim.tbl_contains(options.BUILTIN_ITEMS, id) then
      local near = not vim.tbl_contains(options.BUNDLED_ITEMS, id) and options.closest(id, known) or nil
      out[#out + 1] = { id = id, near = near }
    end
  end
  table.sort(out, function(a, b)
    return a.id < b.id
  end)
  return out
end

--- For :checkhealth: whether a layout is set (and its module), the widget
--- ids it lists, which of those no plugin has made, the status items its
--- bars list that no plugin has made (with a near miss), and whether its
--- bars list the `tabpages` item, and the last layout rejected since one
--- applied, if any.
function M._layout_health()
  local listed = vim.tbl_keys(current.widgets)
  table.sort(listed)
  local missing = vim.tbl_filter(function(id)
    return widgets[id] == nil
  end, listed)
  return {
    set = current.set == true,
    module = current.module,
    listed = listed,
    missing = missing,
    unknown_items = unknown_items(current.items),
    tabpages = (current.items or {}).tabpages == true,
    error = current.error,
  }
end

-- An entry's id: a string, or anything with an `id` (a widget, a status
-- item). nil and false are skipped, for plugins that aren't installed.
local function entry_id(entry, where)
  if type(entry) == "string" then
    return entry
  elseif type(entry) == "table" and type(entry.id) == "string" then
    if where.bar and getmetatable(entry) == Widget then
      error(("%s: %q is a widget; widgets go in left, right or bottom"):format(where.name, entry.id), 0)
    elseif not where.bar and getmetatable(entry) == StatusItem then
      error(("%s: %q is a status item; those go in status or titlebar"):format(where.name, entry.id), 0)
    end
    return entry.id
  end
  error(("%s: entries are ids or widgets, not %s"):format(where.name, vim.inspect(entry)), 0)
end

-- The ids in a list, in order, skipping holes (nil entries).
local function ids(list, where)
  if type(list) ~= "table" then
    error(("%s should be a list, not %s"):format(where.name, vim.inspect(list)), 0)
  end
  local out = {}
  for i = 1, table.maxn(list) do
    if list[i] then
      out[#out + 1] = entry_id(list[i], where)
    end
  end
  return out
end

-- Check a layout table and turn it into the op the GUI takes.
local function compose(t, name)
  if type(t) ~= "table" then
    error(("the layout should be a table, not %s"):format(vim.inspect(t)), 0)
  end
  local op = { op = "layout", name = name or "" }
  local widgets = {}
  for key, value in pairs(t) do
    if DOCKS[key] then
      op[key] = ids(value, { name = key })
      for _, id in ipairs(op[key]) do
        widgets[id] = true
      end
    elseif BARS[key] then
      if type(value) ~= "table" then
        error(("%s should be a table of zones (left, center, right)"):format(key), 0)
      end
      op[key] = {}
      for zone, list in pairs(value) do
        if not ZONES[zone] then
          error(("%s.%s: the zones are left, center and right"):format(key, tostring(zone)), 0)
        end
        op[key][zone] = ids(list, { name = key .. "." .. zone, bar = true })
      end
    else
      error(("unknown key %q: a layout has left, right, bottom, status and titlebar"):format(tostring(key)), 0)
    end
  end
  return op, widgets
end

-- The file a Lua module loads from, if it's on the runtimepath.
local function module_file(name)
  local rel = name:gsub("%.", "/")
  return vim.api.nvim_get_runtime_file("lua/" .. rel .. ".lua", false)[1]
    or vim.api.nvim_get_runtime_file("lua/" .. rel .. "/init.lua", false)[1]
end

local function stop_watching()
  for _, w in ipairs(watchers) do
    w:stop()
    w:close()
  end
  watchers = {}
end

local load_module

-- Watch files (by path) and load the layout again when one is saved.
-- Editors often save by writing a new file and renaming it over the old
-- one, so watch each file's folder rather than the file.
local function watch(files)
  stop_watching()
  local dirs = {}
  for _, path in ipairs(files) do
    path = vim.fs.normalize(path)
    local dir = vim.fs.dirname(path)
    dirs[dir] = dirs[dir] or {}
    dirs[dir][vim.fs.basename(path)] = true
  end
  for dir, names in pairs(dirs) do
    local handle = vim.uv.new_fs_event()
    if handle then
      local ok = handle:start(dir, {}, function(err, filename)
        if err or not (filename and names[filename]) then
          return
        end
        -- One save can be several events: load once they stop.
        vim.schedule(function()
          reload_timer = reload_timer or vim.uv.new_timer()
          reload_timer:stop()
          reload_timer:start(100, 0, vim.schedule_wrap(function()
            if current.module then
              load_module(current.module)
            end
          end))
        end)
      end)
      if ok then
        watchers[#watchers + 1] = handle
      else
        handle:close()
      end
    end
  end
end

local function apply(op, widgets, module)
  -- The status items the bars list, for :checkhealth.
  local items = {}
  for _, bar in ipairs({ "status", "titlebar" }) do
    for _, list in pairs(op[bar] or {}) do
      for _, id in ipairs(list) do
        items[id] = true
      end
    end
  end
  current = { module = module, widgets = widgets, items = items, set = true, op = op }
  unplaced_told = {}
  if error_notice then
    error_notice:close()
    error_notice = nil
  end
  M._send(op)
  -- A bar item that's a near miss of a known one ("Mode", "branch_picker")
  -- would take no room with no sign: say so, once plugins have made their
  -- items at startup.
  local function check_items()
    if current.items ~= items then
      return
    end
    for _, u in ipairs(unknown_items(items)) do
      if u.near then
        say("neovim-gpui", ('layout: no status item "%s". Did you mean "%s"?'):format(u.id, u.near),
          vim.log.levels.WARN)
      end
    end
  end
  if vim.v.vim_did_enter == 1 then
    check_items()
  else
    vim.api.nvim_create_autocmd("VimEnter", {
      group = vim.api.nvim_create_augroup("neovim_gpui_layout_items", { clear = true }),
      once = true,
      callback = check_items,
    })
  end
end

-- Something's wrong with the layout: keep the last good one and say what,
-- with a button to the line when the message names one. `files` are the
-- files the layout loaded, for a name Lua shortened.
local function report_error(msg, files)
  -- Neovim's module loader puts itself in front of the module's error.
  msg = tostring(msg):gsub("^vim/[%w_/.]+:%d+: ", "")
  local named, line = msg:match("^([^:\n]+%.lua):(%d+):")
  named = named or msg:match("^([^:\n]+%.lua):")
  local file = named
  -- Lua keeps only the end of a long path ("...me/layout.lua").
  if named and vim.startswith(named, "...") then
    file = nil
    for _, f in ipairs(files or {}) do
      if vim.endswith(f, named:sub(4)) then
        file = f
        break
      end
    end
  end
  if not (file and vim.uv.fs_stat(file)) then
    file = nil
  else
    msg = vim.fn.fnamemodify(file, ":~") .. msg:sub(#named + 1)
  end
  -- For :checkhealth, until a layout applies (#329).
  current.error = msg
  if error_notice then
    error_notice:close()
  end
  -- With a file to open it stays until it's fixed (or dismissed).
  error_notice = M.notify("neovim-gpui layout: " .. msg, vim.log.levels.ERROR, {
    actions = file and {
      {
        label = "Open",
        icon = "file-code",
        on_click = function()
          M.open_location(file, tonumber(line))
        end,
      },
    } or nil,
    timeout = not file and 8000 or nil,
  })
end

-- Load a layout module: require it afresh (and the user's own modules it
-- requires, from their config), use what it returns, and watch its files.
load_module = function(name)
  local file = module_file(name)
  if not file then
    report_error(("can't find the module %q (lua/%s.lua)"):format(name, name:gsub("%.", "/")))
    return
  end
  local config = vim.fs.normalize(vim.fn.stdpath("config")) .. "/"
  -- The user's own modules this layout loaded last time: load them afresh
  -- too, so a widget of their own picks up edits.
  for dep in pairs(current.deps or {}) do
    package.loaded[dep] = nil
  end
  package.loaded[name] = nil
  local deps, files = {}, { file }
  local real_require = require
  _G.require = function(mod)
    if type(mod) == "string" and mod ~= name and not deps[mod] then
      local path = module_file(mod)
      if path and vim.startswith(vim.fs.normalize(path), config) then
        deps[mod] = true
        files[#files + 1] = path
      end
    end
    return real_require(mod)
  end
  local ok, result = xpcall(real_require, function(err)
    return tostring(err)
  end, name)
  _G.require = real_require
  watch(files)
  if not ok then
    -- `require` wraps the module's error; the first line says where.
    report_error(result:gsub("^error loading module '[^']*' from file '[^']*':\n%s*", ""), files)
    current.deps = deps
    return
  end
  local composed, op, widgets = pcall(function()
    return compose(result, name)
  end)
  if not composed then
    report_error(file .. ": " .. tostring(op))
    current.deps = deps
    return
  end
  apply(op, widgets, name)
  current.deps = deps
end

--- Lay out the docks and bars. `layout` is a table, or the name of a Lua
--- module that returns one, which is loaded again whenever it's saved:
---
---   require("neovim_gpui").layout("me.layout")  -- lua/me/layout.lua
---
---   return {
---     left = { "file-tree", "git-explorer" },
---     bottom = { "problems" },
---     status = { left = { "mode" }, right = { "search", "ruler" } },
---     titlebar = { left = { "project" }, center = { "title" }, right = { "docks" } },
---   }
---
--- Entries are ids or widgets and status items; nil entries are skipped.
--- Nothing shows that the layout doesn't list. Call it again to switch
--- layouts: each module remembers its own dock sizes. A module given
--- before startup is done loads once plugins have.
function M.layout(layout)
  if type(layout) == "string" then
    stop_watching()
    current.module = layout
    if vim.v.vim_did_enter == 1 then
      load_module(layout)
    else
      vim.api.nvim_create_autocmd("VimEnter", {
        group = vim.api.nvim_create_augroup("neovim_gpui_layout", { clear = true }),
        once = true,
        callback = function()
          if current.module == layout then
            load_module(layout)
          end
        end,
      })
    end
    return
  end
  -- A mistake keeps the last layout that worked and says what, as for a
  -- module, rather than stopping the rest of init.lua (#307).
  local ok, op, widgets = pcall(compose, layout)
  if not ok then
    report_error(op)
    return
  end
  stop_watching()
  pcall(vim.api.nvim_del_augroup_by_name, "neovim_gpui_layout")
  apply(op, widgets, nil)
end

--- The layout module in use, if the layout came from one.
function M.layout_module()
  return current.module
end

--- require() a module, or nil if it isn't installed: for layouts shared
--- between machines that don't all have every plugin.
function M.try(name)
  local ok, mod = pcall(require, name)
  if ok then
    return mod
  end
  if not tostring(mod):find("module '" .. name .. "' not found", 1, true) then
    -- It's there but broken: say so rather than hide it.
    say("neovim-gpui", tostring(mod), vim.log.levels.ERROR)
  end
  return nil
end

---------------------------------------------------------------------------
-- Notifications with buttons (gui.notify)
---------------------------------------------------------------------------

local notices = {} -- [id] = the owner of its handlers
local notice_ops = {} -- [id] = its op, to send a new window again (#314)
local next_notice = 1

local Notice = {}
Notice.__index = Notice

--- A notification at the bottom right of the editor, like vim.notify's
--- but with buttons: gui.notify("Part 1 passed", vim.log.levels.INFO,
--- { actions = { { label = "Scaffold part 2", icon = "plus", on_click =
--- function() ... end } } }). Clicking a button runs it and closes the
--- notification. It stays while it has actions; otherwise it goes after a
--- few seconds. opts.timeout (ms) sets when it goes either way. Returns a
--- handle with :close(), and opts.replace = handle replaces one in place.
function M.notify(msg, level, opts)
  opts = opts or {}
  local id
  if type(opts.replace) == "table" and notices[opts.replace.id] then
    id = opts.replace.id
    release(notices[id])
  else
    id = next_notice
    next_notice = next_notice + 1
    notices[id] = {}
    owner_handlers[notices[id]] = {}
  end
  local owner = notices[id]
  owner_handlers[owner] = owner_handlers[owner] or {}
  local actions = {}
  for i = 1, table.maxn(opts.actions or {}) do
    local a = opts.actions[i]
    if a then
      actions[#actions + 1] = serialize(owner, a)
    end
  end
  notice_ops[id] = {
    op = "notify",
    id = id,
    text = tostring(msg),
    level = level or vim.log.levels.INFO,
    actions = actions,
    timeout = opts.timeout,
  }
  M._send(notice_ops[id])
  return setmetatable({ id = id }, Notice)
end

--- Close the notification, if it's still up.
function Notice:close()
  if notices[self.id] then
    M._send({ op = "unnotify", id = self.id })
    M._unnotify(self.id)
  end
end

--- Whether it's still up.
function Notice:is_open()
  return notices[self.id] ~= nil
end

---------------------------------------------------------------------------
-- Models: the data behind lists, trees and Markdown views
---------------------------------------------------------------------------

local models = {}
local next_model = 1

-- Log models' byte budget: a burst of output (until a second goes by
-- without any) sends at most max_bytes; past that, LOG_TAIL bytes of what
-- comes are kept and shown with how much was skipped, each LOG_EVERY ms
-- and when the output pauses for LOG_PAUSE ms (or log:flush()).
local LOG_MAX_BYTES = 1024 * 1024
local LOG_TAIL = 64 * 1024
local LOG_QUIET = 1000
local LOG_EVERY = 1000
local LOG_PAUSE = 200

-- Changes to one model in one event loop turn go out as one op.
local function change(model, c)
  local last = queue[#queue]
  if last and last.op == "model" and last.id == model.id then
    local prev = last.changes[#last.changes]
    if (c.k == "append" or c.k == "log") and prev.k == c.k then
      -- A streamed answer: one append per loop turn, not per chunk.
      local parts = merged[prev]
      if not parts then
        parts = { prev.text }
        merged[prev] = parts
      end
      parts[#parts + 1] = c.text
      return
    end
    table.insert(last.changes, c)
  else
    M._send({ op = "model", id = model.id, changes = { c } })
  end
end

-- An item as the GUI reads it: key as a string, text as chunks.
local function norm_item(item)
  local out = {
    key = tostring(item.key),
    text = spans(item.text or item.key, item.hl),
    icon = item.icon,
    icon_hl = item.icon_hl,
    desc = spans(item.desc, item.desc_hl or "gui.muted"),
    badge = spans(item.badge, item.badge_hl),
    tooltip = item.tooltip,
    has_children = item.has_children,
    expanded = item.expanded,
    busy = item.busy or nil,
    mono = item.mono or nil,
    wrap = item.wrap or nil,
  }
  if item.cells then
    local cells = {}
    for k, v in pairs(item.cells) do
      cells[tostring(k)] = spans(v)
    end
    out.cells = cells
  end
  if item.actions then
    local ids = {}
    for i, id in ipairs(item.actions) do
      ids[i] = tostring(id)
    end
    out.actions = ids
  end
  use_group(item.icon_hl)
  if item.children then
    local children = {}
    for i, c in ipairs(item.children) do
      children[i] = norm_item(c)
    end
    out.children = children
  end
  return out
end

local function norm_items(items)
  local out = {}
  for i, item in ipairs(items or {}) do
    out[i] = norm_item(item)
  end
  return out
end

local Model = {}
Model.__index = Model

local function new_model(kind, opts)
  opts = opts or {}
  local m = setmetatable({
    id = next_model,
    kind = kind,
    load = opts.load,
    on_expand = opts.on_expand,
    _items = {}, -- the top level, normalized, as last sent
    -- What the window has, mirrored: every item by key (the plugin's own
    -- table), its parent and children's keys, and which nodes are open.
    _nodes = {},
    _kids = {},
    _expanded = {},
    -- Whether nodes that left were open, by key (see forget).
    _gone = {},
    _gone_order = {},
  }, Model)
  next_model = next_model + 1
  models[m.id] = m
  return m
end

local ROOT = {} -- the key of the top level in _kids

-- Forget a node and everything under it (it left the window's tree).
local REMEMBERED = 10000

local function forget(m, key)
  for _, k in ipairs(m._kids[key] or {}) do
    if m._nodes[k] and m._nodes[k].parent == key then
      forget(m, k)
    end
  end
  -- Remember whether it was open, so it is again if it comes back (a
  -- filter cleared), as the window does; the oldest go past REMEMBERED.
  local node = m._nodes[key]
  if node and (node.item.has_children or (node.item.children and #node.item.children > 0)) then
    if m._gone[key] == nil then
      m._gone_order[#m._gone_order + 1] = key
      if #m._gone_order > REMEMBERED * 2 then
        local keep = {}
        for i = #m._gone_order - REMEMBERED + 1, #m._gone_order do
          keep[#keep + 1] = m._gone_order[i]
        end
        for i = 1, #m._gone_order - REMEMBERED do
          m._gone[m._gone_order[i]] = nil
        end
        m._gone_order = keep
      end
    end
    m._gone[key] = m._expanded[key] == true
  end
  m._kids[key] = nil
  m._nodes[key] = nil
  m._expanded[key] = nil
end

-- Record `items` as the children of `parent` (ROOT for the top level),
-- the way the window's tree takes them: a key that was there keeps its
-- state, and its loaded children unless it brings its own.
local function record(m, parent, items)
  local keep = {}
  for _, item in ipairs(items) do
    keep[tostring(item.key)] = true
  end
  for _, k in ipairs(m._kids[parent] or {}) do
    if not keep[k] and m._nodes[k] and m._nodes[k].parent == parent then
      forget(m, k)
    end
  end
  local keys = {}
  for i, item in ipairs(items) do
    local key = tostring(item.key)
    keys[i] = key
    local old = m._nodes[key]
    if old and old.parent ~= parent then
      -- Moved here from elsewhere: it starts again (open if it was).
      forget(m, key)
      old = nil
    end
    m._nodes[key] = { item = item, parent = parent }
    local can_expand = item.has_children or (item.children and #item.children > 0)
    if not old then
      local start = item.expanded
      if m._gone[key] ~= nil then
        start = m._gone[key]
      end
      m._expanded[key] = (start and can_expand) and true or nil
    elseif not can_expand then
      m._expanded[key] = nil
    end
    if item.children then
      record(m, key, item.children)
    elseif not item.has_children then
      for _, k in ipairs(m._kids[key] or {}) do
        forget(m, k)
      end
      m._kids[key] = nil
    end
  end
  m._kids[parent] = keys
end

local function parent_key(parent)
  if parent == nil then
    return ROOT
  end
  return tostring(parent)
end

--- A list's data. Items are tables:
---   key        unique id (string or number); events name items by it
---   text       a string or { { text, hl }, ... } chunks; defaults to key
---   hl         highlight group for a plain-string text
---   icon       a glyph; icon_hl its highlight group
---   desc       quieter text after it (desc_hl, default "gui.muted")
---   badge      short text at the right edge (badge_hl); chunks can be
---              icons ({ icon = "star", hl = ... }) or dots (gui.dot(hl))
---   tooltip    text shown on hover
---   mono       set text in the editor's font (code, keys); desc stays UI
---   wrap       let the text (and desc) wrap onto more lines
function M.list_model()
  return new_model("list")
end

--- A tree's data. Items take the list fields plus:
---   has_children   can be expanded; children are loaded on first expand
---   expanded       start expanded (only when the key first appears: after
---                  that the user's choice is kept; use :expand() to change it)
---   children       children given up front (small trees)
--- opts.load(key, done) loads a node's children: call done(items), now or
--- later (after async work). opts.on_expand(args) is called when the user
--- (or a reveal) opens or closes a node: args.key, args.expanded, args.item,
--- args.via ("user" or "reveal").
function M.tree_model(opts)
  return new_model("tree", opts)
end

--- Markdown text, which can be streamed in with :append().
function M.text_model()
  return new_model("text")
end

--- A process's output for gui.log{}: :append(text) as it streams (ANSI
--- colours and carriage returns work), :clear(). opts.max_lines (10000 by
--- default, 0 for no limit) drops lines from the top. opts.max_bytes (1 MB
--- by default, 0 for no limit) bounds what a burst of output sends to the
--- window: past it, the model holds the output back and shows how much it
--- skipped and the last 64 KB, once a second and when the output stops.
--- Source locations in it (src/main.rs:12:5) open on click: relative
--- paths resolve against opts.cwd (default: Neovim's), and
--- opts.on_link(args) replaces opening them (args.path as written,
--- args.abs resolved if the file exists, args.line, args.col). Both can be
--- changed later (log.cwd = root).
function M.log_model(opts)
  opts = opts or {}
  local m = new_model("log")
  m.cwd = opts.cwd
  m.on_link = opts.on_link
  m.max_bytes = opts.max_bytes or LOG_MAX_BYTES
  m._sent = 0 -- bytes sent in this burst
  m._last = 0 -- when output last came (uv.now())
  m._nl = true -- what was sent ends a line
  local max = opts.max_lines
  if max then
    m.max_lines = max
    change(m, { k = "log_max", max = max })
  end
  return m
end

--- Replace the items. When only some items changed (same keys in the same
--- order), only those are sent.
function Model:set(items)
  if self.kind == "text" then
    return self:set_text(items)
  end
  if self.kind == "log" then
    self:clear()
    return self:append(items)
  end
  local new = norm_items(items)
  local old = self._items
  local same_keys = #old == #new and #new > 0
  if same_keys then
    for i = 1, #new do
      if old[i].key ~= new[i].key then
        same_keys = false
        break
      end
    end
  end
  if same_keys then
    for i = 1, #new do
      if not vim.deep_equal(old[i], new[i]) then
        if new[i].children and not vim.deep_equal(old[i].children, new[i].children) then
          change(self, { k = "children", parent = new[i].key, items = new[i].children })
        end
        change(self, { k = "update", item = new[i] })
      end
    end
  else
    change(self, { k = "set", items = new })
  end
  self._items = new
  record(self, ROOT, items or {})
end

--- Remove `delete` items at index `at` (0-based) and insert `items` there.
--- `parent` is a tree node's key, or nil for the top level.
function Model:splice(at, delete, items, parent)
  items = items or {}
  local n = norm_items(items)
  if parent == nil then
    for _ = 1, delete do
      table.remove(self._items, at + 1)
    end
    for i, item in ipairs(n) do
      table.insert(self._items, at + i, item)
    end
  end
  -- The mirror: the parent's new list of children.
  local pk = parent_key(parent)
  local list = {}
  for _, k in ipairs(self._kids[pk] or {}) do
    if self._nodes[k] then
      list[#list + 1] = self._nodes[k].item
    end
  end
  at = math.min(at, #list)
  for _ = 1, math.min(delete, #list - at) do
    table.remove(list, at + 1)
  end
  for i, item in ipairs(items) do
    table.insert(list, at + i, item)
  end
  record(self, pk, list)
  change(self, { k = "splice", at = at, delete = delete, items = n, parent = parent and tostring(parent) })
end

--- Add items at the end (of the top level, or of a node's children).
function Model:append(items, parent)
  if self.kind == "text" then
    return self:append_text(items)
  end
  if self.kind == "log" then
    if items == nil or items == "" then
      return
    end
    return self:_log_append(tostring(items))
  end
  self:splice(#(self._kids[parent_key(parent)] or {}), 0, items, parent)
end

--- Log models: drop all the lines.
function Model:clear()
  self._sent, self._nl, self._carry = 0, true, nil
  self:_unhold()
  change(self, { k = "log_clear" })
end

local function human_bytes(n)
  if n >= 1024 * 1024 then
    return ("%.1f MB"):format(n / (1024 * 1024))
  elseif n >= 1024 then
    return ("%d KB"):format(math.floor(n / 1024))
  end
  return n .. " bytes"
end

-- Text for the window, which needs whole UTF-8 characters: one cut off at
-- the end (output arrives in pieces, cut anywhere) waits for its rest.
local function log_change(m, text)
  if m._carry then
    text, m._carry = m._carry .. text, nil
  end
  local n = #text
  for i = n, math.max(1, n - 2), -1 do
    local b = text:byte(i)
    if b < 0x80 then
      break
    elseif b >= 0xC0 then
      local need = b >= 0xF0 and 4 or b >= 0xE0 and 3 or 2
      if n - i + 1 < need then
        m._carry, text = text:sub(i), text:sub(1, i - 1)
      end
      break
    end
  end
  if text ~= "" then
    change(m, { k = "log", text = text })
  end
end

function Model:_log_send(text)
  self._sent = self._sent + #text
  self._nl = text:sub(-1) == "\n"
  log_change(self, text)
end

function Model:_log_append(text)
  local now = vim.uv.now()
  local h = self._held
  if not h and now - (self._last or 0) >= LOG_QUIET then
    self._sent = 0
  end
  self._last = now
  if h then
    h.parts[#h.parts + 1] = text
    h.bytes = h.bytes + #text
    h.total = h.total + #text
    if h.bytes > 2 * LOG_TAIL then
      local all = table.concat(h.parts)
      h.parts = { all:sub(-LOG_TAIL) }
      h.bytes = #h.parts[1]
    end
    return
  end
  local max = self.max_bytes or LOG_MAX_BYTES
  local room = max - (self._sent or 0)
  if max <= 0 or #text <= room then
    return self:_log_send(text)
  end
  -- Over budget: send up to the last whole line that fits, hold the rest.
  local cut = 0
  local at = text:find("\n", 1, true)
  while at and at <= room do
    cut = at
    at = text:find("\n", at + 1, true)
  end
  if cut > 0 then
    self:_log_send(text:sub(1, cut))
  end
  local rest = text:sub(cut + 1)
  self._held = { parts = { rest }, bytes = #rest, total = #rest, shown = now }
  local timer = vim.uv.new_timer()
  self._held_timer = timer
  timer:start(LOG_PAUSE, LOG_PAUSE, function()
    vim.schedule(function()
      self:_log_tick()
    end)
  end)
end

function Model:_log_tick()
  local h = self._held
  if not h then
    return
  end
  local now = vim.uv.now()
  if h.total > 0 and (now - self._last >= LOG_PAUSE or now - h.shown >= LOG_EVERY) then
    self:flush()
  elseif h.total == 0 and now - self._last >= LOG_QUIET then
    -- Quiet again: a new burst gets the whole budget.
    self:_unhold()
    self._sent = 0
  end
end

function Model:_unhold()
  if self._held_timer then
    self._held_timer:stop()
    self._held_timer:close()
    self._held_timer = nil
  end
  self._held = nil
end

--- Log models: show what the byte budget is holding back now (how much was
--- skipped, and the end of it) rather than at the next pause. gui.run does
--- this when a command ends.
function Model:flush()
  local h = self._held
  if self.kind ~= "log" or not h or h.total == 0 then
    return
  end
  local tail = table.concat(h.parts)
  if #tail > LOG_TAIL then
    tail = tail:sub(-LOG_TAIL)
  end
  if h.total > #tail then
    -- Start the tail at a line.
    local nl = tail:find("\n", 1, true)
    if nl and nl < #tail then
      tail = tail:sub(nl + 1)
    end
  end
  local skipped = h.total - #tail
  local out = {}
  if skipped > 0 then
    -- Not the rest of a character that was skipped.
    local whole = tail:gsub("^[\128-\191]+", "")
    skipped, tail, self._carry = skipped + #tail - #whole, whole, nil
    out[#out + 1] = (self._nl and "" or "\n")
      .. "\27[0m\27[2m\u{2026} "
      .. human_bytes(skipped)
      .. " not shown \u{2026}\27[0m\n"
  end
  out[#out + 1] = tail
  local text = table.concat(out)
  self._sent = self._sent + #text
  self._nl = text:sub(-1) == "\n"
  log_change(self, text)
  h.parts, h.bytes, h.total, h.shown = {}, 0, 0, vim.uv.now()
end

--- Change one item, found by its key. It keeps its children and expansion.
function Model:update(item)
  local n = norm_item(item)
  for i, old in ipairs(self._items) do
    if old.key == n.key then
      self._items[i] = n
    end
  end
  local node = self._nodes[n.key]
  if node then
    node.item = item
  end
  change(self, { k = "update", item = n })
end

function Model:remove(key)
  key = tostring(key)
  for i, old in ipairs(self._items) do
    if old.key == key then
      table.remove(self._items, i)
      break
    end
  end
  local node = self._nodes[key]
  if node then
    local kids = self._kids[node.parent] or {}
    for i, k in ipairs(kids) do
      if k == key then
        table.remove(kids, i)
        break
      end
    end
    forget(self, key)
  end
  change(self, { k = "remove", key = key })
end

--- Set a tree node's children. Children that were there before keep their
--- expansion and what was loaded under them (as do top-level items with
--- :set()), so refreshing a folder doesn't fold up the ones inside it.
function Model:children(parent, items)
  items = items or {}
  record(self, tostring(parent), items)
  change(self, { k = "children", parent = tostring(parent), items = norm_items(items) })
end

--- Drop a node's loaded children, so `load` runs again: now if the node
--- is open, else the next time it's opened. For data that went stale
--- (set() keeps what was loaded under nodes that are still there).
function Model:unload(key)
  key = tostring(key)
  for _, k in ipairs(self._kids[key] or {}) do
    if self._nodes[k] and self._nodes[k].parent == key then
      forget(self, k)
    end
  end
  self._kids[key] = nil
  change(self, { k = "unload", key = key })
end

--- Open or close a node.
function Model:expand(key, expanded)
  key = tostring(key)
  expanded = expanded ~= false
  self._expanded[key] = expanded or nil
  change(self, { k = "expand", key = key, expanded = expanded })
end

--- Whether a node is open (by the user, :expand(), `expanded` or a reveal).
function Model:is_expanded(key)
  return self._expanded[tostring(key)] == true
end

--- The item with this key, as the plugin gave it (including tree children
--- given with :children() or `children`), or nil.
function Model:get(key)
  local node = self._nodes[tostring(key)]
  return node and node.item
end

--- A tree node's parent's key, or nil at the top level (or if unknown).
function Model:parent(key)
  local node = self._nodes[tostring(key)]
  if node and node.parent ~= ROOT then
    return node.parent
  end
end

--- Select an item and scroll to it, expanding its parents. If it isn't in
--- the tree yet (its parents never loaded), give its ancestors, top down,
--- as opts.path: each is expanded and loaded in turn, and the item is
--- revealed when it arrives. For an item the model already has, the path
--- is worked out. on_select isn't called.
function Model:reveal(key, opts)
  key = tostring(key)
  local path = opts and opts.path
  if path then
    local p = {}
    for i, k in ipairs(path) do
      p[i] = tostring(k)
    end
    path = p
  else
    path = {}
    local at = self:parent(key)
    while at do
      table.insert(path, 1, at)
      at = self:parent(at)
    end
  end
  change(self, { k = "reveal", key = key, path = path })
end

--- Mark an item as the current one, or none with nil: the symbol under
--- the cursor in an outline, the paused frame in a debugger. It's drawn
--- with an accent edge, apart from the selection, which it never moves
--- (and on_select isn't called). A tree opens the item's parents.
--- opts.scroll scrolls it into view. Calling it again with the same key
--- does nothing unless opts.scroll is set, so a node the user closed stays
--- closed while the cursor stays in it.
function Model:set_current(key, opts)
  local scroll = (opts and opts.scroll) and true or nil
  if key ~= nil then
    key = tostring(key)
  end
  if key == self._current and not scroll then
    return
  end
  self._current = key
  change(self, { k = "current", key = key, scroll = scroll })
end

--- The key set with :set_current(), or nil.
function Model:current()
  return self._current
end

--- The key of the selected item (by the user or a reveal), or nil: for
--- widget keys and commands that act on it. Always a string.
function Model:selected()
  local key = self._selected
  if key and self._nodes[key] then
    return key
  end
end

--- Text models: replace the text (also :set(text)).
function Model:set_text(text)
  self.text = text
  change(self, { k = "set_text", text = text })
end

--- Text models: add to the end of the text (also :append(text)).
function Model:append_text(text)
  self.text = (self.text or "") .. text
  change(self, { k = "append", text = text })
end

function Model:drop()
  models[self.id] = nil
  M._send({ op = "model", id = self.id, drop = true })
end

---------------------------------------------------------------------------
-- Called by the GUI
---------------------------------------------------------------------------

-- Where an error comes from: the title of the panel that owns the handler
-- (a widget, its menu, or a model it shows), or the app itself (#334).
local function source_of(owner)
  if type(owner) ~= "table" then
    return "neovim-gpui"
  end
  if owner._widget then
    owner = owner._widget
  end
  if widgets[owner.id] == owner and type(owner.title) == "string" and owner.title ~= "" then
    return owner.title
  end
  return "neovim-gpui"
end

report = function(err, owner)
  say(source_of(owner), tostring(err), vim.log.levels.ERROR)
end

-- Before a widget acts on a click or key: if the cursor is in another
-- widget's Neovim window (a terminal, say), move it back to the editor, so
-- opening a file from the file tree opens it there.
local function leave_views(owner)
  local cur = vim.api.nvim_get_current_win()
  for w, list in pairs(views) do
    for _, v in pairs(list) do
      if v.win == cur and w ~= owner and w._menu_owner ~= owner then
        -- win_getid gives 0 for no previous window, which the API would
        -- take as the current one.
        local target = vim.fn.win_getid(vim.fn.winnr("#"))
        if target == 0 or not is_normal_win(target) then
          target = nil
          for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
            if is_normal_win(win) then
              target = win
              break
            end
          end
        end
        if target then
          vim.api.nvim_set_current_win(target)
        end
        return
      end
    end
  end
end

--- A handler fired: a click, a submit. `args` depends on the element.
function M._event(id, args)
  local fn, owner = find_handler(id)
  if fn then
    leave_views(owner)
    xpcall(fn, function(e)
      report(debug.traceback(e, 2), owner)
    end, args)
  end
end

--- The GUI has a widget's tree number `gen`: older handlers can go.
function M._applied(widget_id, gen)
  local w = widgets[widget_id]
  if w and type(gen) == "number" then
    applied(w, gen)
  end
end

--- A key the widget declared was pressed while it had focus.
function M._key(widget_id, lhs)
  local w = widgets[widget_id]
  local fn = w and w._key_fns[lhs]
  if fn then
    leave_views(w)
    xpcall(fn, function(e)
      report(debug.traceback(e, 2), w)
    end, w)
  end
end

-- The mapping mode for each of nvim_get_mode()'s modes, by first letter.
local map_modes = {
  n = "n", v = "x", V = "x", ["\22"] = "x", s = "s", S = "s", ["\19"] = "s",
  i = "i", R = "i", c = "c", t = "t",
}

--- A shortcut pressed while the keyboard was outside Neovim (a dock, a text
--- field, a palette). It runs only if a mapping for it exists in the current
--- mode, so an unmapped `<D-x>` isn't typed into the buffer. Returns whether
--- it ran.
function M._shortcut(lhs)
  local mode = vim.api.nvim_get_mode().mode
  local map_mode = mode:sub(1, 2) == "no" and "o" or map_modes[mode:sub(1, 1)]
  if not map_mode or vim.tbl_isempty(vim.fn.maparg(lhs, map_mode, false, true)) then
    return false
  end
  vim.api.nvim_input(lhs)
  return true
end

--- The user (or a reveal) selected an item.
function M._selected(model_id, key)
  local m = models[model_id]
  if m then
    m._selected = key
  end
end

--- A tree node was expanded and its children are needed.
function M._load(model_id, key)
  local m = models[model_id]
  if not m then
    return
  end
  if not m.load then
    m:children(key, {})
    return
  end
  local answered = false
  local ok, err = pcall(m.load, key, function(items)
    if answered then
      return
    end
    answered = true
    m:children(key, items or {})
  end)
  if not ok then
    report(err, m._widget)
    if not answered then
      m:children(key, {})
    end
  end
end

--- The user (or a reveal) opened or closed a tree node.
function M._expanded(model_id, key, expanded, via)
  local m = models[model_id]
  if not m then
    return
  end
  key = tostring(key)
  m._expanded[key] = expanded and true or nil
  if m.on_expand then
    xpcall(m.on_expand, function(e)
      report(debug.traceback(e, 2), m._widget)
    end, { key = key, expanded = expanded, via = via or "user", item = m:get(key) })
  end
end

-- A path from a log, as an existing file: absolute, or under cwd.
local function resolve(path, cwd)
  path = vim.fn.expand(path)
  local is_abs = path:sub(1, 1) == "/" or path:match("^%a:[/\\]")
  local full = is_abs and path or vim.fs.joinpath(cwd or vim.fn.getcwd(), path)
  local stat = vim.uv.fs_stat(full)
  if stat and stat.type == "file" then
    return vim.fs.normalize(full)
  end
end

--- A source location in a log was clicked.
function M._link(model_id, link)
  local m = models[model_id]
  if not m then
    return
  end
  local cwd = m.cwd
  if type(cwd) == "function" then
    cwd = cwd()
  end
  link.abs = resolve(link.path, cwd)
  if m.on_link then
    xpcall(m.on_link, function(e)
      report(debug.traceback(e, 2), m._widget)
    end, link)
  elseif link.abs then
    M.open_location(link.abs, link.line, link.col)
  else
    say("neovim-gpui", "No file " .. link.path, vim.log.levels.WARN)
  end
end

--- A short warning from the app (a dock's "No match: foo"), from the panel
--- whose title is `source`, or the app itself when it's nil:
--- "Problems: No match: foo".
function M._message(source, text)
  if type(source) ~= "string" or source == "" then
    source = "neovim-gpui"
  end
  say(source, text, vim.log.levels.WARN)
end

--- A notification closed (its button, its close button, or it timed out).
function M._unnotify(id)
  local owner = notices[id]
  if owner then
    release(owner)
    owner_handlers[owner] = nil
    notices[id] = nil
    notice_ops[id] = nil
  end
end

-- `:` in a panel's Normal mode (M._cmdline): the panel, the window the
-- cursor was in and focus_moves then, until the command line closes.
local cmdline_from

--- `:` in a widget's Normal mode: open the command line, the keyboard in
--- the editor's. Once its command has run (or it was cancelled), the
--- window hears `cmdline_done`, and gives the keyboard back to the widget
--- unless the command moved it: an op that moves the keyboard, or another
--- window for the cursor. Ops go in order, so the command's own come first.
--- From Insert or Terminal mode in the editor, CTRL-\ CTRL-O runs the
--- command line and comes back to that mode.
function M._cmdline(id)
  local m = vim.api.nvim_get_mode()
  if m.blocking then
    return
  end
  local mode = m.mode
  local keys
  if mode:find("^no") or not mode:find("^[niRt]") then
    -- Operator-pending, Visual, Select: CTRL-\ CTRL-N ends it first.
    keys = "\28\14:"
  elseif mode:find("^n") then
    keys = ":"
  else
    keys = "\28\15:"
  end
  cmdline_from = {
    id = id,
    win = vim.api.nvim_get_current_win(),
    tab = vim.api.nvim_get_current_tabpage(),
    moves = focus_moves,
  }
  vim.api.nvim_feedkeys(keys, "n", false)
end

local cmdline_group = vim.api.nvim_create_augroup("neovim_gpui.cmdline", { clear = true })
vim.api.nvim_create_autocmd("CmdlineLeave", {
  group = cmdline_group,
  callback = function()
    local from = cmdline_from
    -- A command line in that one (`input()`, CTRL-R =) isn't it.
    if not from or vim.v.event.cmdlevel ~= 1 then
      return
    end
    cmdline_from = nil
    -- The command runs after CmdlineLeave: look once it has, and once
    -- nothing it started is still asking (`input()`, `:s///c`): when
    -- Neovim next waits for a key outside a command line or a prompt.
    vim.api.nvim_create_autocmd("SafeState", {
      group = cmdline_group,
      callback = function()
        -- A command line, or a prompt ("r?", "rm"): still asking.
        local m = vim.api.nvim_get_mode()
        if m.blocking or m.mode:find("^[cr]") then
          return
        end
        -- A command that moves the keyboard later (from vim.schedule, or
        -- an answer from a server) isn't counted here, but its op comes
        -- after this one, so its move still wins.
        -- Another tab page (`:tabnext`, `:tabnew`) has its own window for
        -- the cursor: that isn't a move, the panel's dock stays (#312).
        local other_win = vim.api.nvim_get_current_win() ~= from.win
          and vim.api.nvim_get_current_tabpage() == from.tab
        local moved = focus_moves ~= from.moves or other_win
        M._send({ op = "cmdline_done", id = from.id, moved = moved })
        return true
      end,
    })
  end,
})

--- The keyboard came into a widget or left it.
function M._focused(widget_id, focused)
  local w = widgets[widget_id]
  if not w or w.focused == focused then
    return
  end
  w.focused = focused
  if focused then
    -- Mappings made since the last look (a plugin loaded late) run from
    -- the panel too.
    M._shortcuts_changed()
  end
  local fn = focused and w.on_focus or w.on_blur
  if fn then
    xpcall(fn, function(e)
      report(debug.traceback(e, 2), w)
    end, w)
  end
end

--- A widget's tab was shown or hidden.
function M._visible(widget_id, visible)
  local w = widgets[widget_id]
  if not w or w.visible == visible then
    return
  end
  if not visible and w.focused then
    -- Its dock closed with the keyboard in it.
    M._focused(widget_id, false)
  end
  w.visible = visible
  if not visible then
    close_views(w)
  end
  local fn = visible and w.on_show or w.on_hide
  if fn then
    xpcall(fn, function(e)
      report(debug.traceback(e, 2), w)
    end, w)
  end
  -- Open its Neovim windows (unless on_show just did, rendering).
  if visible and w._tree and next(w._wanted or {}) then
    local missing = false
    for key in pairs(w._wanted) do
      if not w:view_win(key) then
        missing = true
      end
    end
    if missing then
      w:set(w._tree)
    end
  end
end

-- A gui.buffer window closed by something other than the widget: :q in it,
-- :only, its buffer wiped.
local function view_closed(win)
  if closing[win] then
    return
  end
  for w, list in pairs(views) do
    for _, v in pairs(list) do
      if v.win == win then
        v.win = nil
        local info = { current = vim.api.nvim_get_current_win() == win }
        vim.schedule(function()
          if widgets[w.id] ~= w then
            return
          end
          if v.el.on_close then
            xpcall(v.el.on_close, function(e)
              report(debug.traceback(e, 2), w)
            end, info)
          elseif w.visible and w._tree then
            w:set(w._tree)
          end
        end)
        return
      end
    end
  end
end

M._use_group = use_group

--- For neovim_gpui.testing: a model by id, and a tree model's visible rows
--- as Lua has them ({ key, depth, item }).
function M._model(id)
  return models[id]
end

function Model:_rows()
  local rows = {}
  local function walk(parent, depth)
    for _, key in ipairs(self._kids[parent] or {}) do
      local node = self._nodes[key]
      if node then
        rows[#rows + 1] = { key = key, depth = depth, item = node.item }
        if self._expanded[key] then
          walk(key, depth + 1)
        end
      end
    end
  end
  walk(ROOT, 0)
  return rows
end

--- For neovim_gpui.testing: whether a node's children were given or loaded.
function Model:_loaded(key)
  return self._kids[tostring(key)] ~= nil
end

--- Buffer tabs: see neovim_gpui/tabs.lua. (Loaded on first use.)
M.tabs = setmetatable({}, {
  __index = function(_, k)
    return require("neovim_gpui.tabs")[k]
  end,
})

--- From the GUI: a tab was clicked, closed or dragged.
function M._tab(...)
  require("neovim_gpui.tabs")._action(...)
end

--- From the GUI: take over a tab dragged from another window.
function M._import(...)
  require("neovim_gpui.tabs")._import(...)
end

--- Open another window of the app (its own Neovim), in this folder.
function M.new_window()
  M._send({ op = "new_window", cwd = vim.fn.getcwd() })
end

--- Open another window of the app in folder `dir`, or in one picked with the
--- system's folder picker when `dir` is nil.
function M.open_folder(dir)
  if dir == nil then
    M._send({ op = "open_folder" })
    return
  end
  local path = vim.fs.normalize(vim.fn.fnamemodify(vim.fn.expand(dir), ":p"))
  if vim.fn.isdirectory(path) == 0 then
    say("neovim-gpui", "Not a folder: " .. dir, vim.log.levels.ERROR)
    return
  end
  M._send({ op = "new_window", cwd = path, reuse = true })
end

local recent_folders = {}

--- From the GUI: the folders the app was used in, most recent first.
function M._recent_folders(list)
  recent_folders = type(list) == "table" and list or {}
end

--- The folders the app was used in, most recent first (absolute paths that
--- still exist). Every window of the app shares the list.
function M.recent_folders()
  return vim.deepcopy(recent_folders)
end

--- Take `dir` off the recent folders, in every window of the app. It
--- comes back once it's used again.
function M.forget_recent_folder(dir)
  vim.validate("dir", dir, "string")
  local path = vim.fs.normalize(vim.fn.fnamemodify(vim.fn.expand(dir), ":p"))
  if #path > 1 then
    path = path:gsub("/$", "")
  end
  recent_folders = vim.tbl_filter(function(d)
    return vim.fs.normalize(d) ~= path
  end, recent_folders)
  M._send({ op = "forget_recent_folder", path = path })
end

--- Labels for a list of folders: each one's name, and where two share a
--- name, as much of their parent folders as tells them apart
--- ("app — work", "app — personal").
function M._folder_labels(dirs)
  local parents, names = {}, {}
  for i, dir in ipairs(dirs) do
    local path = vim.fn.fnamemodify(dir, ":~")
    names[i] = vim.fn.fnamemodify(dir, ":t")
    -- The parent folders, nearest first ("~" for the home folder).
    local parent = vim.fn.fnamemodify(path, ":h")
    local segments = {}
    for seg in parent:gmatch("[^/]+") do
      table.insert(segments, 1, seg)
    end
    if parent:sub(1, 1) == "/" then
      segments[#segments + 1] = ""
    end
    parents[i] = segments
  end
  -- The last `n` parent folders of `i`, as a path.
  local function tail(i, n)
    local segs = {}
    for k = math.min(n, #parents[i]), 1, -1 do
      segs[#segs + 1] = parents[i][k]
    end
    local text = table.concat(segs, "/")
    return text == "" and "/" or text
  end
  local labels = {}
  for i in ipairs(dirs) do
    local same = {}
    for j in ipairs(dirs) do
      if j ~= i and names[j] == names[i] then
        same[#same + 1] = j
      end
    end
    labels[i] = names[i]
    if #same > 0 then
      local n = 1
      while n < #parents[i] do
        local unique = true
        for _, j in ipairs(same) do
          if tail(j, n) == tail(i, n) then
            unique = false
            break
          end
        end
        if unique then
          break
        end
        n = n + 1
      end
      labels[i] = names[i] .. " \u{2014} " .. tail(i, n)
    end
  end
  return labels
end

--- Move this window to folder `dir`: its Neovim quits and a new one starts
--- there, keeping the window and its docks. If another window of the app is
--- in `dir` already, that one comes to the front instead. Unsaved changes
--- are asked about first.
function M.switch_folder(dir)
  vim.validate("dir", dir, "string")
  local path = vim.fs.normalize(vim.fn.fnamemodify(vim.fn.expand(dir), ":p"))
  if #path > 1 then
    path = path:gsub("/$", "")
  end
  if vim.fn.isdirectory(path) == 0 then
    say("neovim-gpui", "Not a folder: " .. dir, vim.log.levels.ERROR)
    return
  end
  M._send({ op = "switch_folder", cwd = path })
end

--- The buffers with unsaved changes.
local function modified_buffers()
  return vim.tbl_filter(function(b)
    return vim.api.nvim_buf_is_loaded(b)
      and vim.bo[b].modified
      and (vim.bo[b].buftype == "" or vim.bo[b].buftype == "acwrite")
  end, vim.api.nvim_list_bufs())
end

--- From the GUI: no window is in `dir`, so this one moves there. With
--- unsaved changes, ask first whether to save them, drop them, or open
--- `dir` in a new window instead.
function M._switch_folder(dir)
  local function go()
    M._send({ op = "switch_folder", cwd = dir, confirmed = true })
  end
  local modified = modified_buffers()
  if #modified == 0 then
    return go()
  end
  local choices = {
    { "save", "Save all and switch", "save" },
    { "discard", "Discard and switch", "trash-2" },
    { "window", "Open in new window", "external-link" },
    { "cancel", "Cancel", "x" },
  }
  local what = #modified == 1 and vim.fn.fnamemodify(vim.api.nvim_buf_get_name(modified[1]), ":t")
  if what == "" then
    what = "1 buffer"
  end
  vim.ui.select(choices, {
    prompt = (what or (#modified .. " buffers")) .. " not saved",
    kind = "neovim_gpui.switch_folder",
    format_item = function(c)
      return c[2]
    end,
    format_icon = function(c)
      return c[3]
    end,
  }, function(choice)
    choice = choice and choice[1]
    if choice == "save" then
      local ok, err = pcall(vim.cmd.wall)
      if not ok or #modified_buffers() > 0 then
        say("neovim-gpui", "Not switching: " .. (ok and "some buffers couldn't be saved" or tostring(err)),
          vim.log.levels.ERROR)
        return
      end
      go()
    elseif choice == "discard" then
      go()
    elseif choice == "window" then
      M.open_folder(dir)
    end
  end)
end

--- Pick a recent folder to move this window to (Ctrl+Enter, Cmd+Enter on
--- macOS: to open in a new window), or "Open Folder…" for the system's
--- folder picker. A row's × (or Shift+Delete) takes it off the list.
function M.open_recent()
  local cwd = vim.fs.normalize(vim.fn.getcwd())
  local dirs = {}
  for _, dir in ipairs(recent_folders) do
    if vim.fs.normalize(dir) ~= cwd then
      dirs[#dirs + 1] = dir
    end
  end
  if #dirs == 0 then
    return M.open_folder()
  end
  local labels = {}
  for i, label in ipairs(M._folder_labels(dirs)) do
    labels[dirs[i]] = label
  end
  local other = {} -- the "Open Folder…" row
  local items = { other }
  vim.list_extend(items, dirs)
  local key = vim.fn.has("mac") == 1 and "\u{2318}O" or "Ctrl+Shift+O"
  local function pick(dir, new_window)
    if dir == other then
      M.open_folder()
    elseif dir and new_window then
      M.open_folder(dir)
    elseif dir then
      M.switch_folder(dir)
    end
  end
  vim.ui.select(items, {
    prompt = "Recent",
    kind = "neovim_gpui.recent_folders",
    format_item = function(dir)
      return dir == other and "Open Folder\u{2026}" or labels[dir]
    end,
    format_detail = function(dir)
      return dir == other and key or vim.fn.fnamemodify(dir, ":~")
    end,
    format_icon = function(dir)
      return dir == other and "folder-open" or "folder"
    end,
    pinned = function(dir)
      return dir == other
    end,
    on_remove = function(dir)
      M.forget_recent_folder(dir)
    end,
    alt = {
      label = "new window",
      on_choice = function(dir)
        pick(dir, true)
      end,
    },
  }, function(dir)
    pick(dir, false)
  end)
end

--- From the GUI: the system's folder picker couldn't be shown (Linux without
--- a file chooser portal). Ask for the path instead.
--- `err` is in the app's log; it's too technical to show (a D-Bus error).
function M._open_folder_failed(_err)
  say("neovim-gpui", "The system's folder picker isn't available. Type the folder instead.", vim.log.levels.WARN)
  vim.ui.input({
    prompt = "Open folder: ",
    default = vim.fn.fnamemodify(vim.fn.getcwd(), ":~") .. "/",
    completion = "dir",
  }, function(dir)
    if dir and dir ~= "" then
      M.open_folder(dir)
    end
  end)
end

---------------------------------------------------------------------------
-- vim.ui.select() and vim.ui.input() as a quick pick in the window
---------------------------------------------------------------------------

local pickers = {}
-- Pickers' on_remove, by id.
local removers = {}
local next_picker = 1
local builtin_select, builtin_input

local function picker_enabled()
  local cfg = vim.g.neovim_gpui
  return not (type(cfg) == "table" and cfg.picker == false)
end

local function select(items, opts, on_choice)
  if not picker_enabled() then
    return builtin_select(items, opts, on_choice)
  end
  opts = opts or {}
  local format = opts.format_item or tostring
  local labels, details, icons, pinned, removable = {}, {}, {}, {}, {}
  for i, item in ipairs(items) do
    labels[i] = tostring(format(item)):gsub("\n", " ")
    -- Our own additions to vim.ui.select's options: muted text after each
    -- item, an icon before it, items that show whatever is typed, and a
    -- remove button on the others.
    details[i] = opts.format_detail and tostring(opts.format_detail(item) or ""):gsub("\n", " ") or ""
    icons[i] = opts.format_icon and tostring(opts.format_icon(item) or "") or ""
    pinned[i] = opts.pinned and opts.pinned(item) and true or false
    removable[i] = opts.on_remove ~= nil and not pinned[i]
  end
  local alt = type(opts.alt) == "table" and type(opts.alt.on_choice) == "function" and opts.alt or nil
  local id = next_picker
  next_picker = next_picker + 1
  pickers[id] = function(answer, how)
    if type(answer) == "number" and items[answer] ~= nil then
      if how == true and alt then
        alt.on_choice(items[answer], answer)
      else
        on_choice(items[answer], answer)
      end
    else
      on_choice(nil, nil)
    end
  end
  if opts.on_remove then
    removers[id] = function(i)
      if items[i] ~= nil then
        opts.on_remove(items[i], i)
      end
    end
  end
  M._send({
    op = "picker",
    id = id,
    prompt = opts.prompt,
    items = labels,
    details = opts.format_detail and details or nil,
    icons = opts.format_icon and icons or nil,
    pinned = opts.pinned and pinned or nil,
    removable = opts.on_remove and removable or nil,
    alt = alt and tostring(alt.label or "other action") or nil,
  })
end

local function input(opts, on_confirm)
  if not picker_enabled() then
    return builtin_input(opts, on_confirm)
  end
  opts = opts or {}
  if opts.completion then
    -- The quick pick can't complete (#306): Neovim's own prompt can, with
    -- Tab. Give the editor the keyboard first, or keys typed with a panel
    -- focused go to the panel while input() waits. The prompt blocks until
    -- answered, so never reach this from an RPC request: the requester
    -- would wait too. The app's only entry point, _open_folder_failed,
    -- comes through notify_lua, so the app never waits on it.
    M.focus_editor()
    return builtin_input(opts, on_confirm)
  end
  local id = next_picker
  next_picker = next_picker + 1
  pickers[id] = function(answer)
    if type(answer) == "string" then
      on_confirm(answer)
    else
      on_confirm(nil)
    end
  end
  M._send({ op = "picker", id = id, prompt = opts.prompt, input = true, default = opts.default })
end

--- From the GUI: the answer to a quick pick (an item's index, the text
--- typed, or nil), and whether it was its other action (Ctrl+Enter).
function M._picked(id, answer, alt)
  local done = pickers[id]
  pickers[id], removers[id] = nil, nil
  if done then
    if answer == vim.NIL then
      answer = nil
    end
    done(answer, alt == true)
  end
end

--- From the GUI: an item was removed from an open quick pick.
function M._picker_removed(id, index)
  local remove = removers[id]
  if remove then
    remove(index)
  end
end

-- A model's content, sent again as the window would have it.
local function resend_model(m)
  if m.kind == "text" then
    if m.text then
      change(m, { k = "set_text", text = m.text })
    end
    return
  elseif m.kind == "log" then
    -- What a log showed isn't kept: it starts from what comes next.
    if m.max_lines then
      change(m, { k = "log_max", max = m.max_lines })
    end
    return
  end
  local function items(parent)
    local out = {}
    for _, k in ipairs(m._kids[parent] or {}) do
      local node = m._nodes[k]
      if node and node.parent == parent then
        out[#out + 1] = node.item
      end
    end
    return out
  end
  change(m, { k = "set", items = norm_items(items(ROOT)) })
  -- What was loaded under nodes since, parents first, and the nodes the
  -- user opened or closed since they came.
  local parents = { ROOT }
  local i = 1
  while parents[i] do
    for _, item in ipairs(items(parents[i])) do
      local key = tostring(item.key)
      if m._kids[key] then
        if not item.children then
          change(m, { k = "children", parent = key, items = norm_items(items(key)) })
        end
        parents[#parents + 1] = key
      end
      local open = m._expanded[key] == true
      if open ~= (item.expanded == true) then
        change(m, { k = "expand", key = key, expanded = open })
      end
    end
    i = i + 1
  end
  if m._current then
    change(m, { k = "current", key = m._current })
  end
  -- The selected row (#297): the window chose it and told us, so the new
  -- one has to be told. A reveal selects it, unless a node the user closed
  -- hides it: that stays closed.
  local selected = m:selected()
  if selected then
    local path, hidden = {}, false
    local at = m:parent(selected)
    while at do
      hidden = hidden or not m._expanded[at]
      table.insert(path, 1, at)
      at = m:parent(at)
    end
    if not hidden then
      change(m, { k = "reveal", key = selected, path = path })
    end
  end
end

-- A new window (`:connect` to a server another window drew, #294) knows
-- nothing of what the last one was sent: send it all again. Each piece is
-- sent only when it changes, so nothing else would.
local function resend()
  for name in pairs(sent_groups) do
    pending_groups[name] = true
  end
  sent_groups = {}
  pending_terminal = true
  local ids = vim.tbl_keys(models)
  table.sort(ids)
  for _, id in ipairs(ids) do
    resend_model(models[id])
  end
  ids = vim.tbl_keys(widgets)
  table.sort(ids)
  for _, id in ipairs(ids) do
    local w = widgets[id]
    -- The new window hasn't shown it, and the keyboard is in its editor
    -- (#313). Hidden the way a closed dock hides it, so that on_blur and
    -- on_hide follow the on_focus and on_show the last window ran (Search
    -- and Problems clear their jump flag in on_blur), its gui.buffer
    -- windows close, and the new window's show and focus count as changes.
    if w.visible then
      M._visible(id, false)
    elseif w.focused then
      M._focused(id, false)
    end
    register(w)
    if w._tree then
      w:set(w._tree)
    end
  end
  ids = vim.tbl_keys(status_items)
  table.sort(ids)
  for _, id in ipairs(ids) do
    local item = status_items[id]
    item:set(item.content or {})
  end
  if current.op then
    M._send(current.op)
  end
  -- Notifications still open (#314): one with buttons is sent again, as
  -- they can still be answered. One without is closed: it would have gone
  -- after a few seconds, and those a server left detached for hours piles
  -- up shouldn't all come at once.
  ids = vim.tbl_keys(notice_ops)
  table.sort(ids)
  for _, id in ipairs(ids) do
    if #notice_ops[id].actions > 0 then
      M._send(notice_ops[id])
    else
      M._unnotify(id)
    end
  end
  require("neovim_gpui.tabs").refresh()
end

--- Connect to the GUI. Called by neovim-gpui each time it attaches (again
--- for each window that `:connect`s to a server), or by
--- neovim_gpui.testing with opts.transport, a function that gets each batch
--- of ops instead of the GUI.
function M._setup(channel, method, opts)
  if not builtin_select then
    builtin_select, builtin_input = vim.ui.select, vim.ui.input
  end
  vim.ui.select, vim.ui.input = select, input
  chan, ui_method = channel, method
  transport = opts and opts.transport
  detached = false
  -- A new window has none of the shortcuts the last one was sent.
  last_shortcuts = nil
  M._shortcuts_changed()
  if next(widgets) or next(status_items) or next(models) or next(notices) or current.op then
    resend()
  end
  vim.api.nvim_create_autocmd("WinClosed", {
    group = vim.api.nvim_create_augroup("neovim_gpui_views", { clear = true }),
    callback = function(args)
      view_closed(tonumber(args.match))
    end,
  })
  vim.api.nvim_create_autocmd("ColorScheme", {
    group = vim.api.nvim_create_augroup("neovim_gpui_theme", { clear = true }),
    callback = function()
      -- Send every group again with its new colours.
      for name in pairs(sent_groups) do
        pending_groups[name] = true
      end
      sent_groups = {}
      pending_terminal = true
      if not flush_scheduled then
        flush_scheduled = true
        vim.schedule(flush)
      end
    end,
  })
  require("neovim_gpui.tabs")._setup()
  require("neovim_gpui.progress")._setup()
  require("neovim_gpui.process")._setup()
  project_item()
end

-- The window on `chan` has gone (#332): stop sending to it, and give
-- Neovim's own vim.ui.select and vim.ui.input back (unless something has
-- replaced ours since). The next window's M._setup sets it all up again.
function M._detach()
  chan, transport, detached = nil, nil, true
  queue, merged = {}, {}
  if vim.ui.select == select then
    vim.ui.select = builtin_select
  end
  if vim.ui.input == input then
    vim.ui.input = builtin_input
  end
end

return M
