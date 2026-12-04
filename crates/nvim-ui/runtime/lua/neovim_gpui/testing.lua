-- Testing plugins without the GUI: stands in for the window, records what
-- the runtime sends it, and acts as the user would (clicks, keys, opening
-- and expanding items). See docs/api/testing.md.
--
--   vim.opt.rtp:prepend("path/to/neovim-gpui/crates/nvim-ui/runtime")
--   local t = require("neovim_gpui.testing").start()
--   require("my_plugin").setup()
--   t:show("my-plugin.panel")
--   t:click("my-plugin.panel", { label = "Run" })
--   assert(t:find("my-plugin.panel", { text = "Done" }))

local M = {}

local T = {}
T.__index = T

-- Text props arrive as { { text, hl }, ... } chunks: compare their text.
local function plain(v)
  if type(v) ~= "table" then
    return v
  end
  local out = {}
  for _, chunk in ipairs(v) do
    if type(chunk) == "table" and type(chunk[1]) == "string" then
      out[#out + 1] = chunk[1]
    end
  end
  return table.concat(out)
end

--- The text of a serialized element's text prop (label, title, text...).
M.plain = plain

local function matches(el, want)
  if type(want) == "function" then
    return want(el)
  end
  for k, v in pairs(want) do
    local have = el[k]
    if k ~= "t" and type(have) == "table" and have[1] ~= nil then
      have = plain(have)
    end
    if have ~= v then
      return false
    end
  end
  return true
end

-- Every element of a serialized tree, depth first, with the props that
-- hold more elements (section actions, tab views' bars) too.
local function each(el, fn)
  if type(el) ~= "table" then
    return
  end
  if el.t then
    fn(el)
  end
  for _, k in ipairs({ "c", "actions" }) do
    for _, child in ipairs(el[k] or {}) do
      each(child, fn)
    end
  end
end

--- Start standing in for the GUI. Sets `vim.g.neovim_gpui_running`, so
--- call it before loading the plugin under test.
function M.start()
  vim.g.neovim_gpui_running = 1
  local gui = require("neovim_gpui")
  local t = setmetatable({
    gui = gui,
    batches = {}, -- every batch of ops, as sent
    widgets = {}, -- id -> the last widget op
    trees = {}, -- id -> the last element tree (serialized)
    status = {}, -- id -> the last status op
    menus = {}, -- the menus `menu` functions answered with
    pickers = {}, -- vim.ui.select / input calls waiting for an answer
    order = {}, -- widget ids in the order they were added
    notified = {}, -- open notifications (gui.notify), oldest first
    logs = {}, -- model id -> everything appended to the log since a clear
    selection = {}, -- model id -> the selected key
    reveals = {}, -- reveals the window hasn't finished
    currents = {}, -- model id -> the current key (model:set_current)
    opening = {}, -- current items whose parents the window still opens
    unloaded = {}, -- nodes unloaded, which load again if they're open
    tasks = {}, -- progress messages' tasks, in the order they started
  }, T)
  -- Progress messages (gui.task, gui.run's task, anyone's nvim_echo with
  -- kind = "progress"), as the status bar's item gets them, finished ones
  -- with their last status.
  local by_id = {}
  vim.api.nvim_create_autocmd("Progress", {
    group = vim.api.nvim_create_augroup("neovim_gpui_testing_progress", { clear = true }),
    callback = function(ev)
      local d = ev.data or {}
      if d.id == nil then
        return
      end
      local p = by_id[d.id]
      if not p then
        p = { id = d.id }
        by_id[d.id] = p
        t.tasks[#t.tasks + 1] = p
      end
      local text = d.text
      if type(text) == "table" then
        local out = {}
        for _, c in ipairs(text) do
          out[#out + 1] = type(c) == "table" and tostring(c[1] or "") or tostring(c)
        end
        text = table.concat(out)
      end
      p.title = type(d.title) == "string" and d.title or p.title
      p.source = type(d.source) == "string" and d.source or p.source
      p.text = type(text) == "string" and text or p.text
      p.percent = type(d.percent) == "number" and d.percent or p.percent
      p.status = d.status
      if type(d.data) == "table" and d.data.cancellable then
        p.cancellable = true
      end
    end,
  })
  -- Headless Neovim has no external windows: gui.buffer views open as
  -- hidden floats, so the buffer is in a window as it would be in the GUI.
  gui._view_config = {
    relative = "editor",
    row = 0,
    col = 0,
    width = 80,
    height = 12,
    style = "minimal",
    hide = true,
    focusable = true,
  }
  -- The test window has every widget in its layout, so a plugin's
  -- widget:show() and :focus() work without the user's layout.
  gui._listed = function()
    return true
  end
  gui._setup(nil, nil, {
    transport = function(ops)
      t.batches[#t.batches + 1] = ops
      for _, op in ipairs(ops) do
        t:_take(op)
      end
    end,
  })
  return t
end

function T:_take(op)
  if op.op == "widget" then
    if not self.widgets[op.id] then
      self.order[#self.order + 1] = op.id
    end
    self.widgets[op.id] = op
  elseif op.op == "unwidget" then
    self.widgets[op.id], self.trees[op.id] = nil, nil
  elseif op.op == "tree" then
    self.trees[op.id] = op.tree
    -- As the window does: it has this tree, older handlers can go.
    if op.gen then
      self.gui._applied(op.id, op.gen)
    end
  elseif op.op == "focus" then
    -- As the window does: the keyboard goes to the widget (its field with
    -- `input`), which hears on_focus.
    self:focus(op.id)
    self.focused_input = op.input
    -- Which mode and where: "normal", "list" (Normal mode on the rows),
    -- "insert" (the main field) or "input" (focused_input).
    self.focus_to = op.input and "input" or op.insert and "insert" or op.list and "list" or "normal"
  elseif op.op == "focus_editor" then
    self:focus(nil)
  elseif op.op == "status" then
    self.status[op.id] = op
  elseif op.op == "unstatus" then
    self.status[op.id] = nil
  elseif op.op == "menu" then
    self.menus[#self.menus + 1] = op
  elseif op.op == "picker" then
    self.pickers[#self.pickers + 1] = op
  elseif op.op == "notify" then
    for i, n in ipairs(self.notified) do
      if n.id == op.id then
        self.notified[i] = op
        return
      end
    end
    self.notified[#self.notified + 1] = op
  elseif op.op == "unnotify" then
    self:_drop_notice(op.id)
  elseif op.op == "model" then
    for _, c in ipairs(op.changes or {}) do
      if c.k == "log" then
        self.logs[op.id] = (self.logs[op.id] or "") .. c.text
      elseif c.k == "log_clear" then
        self.logs[op.id] = ""
      elseif c.k == "reveal" then
        self.reveals[#self.reveals + 1] = { model = op.id, key = c.key, path = c.path or {} }
      elseif c.k == "unload" then
        self.unloaded[#self.unloaded + 1] = { model = op.id, key = c.key }
      elseif c.k == "current" then
        self.currents[op.id] = c.key
        if c.key then
          self.opening[#self.opening + 1] = { model = op.id, key = c.key }
        end
      end
    end
  end
end

function T:_drop_notice(id)
  for i, n in ipairs(self.notified) do
    if n.id == id then
      table.remove(self.notified, i)
      return
    end
  end
end

-- Play out reveals as the window would: open each closed ancestor (loading
-- its children through `load` if they aren't there, and calling on_expand
-- with via = "reveal"), then select the node once it's there. A reveal
-- waiting on a slow `load` stays until a later flush finds the node.
function T:_reveal()
  local progress = true
  while progress and #self.reveals > 0 do
    progress = false
    for i = #self.reveals, 1, -1 do
      local r = self.reveals[i]
      local model = self.gui._model(r.model)
      if not model then
        table.remove(self.reveals, i)
      else
        local waiting = false
        for _, key in ipairs(r.path) do
          if not model._nodes[key] then
            waiting = true -- the ancestor itself hasn't loaded yet
            break
          end
          if not model:_loaded(key) then
            self.gui._load(r.model, key)
          end
          if not model:is_expanded(key) then
            self.gui._expanded(r.model, key, true, "reveal")
          end
          if not model:_loaded(key) then
            waiting = true
            break
          end
        end
        if not waiting and model._nodes[r.key] then
          self.selection[r.model] = r.key
          self.gui._selected(r.model, r.key)
          table.remove(self.reveals, i)
          progress = true
        end
      end
    end
    self.gui._flush()
  end
end

--- Send what the runtime has queued now, instead of at the end of this
--- event loop turn. Every other method flushes first.
function T:flush()
  self.gui._flush()
  if #self.reveals > 0 then
    self:_reveal()
  end
  if #self.opening > 0 then
    self:_open_current()
  end
  while #self.unloaded > 0 do
    -- As the window does: an open node that was unloaded loads again.
    local u = table.remove(self.unloaded, 1)
    local model = self.gui._model(u.model)
    if model and model:is_expanded(u.key) and not model:_loaded(u.key) then
      self.gui._load(u.model, u.key)
      self.gui._flush()
    end
  end
  return self
end

-- As the window does for model:set_current(): open the closed parents of
-- the current item (that the model has), with via = "reveal".
function T:_open_current()
  local opening = self.opening
  self.opening = {}
  for _, c in ipairs(opening) do
    local model = self.gui._model(c.model)
    if model and model._nodes[c.key] then
      local path = {}
      local at = model:parent(c.key)
      while at do
        table.insert(path, 1, at)
        at = model:parent(at)
      end
      for _, key in ipairs(path) do
        if not model:is_expanded(key) then
          self.gui._expanded(c.model, key, true, "reveal")
        end
      end
    end
  end
  self.gui._flush()
end

--- Every op sent so far, in order (or only those with op == kind).
function T:ops(kind)
  self:flush()
  local out = {}
  for _, batch in ipairs(self.batches) do
    for _, op in ipairs(batch) do
      if kind == nil or op.op == kind then
        out[#out + 1] = op
      end
    end
  end
  return out
end

--- The badge on a widget's dock tab, as the GUI last got it: the count as
--- text (or true for a dot) and its highlight group, or nil.
function T:badge(widget)
  local last
  for _, op in ipairs(self:ops("widget")) do
    if op.id == widget then
      last = op
    end
  end
  if last then
    return last.badge, last.badge_hl
  end
end

--- The widget's element tree as the GUI last got it: functions are
--- { ["$fn"] = id } and text props are chunks (see testing.plain).
function T:tree(widget)
  self:flush()
  return self.trees[widget]
end

--- All elements in the widget's tree that match `want`: a table of props
--- (text props compared as plain text: { t = "button", label = "Run" }) or
--- a function(el).
function T:find_all(widget, want)
  local out = {}
  each(self:tree(widget), function(el)
    if matches(el, want) then
      out[#out + 1] = el
    end
  end)
  return out
end

--- The first element that matches `want` (see find_all), or nil.
function T:find(widget, want)
  return self:find_all(widget, want)[1]
end

local function fire(self, handler, args)
  self:flush()
  assert(type(handler) == "table" and handler["$fn"], "no handler")
  self.gui._event(handler["$fn"], args)
  self:flush()
end

local function the(self, widget, want, what)
  local el = self:find(widget, want)
  if not el then
    error(("no %s matching %s in %s"):format(what, vim.inspect(want), widget), 3)
  end
  return el
end

--- As if the widget's tab became visible (or hidden, with false).
function T:show(widget, visible)
  self:flush()
  self.gui._visible(widget, visible ~= false)
  self:flush()
end

--- Move the keyboard into a widget (on_blur for the one that had it,
--- on_focus for this one), or with nil back to the editor. t.focused is
--- the widget with the keyboard, t.focused_input the key of the text
--- field widget:focus_input() asked for, and t.focus_to where the last
--- widget:focus() put it: "normal", "list", "insert" or "input".
function T:focus(widget)
  local before = self.focused
  if before == widget then
    return
  end
  self.focused = widget
  self.focused_input = nil
  if before then
    self.gui._focused(before, false)
  end
  if widget then
    self.gui._focused(widget, true)
  end
end

--- Click the button (or anything with on_click) that matches `want`.
function T:click(widget, want)
  if type(want) == "string" then
    want = { label = want }
  end
  local el = the(self, widget, want, "element")
  assert(not el.disabled, "it's disabled")
  if el.t == "checkbox" then
    fire(self, el.on_change, not el.checked)
    return
  end
  fire(self, el.on_click, el.t == "button" and { via = "mouse" } or nil)
end

--- Click a table's column header (by the column's key), as the window
--- does: on_sort gets { key, desc }, desc when the column was already
--- sorted ascending.
function T:sort(widget, column)
  local el = the(self, widget, function(e)
    return e.t == "list" and e.columns ~= nil
  end, "table")
  assert(el.on_sort, "the table has no on_sort")
  local sorted = el.sort and tostring(el.sort.key) == tostring(column)
  fire(self, el.on_sort, { key = tostring(column), desc = sorted and not el.sort.desc or false })
end


--- Click a link in the widget's gui.markdown (the first, or the one
--- matching `want`), as the window does: its on_link gets { url, via =
--- "click" }, or without one the default runs: a path (relative to
--- `base`) opens in Neovim, and a web link or an #anchor is only
--- reported, since the window does those itself. Returns "on_link",
--- "web", "anchor" or "path".
function T:md_link(widget, url, want)
  local el = the(self, widget, want or { t = "markdown" }, "markdown")
  if el.on_link then
    fire(self, el.on_link, { url = url, via = "click" })
    return "on_link"
  end
  if url:sub(1, 1) == "#" then
    return "anchor"
  end
  local scheme = url:match("^(%a[%w+.-]*):")
  if scheme and #scheme > 1 and scheme:lower() ~= "file" then
    return "web"
  end
  local path, anchor = url:gsub("^[Ff][Ii][Ll][Ee]://", ""):match("^([^#]*)#?(.*)$")
  path = path:gsub("%%(%x%x)", function(h)
    return string.char(tonumber(h, 16))
  end)
  if not path:match("^/") and not path:match("^%a:[/\\]") then
    path = vim.fs.joinpath(el.base or vim.fn.getcwd(), path)
  end
  self.gui._open_path(path, anchor)
  self:flush()
  return "path"
end

-- The tab view in the widget with a tab `key`.
local function tab_view(self, widget, key)
  return the(self, widget, function(el)
    if el.t ~= "tab_view" then
      return false
    end
    for _, item in ipairs(el.items or {}) do
      if tostring(item.key) == tostring(key) then
        return true
      end
    end
    return false
  end, "tab view with tab " .. tostring(key))
end

--- Pick a tab in a gui.tab_view, as a click would (on_select).
function T:tab(widget, key)
  local el = tab_view(self, widget, key)
  fire(self, el.on_select, { key = tostring(key) })
end

--- Close a tab in a gui.tab_view, as its close button would (on_close).
function T:close_tab(widget, key)
  local el = tab_view(self, widget, key)
  assert(el.on_close, "the tabs can't be closed")
  fire(self, el.on_close, { key = tostring(key) })
end

--- Pick a value in a gui.select that matches `want`.
function T:choose(widget, want, value)
  local el = the(self, widget, vim.tbl_extend("force", { t = "select" }, want or {}), "select")
  fire(self, el.on_change, tostring(value))
end

--- Type into a gui.input (by key): on_change, then on_submit if submit.
function T:type(widget, key, text, submit)
  local el = the(self, widget, { t = "input", key = key }, "input")
  if el.on_change then
    fire(self, el.on_change, text)
  end
  if submit and el.on_submit then
    fire(self, el.on_submit, text)
  end
end

--- Press a key while the widget has focus: one of its `keys`, or the key
--- of one of its buttons or selects, as the GUI would. Returns whether
--- anything had it.
function T:key(widget, lhs)
  self:flush()
  local w = self.widgets[widget]
  for _, k in ipairs((w and w.keys) or {}) do
    if k == lhs then
      self.gui._key(widget, lhs)
      self:flush()
      return true
    end
  end
  for _, el in ipairs(self:find_all(widget, { key = lhs })) do
    if el.t == "button" and el.on_click and not el.disabled then
      fire(self, el.on_click, { via = "key" })
      return true
    elseif el.t == "checkbox" and el.on_change and not el.disabled then
      fire(self, el.on_change, not el.checked)
      return true
    elseif el.t == "select" and el.on_change and not el.disabled and #(el.items or {}) > 0 then
      local next_ix = 1
      for i, c in ipairs(el.items) do
        if c.value == el.value then
          next_ix = i % #el.items + 1
        end
      end
      fire(self, el.on_change, el.items[next_ix].value)
      return true
    end
  end
  -- A row action's key acts on its list's selected row (the first list
  -- with a selected row that has the action, as the keyboard's list).
  local found
  for _, el in ipairs(self:find_all(widget, function(e)
    return (e.t == "list" or e.t == "tree") and e.row_actions ~= nil
  end)) do
    local selected = self.selection[el.model]
    local model = self.gui._model(el.model)
    local node = selected and model and model._nodes[selected]
    if node and not found then
      local ids = node.item.actions
      for _, a in ipairs(el.row_actions) do
        if a.key == lhs and not a.disabled and (ids == nil or vim.tbl_contains(ids, a.id)) then
          found = { a.on_click, selected }
          break
        end
      end
    end
  end
  if found then
    fire(self, found[1], { key = found[2] })
    return true
  end
  return false
end

--- The models (Lua objects) of the lists, trees, logs and Markdown views in
--- the widget, in the order they're drawn: for a plugin that keeps its
--- models to itself.
function T:models(widget)
  local out = {}
  each(self:tree(widget), function(el)
    if type(el.model) == "number" then
      out[#out + 1] = self.gui._model(el.model)
    end
  end)
  return out
end

--- Wait (running the event loop) until cond() is true, for a plugin that
--- does async work. Fails after `ms` (default 5000).
function T:wait(cond, ms)
  local ok = vim.wait(ms or 5000, function()
    self:flush()
    return cond()
  end, 10)
  if not ok then
    error("timed out waiting", 2)
  end
end

-- The list or tree element showing `model`, in any widget.
local function list_of(self, model)
  self:flush()
  for id, tree in pairs(self.trees) do
    local found
    each(tree, function(el)
      if (el.t == "list" or el.t == "tree") and el.model == model.id then
        found = found or el
      end
    end)
    if found then
      return found, id
    end
  end
  error("no list or tree shows model " .. tostring(model.id), 3)
end

--- Select an item, as a click or j/k would (on_select).
function T:select(model, key)
  local el = list_of(self, model)
  self.selection[model.id] = tostring(key)
  self.gui._selected(model.id, tostring(key))
  if el.on_select then
    fire(self, el.on_select, { key = tostring(key) })
  end
end

--- Open an item, as Enter or a click would (on_open). via is "key"
--- (default), "click" (a single click, which opens a leaf) or
--- "double_click"; "mouse" is taken as "click".
function T:open(model, key, via)
  local el = list_of(self, model)
  self:select(model, key)
  if via == "mouse" then
    via = "click"
  end
  if el.on_open then
    fire(self, el.on_open, { key = tostring(key), via = via or "key" })
  end
end

--- Drag a list's row to another place, as the window does: on_move gets
--- { key, index, target }, the row it was dropped on and its place (from 1).
function T:move(model, key, index)
  local el = list_of(self, model)
  assert(el.on_move, "the list has no on_move")
  local rows = self:rows(model)
  assert(rows[index], "no row " .. tostring(index))
  fire(self, el.on_move, { key = tostring(key), index = index, target = rows[index].key })
end

--- Expand (or with false, collapse) a tree node as the user would: its
--- children load if they haven't, and on_expand is called.
function T:expand(model, key, expanded)
  self:flush()
  key = tostring(key)
  expanded = expanded ~= false
  if expanded and not model:_loaded(key) then
    self.gui._load(model.id, key)
  end
  self.gui._expanded(model.id, key, expanded, "user")
  self:flush()
end

--- The visible rows of a list or tree, as { key, depth, item }, following
--- what's expanded.
function T:rows(model)
  self:flush()
  return model:_rows()
end

--- The keys of the visible rows, indented two spaces a level: easy to
--- compare with a table of strings.
function T:outline(model)
  local out = {}
  for i, row in ipairs(self:rows(model)) do
    out[i] = string.rep("  ", row.depth) .. row.key
  end
  return out
end

--- The selected item's key in a list or tree (by the user or a reveal),
--- or nil.
function T:selected(model)
  self:flush()
  local key = self.selection[model.id]
  if key and model._nodes[key] then
    return key
  end
end

--- The current item's key in a list or tree (model:set_current), or nil.
--- It's apart from the selection: t:selected() doesn't change.
function T:current(model)
  self:flush()
  return self.currents[model.id]
end

-- The row actions that apply to an item, as serialized.
local function actions_of(self, model, key)
  local el = list_of(self, model)
  local item = model._nodes[tostring(key)]
  assert(item, "no item " .. tostring(key))
  local ids = item.item.actions
  local out = {}
  for _, a in ipairs(el.row_actions or {}) do
    if ids == nil or vim.tbl_contains(ids, a.id) then
      out[#out + 1] = a
    end
  end
  return out
end

--- The row actions shown on an item: { { id, label, disabled, ... } } with
--- labels as plain text.
function T:actions(model, key)
  local out = {}
  for i, a in ipairs(actions_of(self, model, key)) do
    out[i] = vim.tbl_extend("force", a, { label = plain(a.label) })
  end
  return out
end

--- Click a row action (by id, or label) on an item.
function T:action(model, key, which)
  for _, a in ipairs(actions_of(self, model, key)) do
    if a.id == which or plain(a.label) == which then
      assert(not a.disabled, "it's disabled")
      fire(self, a.on_click, { key = tostring(key) })
      return
    end
  end
  error(("no row action %q on %s"):format(which, key), 2)
end

--- A log's text so far, as lines, without its colours (and with carriage
--- returns played out).
function T:log(model)
  self:flush()
  local text = (self.logs[model.id] or "")
    :gsub("\27%][^\7\27]*\7", "")
    :gsub("\27%][^\7\27]*\27\\", "")
    :gsub("\27%[[0-9;:?]*[ -/]*[@-~]", "")
  local lines = vim.split(text, "\n", { plain = true })
  if lines[#lines] == "" then
    lines[#lines] = nil
  end
  for i, line in ipairs(lines) do
    local parts = vim.split((line:gsub("\r$", "")), "\r", { plain = true })
    lines[i] = parts[#parts]
  end
  return lines
end

--- Click a source location in a log, as the window would for text it
--- found there (src/main.rs:12:5): path as written, line, col.
function T:link(model, path, line, col)
  self:flush()
  self.gui._link(model.id, { path = path, line = line, col = col })
  self:flush()
end

--- The notifications showing (gui.notify), oldest first: { id, text,
--- level, actions = { { label, ... } } } with labels as plain text.
function T:notices()
  self:flush()
  local out = {}
  for i, n in ipairs(self.notified) do
    local actions = {}
    for j, a in ipairs(n.actions or {}) do
      actions[j] = vim.tbl_extend("force", a, { label = plain(a.label) })
    end
    out[i] = { id = n.id, text = n.text, level = n.level, actions = actions }
  end
  return out
end

--- Click a notification's button (by label; the newest notification with
--- one), which then closes, as in the window.
function T:notice_click(label)
  self:flush()
  for i = #self.notified, 1, -1 do
    local n = self.notified[i]
    for _, a in ipairs(n.actions or {}) do
      if plain(a.label) == label then
        assert(not a.disabled, "it's disabled")
        fire(self, a.on_click, { id = n.id })
        self:_drop_notice(n.id)
        self.gui._unnotify(n.id)
        return
      end
    end
  end
  error(("no notification with a %q button"):format(label), 2)
end

--- The context menu for an item: { { label, disabled, ... } } with the
--- labels as plain text. Works with fixed menus and `menu` functions.
function T:menu(model, key)
  local el = list_of(self, model)
  local entries
  if type(el.menu) == "table" and el.menu["$fn"] then
    local before = #self.menus
    fire(self, el.menu, { key = tostring(key) })
    local reply = self.menus[#self.menus]
    entries = (#self.menus > before and reply.items) or {}
  else
    entries = el.menu or {}
  end
  local out = {}
  for i, e in ipairs(entries) do
    out[i] = vim.tbl_extend("force", e, { label = plain(e.label) })
  end
  return out
end

--- Click a status bar item.
--- The tasks progress messages reported, in the order they started:
--- { id, title, text, percent, source, status, cancellable }, status being
--- "running", "success", "failed" or "cancel" (finished ones stay, with
--- their last status). `title` (optional) keeps those with that title.
function T:progress(title)
  return vim.tbl_filter(function(p)
    return title == nil or p.title == title
  end, self.tasks)
end

--- Cancel a running task from the status bar's progress item, as the user
--- would: by its title or id. Errors if it isn't running or can't be
--- cancelled.
function T:cancel(which)
  local progress = require("neovim_gpui.progress")
  for _, task in ipairs(progress.running()) do
    if task.id == which or task.title == which then
      assert(task.cancellable, "task " .. tostring(which) .. " can't be cancelled")
      progress.cancel(task)
      return
    end
  end
  error("no running task " .. tostring(which))
end

function T:status_click(id)
  self:flush()
  local op = self.status[id]
  assert(op, ("no status item %q"):format(id))
  fire(self, op.on_click, vim.NIL)
end

--- A status item's right-click menu, as { label, disabled, key, icon }.
function T:status_menu(id)
  self:flush()
  local op = self.status[id]
  assert(op, ("no status item %q"):format(id))
  local out = {}
  for i, e in ipairs(op.menu or {}) do
    out[i] = { label = plain(e.label), disabled = e.disabled, key = e.key, icon = e.icon }
  end
  return out
end

--- Pick an entry (by its label) from a status item's right-click menu.
function T:status_menu_click(id, label)
  self:flush()
  for _, e in ipairs((self.status[id] or {}).menu or {}) do
    if plain(e.label) == label then
      assert(not e.disabled, "it's disabled")
      fire(self, e.on_click, vim.NIL)
      return
    end
  end
  error(("no entry %q in %s's menu"):format(label, id))
end

--- Click a context menu entry (by its label) for an item.
function T:menu_click(model, key, label)
  for _, e in ipairs(self:menu(model, key)) do
    if e.label == label then
      assert(not e.disabled, "it's disabled")
      fire(self, e.on_click, { key = tostring(key) })
      return
    end
  end
  error(("no menu entry %q for %s"):format(label, key), 2)
end

--- Answer the oldest vim.ui.select (with an item's index) or vim.ui.input
--- (with text) waiting; nil cancels.
function T:answer(answer)
  self:flush()
  local p = table.remove(self.pickers, 1)
  assert(p, "no quick pick is waiting")
  self.gui._picked(p.id, answer == nil and vim.NIL or answer)
  self:flush()
  return p
end

return M
