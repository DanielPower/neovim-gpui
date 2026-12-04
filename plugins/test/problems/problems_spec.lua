-- The Problems panel with made-up diagnostics, without the GUI.
-- Run from the repository's root:
--   nvim --headless --clean -l plugins/test/problems/problems_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local t = require("neovim_gpui.testing").start()
local api = vim.api
local S = vim.diagnostic.severity
local ID = "problems"

local dir = vim.fn.tempname()
vim.fn.mkdir(dir .. "/src", "p")
vim.cmd.cd(dir)

local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
end

local function eq(a, b, what)
  check(vim.deep_equal(a, b), (what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a))
end

-- A file buffer with some lines, shown in the current window.
local function file(name, n)
  vim.fn.writefile(vim.fn["repeat"]({ "local x = 1" }, n or 20), dir .. "/" .. name)
  vim.cmd.edit(dir .. "/" .. name)
  return api.nvim_get_current_buf()
end

local function d(lnum, col, severity, message, extra)
  return vim.tbl_extend("force", { lnum = lnum, col = col, severity = severity, message = message }, extra or {})
end

require("gpui.problems").setup({ debounce = 10 })
local panel = require("gpui.problems")
local state, tree = panel._state()

-- Settles the debounce.
local function settle()
  vim.wait(60, function()
    return false
  end)
  t:flush()
end

local function status()
  t:flush()
  return t.status[ID]
end

-- The item's counts: "errors warnings".
local function status_text()
  local plain = require("neovim_gpui.testing").plain
  return vim.trim((plain(status().text or {}):gsub("%s+", " ")))
end

----------------------------------------------------------------------------
-- Empty
----------------------------------------------------------------------------
t:show(ID)
settle()
check(t:find(ID, { t = "text", text = "No problems in the open files" }), "empty state", t:tree(ID))
check(t:find(ID, { t = "icon", glyph = "unplug" }), "the no-language-server note")
check(not t:find(ID, { t = "tree" }), "no tree while empty")
-- One item: icon, count, icon, count; zeros muted, each icon with a tooltip.
local function sym(i)
  return status().text[i]
end
eq(sym(1).icon, "circle-x", "error icon in the text")
eq(sym(1).hl, "gui.muted", "muted with nothing wrong")
eq(sym(1).tooltip, "0 errors")
eq(sym(4).icon, "triangle-alert")
eq(sym(4).hl, "gui.muted")
eq(sym(4).tooltip, "0 warnings")
eq(status_text(), "0 0", "zeros")
eq({ t:badge(ID) }, {}, "no badge on the tab with no problems")
eq(sym(2)[2], "gui.muted", "zero counts are muted")
check(status().icon == nil, "no separate icon")
check(t.status["problems.warnings"] == nil, "no second item")
check(t:find(ID, { t = "button", tooltip = "Expand all" }).disabled, "collapse all disabled with no files")

----------------------------------------------------------------------------
-- Problems in two files and two namespaces
----------------------------------------------------------------------------
local ns = api.nvim_create_namespace("spec.lint")
local ns2 = api.nvim_create_namespace("spec.tests")
local b1 = file("src/b.lua")
local b2 = file("a.lua")
vim.diagnostic.set(ns, b1, {
  d(9, 4, S.WARN, "unused variable `x`", { source = "lint", code = "W1" }),
  d(2, 0, S.ERROR, "mismatched types\nexpected `Pixels`, found `f32`", { source = "rustc", code = "E0308" }),
})
vim.diagnostic.set(ns2, b1, { d(0, 0, S.INFO, "test passed", { source = "tests." }) })
vim.diagnostic.set(ns, b2, {
  d(4, 2, S.HINT, "could be local"),
  d(4, 2, S.HINT, "could be local"), -- duplicates keep separate keys
})
settle()

