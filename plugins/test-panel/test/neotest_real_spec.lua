-- The Tests panel with the real neotest and neotest-python running pytest,
-- without the GUI. Needs those checked out next to each other (neotest,
-- nvim-nio, plenary.nvim, neotest-python, and a folder with a compiled
-- python tree-sitter parser in parser/python.so) and pytest:
--
--   NEOTEST_DEPS=/path/to/deps nvim --headless --clean -l plugins/test-panel/test/neotest_real_spec.lua
--
-- TEST_PANEL_MODE=consumer lists the panel in neotest's consumers; by
-- default (attach) neotest is set up without it, before the panel, and the
-- panel finds neotest's client itself.

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
local deps = assert(vim.env.NEOTEST_DEPS, "set NEOTEST_DEPS")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root .. "/plugins/test-panel")
for _, p in ipairs({ "nvim-nio", "plenary.nvim", "neotest", "neotest-python", "tsparsers" }) do
  vim.opt.rtp:append(deps .. "/" .. p)
end
local mode = vim.env.TEST_PANEL_MODE or "attach"

local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local ID = "test-panel"
local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
end

-- A pytest project with a pass, a failure and a skip.
local dir = vim.fn.tempname()
vim.fn.mkdir(dir .. "/tests", "p")
dir = vim.uv.fs_realpath(dir)
vim.fn.writefile({ "def add(a, b):", "    return a + b" }, dir .. "/calc.py")
vim.fn.writefile({}, dir .. "/conftest.py")
vim.fn.writefile({}, dir .. "/tests/__init__.py")
vim.fn.writefile({
  "import pytest",
  "from calc import add",
  "",
  "def test_add():",
  "    assert add(2, 3) == 5",
  "",
  "def test_bad():",
  "    assert add(2, 2) == 5",
  "",
  "@pytest.mark.skip(reason='later')",
  "def test_later():",
  "    pass",
}, dir .. "/tests/test_calc.py")
vim.cmd.cd(dir)

local panel = require("test_panel")
local cfg = {
  adapters = { require("neotest-python")({ runner = "pytest", python = vim.env.PYTHON or "python3" }) },
  output_panel = { enabled = false },
}
if mode == "consumer" then
  cfg.consumers = { test_panel = panel.consumer }
end
require("neotest").setup(cfg)
panel.setup()
local state, tree, _, log = panel._state()
t:show(ID)
vim.cmd.edit(dir .. "/tests/test_calc.py")
t:wait(function()
  return state.neotest == "ready" and #state.adapters == 1 and state.nodes[state.adapters[1] .. "\31" .. dir .. "/tests/test_calc.py::test_bad"] ~= nil
end, 20000)
check(state.raw_listeners == (mode == "attach"), "attached " .. mode)
local A = state.adapters[1]
local function K(id)
  return A .. "\31" .. id
end
local file = dir .. "/tests/test_calc.py"
vim.wait(150, function()
  return false
end)
t:flush()
print(table.concat(t:outline(tree), "\n"))

-- Run all, from the toolbar.
assert(t:key(ID, "a"))
t:wait(function()
  local r = state.results[A] or {}
  return r[file .. "::test_bad"] and next(state.roots[A]) == nil
end, 30000)
t:wait(function()
  t:flush()
  return tree:get(K(file .. "::test_bad")) and #tree:get(K(file .. "::test_bad")).badge > 0
end)
local bad = tree:get(K(file .. "::test_bad"))
check(bad.badge[#bad.badge].icon == "circle-x", "test_bad failed", bad.badge)
local ok = tree:get(K(file .. "::test_add"))
check(ok.badge[#ok.badge].icon == "circle-check", "test_add passed", ok.badge)
local later = tree:get(K(file .. "::test_later"))
check(later.badge[#later.badge].icon == "circle-slash", "test_later skipped", later.badge)
print("adapter badge: " .. plain(tree:get("adapter\31" .. A).badge))
print("durations: " .. vim.inspect(vim.tbl_map(function(v)
  return math.floor(v)
end, state.durations)))

-- Its output and error.
t:select(tree, K(file .. "::test_bad"))
vim.wait(50)
local lines = t:log(log)
check(#lines > 0, "test_bad has output")
print("output of test_bad:\n  " .. table.concat(lines, "\n  "))
local errs = state.results[A][file .. "::test_bad"].errors
check(errs and errs[1] and errs[1].line == 7, "the error's line", errs)

-- Diagnostics: the file is open, so neotest's own consumer has it (auto).
local nt_ns = vim.api.nvim_create_namespace("neotest")
local my_ns = vim.api.nvim_create_namespace("test_panel")
t:wait(function()
  return #vim.diagnostic.get(0, { namespace = nt_ns }) > 0
end, 5000)
check(#vim.diagnostic.get(0, { namespace = my_ns }) == 0, "no duplicate in the panel's namespace")

-- Nearest: on test_add's line.
vim.api.nvim_win_set_cursor(0, { 5, 0 })
vim.api.nvim_exec_autocmds("CursorMoved", { buf = 0 })
t:flush()
check(t:current(tree) == K(file .. "::test_add"), "test_add is current", t:current(tree))
assert(t:key(ID, "n"))
t:wait(function()
  return (state.roots[A] or {})[file .. "::test_add"] ~= nil
end, 5000)
t:wait(function()
  t:flush()
  return tree:get(K(file .. "::test_add")).busy
end, 3000)
t:wait(function()
  return next(state.roots[A]) == nil
end, 30000)
t:wait(function()
  t:flush()
  return not tree:get(K(file .. "::test_add")).busy
end, 3000)
print("test_add alone: " .. math.floor(state.durations[K(file .. "::test_add")] or -1) .. "ms")

-- Fix the failure and run failed again: it passes, the status item says 0.
vim.fn.writefile({
  "import pytest",
  "from calc import add",
  "",
  "def test_add():",
  "    assert add(2, 3) == 5",
  "",
  "def test_bad():",
  "    assert add(2, 2) == 4",
  "",
  "@pytest.mark.skip(reason='later')",
  "def test_later():",
  "    pass",
}, file)
assert(t:key(ID, "f"))
t:wait(function()
  local r = state.results[A][file .. "::test_bad"]
  return r and r.status == "passed" and next(state.roots[A]) == nil
end, 30000)
vim.wait(150, function()
  return false
end)
t:flush()
check(plain(t.status[ID].text):match("^ 2$") or plain(t.status[ID].text):match(" 2"), "status counts", t.status[ID])
print("status: " .. plain(t.status[ID].text))
print("neotest_real_spec (" .. mode .. "): ok")
vim.cmd("qa!")
