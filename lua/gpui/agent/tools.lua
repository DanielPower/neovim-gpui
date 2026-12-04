-- The Neovim tools the agent can call, through the MCP server in
-- mcp_bridge.lua. The bridge runs these in this Neovim over its RPC socket:
-- `list()` gives the MCP tool definitions (as JSON) and `call(name, args)`
-- the result of one call (as JSON).
--
-- None of them edits text or runs commands: edits go through the agent's
-- own tools and the panel's permission prompts.

local context = require("gpui.agent.context")

local M = {}

local LSP_TIMEOUT = 5000 -- ms to wait for a language server

local function obj(props, required)
  return { type = "object", properties = props or vim.empty_dict(), required = required }
end

local path_prop = { type = "string", description = "File path, absolute or relative to the working directory" }
local pos_props = {
  path = path_prop,
  line = { type = "integer", description = "1-based line" },
  column = { type = "integer", description = "1-based column (byte offset in the line)" },
}

local defs = {
  {
    name = "editor_state",
    description = "The editor's state: working directory, current file and cursor, the visual selection, "
      .. "the splits and the buffer tabs open in each, which buffers have unsaved changes, diagnostic "
      .. "counts and the language servers running.",
    inputSchema = obj({
      all_tabs = { type = "boolean", description = "Describe every tab page, not only the current one" },
    }),
  },
  {
    name = "diagnostics",
    description = "Diagnostics (errors, warnings, ...) from language servers and linters, for one file or "
      .. "every file open in the editor. Faster and more current than running a compiler.",
    inputSchema = obj({
      path = { type = "string", description = "Only this file (it is opened in the background if needed)" },
      severity = {
        type = "string",
        enum = { "error", "warning", "info", "hint" },
        description = "Only this severity and worse",
      },
    }),
  },
  {
    name = "document_symbols",
    description = "The symbols (functions, types, ...) a file defines, with their lines, from its language server.",
    inputSchema = obj({ path = path_prop }, { "path" }),
  },
  {
    name = "workspace_symbols",
    description = "Find symbols by name across the project, through the running language servers.",
    inputSchema = obj({ query = { type = "string" } }, { "query" }),
  },
  {
    name = "definition",
    description = "Where the symbol at a position is defined, from the language server.",
    inputSchema = obj(pos_props, { "path", "line", "column" }),
  },
  {
    name = "references",
    description = "Every reference to the symbol at a position, from the language server.",
    inputSchema = obj(pos_props, { "path", "line", "column" }),
  },
  {
    name = "hover",
    description = "The language server's hover documentation (type and docs) for the symbol at a position.",
    inputSchema = obj(pos_props, { "path", "line", "column" }),
  },
  {
    name = "quickfix",
    description = "The quickfix list and the current window's location list, such as search or build results "
      .. "the user collected.",
    inputSchema = obj(),
  },
  {
    name = "open_file",
    description = "Show the user a file in the editor, optionally at a line. Use it to point at something; "
      .. "it doesn't change the file.",
    inputSchema = obj({ path = path_prop, line = { type = "integer" } }, { "path" }),
  },
}

---------------------------------------------------------------------------

local function err(msg)
  error({ tool_error = msg }, 0)
end

-- The thread's working directory, for relative paths (a worktree thread's
-- isn't necessarily the editor's), set for the length of a call.
local base

local function abs(path)
  if type(path) ~= "string" or path == "" then
    err("path is required")
  end
  if vim.startswith(path, "file://") then
    path = vim.uri_to_fname(path)
  end
  if base and not vim.startswith(path, "/") and not path:match("^~") then
    path = base .. "/" .. path
  end
  return vim.fs.normalize(vim.fn.fnamemodify(path, ":p"))
end

-- A loaded buffer for `path`, loading it unlisted (and in the background)
-- if needed, so language servers can attach.
local function buffer_for(path)
  path = abs(path)
  local buf = vim.fn.bufnr(path)
  if buf ~= -1 and vim.api.nvim_buf_is_loaded(buf) then
    return buf, false
  end
  if vim.fn.filereadable(path) == 0 then
    err("No such file: " .. path)
  end
  local fresh = buf == -1
  buf = vim.fn.bufadd(path)
  if fresh then
    vim.bo[buf].buflisted = false
  end
  vim.fn.bufload(buf)
  -- Filetype detection, and with it language servers, runs on BufRead in a
  -- window; bufload alone may leave it unset.
  if vim.bo[buf].filetype == "" then
    local ft = vim.filetype.match({ buf = buf, filename = path })
    if ft then
      vim.bo[buf].filetype = ft
    end
  end
  return buf, true
end

-- The clients attached to `buf` that support `method`, waiting a moment for
-- servers that are still starting.
local function clients_for(buf, method)
  local function get()
    local out = {}
    for _, c in ipairs(vim.lsp.get_clients({ bufnr = buf })) do
      if c:supports_method(method, buf) then
        table.insert(out, c)
      end
    end
    return out
  end
  local clients = get()
  if #clients == 0 then
    vim.wait(LSP_TIMEOUT, function()
      clients = get()
      return #clients > 0
    end, 50)
  end
  if #clients == 0 then
    local any = vim.lsp.get_clients({ bufnr = buf })
    if #any == 0 then
      err("No language server is attached to " .. context.short(vim.api.nvim_buf_get_name(buf)))
    end
    err("The language server doesn't support " .. method)
  end
  return clients
