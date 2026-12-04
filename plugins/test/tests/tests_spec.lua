-- The Tests panel against a stand-in for neotest (test/fake_neotest.lua),
-- without the GUI. Run from the repository's root:
--   nvim --headless --clean -l plugins/test/tests/tests_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)
package.path = root .. "/plugins/test/tests/?.lua;" .. package.path

local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local api = vim.api
-- Rendering after a selection waits a turn (see render_soon): let it run.
local find = t.find
t.find = function(self, ...)
  vim.wait(50, function()
    return false
  end)
  return find(self, ...)
end
local ID = "tests"

local passed = 0
local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
  passed = passed + 1
end
local function eq(a, b, what)
  check(vim.deep_equal(a, b), (what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a))
end
local function settle()
  vim.wait(80, function()
    return false
  end)
  t:flush()
end
local function text_shown(pattern)
  return t:find(ID, function(el)
    return el.t == "text" and plain(el.text):find(pattern) ~= nil
  end)
end

-- A project: two test files and a source file.
local dir = vim.uv.fs_realpath(vim.fn.tempname()) or vim.fn.tempname()
vim.fn.mkdir(dir .. "/tests", "p")
dir = vim.uv.fs_realpath(dir)
local calc = dir .. "/tests/test_calc.py"
local strs = dir .. "/tests/test_strings.py"
vim.fn.writefile({
  "from calc import add", -- 0
  "", -- 1
  "def test_add():", -- 2
  "    assert add(2, 3) == 5", -- 3
  "", -- 4
  "class TestDiv:", -- 5
  "    def test_div(self):", -- 6
  "        assert 6 / 3 == 2", -- 7
  "", -- 8
  "    def test_zero(self):", -- 9
  "        1 / 0", -- 10
}, calc)
vim.fn.writefile({ "def test_upper():", "    assert 'a'.upper() == 'A'" }, strs)
vim.fn.writefile({ "def add(a, b):", "    return a + b" }, dir .. "/calc.py")
local output = dir .. "/out.txt"
vim.fn.writefile({ "============ test session starts ============", "tests/test_calc.py:11: ZeroDivisionError", "2 passed, 1 failed" }, output)
vim.cmd.cd(dir)

local A = "neotest-python:" .. dir
local fake = require("fake_neotest")
local function pos(id, type, name, path, range, children)
  return { id = id, type = type, name = name, path = path, range = range, children = children }
end
fake.trees[A] = fake.tree(pos(dir, "dir", vim.fs.basename(dir), dir, nil, {
  pos(dir .. "/tests", "dir", "tests", dir .. "/tests", nil, {
    pos(calc, "file", "test_calc.py", calc, { 0, 0, 11, 0 }, {
      pos(calc .. "::test_add", "test", "test_add", calc, { 2, 0, 3, 25 }),
      pos(calc .. "::TestDiv", "namespace", "TestDiv", calc, { 5, 0, 10, 13 }, {
        pos(calc .. "::TestDiv::test_div", "test", "test_div", calc, { 6, 4, 7, 25 }),
        pos(calc .. "::TestDiv::test_zero", "test", "test_zero", calc, { 9, 4, 10, 13 }),
      }),
    }),
    pos(strs, "file", "test_strings.py", strs, { 0, 0, 2, 0 }, {
      pos(strs .. "::test_upper", "test", "test_upper", strs, { 0, 0, 1, 30 }),
    }),
  }),
}))
local function K(id)
  return A .. "\31" .. id
end

----------------------------------------------------------------------------
-- No neotest
----------------------------------------------------------------------------
local panel = require("gpui.tests")
panel.setup()
local state, tree, errors, log = panel._state()
t:show(ID)
t:flush()
check(text_shown("^neotest isn't installed$"), "says neotest isn't installed", t:tree(ID))
check(not t:find(ID, { t = "button", tooltip = "Run all tests" }), "no toolbar without neotest")
check(not t:find(ID, { t = "split" }), "no split for an empty state")
check(not t.status[ID], "no status item")

