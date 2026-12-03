-- The output queue behind gui.run: cut_at and taking pieces.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/outq_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local Q = require("neovim_gpui.outq")
local cut_at = Q.cut_at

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

-- Every piece until the queue is empty, as { stream, text } pairs.
local function take_all(q, max)
  local out = {}
  while not q:empty() do
    local s, text = q:take(max)
    out[#out + 1] = { s, text }
  end
  return out
end

-- cut_at on its own.

test("cut_at: after the last newline that fits", function()
  local data = ("a"):rep(100) .. "\n" .. ("b"):rep(10) .. "\n" .. ("c"):rep(200)
  eq(cut_at(data, 150), 112)
  eq(cut_at(data, 111), 101, "the newline before")
  eq(cut_at(data, 101), 101, "the newline right at room")
end)

test("cut_at: a newline only within 4096 bytes of room counts", function()
  local data = "\n" .. ("a"):rep(5000)
  eq(cut_at(data, 4097), 1, "4096 back")
  eq(cut_at(data, 5000), 5000, "too far back: cut at room")
end)

test("cut_at: not inside a UTF-8 character", function()
  local data = ("a"):rep(9) .. "é" .. "x" -- é is bytes 10 and 11
  eq(cut_at(data, 10), 9, "before its lead byte")
  eq(cut_at(data, 11), 11, "after it")
  local emoji = ("a"):rep(8) .. "😀" .. "x" -- bytes 9 to 12
  for room = 9, 11 do
    eq(cut_at(emoji, room), 8, "4 bytes, room " .. room)
  end
  eq(cut_at(emoji, 12), 12)
end)

test("cut_at: not inside an incomplete CSI near the cut", function()
  local data = ("a"):rep(10) .. "\27[31m" .. "rest" -- the escape is bytes 11 to 15
  for room = 12, 14 do
    eq(cut_at(data, room), 10, "room " .. room)
  end
  eq(cut_at(data, 15), 15, "complete by the cut")
  eq(cut_at(data, 17), 17, "past it")
  eq(cut_at(("a"):rep(10) .. "\27[38;5;1", 15), 10, "parameters, no final byte")
end)

test("cut_at: not right after an ESC", function()
  local data = ("a"):rep(10) .. "\27" .. "x" .. ("a"):rep(10)
  eq(cut_at(data, 11), 10, "ESC at the cut")
  eq(cut_at(data, 12), 12, "an escape that isn't a CSI and is done")
end)

test("cut_at: room smaller than one character", function()
  eq(cut_at("😀abc", 1), 0)
  eq(cut_at("😀abc", 3), 0)
  eq(cut_at("\27[31mx", 3), 0, "an escape")
  eq(cut_at("\27x", 1), 0, "a lone ESC")
end)

-- take.

test("take: nothing held", function()
  local q = Q.new()
  check(q:empty(), "empty")
  eq(q:waiting(), 0)
  eq(q:take(10), nil)
end)

test("take: whole chunks of one stream, in order", function()
  local q = Q.new()
  q:push("stdout", "ab")
  q:push("stdout", "cd")
  q:push("stderr", "ef")
  q:push("stdout", "gh")
  eq(q:waiting(), 8)
  eq(take_all(q, 100), { { "stdout", "abcd" }, { "stderr", "ef" }, { "stdout", "gh" } })
  eq(q:waiting(), 0)
end)

test("take: the front of a chunk past max, the rest stays at the head", function()
  local q = Q.new()
  q:push("stdout", "line1\nline2\nline3")
  q:push("stderr", "e")
  local s, text = q:take(8)
  eq({ s, text }, { "stdout", "line1\n" })
  eq(q:waiting(), 12)
  eq(take_all(q, 8), { { "stdout", "line2\n" }, { "stdout", "line3" }, { "stderr", "e" } })
end)

test("take: a chunk that can't be cut to fit ends the piece before it", function()
  local q = Q.new()
  q:push("stdout", "abcdef")
  q:push("stdout", "\27[31mxyz")
  eq({ q:take(8) }, { "stdout", "abcdef" })
  eq({ q:take(8) }, { "stdout", "\27[31mxyz" })
  check(q:empty(), "empty")
end)

test("take: never empty, a byte when nothing fits", function()
  local q = Q.new()
  q:push("stdout", "😀")
  eq({ q:take(2) }, { "stdout", "\240" })
  eq(q:waiting(), 3)
  eq({ q:take(3) }, { "stdout", "\159\152\128" })
  q:push("stdout", "")
  check(q:empty(), "an empty chunk adds nothing")
  eq(q:take(1), nil)
end)

test("take: pieces never mix streams, never come back empty, keep order", function()
  math.randomseed(106)
  local bits = { "a", "bc", "\n", "é", "😀", "\27[1;31m", "\27[0m", "\27", "[", ("z"):rep(40) }
  for _ = 1, 50 do
    local q = Q.new()
    local want, got = {}, {}
    local held = 0
    for _ = 1, 200 do
      if math.random() < 0.6 then
        local s = math.random() < 0.5 and "stdout" or "stderr"
        local parts = {}
        for _ = 1, math.random(1, 6) do
          parts[#parts + 1] = bits[math.random(#bits)]
        end
        local data = table.concat(parts)
        q:push(s, data)
        held = held + #data
        want[#want + 1] = { s, data }
      elseif not q:empty() then
        local max = math.random(1, 24)
        local s, text = q:take(max)
        check(s == "stdout" or s == "stderr", "a stream")
        check(#text > 0, "empty piece")
        check(#text <= math.max(max, 1), "longer than max")
        held = held - #text
        got[#got + 1] = { s, text }
      end
      eq(q:waiting(), held, "waiting")
      eq(q:empty(), held == 0, "empty")
    end
    vim.list_extend(got, take_all(q, 7))
    -- The same bytes in the same order, each with its stream.
    local function flat(list)
      local out = {}
      for _, p in ipairs(list) do
        for i = 1, #p[2] do
          out[#out + 1] = p[1]:sub(4, 4) .. p[2]:sub(i, i)
        end
      end
      return table.concat(out)
    end
    eq(flat(got), flat(want), "order")
  end
end)

test("take: a piece of whole chunks spans no stream change", function()
  local q = Q.new()
  for i = 1, 20 do
    q:push(i % 3 == 0 and "stderr" or "stdout", "x")
  end
  local runs = {}
  for _, p in ipairs(take_all(q, 100)) do
    runs[#runs + 1] = p[1] .. ":" .. #p[2]
  end
  eq(runs, {
    "stdout:2",
    "stderr:1",
    "stdout:2",
    "stderr:1",
    "stdout:2",
    "stderr:1",
    "stdout:2",
    "stderr:1",
    "stdout:2",
    "stderr:1",
    "stdout:2",
    "stderr:1",
    "stdout:2",
  })
end)

test("head and tail: entries are cleared from the head, reset once empty", function()
  local q = Q.new()
  -- Never empty: the head moves on, and nothing is kept behind it.
  q:push("stdout", "x")
  for i = 1, 1000 do
    q:push(i % 2 == 0 and "stdout" or "stderr", "y")
    q:take(1)
    eq(q.tail - q.head, 1, "one chunk held")
    eq(q:waiting(), 1)
  end
  eq(q.head, 2001)
  local count = 0
  for k in pairs(q.items) do
    check(k >= q.head and k <= q.tail, "an entry outside head..tail: " .. k)
    count = count + 1
  end
  eq(count, 2)
  -- Emptied: the indices start again.
  q:take(1)
  check(q:empty(), "empty")
  eq({ q.head, q.tail, next(q.items) }, { 1, 0, nil })
  q:push("stderr", "z")
  eq({ q.head, q.tail }, { 1, 2 })
  -- Many pushes, then takes in small pieces: the same.
  for i = 1, 500 do
    q:push("stdout", tostring(i))
  end
  while not q:empty() do
    q:take(3)
  end
  eq({ q.head, q.tail, next(q.items), q:waiting() }, { 1, 0, nil, 0 })
end)

test("take: reads the queue afresh each call", function()
  local q = Q.new()
  q:push("stdout", "a")
  q:push("stderr", "b")
  eq({ q:take(10) }, { "stdout", "a" })
  -- What a callback between two pieces might do: push, take, clear.
  q:push("stderr", "c")
  q:push("stdout", "d")
  eq({ q:take(10) }, { "stderr", "bc" })
  q:clear()
  eq(q:take(10), nil)
  q:push("stdout", "e")
  eq({ q:take(10) }, { "stdout", "e" })
end)

test("clear", function()
  local q = Q.new()
  q:push("stdout", "abc")
  q:push("stderr", "def")
  q:take(2)
  q:clear()
  check(q:empty(), "empty")
  eq(q:waiting(), 0)
  eq({ q.head, q.tail, next(q.items) }, { 1, 0, nil })
  eq(q:take(10), nil)
  q:push("stderr", "g")
  eq(take_all(q, 10), { { "stderr", "g" } })
end)

if failures > 0 then
  vim.cmd("cquit 1")
end
print("ok")
vim.cmd("qa!")
