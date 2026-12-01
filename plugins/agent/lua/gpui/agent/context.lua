-- What the agent is told about the editor: a short summary sent with each
-- prompt, and the longer answers the Neovim tools give (see tools.lua).

local M = {}

local severities = { "error", "warning", "info", "hint" }

function M.short(path)
  if not path or path == "" then
    return "[No Name]"
  end
  return vim.fn.fnamemodify(path, ":~:.")
end

-- A file buffer the agent can make sense of: a name, and an ordinary buftype.
local function is_file(buf)
  return vim.api.nvim_buf_is_valid(buf)
    and vim.bo[buf].buftype == ""
    and vim.api.nvim_buf_get_name(buf) ~= ""
end

local function buf_label(buf)
  if not vim.api.nvim_buf_is_valid(buf) then
    return "?"
  end
  local bt = vim.bo[buf].buftype
  local name = vim.api.nvim_buf_get_name(buf)
  if bt == "terminal" then
    return "terminal"
  elseif bt == "help" then
    return "help: " .. vim.fn.fnamemodify(name, ":t")
  elseif bt ~= "" then
    return (vim.bo[buf].filetype ~= "" and vim.bo[buf].filetype or bt)
  end
  return M.short(name)
end

-- Counts of diagnostics by severity, as "2 errors, 1 warning".
local function counts(buf)
  local n = { 0, 0, 0, 0 }
  for _, d in ipairs(vim.diagnostic.get(buf)) do
    n[d.severity] = (n[d.severity] or 0) + 1
  end
  local parts = {}
  for i, c in ipairs(n) do
    if c > 0 then
      table.insert(parts, ("%d %s%s"):format(c, severities[i], c == 1 and "" or "s"))
    end
  end
  return table.concat(parts, ", ")
end

--- The visual selection, while in visual mode: { buf, first, last } (lines,
--- 1-based) or nil.
function M.selection()
  local mode = vim.api.nvim_get_mode().mode
  if not mode:match("^[vV\22]") then
    return nil
  end
  local a, b = vim.fn.getpos("v"), vim.fn.getpos(".")
  local first, last = math.min(a[2], b[2]), math.max(a[2], b[2])
  return { buf = vim.api.nvim_get_current_buf(), first = first, last = last }
end

-- The editor windows of a tab page (not floats), in layout order.
local function splits(tab)
  local out = {}
  for _, win in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
    if vim.api.nvim_win_get_config(win).relative == "" then
      table.insert(out, win)
    end
  end
  return out
end

local function describe_tab(tab, lines, indent)
  local cur = vim.api.nvim_get_current_win()
  for _, win in ipairs(splits(tab)) do
    local buf = vim.api.nvim_win_get_buf(win)
    local flags = {}
    if win == cur then
      table.insert(flags, "focused")
    end
    if vim.bo[buf].modified then
      table.insert(flags, "unsaved")
    end
    local line = indent .. "- " .. buf_label(buf)
    if #flags > 0 then
      line = line .. " (" .. table.concat(flags, ", ") .. ")"
    end
    local tabs = vim.w[win].neovim_gpui_tabs
    if type(tabs) == "table" and #tabs > 1 then
      local others = {}
      for _, b in ipairs(tabs) do
        if b ~= buf and vim.api.nvim_buf_is_valid(b) then
          table.insert(others, buf_label(b) .. (vim.bo[b].modified and " (unsaved)" or ""))
        end
      end
      if #others > 0 then
        line = line .. "; other tabs: " .. table.concat(others, ", ")
      end
    end
    table.insert(lines, line)
  end
end

--- Directories other than the working directory that tab pages or windows
--- use (:tcd, :lcd), for `additionalDirectories`.
function M.extra_dirs()
  local cwd = vim.fn.getcwd(-1, -1)
  local seen, out = { [cwd] = true }, {}
  for _, tab in ipairs(vim.api.nvim_list_tabpages()) do
    local tabnr = vim.api.nvim_tabpage_get_number(tab)
    local dirs = { vim.fn.getcwd(-1, tabnr) }
    for _, win in ipairs(splits(tab)) do
      table.insert(dirs, vim.fn.getcwd(win))
    end
    for _, d in ipairs(dirs) do
      if not seen[d] then
        seen[d] = true
        table.insert(out, d)
      end
    end
  end
  return out
