-- The Registers panel without the GUI. Run from the repository's root:
--   nvim --headless --clean -l plugins/registers-panel/test/registers_panel_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root .. "/plugins/registers-panel")

vim.o.showmode = false
local t = require("neovim_gpui.testing").start()
local ID = "registers-panel"

-- Start from empty registers.
for _, r in ipairs(vim.split('"abcdefghijklmnopqrstuvwxyz0123456789-/', "")) do
  vim.fn.setreg(r, {})
end

local panel = require("registers_panel")
panel.setup({ system = false })
local list = panel.list

local function keys(k)
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(k, true, true, true), "xt", false)
end
local function lines()
  return vim.api.nvim_buf_get_lines(0, 0, -1, false)
end
local function set_lines(l)
  vim.api.nvim_buf_set_lines(0, 0, -1, false, l)
  vim.api.nvim_win_set_cursor(0, { 1, 0 })
end
local function keys_of_rows()
  return vim.tbl_map(function(r)
    return r.key
  end, t:rows(list))
end
local function row(key)
  for _, r in ipairs(t:rows(list)) do
    if r.key == key then
      return r.item
    end
  end
end
local function text(v)
  return require("neovim_gpui.testing").plain(v) or v
end
-- A row's text is the register's name, then its contents.
local function contents(key)
  local r = row(key)
  return r and r.text[3][1]
end
local function editor_value()
  local el = t:find(ID, function(el)
    return el.t == "input" and el.multiline
  end)
  return el and el.value, el
end
local function has_button(label)
  local b = t:find(ID, { t = "button", label = label })
  return b ~= nil, b
end
local function count_key()
  return "count"
end
local function step(name)
  io.stdout:write("  " .. name .. "\n")
end

t:show(ID)

