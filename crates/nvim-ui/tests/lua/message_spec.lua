-- Messages that say where they come from (#128): require("neovim_gpui").message
-- and require("gpui.message"), in the app and outside it. Run from the
-- repository's root:
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/message_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
local root = vim.fn.fnamemodify(here .. "/../../../..", ":p"):gsub("/$", "")
vim.opt.rtp:prepend(here .. "/../../runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

-- What vim.notify gets.
local said = {}
vim.notify = function(msg, level, opts)
  said[#said + 1] = { msg = msg, level = level, opts = opts }
end
local function take()
  local out = said
  said = {}
  return out
end

local function step(what)
  print("  " .. what)
end

step("the prefix, the title and the level")
local gui = require("neovim_gpui.testing").start().gui
gui.message("File tree", "Rename failed: EACCES", vim.log.levels.ERROR)
eq(take(), { {
  msg = "File tree: Rename failed: EACCES",
  level = vim.log.levels.ERROR,
  opts = { title = "File tree" },
} })

step("INFO when no level is given, and any value as the message")
gui.message("neovim-gpui", 42)
eq(take(), { { msg = "neovim-gpui: 42", level = vim.log.levels.INFO, opts = { title = "neovim-gpui" } } })

step("the bundled plugins' helper is the same function in the app")
eq(require("gpui.message"), gui.message)

step("a usage error names its command's panel first")
require("gpui.terminal").setup()
vim.cmd("Terminal bogus")
eq(take(), { {
  msg = "Terminal: unknown argument bogus for :Terminal (close, kill, new, next, prev, toggle)",
  level = vim.log.levels.ERROR,
  opts = { title = "Terminal" },
} })

step("an unknown argument names the command, from the panel")
require("gpui.tasks").setup()
vim.cmd("Tasks bogus")
local got = take()
eq(#got, 1, vim.inspect(got))
assert(got[1].msg:find("^Tasks: unknown argument bogus for :Tasks %("), got[1].msg)
eq(got[1].opts, { title = "Tasks" })

step("outside the app, a plugin says the same")
package.loaded["gpui.message"] = nil
package.loaded["neovim_gpui.message"] = nil
table.insert(package.loaders, 1, function(name)
  if name == "neovim_gpui.message" then
    error("module 'neovim_gpui.message' not found")
  end
end)
local outside = require("gpui.message")
assert(outside ~= gui.message, "expected the fallback")
outside("Terminal", "can't start bash", vim.log.levels.WARN)
outside("Tests", "no tests found")
eq(take(), {
  { msg = "Terminal: can't start bash", level = vim.log.levels.WARN, opts = { title = "Terminal" } },
  { msg = "Tests: no tests found", level = vim.log.levels.INFO, opts = { title = "Tests" } },
})

print("ok")
os.exit(0)
