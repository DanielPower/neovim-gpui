-- One stream's line buffer, behind gui.run's on_line (process.lua): output
-- goes in as it was read, in chunks that start and end anywhere, and comes
-- out as whole lines. The line not yet ended is kept here until its
-- newline, or until flush at exit. No libuv, no timers: when to push and
-- when to flush is the caller's.
--
-- Lines come out as they were written, without their "\n" but with any
-- "\r" and escapes: cleaning them up (a carriage return starting the line
-- again, colours) is the caller's.
--
-- The line being built is kept in its pieces and joined only when it
-- ends, so a long line that arrives in many small chunks (a progress bar)
-- costs time in proportion to its length, not its length times its chunks.
--
-- With `max`, a line is cut at that many bytes: once that much of it is
-- held, the rest is dropped until its newline. (A line that comes whole in
-- one chunk is handed over as it is; gui.run's chunks are far below max.)

local B = {}
B.__index = B

--- An empty line buffer. opts:
---   on_line(line): each whole line. Returning true stops the push it came
---     from: the rest of that chunk is dropped (gui.run's job stopped).
---   on_partial(piece, buf): after a push that leaves a line unfinished,
---     with the part of the chunk after its last newline; buf:partial()
---     has the line so far. Past max the piece is still passed though it
---     isn't kept, so pieces shown as they come can add up to more than
---     partial() holds.
---   max: bytes at which a line is cut (nil: no cap).
function B.new(opts)
  opts = opts or {}
  return setmetatable({
    on_line = opts.on_line,
    on_partial = opts.on_partial,
    max = opts.max,
    parts = {}, -- the unfinished line's pieces
    bytes = 0, -- and their length
  }, B)
end

local function cut(self, line)
  return self.max and line:sub(1, self.max) or line
end

--- Add a chunk: hands each line it ends to on_line, then what's left (a
--- line not ended yet) to on_partial.
function B:push(text)
  -- A finished line's pieces are let go before on_line, so a callback
  -- that waits (vim.wait) and lets a turn run inside it, pushing here
  -- again, starts from an empty line, not this one.
  local parts = self.parts
  local from = 1
  while true do
    local nl = text:find("\n", from, true)
    if not nl then
      break
    end
    local line = text:sub(from, nl - 1)
    if #parts > 0 then
      parts[#parts + 1] = line
      line = cut(self, table.concat(parts))
      parts = {}
      self.parts = parts
      self.bytes = 0
    end
    if self.on_line and self.on_line(line) then
      return
    end
    from = nl + 1
  end
  if from <= #text then
    local rest = text:sub(from)
    if not self.max or self.bytes < self.max then
      parts[#parts + 1] = rest
      self.bytes = self.bytes + #rest
    end
    if self.on_partial then
      self.on_partial(rest, self)
    end
  end
end

--- The unfinished line so far ("" if none), cut at max. Joins its pieces
--- (and keeps them joined), so call it when needed, not on every push.
function B:partial()
  local parts = self.parts
  if #parts > 1 then
    parts[1] = table.concat(parts)
    for i = #parts, 2, -1 do
      parts[i] = nil
    end
  end
  return cut(self, parts[1] or "")
end

--- Whether a line has begun and not ended.
function B:pending()
  return #self.parts > 0
end

--- At the end of the output: hands the unfinished line, if any, to
--- on_line as a line of its own, and empties the buffer.
function B:flush()
  local parts = self.parts
  if #parts > 0 then
    self.parts = {}
    self.bytes = 0
    if self.on_line then
      self.on_line(cut(self, table.concat(parts)))
    end
  end
end

return B
