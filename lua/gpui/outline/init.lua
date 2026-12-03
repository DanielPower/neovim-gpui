-- An Outline panel: the current buffer's symbols, from the language server
-- (textDocument/documentSymbol) or, where no server gives them, from the
-- Treesitter tree. Type to filter them, follow the cursor, sort them by
-- name, and press Enter (or click) to go to one.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local api = vim.api

local config = {
  -- Mark the symbol around the cursor as you move (the crosshair button,
  -- F). It never moves the panel's selection.
  follow_cursor = true,
  -- "position" (the order in the file) or "name" (the s key).
  sort = "position",
  -- Which symbols start open: true (all), false (none), or a depth (1: the
  -- top level's children show).
  expand = true,
  -- Wait this long (ms) after the text changes before asking again, and
  -- after the cursor moves before marking its symbol.
  debounce = 400,
  cursor_debounce = 80,
  -- Wait this long (ms) after a key in the filter field before filtering.
  filter_debounce = 40,
  -- Moving through the list (j/k, a click) shows each symbol in the
  -- editor, keeping the keyboard in the panel.
  jump_on_select = false,
  -- Use the Treesitter tree when no language server gives symbols.
  treesitter = true,
  -- Buffers to leave out: the panel keeps showing the last file.
  ignore_filetypes = { "qf", "gitcommit", "gitrebase", "netrw", "TelescopePrompt" },
  -- Show everything inside functions: their variables, and (from
  -- lua_ls) their `if` and `for` blocks. Functions inside functions show
  -- either way.
  locals = false,
  -- Only these kinds (SymbolKind names, e.g. { "Class", "Function",
  -- "Method" }), or nil for all. Children of a hidden symbol move up.
  kinds = nil,
  -- Center the symbol's line in the window after a jump.
  center = false,
}

-- Options' old names, which still work with a warning (gui.check_opts).
local RENAMED = { follow = "follow_cursor", follow_debounce = "cursor_debounce" }

local gui
local widget
local tree -- tree model
local timer, follow_timer, filter_timer
local group

local state = {
  buf = nil, -- the buffer the outline shows
  win = nil, -- the editor window it was last seen in
  filter = "",
  follow = true,
  sort = "position",
  syms = nil, -- the symbol tree (see `node`), or nil before the first answer
  source = nil, -- "lsp" or "treesitter"
  client = nil, -- the server's name
  count = 0,
  shown = 0,
  loading = false,
  error = nil, -- why the last request failed
  none = nil, -- why there's nothing to ask: "nobuf", "noprovider"
  stale = true, -- out of date (changed while hidden)
  pending = nil, -- { client, id } of the request in flight
  gen = 0, -- bumped for every request, so stale answers are dropped
  by_key = {}, -- shown key -> symbol
  opened = {}, -- symbol key -> true/false: what the user opened or closed (this buffer)
  current = nil, -- the shown key marked current
}

-- Answers for buffers seen before, so switching back shows them at once:
-- buf -> { tick, syms, source, client, count }
local cache = {}
-- What the user opened and closed, per buffer (state.opened).
local opened_by_buf = {}

---------------------------------------------------------------------------
-- Buffers and windows
---------------------------------------------------------------------------

local function is_split(win)
  if not win or not api.nvim_win_is_valid(win) then
    return false
  end
  local cfg = api.nvim_win_get_config(win)
  return cfg.relative == "" and not cfg.external
end

local function wanted_buf(buf)
  if not buf or not api.nvim_buf_is_valid(buf) then
    return false
  end
  local bt = vim.bo[buf].buftype
  if bt ~= "" and bt ~= "help" then
    return false
  end
  -- An empty [No Name] buffer (the one Neovim starts with, :enew) has
  -- nothing to outline.
  if vim.bo[buf].filetype == "" and api.nvim_buf_get_name(buf) == "" then
    return false
  end
  return not vim.tbl_contains(config.ignore_filetypes, vim.bo[buf].filetype)
end

-- The window showing the outline's buffer: the one it was last seen in, the
-- current one, or any split of the tab page.
local function source_win()
  local buf = state.buf
  if not buf or not api.nvim_buf_is_valid(buf) then
    return nil
  end
  if is_split(state.win) and api.nvim_win_get_buf(state.win) == buf then
    return state.win
  end
  local cur = api.nvim_get_current_win()
  if is_split(cur) and api.nvim_win_get_buf(cur) == buf then
    return cur
  end
  for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
    if is_split(w) and api.nvim_win_get_buf(w) == buf then
      return w
    end
  end
end

---------------------------------------------------------------------------
-- Symbols
--
-- A node is { name, kind (a SymbolKind name), detail, range = { sr, sc, er,
-- ec } (0-based, bytes, end exclusive), sel = { row, col }, children, key }.
---------------------------------------------------------------------------

local kind_names = {}
for name, n in pairs(vim.lsp.protocol.SymbolKind) do
  if type(name) == "string" and type(n) == "number" then
    kind_names[n] = name
  end
end

local function one_line(s, max)
  if type(s) ~= "string" then
    return nil
  end
  s = vim.trim((s:gsub("%s+", " ")))
  if s == "" then
    return nil
  end
  max = max or 80
  if vim.fn.strchars(s) > max then
    s = vim.fn.strcharpart(s, 0, max - 1) .. "\u{2026}"
  end
  return s
end

-- Converts LSP positions (in the server's encoding) to byte columns.
local function converter(buf, encoding)
  local lines = {}
  return function(pos)
    local row, col = pos.line or 0, pos.character or 0
    if encoding == "utf-8" or col == 0 then
      return row, col
    end
    local line = lines[row]
    if line == nil then
      line = api.nvim_buf_get_lines(buf, row, row + 1, false)[1] or ""
      lines[row] = line
    end
    if not line:find("[\128-\255]") then
      return row, math.min(col, #line)
    end
    local ok, byte = pcall(vim.str_byteindex, line, encoding, col, false)
    return row, ok and byte or math.min(col, #line)
  end
end

local function by_position(a, b)
  if a.range[1] ~= b.range[1] then
    return a.range[1] < b.range[1]
  end
  return a.range[2] < b.range[2]
end

local function contains(outer, inner)
  local o, i = outer.range, inner.range
  local starts = o[1] < i[1] or (o[1] == i[1] and o[2] <= i[2])
  local ends = o[3] > i[3] or (o[3] == i[3] and o[4] >= i[4])
  return starts and ends
end

-- DocumentSymbol[] (a tree) or SymbolInformation[] (a flat list, nested
-- here by range) to nodes.
local function from_lsp(result, buf, encoding)
  local conv = converter(buf, encoding)
  local count = 0
  local function range(r)
    local sr, sc = conv(r.start)
    local er, ec = conv(r["end"])
    return { sr, sc, er, ec }
  end
  local function node(s, rng, sel)
    count = count + 1
    return {
      name = one_line(s.name, 200) or "?",
      kind = kind_names[s.kind] or "Null",
      detail = one_line(s.detail),
      deprecated = s.deprecated == true or (type(s.tags) == "table" and vim.tbl_contains(s.tags, 1)) or nil,
      range = rng,
      sel = { sel[1], sel[2] },
      children = {},
    }
  end
  if type(result) ~= "table" or #result == 0 then
    return {}, 0
  end
  if result[1].location then
    -- SymbolInformation: nest by containment.
    local flat = {}
    for _, s in ipairs(result) do
      local uri = s.location and s.location.uri
      if type(s.location) == "table" and s.location.range and (not uri or uri == vim.uri_from_bufnr(buf)) then
        local r = range(s.location.range)
        flat[#flat + 1] = node(s, r, r)
      end
    end
    table.sort(flat, function(a, b)
      if a.range[1] ~= b.range[1] or a.range[2] ~= b.range[2] then
        return by_position(a, b)
      end
      -- The bigger one first, so it becomes the parent.
      return a.range[3] > b.range[3] or (a.range[3] == b.range[3] and a.range[4] > b.range[4])
    end)
    local roots, stack = {}, {}
    for _, n in ipairs(flat) do
      while #stack > 0 and not contains(stack[#stack], n) do
        stack[#stack] = nil
      end
      local parent = stack[#stack]
      table.insert(parent and parent.children or roots, n)
      stack[#stack + 1] = n
    end
    return roots, #flat
  end
  local function walk(list)
    local out = {}
    -- JSON null arrives as vim.NIL, so check for a list rather than nil.
    for _, s in ipairs(type(list) == "table" and list or {}) do
      if type(s) == "table" and s.range then
        local r = range(s.range)
        local sel = type(s.selectionRange) == "table" and range(s.selectionRange) or r
        local n = node(s, r, sel)
        n.children = walk(s.children)
        out[#out + 1] = n
      end
    end
    table.sort(out, by_position)
    return out
  end
  local roots = walk(result)
  return roots, count
end

-- Treesitter: a generic walk over the tree that knows the usual names of
-- definitions in most grammars, so it works without a query per language.

local ts_kinds = {
  function_declaration = "Function",
  function_definition = "Function",
  function_item = "Function",
  local_function = "Function",
  function_statement = "Function",
  arrow_function = "Function",
  generator_function_declaration = "Function",
  method_definition = "Method",
  method_declaration = "Method",
  method = "Method",
  singleton_method = "Method",
  constructor_declaration = "Constructor",
  class_declaration = "Class",
  class_definition = "Class",
  class_specifier = "Class",
  class = "Class",
  struct_specifier = "Struct",
  struct_item = "Struct",
  struct_declaration = "Struct",
  union_specifier = "Struct",
  union_item = "Struct",
  enum_specifier = "Enum",
  enum_item = "Enum",
  enum_declaration = "Enum",
  interface_declaration = "Interface",
  trait_item = "Interface",
  protocol_declaration = "Interface",
  impl_item = "Object",
  type_definition = "TypeParameter",
  type_alias_declaration = "TypeParameter",
  type_item = "TypeParameter",
  module = "Module",
  mod_item = "Module",
  namespace_definition = "Namespace",
  preproc_def = "Constant",
  preproc_function_def = "Function",
  -- Markdown sections and vimdoc headings
  section = "String",
  setext_heading = "String",
  h1 = "String",
  h2 = "String",
  h3 = "String",
}
-- These only count with a body: `struct foo x;` mentions a struct, it
-- doesn't define one.
local needs_body = {
  struct_specifier = true,
  union_specifier = true,
  enum_specifier = true,
  class_specifier = true,
}
local ident = {
  identifier = true,
  field_identifier = true,
  type_identifier = true,
  property_identifier = true,
  private_property_identifier = true,
  name = true,
  constant = true,
  dot_index_expression = true,
  method_index_expression = true,
  scoped_identifier = true,
  scoped_type_identifier = true,
  qualified_identifier = true,
  operator_name = true,
  destructor_name = true,
}

local function text_of(node, buf)
  local ok, text = pcall(vim.treesitter.get_node_text, node, buf)
  if not ok then
    return nil
  end
  return one_line(text:match("^[^\n]*"), 200)
end

local function name_node(node, depth)
  depth = depth or 0
  if depth > 5 then
    return nil
  end
  for _, f in ipairs({ "name", "declarator" }) do
    local c = node:field(f)[1]
    if c then
      if ident[c:type()] or c:named_child_count() == 0 then
        return c
      end
      local found = name_node(c, depth + 1)
      if found then
        return found
      end
    end
  end
  for child in node:iter_children() do
    if child:named() then
      local t = child:type()
      if ident[t] then
        return child
      end
      if t:match("_declaration$") or t:match("_declarator$") then
        local found = name_node(child, depth + 1)
        if found then
          return found
        end
      end
    end
  end
end

local function params_of(node, depth)
  depth = depth or 0
  if depth > 5 then
    return nil
  end
  local p = node:field("parameters")[1]
  if p then
    return p
  end
  local d = node:field("declarator")[1]
  if d then
    return params_of(d, depth + 1)
  end
  for child in node:iter_children() do
    if child:named() and child:type():match("_declaration$") then
      return params_of(child, depth + 1)
    end
  end
end

-- A function without a name of its own (`M.f = function() end`, `{ f =
-- function() end }`, `const f = () => {}`) is named after what it's
-- assigned to. Functions passed as arguments (callbacks) are left out.
local function context_name(node)
  local parent = node:parent()
  if not parent then
    return nil
  end
  local pt = parent:type()
  if pt == "expression_list" then
    local stmt = parent:parent()
    if stmt and stmt:type() == "assignment_statement" then
      local vars = stmt:named_child(0)
      if vars and vars:type() == "variable_list" then
        return vars:named_child(0) or vars
      end
    end
    return nil
  end
  for _, f in ipairs({ "name", "key", "left" }) do
    local c = parent:field(f)[1]
    if c and c:id() ~= node:id() then
      -- A field of a table counts when the table is assigned to a name
      -- (`local M = { f = function() end }`) or is the module's `return`,
      -- not when it's an argument (`gui.button({ on_click = function()
      -- end })`) or a value returned from a function.
      local up = (pt == "field" or pt == "pair") and parent:parent() or parent
      while up and (up:type() == "table_constructor" or up:type() == "field" or up:type() == "object" or up:type() == "pair") do
        up = up:parent()
      end
      local ut = up and up:type()
      if ut == "expression_list" then
        local stmt = up:parent()
        local st = stmt and stmt:type()
        local top_return = st == "return_statement" and stmt:parent() and stmt:parent():type() == "chunk"
        if not (st == "assignment_statement" or top_return) then
          return nil
        end
      elseif (pt == "field" or pt == "pair") and ut ~= "variable_declarator" and ut ~= "assignment_expression" and ut ~= "assignment" then
        return nil
      end
      return c
    end
  end
end

local function heading_name(node, buf)
  local h = node:named_child(0)
  if not h then
    return nil
  end
  local content = h:field("heading_content")[1]
  local text = text_of(content or h, buf)
  if text then
    text = text:gsub("^#+%s*", ""):gsub("%s*#*$", "")
  end
  return one_line(text)
end

local function from_treesitter(buf)
  local ok, parser = pcall(vim.treesitter.get_parser, buf, nil, { error = false })
  if not ok or not parser then
    return nil
  end
  local ok2, trees = pcall(function()
    return parser:parse()
  end)
  if not ok2 or not trees or not trees[1] then
    return nil
  end
  local count = 0
  local roots = {}
  local function walk(node, parent_sym, out)
    for child in node:iter_children() do
      if child:named() then
        local t = child:type()
        local kind = ts_kinds[t]
        local sym
        -- A declaration inside a definition (`function_declaration` in
        -- Vim script's `function_definition`) holds the parent's name: skip it.
        local holds_parent = parent_sym
          and parent_sym.sel_node
          and vim.treesitter.node_contains(child, { parent_sym.sel_node:range() })
        if kind and not holds_parent and not (needs_body[t] and not child:field("body")[1]) then
          local name, name_n
          if t == "section" then
            name = heading_name(child, buf)
          elseif t == "setext_heading" then
            name_n = child:field("heading_content")[1]
            name = name_n and text_of(name_n, buf)
          elseif t == "h1" or t == "h2" or t == "h3" then
            local h
            for c in child:iter_children() do
              if c:named() and c:type() ~= "delimiter" and c:type() ~= "tag" then
                h = h or c
              end
            end
            name = h and text_of(h, buf)
            name_n = h
          else
            name_n = name_node(child)
            if not name_n and kind == "Function" then
              name_n = context_name(child)
            end
            name = name_n and text_of(name_n, buf)
          end
          if name then
            if kind == "Function" and parent_sym and (parent_sym.kind == "Class" or parent_sym.kind == "Struct" or parent_sym.kind == "Interface" or parent_sym.kind == "Object") then
              kind = "Method"
            end
            if name_n and name_n:type() == "method_index_expression" then
              kind = "Method"
            end
            if t == "type_definition" then
              local ty = child:field("type")[1]
              local tt = ty and ty:type()
              kind = (tt == "struct_specifier" or tt == "union_specifier") and "Struct" or tt == "enum_specifier" and "Enum" or kind
            end
            local sr, sc, er, ec = child:range()
            local nr, nc = sr, sc
            if name_n then
              nr, nc = name_n:range()
            end
            local params = (kind == "Function" or kind == "Method" or kind == "Constructor") and params_of(child)
            sym = {
              name = name,
              kind = kind,
              detail = params and text_of(params, buf) or nil,
              range = { sr, sc, er, ec },
              sel = { nr, nc },
              sel_node = name_n,
              level = tonumber(t:match("^h(%d)$")),
              children = {},
            }
            count = count + 1
            out[#out + 1] = sym
          end
        end
        if sym then
          walk(child, sym, sym.children)
        elseif t ~= "comment" and t ~= "string" then
          walk(child, parent_sym, out)
        end
      end
    end
  end
  walk(trees[1]:root(), nil, roots)
  -- Help files' headings are flat in the tree: nest them by level, and
  -- stretch each one's range to the next heading of its level or above.
  if roots[1] and roots[1].level then
    local nested, stack = {}, {}
    for _, sym in ipairs(roots) do
      local level = sym.level or 9
      while #stack > 0 and stack[#stack].level >= level do
        local done = stack[#stack]
        done.range[3], done.range[4] = sym.range[1], 0
        stack[#stack] = nil
      end
      table.insert(#stack > 0 and stack[#stack].children or nested, sym)
      stack[#stack + 1] = sym
    end
    -- The last ones run to the end of the file.
    local last = api.nvim_buf_line_count(buf)
    for _, open in ipairs(stack) do
      open.range[3], open.range[4] = last, 0
    end
    roots = nested
  end
  return roots, count, parser:lang()
end

---------------------------------------------------------------------------
-- Building the tree
---------------------------------------------------------------------------

-- Keys from the path of names, so they stay the same across refreshes
-- (and the user's open and closed nodes with them).
local function assign_keys(list, prefix)
  local seen = {}
  for _, s in ipairs(list) do
    local base = prefix .. s.name .. ":" .. s.kind
    local n = (seen[base] or 0) + 1
    seen[base] = n
    s.key = n > 1 and (base .. "#" .. n) or base
    assign_keys(s.children, s.key .. "/")
  end
end

local function sorted(list)
  if state.sort ~= "name" then
    return list
  end
  local copy = { unpack(list) }
  table.sort(copy, function(a, b)
    local x, y = a.name:lower(), b.name:lower()
    if x ~= y then
      return x < y
    end
    return by_position(a, b)
  end)
  return copy
end

local function expanded_at(depth)
  if config.expand == true then
    return true
  elseif type(config.expand) == "number" then
    return depth < config.expand
  end
  return false
end

-- Characters of `name` (0-based, from matchfuzzypos) as chunks with the
-- matched ones on the match fill.
local function match_chunks(name, positions)
  local hit = {}
  for _, p in ipairs(positions) do
    hit[p] = true
  end
  local chunks, run, run_hit = {}, {}, nil
  local i = 0
  for ch in name:gmatch("[%z\1-\127\194-\244][\128-\191]*") do
    local h = hit[i] or false
    if run_hit ~= nil and h ~= run_hit then
      chunks[#chunks + 1] = run_hit and { table.concat(run), "gui.match" } or { table.concat(run) }
      run = {}
    end
    run_hit = h
    run[#run + 1] = ch
    i = i + 1
  end
  if #run > 0 then
    chunks[#chunks + 1] = run_hit and { table.concat(run), "gui.match" } or { table.concat(run) }
  end
  return chunks
end

local function item_of(s, depth, text, prefix)
  local icon, hl = gui.symbol_icon(s.kind)
  local lsp = state.source == "lsp"
  return {
    key = prefix .. s.key,
    text = text or s.name,
    -- Names are code, except headings (markdown and help sections come as
    -- strings), which are prose.
    mono = s.kind ~= "String",
    icon = icon,
    icon_hl = hl,
    desc = s.detail,
    tooltip = ("%s, line %d"):format(s.kind, s.sel[1] + 1),
    -- While filtering, everything shown is open. Otherwise what the user
    -- opened or closed, else the configured depth. (Filtering replaces
    -- the keys, so the model forgets them: state.opened remembers.)
    expanded = prefix ~= "" or (state.opened[s.key] == nil and expanded_at(depth)) or state.opened[s.key] == true,
    actions = lsp and { "refs", "rename" } or {},
  }
end

local function build_items()
  state.by_key = {}
  state.shown = 0
  if not state.syms then
    return {}
  end
  local q = vim.trim(state.filter)
  if q == "" then
    local function walk(list, depth)
      local out = {}
      for _, s in ipairs(sorted(list)) do
        local item = item_of(s, depth, nil, "")
        state.by_key[item.key] = s
        state.shown = state.shown + 1
        if #s.children > 0 then
          item.children = walk(s.children, depth + 1)
        end
        out[#out + 1] = item
      end
      return out
    end
    return walk(state.syms, 0)
  end
  -- Filtering: fuzzy-match every name, keep the matches and their parents.
  local flat, names = {}, {}
  local function collect(list)
    for _, s in ipairs(list) do
      flat[#flat + 1] = s
      names[#names + 1] = s.name
      collect(s.children)
    end
  end
  collect(state.syms)
  local hits = {}
  if #names > 0 then
    local res = vim.fn.matchfuzzypos(names, q)
    -- matchfuzzypos returns the matching strings; map them back by index.
    local idx_of = {}
    for i, n in ipairs(names) do
      idx_of[n] = idx_of[n] or {}
      table.insert(idx_of[n], i)
    end
    local used = {}
    for j, n in ipairs(res[1]) do
      used[n] = (used[n] or 0) + 1
      local i = idx_of[n][used[n]]
      if i then
        hits[flat[i]] = res[2][j]
      end
    end
  end
  local function walk(list, depth)
    local out = {}
    for _, s in ipairs(sorted(list)) do
      local kids = walk(s.children, depth + 1)
      local pos = hits[s]
      if pos or #kids > 0 then
        local text = pos and match_chunks(s.name, pos) or { { s.name, "gui.muted" } }
        local item = item_of(s, depth, text, "~")
        state.by_key[item.key] = s
        if pos then
          state.shown = state.shown + 1
        end
        if #kids > 0 then
          item.children = kids
        end
        out[#out + 1] = item
      end
    end
    return out
  end
  return walk(state.syms, 0)
end

-- The innermost symbol around (row, col), as a shown key.
local function symbol_at(row, col)
  local function inside(s)
    local r = s.range
    if row < r[1] or row > r[3] then
      return false
    end
    if row == r[1] and col < r[2] then
      return false
    end
    if row == r[3] and col >= r[4] and not (r[3] == r[1] and r[4] == r[2]) then
      return false
    end
    return true
  end
  local prefix = vim.trim(state.filter) == "" and "" or "~"
  local found
  local list = state.syms or {}
  while true do
    local next_list
    for _, s in ipairs(list) do
      if inside(s) then
        if state.by_key[prefix .. s.key] then
          found = prefix .. s.key
        end
        next_list = s.children
        break
      end
    end
    if not next_list then
      break
    end
    list = next_list
  end
  return found
end

local function update_current(scroll)
  if not tree then
    return
  end
  local key
  local win = source_win()
  if state.follow and win and state.syms then
    local pos = api.nvim_win_get_cursor(win)
    key = symbol_at(pos[1] - 1, pos[2])
  end
  if key ~= state.current or scroll then
    state.current = key
    tree:set_current(key, { scroll = key ~= nil })
  end
end

---------------------------------------------------------------------------
-- Rendering
---------------------------------------------------------------------------

local function empty_state(icon, text)
  return gui.col({
    grow = true,
    pad = 16,
    gap = 8,
    align = "center",
    gui.icon(icon, "gui.muted"),
    gui.text(text, "gui.muted"),
  })
end

local function summary()
  if not state.buf or not api.nvim_buf_is_valid(state.buf) then
    return nil
  end
  local name = api.nvim_buf_get_name(state.buf)
  name = name ~= "" and vim.fs.basename(name) or "[No Name]"
  local parts = {}
  if state.syms then
    if vim.trim(state.filter) ~= "" then
      parts[#parts + 1] = ("%d of %d"):format(state.shown, state.count)
    else
      parts[#parts + 1] = ("%d symbol%s"):format(state.count, state.count == 1 and "" or "s")
    end
    parts[#parts + 1] = state.source == "lsp" and state.client or "Treesitter"
  end
  local chunks = { { name, "gui.muted", mono = true } }
  if #parts > 0 then
    chunks[#chunks + 1] = { "  " .. table.concat(parts, " \u{b7} "), "gui.muted" }
  end
  return chunks
end

local function any_expanded()
  for key, s in pairs(state.by_key) do
    if #s.children > 0 and tree:is_expanded(key) then
      return true
    end
  end
  return false
end

local function body()
  if state.none == "nobuf" then
    return empty_state("list-tree", "Open a file to see its symbols")
  end
  if state.none == "noprovider" then
    local ft = state.buf and vim.bo[state.buf].filetype or ""
    return empty_state(
      "list-tree",
      ("No language server or Treesitter parser for %s. Set one up to see its symbols"):format(
        ft ~= "" and ft or "this file"
      )
    )
  end
  if not state.syms then
    if state.error then
      return empty_state("circle-x", state.error)
    end
    return gui.row({ pad = 8, gap = 8, gui.spinner(), gui.text("Loading symbols\u{2026}", "gui.muted") })
  end
  if state.count == 0 then
    return empty_state("list-tree", "No symbols in this file")
  end
  return gui.tree({
    model = tree,
    empty = ("No symbols match \u{201c}%s\u{201d}"):format(vim.trim(state.filter)),
    on_open = function(args)
      M.jump(args.key, args.via == "key")
    end,
    on_select = function(args)
      if config.jump_on_select then
        M.jump(args.key, false)
      end
    end,
    row_actions = {
      { id = "refs", icon = "text-search", label = "Find references", key = "r", on_click = function(a)
        M.references(a.key)
      end },
      { id = "rename", icon = "pencil", label = "Rename", key = "c", on_click = function(a)
        M.rename(a.key)
      end },
    },
    menu = function(args)
      local lsp = state.source == "lsp"
      return {
        { label = "Go to symbol", icon = "arrow-right", key = "\u{23ce}", on_click = function(a)
          M.jump(a.key, true)
        end },
        { label = "Find references", icon = "text-search", key = "r", disabled = not lsp, on_click = function(a)
          M.references(a.key)
        end },
        { label = "Rename", icon = "pencil", key = "c", disabled = not lsp, on_click = function(a)
          M.rename(a.key)
        end },
        { label = "Copy name", icon = "copy", on_click = function(a)
          local s = state.by_key[a.key]
          if s then
            if vim.fn.has("clipboard") == 1 then
              pcall(vim.fn.setreg, "+", s.name)
            end
            vim.fn.setreg('"', s.name)
          end
        end },
      }
    end,
  })
end

local function render()
  if not widget then
    return
  end
  local expanded = state.syms and state.count > 0 and any_expanded()
  local sum = summary()
  widget:set(gui.col({
    grow = true,
    gui.row({
      pad = 4,
      gap = 4,
      gui.input({
        key = "filter",
        value = state.filter_value,
        placeholder = "Filter symbols",
        grow = true,
        mono = true,
        clear_on_submit = false,
        on_change = function(text)
          -- Typing fast filters once, after the last key.
          filter_timer:stop()
          if config.filter_debounce <= 0 then
            return M.set_filter(text, true)
          end
          filter_timer:start(config.filter_debounce, 0, vim.schedule_wrap(function()
            M.set_filter(text, true)
          end))
        end,
        on_submit = function(text)
          filter_timer:stop()
          M.set_filter(text, true)
        end,
      }),
      gui.button({
        icon = "crosshair",
        tooltip = "Follow cursor",
        pressed = state.follow,
        key = "F",
        on_click = function()
          M.toggle_follow()
        end,
      }),
      gui.button({
        icon = "arrow-down-wide-narrow",
        tooltip = "Sort by name",
        pressed = state.sort == "name",
        key = "s",
        on_click = function()
          M.toggle_sort()
        end,
      }),
      gui.button({
        icon = expanded and "chevrons-down-up" or "chevrons-up-down",
        tooltip = expanded and "Collapse all" or "Expand all",
        key = expanded and "W" or "E",
        disabled = not (state.syms and state.count > 0),
        on_click = function()
          if expanded then
            M.collapse_all()
          else
            M.expand_all()
          end
        end,
      }),
    }),
    sum and gui.row({ pad = 4, gui.text(sum, nil, { size = "small", wrap = false, grow = true }) }),
    body(),
  }))
  state.filter_value = nil
end

local function show_tree()
  tree:set(build_items())
  update_current()
end

---------------------------------------------------------------------------
-- Asking for symbols
---------------------------------------------------------------------------

local function cancel()
  local p = state.pending
  state.pending = nil
  if p and p.client and p.id then
    pcall(function()
      p.client:cancel_request(p.id)
    end)
  end
end

local function lsp_client(buf)
  local clients = vim.lsp.get_clients({ bufnr = buf, method = "textDocument/documentSymbol" })
  return clients[1]
end

local callable = { Function = true, Method = true, Constructor = true }

-- Leave out locals (data inside a function) and kinds the user doesn't
-- want; what's under a symbol left out moves up to its place.
local function prune(list, in_callable)
  local out, count = {}, 0
  local kinds = config.kinds and {}
  for _, k in ipairs(config.kinds or {}) do
    kinds[k] = true
  end
  local function walk(nodes, inside, into)
    for _, s in ipairs(nodes) do
      -- Inside a function only functions count: lua_ls also lists its
      -- locals and its `if` and `for` blocks.
      local hide = (inside and not config.locals and not callable[s.kind]) or (kinds and not kinds[s.kind])
      if hide then
        walk(s.children, inside, into)
      else
        local kids = {}
        walk(s.children, inside or callable[s.kind], kids)
        s.children = kids
        into[#into + 1] = s
        count = count + 1
      end
    end
  end
  walk(list, in_callable, out)
  return out, count
end

local function accept(buf, syms, count, source, client_name)
  if not config.locals or config.kinds then
    syms, count = prune(syms)
  end
  assign_keys(syms, "")
  cache[buf] = {
    tick = api.nvim_buf_get_changedtick(buf),
    syms = syms,
    count = count,
    source = source,
    client = client_name,
  }
  if buf ~= state.buf then
    return
  end
  state.loading = false
  state.error = nil
  state.none = nil
  -- A first answer, or the server's in place of Treesitter's: the rows are
  -- new, so show the mark even if its key is the same.
  local fresh = state.syms == nil or state.source ~= source
  state.syms, state.count, state.source, state.client = syms, count, source, client_name
  show_tree()
  if fresh then
    update_current(true)
  end
  render()
end

local function use_treesitter(buf, err)
  if config.treesitter then
    local syms, count = from_treesitter(buf)
    if syms then
      return accept(buf, syms, count, "treesitter")
    end
  end
  if buf ~= state.buf then
    return
  end
  state.loading = false
  if err then
    state.error = err
    state.syms = nil
  else
    state.none = "noprovider"
    state.syms = nil
  end
  tree:set({})
  render()
end

--- Ask again for the shown buffer's symbols.
function M.refresh(force)
  if not widget then
    return
  end
  if timer then
    timer:stop()
  end
  if not widget.visible then
    state.stale = true
    cancel()
    return
  end
  state.stale = false
  local buf = state.buf
  if not buf or not api.nvim_buf_is_valid(buf) then
    cancel()
    state.syms, state.none, state.error = nil, "nobuf", nil
    tree:set({})
    render()
    return
  end
  local c = cache[buf]
  if not force and c and c.tick == api.nvim_buf_get_changedtick(buf) and not state.pending then
    if state.syms ~= c.syms then
      state.syms, state.count, state.source, state.client = c.syms, c.count, c.source, c.client
      state.none, state.error = nil, nil
      show_tree()
      render()
    end
    return
  end
  cancel()
  state.gen = state.gen + 1
  local gen = state.gen
  local client = lsp_client(buf)
  if not client then
    return use_treesitter(buf)
  end
  if not state.syms then
    state.loading = true
    render()
  end
  local params = { textDocument = vim.lsp.util.make_text_document_params(buf) }
  local ok, id = client:request("textDocument/documentSymbol", params, function(err, result)
    if gen ~= state.gen then
      return -- a newer request, or a cancelled one
    end
    state.pending = nil
    if not api.nvim_buf_is_valid(buf) then
      return
    end
    if result == vim.NIL then
      result = nil -- the server answered null
    end
    if (err or result == nil) and state.source == "lsp" and state.syms and buf == state.buf then
      -- A failed refresh ("content modified" while typing, say): keep what
      -- the server said last; the next edit asks again.
      return
    end
    if err or result == nil then
      local msg = err and ("%s couldn't list symbols: %s"):format(client.name, err.message or tostring(err))
      return use_treesitter(buf, msg)
    end
    local syms, count = from_lsp(result, buf, client.offset_encoding)
    accept(buf, syms, count, "lsp", client.name)
  end, buf)
  if ok then
    state.pending = { client = client, id = id }
  else
    use_treesitter(buf, ("%s couldn't list symbols"):format(client.name))
  end
end

local function schedule_refresh(delay)
  if not widget or not widget.visible then
    state.stale = true
    return
  end
  timer:stop()
  timer:start(delay or config.debounce, 0, vim.schedule_wrap(function()
    M.refresh()
  end))
end

-- The editor moved to another window or buffer: show that buffer if it's
-- one we want, else keep showing the last one.
local function track(win)
  win = win or api.nvim_get_current_win()
  if not is_split(win) then
    return
  end
  local buf = api.nvim_win_get_buf(win)
  if not wanted_buf(buf) then
    return
  end
  state.win = win
  if buf == state.buf then
    return
  end
  cancel()
  state.gen = state.gen + 1
  state.buf = buf
  opened_by_buf[buf] = opened_by_buf[buf] or {}
  state.opened = opened_by_buf[buf]
  state.syms, state.error, state.none, state.loading = nil, nil, nil, false
  state.current = nil
  if tree then
    tree:set({})
    tree:set_current(nil)
  end
  if widget and widget.visible then
    M.refresh()
  else
    state.stale = true
  end
end

---------------------------------------------------------------------------
-- Actions
---------------------------------------------------------------------------

-- Put the cursor on a symbol's name in the editor. Returns the window.
local function goto_symbol(key)
  local s = state.by_key[key]
  if not s then
    return nil
  end
  local win = source_win()
  if not win then
    -- The buffer isn't in any window any more: show it in the editor's.
    for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
      if is_split(w) then
        win = w
        break
      end
    end
    if not win or not api.nvim_buf_is_valid(state.buf) then
      return nil
    end
    api.nvim_win_set_buf(win, state.buf)
  end
  api.nvim_set_current_win(win)
  local line_count = api.nvim_buf_line_count(state.buf)
  local row = math.min(s.sel[1] + 1, line_count)
  vim.cmd("normal! m'")
  pcall(api.nvim_win_set_cursor, win, { row, s.sel[2] })
  vim.cmd("normal! zv")
  if config.center then
    vim.cmd("normal! zz")
  end
  state.win = win
  return win
end

--- Go to the symbol with this (shown) key; focus = give the editor the
--- keyboard.
function M.jump(key, focus)
  if goto_symbol(key) and focus then
    gui.focus_editor()
  end
  update_current()
end

function M.references(key)
  if state.source ~= "lsp" then
    return
  end
  if goto_symbol(key) then
    gui.focus_editor()
    vim.lsp.buf.references()
  end
end

function M.rename(key)
  if state.source ~= "lsp" then
    return
  end
  if goto_symbol(key) then
    gui.focus_editor()
    vim.lsp.buf.rename()
  end
end

--- Filter the symbols by a fuzzy match on their names.
function M.set_filter(text, typed)
  text = text or ""
  if text == state.filter then
    return
  end
  state.filter = text
  if not typed then
    state.filter_value = text
  end
  show_tree()
  render()
end

function M.toggle_follow(on)
  if on == nil then
    on = not state.follow
  end
  state.follow = on
  update_current(true)
  render()
end

function M.toggle_sort(how)
  state.sort = how or (state.sort == "name" and "position" or "name")
  show_tree()
  render()
end

local function each_parent(fn)
  for key, s in pairs(state.by_key) do
    if #s.children > 0 then
      fn(key)
    end
  end
end

local function remember(key, open)
  if key:sub(1, 1) ~= "~" then
    state.opened[key] = open
  end
end

function M.collapse_all()
  each_parent(function(key)
    remember(key, false)
    tree:expand(key, false)
  end)
  render()
end

function M.expand_all()
  each_parent(function(key)
    remember(key, true)
    tree:expand(key, true)
  end)
  render()
end

---------------------------------------------------------------------------
-- Setup
---------------------------------------------------------------------------

--- For tests: the state and the tree model.
function M._state()
  return state, tree
end

--- For tests: the options in use (changes apply from the next refresh).
function M._config()
  return config
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    local _, moved = gpui.check_opts("gpui.outline.setup", config, opts, {
      sort = { "string", values = { "position", "name" } },
      expand = { "boolean", "number" },
      kinds = "table",
    }, RENAMED)
    opts = moved
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  state.follow = config.follow_cursor and true or false
  state.sort = config.sort == "name" and "name" or "position"
  timer = timer or vim.uv.new_timer()
  follow_timer = follow_timer or vim.uv.new_timer()
  filter_timer = filter_timer or vim.uv.new_timer()
  tree = gui.tree_model({
    -- The collapse/expand all button follows what's open.
    on_expand = function(args)
      remember(args.key, args.expanded)
      render()
    end,
  })
  widget = gui.widget({
    id = "outline",
    title = "Outline",
    icon = "list-tree",
    -- W and E work whichever of them the expand button shows.
    keys = {
      R = { function()
        M.refresh(true)
      end, desc = "Ask for the symbols again" },
      ["/"] = { function()
        vim.ui.input({ prompt = "Filter symbols", default = state.filter }, function(text)
          if text then
            M.set_filter(text)
          end
        end)
      end, desc = "Filter symbols" },
      W = { function()
        M.collapse_all()
      end, desc = "Collapse all" },
      E = { function()
        M.expand_all()
      end, desc = "Expand all" },
    },
    on_show = function()
      track()
      if state.stale then
        M.refresh()
      end
      update_current(true)
    end,
    on_hide = function()
      cancel()
      state.gen = state.gen + 1
      timer:stop()
      follow_timer:stop()
    end,
  })
  track()
  if not state.buf then
    state.none = "nobuf"
  end
  render()

  group = api.nvim_create_augroup("gpui.outline", { clear = true })
  api.nvim_create_autocmd({ "BufEnter", "WinEnter" }, {
    group = group,
    callback = function()
      -- After the window has its buffer (a BufEnter in a new split).
      vim.schedule(function()
        track()
      end)
    end,
  })
  api.nvim_create_autocmd("FileType", {
    group = group,
    callback = function(args)
      if args.buf == api.nvim_get_current_buf() then
        if args.buf == state.buf then
          if not wanted_buf(args.buf) then
            state.buf = nil
          end
          cache[args.buf] = nil
          schedule_refresh(0)
        else
          vim.schedule(function()
            track()
          end)
        end
      end
    end,
  })
  api.nvim_create_autocmd({ "LspAttach", "LspDetach" }, {
    group = group,
    callback = function(args)
      if args.buf == state.buf then
        cache[args.buf] = nil
        -- After the server has the buffer (didOpen goes out on attach).
        schedule_refresh(50)
      end
    end,
  })
  api.nvim_create_autocmd({ "TextChanged", "TextChangedI", "BufWritePost" }, {
    group = group,
    callback = function(args)
      if args.buf == state.buf then
        schedule_refresh(args.event == "BufWritePost" and 50 or nil)
      end
    end,
  })
  api.nvim_create_autocmd("BufWipeout", {
    group = group,
    callback = function(args)
      cache[args.buf] = nil
      opened_by_buf[args.buf] = nil
      if args.buf == state.buf then
        cancel()
        state.buf, state.syms, state.none = nil, nil, "nobuf"
        vim.schedule(function()
          track()
          if widget.visible then
            if not state.buf then
              tree:set({})
            end
            render()
          end
        end)
      end
    end,
  })
  api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI" }, {
    group = group,
    callback = function(args)
      if args.buf ~= state.buf or not widget.visible or not state.follow then
        return
      end
      local win = api.nvim_get_current_win()
      if is_split(win) then
        state.win = win
      end
      follow_timer:stop()
      follow_timer:start(config.cursor_debounce, 0, vim.schedule_wrap(function()
        update_current()
      end))
    end,
  })

  require("gpui.panel_command")("Outline", {
    widget = widget,
    subs = {
      focus = function()
        widget:focus()
      end,
      show = function()
        widget:show()
      end,
      follow = function()
        M.toggle_follow()
      end,
      sort = function()
        M.toggle_sort()
      end,
      refresh = function()
        M.refresh(true)
      end,
    },
    desc = "Outline panel: focus it, or show, follow, sort, refresh, toggle, close",
  })
end

return M
