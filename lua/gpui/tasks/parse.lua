-- Turning compiler output into diagnostics: rustc/cargo (human, short and
-- JSON), gcc/clang, tsc, eslint's unix format and plain
-- file:line:col: message. Plain Lua, no GUI.
--
-- local p = parse.new(cwd)
-- p:feed(line, stream) -- one line, colours and all, from "stdout" (the
--                      -- default) or "stderr"; returns the line to show
--                      -- (cargo's JSON messages show as their rendered text)
-- p:list()             -- { { path (absolute), lnum, col, end_lnum, end_col,
--                      --     severity, message, code, source, n } }, sorted;
--                      -- n counts them as they arrived, so it names one
--                      -- however the list's order moves
--
-- The list is in an order that doesn't depend on how the two streams'
-- lines interleave: errors, then warnings, then the rest, each by file,
-- line and column, and problems at the same place in the order their
-- stream printed them. A note or help line a compiler prints after a
-- problem (gcc's "a.c:2:5: note: previous declaration") stays right
-- after it.

local M = {}

local S = vim.diagnostic.severity
local uv = vim.uv

local strip_escapes = require("neovim_gpui.process").strip_ansi

-- A line without its terminal escapes (gui.strip_ansi's) and one trailing
-- "\r" (a "\r\n" line ending, or a CR just before an escape at the end).
local function strip_ansi(s)
  s = strip_escapes(s)
  return s:byte(-1) == 13 and s:sub(1, -2) or s
end
M.strip_ansi = strip_ansi

local severities = {
  error = S.ERROR,
  ["fatal error"] = S.ERROR,
  fatal = S.ERROR,
  ["error: internal compiler error"] = S.ERROR,
  warning = S.WARN,
  warn = S.WARN,
  note = S.INFO,
  info = S.INFO,
  help = S.HINT,
  hint = S.HINT,
}

local Parser = {}
Parser.__index = Parser

function M.new(cwd)
  return setmetatable({
    cwd = cwd or vim.fn.getcwd(),
    -- Problems as they arrived, each { item, stream, seq, notes = {} }.
    problems = {},
    sorted = nil, -- the cached list(), until the next problem
    seen = {},
    streams = {}, -- per stream: { seq, pending (rustc), last (problem) }
    exists = {},
  }, Parser)
end

-- Severity, then file, line and column; at the same place, the stream's
-- own order (and the streams in a fixed order).
local function before(a, b)
  local x, y = a.item, b.item
  if x.severity ~= y.severity then
    return x.severity < y.severity
  end
  if x.path ~= y.path then
    return x.path < y.path
  end
  if x.lnum ~= y.lnum then
    return x.lnum < y.lnum
  end
  if x.col ~= y.col then
    return x.col < y.col
  end
  if a.stream ~= b.stream then
    return a.stream < b.stream
  end
  return a.seq < b.seq
end

--- The problems, sorted, each one's notes right after it.
function Parser:list()
  if not self.sorted then
    local top = {}
    for i, p in ipairs(self.problems) do
      top[i] = p
    end
    table.sort(top, before)
    local out = {}
    for _, p in ipairs(top) do
      out[#out + 1] = p.item
      for _, n in ipairs(p.notes) do
        out[#out + 1] = n
      end
    end
    self.sorted = out
  end
  return self.sorted
end

function Parser:clear()
  self.problems, self.sorted, self.seen, self.streams, self.n = {}, nil, {}, {}, 0
end

-- An absolute path for a file the output names, or nil if there's no
-- such file (which keeps `foo:1:2: bar` in a test's output from becoming
-- a problem unless it points at a real file).
function Parser:resolve(path)
  if not path or path == "" then
    return nil
  end
  path = vim.trim(path):gsub("^%./", "")
  local abs = path
  if not (path:match("^/") or path:match("^%a:[/\\]")) then
    abs = self.cwd .. "/" .. path
  end
  abs = vim.fs.normalize(abs)
  local known = self.exists[abs]
  if known == nil then
    local st = uv.fs_stat(abs)
    known = st ~= nil and st.type == "file"
    self.exists[abs] = known
  end
  return known and abs or nil
end

-- Add a problem. A note (gcc's "note:" or "help:") goes with the last
-- error or warning its stream printed, if any.
function Parser:add(path, lnum, col, severity, message, extra, note)
  local abs = self:resolve(path)
  message = message and vim.trim(message) or ""
  if not abs or message == "" then
    return false
  end
  severity = severity or S.ERROR
  lnum = math.max(0, (tonumber(lnum) or 1) - 1)
  col = math.max(0, (tonumber(col) or 1) - 1)
  local st = self.stream
  local parent = note and st.last or nil
  local id = table.concat({ abs, lnum, col, severity, message }, "\31")
  if parent then
    -- The same note under two problems is two notes.
    id = parent.id .. "\30" .. id
  end
  if self.seen[id] then
    if not parent and severity <= S.WARN then
      st.last = self.seen[id]
    end
    return true
  end
  local d = vim.tbl_extend("force", {
    path = abs,
    lnum = lnum,
    col = col,
    severity = severity,
    message = message,
  }, extra or {})
  self.n = (self.n or 0) + 1
  d.n = self.n
  if parent then
    parent.notes[#parent.notes + 1] = d
    self.seen[id] = parent
  else
    st.seq = st.seq + 1
    local p = { id = id, item = d, stream = st.name, seq = st.seq, notes = {} }
    self.problems[#self.problems + 1] = p
    self.seen[id] = p
    if severity <= S.WARN then
      st.last = p
    end
  end
  self.sorted = nil
  self.changed = true
  return true
end

-- cargo --message-format=json: a compiler message, by its primary span.
function Parser:json(line)
  local ok, msg = pcall(vim.json.decode, line)
  if not ok or type(msg) ~= "table" then
    return nil
  end
  if msg.reason ~= "compiler-message" or type(msg.message) ~= "table" then
    -- Other JSON lines (artifacts, build-finished) aren't worth showing.
    if msg.reason then
      return false
    end
    return nil
  end
  local m = msg.message
  local sev = severities[m.level] or S.INFO
  local code = type(m.code) == "table" and m.code.code or nil
  local base = msg.manifest_path and vim.fs.dirname(msg.manifest_path) or self.cwd
  for _, span in ipairs(m.spans or {}) do
    if span.is_primary then
      local file = span.file_name
      if file and not file:match("^/") then
        -- Spans are relative to the workspace root, which is where cargo
        -- runs from; fall back to the manifest's folder.
        if not self:resolve(file) and self:resolve(base .. "/" .. file) then
          file = base .. "/" .. file
        end
      end
      self:add(file, span.line_start, span.column_start, sev, m.message, {
        end_lnum = (span.line_end or span.line_start) - 1,
        end_col = (span.column_end or span.column_start) - 1,
        code = code,
        source = "rustc",
      })
      break
    end
  end
  return m.rendered or ""
end

--- Feed one line of output (without its newline) from a stream ("stdout"
--- by default; each stream's lines are parsed apart, so a rustc message
--- split by the other stream's line still has its location). Returns the
--- text to show for it: the line itself, or for cargo's JSON messages
--- their rendered text (false to show nothing).
function Parser:feed(raw, stream)
  stream = stream or "stdout"
  local st = self.streams[stream]
  if not st then
    st = { name = stream, seq = 0 }
    self.streams[stream] = st
  end
  self.stream = st
  local line = strip_ansi(raw)
  if line:sub(1, 1) == "{" and line:find('"reason"', 1, true) then
    local shown = self:json(line)
    if shown ~= nil then
      return shown
    end
  end

  -- Every pattern below needs a ":", so a line without one can't match:
  -- it only ends a pending rustc message, as any other line would.
  if not line:find(":", 1, true) then
    if line:match("^%S") then
      st.pending = nil
    end
    return raw
  end

  -- rustc's human format: "warning: unused variable: `x`" then, a line
  -- or two later, "  --> src/main.rs:2:9".
  local level, code, msg = line:match("^(%a+)%[(%w+)%]: (.+)$")
  if not level then
    level, msg = line:match("^(%a+): (.+)$")
  end
  if level and (level == "error" or level == "warning") then
    st.pending = { severity = severities[level], message = msg, code = code }
    return raw
  end
  local path, l, c = line:match("^%s*%-%->%s+(.-):(%d+):(%d+)%s*$")
  if path then
    local p = st.pending
    if p then
      self:add(path, l, c, p.severity, p.message, { code = p.code, source = "rustc" })
      st.pending = nil
    end
    return raw
  end
  if line:match("^%S") then
    st.pending = nil
  end

  -- tsc: "src/a.ts(3,7): error TS2322: ..." and its pretty form
  -- "src/a.ts:3:7 - error TS2322: ...".
  local f, ln, col, lev, tscode, tmsg = line:match("^(.-)%((%d+),(%d+)%): (%a+) (TS%d+): (.*)$")
  if not f then
    f, ln, col, lev, tscode, tmsg = line:match("^(%S.-):(%d+):(%d+) %- (%a+) (TS%d+): (.*)$")
  end
  if f then
    self:add(f, ln, col, severities[lev] or S.ERROR, tmsg, { code = tscode, source = "tsc" })
    return raw
  end

  -- eslint -f unix: "path:1:2: message [Error/rule]".
  local ef, el, ec, emsg, esev, erule = line:match("^(%S.-):(%d+):(%d+): (.-) %[(%a+)/?([^%]]*)%]$")
  if ef and (esev == "Error" or esev == "Warning") then
    self:add(ef, el, ec, esev == "Error" and S.ERROR or S.WARN, emsg, {
      code = erule ~= "" and erule or nil,
      source = "eslint",
    })
    return raw
  end

  -- gcc/clang and cargo's short format: "file:1:2: error[E0001]: msg".
  local gf, gl, gc, grest = line:match("^(%S.-):(%d+):(%d+):%s*(.*)$")
  if not gf then
    gf, gl, grest = line:match("^(%S.-):(%d+):%s*(.*)$")
  end
  if gf and not gf:find("^%a+://") then
    local glev, gcode, gmsg = grest:match("^(%a[%a ]-)%[([^%]]+)%]:%s*(.*)$")
    if not glev then
      glev, gmsg = grest:match("^(%a[%a ]-):%s*(.*)$")
    end
    glev = glev and glev:lower()
    local sev = glev and severities[glev]
    if sev then
      self:add(gf, gl, gc, sev, gmsg, { code = gcode }, glev == "note" or glev == "help")
    else
      -- Plain "file:line:col: message", as go and many linters print it.
      self:add(gf, gl, gc, S.ERROR, grest)
    end
  end
  return raw
end

return M