end

local function request(buf, method, params_for)
  clients_for(buf, method)
  local results, e = vim.lsp.buf_request_sync(buf, method, params_for, LSP_TIMEOUT)
  if not results then
    err("The language server didn't answer: " .. tostring(e))
  end
  local out = {}
  for client_id, r in pairs(results) do
    if r.err then
      local c = vim.lsp.get_client_by_id(client_id)
      table.insert(out, { error = ((c and c.name) or "server") .. ": " .. (r.err.message or vim.inspect(r.err)) })
    elseif r.result ~= nil and r.result ~= vim.NIL then
      table.insert(out, { result = r.result, client = vim.lsp.get_client_by_id(client_id) })
    end
  end
  return out
end

local function position_params(buf, line, column)
  if type(line) ~= "number" or type(column) ~= "number" then
    err("line and column are required")
  end
  local count = vim.api.nvim_buf_line_count(buf)
  if line < 1 or line > count then
    err(("line %d is outside the file (1-%d)"):format(line, count))
  end
  local text = vim.api.nvim_buf_get_lines(buf, line - 1, line, false)[1] or ""
  local byte = math.max(0, math.min(column - 1, #text))
  return function(client)
    return {
      textDocument = { uri = vim.uri_from_bufnr(buf) },
      position = { line = line - 1, character = vim.str_utfindex(text, client.offset_encoding, byte, false) },
    }
  end
end

-- One line of a file, from its buffer if loaded.
local function line_text(path, lnum)
  local buf = vim.fn.bufnr(path)
  if buf ~= -1 and vim.api.nvim_buf_is_loaded(buf) then
    return vim.api.nvim_buf_get_lines(buf, lnum, lnum + 1, false)[1]
  end
  local ok, lines = pcall(vim.fn.readfile, path, "", lnum + 1)
  return ok and lines[lnum + 1] or nil
end

local function format_locations(results)
  local out, seen = {}, {}
  for _, r in ipairs(results) do
    if r.error then
      table.insert(out, r.error)
    else
      local list = r.result
      if list.uri or list.targetUri then
        list = { list }
      end
      for _, loc in ipairs(list) do
        local uri = loc.uri or loc.targetUri
        local range = loc.range or loc.targetSelectionRange or loc.targetRange
        if uri and range then
          local path = vim.uri_to_fname(uri)
          local key = path .. ":" .. range.start.line .. ":" .. range.start.character
          if not seen[key] then
            seen[key] = true
            local text = line_text(path, range.start.line)
            table.insert(out, ("%s:%d:%d%s"):format(
              context.short(path),
              range.start.line + 1,
              range.start.character + 1,
              text and (": " .. vim.trim(text)) or ""
            ))
          end
        end
      end
    end
  end
  return #out > 0 and table.concat(out, "\n") or "Nothing found"
end

local kinds = vim.lsp.protocol.SymbolKind

local function format_symbols(list, indent, out, with_path)
  for _, s in ipairs(list or {}) do
    local range = s.selectionRange or s.range or (s.location and s.location.range)
    local where = "line " .. (range and (range.start.line + 1) or "?")
    if with_path and s.location then
      where = context.short(vim.uri_to_fname(s.location.uri)) .. ":" .. (range and (range.start.line + 1) or "?")
    end
    table.insert(out, ("%s%s %s (%s)%s"):format(
      indent,
      kinds[s.kind] or "Symbol",
      s.name,
      where,
      (s.containerName and s.containerName ~= "") and (" in " .. s.containerName) or ""
    ))
    if s.children then
      format_symbols(s.children, indent .. "  ", out, with_path)
    end
  end
  return out
end

local severity_of = { error = 1, warning = 2, info = 3, hint = 4 }

local impl = {}

function impl.editor_state(args)
  return context.summary({ all_tabs = args.all_tabs, selection = context.selection() })
end

function impl.diagnostics(args)
  local buf
  if args.path and args.path ~= "" then
    local fresh
    buf, fresh = buffer_for(args.path)
    if fresh then
      -- Just opened: give its language servers a moment to report.
      local done = false
      local id = vim.api.nvim_create_autocmd("DiagnosticChanged", {
        buffer = buf,
        callback = function()
          done = true
        end,
      })
      vim.wait(1500, function()
        return #vim.lsp.get_clients({ bufnr = buf }) > 0
      end, 20)
      if #vim.lsp.get_clients({ bufnr = buf }) > 0 then
        vim.wait(LSP_TIMEOUT, function()
          return done
        end, 20)
      end
      pcall(vim.api.nvim_del_autocmd, id)
    end
  end
  local lines = context.diagnostics(buf, severity_of[args.severity or ""])
  if #lines == 0 then
    return buf and ("No diagnostics in " .. context.short(vim.api.nvim_buf_get_name(buf)))
      or "No diagnostics in the open files"
  end
  return table.concat(lines, "\n")
end

function impl.document_symbols(args)
  local buf = buffer_for(args.path)
  local results = request(buf, "textDocument/documentSymbol", { textDocument = { uri = vim.uri_from_bufnr(buf) } })
  local out = {}
  for _, r in ipairs(results) do
    if r.error then
      table.insert(out, r.error)
    else
      format_symbols(r.result, "", out, false)
    end
  end
  return #out > 0 and table.concat(out, "\n") or "No symbols"
end

function impl.workspace_symbols(args)
  local buf = vim.api.nvim_get_current_buf()
  -- Any buffer with a server that can search will do.
  local found
  for _, c in ipairs(vim.lsp.get_clients()) do
    if c:supports_method("workspace/symbol") then
      for b in pairs(c.attached_buffers) do
        found = b
        break
      end
    end
    if found then
      break
    end
  end
  buf = found or buf
  local results = request(buf, "workspace/symbol", { query = args.query or "" })
  local out = {}
  for _, r in ipairs(results) do
    if r.error then
      table.insert(out, r.error)
    else
      format_symbols(vim.list_slice(r.result, 1, 100), "", out, true)
    end
  end
  return #out > 0 and table.concat(out, "\n") or "No symbols match"
end

local function locations(method)
  return function(args)
    local buf = buffer_for(args.path)
    local params = position_params(buf, args.line, args.column)
    if method == "textDocument/references" then
      local base = params
      params = function(client)
        local p = base(client)
        p.context = { includeDeclaration = true }
        return p
      end
    end
    return format_locations(request(buf, method, params))
  end
end

impl.definition = locations("textDocument/definition")
impl.references = locations("textDocument/references")

function impl.hover(args)
  local buf = buffer_for(args.path)
  local results = request(buf, "textDocument/hover", position_params(buf, args.line, args.column))
  local out = {}
  for _, r in ipairs(results) do
    if r.error then
      table.insert(out, r.error)
    elseif r.result.contents then
      local lines = vim.lsp.util.convert_input_to_markdown_lines(r.result.contents)
      table.insert(out, vim.trim(table.concat(lines, "\n")))
    end
  end
  return #out > 0 and table.concat(out, "\n\n") or "No hover information"
end

local function qf_lines(items)
  local out = {}
  for _, it in ipairs(items) do
    local name = it.bufnr > 0 and context.short(vim.api.nvim_buf_get_name(it.bufnr)) or ""
    table.insert(out, ("%s:%d:%d: %s"):format(name, it.lnum, it.col, vim.trim(it.text or "")))
  end
  return out
end

function impl.quickfix()
  local out = {}
  local qf = vim.fn.getqflist({ title = 1, items = 1 })
  if #qf.items > 0 then
    table.insert(out, "Quickfix list" .. (qf.title ~= "" and (" (" .. qf.title .. ")") or "") .. ":")
    vim.list_extend(out, vim.list_slice(qf_lines(qf.items), 1, 200))
  end
  local ll = vim.fn.getloclist(0, { title = 1, items = 1 })
  if #ll.items > 0 then
    table.insert(out, "Location list" .. (ll.title ~= "" and (" (" .. ll.title .. ")") or "") .. ":")
    vim.list_extend(out, vim.list_slice(qf_lines(ll.items), 1, 200))
  end
  return #out > 0 and table.concat(out, "\n") or "The quickfix and location lists are empty"
end

function impl.open_file(args)
  local path = abs(args.path)
  if vim.fn.filereadable(path) == 0 then
    err("No such file: " .. path)
  end
  -- Into an editor window, not a float or a sidebar.
  if not require("neovim_gpui").is_normal_win(vim.api.nvim_get_current_win()) or vim.bo.buftype ~= "" then
    vim.cmd("wincmd p")
  end
  local ok, e = pcall(vim.cmd.drop, vim.fn.fnameescape(path))
  if not ok then
    err(tostring(e))
  end
  if args.line then
    pcall(vim.api.nvim_win_set_cursor, 0, { args.line, 0 })
    vim.cmd("normal! zz")
  end
  return "Opened " .. context.short(path)
end

---------------------------------------------------------------------------

--- The tool definitions, as JSON (so empty objects survive the RPC trip).
function M.list()
  return vim.json.encode({ tools = defs })
end

--- Run a tool; the MCP result as JSON. `cwd`: the thread's directory,
--- which relative paths are taken from.
function M.call(name, args, cwd)
  local fn = impl[name]
  local result
  base = type(cwd) == "string" and cwd ~= "" and cwd or nil
  if not fn then
    result = { content = { { type = "text", text = "Unknown tool: " .. tostring(name) } }, isError = true }
  else
    local ok, out = pcall(fn, type(args) == "table" and args or {})
    if ok then
      result = { content = { { type = "text", text = out } } }
    else
      local msg = type(out) == "table" and out.tool_error or tostring(out)
      result = { content = { { type = "text", text = msg } }, isError = true }
    end
  end
  base = nil
  return vim.json.encode(result)
end

M._impl = impl

return M
