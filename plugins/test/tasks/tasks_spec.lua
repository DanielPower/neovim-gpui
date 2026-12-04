-- The Tasks panel over a temporary folder with every kind of manifest,
-- running real commands (make, sh, cargo if it's installed), without the GUI.
-- Run from the repository's root:
--   nvim --headless --clean -l plugins/test/tasks/tasks_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local S = vim.diagnostic.severity
-- Rendering after a selection waits a turn (see render_soon): let it run.
local find = t.find
t.find = function(self, ...)
  vim.wait(50, function()
    return false
  end)
  return find(self, ...)
end
local ID = "tasks"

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

local function write(path, lines)
  vim.fn.mkdir(vim.fs.dirname(path), "p")
  vim.fn.writefile(type(lines) == "string" and vim.split(lines, "\n") or lines, path)
end

----------------------------------------------------------------------------
-- The parser, alone
----------------------------------------------------------------------------
local parse = require("gpui.tasks.parse")
local pdir = vim.fn.tempname()
write(pdir .. "/src/main.rs", { "fn main() {}" })
write(pdir .. "/a.c", { "int main() {}" })
write(pdir .. "/src/a.ts", { "let x: number = 'a'" })
write(pdir .. "/lib.js", { "var x" })
write(pdir .. "/main.go", { "package main" })

local p = parse.new(pdir)
for _, line in ipairs({
  "\27[1m\27[33mwarning\27[0m\27[1m: unused variable: `x`\27[0m",
  "  \27[1m\27[34m--> \27[0msrc/main.rs:2:9",
  "   |",
  "error[E0308]: mismatched types",
  " --> src/main.rs:5:18",
  "warning: `demo` (bin \"demo\") generated 1 warning", -- no location: not a problem
  "error: could not compile `demo`",
  "a.c:3:5: warning: unused variable 'y' [-Wunused-variable]",
  "a.c:4:1: error: expected ';' before '}' token",
  "a.c: In function 'main':",
  "src/a.ts(1,5): error TS2322: Type 'string' is not assignable to type 'number'.",
  "src/a.ts:1:9 - error TS2588: Cannot assign to 'x'.",
  "/nowhere/x.c:1:1: error: a file that doesn't exist is not a problem",
  "lib.js:1:5: 'x' is defined but never used. [Warning/no-unused-vars]",
  "./main.go:5:2: undefined: y",
  "src/main.rs:7:1: warning: short format",
  "make: *** [Makefile:3: build] Error 1",
}) do
  p:feed(line)
end
local got = vim.tbl_map(function(d)
  return { vim.fs.basename(d.path), d.lnum, d.col, d.severity, d.message, d.code }
end, p:list())
-- Errors, then warnings, each by file, line and column.
eq(got, {
  { "a.c", 3, 0, S.ERROR, "expected ';' before '}' token" },
  { "main.go", 4, 1, S.ERROR, "undefined: y" },
  { "a.ts", 0, 4, S.ERROR, "Type 'string' is not assignable to type 'number'.", "TS2322" },
  { "a.ts", 0, 8, S.ERROR, "Cannot assign to 'x'.", "TS2588" },
  { "main.rs", 4, 17, S.ERROR, "mismatched types", "E0308" },
  { "a.c", 2, 4, S.WARN, "unused variable 'y' [-Wunused-variable]" },
  { "lib.js", 0, 4, S.WARN, "'x' is defined but never used.", "no-unused-vars" },
  { "main.rs", 1, 8, S.WARN, "unused variable: `x`" },
  { "main.rs", 6, 0, S.WARN, "short format" },
}, "parsed problems, sorted")

-- A charset select before the colours (tput sgr0 prints "\27(B\27[m") is
-- stripped too, so the line still parses.
local pe = parse.new(pdir)
pe:feed("\27(B\27[ma.c:1:2: error: x")
eq(vim.tbl_map(function(d)
  return { d.path, d.lnum, d.col, d.message }
end, pe:list()), { { vim.fs.normalize(pdir .. "/a.c"), 0, 1, "x" } }, "an escape before the path")

-- The same output, its two streams interleaved every way: the same list.
-- gcc's notes stay after their problem, wherever it sorts to, and two
-- problems at one place keep the order their stream printed them in.
write(pdir .. "/b.c", { "int f(int);", "int f(long);", "int g;", "int h;" })
local streams = {
  stderr = {
    "b.c:1:1: note: a note with no problem before it in its stream",
    "b.c:2:5: error: conflicting types for 'f'",
    "    2 | int f(long);",
    "      |     ^",
    "b.c:1:5: note: previous declaration of 'f'",
    "b.c:1:5: note: previous declaration of 'f'", -- printed twice: shown once
    "b.c:3:5: warning: second at 3:5",
    "b.c:3:5: warning: first at 3:5",
  },
  stdout = {
    "warning: unused variable: `z`",
    "  --> src/main.rs:3:9",
    "b.c:4:5: help: a help line under the stream's last warning",
    "b.c:3:1: error: an error from stdout",
    "b.c:1:5: note: previous declaration of 'f'", -- under this error too
  },
}
local function shape(list)
  return vim.tbl_map(function(d)
    return { vim.fs.basename(d.path), d.lnum, d.col, d.severity, d.message }
  end, list)
end
local want = {
  { "b.c", 1, 4, S.ERROR, "conflicting types for 'f'" },
  { "b.c", 0, 4, S.INFO, "previous declaration of 'f'" },
  { "b.c", 2, 0, S.ERROR, "an error from stdout" },
  { "b.c", 0, 4, S.INFO, "previous declaration of 'f'" },
  { "b.c", 2, 4, S.WARN, "second at 3:5" },
  { "b.c", 2, 4, S.WARN, "first at 3:5" },
  { "main.rs", 2, 8, S.WARN, "unused variable: `z`" },
  { "b.c", 3, 4, S.HINT, "a help line under the stream's last warning" },
  { "b.c", 0, 0, S.INFO, "a note with no problem before it in its stream" },
}
-- Every interleaving of two short streams, picked by the bits of k.
local runs = 0
local ne, no = #streams.stderr, #streams.stdout
for k = 0, 2 ^ (ne + no) - 1 do
  local bits, ones = {}, 0
  for b = 1, ne + no do
    bits[b] = math.floor(k / 2 ^ (b - 1)) % 2
    ones = ones + bits[b]
  end
  if ones == no then
    local pp = parse.new(pdir)
    local ie, io = 0, 0
    for b = 1, ne + no do
      if bits[b] == 1 then
        io = io + 1
        pp:feed(streams.stdout[io], "stdout")
      else
        ie = ie + 1
        pp:feed(streams.stderr[ie], "stderr")
      end
    end
    eq(shape(pp:list()), want, "the same list however the streams interleave (k = " .. k .. ")")
    runs = runs + 1
  end
end
check(runs == 1287, "every interleaving was tried", runs)

-- cargo's JSON messages: a problem from the primary span, shown as the
-- rendered text; other JSON lines show nothing.
local p2 = parse.new(pdir)
local msg = vim.json.encode({
  reason = "compiler-message",
  manifest_path = pdir .. "/Cargo.toml",
  message = {
    level = "warning",
    message = "unused variable: `x`",
    code = { code = "unused_variables" },
    rendered = "warning: unused variable: `x`\n --> src/main.rs:1:5\n",
    spans = {
      { file_name = "src/main.rs", line_start = 1, line_end = 1, column_start = 5, column_end = 6, is_primary = true },
    },
  },
})
eq(p2:feed(msg), "warning: unused variable: `x`\n --> src/main.rs:1:5\n", "JSON shows as rendered")
eq(p2:feed('{"reason":"build-finished","success":true}'), false, "other JSON is hidden")
local p2items = p2:list()
eq(#p2items, 1, "one problem from JSON (the rendered text isn't parsed again)")
eq({ p2items[1].lnum, p2items[1].col, p2items[1].end_col, p2items[1].code }, { 0, 4, 5, "unused_variables" })
eq(p2:feed('{"not":"cargo"}'), '{"not":"cargo"}', "other JSON lines show as they are")

----------------------------------------------------------------------------
-- Discovery, alone
----------------------------------------------------------------------------
local discover = require("gpui.tasks.discover")
eq(vim.tbl_map(function(x)
  return x.name
end, discover.make_targets(table.concat({
  "CC ?= gcc",
  "X := 1",
  ".PHONY: all test",
  "## Build everything",
  "all: build",
  "build test: deps ## Build or test",
  "%.o: %.c",
  "$(OUT): x",
  "\techo not a target: really",
  "deploy::",
}, "\n"))), { "all", "build", "test", "deploy" }, "Makefile targets")
eq(discover.make_targets("## Build everything\nall: build\n")[1].desc, "Build everything", "a target's comment")

local recipes = discover.just_recipes(table.concat({
  "set shell := [\"bash\", \"-c\"]",
  "alias b := build",
  "version := \"1.0\"",
  "",
  "# Build it",
  "build:",
  "    cargo build",
  "",
  "test filter='': build",
  "    cargo test {{filter}}",
  "",
  "deploy env +flags:",
  "    echo {{env}}",
  "",
  "_helper:",
  "    true",
  "",
  "[private]",
  "hidden:",
  "    true",
  "@quiet:",
  "    true",
}, "\n"))
eq(vim.tbl_map(function(r)
  return { r.name, #r.params }
end, recipes), { { "build", 0 }, { "test", 0 }, { "deploy", 2 }, { "quiet", 0 } }, "just recipes")
eq(recipes[1].desc, "Build it", "a recipe's comment")

eq(vim.json.decode(discover.strip_jsonc('{ // c\n "a": "http://x", /* b */ "b": [1, 2,],\n}')), { a = "http://x", b = { 1, 2 } }, "JSONC")

-- On a case-insensitive file system (macOS) a stat of "makefile" finds a
-- "Makefile", so the name must come from the folder's listing. Linux is
-- case-sensitive, so make stat case-insensitive for the folder here.
local function files_of(tasks, source)
  local seen = {}
  for _, task in ipairs(tasks) do
    if task.source == source then
      seen[task.file] = true
    end
  end
  return vim.tbl_keys(seen)
end
local ci = vim.fn.tempname()
vim.fn.mkdir(ci, "p")
ci = vim.uv.fs_realpath(ci)
write(ci .. "/Makefile", { "build:", "\t@true" })
write(ci .. "/Justfile", { "hello:", "    echo hi" })
local real_stat = vim.uv.fs_stat
vim.uv.fs_stat = function(path, ...)
  local dir_of, base = path:match("^(.*)/([^/]+)$")
  if dir_of == ci then
    for name in vim.fs.dir(ci) do
      if name:lower() == base:lower() then
        return real_stat(ci .. "/" .. name, ...)
      end
    end
  end
  return real_stat(path, ...)
end
check(vim.uv.fs_stat(ci .. "/makefile") ~= nil, "stat ignores case in the folder")
local ci_tasks = discover.discover(ci)
vim.uv.fs_stat = real_stat
eq(files_of(ci_tasks, "make"), { "Makefile" }, "Makefile spelled as it is in the folder")
eq(files_of(ci_tasks, "just"), { "Justfile" }, "Justfile spelled as it is in the folder")
-- With several in one folder, make's own order wins. Only a case-sensitive
-- file system (Linux) can hold both makefile and Makefile.
write(ci .. "/makefile", { "build:", "\t@true" })
local makefiles = 0
for name in vim.fs.dir(ci) do
  makefiles = makefiles + (name:lower() == "makefile" and 1 or 0)
end
if makefiles == 2 then
  eq(files_of(discover.discover(ci), "make"), { "makefile" }, "makefile before Makefile")
end
write(ci .. "/GNUmakefile", { "build:", "\t@true" })
eq(files_of(discover.discover(ci), "make"), { "GNUmakefile" }, "GNUmakefile first")

----------------------------------------------------------------------------
-- A folder with every manifest
----------------------------------------------------------------------------
local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
dir = vim.uv.fs_realpath(dir)
write(dir .. "/Cargo.toml", { "[package]", 'name = "demo"', 'version = "0.1.0"', 'edition = "2021"' })
write(dir .. "/src/main.rs", { "fn main() {", "    let unused = 1;", "}" })
write(dir .. "/package.json", vim.json.encode({ scripts = { lint = "eslint .", build = "tsc" } }))
local function makefile(fail)
  write(dir .. "/Makefile", {
    "ok:",
    "\t@echo all good",
    "fail:",
    "\t" .. fail,
    "slow:",
    "\t@echo starting; sleep 30; echo never",
    "progress:",
    "\t@printf 'step 1\\rstep 2\\rdone\\n'",
  })
end
makefile("@echo 'src/main.rs:2:9: error: made-up problem' >&2; echo 'src/main.rs:1:1: warning: made-up warning'; exit 2")
write(dir .. "/justfile", { "# Say hi", "hello name:", "    echo hi {{name}}" })
write(dir .. "/.vscode/tasks.json", [[
{
  // A comment
  "version": "2.0.0",
  "tasks": [
    { "label": "echo shell", "type": "shell", "command": "echo", "args": ["hello world", "${workspaceFolderBasename}"], },
    { "label": "list", "type": "process", "command": "ls", "args": ["-1"], "options": { "cwd": "${workspaceFolder}/src" } },
    { "label": "npm build", "type": "npm", "script": "build" },
    { "label": "ask", "type": "shell", "command": "echo ${input:name}" },
    { "label": "both", "dependsOn": ["echo shell", "list"] },
  ],
}
]])
vim.cmd.cd(dir)

local panel = require("gpui.tasks")
panel.setup({
  tasks = {
    { name = "greet", cmd = "echo greetings from $GREETING", env = { GREETING = "setup" } },
    { name = "missing", cmd = { "no-such-program-xyz" } },
  },
  kill_after = 500,
})
local state, list, errors = panel._state()
check(not t:find(ID, { t = "list" }), "nothing rendered while hidden")

-- Saving any file a source reads marks the list stale (#25: JUSTFILE was
-- found but not watched).
local watched = {}
for _, au in ipairs(vim.api.nvim_get_autocmds({ group = "gpui.tasks", event = "BufWritePost" })) do
  watched[au.pattern] = true
end
for source, files in pairs(discover.files) do
  for _, f in ipairs(files) do
    check(watched[vim.fs.basename(f)], "saving " .. f .. " refreshes the " .. source .. " tasks")
  end
end
-- In a folder of its own: on a case-insensitive file system a JUSTFILE
-- beside the justfile above would be the same file.
local was_stale = state.stale
local other = vim.fn.resolve(vim.fn.tempname())
vim.fn.mkdir(other, "p")
state.stale = false
vim.cmd.edit(other .. "/JUSTFILE")
vim.cmd("silent write")
check(state.stale, "saving a JUSTFILE marks the tasks stale")
vim.cmd("bwipeout!")
vim.fn.delete(other, "rf")
state.stale = was_stale
t:show(ID)

local names = vim.tbl_map(function(r)
  return r.key
end, t:rows(list))
eq(names, {
  "user:greet",
  "user:missing",
  "cargo:build",
  "cargo:check",
  "cargo:clippy",
  "cargo:test",
  "cargo:run",
  "npm:build",
  "npm:lint",
  "make:ok",
  "make:fail",
  "make:slow",
  "make:progress",
  "just:hello",
  "vscode:echo shell",
  "vscode:list",
}, "every task, user tasks first")
eq(list:get("npm:lint").desc, "package.json", "a row's source file")
eq(list:get("user:greet").desc, "setup()", "user tasks")
eq(#state.skipped, 3, "three vscode tasks can't run")
local note = t:find(ID, function(el)
  return el.t == "text" and plain(el.text):find("can't run here", 1, true)
end)
check(note, "a note says which tasks were skipped")
check(plain(note.text):find('type "npm" needs a VS Code extension', 1, true), "and why", plain(note.text))
check(plain(note.text):find("${input:name}", 1, true), "unsupported variables", plain(note.text))
check(plain(note.text):find("dependsOn", 1, true), "dependsOn")
local cmd = state.by_id["vscode:echo shell"].cmd
eq(cmd, { "sh", "-c", "echo 'hello world' " .. vim.fs.basename(dir) }, "a shell task is quoted and expanded")
eq(state.by_id["vscode:list"].cwd, dir .. "/src", "a task's cwd")

-- Nothing selected yet.
check(t:find(ID, { t = "text", text = "Select a task to see its output" }), "the output pane's empty state")
check(t:find(ID, { t = "button", tooltip = "Run the selected task" }).disabled, "run is disabled with nothing selected")
check(t:find(ID, { t = "split" }), "a split")

local function wait_done(id, ms)
  t:wait(function()
    local r = state.runs[id]
    return r and r.finished and not r.running
  end, ms or 10000)
end

----------------------------------------------------------------------------
-- Running: success
----------------------------------------------------------------------------
t:select(list, "make:ok")
eq(t:actions(list, "make:ok")[1].id, "run", "a task that never ran offers Run")
t:action(list, "make:ok", "run")
check(list:get("make:ok").busy, "busy while it runs")
eq(t:actions(list, "make:ok")[1].id, "stop", "a running task offers Stop")
wait_done("make:ok")
check(not list:get("make:ok").busy, "not busy when done")
local log = t:log(state.runs["make:ok"].log)
eq(log[1], "$ make ok", "the command echoed")
eq(log[2], "all good", "the output")
check(log[#log - 0]:match("^Finished in") or log[#log - 1]:match("^Finished in"), "the end", log)
local badge = list:get("make:ok").badge
eq(badge[#badge].icon, "circle-check", "a passed badge")
eq(t:actions(list, "make:ok")[1].id, "rerun", "a task that ran offers Run again")
check(t:find(ID, function(el)
  return el.t == "text" and plain(el.text):match("^Finished in")
end), "the output header says it finished")

-- Carriage returns play out in the log.
t:select(list, "make:progress")
t:key(ID, "r")
wait_done("make:progress")
eq(t:log(state.runs["make:progress"].log)[2], "done", "progress overwrites itself")

----------------------------------------------------------------------------
-- Running: failure with problems
----------------------------------------------------------------------------
t:select(list, "make:fail")
t:key(ID, "r")
wait_done("make:fail")
local r = state.runs["make:fail"]
eq(r.code, 2, "exit code")
badge = list:get("make:fail").badge
eq(badge[#badge].icon, "circle-x", "a failed badge")
eq(plain({ badge[1] }), "1 error  ", "the badge counts errors")
local main_rs = vim.fn.bufnr(dir .. "/src/main.rs")
check(main_rs > 0, "a buffer for the file with problems")
local diags = vim.diagnostic.get(main_rs, { namespace = vim.api.nvim_create_namespace("tasks") })
eq(#diags, 2, "two diagnostics in the tasks namespace", diags)
-- make writes the error to stderr and the warning to stdout, and the two
-- pipes are read apart, so they can arrive in either order: the error
-- still comes first.
local rows = t:rows(errors)
eq(vim.tbl_map(function(row)
  return row.item.text
end, rows), { "made-up problem", "made-up warning" }, "the problems under the output, the error first")
local problem = {}
for _, row in ipairs(rows) do
  problem[row.item.text] = row.key
end
check(t:find(ID, { t = "list", max_rows = 4 }), "the problems list is fitted")
check(t:find(ID, function(el)
  return el.t == "text" and plain(el.text):match("^Failed in .* %(exit code 2%)")
end), "the header says it failed")
-- Opening a problem goes there.
t:open(errors, problem["made-up problem"], "mouse")
eq(vim.api.nvim_buf_get_name(0), dir .. "/src/main.rs", "opened the file")
eq(vim.api.nvim_win_get_cursor(0), { 2, 8 }, "at the problem")
-- Again while that file is the current buffer, edited and not saved (#298):
-- the click goes to the line and keeps the text, with no E37.
do
  local buf = vim.api.nvim_get_current_buf()
  local before = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  vim.api.nvim_buf_set_lines(buf, -1, -1, false, { "// not saved" })
  vim.api.nvim_win_set_cursor(0, { 1, 0 })
  t:open(errors, problem["made-up problem"], "mouse")
  eq(vim.api.nvim_get_current_buf(), buf, "the same buffer")
  eq(vim.api.nvim_win_get_cursor(0), { 2, 8 }, "the click on the edited file goes to the problem")
  check(vim.bo[buf].modified, "the buffer is still modified")
  eq(vim.api.nvim_buf_get_lines(buf, -2, -1, false), { "// not saved" }, "the text is kept")
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, before)
  vim.bo[buf].modified = false
end
-- A link in the log too.
vim.cmd.enew()
t:link(r.log, "src/main.rs", 1, 1)
eq(vim.api.nvim_buf_get_name(0), dir .. "/src/main.rs", "a log link opens the file")

-- Running again clears its problems first.
makefile("@echo fixed")
t:select(list, "make:fail")
t:key(ID, "r")
check(#vim.diagnostic.get(main_rs, { namespace = vim.api.nvim_create_namespace("tasks") }) == 0, "problems cleared when it starts again")
wait_done("make:fail")
eq(state.runs["make:fail"].code, 0, "now it passes")
eq(#t:rows(errors), 0, "no problems listed")
check(not t:find(ID, { t = "list", max_rows = 4 }), "no problems list")

----------------------------------------------------------------------------
-- Stop, rerun last, clear
----------------------------------------------------------------------------
t:select(list, "make:slow")
t:key(ID, "r")
t:wait(function()
  return t:log(state.runs["make:slow"].log)[2] == "starting"
end, 3000)
check(not t:find(ID, { t = "button", tooltip = "Stop" }).disabled, "stop is enabled while it runs")
check(t:find(ID, { t = "spinner" }), "a spinner in the output header")
t:flush()
-- It runs in the shared progress item, which can stop it.
check(not t.status[ID], "no busy item of our own", t.status[ID])
eq(plain(t.status.progress.text), "make slow", "it names the task")
check(t.status.progress.tooltip:find("Click to cancel", 1, true), "it can be cancelled", t.status.progress)
t:status_click("progress")
t:answer(1)
wait_done("make:slow", 3000)
check(state.runs["make:slow"].stopped, "stopped")
eq(list:get("make:slow").badge[#list:get("make:slow").badge].icon, "circle-stop", "a stopped badge")
t:flush()
check(not t.status[ID], "no status item once nothing runs")
check(not t.status.progress, "nor a progress item")
eq(#vim.tbl_filter(function(n)
  return n.text:find("make slow", 1, true) ~= nil
end, t:notices()), 0, "a stopped task isn't a failure")
check(not vim.tbl_contains(t:log(state.runs["make:slow"].log), "never"), "it didn't finish")

-- Rerun last: `.` runs make slow again.
eq(state.last, "make:slow")
t:select(list, "make:ok")
assert(t:key(ID, "."))
eq(state.selected, "make:slow", "rerun selects the task")
check(state.runs["make:slow"].running, "rerun starts it")
-- Run while running: restarts.
t:action(list, "make:slow", "stop")
wait_done("make:slow", 3000)

-- Clear output.
t:select(list, "make:ok")
assert(t:key(ID, "C"))
eq(t:log(state.runs["make:ok"].log), {}, "cleared")
eq(list:get("make:ok").badge, nil, "no badge after clearing")

----------------------------------------------------------------------------
-- Errors starting, env, cwd, arguments
----------------------------------------------------------------------------
t:select(list, "user:missing")
t:key(ID, "r")
wait_done("user:missing")
check(state.runs["user:missing"].error, "couldn't start")
check(t:log(state.runs["user:missing"].log)[2]:match("^Couldn't start no%-such%-program%-xyz"), "says so", t:log(state.runs["user:missing"].log))
do
  local mr = state.runs["user:missing"]
  eq({ mr.code, mr.duration, mr.signal, mr.job, mr.progress, mr.stopped }, { -1, 0, nil, nil, nil, false }, "a run that couldn't start")
  eq(#mr.items, 0, "no problems")
  eq(#t:log(mr.log), 2, "just the command and the error, no end line", t:log(mr.log))
  local tip = list:get("user:missing").tooltip
  check(tip:match("\nCouldn't start: [^\n]*$"), "its status", tip)
  local b = list:get("user:missing").badge
  eq(b[#b].icon, "circle-x", "a failed badge")
  check(b[#b].tooltip:match("^Couldn't start: "), "that says why", b[#b].tooltip)
end

t:select(list, "user:greet")
t:key(ID, "r")
wait_done("user:greet")
eq(t:log(state.runs["user:greet"].log)[2], "greetings from setup", "env from setup()")

t:select(list, "vscode:list")
t:key(ID, "r")
wait_done("vscode:list")
eq(t:log(state.runs["vscode:list"].log)[2], "main.rs", "cwd from tasks.json")

t:select(list, "vscode:echo shell")
t:key(ID, "r")
wait_done("vscode:echo shell")
eq(t:log(state.runs["vscode:echo shell"].log)[2], "hello world " .. vim.fs.basename(dir), "a shell task")

-- just asks for the recipe's arguments (just isn't installed here: the
-- error says so either way).
t:select(list, "just:hello")
t:key(ID, "r")
t:answer("Ada")
wait_done("just:hello")
eq(state.runs["just:hello"].args, "Ada", "arguments asked for")
check(t:log(state.runs["just:hello"].log)[1] == "$ just hello Ada", "with the arguments", t:log(state.runs["just:hello"].log))
-- Cancelling the prompt runs nothing.
local before = state.runs["just:hello"].started
t:key(ID, "r")
t:answer(nil)
eq(state.runs["just:hello"].started, before, "cancelled")
-- Rerun keeps the arguments without asking.
t:action(list, "just:hello", "rerun")
wait_done("just:hello")
check(state.runs["just:hello"].started ~= before, "ran again")
eq(state.runs["just:hello"].args, "Ada", "same arguments")

----------------------------------------------------------------------------
-- Run in terminal: off without the terminal panel
----------------------------------------------------------------------------
check(t:find(ID, { t = "button", tooltip = "Run in terminal (needs the terminal panel)" }).disabled, "no terminal panel")
local menu = t:menu(list, "make:ok")
eq(vim.tbl_map(function(e)
  return e.label
end, menu), { "Run", "Run in terminal", "Stop", "Open Makefile", "Copy command" }, "the menu")
check(menu[2].disabled, "Run in terminal is disabled in the menu too")

-- With the terminal panel: the task runs in a terminal, which waits for
-- Enter before it closes.
vim.opt.rtp:prepend(root)
require("gpui.terminal").setup()
t:select(list, "make:ok")
vim.wait(50)
check(not t:find(ID, { t = "button", tooltip = "Run in terminal" }).disabled, "run in terminal with the terminal panel")
assert(t:key(ID, "t"))
local terms = require("gpui.terminal").list()
eq(#terms, 1, "a terminal")
eq(terms[1].name, "ok", "named after the task")
check(terms[1].cmd_text:find("'make' 'ok'; s=$?", 1, true), "waits before closing", terms[1].cmd_text)
t:wait(function()
  return table.concat(vim.api.nvim_buf_get_lines(terms[1].buf, 0, -1, false), "\n"):find("press Enter to close", 1, true) ~= nil
end)
check(table.concat(vim.api.nvim_buf_get_lines(terms[1].buf, 0, -1, false), "\n"):find("all good", 1, true), "the output stays")
check(t:find(ID, function(el)
  return el.t == "text" and plain(el.text) == "Started in the terminal panel"
end), "the output pane says where it went")
require("gpui.terminal").close(terms[1].buf)

----------------------------------------------------------------------------
-- Finishing while hidden: a notification with Show, and a failed status
----------------------------------------------------------------------------
makefile("@exit 3")
t:select(list, "make:fail")
t:key(ID, "r")
t:show(ID, false)
wait_done("make:fail")
local notices = t:notices()
eq(#notices, 1, "a notification", notices)
check(notices[1].text:match("^make fail: failed in"), "it says what failed", notices[1].text)
eq(notices[1].level, vim.log.levels.ERROR)
t:flush()
eq(t.status[ID].icon, "circle-x", "a failed status item while the panel is hidden")
eq({ t:badge(ID) }, { true, "gui.error" }, "and a red dot on the tab")
t:notice_click("Show")
t:show(ID)
t:flush()
check(not t.status[ID], "showing the panel clears it")
eq({ t:badge(ID) }, {}, "and the dot")
eq(state.selected, "make:fail", "and selects the task")

----------------------------------------------------------------------------
-- Real cargo, with a warning (if cargo is here)
----------------------------------------------------------------------------
if vim.fn.executable("cargo") == 1 then
  vim.env.CARGO_TARGET_DIR = vim.fn.tempname()
  t:select(list, "cargo:check")
  t:key(ID, "r")
  wait_done("cargo:check", 120000)
  local rc = state.runs["cargo:check"]
  eq(rc.code, 0, "cargo check passes", t:log(rc.log))
  eq(#rc.items, 1, "with one warning", rc.items)
  eq({ rc.items[1].lnum, rc.items[1].col, rc.items[1].severity }, { 1, 8, S.WARN })
  check(rc.items[1].message:match("unused variable"), rc.items[1].message)
  badge = list:get("cargo:check").badge
  eq(badge[#badge].icon, "triangle-alert", "passed with warnings")
  check(vim.tbl_contains(t:log(rc.log), " --> src/main.rs:2:9"), "rustc's output in the log", t:log(rc.log))
end

----------------------------------------------------------------------------
-- Refreshing and an empty folder
----------------------------------------------------------------------------
local empty = vim.fn.tempname()
vim.fn.mkdir(empty, "p")
vim.cmd.cd(empty)
t:flush()
eq(#t:rows(list), 2, "only the user tasks are left")
vim.cmd.cd(dir)
eq(#state.tasks, 16, "back")

-- The command.
vim.cmd("Tasks run make:ok")
wait_done("make:ok")
eq(state.selected, "make:ok", ":Tasks run")
local done = false
vim.cmd("Tasks stop")
vim.cmd("Tasks rerun")
wait_done("make:ok")
done = true
check(done)

----------------------------------------------------------------------------
-- Stopping stops everything the task started, whatever its process group;
-- stdout and stderr lines don't join; a flood stays bounded
----------------------------------------------------------------------------
local pidfile = vim.fn.tempname()
local child = vim.fn.tempname()
vim.fn.writefile({ "echo $$ > " .. pidfile, "trap '' TERM", "while :; do sleep 0.05; done" }, child)
local function running(pid)
  -- A zombie (the container's init may not reap) counts as gone.
  local stat = vim.fn.system({ "ps", "-o", "stat=", "-p", tostring(pid) })
  return vim.v.shell_error == 0 and not stat:find("Z")
end
write(dir .. "/src/lib.rs", { "fn a() {}", "fn b() {}" })
local function many_cmd(n)
  return ("i=0; while [ $i -lt %d ]; do seq $((i*200+1)) $((i*200+200)) "
    .. "| sed 's/.*/src\\/lib.rs:&:1: warning: number &/'; i=$((i+1)); sleep 0.01; done"):format(n)
end
vim.cmd.cd(dir)
panel.setup({
  tasks = {
    -- A child in a session of its own (as `aoc run` or a container would
    -- be) that ignores SIGTERM. macOS has no setsid(1).
    { name = "tree", cmd = "perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' sh " .. child .. " & echo started; sleep 100" },
    -- A stdout line printed in two halves, a stderr error between them.
    { name = "interleave", cmd = "printf 'progress '; echo 'src/lib.rs:2:1: error: from stderr' >&2; sleep 0.1; echo 'done'" },
    { name = "flood", cmd = "yes 'a line of output, again and again' | head -c 20000000" },
    -- Problems in batches of 200, a little apart: 2,000 and 20,000.
    { name = "many10", cmd = many_cmd(10) },
    { name = "many100", cmd = many_cmd(100) },
    -- One line in four chunks.
    { name = "pieces", cmd = "printf 'src/lib.rs:'; sleep 0.05; printf '2:1: '; sleep 0.05; printf 'error: slow'; sleep 0.05; echo" },
  },
  sources = {},
  kill_after = 300,
})
state, list, errors = panel._state()
t:show(ID)
vim.cmd("Tasks run user:tree")
t:wait(function()
  return vim.fn.filereadable(pidfile) == 1 and #vim.fn.readfile(pidfile) > 0
end, 3000)
local gpid = tonumber(vim.fn.readfile(pidfile)[1])
check(gpid and running(gpid), "the task's setsid child runs")
vim.cmd("Tasks stop user:tree")
wait_done("user:tree", 3000)
t:wait(function()
  return not running(gpid)
end, 3000)
check(not running(gpid), "stopping killed the child in its own session, which ignored SIGTERM")

vim.cmd("Tasks run user:interleave")
wait_done("user:interleave")
local r = state.runs["user:interleave"]
eq(#r.items, 1, "the stderr line was parsed on its own", r.items)
eq(r.items[1].lnum, 1)

vim.cmd("Tasks run user:pieces")
wait_done("user:pieces")
r = state.runs["user:pieces"]
eq(#r.items, 1, "a line that came in pieces is parsed whole", r.items)
eq(r.items[1].message, "slow")
check(vim.tbl_contains(t:log(r.log), "src/lib.rs:2:1: error: slow"), "and shown once, whole", t:log(r.log))

vim.cmd("Tasks run user:flood")
wait_done("user:flood", 30000)
local sent = #(t.logs[state.runs["user:flood"].log.id] or "")
check(sent < 1.5 * 1024 * 1024, "20 MB of output sends a bounded log", sent)
check(vim.iter(t:log(state.runs["user:flood"].log)):any(function(l)
  return l:find("not shown", 1, true) ~= nil
end), "and says what it skipped")

-- Output in chunks we choose, through a stand-in for gui.run: what the log
-- is given, append by append, and what's parsed.
do
  local gui = require("neovim_gpui")
  local run = gui.run
  -- chunks: { stream, data } each. Returns the appends made while they
  -- were fed, those made at exit (without the "Finished" line), and the run.
  local function feed(chunks, ended)
    local opts
    gui.run = function(_, o)
      opts = o
      return {
        stop = function()
          return true
        end,
      }
    end
    vim.cmd("Tasks run user:pieces")
    gui.run = run
    local fr = state.runs["user:pieces"]
    local appends = {}
    local append = fr.log.append
    fr.log.append = function(self, text)
      appends[#appends + 1] = text
      return append(self, text)
    end
    for _, c in ipairs(chunks) do
      opts.on_output(c[2], c[1])
    end
    local fed = appends
    appends = {}
    opts.on_exit({ code = 0 })
    fr.log.append = nil
    check(appends[#appends]:match("^\n\27%[2mFinished"), "the last append is the end", appends)
    appends[#appends] = nil
    if ended then
      ended(fr)
    end
    return fed, appends, fr
  end
  local function pieces(stream, text, n)
    local out = {}
    for i = 1, #text, n do
      out[#out + 1] = { stream, text:sub(i, i + n - 1) }
    end
    return out
  end

  -- A partial line shows as it comes and is parsed when it ends.
  local fed, at_exit, fr = feed({
    { "stdout", "50%\r" },
    { "stdout", "100%\nsrc/lib.rs:2:1: " },
    { "stdout", "error: slow" },
    { "stdout", "\nnext" },
    { "stdout", " one\n" },
  })
  eq(fed, { "50%\r", "100%\nsrc/lib.rs:2:1: ", "error: slow", "\nnext", " one\n" }, "a partial line shows as it comes")
  eq(at_exit, {}, "nothing left at exit")
  eq(#fr.items, 1, "and is parsed whole", fr.items)
  eq(fr.items[1].message, "slow")

  -- A line on each stream in many pieces, interleaved: each shown as it
  -- comes and parsed whole, on its own.
  local outs = pieces("stdout", "src/lib.rs:1:1: warning: from stdout\n", 3)
  local errs = pieces("stderr", "src/lib.rs:2:1: error: from stderr\n", 2)
  local mixed, want = {}, {}
  for i = 1, math.max(#outs, #errs) do
    for _, c in pairs({ outs[i] or false, errs[i] or false }) do
      if c then
        mixed[#mixed + 1] = c
        want[#want + 1] = c[2]
      end
    end
  end
  fed, at_exit, fr = feed(mixed)
  eq(fed, want, "pieces on both streams show as they come")
  eq(at_exit, {})
  eq(#fr.items, 2, "both lines parsed whole", fr.items)

  -- cargo's JSON waits until its line is whole, and shows as rendered.
  local json = pieces("stdout", msg, 7)
  json[#json + 1] = { "stdout", '\n{"not":' }
  json[#json + 1] = { "stdout", '"cargo"}\nafter\n' }
  fed, at_exit, fr = feed(json)
  eq(fed, {
    "warning: unused variable: `x`\n --> src/main.rs:1:5\n",
    '{"not":"cargo"}\nafter\n',
  }, "JSON is held until whole")
  eq(at_exit, {})
  eq(#fr.items, 1, "a problem from JSON", fr.items)

  -- At exit, a line without its newline is ended and parsed.
  fed, at_exit, fr = feed({ { "stdout", "a\nsrc/lib.rs:2:1: " }, { "stdout", "error: last" } })
  eq(fed, { "a\nsrc/lib.rs:2:1: ", "error: last" })
  eq(at_exit, { "\n" }, "the shown line is ended at exit")
  eq(#fr.items, 1, "and parsed", fr.items)
  fed, at_exit, fr = feed({ { "stdout", "a\nb\n" }, { "stderr", "c\n" } })
  eq(at_exit, {}, "with trailing newlines, nothing at exit")
  fed, at_exit = feed({ { "stderr", msg:sub(1, 20) }, { "stderr", msg:sub(21) } })
  eq(fed, {}, "unended JSON is held")
  eq(at_exit, { "warning: unused variable: `x`\n --> src/main.rs:1:5\n" }, "and shown at exit")
  fed, at_exit, fr = feed({ { "stdout", "out" }, { "stderr", "src/lib.rs:2:1: error: err" } })
  eq(fed, { "out", "src/lib.rs:2:1: error: err" })
  eq(at_exit, { "\n", "\n" }, "each stream's line ended at exit")
  eq(#fr.items, 1, "the stderr line parsed alone", fr.items)

  -- Each run starts afresh: nothing of the last one's ending carries over,
  -- whether it finished, couldn't start or was stopped.
  local opts
  local function start()
    gui.run = function(_, o)
      opts = o
      return {
        stop = function()
          return true
        end,
      }
    end
    vim.cmd("Tasks run user:pieces")
    gui.run = run
    return state.runs["user:pieces"]
  end
  local function fields(x)
    return {
      running = x.running,
      finished = x.finished,
      stopped = x.stopped,
      error = x.error,
      code = x.code,
      signal = x.signal,
      job = x.job ~= nil,
      items = #x.items,
    }
  end
  local fresh = { running = true, finished = false, stopped = false, job = true, items = 0 }
  local function check_fresh(x, what)
    eq(fields(x), fresh, what)
    check(x.duration == nil, what .. ": no duration", x.duration)
    check(next(x.bufs) == nil, what .. ": no line buffers")
    local l = t:log(x.log)
    check(#l == 1 and l[1]:match("^%$ "), what .. ": just the command", l)
  end

  -- A run that finished with a problem, then one that couldn't start.
  fr = start()
  opts.on_output("src/lib.rs:2:1: error: one\n", "stdout")
  opts.on_exit({ code = 1 })
  eq(fields(fr), { running = false, finished = true, stopped = false, code = 1, job = false, items = 1 }, "finished")
  local same = fr
  fr = start()
  eq(rawequal(fr, same), true, "the task keeps its record")
  check_fresh(fr, "after a finished run")
  opts.on_exit({ error = "Couldn't start pieces: ENOENT: no such file" })
  eq(fields(fr), { running = false, finished = true, stopped = false, error = "ENOENT: no such file", code = -1, job = false, items = 0 }, "couldn't start")
  eq(fr.duration, 0, "took no time")
  eq(#t:log(fr.log), 2, "the command and the error", t:log(fr.log))
  check(t:log(fr.log)[2]:match("^Couldn't start pieces"), "the error shown", t:log(fr.log))

  -- After a run that couldn't start.
  fr = start()
  check_fresh(fr, "after a run that couldn't start")
  opts.on_output("src/lib.rs:3:1: warning: two\n", "stderr")
  opts.on_exit({ code = 0 })
  eq(fields(fr), { running = false, finished = true, stopped = false, code = 0, job = false, items = 1 }, "then finished")
  check(type(fr.duration) == "number", "with a duration")

  -- Stopped (killed by a signal), then run again.
  fr = start()
  check_fresh(fr, "after a run with a warning")
  vim.cmd("Tasks stop user:pieces")
  check(fr.stopped and fr.running, "stopping")
  opts.on_exit({ code = 143, signal = 15, stopped = true })
  eq(fields(fr), { running = false, finished = true, stopped = true, code = 143, signal = 15, job = false, items = 0 }, "stopped")
  fr = start()
  check_fresh(fr, "after a stopped run")
  opts.on_exit({ code = 0 })
  eq(fields(fr), { running = false, finished = true, stopped = false, code = 0, job = false, items = 0 }, "a run after a stop")

  -- Run again while it's starting, and it couldn't start: the restart goes
  -- with it (it would most likely fail too), and the next run, when it
  -- finishes, doesn't run itself again (#215).
  fr = start()
  start()
  eq(fr.restart, { args = nil }, "a restart asked for while it starts")
  opts.on_exit({ error = "Couldn't start pieces: ENOENT: no such file" })
  check(fr.error and not fr.running, "couldn't start, and not restarted")
  eq(fr.restart, nil, "the restart dropped")
  fr = start()
  opts.on_exit({ code = 0 })
  eq(fields(fr), { running = false, finished = true, stopped = false, code = 0, job = false, items = 0 }, "the next run ends, not run again")
end

-- Many problems: output only marks them changed, and they're sorted at
-- most five times a second, so a batch costs the same with 20,000
-- problems listed as with 2,000 (before, the sort made it 6 ms and
-- 72 ms).
do
  local gui = require("neovim_gpui")
  local Parser = getmetatable(parse.new(pdir)).__index
  local run, sorted = gui.run, Parser.list
  local batches, sorts = {}, 0
  gui.run = function(cmd, opts)
    local on_output = opts.on_output
    opts.on_output = function(data, ...)
      local t0 = vim.uv.hrtime()
      on_output(data, ...)
      local _, lines = data:gsub("\n", "")
      batches[#batches + 1] = { ms = (vim.uv.hrtime() - t0) / 1e6, lines = lines }
    end
    return run(cmd, opts)
  end
  Parser.list = function(...)
    sorts = sorts + 1
    return sorted(...)
  end
  -- With the panel open on the task, its problems list is redrawn too.
  local set, sets = errors.set, 0
  errors.set = function(...)
    sets = sets + 1
    return set(...)
  end
  -- What a batch costs while the list is at its longest: the median over
  -- the second half of the run. It's printed, not checked, as a busy
  -- machine makes batches bigger and preempts some; the sort count above
  -- is the check (the per-batch sort fails it at either size).
  local function many(n)
    t:show(ID)
    t:select(list, "user:many" .. n)
    batches, sorts, sets = {}, 0, 0
    local t0 = vim.uv.hrtime()
    vim.cmd("Tasks run user:many" .. n)
    wait_done("user:many" .. n, 60000)
    local secs = (vim.uv.hrtime() - t0) / 1e9
    eq(#state.runs["user:many" .. n].items, n * 200, "every problem listed")
    check(sorts <= secs / 0.2 + 3, "sorted at most five times a second, not per batch", { sorts, #batches, secs })
    check(sets > 1 and sets <= secs / 0.2 + 4, "the open panel's list updated while it ran, not per batch", { sets, secs })
    eq(#t:rows(errors), n * 200, "the open panel lists them all")
    local late = vim.list_slice(batches, math.floor(#batches / 2) + 1)
    local function median(key)
      local v = vim.tbl_map(function(b)
        return b[key]
      end, late)
      table.sort(v)
      return v[math.ceil(#v / 2)] or 0
    end
    return ("%.2f ms a batch of %d lines (%d batches, %d sorts, %d list updates)"):format(
      median("ms"),
      median("lines"),
      #batches,
      sorts,
      sets
    )
  end
  print("many problems: at 2,000, " .. many(10) .. "; at 20,000, " .. many(100))
  gui.run, Parser.list, errors.set = run, sorted, set
end

----------------------------------------------------------------------------
-- Killed by a signal is a failure (#361)
----------------------------------------------------------------------------
do
  local here = vim.fn.resolve(vim.fn.tempname())
  vim.fn.mkdir(here, "p")
  vim.cmd.cd(here)
  panel.setup({ tasks = { { name = "crash", cmd = "kill -SEGV $$" } }, sources = {} })
  state, list, errors = panel._state()
  t:show(ID)
  t:show(ID, false)
  vim.cmd("Tasks run user:crash")
  wait_done("user:crash")
  local cr = state.runs["user:crash"]
  eq({ cr.code, cr.signal }, { 0, 11 }, "libuv says code 0, and the signal")
  local b = list:get("user:crash").badge
  eq(b[#b].icon, "circle-x", "a failed badge")
  eq(b[#b].tooltip, "Killed by signal 11", "saying how")
  check(t:progress("kill -SEGV $$")[1] and t:progress("kill -SEGV $$")[1].status == "failed", "the progress item failed", t:progress())
  eq(state.failed_unseen, "user:crash", "a failure dot while the panel is hidden")
  local notice = t:notices()[#t:notices()]
  check(notice and notice.text:find("killed by signal 11", 1, true), "a notice says so", notice)
  eq(notice.level, vim.log.levels.ERROR, "as an error")
  t:show(ID)
  t:select(list, "user:crash")
  check(t:find(ID, function(el)
    return el.t == "text" and plain(el.text):match("^Killed by signal 11 after ")
  end), "the header says it was killed")
  vim.fn.delete(here, "rf")
end

----------------------------------------------------------------------------
-- Another folder's task of the same name starts clean (#362)
----------------------------------------------------------------------------
do
  local a, b = vim.fn.resolve(vim.fn.tempname()), vim.fn.resolve(vim.fn.tempname())
  for _, d in ipairs({ a, b }) do
    write(d .. "/src/main.rs", { "fn main() {}", "" })
  end
  write(a .. "/Makefile", { "build:", "\t@echo 'src/main.rs:2:1: error: in a' >&2; exit 2", "slow:", "\t@echo starting; sleep 1; echo slow done" })
  write(b .. "/Makefile", { "build:", "\t@echo b", "slow:", "\t@echo b" })
  local tns = vim.api.nvim_create_namespace("tasks")
  vim.cmd.cd(a)
  panel.setup({ tasks = {} })
  state, list, errors = panel._state()
  t:show(ID)
  t:select(list, "make:build")
  vim.cmd("Tasks run make:build")
  wait_done("make:build")
  eq(state.runs["make:build"].code, 2, "a's build failed")
  eq(#vim.diagnostic.get(nil, { namespace = tns }), 1, "with a problem")
  vim.cmd("Tasks run make:slow")
  t:wait(function()
    return t:log(state.runs["make:slow"].log)[2] == "starting"
  end, 3000)
  vim.cmd.cd(b)
  t:flush()
  eq(state.root, b, "in b")
  local br = state.runs["make:build"]
  check(not (br and br.finished), "b's build hasn't run", br)
  check(not (state.runs["make:slow"] and state.runs["make:slow"].running), "a's running task isn't b's", state.runs["make:slow"])
  check(not list:get("make:build").badge, "no badge on b's build", list:get("make:build").badge)
  check(t:find(ID, function(el)
    return el.t == "text" and plain(el.text) == "Not run yet"
  end), "b's build says it hasn't run", t:tree(ID))
  eq(#vim.diagnostic.get(nil, { namespace = tns }), 0, "a's problems went")
  eq(state.last, nil, "run again doesn't point at a's run")
  -- a's slow task carries on, and is there again back in a.
  t:wait(function()
    return #vim.tbl_filter(function(r)
      return r.finished
    end, state.away) == 1
  end, 5000)
  check(not (state.runs["make:slow"] and state.runs["make:slow"].finished), "its end isn't b's", state.runs["make:slow"])
  vim.cmd.cd(a)
  t:flush()
  check(state.runs["make:slow"] and state.runs["make:slow"].finished, "a's slow task's run is back with a")
  eq(t:log(state.runs["make:slow"].log)[3], "slow done", "with its log")
  vim.fn.delete(a, "rf")
  vim.fn.delete(b, "rf")
end

----------------------------------------------------------------------------
-- Back in a folder, a run kept away that has to make room is stopped
----------------------------------------------------------------------------
do
  local a, b = vim.fn.resolve(vim.fn.tempname()), vim.fn.resolve(vim.fn.tempname())
  write(a .. "/Makefile", { "slow:", "\t@echo starting; sleep 30" })
  vim.fn.mkdir(b, "p")
  local function go(dir)
    vim.cmd.cd(dir)
    t:flush()
  end
  local function start_slow()
    vim.cmd("Tasks run make:slow")
    local r = state.runs["make:slow"]
    t:wait(function()
      return t:log(r.log)[2] == "starting"
    end, 3000)
    return r
  end
  vim.cmd.cd(a)
  panel.setup({ tasks = {} })
  state, list, errors = panel._state()
  t:show(ID)
  local first = start_slow()
  go(b)
  -- The panel restores a's run before another can start there, so make two
  -- runs of one task by hand: hold the first back while the second starts.
  eq(state.away, { first }, "a's run is away")
  state.away = {}
  go(a)
  local second = start_slow()
  state.away = { first }
  go(b)
  go(a)
  check(state.runs["make:slow"] == second and second.running, "the newer run is a's, still going")
  eq(#state.away, 0, "nothing of a's is left away")
  -- The run that was dropped doesn't go on unseen.
  t:wait(function()
    return not first.running
  end, 5000)
  check(first.stopped and not second.stopped, "it was stopped, and only it")
  vim.cmd("Tasks stop make:slow")
  t:wait(function()
    return not second.running
  end, 5000)
  vim.fn.delete(a, "rf")
  vim.fn.delete(b, "rf")
end

----------------------------------------------------------------------------
-- The problems list follows :cd to a task of the same name (#362)
----------------------------------------------------------------------------
do
  local a, b = vim.fn.resolve(vim.fn.tempname()), vim.fn.resolve(vim.fn.tempname())
  write(a .. "/src/main.rs", { "fn main() {}", "" })
  -- Still running when left: a finished run goes with its folder.
  write(a .. "/Makefile", { "build:", "\t@echo 'src/main.rs:2:1: error: only in a' >&2; sleep 30" })
  write(b .. "/Makefile", { "build:", "\t@echo b" })
  local function go(dir)
    vim.cmd.cd(dir)
    t:flush()
  end
  local function texts()
    return vim.tbl_map(function(row)
      return row.item.text
    end, t:rows(errors))
  end
  vim.cmd.cd(a)
  panel.setup({ tasks = {} })
  state, list, errors = panel._state()
  t:show(ID)
  t:select(list, "make:build")
  vim.cmd("Tasks run make:build")
  local r = state.runs["make:build"]
  t:wait(function()
    return #t:rows(errors) == 1
  end, 3000)
  local rows = texts()
  eq(rows, { "only in a" }, "a's problem is listed")
  go(b)
  eq(state.selected, "make:build", "b's task of that name is selected")
  eq(texts(), {}, "none of a's problems in b")
  go(a)
  eq(texts(), rows, "a's problems are back in a")
  vim.cmd("Tasks stop make:build")
  t:wait(function()
    return not r.running
  end, 5000)
  vim.fn.delete(a, "rf")
  vim.fn.delete(b, "rf")
end

-- No tasks at all.
vim.cmd.cd(empty)
panel.setup({ tasks = {} })
t:show(ID)
t:flush()
check(t:find(ID, function(el)
  return el.t == "text" and plain(el.text):match("^No tasks in")
end), "the empty state", t:tree(ID))
check(not t:find(ID, { t = "list" }), "no list")

print(("tasks_spec: %d checks passed"):format(passed))
vim.cmd("qa!")
