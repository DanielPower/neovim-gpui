-- The ACP client's line reader: messages split across pieces, several in
-- one piece, and one long message in the 16 KB pieces gui.run hands over.
-- Run from the repository's root:
--   nvim --headless --clean -l plugins/test/agent/acp_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root)

local acp = require("gpui.agent.acp")

local passed = 0
local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a), 2)
  end
  passed = passed + 1
end

-- A client that records the notifications it parses.
local function client()
  local got = {}
  local c = acp._new({
    on_notification = function(method, params)
      got[#got + 1] = { method, params.n }
    end,
  })
  return c, got
end

local function feed(pieces)
  local c, got = client()
  for _, piece in ipairs(pieces) do
    c:_receive(piece)
  end
  return got, c
end

local function msg(n, extra)
  return vim.json.encode({ jsonrpc = "2.0", method = "m", params = { n = n, pad = extra } }) .. "\n"
end

-- Several messages in one piece, and empty lines between them.
eq(feed({ msg(1) .. "\n" .. msg(2) .. "  \n" .. msg(3) }), { { "m", 1 }, { "m", 2 }, { "m", 3 } }, "one piece")

-- A message split across many pieces, the last ending at its newline.
do
  local line = msg(1, "abcdefghij")
  local pieces = {}
  for i = 1, #line, 3 do
    pieces[#pieces + 1] = line:sub(i, i + 2)
  end
  local got, c = feed(pieces)
  eq(got, { { "m", 1 } }, "split message")
  eq(c.partial, {}, "nothing left over")
end

-- A piece that ends inside the next message, which completes later; an
-- empty piece changes nothing.
do
  local a, b = msg(1), msg(2)
  local got, c = feed({ a .. b:sub(1, 5), "", b:sub(6, 10), b:sub(11) })
  eq(got, { { "m", 1 }, { "m", 2 } }, "message straddling pieces")
  eq(c.partial, {}, "nothing left over after the straddle")
end

-- A piece that is only the newline ending a message.
do
  local a = msg(1)
  eq(feed({ a:sub(1, -2), "\n" }), { { "m", 1 } }, "bare newline piece")
end

-- \r\n line ends, and a line that's only "\r".
eq(feed({ msg(1):sub(1, -2) .. "\r\n\r\n", msg(2):sub(1, -2), "\r", "\n" }), { { "m", 1 }, { "m", 2 } }, "CRLF")

-- A line that isn't JSON is skipped; the next one still parses.
eq(feed({ "not json\n{\"jsonrpc\":", "\"2.0\",\"method\":\"m\",\"params\":{\"n\":1}}\n" }), { { "m", 1 } }, "bad line")

-- A message still unfinished is kept until it ends.
do
  local got, c = feed({ msg(1), msg(2):sub(1, 8) })
  eq(got, { { "m", 1 } }, "partial not parsed")
  eq(table.concat(c.partial), msg(2):sub(1, 8), "partial kept")
end

-- One long message (2 MB) in 16 KB pieces, then mixed pieces holding the
-- end of one message, whole ones and the start of another.
do
  local big = msg(1, string.rep("x", 2 * 1024 * 1024))
  local stream = big .. msg(2) .. msg(3) .. "\n" .. msg(4, string.rep("y", 40000)) .. msg(5)
  local pieces = {}
  for i = 1, #stream, 16384 do
    pieces[#pieces + 1] = stream:sub(i, i + 16383)
  end
  local c, got = client()
  local t0 = vim.uv.hrtime()
  for _, piece in ipairs(pieces) do
    c:_receive(piece)
  end
  local ms = (vim.uv.hrtime() - t0) / 1e6
  eq(got, { { "m", 1 }, { "m", 2 }, { "m", 3 }, { "m", 4 }, { "m", 5 } }, "long message in 16 KB pieces")
  eq(c.partial, {}, "nothing left over after the long message")
  print(string.format("2 MB message in %d pieces of 16 KB: %.1f ms", #pieces, ms))
end

-- Random splits of a mixed stream give the same messages as reading it
-- whole, line by line.
do
  local parts = {}
  for n = 1, 60 do
    parts[#parts + 1] = msg(n, string.rep("z", (n * 7919) % 3000))
    if n % 9 == 0 then
      parts[#parts + 1] = "\n"
    end
  end
  local stream = table.concat(parts)
  local want = {}
  for n = 1, 60 do
    want[n] = { "m", n }
  end
  math.randomseed(74)
  for _ = 1, 200 do
    local pieces, i = {}, 1
    while i <= #stream do
      local len = math.random(0, 4000)
      pieces[#pieces + 1] = stream:sub(i, i + len - 1)
      i = i + len
    end
    eq(feed(pieces), want, "random split")
  end
end

print(passed .. " passed")
