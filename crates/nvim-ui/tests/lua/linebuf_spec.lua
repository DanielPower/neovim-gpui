-- The line buffer behind gui.run's on_line: whole lines out of chunks.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/linebuf_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local LineBuf = require("neovim_gpui.linebuf")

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

local function check(cond, what)
  if not cond then
    error(what, 2)
  end
end

-- A buffer that records its lines (and partials, as { piece, partial }).
local function rec(opts)
  opts = opts or {}
  local got, partials = {}, {}
  local on_partial
  if not opts.no_partial then
    on_partial = function(piece, buf)
      partials[#partials + 1] = { piece, buf:partial() }
    end
  end
  local b = LineBuf.new({
    max = opts.max,
    on_line = function(line)
      got[#got + 1] = line
      return opts.stop and opts.stop(line)
    end,
    on_partial = on_partial,
  })
  return b, got, partials
end

-- The lines from feeding `chunks` and then flushing.
local function lines_of(chunks, opts)
  local b, got = rec(opts)
  for _, c in ipairs(chunks) do
    b:push(c)
  end
  b:flush()
  return got
end

test("whole lines in one chunk", function()
  eq(lines_of({ "a\nb\nc\n" }), { "a", "b", "c" })
end)

test("a chunk ending exactly at a newline leaves nothing", function()
  local b, got = rec()
  b:push("a\n")
  check(not b:pending(), "nothing pending")
  eq(b:partial(), "")
  b:flush()
  eq(got, { "a" })
end)

test("a line across chunks", function()
  eq(lines_of({ "ab", "cd", "e\nf", "g\n" }), { "abcde", "fg" })
end)

test("empty lines are lines", function()
  eq(lines_of({ "\n\na\n\n" }), { "", "", "a", "" })
  eq(lines_of({ "a", "\n", "\n" }), { "a", "" })
end)

test("CR is passed through for the caller to clean", function()
  eq(lines_of({ "a\r\nb\r", "\nc\rd\n" }), { "a\r", "b\r", "c\rd" })
  eq(lines_of({ "50%\r", "100%\r\n" }), { "50%\r100%\r" })
end)

test("flush hands over the last unfinished line", function()
  local b, got = rec()
  b:push("a\nb")
  b:push("c")
  eq(got, { "a" })
  b:flush()
  eq(got, { "a", "bc" })
  check(not b:pending(), "emptied")
  b:flush()
  eq(got, { "a", "bc" }, "a second flush adds nothing")
end)

test("flush with nothing pending adds nothing", function()
  eq(lines_of({}), {})
  eq(lines_of({ "a\n" }), { "a" })
end)

test("on_partial gets what a push left unfinished", function()
  local b, got, partials = rec()
  b:push("ab")
  b:push("cd")
  b:push("e\nfg")
  b:push("\n")
  b:push("h\n")
  eq(got, { "abcde", "fg", "h" })
  eq(partials, { { "ab", "ab" }, { "cd", "abcd" }, { "fg", "fg" } })
end)

test("partial keeps its pieces joined and the line goes on", function()
  local b, got = rec({ no_partial = true })
  b:push("a")
  b:push("b")
  eq(b:partial(), "ab")
  eq(b.parts, { "ab" })
  b:push("c")
  eq(b:partial(), "abc")
  b:push("\n")
  eq(got, { "abc" })
end)

test("a line over max is cut and the rest of it dropped", function()
  local got = lines_of({ "abc", "def", "ghi\nxy\n" }, { max = 4 })
  eq(got, { "abcd", "xy" })
  -- Pieces stop being kept once max is held.
  local b = rec({ max = 4, no_partial = true })
  b:push("abc")
  b:push("def")
  b:push("ghi")
  eq(b.parts, { "abc", "def" })
  eq(b:partial(), "abcd")
  -- And the cut applies at flush too.
  eq(lines_of({ "abc", "def" }, { max = 4 }), { "abcd" })
end)

test("a line that comes whole in one chunk isn't cut", function()
  eq(lines_of({ "abcdef\n" }, { max = 4 }), { "abcdef" })
  -- But a long tail starts a line that is.
  eq(lines_of({ "x\nabcdef", "\n" }, { max = 4 }), { "x", "abcd" })
end)

test("max exactly", function()
  eq(lines_of({ "ab", "cd", "\n" }, { max = 4 }), { "abcd" })
  eq(lines_of({ "ab", "cd", "e\n" }, { max = 4 }), { "abcd" })
end)

test("on_line returning true drops the rest of the chunk", function()
  local b, got = rec({
    stop = function(line)
      return line == "b"
    end,
  })
  b:push("a\nb\nc\nd")
  eq(got, { "a", "b" })
  check(not b:pending(), "the rest isn't kept")
end)

test("a push from inside on_line starts a fresh line", function()
  -- What vim.wait inside a callback allows: a turn that pushes more.
  local b
  local got = {}
  local inner = true
  b = LineBuf.new({
    on_line = function(line)
      got[#got + 1] = line
      if inner then
        inner = false
        b:push("x\n")
      end
    end,
  })
  b:push("a")
  b:push("b\nc\n")
  eq(got, { "ab", "x", "c" })
end)

test("a long line in many small pieces stays linear", function()
  -- With on_partial set, as long as it only looks at the piece.
  local seen = 0
  local got = {}
  local b = LineBuf.new({
    on_line = function(line)
      got[#got + 1] = line
    end,
    on_partial = function(piece)
      seen = seen + #piece
    end,
  })
  local n = 200000
  local t = vim.uv.hrtime()
  for _ = 1, n do
    b:push("ab")
  end
  b:push("\n")
  local ms = (vim.uv.hrtime() - t) / 1e6
  eq(#got, 1)
  eq(#got[1], 2 * n)
  eq(seen, 2 * n)
  -- Joining on every push would copy ~40 GB here.
  check(ms < 2000, "took " .. ms .. " ms")
end)

test("streams don't share state", function()
  local a, ga = rec()
  local b, gb = rec()
  a:push("1")
  b:push("2")
  a:push("\n")
  b:push("\n")
  eq({ ga, gb }, { { "1" }, { "2" } })
end)

if failures > 0 then
  vim.cmd("cquit 1")
end
print("ok")
vim.cmd("qa!")
