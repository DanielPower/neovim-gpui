-- The file tree against a real folder, without the GUI. Run from the
-- repository's root:
--   nvim --headless --clean -l plugins/test/file-tree/file_tree_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local t = require("neovim_gpui.testing").start()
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

require("gpui.file_tree").setup()
t:show(ID)
local tree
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

step("delete asks first")
t:select(tree, dir .. "/b.txt")
assert(t:key(ID, "d"))
t:answer(2) -- Cancel
assert(vim.fn.filereadable(dir .. "/b.txt") == 1, "cancel deleted it")
assert(t:key(ID, "d"))
t:answer(1)
t:wait(function()
  for _, r in ipairs(t:rows(tree)) do
    if r.key == dir .. "/b.txt" then
      return false
    end
  end
  return true
end)
assert(vim.fn.filereadable(dir .. "/b.txt") == 0)

step("files made outside show up")
vim.fn.writefile({}, dir .. "/outside.txt")
t:wait(function()
  for _, r in ipairs(t:rows(tree)) do
    if r.key == dir .. "/outside.txt" then
      return true
    end
  end
end)

vim.fn.delete(dir, "rf")
print("ok")
