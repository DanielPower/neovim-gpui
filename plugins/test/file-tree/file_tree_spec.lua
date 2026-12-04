-- The file tree against a real folder, without the GUI. Run from the
-- repository's root:
--   nvim --headless --clean -l plugins/test/file-tree/file_tree_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local t = require("neovim_gpui.testing").start()
local tree
local ID = "file-tree"

local dir = vim.fs.normalize(vim.fn.resolve(vim.fn.tempname()))
vim.fn.mkdir(dir .. "/src/deep", "p")
vim.fn.writefile({ "a" }, dir .. "/a.txt")
vim.fn.writefile({ "b" }, dir .. "/b.txt")
vim.fn.writefile({ "m" }, dir .. "/src/main.lua")
vim.fn.writefile({ "x" }, dir .. "/src/deep/x.lua")
vim.fn.mkdir(dir .. "/.git", "p")
vim.cmd.cd(dir)

local function step(what)
  print("  " .. what)
end

-- File operations must update the tree themselves, so the watcher is muted
-- (its events are dropped, as macOS sometimes does) until the last step, which
-- needs it.
local watcher_on = false
local new_fs_event = vim.uv.new_fs_event
vim.uv.new_fs_event = function()
  local w = new_fs_event()
  if not w then
    return nil
  end
  return {
    start = function(_, path, flags, cb)
      return w:start(path, flags, function(...)
        if watcher_on then
          cb(...)
        end
      end)
    end,
    stop = function()
      return w:stop()
    end,
    close = function()
      return w:close()
    end,
  }
end

-- A folder's scan can be held back (its result kept until released), to
-- make one scan finish after another.
local held = {} -- dir -> false while held, or the held result's callback
local fs_scandir = vim.uv.fs_scandir
vim.uv.fs_scandir = function(path, cb)
  return fs_scandir(path, function(...)
    if held[path] == false then
      local args = { ... }
      held[path] = function()
        cb(unpack(args))
      end
    else
      cb(...)
    end
  end)
end
local function release(path)
  local done = held[path]
  held[path] = nil
  if done then
    done()
  end
end

-- Pairs of keys the tree must never have at once (a renamed file in its old
-- place and its new one), and pairs it must have one of (a file renamed
-- within its folder), checked against every batch sent to the GUI.
local never_both, one_of = {}, {}
local bad_batch
local take = t._take
t._take = function(self, op)
  take(self, op)
  if op.op == "model" and tree and op.id == tree.id then
    for _, pair in ipairs(never_both) do
      if tree._nodes[pair[1]] and tree._nodes[pair[2]] then
        bad_batch = bad_batch or (pair[1] .. " and " .. pair[2] .. " both listed")
      end
    end
    for _, pair in ipairs(one_of) do
      if not tree._nodes[pair[1]] and not tree._nodes[pair[2]] then
        bad_batch = bad_batch or (pair[1] .. " and " .. pair[2] .. " both gone")
      end
    end
  end
end

local function shown_in(model, key)
  for _, r in ipairs(t:rows(model)) do
    if r.key == key then
      return true
    end
  end
  return false
end
local function shown(key)
  return shown_in(tree, key)
end

require("gpui.file_tree").setup()
t:show(ID)
t:wait(function()
  tree = t:models(ID)[1]
  return tree and #t:rows(tree) == 3
end)

step("folders first, .git hidden")
assert(vim.deep_equal(t:outline(tree), { dir .. "/src", dir .. "/a.txt", dir .. "/b.txt" }), vim.inspect(t:outline(tree)))

step("opening a folder loads it")
t:expand(tree, dir .. "/src", true)
t:wait(function()
  return #t:rows(tree) == 5
end)

step("the current file is revealed")
vim.cmd.edit(dir .. "/src/deep/x.lua")
t:wait(function()
  return t:selected(tree) == dir .. "/src/deep/x.lua"
end)

