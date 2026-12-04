-- The Git explorer panel against a real repository, without the GUI.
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
assert(not section("Staged changes"), "nothing staged yet")

-- The menu of a change, and staging from it.
local labels = vim.tbl_map(function(e)
  return e.label
end, t:menu(changes, "changes:a.txt"))
assert(vim.deep_equal(labels, { "Open changes", "Open file", "Stage", "Discard changes" }), vim.inspect(labels))
t:menu_click(changes, "changes:a.txt", "Stage")
t:wait(function()
  return section("Staged changes") ~= nil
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
  return section("Staged changes") == nil and t:find("git-explorer", { text = "  No changes" }) ~= nil
end)
local log = vim.system({ "git", "log", "--format=%s" }, { cwd = dir, text = true }):wait().stdout
assert(log == "second\nfirst\n", log)
-- It ran as a task: hooks can take a while.
t:wait(function()
  local p = t:progress("git commit")[1]
  return p and p.status == "success"
end)

-- The branch name from status's header line.
local branch = require("gpui.git_explorer")._branch_name
for line, want in pairs({
  ["main"] = "main",
  ["release-1.2...origin/release-1.2 [ahead 1]"] = "release-1.2",
  ["v2.0"] = "v2.0",
  ["No commits yet on main"] = "main",
  ["HEAD (no branch)"] = "HEAD (detached)",
}) do
  assert(branch(line) == want, line .. " -> " .. branch(line))
end
t:wait(function()
  return t:find("git-explorer", { t = "text", text = "main" }) ~= nil
end)

-- Opening one change after another reuses the diff's tab.
vim.fn.writefile({ "three" }, dir .. "/a.txt")
vim.fn.writefile({ "four" }, dir .. "/b.txt")
require("gpui.git_explorer").refresh()
t:wait(function()
  local m = t:models("git-explorer")[1]
  return m and #t:rows(m) == 2
end)
changes = t:models("git-explorer")[1]
local tabs = #vim.api.nvim_list_tabpages()
t:open(changes, "changes:a.txt")
t:wait(function()
  return #vim.api.nvim_list_tabpages() == tabs + 1 and vim.wo.diff
end)
t:open(changes, "changes:b.txt")
t:wait(function()
  return vim.fs.basename(vim.api.nvim_buf_get_name(0)) == "b.txt"
end)
assert(#vim.api.nvim_list_tabpages() == tabs + 1, "a tab per diff")
assert(vim.wo.diff and #vim.api.nvim_tabpage_list_wins(0) == 2, "b.txt isn't in a diff")

-- A click on a change or a commit opens it and leaves the keyboard in the
-- panel; Enter gives the editor the keyboard (#303).
local function current_name()
  return vim.api.nvim_buf_get_name(0)
end
local before = #t:ops("focus_editor")
t:open(changes, "changes:a.txt", "mouse")
t:wait(function()
  return vim.fs.basename(current_name()) == "a.txt" and vim.wo.diff
end)
assert(#t:ops("focus_editor") == before, "a click on a change moved the keyboard to the editor")
t:open(changes, "changes:b.txt", "key")
t:wait(function()
  return vim.fs.basename(current_name()) == "b.txt" and vim.wo.diff
end)
assert(#t:ops("focus_editor") == before + 1, "Enter on a change gives the editor the keyboard")
local history
t:wait(function()
  history = t:models("git-explorer")[#t:models("git-explorer")]
  local row = history and t:rows(history)[1]
  return row and row.key:match("^%x+$") ~= nil
end)
local sha = t:rows(history)[1].key
t:open(history, sha, "mouse")
t:wait(function()
  return vim.startswith(current_name(), "git://" .. sha:sub(1, 12))
end)
assert(#t:ops("focus_editor") == before + 1, "a click on a commit moved the keyboard to the editor")
t:open(history, sha, "key")
t:wait(function()
  return #t:ops("focus_editor") == before + 2
end)

-- Opening a new file that is the current buffer, edited and not saved
-- (#298), from the row and from its menu's "Open file": no E37, and the
-- text is kept.
vim.cmd.tabnew()
vim.fn.writefile({ "five" }, dir .. "/c.txt")
require("gpui.git_explorer").refresh()
t:wait(function()
  local m = t:models("git-explorer")[1]
  return m and m:get("changes:c.txt") ~= nil
end)
changes = t:models("git-explorer")[1]
vim.cmd.edit(dir .. "/c.txt")
local c_buf = vim.api.nvim_get_current_buf()
vim.api.nvim_buf_set_lines(c_buf, -1, -1, false, { "not saved" })
-- A handler's error is reported with vim.notify, not raised.
local errors = {}
local notify = vim.notify
vim.notify = function(msg, level, ...)
  if level == vim.log.levels.ERROR then
    errors[#errors + 1] = msg
  end
  return notify(msg, level, ...)
end
local function kept(what)
  assert(#errors == 0, what .. ": " .. table.concat(errors, "\n"))
  assert(vim.api.nvim_get_current_buf() == c_buf, what .. ": not the same buffer")
  assert(vim.bo[c_buf].modified, what .. ": the buffer isn't modified")
  assert(
    vim.deep_equal(vim.api.nvim_buf_get_lines(c_buf, 0, -1, false), { "five", "not saved" }),
    what .. ": the text wasn't kept"
  )
end
t:open(changes, "changes:c.txt", "mouse")
kept("opening the edited new file")
t:menu_click(changes, "changes:c.txt", "Open file")
kept("Open file on the edited file")
vim.notify = notify
vim.bo[c_buf].modified = false

-- Unstaging before the first commit (restore --staged can't: no HEAD).
local fresh = vim.fn.tempname()
vim.fn.mkdir(fresh, "p")
vim.system({ "git", "init", "-q", "-b", "main" }, { cwd = fresh }):wait()
vim.fn.writefile({ "x" }, fresh .. "/x.txt")
vim.system({ "git", "add", "x.txt" }, { cwd = fresh }):wait()
vim.cmd.tabonly()
vim.cmd.cd(fresh)
require("gpui.git_explorer").refresh()
t:wait(function()
  return section("Staged changes") ~= nil and #t:rows(t:models("git-explorer")[1]) == 1
end)
t:menu_click(t:models("git-explorer")[1], "staged:x.txt", "Unstage")
t:wait(function()
  return section("Staged changes") == nil
end)
vim.fn.delete(fresh, "rf")

vim.fn.delete(dir, "rf")
print("ok")
