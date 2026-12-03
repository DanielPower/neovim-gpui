-- The branch picker against a real repository, without the GUI. Run from
-- the repository's root:
--   nvim --headless --clean -l plugins/test/branch-picker/branch_picker_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local ID = "branch-picker"

local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
local function sh(cmd)
  local res = vim.system(cmd, { cwd = dir, text = true }):wait()
  assert(res.code == 0, table.concat(cmd, " ") .. ": " .. (res.stderr or ""))
  return vim.trim(res.stdout)
end
sh({ "git", "init", "-q", "-b", "main" })
sh({ "git", "config", "user.email", "test@example.com" })
sh({ "git", "config", "user.name", "Test" })
vim.fn.writefile({ "one" }, dir .. "/a.txt")
sh({ "git", "add", "a.txt" })
sh({ "git", "commit", "-q", "-m", "first" })
sh({ "git", "branch", "release-1.2" })
vim.cmd.cd(dir)

local function step(what)
  print("  " .. what)
end

local function shown()
  t:flush()
  local op = t.status[ID]
  return op and op.text and plain(op.text) or nil
end
-- The quick pick waiting to be answered.
local function picker()
  t:flush()
  return t.pickers[1]
end

require("gpui.branch_picker").setup()

step("the status item names the branch")
t:wait(function()
  return shown() == "main"
end)

step("the picker lists branches, newest first, with a way to make one")
t:status_click(ID)
t:wait(picker)
local p = picker()
assert(p.prompt == "Switch to branch", vim.inspect(p))
assert(p.items[1] == "Create a new branch\u{2026}", vim.inspect(p.items))
assert(vim.tbl_contains(p.items, "main  (current)") and vim.tbl_contains(p.items, "release-1.2"), vim.inspect(p.items))
assert(p.icons and p.icons[1] == "plus" and p.icons[2] == "git-branch", vim.inspect(p.icons))

step("picking a branch switches to it")
local i
for n, label in ipairs(p.items) do
  if label == "release-1.2" then
    i = n
  end
end
t:answer(i)
t:wait(function()
  return shown() == "release-1.2"
end)
assert(sh({ "git", "branch", "--show-current" }) == "release-1.2")

step("a new branch")
t:status_click(ID)
t:wait(picker)
t:answer(1)
t:answer("feature/x")
t:wait(function()
  return shown() == "feature/x"
end)

vim.fn.delete(dir, "rf")
print("ok")