local tr = t:find(ID, { t = "tree" })
check(tr, "a tree once there are problems")
local rows = t:rows(tree)
eq(#rows, 7, "two files and five problems")
eq(rows[1].item.text, "a.lua", "files sorted by path: a.lua first")
eq(rows[4].item.text, "b.lua")
eq(rows[4].item.desc, "src")
check(rows[2].key ~= rows[3].key, "duplicate messages get different keys")
-- b.lua's problems by position: info at 1, error at 3, warning at 10
eq(rows[5].item.badge[1][1], "1:1")
eq(rows[6].item.text, "mismatched types\nexpected `Pixels`, found `f32`", "the whole message")
eq(rows[6].item.wrap, true, "wrapped")
eq(rows[6].item.tooltip, "Error from rustc E0308 at line 3, column 1")
local plain = require("neovim_gpui.testing").plain
eq(plain(rows[6].item.desc), "rustc E0308", "source and code")
eq(rows[6].item.desc[3].mono, true, "the code in mono")
check(not rows[6].item.desc[1].mono, "the source in the UI font")
eq(rows[6].item.badge[1].mono, true, "position in mono")
eq(plain(rows[5].item.desc), "tests", "a trailing full stop in the source goes")
eq(rows[6].item.icon, "circle-x")
eq(rows[7].item.icon, "triangle-alert")
eq(rows[2].item.icon, "circle-dot")
-- No language server: only copy.
eq(vim.tbl_map(function(a)
  return a.id
end, t:actions(tree, rows[6].key)), { "copy" }, "no quick fix without a server")
eq(t:actions(tree, rows[1].key), {}, "file rows have no row actions")

-- The file row's badge counts by severity, with dots.
local badge = rows[4].item.badge
eq(badge[1].dot, true)
eq(badge[1].hl, "gui.error")
eq(badge[1].tooltip, "1 error")

-- The severity select counts.
local sel = t:find(ID, { t = "select" })
eq(vim.tbl_map(function(i)
  return require("neovim_gpui.testing").plain(i.label)
end, sel.items), { "All 5", "Errors 1", "Warnings 1", "Info 3" })

-- The status item: errors then warnings.
eq(sym(1).hl, "gui.error")
eq(sym(1).tooltip, "1 error")
eq(sym(4).hl, "gui.warn")
eq(status_text(), "1 1")
check(sym(2)[2] == nil, "counts in the normal colour")
check(status().tooltip:find("1 error, 1 warning, 1 info, 2 hints", 1, true), "status tooltip", status().tooltip)
eq({ t:badge(ID) }, { "1", "gui.error" }, "the errors on the tab")

----------------------------------------------------------------------------
-- Filters
----------------------------------------------------------------------------
t:choose(ID, {}, "error")
eq(t:outline(tree), { "f\31" .. b1, "  " .. rows[6].key }, "errors only")
assert(t:key(ID, "f")) -- next: warnings
eq(state.filter, "warn")
eq(#t:rows(tree), 2)
assert(t:key(ID, "f")) -- info (and hints)
eq(#t:rows(tree), 5)
assert(t:key(ID, "f")) -- back to all
eq(#t:rows(tree), 7)

-- Errors in a file with none: the empty state names the filter.
vim.cmd.buffer(b2)
assert(t:key(ID, "c"))
eq(state.current_file, true)
eq(t:outline(tree)[1], "f\31" .. b2, "current file only")
eq(#t:rows(tree), 3)
check(t:find(ID, { t = "button", label = "Current file" }).pressed, "the toggle shows it's on")
t:choose(ID, {}, "error")
check(t:find(ID, { t = "text", text = "No errors in this file" }), "empty state for a filter", t:tree(ID))
-- The counts follow the scope.
sel = t:find(ID, { t = "select" })
eq(require("neovim_gpui.testing").plain(sel.items[1].label), "All 2")
-- Switching files follows the editor.
vim.cmd.buffer(b1)
settle()
eq(#t:rows(tree), 2, "the current file follows the editor")
t:choose(ID, {}, "all")
t:click(ID, { label = "Current file" })
eq(state.current_file, false)
eq(#t:rows(tree), 7)

----------------------------------------------------------------------------
-- Expansion and selection survive refreshes
----------------------------------------------------------------------------
t:expand(tree, "f\31" .. b2, false)
eq(#t:rows(tree), 5)
local err_key = rows[6].key
t:select(tree, err_key)
-- Lines added above move the error; its key stays.
vim.diagnostic.set(ns, b1, {
  d(19, 4, S.WARN, "unused variable `x`", { source = "lint", code = "W1" }),
  d(12, 0, S.ERROR, "mismatched types\nexpected `Pixels`, found `f32`", { source = "rustc", code = "E0308" }),
})
settle()
eq(#t:rows(tree), 5, "the collapsed file stays collapsed")
eq(t:selected(tree), err_key, "the selected problem keeps its key")
eq(tree:get(err_key).badge[1][1], "13:1", "and shows its new line")

-- Collapse all / expand all.
check(t:find(ID, { t = "button", tooltip = "Collapse all" }), "collapse all while something's open")
assert(t:key(ID, "W"))
eq(#t:rows(tree), 2, "all collapsed")
check(t:find(ID, { t = "button", tooltip = "Expand all" }), "then it expands")
t:click(ID, { tooltip = "Expand all" })
eq(#t:rows(tree), 7)

----------------------------------------------------------------------------
-- Going to a problem
----------------------------------------------------------------------------
vim.cmd.buffer(b2)
local before = #t:ops("focus_editor")
t:select(tree, err_key) -- jump_on_select: the editor follows, the panel keeps the keyboard
eq(api.nvim_get_current_buf(), b1, "selecting moves the editor")
eq(api.nvim_win_get_cursor(0), { 13, 0 })
eq(#t:ops("focus_editor"), before, "selecting keeps the keyboard in the panel")
local warn_key = t:rows(tree)[7].key
t:open(tree, warn_key, "key")
eq(api.nvim_win_get_cursor(0), { 20, 4 })
eq(#t:ops("focus_editor"), before + 1, "Enter gives the editor the keyboard")
t:open(tree, warn_key, "mouse")
eq(#t:ops("focus_editor"), before + 1, "a click doesn't")
-- A file row opens at its first problem.
t:open(tree, "f\31" .. b2, "key")
eq(api.nvim_get_current_buf(), b2)
eq(api.nvim_win_get_cursor(0), { 5, 2 })

-- The problem under the editor's cursor is marked current, without
-- moving the selection.
local function rest_cursor(buf, row, col)
  api.nvim_win_set_buf(0, buf)
  api.nvim_win_set_cursor(0, { row, col })
  vim.cmd("doautocmd CursorMoved")
  vim.wait(250, function()
    return false
  end)
end
t:select(tree, warn_key)
rest_cursor(b1, 13, 0)
eq(t:current(tree), err_key, "the error under the cursor is current")
eq(t:selected(tree), warn_key, "the selection stays")
rest_cursor(b1, 20, 10)
eq(t:current(tree), warn_key, "follows the cursor")
rest_cursor(b1, 5, 0)
eq(t:current(tree), nil, "no problem on the line: no mark")
t:choose(ID, {}, "error")
rest_cursor(b1, 20, 4)
eq(t:current(tree), nil, "a filtered-out problem isn't marked")
t:choose(ID, {}, "all")
eq(t:current(tree), warn_key, "and is once it shows again")
-- Two problems at one spot: going to the second marks the second.
vim.diagnostic.set(ns2, b1, { d(19, 4, S.INFO, "same spot") })
settle()
local same
for _, r in ipairs(t:rows(tree)) do
  if r.item.text == "same spot" then
    same = r.key
  end
end
t:select(tree, warn_key)
vim.cmd("doautocmd CursorMoved")
vim.wait(250, function() return false end)
eq(t:current(tree), warn_key, "the one gone to")
t:select(tree, same)
vim.cmd("doautocmd CursorMoved")
vim.wait(250, function() return false end)
eq(t:current(tree), same, "the other one gone to")
vim.diagnostic.reset(ns2, b1)
settle()

-- A diagnostic past the end of the buffer doesn't break the jump.
vim.diagnostic.set(ns2, b2, { d(500, 80, S.ERROR, "past the end") })
settle()
local past
for _, r in ipairs(t:rows(tree)) do
  if r.item.text == "past the end" then
    past = r.key
  end
end
t:open(tree, past, "key")
eq(api.nvim_win_get_cursor(0)[1], 20, "clamped to the last line")
vim.diagnostic.reset(ns2, b2)

-- Going to problems adds one jump per browse, from where the editor was
-- before it (#278): Ctrl+O comes back there, not to each row passed.
local function jumps()
  t:flush()
  return vim.tbl_map(function(j)
    return { j.bufnr, j.lnum }
  end, vim.fn.getjumplist()[1])
end
local b2_key
for _, r in ipairs(t:rows(tree)) do
  if r.item.kind == "diag" and r.item.buf == b2 then
    b2_key = r.key
  end
end
t:focus(nil)
-- In the same file.
api.nvim_win_set_buf(0, b1)
api.nvim_win_set_cursor(0, { 3, 0 })
vim.cmd("clearjumps")
t:focus(ID)
t:select(tree, err_key)
t:select(tree, warn_key)
t:open(tree, warn_key, "key")
eq(jumps(), { { b1, 3 } }, "one jump in the same file")
vim.cmd([[execute "normal! \<C-o>"]])
eq(api.nvim_win_get_cursor(0), { 3, 0 }, "Ctrl+O comes back in the same file")
-- Through other files.
api.nvim_win_set_buf(0, b2)
api.nvim_win_set_cursor(0, { 3, 0 })
vim.cmd("clearjumps")
t:focus(ID)
t:select(tree, err_key)
t:select(tree, b2_key)
t:select(tree, warn_key)
t:open(tree, warn_key, "key")
eq(t.focused, nil, "Enter gave the editor the keyboard")
eq(api.nvim_win_get_cursor(0), { 20, 4 })
eq(jumps(), { { b2, 3 } }, "one jump, at the pre-browse spot")
vim.cmd([[execute "normal! \<C-o>"]])
eq({ api.nvim_get_current_buf(), api.nvim_win_get_cursor(0)[1] }, { b2, 3 }, "Ctrl+O comes back")
-- A new browse (the keyboard was in the editor) adds its own jump.
api.nvim_win_set_cursor(0, { 7, 0 })
t:focus(ID)
t:select(tree, err_key)
t:select(tree, warn_key)
eq(vim.tbl_filter(function(j)
  return j[1] == b2 and j[2] == 7
end, jumps()), { { b2, 7 } }, "the next browse's start is in the jumplist")
t:focus(nil)

-- Copy.
t:action(tree, err_key, "copy")
eq(vim.fn.getreg('"'), "mismatched types\nexpected `Pixels`, found `f32`")
eq(vim.tbl_map(function(e)
  return e.label
end, t:menu(tree, err_key)), { "Go to problem", "Quick fix", "Copy message", "Copy with location" })
check(t:menu(tree, err_key)[2].disabled, "quick fix disabled in the menu without a server")
t:menu_click(tree, err_key, "Copy with location")
eq(vim.fn.getreg('"'), "src/b.lua:13:1: mismatched types\nexpected `Pixels`, found `f32`")

----------------------------------------------------------------------------
-- Hidden: no tree work, but the status item keeps counting
----------------------------------------------------------------------------
t:show(ID, false)
local model_ops = #t:ops("model")
vim.diagnostic.set(ns, b2, { d(0, 0, S.ERROR, "new error") })
settle()
eq(#t:ops("model"), model_ops, "no model updates while hidden")
eq(status_text(), "2 1", "status counts while hidden")
eq({ t:badge(ID) }, { "2", "gui.error" }, "the tab's badge counts while hidden")
check(status().tooltip:find("Click to show", 1, true), "status says it shows", status().tooltip)
t:show(ID)
settle()
check(#t:ops("model") > model_ops, "catches up when shown")
local found = false
for _, r in ipairs(t:rows(tree)) do
  found = found or r.item.text == "new error"
end
check(found, "the new error shows")

-- The status item toggles the panel.
local hides = #t:ops("hide")
t.gui._event(status().on_click["$fn"])
eq(#t:ops("hide"), hides + 1, "status click hides the visible panel")
t:show(ID, false)
local shows = #t:ops("show")
t.gui._event(status().on_click["$fn"])
eq(#t:ops("show"), shows + 1, "and shows it when hidden")
t:show(ID)

----------------------------------------------------------------------------
-- Buffers going away
----------------------------------------------------------------------------
local b3 = file("gone.lua")
vim.diagnostic.set(ns, b3, { d(0, 0, S.WARN, "doomed") })
settle()
eq(#vim.tbl_filter(function(r)
  return r.depth == 0
end, t:rows(tree)), 3)
api.nvim_buf_delete(b3, { force = true })
settle()
eq(#vim.tbl_filter(function(r)
  return r.depth == 0
end, t:rows(tree)), 2, "a wiped buffer's file goes")

-- Unnamed buffers have a label.
local scratch = api.nvim_create_buf(true, false)
vim.diagnostic.set(ns, scratch, { d(0, 0, S.INFO, "scratch note") })
settle()
check(tree:get("f\31" .. scratch).text == "[No Name]", "no-name buffer", tree:get("f\31" .. scratch))
vim.diagnostic.reset(ns, scratch)

----------------------------------------------------------------------------
-- A language server: the note goes, and quick fixes work
----------------------------------------------------------------------------
local fake = dofile(root .. "/plugins/test/lsp-status/fake_server.lua")
local asked
vim.cmd.buffer(b1)
local client_id = vim.lsp.start({
  name = "fake",
  cmd = fake.cmd({
    handlers = {
      ["textDocument/codeAction"] = function(params)
        asked = params
        return {
          {
            title = "Fix the types",
            kind = "quickfix",
            edit = {
              changes = {
                [vim.uri_from_bufnr(b1)] = {
                  { range = { start = { line = 12, character = 0 }, ["end"] = { line = 12, character = 7 } }, newText = "local y" },
                },
              },
            },
          },
        }
      end,
    },
  }),
  root_dir = dir,
})
check(client_id, "fake server started")
t:wait(function()
  return #vim.lsp.get_clients({ bufnr = b1 }) == 1 and vim.lsp.get_clients()[1].initialized
end)
settle()
check(not t:find(ID, { t = "icon", glyph = "unplug" }), "no note with a server running")
eq(vim.tbl_map(function(a)
  return a.id
end, t:actions(tree, err_key)), { "fix", "copy" }, "quick fix with a code action server")
t:action(tree, err_key, "fix")
t:wait(function()
  return asked ~= nil
end)
eq(asked.range.start, { line = 12, character = 0 }, "the diagnostic's range")
eq(asked.context.diagnostics[1].message, "mismatched types\nexpected `Pixels`, found `f32`", "the diagnostic as context")
-- One action: vim.ui.select asks (the picker).
t:wait(function()
  return #t.pickers > 0
end)
t:answer(1)
t:wait(function()
  return api.nvim_buf_get_lines(b1, 12, 13, false)[1] == "local y = 1"
end)

-- Diagnostics the server publishes show too, next to the others.
fake.servers.fake.publish(vim.uri_from_bufnr(b2), {
  { range = { start = { line = 1, character = 0 }, ["end"] = { line = 1, character = 3 } }, severity = 1, message = "from the server", source = "fake" },
})
settle()
found = false
for _, r in ipairs(t:rows(tree)) do
  found = found or (r.item.text == "from the server" and plain(r.item.desc) == "fake")
end
check(found, "server diagnostics show")
vim.lsp.get_client_by_id(client_id):stop(true)
t:wait(function()
  return #vim.lsp.get_clients() == 0
end)
settle()
check(t:find(ID, { t = "icon", glyph = "unplug" }), "the note comes back when the server goes")

----------------------------------------------------------------------------
-- The command
----------------------------------------------------------------------------
local focus = #t:ops("focus")
vim.cmd("Problems")
eq(#t:ops("focus"), focus + 1, ":Problems focuses")
vim.cmd("Problems warn")
eq(state.filter, "warn")
vim.cmd("Problems current")
eq(state.current_file, true)
vim.cmd("Problems current")
vim.cmd("Problems all")
eq(vim.fn.getcompletion("Problems ", "cmdline"), { "all", "close", "current", "error", "info", "toggle", "warn" })

----------------------------------------------------------------------------
-- Many problems
----------------------------------------------------------------------------
local many = {}
for i = 1, 5000 do
  many[i] = d(i % 20, 0, (i % 4) + 1, "problem " .. i)
end
local t0 = vim.uv.hrtime()
vim.diagnostic.set(ns, b2, many)
settle()
local ms = (vim.uv.hrtime() - t0) / 1e6
check(#t:rows(tree) > 5000, "five thousand problems", #t:rows(tree))
print(("5000 problems: %.0f ms"):format(ms))

vim.fn.delete(dir, "rf")
print("ok")