step("empty state")
local rows = t:rows(list)
assert(#rows == 0 or (#rows == 1 and rows[1].key == ":"), vim.inspect(keys_of_rows()))
assert(t:find(ID, { t = "list" }).empty:match("Nothing in the registers"))

step("record a macro, recording shown live")
set_lines({ "one", "two", "three" })
keys("qa")
assert(vim.fn.reg_recording() == "a")
t:wait(function()
  return panel._state.recording == "a"
end)
assert(t:rows(list)[1].key == "a", "the recording register goes first")
assert(row("a").desc == "recording" and row("a").icon == "circle-dot", vim.inspect(row("a")))
assert(t:find(ID, function(el)
  return el.t == "badge" and text(el.text):match("Recording @a")
end))
keys("A!<Esc>jq")
t:wait(function()
  return panel._state.recording == "" and row("a") and row("a").desc == "macro"
end)
assert(vim.fn.getreg("a") == "A!\27j")
assert(contents("a") == "A!<Esc>j", vim.inspect(row("a").text))
assert(row("a").text[1][1] == '"a' and row("a").text[1].mono and row("a").text[3].mono)
assert(row("a").icon == "repeat")
assert(vim.deep_equal(row("a").actions, { "paste", "run" }), vim.inspect(row("a").actions))
assert(lines()[1] == "one!")

step("select it: the editor shows keys")
t:select(list, "a")
assert(editor_value() == "A!<Esc>j", tostring(editor_value()))
assert(t:find(ID, { t = "section", title = "Macro @a" }))
local _, save = has_button("Save")
assert(save.disabled, "nothing to save yet")

step("run it on the current line, and with a count")
t:click(ID, { label = "Run" })
assert(lines()[2] == "two!", vim.inspect(lines()))
t:type(ID, count_key(), "1")
set_lines({ "a", "b", "c", "d" })
t:type(ID, count_key(), "3")
t:click(ID, { label = "Run" })
assert(vim.deep_equal(lines(), { "a!", "b!", "c!", "d" }), vim.inspect(lines()))
-- Enter in the count field runs it, and the field keeps its count.
set_lines({ "a", "b", "c" })
t:type(ID, count_key(), "2", true)
assert(vim.deep_equal(lines(), { "a!", "b!", "c" }), vim.inspect(lines()))
assert(t:find(ID, function(el)
  return el.t == "input" and el.key == "count" and el.clear_on_submit == false
end))
t:type(ID, count_key(), "")

step("edit and save: keys go back through replace_termcodes")
local _, el = editor_value()
t:type(ID, el.key, "I<lt>-<Tab><Esc>j")
_, save = has_button("Save")
assert(not save.disabled)
assert(t:find(ID, { t = "button", tooltip = "Revert to what's in the register" }))
t:click(ID, { label = "Save" })
assert(vim.fn.getreg("a") == "I<-\t\27j", vim.inspect(vim.fn.getreg("a")))
assert(vim.fn.getregtype("a") == "v")
assert(editor_value() == "I<lt>-<Tab><Esc>j", tostring(editor_value()))
assert(not t:find(ID, { t = "button", tooltip = "Revert to what's in the register" }))

step("Enter in the editor saves")
_, el = editor_value()
-- (typing first re-renders: the GUI finds the field's handlers by name, the
-- test by the element it typed into)
t:type(ID, el.key, "A;<Esc>")
t:type(ID, el.key, "A;<Esc>", true)
assert(vim.fn.getreg("a") == "A;\27", vim.inspect(vim.fn.getreg("a")))
assert(editor_value() == "A;<Esc>", "the field gets its text back")
local _, after_el = editor_value()
assert(after_el.key == el.key, "the same field stays, so it keeps the keyboard")
assert(after_el.mono and after_el.clear_on_submit == false)
-- Saving "<" typed as is: the field shows it as Neovim's notation.
t:type(ID, el.key, "A<<Esc>")
t:type(ID, el.key, "A<<Esc>", true)
assert(vim.fn.getreg("a") == "A<\27", vim.inspect(vim.fn.getreg("a")))
assert(editor_value() == "A<lt><Esc>", tostring(editor_value()))
assert(select(2, editor_value()).key == el.key)
t:type(ID, el.key, "A;<Esc>")
t:type(ID, el.key, "A;<Esc>", true)

step("revert drops what was typed")
_, el = editor_value()
t:type(ID, el.key, "xyz")
t:click(ID, { tooltip = "Revert to what's in the register" })
assert(editor_value() == "A;<Esc>")
assert(vim.fn.getreg("a") == "A;\27")

step("run on lines: a range from the prompt")
set_lines({ "1", "2", "3", "4" })
t:click(ID, { label = "Run on lines…" })
local p = t:answer("2,3")
assert(p.input, vim.inspect(p))
assert(vim.deep_equal(lines(), { "1", "2;", "3;", "4" }), vim.inspect(lines()))

step("a macro that fails reports it and doesn't throw")
vim.fn.setreg("z", "/nothing-matches-this\r")
panel.refresh()
t:select(list, "z")
local notes = {}
local orig_notify = vim.notify
vim.notify = function(msg, level)
  notes[#notes + 1] = { msg, level }
end
t:click(ID, { label = "Run" })
vim.notify = orig_notify
assert(#notes == 1 and notes[1][2] == vim.log.levels.ERROR and notes[1][1]:match("E486"), vim.inspect(notes))

step("yank and delete: kinds, line counts, the unnamed register")
set_lines({ "alpha beta", "gamma", "delta", "eps" })
keys("yiw")
keys("j2dd")
t:wait(function()
  return row("1") ~= nil
end)
assert(row("0").desc == "yank" and contents("0") == "alpha", vim.inspect(row("0")))
assert(row("1").desc == "delete · 2 lines", vim.inspect(row("1")))
assert(contents("1") == "gamma")
assert(row('"').desc == "unnamed · from 1 · 2 lines", vim.inspect(row('"')))
assert(vim.deep_equal(row("0").actions, { "paste" }))
keys("x")
t:wait(function()
  return row("-") ~= nil
end)
assert(row("-").desc == "small delete")

step("paste a register after the cursor (row action)")
set_lines({ "X" })
t:action(list, "0", "paste")
assert(lines()[1] == "Xalpha", vim.inspect(lines()))

step("linewise register: edited as text, stays linewise")
vim.fn.setreg("b", { "first", "second" }, "l")
panel.refresh()
t:select(list, "b")
assert(row("b").desc == "text · 2 lines", vim.inspect(row("b")))
assert(editor_value() == "first\nsecond", vim.inspect(editor_value()))
_, el = editor_value()
t:type(ID, el.key, "first\nsecond\nthird")
t:click(ID, { label = "Save" })
assert(vim.fn.getregtype("b") == "V", vim.fn.getregtype("b"))
assert(vim.deep_equal(vim.fn.getreg("b", 1, 1), { "first", "second", "third" }))
set_lines({ "top" })
t:action(list, "b", "paste")
assert(vim.deep_equal(lines(), { "top", "first", "second", "third" }), vim.inspect(lines()))

step("switching to keys shows the linewise register in notation, and saves it back")
t:choose(ID, { t = "select" }, "keys")
assert(editor_value() == "first<NL>second<NL>third<NL>", vim.inspect(editor_value()))
_, el = editor_value()
t:type(ID, el.key, "one<NL>two<NL>")
t:click(ID, { label = "Save" })
assert(vim.fn.getregtype("b") == "V")
assert(vim.deep_equal(vim.fn.getreg("b", 1, 1), { "one", "two" }), vim.inspect(vim.fn.getreg("b", 1, 1)))

step("blockwise register stays blockwise")
vim.fn.setreg("c", { "ab", "cd" }, "b")
panel.refresh()
t:select(list, "c")
_, el = editor_value()
t:type(ID, el.key, "abc\ncd")
t:click(ID, { label = "Save" })
assert(vim.fn.getregtype("c") == "\0223", vim.inspect(vim.fn.getregtype("c")))

step("special characters: saving unchanged text in keys mode is lossless")
local weird = "a<b>\\|\t\"'\r\27\128kbé€😀"
vim.fn.setreg("d", weird, "c")
panel.refresh()
t:select(list, "d")
assert(row("d").desc == "macro", "control characters make it look like keys")
panel._actions.save("d", editor_value(), "keys")
assert(vim.fn.getreg("d") == weird, vim.inspect(vim.fn.getreg("d")))

step("text register in text mode is lossless too (tabs, unicode)")
local plain = "tab\there <lt> é"
vim.fn.setreg("e", plain, "c")
panel.refresh()
t:select(list, "e")
assert(row("e").desc == "text")
assert(editor_value() == plain)
_, el = editor_value()
t:type(ID, el.key, plain .. "!")
t:click(ID, { label = "Save" })
assert(vim.fn.getreg("e") == plain .. "!")

step("read-only registers: no Save, no Clear")
set_lines({ "" })
keys("ihello<Esc>")
panel.refresh()
t:select(list, ".")
assert(row(".").desc == "last insert")
assert(not has_button("Save"))
local clear = t:find(ID, { t = "button", tooltip = "Clear the register" })
assert(clear.disabled)
assert(t:find(ID, { text = "Neovim sets this register itself: it can't be changed here." }))
vim.cmd("silent! file scratch.txt")
panel.refresh()
assert(row("%") and contents("%") == "scratch.txt", vim.inspect(row("%")))
t:select(list, "%")
assert(not has_button("Run"), "% can't be run")

step("expression register: shown as typed, never evaluated, not runnable")
vim.g.evaluated = 0
vim.fn.setreg("=", "execute('let g:evaluated += 1')")
panel.refresh()
panel.refresh()
assert(vim.g.evaluated == 0, "getreg('=') evaluated the expression")
assert(contents("=") == "execute('let g:evaluated += 1')")
assert(vim.deep_equal(row("=").actions, {}))
t:select(list, "=")
assert(not has_button("Run"))

step("huge register: the row and editor are cut, Save is off")
local big = {}
for i = 1, 5000 do
  big[i] = ("line %d %s"):format(i, ("x"):rep(20))
end
vim.fn.setreg("h", big, "l")
panel.refresh()
assert(vim.fn.strchars(contents("h")) <= 60)
assert(row("h").desc == "text · 5000 lines")
t:select(list, "h")
assert(#editor_value() <= 20000, #editor_value())
assert(t:find(ID, function(e)
  return e.t == "text" and text(e.text):match("^Showing the first 20000 of")
end))
_, el = editor_value()
t:type(ID, el.key, "short")
_, save = has_button("Save")
assert(save.disabled)
assert(#vim.fn.getreg("h", 1, 1) == 5000)

step("a long single line is cut on its row")
vim.fn.setreg("l", ("y"):rep(100000))
panel.refresh()
assert(contents("l") == ("y"):rep(59) .. "…", contents("l"))

step("changed elsewhere (:let) shows on refresh, dropping the stale draft")
t:select(list, "e")
_, el = editor_value()
t:type(ID, el.key, "draft")
vim.cmd("let @e = 'from let'")
t:show(ID, false)
t:show(ID, true)
assert(contents("e") == "from let")
assert(editor_value() == "from let", tostring(editor_value()))

step("clear a register: it leaves the list and the editor")
t:click(ID, { tooltip = "Clear the register" })
assert(vim.fn.getreg("e") == "")
assert(row("e") == nil)
assert(editor_value() == nil)

step("widget keys: P pastes the selected register before the cursor")
vim.fn.setreg("f", "Q")
panel.refresh()
t:select(list, "f")
set_lines({ "Z" })
assert(t:key(ID, "P"))
assert(lines()[1] == "QZ", vim.inspect(lines()))
assert(t:key(ID, "@"), "@ runs it")

step("context menu")
local labels = vim.tbl_map(function(e)
  return e.label
end, t:menu(list, "f"))
assert(vim.deep_equal(labels, {
  "Paste after the cursor",
  "Paste before the cursor",
  "Run",
  "Run on lines…",
  "Copy to the clipboard",
  "Clear",
}), vim.inspect(labels))
t:menu_click(list, "f", "Clear")
assert(vim.fn.getreg("f") == "")

step("recording into an empty register shows a row")
vim.fn.setreg("g", {})
keys("qg")
t:wait(function()
  return row("g") ~= nil
end)
assert(row("g").desc == "recording")
keys("q")
t:wait(function()
  return panel._state.recording == ""
end)

print("ok")
