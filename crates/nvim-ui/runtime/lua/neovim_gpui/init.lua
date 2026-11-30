-- neovim-gpui's Lua API: widgets in the docks around the editor, status bar
-- items, and the plumbing that sends them to the GUI.
--
-- Only exists when running inside neovim-gpui, so plugins should load it with
--   local ok, gui = pcall(require, "neovim_gpui")
--
-- Everything sent to the GUI is queued and flushed once per event loop turn,
-- so a plugin can update freely without flooding the channel.

local M = {}

local chan, ui_method
local queue = {}
local flush_scheduled = false

-- Handlers: functions in element trees and status items are replaced by ids
-- the GUI sends back when something is clicked. Each owner (a widget or a
-- status item) has its own set, dropped when it sets new content.
local handlers = {}
local owner_handlers = {}
local next_handler = 1

-- Highlight groups the GUI has been told about, so each is sent once (and
-- again after a colorscheme change).
local sent_groups = {}
local pending_groups = {}

local widgets = {}
local status_items = {}
local report -- (defined with the functions the GUI calls)

local function flush()
  flush_scheduled = false
  if not chan then
    return
  end
  if next(pending_groups) then
    local groups = {}
    for name in pairs(pending_groups) do
      local hl = vim.api.nvim_get_hl(0, { name = name, link = false })
      groups[name] = {
        fg = hl.fg,
        bg = hl.bg,
        sp = hl.sp,
        bold = hl.bold or nil,
        italic = hl.italic or nil,
        underline = (hl.underline or hl.undercurl) or nil,
        strikethrough = hl.strikethrough or nil,
        reverse = hl.reverse or nil,
      }
      sent_groups[name] = true
    end
    pending_groups = {}
    -- Ahead of the ops that use them.
    table.insert(queue, 1, { op = "theme", groups = groups })
  end
  if #queue == 0 then
    return
  end
  local ops = queue
  queue = {}
  vim.rpcnotify(chan, ui_method, ops)
end

--- Queue an operation for the GUI. Internal, but plugins extending the GUI
--- protocol may use it.
function M._send(op)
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
  if type(name) == "string" and name ~= "" and not sent_groups[name] then
    pending_groups[name] = true
  end
end

local handler_owner = {}

local function release(owner)
  for _, id in ipairs(owner_handlers[owner] or {}) do
    handlers[id] = nil
    handler_owner[id] = nil
  end
  owner_handlers[owner] = {}
end

local function handler(owner, fn)
  local id = next_handler
  next_handler = next_handler + 1
  handlers[id] = fn
  handler_owner[id] = owner
  table.insert(owner_handlers[owner], id)
  return { ["$fn"] = id }
end

