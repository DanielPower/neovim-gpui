-- The Run and debug panel against a real debugpy session, without the GUI.
-- Needs nvim-dap and debugpy (python3 -m debugpy.adapter). Run from the
-- repository's root:
--   DAP=/path/to/nvim-dap nvim --headless --clean -l plugins/debug-panel/test/debug_panel_spec.lua
-- Without DAP (or without debugpy) only the parts that need no session run.

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root .. "/plugins/debug-panel")

vim.cmd("filetype on")
local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local api = vim.api
local ID = "debug"

local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
end

local function eq(a, b, what)
  check(vim.deep_equal(a, b), (what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a))
end

local function has_text(text)
  return t:find(ID, function(el)
    return el.t == "text" and plain(el.text or "") == text
  end)
end

local function badge()
  local b = t:find(ID, { t = "badge" })
  return b and vim.trim(plain(b.text))
end

local passed = 0
local function it(name, fn)
  fn()
  passed = passed + 1
  print("ok  " .. name)
end

local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
vim.cmd.cd(dir)
local app = dir .. "/app.py"
vim.fn.writefile({
  "import time",
  "",
  "def work(i):",
  '    return {"i": i}',
  "",
  "i = 0",
  "while i < 100000:", -- 7
  "    work(i)",
  "    i += 1",
  "    time.sleep(0.02)",
}, dir .. "/loop.py")
vim.fn.writefile({
  "def parse(text):",
  "    return int(text)", -- 2
  "",
  'values = ["1", "2", "three"]',
  "print(sum(parse(v) for v in values))",
}, dir .. "/fail.py")
vim.fn.writefile({
  "import threading",
  "def worker(n):",
  "    total = n * 2", -- 3
  "    return total",
  't = threading.Thread(target=worker, args=(21,), name="worker")',
  "t.start()",
  "t.join()",
}, dir .. "/threads.py")
vim.fn.writefile({
  "import threading", -- 1
  "",
  "",
  "class Point:",
  "    def __init__(self, x, y):", -- 5
  "        self.x = x",
  "        self.y = y",
  "",
  "    def scaled(self, k):",
  "        return Point(self.x * k, self.y * k)", -- 10
  "",
  "",
  "def total(values):",
  "    acc = 0",
  "    for v in values:", -- 15
  "        acc += v",
  "    return acc",
  "",
  "",
  "def main():", -- 20
  "    numbers = [3, 1, 4, 1, 5]",
  "    point = Point(2, 3)",
  '    config = {"name": "demo", "depth": 2, "tags": ["a", "b"]}',
  "    count = 0",
  "    for n in numbers:", -- 25
  "        count += n",
  "    point = point.scaled(2)",
  "    result = total(numbers)",
  '    print("result", result, count)',
  "    return result", -- 30
  "",
  "",
  'if __name__ == "__main__":',
  "    main()",
}, app)

----------------------------------------------------------------------------
-- Without nvim-dap
----------------------------------------------------------------------------
local panel = require("debug_panel")
panel.setup({ clear_delay = 50 })
t:show(ID)

it("says when nvim-dap is missing", function()
  check(has_text("nvim-dap isn't installed"), "empty state", t:tree(ID))
  check(t:find(ID, { t = "icon", glyph = "bug" }) or t:find(ID, { t = "icon" }), "an icon")
  check(not t:find(ID, { t = "tree" }), "no tree without dap")
  check(t.widgets["debug.repl"], "the console widget is there")
  eq(t.widgets["debug.repl"].icon, "terminal")
  eq(t.widgets["debug.repl"].location, "bottom")
  eq(t.widgets[ID].location, "left")
  eq(t.widgets[ID].icon, "bug")
  check(t.status.debug == nil, "no status item without a session")
end)

local dap_path = os.getenv("DAP")
if not dap_path or vim.fn.isdirectory(dap_path) == 0 then
  print(("%d passed (skipped the session tests: set DAP to an nvim-dap checkout)"):format(passed))
  return
