-- A Problems panel, like VS Code's: the diagnostics of every buffer, from
-- any source (language servers, linters, or a plugin's own namespace),
-- grouped by file. Filter by severity or to the current file; Enter goes to
-- the problem in the editor. The status bar counts errors and warnings
-- and shows or hides the panel.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api
local sev = vim.diagnostic.severity

local config = {
  -- Wait this long (ms) after diagnostics change before redrawing; servers
  -- send them in bursts as you type.
  debounce = 100,
  -- Moving through the problems (j/k, a click) moves the editor's cursor
  -- to each one, keeping the keyboard in the panel. Enter also gives the
  -- editor the keyboard.
  jump_on_select = true,
  -- Mark the problem under the editor's cursor in the panel, this long (ms)
  -- after the cursor stops.
  cursor_debounce = 150,
  -- The severity filter at startup: "all", "error", "warn" or "info"
  -- (info and hints).
  severity = "all",
  -- Show only the current file's problems at startup.
  current_file = false,
  -- The status bar item with the error and warning counts (false for
  -- none), and where it goes.
  status = true,
}

local gui -- require("neovim_gpui")
local widget
local tree -- tree model
local status -- status item: error and warning counts
local timer
local stale = true -- the tree is out of date (changed while hidden)
local cur_buf -- the editor's current file buffer, for the "Current file" filter
local state = {
  filter = "all",
  current_file = false,
  counts = {}, -- severity -> count, in the panel's scope (all or the current file)
  shown = 0, -- problems in the tree after filtering
  files = {}, -- keys of the file rows, in order
  lsp_clients = 0,
  spots = {}, -- buf -> { { d, key } } of the problems in the tree
  -- The jump back to where the editor was is in the jumplist for this
  -- browse (cleared when the keyboard leaves the panel).
  marked = false,
}

-- How each severity looks.
local look = {
  [sev.ERROR] = { icon = "circle-x", hl = "gui.error", one = "error", many = "errors" },
  [sev.WARN] = { icon = "triangle-alert", hl = "gui.warn", one = "warning", many = "warnings" },
  [sev.INFO] = { icon = "info", hl = "gui.info", one = "info", many = "info" },
  [sev.HINT] = { icon = "circle-dot", hl = "gui.muted", one = "hint", many = "hints" },
}

local function plural(n, l)
  return n .. " " .. (n == 1 and l.one or l.many)
end

-- Which severities a filter lets through.
local filters = {
  all = { [sev.ERROR] = true, [sev.WARN] = true, [sev.INFO] = true, [sev.HINT] = true },
  error = { [sev.ERROR] = true },
  warn = { [sev.WARN] = true },
  info = { [sev.INFO] = true, [sev.HINT] = true },
}

-- File icons: nvim-web-devicons if it's installed, else a plain file.
local devicons_ok, devicons = pcall(require, "nvim-web-devicons")
local function file_icon(name)
  if devicons_ok and name ~= "" then
    local icon, hl = devicons.get_icon(vim.fs.basename(name), vim.fn.fnamemodify(name, ":e"), { default = true })
    if icon then
      return icon, hl
    end
  end
  return "file", nil
end

local function is_split(win)
  return require("neovim_gpui").is_normal_win(win)
end

-- The window to show a problem in: the current one if it's an editor
-- split, else the first split of the tab page.
local function editor_win()
  local win = api.nvim_get_current_win()
  if is_split(win) then
    return win
  end
  for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
    if is_split(w) then
      return w
    end
  end
end

local function is_file_buf(buf)
  return api.nvim_buf_is_valid(buf) and vim.bo[buf].buftype == ""
end

local function buf_label(buf)
  local name = api.nvim_buf_get_name(buf)
  if name == "" then
    return "[No Name]", "", name
  end
  local rel = vim.fn.fnamemodify(name, ":~:.")
  local dir = vim.fs.dirname(rel)
  return vim.fs.basename(rel), (dir ~= "." and dir or ""), name
end

-- A diagnostic's source ("rustc", without lua_ls's trailing full stop) and
-- code ("E0308"), either of which may be missing.
local function source_of(d)
  local src = d.source and tostring(d.source):gsub("%.$", "") or ""
  local code = (d.code ~= nil and d.code ~= vim.NIL) and tostring(d.code) or ""
  return src, code