step("opening the current file with unsaved changes keeps them (#298)")
-- A handler's error is reported with vim.notify, not raised.
local errors = {}
local notify = vim.notify
vim.notify = function(msg, level, ...)
  if level == vim.log.levels.ERROR then
    errors[#errors + 1] = msg
  end
  return notify(msg, level, ...)
end
vim.api.nvim_buf_set_lines(0, 0, -1, false, { "changed" })
vim.api.nvim_win_set_cursor(0, { 1, 3 })
t:open(tree, dir .. "/src/deep/x.lua")
assert(vim.fs.normalize(vim.api.nvim_buf_get_name(0)) == dir .. "/src/deep/x.lua")
assert(vim.bo.modified, "the changes are gone")
assert(vim.api.nvim_buf_get_lines(0, 0, -1, false)[1] == "changed")
assert(vim.deep_equal(vim.api.nvim_win_get_cursor(0), { 1, 3 }))
-- Another file, then back: its buffer is loaded, so :buffer, not :edit.
t:open(tree, dir .. "/a.txt")
assert(vim.fs.basename(vim.api.nvim_buf_get_name(0)) == "a.txt")
t:open(tree, dir .. "/src/deep/x.lua")
assert(vim.fs.normalize(vim.api.nvim_buf_get_name(0)) == dir .. "/src/deep/x.lua")
assert(vim.api.nvim_buf_get_lines(0, 0, -1, false)[1] == "changed")
vim.notify = notify
assert(#errors == 0, table.concat(errors, "\n"))
t:wait(function()
  return t:selected(tree) == dir .. "/src/deep/x.lua"
end)

step("y copies the selected path")
assert(t:key(ID, "y"))
assert(vim.fn.getreg('"') == dir .. "/src/deep/x.lua", vim.fn.getreg('"'))

step("rename doesn't replace a file that's there")
t:select(tree, dir .. "/a.txt")
assert(t:key(ID, "r"))
local p = t:answer("b.txt")
assert(p.input, vim.inspect(p))
assert(vim.fn.readfile(dir .. "/b.txt")[1] == "b", "b.txt was replaced")
assert(vim.fn.filereadable(dir .. "/a.txt") == 1, "a.txt went")

step("rename moves the file and its buffer, in place in its folder")
never_both[#never_both + 1] = { dir .. "/a.txt", dir .. "/c.txt" }
one_of[#one_of + 1] = { dir .. "/a.txt", dir .. "/c.txt" }
vim.cmd.edit(dir .. "/a.txt")
t:select(tree, dir .. "/a.txt")
assert(t:key(ID, "r"))
t:answer("c.txt")
t:wait(function()
  assert(not bad_batch, bad_batch)
  return t:rows(tree)[#t:rows(tree)].key == dir .. "/c.txt" and t:selected(tree) == dir .. "/c.txt"
end)
table.remove(one_of) -- c.txt moves on below
assert(vim.fn.filereadable(dir .. "/a.txt") == 0 and vim.fn.readfile(dir .. "/c.txt")[1] == "a")
assert(vim.fs.normalize(vim.api.nvim_buf_get_name(0)) == dir .. "/c.txt", vim.api.nvim_buf_get_name(0))

step("a new file (and a folder on the way) from the menu")
t:menu_click(tree, dir .. "/b.txt", "New file\u{2026}")
t:answer("new/n.txt")
t:wait(function()
  return t:selected(tree) == dir .. "/new/n.txt"
end)
assert(vim.fn.filereadable(dir .. "/new/n.txt") == 1)
assert(shown(dir .. "/new"), vim.inspect(t:outline(tree)))

step("a new file in a new folder inside a loaded one")
t:menu_click(tree, dir .. "/src/main.lua", "New file\u{2026}")
t:answer("src/made/deeper/m.txt")
t:wait(function()
  return t:selected(tree) == dir .. "/src/made/deeper/m.txt"
end)
assert(shown(dir .. "/src/made"), vim.inspect(t:outline(tree)))

step("a new folder in a new folder")
t:menu_click(tree, dir .. "/b.txt", "New file\u{2026}")
t:answer("made2/sub/")
t:wait(function()
  return t:selected(tree) == dir .. "/made2/sub"
end)
assert(shown(dir .. "/made2"), vim.inspect(t:outline(tree)))

step("rename into a new folder in another loaded one, never listed in both")
never_both[#never_both + 1] = { dir .. "/c.txt", dir .. "/src/moved/c.txt" }
t:select(tree, dir .. "/c.txt")
assert(t:key(ID, "r"))
-- The old folder (the root) and the new one's nearest loaded folder (src)
-- rescan separately and can finish in either order. Hold the root's scan
-- until src's has landed: the file mustn't show in both meanwhile.
held[dir] = false
t:answer("src/moved/c.txt")
assert(vim.fn.filereadable(dir .. "/c.txt") == 0 and vim.fn.filereadable(dir .. "/src/moved/c.txt") == 1)
t:wait(function()
  assert(not bad_batch, bad_batch)
  if t:selected(tree) == dir .. "/src/moved/c.txt" then
    release(dir)
  end
  return held[dir] == nil and t:selected(tree) == dir .. "/src/moved/c.txt" and not shown(dir .. "/c.txt")
end)
assert(shown(dir .. "/src/moved"), vim.inspect(t:outline(tree)))

step("delete asks first")
t:select(tree, dir .. "/b.txt")
assert(t:key(ID, "d"))
t:answer(2) -- Cancel
assert(vim.fn.filereadable(dir .. "/b.txt") == 1, "cancel deleted it")
assert(t:key(ID, "d"))
t:answer(1)
t:wait(function()
  return not shown(dir .. "/b.txt")
end)
assert(vim.fn.filereadable(dir .. "/b.txt") == 0)

assert(not bad_batch, bad_batch)

step("files made outside show up (the watcher's on from here)")
watcher_on = true
vim.fn.writefile({}, dir .. "/outside.txt")
t:wait(function()
  return shown(dir .. "/outside.txt")
end)

step("setup() again keeps the tree (#293: a config run on each UIEnter)")
require("gpui.file_tree").setup()
t:show(ID)
t:wait(function()
  local again = t:models(ID)[1]
  return again and shown_in(again, dir .. "/outside.txt")
end)

vim.fn.delete(dir, "rf")
print("ok")
