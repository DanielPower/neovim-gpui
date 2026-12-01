-- The Source Control panel against a real repository, without the GUI.
-- Run from the repository's root:
--   nvim --headless --clean -l plugins/test/git-explorer/git_explorer_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local t = require("neovim_gpui.testing").start()

-- A repository with one committed file, changed, and one new file.
local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
local function sh(cmd)
  local res = vim.system(cmd, { cwd = dir, text = true }):wait()
  assert(res.code == 0, table.concat(cmd, " ") .. ": " .. (res.stderr or ""))
end
sh({ "git", "init", "-q", "-b", "main" })
sh({ "git", "config", "user.email", "test@example.com" })
sh({ "git", "config", "user.name", "Test" })
vim.fn.writefile({ "one" }, dir .. "/a.txt")
sh({ "git", "add", "a.txt" })
sh({ "git", "commit", "-q", "-m", "first" })
vim.fn.writefile({ "two" }, dir .. "/a.txt")
vim.fn.writefile({ "new" }, dir .. "/b.txt")
vim.cmd.cd(dir)

require("gpui.git_explorer").setup()
t:show("git-explorer")

local function section(title)
  return t:find("git-explorer", { t = "section", title = title })
end

t:wait(function()
  return section("Changes") and #t:models("git-explorer") >= 2
end)
local changes = t:models("git-explorer")[1]
t:wait(function()
  return #t:rows(changes) == 2
end)
assert(vim.deep_equal(t:outline(changes), { "changes:a.txt", "changes:b.txt" }), vim.inspect(t:outline(changes)))
assert(not section("Staged Changes"), "nothing staged yet")

-- The menu of a change, and staging from it.
local labels = vim.tbl_map(function(e)
  return e.label
end, t:menu(changes, "changes:a.txt"))
assert(vim.deep_equal(labels, { "Open changes", "Open file", "Stage", "Discard changes" }), vim.inspect(labels))
t:menu_click(changes, "changes:a.txt", "Stage")
t:wait(function()
  return section("Staged Changes") ~= nil
end)
local staged = t:models("git-explorer")[1]
t:wait(function()
  return #t:rows(staged) == 1
end)
assert(t:rows(staged)[1].key == "staged:a.txt", vim.inspect(t:rows(staged)[1]))

-- The rows' keys: select the new file and stage it with `s`, unstage it
-- again with `u`, then stage everything with the header button's `A`.
changes = t:models("git-explorer")[2]
t:select(changes, "changes:b.txt")
assert(t:key("git-explorer", "s"))
t:wait(function()
  return #t:rows(t:models("git-explorer")[1]) == 2
end)
staged = t:models("git-explorer")[1]
t:select(staged, "staged:b.txt")
assert(t:key("git-explorer", "u"))
t:wait(function()
  return #t:rows(t:models("git-explorer")[1]) == 1
end)
assert(t:key("git-explorer", "A"))
t:wait(function()
  return #t:rows(t:models("git-explorer")[1]) == 2
end)

-- Commit (`c`): the message comes from vim.ui.input, which is a quick pick.
assert(t:key("git-explorer", "c"))
local p = t:answer("second")
assert(p.input and p.prompt == "Commit message: ", vim.inspect(p))
t:wait(function()
  return section("Staged Changes") == nil and t:find("git-explorer", { text = "  No changes" }) ~= nil
end)
local log = vim.system({ "git", "log", "--format=%s" }, { cwd = dir, text = true }):wait().stdout
assert(log == "second\nfirst\n", log)

vim.fn.delete(dir, "rf")
print("ok")
