-- Testing plugins without the GUI: stands in for the window, records what
-- the runtime sends it, and acts as the user would (clicks, keys, opening
-- and expanding items). See "Testing" in docs/plugins.md.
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
  }, T)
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
  elseif op.op == "status" then
    self.status[op.id] = op
  elseif op.op == "unstatus" then
    self.status[op.id] = nil
  elseif op.op == "menu" then
    self.menus[#self.menus + 1] = op
  elseif op.op == "picker" then
    self.pickers[#self.pickers + 1] = op
  end
end

--- Send what the runtime has queued now, instead of at the end of this
--- event loop turn. Every other method flushes first.
function T:flush()
  self.gui._flush()
  return self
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

--- Click the button (or anything with on_click) that matches `want`.
function T:click(widget, want)
  if type(want) == "string" then
    want = { label = want }
  end
  local el = the(self, widget, want, "element")
  assert(not el.disabled, "it's disabled")
  fire(self, el.on_click)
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
      fire(self, el.on_click)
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
  if el.on_select then
    fire(self, el.on_select, { key = tostring(key) })
  end
end

--- Open an item, as a double-click or Enter would (on_open). via is
--- "key" (default) or "mouse".
function T:open(model, key, via)
  local el = list_of(self, model)
  self:select(model, key)
  if el.on_open then
    fire(self, el.on_open, { key = tostring(key), via = via or "key" })
  end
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