-- Text: a string, or a list of { text, hl_group } chunks.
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
    local group = chunk[2] or hl
    use_group(group)
    out[#out + 1] = { tostring(chunk[1] or ""), group }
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
    local ok, win = pcall(vim.api.nvim_open_win, buf, false, {
      external = true,
      width = 80,
      height = 12,
      style = "minimal",
    })
    if not ok then
      report("can't show a buffer in " .. w.id .. ": " .. tostring(win))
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

-- Turn an element tree into what the GUI reads: functions become handler
-- ids, text becomes chunks, highlight groups are noted for the theme.
local function serialize(owner, el)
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
  local out = {}
  local children = {}
  local n = 0 -- highest child index: children may be nil or false (skipped)
  for k, v in pairs(el) do
    if type(k) == "number" then
      children[k] = v
      n = math.max(n, k)
    elseif type(v) == "function" then
      out[k] = handler(owner, v)
    elseif text_props[k] then
      out[k] = spans(v, el.hl)
    elseif k == "hl" or k:match("_hl$") then
      use_group(v)
      out[k] = v
    elseif k == "actions" or k == "items" or k == "menu" then
      local list = {}
      for i = 1, table.maxn(v) do
        list[#list + 1] = v[i] and serialize(owner, v[i]) or nil
      end
      out[k] = list
    elseif k == "model" and type(v) == "table" then
      out[k] = v.id
    else
      out[k] = v
    end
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
--- A row of children. Props: gap, pad, align, justify ("start"|"center"|
--- "end"|"between"), grow.
M.row = element("row")
--- A collapsible section with a header, like the views in VS Code's side bar.
--- Props: title, collapsed, actions (a list of buttons in the header),
--- on_toggle(collapsed), grow, id (remembers collapsing when the title
--- changes; defaults to the title).
M.section = element("section")
--- A clickable label or icon. Props: label, icon, on_click, tooltip, disabled,
--- hl.
M.button = element("button")
--- Fills the space left in a row or column.
M.spacer = element("spacer")
--- A thin line between things.
M.divider = element("divider")
--- A small highlighted label, e.g. a count. Props: text, hl.
M.badge = element("badge")
--- A pulsing dot, for work in progress.
M.spinner = element("spinner")
--- A list showing a list_model, drawing only the rows in view. Props:
--- model, on_open(item) (click or Enter), on_select(item), on_near_end()
--- (scrolled near the bottom: load more), menu (right-click items:
--- { { label = "Stage", on_click = function(item) end } }), empty (text when
--- there are no items), grow (default true: fill the space left).
--- Handlers get { key = item_key }; on_open also gets via = "mouse" or
--- "key", since opening from the keyboard usually moves focus too.
M.list = element("list")
--- A tree showing a tree_model. Same props as gui.list; clicking a node
--- with children expands it, double-clicking opens it.
M.tree = element("tree")
--- Rendered Markdown from a text_model. Props: model, grow.
M.markdown = element("markdown")
--- A text field. Props: key (keeps its text across re-renders), value (a
--- new value replaces what's typed), placeholder, multiline (wraps; Enter
--- submits, Shift+Enter adds a line), on_change(text), on_submit(text) (the
--- field clears), autofocus (takes the keyboard when the dock gets focus;
--- Escape gives it back to the editor), grow.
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
function M.icon(glyph, hl)
  return { t = "icon", glyph = glyph, hl = hl }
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
    location = w.location,
    order = w.order,
    keys = w._keys,
  })
end