end

--- The editor's state as text. opts.all_tabs: describe every tab page, not
--- just the current one. opts.selection: a selection from M.selection().
function M.summary(opts)
  opts = opts or {}
  local lines = {}
  local function add(s)
    table.insert(lines, s)
  end
  add("Working directory: " .. vim.fn.fnamemodify(vim.fn.getcwd(), ":~"))

  local buf = vim.api.nvim_get_current_buf()
  if is_file(buf) then
    local pos = vim.api.nvim_win_get_cursor(0)
    local ft = vim.bo[buf].filetype
    add(("Current file: %s, line %d, column %d%s"):format(
      M.short(vim.api.nvim_buf_get_name(buf)),
      pos[1],
      pos[2] + 1,
      ft ~= "" and (" (" .. ft .. ")") or ""
    ))
  else
    add("Current window: " .. buf_label(buf))
  end
  local sel = opts.selection
  if sel and vim.api.nvim_buf_is_valid(sel.buf) then
    add(("Selected: lines %d-%d of %s"):format(sel.first, sel.last, buf_label(sel.buf)))
  end

  local tabs = vim.api.nvim_list_tabpages()
  if opts.all_tabs and #tabs > 1 then
    local current = vim.api.nvim_get_current_tabpage()
    for _, tab in ipairs(tabs) do
      add(("Tab page %d%s:"):format(vim.api.nvim_tabpage_get_number(tab), tab == current and " (current)" or ""))
      describe_tab(tab, lines, "  ")
    end
  else
    add(#tabs > 1 and ("Splits (tab page %d of %d):"):format(vim.fn.tabpagenr(), #tabs) or "Splits:")
    describe_tab(0, lines, "  ")
  end

  -- Unsaved changes anywhere, and diagnostics and language servers for the
  -- loaded files.
  local unsaved, diags, servers = {}, {}, {}
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(b) and is_file(b) then
      local name = M.short(vim.api.nvim_buf_get_name(b))
      if vim.bo[b].modified then
        table.insert(unsaved, name)
      end
      local c = counts(b)
      if c ~= "" then
        table.insert(diags, name .. ": " .. c)
      end
      for _, client in ipairs(vim.lsp.get_clients({ bufnr = b })) do
        servers[client.name] = true
      end
    end
  end
  if #unsaved > 0 then
    add("Unsaved changes in: " .. table.concat(unsaved, ", ")
      .. " (reading these files through the client gives the editor's text, not what is on disk)")
  end
  if #diags > 0 then
    add("Diagnostics:")
    for _, d in ipairs(diags) do
      add("  - " .. d)
    end
  end
  local names = vim.tbl_keys(servers)
  table.sort(names)
  if #names > 0 then
    add("Language servers: " .. table.concat(names, ", "))
  end
  return table.concat(lines, "\n")
end

---------------------------------------------------------------------------
-- Longer answers, for the tools
---------------------------------------------------------------------------

--- Diagnostics as lines "path:line:col: severity: message [source]". `buf`
--- nil means every loaded buffer.
function M.diagnostics(buf, min_severity)
  local opts = min_severity and { severity = { min = min_severity } } or nil
  local list = vim.diagnostic.get(buf, opts)
  table.sort(list, function(a, b)
    if a.bufnr ~= b.bufnr then
      return a.bufnr < b.bufnr
    elseif a.lnum ~= b.lnum then
      return a.lnum < b.lnum
    end
    return a.severity < b.severity
  end)
  local out = {}
  for _, d in ipairs(list) do
    local src = d.source and (" [" .. d.source .. (d.code and (" " .. tostring(d.code)) or "") .. "]") or ""
    table.insert(out, ("%s:%d:%d: %s: %s%s"):format(
      M.short(vim.api.nvim_buf_get_name(d.bufnr)),
      d.lnum + 1,
      d.col + 1,
      severities[d.severity] or "?",
      (d.message or ""):gsub("\n", " "),
      src
    ))
  end
  return out
end

return M
