-- gui.strip_ansi (process.lua's), and the Tasks parser's use of it.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/strip_ansi_spec.lua
--
-- The files in ansi/ are real colour output: gcc (an error, and a warning
-- with an OSC 8 link to its option's docs), rustc, cargo (human and
-- --message-format=json-diagnostic-rendered-ansi) and eslint (stylish and
-- unix; the unix format stays plain), each run with colour forced on.

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")
vim.opt.rtp:prepend(here .. "/../../../..")

local strip_ansi = require("neovim_gpui.process").strip_ansi
local parse = require("gpui.tasks.parse")

-- The Tasks parser's own strip_ansi before it used gui.strip_ansi, kept to
-- show where the two differ.
local function old_parse_strip(s)
  if not s:find("\27", 1, true) then
    return s:byte(-1) == 13 and s:sub(1, -2) or s
  end
  return (s:gsub("\27%[[%d;?]*[%a@`]", ""):gsub("\27%][^\7\27]*\7", ""):gsub("\27%][^\7\27]*\27\\", ""):gsub("\r$", ""))
end

local failures = 0
local function test(name, fn)
  local ok, err = pcall(fn)
  if not ok then
    failures = failures + 1
    io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
  end
end

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

local function lines_of(name)
  local f = assert(io.open(here .. "/ansi/" .. name .. ".txt", "rb"))
  local text = f:read("a")
  f:close()
  return vim.split(text, "\n", { plain = true })
end

local TOOLS = { "gcc-error", "gcc-warning-url", "rustc", "cargo", "cargo-json", "eslint-stylish", "eslint-unix" }

test("real tool output loses every escape, and parses as it did", function()
  local n = 0
  for _, tool in ipairs(TOOLS) do
    local escaped = 0
    for i, line in ipairs(lines_of(tool)) do
      escaped = escaped + (line:find("\27", 1, true) and 1 or 0)
      local plain = strip_ansi(line)
      eq(plain:find("\27", 1, true), nil, tool .. ":" .. i .. " " .. vim.inspect(plain))
      -- The same line with a "\r\n" ending: the parser drops the "\r",
      -- gui.strip_ansi keeps it.
      for _, l in ipairs({ line, line .. "\r" }) do
        eq(parse.strip_ansi(l), old_parse_strip(l), tool .. ":" .. i)
        n = n + 1
      end
      eq(strip_ansi(line .. "\r"), plain .. "\r", tool .. ":" .. i)
    end
    -- eslint's unix format has no colour even when it's forced.
    assert(escaped > 0 or tool == "eslint-unix", tool .. " has no escapes")
  end
  assert(n >= 90, "only " .. n .. " lines")
end)

test("real tool output reads as the terminal shows it", function()
  local gcc = lines_of("gcc-error")
  eq(strip_ansi(gcc[2]), "a.c:1:25: error: ‘y’ undeclared (first use in this function)")
  -- gcc's OSC 8 link (ended by ESC \) goes, its text stays.
  eq(
    strip_ansi(lines_of("gcc-warning-url")[2]),
    "b.c:1:21: warning: unused variable ‘x’ [-Wunused-variable]"
  )
  eq(strip_ansi(lines_of("cargo")[3]), " --> src/main.rs:1:16")
  eq(strip_ansi(lines_of("eslint-stylish")[3]), "  1:5  error  'a' is assigned a value but never used  no-unused-vars")
end)

-- { input, gui.strip_ansi, the parser's strip_ansi, the old parser's }
-- (the last only where it differs).
local CASES = {
  -- Both always agreed on these.
  { "plain", "plain", "plain" },
  { "", "", "" },
  { "a\r", "a\r", "a" }, -- the "\r" of a "\r\n" ending
  { "a\r\r", "a\r\r", "a\r" }, -- only one goes
  { "a\rb", "a\rb", "a\rb" }, -- a CR inside a line stays (gui.run's on_line handles it)
  { "a\r\27[0m", "a\r", "a" }, -- a CR before a trailing escape goes too
  { "\27[0m\r", "\r", "" },
  { "\27[31mx\r\27[K", "x\r", "x" },
  { "\27[?25l\27[?25hx", "x", "x" }, -- CSI with a private parameter
  { "\27[1;2;3;4;5;6;7;38;2;10;20;30mx\27[m", "x", "x" }, -- SGR, many parameters
  { "\27]0;title\7x", "x", "x" }, -- OSC ended by BEL
  { "\27]8;;http://a/\27\\link\27]8;;\27\\", "link", "link" }, -- OSC 8 hyperlink
  { "x\27", "x\27", "x\27" }, -- a lone ESC at the end
  -- Since the parser uses gui.strip_ansi, these lose more than they did.
  { "\27[2~x", "x", "x", "\27[2~x" }, -- a final byte that isn't a letter
  { "\27[%@x", "x", "x", "\27[%@x" },
  { "\27[>4;2mx", "x", "x", "\27[>4;2mx" }, -- private parameters < = >
  { "\27[<1;2;3M", "", "", "\27[<1;2;3M" },
  { "\27[38:5:1mx", "x", "x", "\27[38:5:1mx" }, -- colon parameters
  { "\27[ qx", "x", "x", "\27[ qx" }, -- an intermediate byte
  { "\27(Bx\27[m", "x", "x", "\27(Bx" }, -- a charset select (tput sgr0)
  { "\27=x", "x", "x", "\27=x" }, -- two-byte escapes
  { "\27Mx", "x", "x", "\27Mx" },
  -- Incomplete sequences at the end: the ESC goes, the rest stays.
  { "x\27[", "x", "x", "x\27[" },
  { "x\27[31", "x31", "x31", "x\27[31" },
  { "x\27]8;;u", "x8;;u", "x8;;u", "x\27]8;;u" },
}

test("escapes, carriage returns and incomplete sequences", function()
  for _, c in ipairs(CASES) do
    local input, shared, parsed, old = c[1], c[2], c[3], c[4] or c[3]
    local what = vim.inspect(input)
    eq(strip_ansi(input), shared, what)
    eq(parse.strip_ansi(input), parsed, what)
    eq(old_parse_strip(input), old, what)
  end
end)

if failures > 0 then
  vim.cmd("cquit 1")
end
print("ok")
vim.cmd("qa!")
