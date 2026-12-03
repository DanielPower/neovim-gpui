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

local function shown(key)
  for _, r in ipairs(t:rows(tree)) do
    if r.key == key then
      return true
    end
  end
  return false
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

step("rename moves the file and its buffer")
vim.cmd.edit(dir .. "/a.txt")
t:select(tree, dir .. "/a.txt")
assert(t:key(ID, "r"))
t:answer("c.txt")
t:wait(function()
  return t:rows(tree)[#t:rows(tree)].key == dir .. "/c.txt"
end)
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

step("rename into a new folder in another loaded one")
t:select(tree, dir .. "/c.txt")
assert(t:key(ID, "r"))
t:answer("src/moved/c.txt")
assert(vim.fn.filereadable(dir .. "/c.txt") == 0 and vim.fn.filereadable(dir .. "/src/moved/c.txt") == 1)
-- The old folder (the root) and the new one's nearest loaded folder (src)
-- refresh separately, and either can land first: the reveal waits for src,
-- so wait for the root too.
t:wait(function()
  return t:selected(tree) == dir .. "/src/moved/c.txt" and not shown(dir .. "/c.txt")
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

step("files made outside show up (the watcher's on from here)")
watcher_on = true
vim.fn.writefile({}, dir .. "/outside.txt")
t:wait(function()
  return shown(dir .. "/outside.txt")
end)

vim.fn.delete(dir, "rf")
print("ok")