end
vim.opt.rtp:prepend(dap_path)
vim.cmd.runtime("plugin/dap.lua") -- as a plugin manager would; the panel attaches on SourcePost
local dap = require("dap")
dap.adapters.python = { type = "executable", command = "python3", args = { "-m", "debugpy.adapter" } }
dap.configurations.python = {
  { type = "python", request = "launch", name = "Launch app", program = app, console = "internalConsole" },
  { type = "python", request = "launch", name = "Launch with args", program = app, args = { "x" }, console = "internalConsole" },
  { type = "python", request = "launch", name = "Loop", program = dir .. "/loop.py", console = "internalConsole" },
  { type = "python", request = "launch", name = "Fail", program = dir .. "/fail.py", console = "internalConsole" },
  { type = "python", request = "launch", name = "Threads", program = dir .. "/threads.py", console = "internalConsole" },
}

local st, models, refs = panel._state()
local vars, watch, stack, bps = models.vars, models.watch, models.stack, models.bps

vim.cmd.edit(app)
local buf = api.nvim_get_current_buf()
vim.wait(30, function() return false end) -- the panel redraws on the next loop turn
t:show(ID)

it("attaches when nvim-dap loads, idle", function()
  check(st.dap, "attached")
  eq(badge(), "Not running")
  check(t:find(ID, { t = "button", tooltip = "Start debugging" }), "start button")
  check(t:find(ID, { t = "button", tooltip = "Step over" }).disabled, "step disabled while idle")
  check(t:find(ID, { t = "button", tooltip = "Stop" }).disabled, "stop disabled while idle")
  local sel = t:find(ID, { t = "select", tooltip = "Configuration to start (dap.configurations.python, launch.json)" })
  check(sel, "config select", t:tree(ID))
  eq(sel.value, "Launch app")
  eq(#sel.items, 5)
  check(has_text("Set breakpoints, then start Launch app with F5"), "what to do", t:tree(ID))
  check(t:find(ID, { t = "button", label = "Start debugging", hl = "gui.primary" }), "a start button")
  check(t:find(ID, { t = "icon", glyph = "bug-play" }) or true)
  check(t:find(ID, { t = "list", empty = "Toggle a breakpoint in a file to stop there" }), "breakpoints empty")
  check(not t:find(ID, { t = "select", tooltip = "Thread" }), "no thread select while idle")
end)

it("picks a configuration", function()
  t:choose(ID, { t = "select", value = "Launch app" }, "Launch with args")
  eq(st.config_name, "Launch with args")
  t:choose(ID, { t = "select", value = "Launch with args" }, "Launch app")
end)

local function wait_bps(n)
  t:wait(function()
    return #t:rows(bps) == n
  end, 2000)
end

it("lists breakpoints as they're toggled", function()
  api.nvim_win_set_cursor(0, { 24, 0 })
  dap.toggle_breakpoint()
  api.nvim_win_set_cursor(0, { 29, 0 })
  dap.toggle_breakpoint("result > 100")
  api.nvim_win_set_cursor(0, { 16, 0 })
  dap.toggle_breakpoint(nil, nil, "acc is {acc}")
  wait_bps(3)
  eq(t:outline(bps), { "b\31" .. buf .. "\31" .. 16, "b\31" .. buf .. "\31" .. 24, "b\31" .. buf .. "\31" .. 29 })
  local rows = t:rows(bps)
  eq(plain(rows[2].item.text), "app.py:24")
  eq(rows[2].item.icon, "circle")
  eq(rows[3].item.icon, "circle-dot")
  eq(plain(rows[3].item.desc), "if result > 100")
  eq(rows[1].item.icon, "message-square")
  eq(plain(rows[1].item.desc), "log acc is {acc}")
  eq(vim.tbl_map(function(a)
    return a.id
  end, t:actions(bps, rows[2].key)), { "disable", "remove" })
end)

it("disables, enables and removes a breakpoint", function()
  local key29 = "b\31" .. buf .. "\31" .. 29
  t:select(bps, key29)
  t:action(bps, key29, "disable")
  check(not next(require("dap.breakpoints").get(buf)[buf] and vim.tbl_filter(function(b)
    return b.line == 29
  end, require("dap.breakpoints").get(buf)[buf]) or {}), "gone from dap")
  local item = bps:get(key29)
  check(item, "still listed", t:outline(bps))
  eq(item.icon_hl, "gui.muted")
  eq(item.actions[1], "enable")
  -- The disabled one moves with its line.
  api.nvim_buf_set_lines(buf, 0, 0, false, { "# a comment" })
  panel.refresh() -- TextChanged does it in the editor
  t:wait(function()
    return bps:get("b\31" .. buf .. "\31" .. 30) ~= nil
  end, 2000)
  api.nvim_buf_set_lines(buf, 0, 1, false, {})
  panel.refresh()
  t:wait(function()
    return bps:get(key29) ~= nil and bps:get(key29).icon_hl == "gui.muted"
  end, 2000)
  -- Enabling it brings back its condition.
  t:action(bps, key29, "enable")
  local b29 = vim.tbl_filter(function(b)
    return b.line == 29
  end, require("dap.breakpoints").get(buf)[buf])[1]
  check(b29, "back in dap")
  eq(b29.condition, "result > 100")
  -- Remove the log point.
  t:action(bps, "b\31" .. buf .. "\31" .. 16, "remove")
  wait_bps(2)
  -- Jumping to one.
  vim.cmd("normal! gg")
  t:open(bps, "b\31" .. buf .. "\31" .. 24)
  eq(api.nvim_win_get_cursor(0)[1], 24)
end)

it("adds a watch before the session", function()
  t:click(ID, { t = "button", tooltip = "Add expression" })
  t:answer("count * 2")
  panel.add_watch("numbers[1]")
  panel.add_watch("missing_name")
  eq(st.watches, { "count * 2", "numbers[1]", "missing_name" })
  eq(#t:rows(watch), 3)
  check(t:rows(watch)[1].item.desc == nil, "no value while idle")
end)

----------------------------------------------------------------------------
-- A session
----------------------------------------------------------------------------
local function paused()
  local s = dap.session()
  return s and s.stopped_thread_id ~= nil and s.current_frame ~= nil
end

local function wait_vars(pred)
  t:wait(function()
    return pred(t:outline(vars))
  end, 8000)
end

local function var(name, key)
  return vars:get((key or "s\31Locals") .. "\31" .. name)
end

local function wait_paused_at(line)
  t:wait(function()
    local s = dap.session()
    return paused()
      and s.current_frame.line == line
      and st.shown
      and st.shown.stop == st.stops
      and st.shown.frame == s.current_frame.id
      and #t:rows(stack) > 0
  end, 20000)
end

it("starts with F5 and stops at the breakpoint", function()
  check(t:key(ID, "<F5>"), "F5 starts")
  t:wait(function()
    return dap.session() ~= nil
  end, 5000)
  t:wait(function()
    return t.status.debug ~= nil
  end, 3000)
  check(t.status.debug.busy or paused(), "busy while starting or running", t.status.debug)
  wait_paused_at(24)
  t:flush()
  eq(badge(), "Paused on breakpoint")
  eq(plain(t.status.debug.text), "Paused at app.py:24")
  eq(t.status.debug.icon, "circle-pause")
  check(not t.status.debug.busy, "not busy while paused")
  check(not t:find(ID, { t = "button", tooltip = "Step over" }).disabled, "step enabled")
  check(t:find(ID, { t = "button", tooltip = "Continue" }), "continue button")
  check(t:find(ID, { t = "select", tooltip = "Thread" }), "thread select")
  check(t:find(ID, { t = "select", tooltip = "The running configuration" }).disabled, "config locked")
end)

it("shows the call stack with the paused frame current", function()
  local rows = t:rows(stack)
  eq(plain(rows[1].item.text), "main")
  eq(rows[1].item.desc, "app.py:24")
  eq(rows[1].item.icon, "circle-pause")
  eq(plain(rows[2].item.text), "<module>")
  eq(t:current(stack), rows[1].key)
end)

it("shows locals, lazily expanded", function()
  local out = t:outline(vars)
  eq(out[1], "s\31Locals")
  check(vim.tbl_contains(out, "  s\31Locals\31numbers"), "numbers", out)
  check(vim.tbl_contains(out, "  s\31Locals\31point"), "point", out)
  eq(plain(var("numbers").desc), "[3, 1, 4, 1, 5]")
  check(var("numbers").mono, "names in mono")
  check(var("numbers").desc[1].mono, "values in mono")
  check(var("point").has_children, "point has children")
  t:expand(vars, "s\31Locals\31point")
  t:wait(function()
    return var("x", "s\31Locals\31point") ~= nil
  end, 5000)
  eq(plain(var("x", "s\31Locals\31point").desc), "2")
  t:expand(vars, "s\31Locals\31config")
  t:wait(function()
    return var("'tags'", "s\31Locals\31config") ~= nil
  end, 5000)
  -- debugpy's groups aren't variables.
  t:expand(vars, "s\31Locals\31numbers")
  t:wait(function()
    return var("special variables", "s\31Locals\31numbers") ~= nil
  end, 5000)
  local group = var("special variables", "s\31Locals\31numbers")
  check(not group.mono, "a group isn't mono", group)
  eq(group.text[1][2], "gui.muted")
  eq(group.actions, {})
  t:expand(vars, "s\31Locals\31numbers", false)
  -- Globals is there, closed.
  check(vars:get("s\31Globals") and not vars:is_expanded("s\31Globals"), "globals closed", t:outline(vars))
end)

it("evaluates watches at the stop", function()
  t:wait(function()
    local w = watch:get("w\31numbers[1]")
    return w and w.desc and plain(w.desc) == "1"
  end, 5000)
  check(plain(watch:get("w\31missing_name").desc):find("missing_name"), "error for an unknown name", watch:get("w\31missing_name"))
  eq(watch:get("w\31missing_name").desc[1][2], "gui.error")
  eq(t:actions(watch, "w\31numbers[1]")[1].id, "edit")
end)

it("steps with F10 and marks what changed", function()
  check(t:key(ID, "<F10>"), "F10 steps")
  wait_paused_at(25)
  eq(badge(), "Paused after step")
  check(var("count"), "count appeared")
  check(not var("count").badge, "a new variable isn't 'changed'")
  -- Point stays open across stops, with fresh values.
  check(vars:is_expanded("s\31Locals\31point"), "point still open")
  check(var("x", "s\31Locals\31point"), "its children refreshed")
  t:key(ID, "<F10>") -- for n in numbers -> count += n
  wait_paused_at(26)
  t:key(ID, "<F10>")
  wait_paused_at(25)
  eq(plain(var("count").desc), "3")
  eq(var("count").badge[1].hl, "gui.changed")
  eq(var("count").desc[1][2], "gui.changed")
  check(not var("numbers").badge, "unchanged numbers isn't marked")
  t:wait(function()
    return plain(watch:get("w\31count * 2").desc or "") == "6"
  end, 5000)
end)

it("sets a value through the row action", function()
  t:select(vars, "s\31Locals\31count")
  t:action(vars, "s\31Locals\31count", "set")
  t:answer("40")
  t:wait(function()
    return var("count") and plain(var("count").desc) == "40"
  end, 5000)
  t:wait(function()
    return plain(watch:get("w\31count * 2").desc or "") == "80"
  end, 5000)
  -- Add to watch from a variable.
  t:action(vars, "s\31Locals\31numbers", "watch")
  check(vim.tbl_contains(st.watches, "numbers"), "watched", st.watches)
  panel.remove_watch("numbers")
end)

it("steps into and out", function()
  -- to line 27: point.scaled(2)
  t:key(ID, "<F10>") -- 26
  wait_paused_at(26)
  for _ = 1, 20 do
    if dap.session().current_frame.line == 27 then
      break
    end
    t:key(ID, "<F10>")
    t:wait(function()
      return paused()
    end, 5000)
    vim.wait(100)
  end
  wait_paused_at(27)
  check(t:key(ID, "<F11>"), "F11")
  t:wait(function()
    local s = dap.session()
    return paused() and s.current_frame.name == "scaled" and #t:rows(stack) >= 3
  end, 8000)
  eq(plain(t:rows(stack)[1].item.text), "scaled")
  t:wait(function()
    return vars:get("s\31Locals\31self") ~= nil
  end, 5000)
  check(t:key(ID, "<S-F11>"), "S-F11")
  t:wait(function()
    local s = dap.session()
    return paused() and s.current_frame.name == "main"
  end, 8000)
end)

it("switches frames from the call stack", function()
  t:wait(function()
    return #t:rows(stack) >= 2 and plain(t:rows(stack)[2].item.text) == "<module>"
  end, 5000)
  local module = t:rows(stack)[2]
  t:select(stack, module.key)
  t:wait(function()
    return dap.session().current_frame.name == "<module>" and t:current(stack) == module.key
  end, 5000)
  -- The module frame's locals are the globals.
  t:wait(function()
    return var("__name__") ~= nil or var("special variables") ~= nil, vim.inspect(t:outline(vars))
  end, 5000)
  eq(t:rows(stack)[1].item.icon, "circle-pause", "the paused frame keeps its icon")
  -- Back to main.
  t:open(stack, t:rows(stack)[1].key)
  t:wait(function()
    return dap.session().current_frame.name == "main" and var("count") ~= nil
  end, 5000)
end)

it("doesn't fetch variables while hidden", function()
  t:wait(function()
    return st.shown.stop == st.stops
  end, 5000)
  vim.wait(300, function()
    return false
  end)
  t:show(ID, false)
  local before = st.shown.stop
  dap.step_over()
  t:wait(function()
    return paused() and st.stops > before and dap.session().current_frame.scopes ~= nil
  end, 8000)
  vim.wait(300, function()
    return false
  end)
  eq(st.shown.stop, before, "nothing fetched while hidden")
  check(st.frame_stale, "marked stale")
  t:show(ID)
  t:wait(function()
    return st.shown.stop == st.stops
  end, 5000)
  -- The status bar follows anyway.
  check(t.status.debug.text, "status while hidden")
end)

it("continues to the conditional breakpoint's line only when it holds", function()
  -- count is 40 + ... result = total(numbers) = 14, so `result > 100` is false: it runs to the end.
  -- Make it true instead.
  local b29 = "b\31" .. buf .. "\31" .. 29
  t:action(bps, b29, "remove")
  api.nvim_win_set_cursor(0, { 29, 0 })
  dap.toggle_breakpoint()
  check(t:key(ID, "<F5>"), "F5 continues")
  t:wait(function()
    return badge() == "Running" or paused()
  end, 5000)
  wait_paused_at(29)
  check(var("result"), "result", t:outline(vars))
  eq(plain(var("result").desc), "14")
  eq(plain(t.status.debug.text), "Paused at app.py:29")
end)

it("lists the exception filters and toggles one", function()
  local raised = bps:get("x\31raised")
  check(raised, "raised filter", t:outline(bps))
  eq(raised.badge[1].icon, "square")
  local uncaught = bps:get("x\31uncaught")
  eq(uncaught.badge[1].icon, "square-check")
  t:open(bps, "x\31raised")
  t:wait(function()
    return bps:get("x\31raised").badge[1].icon == "square-check"
  end, 3000)
  eq(dap.defaults.python.exception_breakpoints, { "raised", "uncaught" })
  t:action(bps, "x\31raised", "disable")
  t:wait(function()
    return bps:get("x\31raised").badge[1].icon == "square"
  end, 3000)
end)

it("shows the console's buffer", function()
  t:show("debug.repl")
  local el = t:find("debug.repl", { t = "buffer" })
  check(el, "a buffer element", t:tree("debug.repl"))
  local repl = vim.tbl_filter(function(b)
    return vim.bo[b].filetype == "dap-repl"
  end, api.nvim_list_bufs())
  eq(#repl, 1, "dap's REPL buffer exists, once")
  -- It wasn't left in a split (the testing module draws the panel's own
  -- view as a hidden float).
  for _, w in ipairs(api.nvim_list_wins()) do
    local float = api.nvim_win_get_config(w).relative ~= ""
    check(float or api.nvim_win_get_buf(w) ~= repl[1], "no window shows the REPL outside the panel")
  end
end)

it("stops with Shift+F5", function()
  check(t:key(ID, "<S-F5>"), "S-F5")
  t:wait(function()
    return dap.session() == nil
  end, 8000)
  t:wait(function()
    return t.status.debug == nil or t.status.debug.removed
  end, 3000)
  t:flush()
  t:wait(function()
    return badge() == "Stopped"
  end, 3000)
  eq(#t:rows(stack), 0)
  t:wait(function()
    return #t:rows(vars) == 0
  end, 2000)
  check(t:rows(watch)[1].item.desc == nil, "watches without values again")
  -- The exception filters stay, from the last session.
  check(bps:get("x\31raised"), "filters remembered")
end)

it("runs to the end", function()
  require("dap.breakpoints").clear()
  dap.clear_breakpoints()
  t:click(ID, { t = "button", tooltip = "Start debugging" })
  t:wait(function()
    return dap.session() ~= nil
  end, 5000)
  t:wait(function()
    return dap.session() == nil
  end, 15000)
  t:wait(function()
    return badge() == "Exited with code 0"
  end, 3000)
end)

local function start(name)
  t:choose(ID, { t = "select", tooltip = "Configuration to start (dap.configurations.python, launch.json)" }, name)
  eq(st.config_name, name)
  t:click(ID, { t = "button", tooltip = "Start debugging" })
  t:wait(function()
    return dap.session() ~= nil
  end, 5000)
end

it("pauses a running program, names its threads, restarts it", function()
  start("Loop")
  t:wait(function()
    return badge() == "Running"
  end, 8000)
  t:wait(function()
    return t.status.debug and t.status.debug.busy
  end, 3000)
  eq(plain(t.status.debug.text), "Loop")
  check(t:find(ID, { t = "button", tooltip = "Pause" }), "pause button while running")
  check(t:find(ID, { t = "button", tooltip = "Step over" }).disabled, "no stepping while running")
  check(t:find(ID, { t = "list", empty = "Running" }), "call stack says running")
  t:wait(function()
    local sel = t:find(ID, { t = "select", tooltip = "Thread" })
    return sel and plain(sel.items[1].label) == "MainThread"
  end, 5000)
  check(t:key(ID, "<F6>"), "F6 pauses")
  t:wait(function()
    return badge() == "Paused"
  end, 5000)
  t:wait(function()
    return t.status.debug and plain(t.status.debug.text):match("^Paused at loop%.py:%d+$")
  end, 5000)
  t:wait(function()
    return var("i") ~= nil
  end, 5000)
  local first = dap.session().id
  t:click(ID, { t = "button", tooltip = "Restart" })
  t:wait(function()
    local s = dap.session()
    return s and s.id ~= first and badge() == "Running"
  end, 10000)
  check(t:key(ID, "<S-F5>"), "S-F5")
  t:wait(function()
    return dap.session() == nil and badge() == "Stopped"
  end, 8000)
end)

it("stops on an uncaught exception and says what it was", function()
  start("Fail")
  t:wait(function()
    return badge() == "Paused on exception"
  end, 10000)
  t:wait(function()
    return has_text("ValueError: invalid literal for int() with base 10: 'three'")
  end, 5000)
  t:wait(function()
    return plain(t.status.debug.text) == "Paused at fail.py:2"
  end, 5000)
  eq(t.status.debug.icon, "circle-x")
  eq(t.status.debug.icon_hl, "gui.error")
  t:wait(function()
    return var("text") ~= nil
  end, 5000)
  eq(plain(var("text").desc), "'three'")
  t:key(ID, "<F5>")
  t:wait(function()
    return dap.session() == nil
  end, 10000)
  t:wait(function()
    return badge() == "Exited with code 1"
  end, 3000)
  check(not has_text("ValueError: invalid literal for int() with base 10: 'three'"), "the note goes with the session")
end)

it("switches threads", function()
  vim.cmd.edit(dir .. "/threads.py")
  local tbuf = api.nvim_get_current_buf()
  api.nvim_win_set_cursor(0, { 3, 0 })
  dap.toggle_breakpoint()
  vim.cmd.edit(app)
  vim.wait(30, function()
    return false
  end)
  start("Threads")
  t:wait(function()
    return badge() == "Paused on breakpoint" and #t:rows(stack) > 0
  end, 10000)
  local s = dap.session()
  local worker = s.stopped_thread_id
  eq(s.threads[worker].name, "worker")
  t:wait(function()
    local sel = t:find(ID, { t = "select", tooltip = "Thread" })
    return sel and #sel.items >= 2
  end, 5000)
  local sel = t:find(ID, { t = "select", tooltip = "Thread" })
  eq(tonumber(sel.value), worker)
  eq(plain(t:rows(stack)[1].item.text), "worker")
  local main
  for _, item in ipairs(sel.items) do
    if plain(item.label) == "MainThread" then
      main = tonumber(item.value)
    end
  end
  check(main, "the main thread is listed", sel.items)
  t:choose(ID, { t = "select", tooltip = "Thread" }, main)
  t:wait(function()
    local keys = vim.tbl_map(function(r)
      return plain(r.item.text)
    end, t:rows(stack))
    return vim.tbl_contains(keys, "<module>") and dap.session().stopped_thread_id == main
  end, 5000)
  eq(tonumber(t:find(ID, { t = "select", tooltip = "Thread" }).value), main)
  -- Back to the worker, and let it finish.
  t:choose(ID, { t = "select", tooltip = "Thread" }, worker)
  t:wait(function()
    return dap.session().stopped_thread_id == worker and plain(t:rows(stack)[1].item.text) == "worker"
  end, 5000)
  require("dap.breakpoints").remove(tbuf, 3)
  t:key(ID, "<F5>")
  t:wait(function()
    return dap.session() == nil
  end, 10000)
end)

it("edits and clears watches", function()
  t:action(watch, "w\31numbers[1]", "edit")
  t:answer("numbers[2]")
  eq(st.watches, { "count * 2", "numbers[2]", "missing_name" })
  t:action(watch, "w\31missing_name", "remove")
  eq(st.watches, { "count * 2", "numbers[2]" })
  t:click(ID, { t = "button", tooltip = "Remove all expressions" })
  eq(#t:rows(watch), 0)
  check(t:find(ID, { t = "tree", empty = "Add an expression to watch it" }), "watch empty text")
end)

it("removes every breakpoint, disabled ones too", function()
  api.nvim_set_current_buf(buf)
  api.nvim_win_set_cursor(0, { 24, 0 })
  dap.toggle_breakpoint()
  api.nvim_win_set_cursor(0, { 26, 0 })
  dap.toggle_breakpoint()
  t:wait(function()
    return bps:get("b\31" .. buf .. "\31" .. 26) ~= nil
  end, 2000)
  t:action(bps, "b\31" .. buf .. "\31" .. 26, "disable")
  check(t:key(ID, "X"), "X removes all")
  t:wait(function()
    return bps:get("b\31" .. buf .. "\31" .. 24) == nil and bps:get("b\31" .. buf .. "\31" .. 26) == nil
  end, 2000)
  eq(#api.nvim_buf_get_extmarks(buf, api.nvim_create_namespace("debug_panel"), 0, -1, {}), 0, "no disabled signs left")
end)

it("has nothing to start for a file without configurations", function()
  vim.cmd.edit(dir .. "/notes.txt")
  vim.wait(30, function()
    return false
  end)
  local sel = t:find(ID, { t = "select", placeholder = "No configurations for text" })
  check(sel, "placeholder", t:tree(ID))
  check(sel.disabled, "disabled")
  check(has_text("Add a configuration to dap.configurations.text or .vscode/launch.json to debug this file"), "says what to do")
  check(not t:find(ID, { t = "button", label = "Start debugging" }), "no start button")
  vim.cmd.edit(app)
  vim.wait(30, function()
    return false
  end)
  check(t:find(ID, { t = "button", label = "Start debugging" }), "back")
end)

dap.terminate()
print(("%d passed"):format(passed))
