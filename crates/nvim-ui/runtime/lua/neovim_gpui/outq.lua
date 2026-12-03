-- The output queue behind gui.run (process.lua): the chunks a program's
-- stdout and stderr have written, in the order they came, taken off the
-- front a piece at a time. A plain data structure: no libuv, no timers,
-- no callbacks. When to read, pause and hand pieces over is process.lua's.

local Q = {}
Q.__index = Q

--- An empty queue.
function Q.new()
  return setmetatable({
    items = {}, -- stream, data, stream, data, ... from head to tail
    head = 1,
    tail = 0,
    bytes = 0,
  }, Q)
end

--- Add a chunk of one stream's output at the back. An empty chunk adds
--- nothing (libuv never reads one), so a piece is never empty.
function Q:push(stream, data)
  if data == "" then
    return
  end
  -- Appended at an explicit tail: take clears entries from the head, and
  -- `#` on a table with nils in front can return any border.
  local tail = self.tail
  self.items[tail + 1] = stream
  self.items[tail + 2] = data
  self.tail = tail + 2
  self.bytes = self.bytes + #data
end

--- Bytes held.
function Q:waiting()
  return self.bytes
end

function Q:empty()
  return self.head > self.tail
end

--- Drop everything held.
function Q:clear()
  self.items, self.head, self.tail, self.bytes = {}, 1, 0, 0
end

-- Where to cut a chunk to fit `room` bytes: after its last newline that
-- fits, or failing that not inside a UTF-8 character or a CSI escape, so
-- each piece is text a consumer can use on its own (the GUI drops a log
-- append that isn't valid UTF-8). 0: nothing fits.
local function cut_at(data, room)
  for at = room, math.max(1, room - 4096), -1 do
    if data:byte(at) == 10 then
      return at
    end
  end
  local cut = room
  -- Not before a continuation byte (0x80-0xBF): back to the lead byte.
  while cut > 0 and cut > room - 4 do
    local b = data:byte(cut + 1)
    if not b or b < 0x80 or b > 0xBF then
      break
    end
    cut = cut - 1
  end
  -- Not inside an escape: one that starts near the end and isn't complete
  -- by the cut waits for the next piece.
  local from = math.max(1, cut - 64)
  local esc
  local at = data:find("\27", from, true)
  while at and at <= cut do
    esc = at
    at = data:find("\27", at + 1, true)
  end
  if esc then
    local _, e = data:find("^\27%[[0-?]*[ -/]*[@-~]", esc)
    if data:byte(esc + 1) == 91 and (not e or e > cut) or esc == cut then
      cut = esc - 1
    end
  end
  return cut
end
Q.cut_at = cut_at

--- The next piece off the front: whole chunks of one stream, and the front
--- of a chunk that would take it past `max` bytes (cut by cut_at; its rest
--- stays at the head). Returns the stream and the text, never empty, or
--- nil when nothing is held.
---
--- Everything is read from `self` on each call, never kept between calls:
--- a callback the caller runs between pieces can wait (vim.wait), which
--- runs a loop turn that may push or take some.
function Q:take(max)
  local q, i = self.items, self.head
  if i > self.tail then
    return nil
  end
  local s = q[i]
  local parts, size = {}, 0
  while i < self.tail and q[i] == s and size < max do
    local data = q[i + 1]
    local room = max - size
    if #data > room then
      local cut = cut_at(data, room)
      if cut == 0 and size > 0 then
        break -- this piece ends before the chunk
      end
      -- Nothing fits and nothing is gathered yet: a byte, so a piece is
      -- never empty and the queue always moves.
      cut = math.max(cut, 1)
      parts[#parts + 1] = data:sub(1, cut)
      q[i + 1] = data:sub(cut + 1)
      size = size + cut
      break
    else
      parts[#parts + 1] = data
      size = size + #data
      q[i], q[i + 1] = nil, nil
      i = i + 2
    end
  end
  self.head = i
  self.bytes = self.bytes - size
  if i > self.tail then
    -- Emptied: start the indices again rather than let them grow.
    self.items, self.head, self.tail = {}, 1, 0
  end
  return s, #parts == 1 and parts[1] or table.concat(parts)
end

return Q