end

-- The two as plain text, and as the row's desc (the code in the editor's
-- font: it's an identifier you might search for).
local function source_text(src, code)
  return vim.trim(src .. " " .. code)
end

local function source_desc(src, code)
  if src == "" and code == "" then
    return nil
  end
  local out = {}
  if src ~= "" then
    out[#out + 1] = { src }
  end
  if code ~= "" then
    out[#out + 1] = { (src ~= "" and " " or "") }
    out[#out + 1] = { code, mono = true }
  end
  return out
end

local function count_badge(counts)
  local out = {}
  for s = sev.ERROR, sev.HINT do
    local n = counts[s] or 0
    if n > 0 then
      if #out > 0 then
        out[#out + 1] = { "  " }
      end
      out[#out + 1] = gui.dot(look[s].hl, { tooltip = plural(n, look[s]) })
      out[#out + 1] = { " " .. n }
    end
  end
  return out
end

---------------------------------------------------------------------------
-- Building the tree
---------------------------------------------------------------------------

-- The problems in the panel's scope, by buffer, sorted by position.
local function collect()
  local scope = state.current_file and cur_buf or nil
  if state.current_file and not scope then
    return {}, {}
  end
  local all = vim.diagnostic.get(scope)
  local by_buf, counts = {}, {}
  for _, d in ipairs(all) do
    if api.nvim_buf_is_valid(d.bufnr) then
      counts[d.severity] = (counts[d.severity] or 0) + 1
      if filters[state.filter][d.severity] then
        by_buf[d.bufnr] = by_buf[d.bufnr] or {}
        table.insert(by_buf[d.bufnr], d)
      end
    end
  end
  for _, list in pairs(by_buf) do
    table.sort(list, function(a, b)
      if a.lnum ~= b.lnum then
        return a.lnum < b.lnum
      end
      if a.col ~= b.col then
        return a.col < b.col
      end
      if a.severity ~= b.severity then
        return a.severity < b.severity
      end
      return (a.message or "") < (b.message or "")
    end)
  end
  return by_buf, counts
end

local function can_fix(buf)
  return api.nvim_buf_is_loaded(buf) and #vim.lsp.get_clients({ bufnr = buf, method = "textDocument/codeAction" }) > 0
end

-- A problem's key leaves out its position, so it stays the same (and stays
-- selected) when lines are added above it.
local function diag_items(buf, list)
  local seen = {}
  local fix = can_fix(buf)
  local items = {}
  for _, d in ipairs(list) do
    local id = table.concat({ buf, d.namespace or 0, d.severity, (d.message or ""):sub(1, 200) }, "\31")
    seen[id] = (seen[id] or 0) + 1
    local pos = ("%d:%d"):format(d.lnum + 1, d.col + 1)
    local src, code = source_of(d)
    local src_text = source_text(src, code)
    local l = look[d.severity] or look[sev.INFO]
    local key = "d\31" .. id .. "\31" .. seen[id]
    -- For the "current" mark: where this problem is.
    state.spots[buf] = state.spots[buf] or {}
    table.insert(state.spots[buf], { d = d, key = key })
    items[#items + 1] = {
      key = key,
      -- The whole message, wrapped: rustc's and others' run to several lines.
      text = vim.trim(d.message or ""),
      wrap = true,
      icon = l.icon,
      icon_hl = l.hl,
      desc = source_desc(src, code),
      badge = { { pos, "gui.muted", mono = true } },
      tooltip = l.one:gsub("^%l", string.upper) .. (src_text ~= "" and (" from " .. src_text) or "") .. " at line " .. (d.lnum + 1) .. ", column " .. (d.col + 1),
      actions = fix and { "fix", "copy" } or { "copy" },
      kind = "diag",
      buf = buf,
      diag = d,
    }
  end
  return items
end

local function build()
  state.spots = {}
  local by_buf, counts = collect()
  local bufs = vim.tbl_keys(by_buf)
  local labels = {}
  for _, b in ipairs(bufs) do
    labels[b] = { buf_label(b) }
  end
  table.sort(bufs, function(a, b)
    local pa = labels[a][2] .. "/" .. labels[a][1]
    local pb = labels[b][2] .. "/" .. labels[b][1]
    if pa ~= pb then
      return pa < pb
    end
    return a < b
  end)
  local items, keys, shown = {}, {}, 0
  for _, b in ipairs(bufs) do
    local name, dir, full = unpack(labels[b])
    local file_counts = {}
    for _, d in ipairs(by_buf[b]) do
      file_counts[d.severity] = (file_counts[d.severity] or 0) + 1
    end
    local icon, icon_hl = file_icon(full)
    local children = diag_items(b, by_buf[b])
    shown = shown + #children
    local key = "f\31" .. b
    keys[#keys + 1] = key
    items[#items + 1] = {
      key = key,
      text = name,
      icon = icon,
      icon_hl = icon_hl,
      desc = dir ~= "" and dir or nil,
      badge = count_badge(file_counts),
      tooltip = full ~= "" and vim.fn.fnamemodify(full, ":~") or ("Buffer " .. b),
      expanded = true,
      children = children,
      actions = {},
      kind = "file",
      buf = b,
    }
  end
  return items, keys, shown, counts
end

---------------------------------------------------------------------------
-- Going to a problem
---------------------------------------------------------------------------

-- Show a problem in the editor. With `focus`, the editor gets the keyboard.
local function jump(item, focus)
  if not item or not item.buf or not api.nvim_buf_is_valid(item.buf) then
    return
  end
  local d = item.diag
  if not d then
    -- A file row: its first problem.
    local kids = item.children or {}
    if kids[1] then
      return jump(kids[1], focus)
    end
  end
  local win = editor_win()
  if not win then
    return
  end
  api.nvim_set_current_win(win)
  -- One jump per browse, from where the editor was before it, so Ctrl+O
  -- comes back there and not to each row passed with jump_on_select.
  if d and not state.marked then
    state.marked = true
    vim.cmd("normal! m'")
  end
  if api.nvim_win_get_buf(win) ~= item.buf then
    -- keepjumps: switching buffers records a jump, and the browse has one.
    vim.cmd("keepjumps buffer " .. item.buf)
  end
  if d then
    local last = api.nvim_buf_line_count(item.buf)
    local row = math.max(1, math.min(d.lnum + 1, last))
    local text = api.nvim_buf_get_lines(item.buf, row - 1, row, false)[1] or ""
    local col = math.max(0, math.min(d.col, #text))
    pcall(api.nvim_win_set_cursor, win, { row, col })
    state.jumped = { buf = item.buf, row = row, col = col, key = item.key }
    api.nvim_win_call(win, function()
      vim.cmd("normal! zv")
      local top, bot = vim.fn.line("w0"), vim.fn.line("w$")
      if row < top or row > bot then
        vim.cmd("normal! zz")
      end
    end)
  end
  if focus then
    gui.focus_editor()
  end
end

-- Ask the language server for fixes for this problem (a code action with
-- its range and the diagnostic as context).
local function quick_fix(item)
  local d = item and item.diag
  if not d then
    return
  end
  jump(item, true)
  if not can_fix(item.buf) then
    say("Problems", "No language server can fix problems in this file", vim.log.levels.WARN)
    return
  end
  local last = api.nvim_buf_line_count(item.buf)
  local function clamp(row, col)
    row = math.max(1, math.min(row, last))
    local text = api.nvim_buf_get_lines(item.buf, row - 1, row, false)[1] or ""
    return { row, math.max(0, math.min(col, math.max(#text - 1, 0))) }
  end
  local end_lnum = d.end_lnum or d.lnum
  local end_col = d.end_col or d.col
  -- The range's end is inclusive here.
  if end_lnum == d.lnum then
    end_col = math.max(d.col, end_col - 1)
  else
    end_col = math.max(0, end_col - 1)
  end
  vim.lsp.buf.code_action({
    context = { diagnostics = vim.lsp.diagnostic.from({ d }) },
    range = { start = clamp(d.lnum + 1, d.col), ["end"] = clamp(end_lnum + 1, end_col) },
  })
end

local function copy(text)
  if vim.fn.has("clipboard") == 1 then
    vim.fn.setreg("+", text)
  end
  vim.fn.setreg('"', text)
end

local function copy_message(item)
  local d = item and item.diag
  if not d then
    return
  end
  copy(vim.trim(d.message or ""))
end

---------------------------------------------------------------------------
-- The panel
---------------------------------------------------------------------------

local render

-- Rebuild the tree from vim.diagnostic (only while the panel shows).
-- The problem under the editor's cursor: on the cursor's line, the last
-- one starting at or before the cursor (else the line's first).
local function problem_at_cursor()
  local win = api.nvim_get_current_win()
  if not is_split(win) then
    return nil, false
  end
  local buf = api.nvim_win_get_buf(win)
  local spots = state.spots[buf]
  if not spots then
    return nil, true
  end
  local row, col = unpack(api.nvim_win_get_cursor(win))
  -- Several problems at one spot: the one we just went to, if it's there.
  local j = state.jumped
  if j and j.buf == buf and j.row == row and j.col == col then
    for _, sp in ipairs(spots) do
      if sp.key == j.key then
        return j.key, true
      end
    end
  end
  local best, first
  for _, sp in ipairs(spots) do
    local d = sp.d
    if row - 1 >= d.lnum and row - 1 <= (d.end_lnum or d.lnum) then
      first = first or sp.key
      if d.lnum < row - 1 or d.col <= col then
        best = sp.key
      end
    end
  end
  return best or first, true
end

-- Mark it as current in the tree. It never moves the selection; the view
-- scrolls just enough to show it when it changes.
local function follow_cursor()
  if not tree or not widget or not widget.visible then
    return
  end
  local key, in_editor = problem_at_cursor()
  if not in_editor then
    return -- the cursor is in a panel's own window: keep the mark
  end
  if key ~= tree:current() then
    tree:set_current(key, key and { scroll = true } or nil)
  end
end

local function rebuild()
  if not widget or not widget.visible then
    stale = true
    return
  end
  stale = false
  local items, keys, shown, counts = build()
  state.files, state.shown, state.counts = keys, shown, counts
  state.lsp_clients = #vim.lsp.get_clients()
  tree:set(items)
  render()
  follow_cursor()
end

-- The count on the panel's dock tab, sent only when it changes.
local tab_badge = {}
local function set_badge(badge, hl)
  if widget and (tab_badge[1] ~= badge or tab_badge[2] ~= hl) then
    tab_badge = { badge, hl }
    widget:update({ badge = badge or false, badge_hl = hl or false })
  end
end

local function update_status()
  local c = vim.diagnostic.count(nil)
  local e, w = c[sev.ERROR] or 0, c[sev.WARN] or 0
  -- Like VS Code: the errors on the tab, else the warnings.
  if e > 0 then
    set_badge(e, "gui.error")
  elseif w > 0 then
    set_badge(w, "gui.warn")
  else
    set_badge(nil)
  end
  if not status then
    return
  end
  local other = (c[sev.INFO] or 0) + (c[sev.HINT] or 0)
  local tip
  if e + w + other == 0 then
    tip = "No problems"
  else
    local parts = {}
    for s = sev.ERROR, sev.HINT do
      if (c[s] or 0) > 0 then
        parts[#parts + 1] = plural(c[s], look[s])
      end
    end
    tip = table.concat(parts, ", ")
  end
  tip = tip .. "\nClick to " .. ((widget and widget.visible) and "hide" or "show") .. " Problems"
  -- One item like VS Code's: an icon for errors and one for warnings, each
  -- with its count. Zeros are muted.
  local function part(n, l)
    local active = n > 0
    return gui.icon(l.icon, active and l.hl or "gui.muted", { tooltip = plural(n, l) }),
      { " " .. n, (not active) and "gui.muted" or nil }
  end
  local ei, en = part(e, look[sev.ERROR])
  local wi, wn = part(w, look[sev.WARN])
  status:set({
    text = { ei, en, { "  " }, wi, wn },
    tooltip = tip,
    on_click = function()
      M.toggle()
    end,
  })
end

-- Diagnostics changed: count now-ish, rebuild the tree once they settle.
local function schedule()
  timer = timer or vim.uv.new_timer()
  timer:stop()
  timer:start(config.debounce, 0, function()
    vim.schedule(function()
      update_status()
      rebuild()
    end)
  end)
end

M.refresh = schedule

local function set_filter(value)
  state.filter = filters[value] and value or "all"
  rebuild()
end

local function toggle_current_file()
  state.current_file = not state.current_file
  rebuild()
end

local function any_expanded()
  for _, key in ipairs(state.files) do
    if tree:is_expanded(key) then
      return true
    end
  end
  return false
end

local function collapse_or_expand()
  local open = not any_expanded()
  for _, key in ipairs(state.files) do
    tree:expand(key, open)
  end
  render()
end

local function filter_select()
  local c = state.counts
  local total = 0
  for _, n in pairs(c) do
    total = total + n
  end
  local function label(name, n)
    return n > 0 and (name .. " " .. n) or name
  end
  return gui.select({
    segmented = true,
    value = state.filter,
    key = "f",
    tooltip = "Show problems of a severity",
    items = {
      { value = "all", label = label("All", total), tooltip = "Every problem" },
      { value = "error", label = label("Errors", c[sev.ERROR] or 0), tooltip = "Errors only" },
      { value = "warn", label = label("Warnings", c[sev.WARN] or 0), tooltip = "Warnings only" },
      { value = "info", label = label("Info", (c[sev.INFO] or 0) + (c[sev.HINT] or 0)), tooltip = "Information and hints" },
    },
    on_change = set_filter,
  })
end

local function empty_state()
  local what
  if state.filter == "error" then
    what = "No errors"
  elseif state.filter == "warn" then
    what = "No warnings"
  elseif state.filter == "info" then
    what = "No info or hints"
  else
    what = "No problems"
  end
  if state.current_file then
    what = what .. (cur_buf and " in this file" or ": open a file to see its problems")
  elseif state.filter == "all" then
    what = what .. " in the open files"
  end
  return gui.col({
    grow = true,
    align = "center",
    justify = "center",
    gap = 6,
    pad = 16,
    gui.icon(state.filter == "all" and "circle-check" or "list-filter", "gui.muted"),
    gui.text(what, "gui.muted"),
  })
end

render = function()
  if not widget then
    return
  end
  local expanded = any_expanded()
  widget:set(gui.col({
    grow = true,
    gui.row({
      pad = 4,
      gap = 6,
      wrap = true,
      filter_select(),
      -- Together, so a narrow dock wraps them as one and the expand button
      -- doesn't sit alone on a line.
      gui.row({
        gap = 6,
        gui.button({
          label = "Current file",
          icon = "file",
          pressed = state.current_file,
          key = "c",
          tooltip = "Show only the current file's problems",
          on_click = toggle_current_file,
        }),
        gui.button({
          icon = expanded and "chevrons-down-up" or "chevrons-up-down",
          tooltip = expanded and "Collapse all" or "Expand all",
          key = "W",
          disabled = #state.files == 0,
          on_click = collapse_or_expand,
        }),
      }),
    }),
    state.lsp_clients == 0 and gui.row({
      pad = 4,
      gap = 6,
      gui.icon("unplug", "gui.muted"),
      gui.text("No language servers are running: only other sources report here", "gui.muted", { size = "small", wrap = false, grow = true }),
    }),
    state.shown == 0 and empty_state() or gui.tree({
      model = tree,
      grow = true,
      on_select = function(args)
        if config.jump_on_select and args.item and args.item.kind == "diag" then
          jump(args.item, false)
        end
      end,
      on_open = function(args)
        jump(args.item, args.via == "key")
      end,
      row_actions = {
        { id = "fix", icon = "lightbulb", label = "Quick fix", key = "a", on_click = function(a) quick_fix(a.item) end },
        { id = "copy", icon = "copy", label = "Copy message", key = "y", on_click = function(a) copy_message(a.item) end },
      },
      menu = function(args)
        local item = args.item
        if not item then
          return {}
        end
        if item.kind == "file" then
          local name = api.nvim_buf_get_name(item.buf)
          return {
            { label = "Open file", icon = "file", on_click = function(a) jump(a.item, true) end },
            { label = "Copy path", icon = "copy", disabled = name == "", on_click = function() copy(name) end },
          }
        end
        return {
          { label = "Go to problem", icon = "arrow-right", on_click = function(a) jump(a.item, true) end },
          { label = "Quick fix", icon = "lightbulb", key = "a", disabled = not can_fix(item.buf), on_click = function(a) quick_fix(a.item) end },
          { label = "Copy message", icon = "copy", key = "y", on_click = function(a) copy_message(a.item) end },
          {
            label = "Copy with location",
            icon = "clipboard-copy",
            on_click = function(a)
              local d = a.item.diag
              local name = vim.fn.fnamemodify(api.nvim_buf_get_name(a.item.buf), ":.")
              copy(("%s:%d:%d: %s"):format(name, d.lnum + 1, d.col + 1, vim.trim(d.message or "")))
            end,
          },
        }
      end,
    }),
  }))
end

---------------------------------------------------------------------------
-- Setup
---------------------------------------------------------------------------

--- Show the panel and give it the keyboard.
function M.focus()
  if widget then
    widget:focus()
  end
end

--- Show the panel, or hide it if it's showing.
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
  return state, tree
end

local function track_buffer(buf)
  if is_file_buf(buf) and is_split(api.nvim_get_current_win()) and cur_buf ~= buf then
    cur_buf = buf
    if state.current_file then
      rebuild()
    end
  end
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.problems.setup", config, opts, { severity = { "string", values = { "all", "error", "warn", "info" } } })
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok or not vim.g.neovim_gpui_running then
    return
  end
  gui = mod
  state.filter = filters[config.severity] and config.severity or "all"
  state.current_file = config.current_file and true or false
  tree = gui.tree_model()
  widget = gui.widget({
    id = "problems",
    title = "Problems",
    icon = "circle-alert",
    on_show = function()
      update_status()
      if stale then
        rebuild()
      end
    end,
    on_hide = function()
      update_status()
    end,
    on_blur = function()
      state.marked = false
    end,
  })
  if config.status then
    status = gui.status_item({ id = "problems" })
  end
  local cur = api.nvim_get_current_buf()
  if is_file_buf(cur) then
    cur_buf = cur
  end
  render()
  update_status()

  local group = api.nvim_create_augroup("gpui.problems", { clear = true })
  api.nvim_create_autocmd("DiagnosticChanged", { group = group, callback = schedule })
  -- Buffers going away or being renamed, and servers coming and going (the
  -- "no language servers" note, which rows can be fixed).
  api.nvim_create_autocmd({ "BufWipeout", "BufFilePost", "LspAttach", "LspDetach" }, {
    group = group,
    callback = schedule,
  })
  api.nvim_create_autocmd("BufEnter", {
    group = group,
    callback = function(args)
      track_buffer(args.buf)
    end,
  })
  -- The problem under the cursor, once the cursor rests a moment.
  local cursor_timer = vim.uv.new_timer()
  api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI", "BufEnter" }, {
    group = group,
    callback = function()
      if not widget.visible then
        return
      end
      cursor_timer:stop()
      cursor_timer:start(config.cursor_debounce, 0, vim.schedule_wrap(follow_cursor))
    end,
  })

  local subs = {
    toggle = M.toggle,
    current = function()
      toggle_current_file()
    end,
  }
  for name in pairs(filters) do
    subs[name] = function()
      set_filter(name)
      widget:focus()
    end
  end
  require("gpui.panel_command")("Problems", {
    widget = widget,
    subs = subs,
    desc = "Problems panel: focus it, or toggle, close, current, all, error, warn, info",
  })
  schedule()
end

return M