--- Add a widget (a panel) to one of the docks around the editor.
---
--- spec:
---   id        stable id; the saved layout and g:neovim_gpui.layout use it
---   title     tab title
---   icon      a glyph for the tab
---   location  default dock: "left" | "right" | "bottom" (default "left")
---   order     position among the dock's widgets (default 100)
---   keys      { [lhs] = function() end } for when the widget has focus,
---             in Neovim key notation ("<CR>", "j", "<C-r>")
---   on_show   called when the widget's tab becomes visible
---   on_hide   called when it's hidden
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
    location = spec.location or "left",
    order = spec.order or 100,
    on_show = spec.on_show,
    on_hide = spec.on_hide,
    render_fn = spec.render,
    visible = false,
    _key_fns = {},
    _keys = {},
  }, Widget)
  for lhs, fn in pairs(spec.keys or {}) do
    w._key_fns[lhs] = fn
    w._keys[#w._keys + 1] = lhs
  end
  widgets[w.id] = w
  owner_handlers[w] = {}
  register(w)
  if w.render_fn then
    w:render()
  end
  return w
end

--- Replace the widget's content with an element tree.
function Widget:set(tree)
  release(self)
  self._tree = tree
  self._wanted = {}
  local out = serialize(self, tree)
  close_views(self, self._wanted)
  M._send({ op = "tree", id = self.id, tree = out })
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
  register(self)
end

--- Show the widget's dock and select its tab.
function Widget:show()
  M._send({ op = "show", id = self.id })
end

--- Show the widget and give it keyboard focus.
function Widget:focus()
  -- A widget showing a Neovim window: the keyboard goes there.
  local key = next(self._wanted or {})
  if key then
    return self:focus_view(key)
  end
  M._send({ op = "focus", id = self.id })
end

function Widget:remove()
  close_views(self)
  views[self] = nil
  release(self)
  owner_handlers[self] = nil
  if widgets[self.id] == self then
    widgets[self.id] = nil
  end
  M._send({ op = "unwidget", id = self.id })
end

function M.get_widget(id)
  return widgets[id]
end

--- Move a widget to another dock ("left", "right" or "bottom"), as if the
--- user dragged its tab there.
function Widget:move(side)
  M._send({ op = "move", id = self.id, side = side })
end

--- Give the editor keyboard focus (from a widget), e.g. after opening a file.
function M.focus_editor()
  M._send({ op = "focus_editor" })
end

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

--- Add an item to the status bar. Status items can be reordered (and moved
--- between the bar's left and right halves) but not into a dock.
---
--- spec: id, align ("left"|"right", default "left"), priority (lower sits
--- further out; default 100).
---
--- Returns an item with :set{ icon, text, hl, icon_hl, tooltip, on_click }
--- and :remove().
function M.status_item(spec)
  assert(type(spec) == "table" and type(spec.id) == "string", "status item needs an id")
  local old = status_items[spec.id]
  if old then
    old:remove()
  end
  local item = setmetatable({
    id = spec.id,
    align = spec.align or "left",
    priority = spec.priority or 100,
  }, StatusItem)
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
    align = self.align,
    priority = self.priority,
    icon = content.icon,
    icon_hl = content.icon_hl,
    text = spans(content.text, content.hl),
    tooltip = content.tooltip,
    on_click = content.on_click and handler(self, content.on_click) or nil,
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

--- Show, hide or toggle a dock: action is "toggle" | "open" | "close", side
--- is "left" | "right" | "bottom".
function M.dock(action, side)
  M._send({ op = "dock", action = action, side = side })
end

---------------------------------------------------------------------------
-- Models: the data behind lists, trees and Markdown views
---------------------------------------------------------------------------

local models = {}
local next_model = 1

-- Changes to one model in one event loop turn go out as one op.
local function change(model, c)
  local last = queue[#queue]
  if last and last.op == "model" and last.id == model.id then
    local prev = last.changes[#last.changes]
    if c.k == "append" and prev.k == "append" then
      -- A streamed answer: one append per loop turn, not per chunk.
      prev.text = prev.text .. c.text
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
    desc = spans(item.desc, item.desc_hl or "Comment"),
    badge = spans(item.badge, item.badge_hl),
    tooltip = item.tooltip,
    has_children = item.has_children,
    expanded = item.expanded,
  }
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
    _items = {},
  }, Model)
  next_model = next_model + 1
  models[m.id] = m
  return m
end

--- A list's data. Items are tables:
---   key        unique id (string or number); events name items by it
---   text       a string or { { text, hl }, ... } chunks; defaults to key
---   hl         highlight group for a plain-string text
---   icon       a glyph; icon_hl its highlight group
---   desc       quieter text after it (desc_hl, default "Comment")
---   badge      short text at the right edge (badge_hl)
---   tooltip    text shown on hover
function M.list_model()
  return new_model("list")
end

--- A tree's data. Items take the list fields plus:
---   has_children   can be expanded; children are loaded on first expand
---   expanded       start expanded
---   children       children given up front (small trees)
--- opts.load(key, done) loads a node's children: call done(items), now or
--- later (after async work).
function M.tree_model(opts)
  return new_model("tree", opts)
end

--- Markdown text, which can be streamed in with :append().
function M.text_model()
  return new_model("text")
end

--- Replace the items. When only some items changed (same keys in the same
--- order), only those are sent.
function Model:set(items)
  if self.kind == "text" then
    return self:set_text(items)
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
end

--- Remove `delete` items at index `at` (0-based) and insert `items` there.
--- `parent` is a tree node's key, or nil for the top level.
function Model:splice(at, delete, items, parent)
  local n = norm_items(items)
  if parent == nil then
    for _ = 1, delete do
      table.remove(self._items, at + 1)
    end
    for i, item in ipairs(n) do
      table.insert(self._items, at + i, item)
    end
  end
  change(self, { k = "splice", at = at, delete = delete, items = n, parent = parent and tostring(parent) })
end

--- Add items at the end (of the top level, or of a node's children).
function Model:append(items, parent)
  if self.kind == "text" then
    return self:append_text(items)
  end
  if parent == nil then
    self:splice(#self._items, 0, items)
  else
    change(self, { k = "splice", at = 2147483647, delete = 0, items = norm_items(items), parent = tostring(parent) })
  end
end

--- Change one item, found by its key.
function Model:update(item)
  local n = norm_item(item)
  for i, old in ipairs(self._items) do
    if old.key == n.key then
      self._items[i] = n
    end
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
  change(self, { k = "remove", key = key })
end

--- Set a tree node's children. Children that were there before keep their
--- expansion and what was loaded under them (as do top-level items with
--- :set()), so refreshing a folder doesn't fold up the ones inside it.
function Model:children(parent, items)
  change(self, { k = "children", parent = tostring(parent), items = norm_items(items) })
end

function Model:expand(key, expanded)
  change(self, { k = "expand", key = tostring(key), expanded = expanded ~= false })
end

--- Select an item and scroll to it, expanding its parents.
function Model:reveal(key)
  change(self, { k = "reveal", key = tostring(key) })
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

report = function(err)
  vim.notify("neovim-gpui: " .. tostring(err), vim.log.levels.ERROR)
end

-- Before a widget acts on a click or key: if the cursor is in another
-- widget's Neovim window (a terminal, say), move it back to the editor, so
-- opening a file from the file tree opens it there.
local function leave_views(owner)
  local cur = vim.api.nvim_get_current_win()
  for w, list in pairs(views) do
    for _, v in pairs(list) do
      if v.win == cur and w ~= owner then
        local function is_split(win)
          return win ~= 0
            and vim.api.nvim_win_is_valid(win)
            and vim.api.nvim_win_get_config(win).relative == ""
            and not vim.api.nvim_win_get_config(win).external
        end
        local target = vim.fn.win_getid(vim.fn.winnr("#"))
        if not is_split(target) then
          target = nil
          for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
            if is_split(win) then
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
  local fn = handlers[id]
  if fn then
    leave_views(handler_owner[id])
    xpcall(fn, function(e)
      report(debug.traceback(e, 2))
    end, args)
  end
end

--- A key the widget declared was pressed while it had focus.
function M._key(widget_id, lhs)
  local w = widgets[widget_id]
  local fn = w and w._key_fns[lhs]
  if fn then
    leave_views(w)
    xpcall(fn, function(e)
      report(debug.traceback(e, 2))
    end, w)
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
    report(err)
    if not answered then
      m:children(key, {})
    end
  end
end

--- A widget's tab was shown or hidden.
function M._visible(widget_id, visible)
  local w = widgets[widget_id]
  if not w or w.visible == visible then
    return
  end
  w.visible = visible
  if not visible then
    close_views(w)
  end
  local fn = visible and w.on_show or w.on_hide
  if fn then
    xpcall(fn, function(e)
      report(debug.traceback(e, 2))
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
              report(debug.traceback(e, 2))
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

--- Connect to the GUI. Called once by neovim-gpui at startup.
M._use_group = use_group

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

---------------------------------------------------------------------------
-- vim.ui.select() and vim.ui.input() as a quick pick in the window
---------------------------------------------------------------------------

local pickers = {}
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
  local labels = {}
  for i, item in ipairs(items) do
    labels[i] = tostring(format(item)):gsub("\n", " ")
  end
  local id = next_picker
  next_picker = next_picker + 1
  pickers[id] = function(answer)
    if type(answer) == "number" and items[answer] ~= nil then
      on_choice(items[answer], answer)
    else
      on_choice(nil, nil)
    end
  end
  M._send({ op = "picker", id = id, prompt = opts.prompt, items = labels })
end

local function input(opts, on_confirm)
  if not picker_enabled() then
    return builtin_input(opts, on_confirm)
  end
  opts = opts or {}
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
--- typed, or nil).
function M._picked(id, answer)
  local done = pickers[id]
  pickers[id] = nil
  if done then
    if answer == vim.NIL then
      answer = nil
    end
    done(answer)
  end
end

function M._setup(channel, method)
  builtin_select, builtin_input = vim.ui.select, vim.ui.input
  vim.ui.select, vim.ui.input = select, input
  chan, ui_method = channel, method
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
      if not flush_scheduled then
        flush_scheduled = true
        vim.schedule(flush)
      end
    end,
  })
  require("neovim_gpui.tabs")._setup()
end

return M