----------------------------------------------------------------------------
-- neotest loaded but not set up: the panel joins its setup
----------------------------------------------------------------------------
fake.install()
t:show(ID, false)
t:show(ID)
t:flush()
check(text_shown("^neotest isn't set up$"), "says neotest isn't set up", t:tree(ID))
require("neotest").setup({ adapters = {} })
check(fake.setup_cfg.consumers.gpui_tests == panel.consumer, "the panel added itself to neotest's consumers")
settle()
eq(state.neotest, "ready")
eq(t:outline(tree), {
  "adapter\31" .. A,
  "  " .. K(dir .. "/tests"),
  "    " .. K(calc),
  "      " .. K(calc .. "::test_add"),
  "      " .. K(calc .. "::TestDiv"),
  "        " .. K(calc .. "::TestDiv::test_div"),
  "        " .. K(calc .. "::TestDiv::test_zero"),
  "    " .. K(strs),
  "      " .. K(strs .. "::test_upper"),
}, "the test tree, small suites expanded")
local top = tree:get("adapter\31" .. A)
eq(top.text, vim.fs.basename(dir), "the adapter's row is its folder")
eq(top.desc, "python", "and the adapter's name")
eq(plain(top.badge), "4 tests", "with a count before anything ran")
check(tree:get(K(calc .. "::test_add")).mono, "test names are mono")
eq(tree:get(K(calc .. "::TestDiv")).icon, "braces", "namespaces")
eq(tree:get(K(dir .. "/tests")).icon, "folder", "folders")
eq(#tree:get(K(calc .. "::test_add")).badge, 0, "no status before running")
check(t:find(ID, { t = "split" }), "a split")
check(text_shown("^Select a test to see its output$"), "the output pane's empty state")
check(t:find(ID, { t = "button", tooltip = "Run the failed tests again" }) == nil)
check(t:find(ID, { t = "button", tooltip = "Run failed tests again" }).disabled, "nothing failed yet")
check(t:find(ID, { t = "button", tooltip = "Debug the nearest test (needs nvim-dap)" }).disabled, "no dap")
eq(vim.tbl_map(function(a)
  return a.id
end, t:actions(tree, K(calc .. "::test_add"))), { "run" }, "row actions without dap")

----------------------------------------------------------------------------
-- Running: busy rows, stop, streamed results, durations
----------------------------------------------------------------------------
assert(t:key(ID, "a"))
eq(fake.runs[1], { suite = true, adapter = A }, "run all")
local all = { dir, dir .. "/tests", calc, calc .. "::test_add", calc .. "::TestDiv", calc .. "::TestDiv::test_div", calc .. "::TestDiv::test_zero", strs, strs .. "::test_upper" }
fake.emit("run", A, dir, all)
settle()
check(tree:get(K(calc .. "::test_add")).busy, "a running test is busy")
check(tree:get(K(calc)).busy, "and its file")
check(tree:get("adapter\31" .. A).busy, "and its adapter")
eq(t:actions(tree, K(calc .. "::test_add"))[1].id, "stop", "running rows offer Stop")
check(not t.status[ID].busy, "the run shows in the progress item instead", t.status[ID])
eq(plain(t.status.progress.text), "Tests: 4 running")
check(t.status.progress.tooltip:find("Click to cancel", 1, true), "it can be stopped from there")
check(not t:find(ID, { t = "button", tooltip = "Stop" }).disabled, "stop is on")
assert(t:key(ID, "x"))
eq(fake.stops[1], { dir, adapter = A }, "stop stops the run by its root")

local function res(status, extra)
  return vim.tbl_extend("force", { status = status, output = output }, extra or {})
end
vim.wait(30)
fake.emit("results", A, { [calc .. "::test_add"] = res("passed", { short = "test_add PASSED" }) }, true)
settle()
check(not tree:get(K(calc .. "::test_add")).busy, "a finished test isn't busy any more")
check(tree:get(K(calc .. "::TestDiv::test_div")).busy, "the others still are")
local b = tree:get(K(calc .. "::test_add")).badge
eq(b[#b].icon, "circle-check", "passed")
eq(#b, 1, "the first result of a run has no time (it includes start-up)", b)
vim.wait(20)
fake.emit("results", A, { [calc .. "::TestDiv::test_div"] = res("passed") }, true)
settle()
b = tree:get(K(calc .. "::TestDiv::test_div")).badge
check(b[1][1]:match("^%d+ms $"), "the next one has the time since the one before", b)
vim.wait(20)
local zero_err = { message = "ZeroDivisionError: division by zero", line = 10 }
fake.emit("results", A, {
  [calc .. "::TestDiv::test_zero"] = res("failed", { short = "\27[31mE   ZeroDivisionError\27[0m\ntests/test_calc.py:11: ZeroDivisionError\n", errors = { zero_err } }),
}, true)
fake.emit("results", A, { [strs .. "::test_upper"] = res("skipped") }, true)
local final = {}
for _, id in ipairs(all) do
  final[id] = res("passed")
end
final[calc] = res("failed")
final[calc .. "::TestDiv"] = res("failed")
final[calc .. "::TestDiv::test_zero"] = res("failed", { short = "\27[31mE   ZeroDivisionError\27[0m\ntests/test_calc.py:11: ZeroDivisionError\n", errors = { zero_err } })
final[calc .. "::test_add"] = res("passed", { short = "test_add PASSED" })
final[strs .. "::test_upper"] = res("skipped")
fake.results[A] = final
fake.emit("results", A, final, false)
settle()
for _, id in ipairs(all) do
  check(not tree:get(id == dir and ("adapter\31" .. A) or K(id)).busy, "nothing busy after the run: " .. id)
end
eq(plain(tree:get("adapter\31" .. A).badge), " 1   2   1", "the adapter's summary")
eq(plain(tree:get(K(calc)).badge), " 1   2", "a file's counts")
eq(tree:get(K(calc)).badge[1].hl, "gui.error", "with dots")
b = tree:get(K(calc .. "::TestDiv::test_zero")).badge
eq(b[#b].icon, "circle-x", "failed")
b = tree:get(K(strs .. "::test_upper")).badge
eq(b[#b].icon, "circle-slash", "skipped")
check(tree:get(K(calc .. "::TestDiv::test_zero")).tooltip:find("ZeroDivisionError", 1, true), "the error in the tooltip")
check(not t.status[ID].busy, "the status item isn't busy")
check(not t.status.progress, "the progress item goes")
eq(plain(t.status[ID].text), " 1   2", "the status item counts")
eq(t.status[ID].text[1].hl, "gui.error")
eq({ t:badge(ID) }, { "1", "gui.error" }, "the failure on the tab")
check(not t:find(ID, { t = "button", tooltip = "Run failed tests again" }).disabled, "something failed")

-- Diagnostics: the failure is in a file that isn't open, so the panel
-- reports it (neotest's own consumer only covers open buffers).
local ns = api.nvim_create_namespace("gpui.tests")
local cbuf = vim.fn.bufnr(calc)
check(cbuf > 0, "a buffer for the failing file")
local diags = vim.diagnostic.get(cbuf, { namespace = ns })
eq(#diags, 1, "one diagnostic")
eq({ diags[1].lnum, diags[1].message, diags[1].source }, { 10, "ZeroDivisionError: division by zero", "test_zero" })

----------------------------------------------------------------------------
-- The output of the selected test
----------------------------------------------------------------------------
t:select(tree, K(calc .. "::TestDiv::test_zero"))
eq(t:log(log), { "E   ZeroDivisionError", "tests/test_calc.py:11: ZeroDivisionError" }, "a test's short output")
check(text_shown("^Failed"), "the header says it failed")
eq(#t:rows(errors), 1, "its error")
check(t:rows(errors)[1].item.tooltip, "the whole error in the tooltip")
eq(plain(t:rows(errors)[1].item.badge), "line 11")
t:open(errors, "1", "mouse")
eq(api.nvim_buf_get_name(0), calc, "opening the error goes to the test file")
eq(api.nvim_win_get_cursor(0)[1], 11, "at its line")
-- Again while that file is the current buffer, edited and not saved (#298):
-- the click goes to the line and keeps the text, with no E37.
do
  local buf = api.nvim_get_current_buf()
  local before = api.nvim_buf_get_lines(buf, 0, -1, false)
  api.nvim_buf_set_lines(buf, -1, -1, false, { "# not saved" })
  api.nvim_win_set_cursor(0, { 1, 0 })
  t:open(errors, "1", "mouse")
  eq(api.nvim_get_current_buf(), buf, "the same buffer")
  eq(api.nvim_win_get_cursor(0)[1], 11, "the click on the edited file goes to its line")
  check(vim.bo[buf].modified, "the buffer is still modified")
  eq(api.nvim_buf_get_lines(buf, -2, -1, false), { "# not saved" }, "the text is kept")
  api.nvim_buf_set_lines(buf, 0, -1, false, before)
  vim.bo[buf].modified = false
end
vim.cmd.enew()
t:link(log, "tests/test_calc.py", 11, 1)
eq(api.nvim_buf_get_name(0), calc, "log links resolve against the adapter's root")
t:select(tree, K(calc))
eq(t:log(log), { "============ test session starts ============", "tests/test_calc.py:11: ZeroDivisionError", "2 passed, 1 failed" }, "a file shows the run's output")
eq(#t:rows(errors), 0, "no errors for the file")
t:select(tree, K(calc .. "::TestDiv::test_div"))
eq(t:log(log)[1], "============ test session starts ============", "a test without its own output shows the run's")

-- Open a test: Enter goes there.
vim.cmd.enew()
t:open(tree, K(calc .. "::TestDiv::test_div"), "key")
eq(api.nvim_buf_get_name(0), calc, "opening a test opens its file")
eq(api.nvim_win_get_cursor(0)[1], 7, "at the test")

-- Now that the file is open, neotest's own consumer covers it: "auto"
-- leaves it alone after the next results.
fake.emit("results", A, final, false)
settle()
eq(#vim.diagnostic.get(api.nvim_get_current_buf(), { namespace = ns }), 0, "left to neotest when the file is open")

----------------------------------------------------------------------------
-- Following the cursor, nearest and file
----------------------------------------------------------------------------
api.nvim_win_set_cursor(0, { 11, 0 })
vim.api.nvim_exec_autocmds("CursorMoved", { buffer = 0 })
t:flush()
eq(t:current(tree), K(calc .. "::TestDiv::test_zero"), "the nearest test is current")
api.nvim_win_set_cursor(0, { 6, 0 })
vim.api.nvim_exec_autocmds("CursorMoved", { buffer = 0 })
t:flush()
eq(t:current(tree), K(calc .. "::TestDiv"), "a namespace can be current")
api.nvim_win_set_cursor(0, { 1, 0 })
vim.api.nvim_exec_autocmds("CursorMoved", { buffer = 0 })
t:flush()
eq(t:current(tree), nil, "nothing current above the first test")
api.nvim_win_set_cursor(0, { 4, 0 })
vim.api.nvim_exec_autocmds("CursorMoved", { buffer = 0 })
t:flush()
eq(t:current(tree), K(calc .. "::test_add"))
assert(t:key(ID, "n"))
eq(fake.runs[#fake.runs], { calc .. "::test_add", adapter = A }, "run nearest")
assert(t:key(ID, "F"))
eq(fake.runs[#fake.runs], { calc, adapter = A }, "run file")
local n_runs = #fake.runs
assert(t:key(ID, "f"))
eq(#fake.runs, n_runs + 1, "one run per failed test")
eq(fake.runs[#fake.runs], { calc .. "::TestDiv::test_zero", adapter = A }, "run failed")
t:action(tree, K(strs .. "::test_upper"), "run")
eq(fake.runs[#fake.runs], { strs .. "::test_upper", adapter = A }, "a row's run")

-- A file without tests: file and nearest are off.
vim.cmd.edit(dir .. "/calc.py")
t:flush()
check(t:find(ID, { t = "button", tooltip = "Run the current file" }).disabled, "run file is off in a file without tests")
check(t:find(ID, { t = "button", tooltip = "Run the nearest test" }).disabled, "so is nearest")
eq(t:current(tree), nil, "nothing current")

----------------------------------------------------------------------------
-- Debugging with nvim-dap
----------------------------------------------------------------------------
package.loaded["dap"] = {}
vim.cmd.edit(calc)
api.nvim_win_set_cursor(0, { 8, 0 })
t:show(ID, false)
t:show(ID)
t:flush()
check(not t:find(ID, { t = "button", tooltip = "Debug the nearest test" }).disabled, "debug with dap")
assert(t:key(ID, "d"))
eq(fake.runs[#fake.runs], { calc .. "::TestDiv::test_div", adapter = A, strategy = "dap" }, "debug nearest")
settle()
eq(vim.tbl_map(function(a)
  return a.id
end, t:actions(tree, K(calc .. "::test_add"))), { "run", "debug" }, "row actions with dap")
t:action(tree, K(calc .. "::test_add"), "debug")
eq(fake.runs[#fake.runs], { calc .. "::test_add", adapter = A, strategy = "dap" }, "a row's debug")

----------------------------------------------------------------------------
-- Run on save
----------------------------------------------------------------------------
n_runs = #fake.runs
vim.cmd("silent write")
vim.wait(300, function()
  return false
end)
eq(#fake.runs, n_runs, "nothing runs on save while watch is off")
assert(t:key(ID, "w"))
t:flush()
check(t:find(ID, { t = "button", tooltip = "Run on save" }).pressed, "watch is on")
vim.cmd("silent write")
vim.wait(300, function()
  return #fake.runs > n_runs
end)
eq(fake.runs[#fake.runs], { calc, adapter = A }, "saving a test file runs it")
vim.cmd.edit(dir .. "/calc.py")
vim.cmd("silent write")
vim.wait(300, function()
  return fake.run_lasts > 0
end)
eq(fake.run_lasts, 1, "saving another file runs the last run again")
assert(t:key(ID, "w"))

----------------------------------------------------------------------------
-- Discovery changes, the fix of a failure
----------------------------------------------------------------------------
-- A new test appears in test_strings.py.
fake.trees[A]._children[1]._children[2]._children[2] = fake.tree(pos(strs .. "::test_lower", "test", "test_lower", strs, { 3, 0, 4, 10 }))
fake.emit("discover_positions", A, fake.trees[A])
settle()
check(tree:get(K(strs .. "::test_lower")), "a new test shows up")
-- test_zero is fixed: its diagnostic goes away.
vim.cmd("bwipeout! " .. vim.fn.fnameescape(calc))
fake.emit("run", A, calc .. "::TestDiv::test_zero", { calc .. "::TestDiv::test_zero" })
fake.emit("results", A, { [calc .. "::TestDiv::test_zero"] = res("failed", { errors = { zero_err } }) }, false)
settle()
cbuf = vim.fn.bufnr(calc)
eq(#vim.diagnostic.get(cbuf, { namespace = ns }), 1, "reported again while the file is closed")
fake.emit("run", A, calc .. "::TestDiv::test_zero", { calc .. "::TestDiv::test_zero" })
settle()
check(tree:get(K(calc .. "::TestDiv::test_zero")).busy, "busy again")
fake.emit("results", A, { [calc .. "::TestDiv::test_zero"] = res("passed") }, false)
settle()
eq(#vim.diagnostic.get(cbuf, { namespace = ns }), 0, "a passing test takes its diagnostic away")
local d = state.durations[K(calc .. "::TestDiv::test_zero")]
check(d and d >= 0, "a single test's run has a duration")
check(t:find(ID, { t = "button", tooltip = "Run failed tests again" }).disabled, "nothing failed now")

----------------------------------------------------------------------------
-- The status item and toggling
----------------------------------------------------------------------------
check(t.status[ID].on_click, "the status item can be clicked")
check(t.status[ID].tooltip:find("Click to hide Tests", 1, true), "it says what a click does", t.status[ID].tooltip)

-- The command.
vim.cmd("Tests all")
eq(fake.runs[#fake.runs], { suite = true, adapter = A }, ":Tests all")

print(("tests_spec: %d checks passed"):format(passed))
vim.cmd("qa!")
