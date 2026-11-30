-- The Undo history panel without the GUI. Run from the repository's root:
--   nvim --headless --clean -l plugins/undo-history/test/undo_history_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root .. "/plugins/undo-history")

vim.o.showmode = false
local t = require("neovim_gpui.testing").start()
local ID = "undo"
local api = vim.api

-- Headless Neovim has no external windows for gui.buffer: the preview's
-- text is checked in its buffer instead.
local notify = vim.notify
vim.notify = function(msg, ...)
  if not tostring(msg):match("external windows") then
    notify(msg, ...)
  end
end

local panel = require("undo_history")
panel.setup({ debounce = 10 })
local tree = panel.tree
local state = panel._state

local function step(name)
  io.stdout:write("  " .. name .. "\n")
end
local function keys(k)
  api.nvim_feedkeys(api.nvim_replace_termcodes(k, true, true, true), "xt", false)
end
local function plain(v)
  return require("neovim_gpui.testing").plain(v) or v
end
local function item(key)
  return tree:get(tostring(key))
end
local function diff_text()
  local el = t:find(ID, { t = "buffer" })
  assert(el, "no preview window")
  local buf = vim.fn.bufnr("undo-history://diff")
  return api.nvim_buf_get_lines(buf, 0, -1, false)
end
local function last()
  local o = t:outline(tree)
  return o[#o]
end
local function settle()
  -- Debounced refreshes and the line counts, a few states per turn.
  vim.wait(200, function()
    return false
  end)
  t:flush()
end

step("an empty buffer: no changes yet")
t:show(ID)
settle()
assert(t:find(ID, { empty = "No changes yet. Edits to this buffer show here" }))
assert(not t:find(ID, { t = "buffer" }), "no preview without states")

step("a file with a history, and a branch")
local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
local file = dir .. "/notes.txt"
vim.fn.writefile({ "one", "two", "three" }, file)
vim.cmd.edit(file)
local buf = api.nvim_get_current_buf()
settle()
assert(#t:rows(tree) == 0)
keys("ggAx<Esc>") -- 1
keys("jAy<Esc>") -- 2
keys("u") -- back to 1
keys("Goadded<Esc>") -- 3: a branch beside 2
vim.cmd("write")
keys("ggdd") -- 4
settle()
assert(vim.deep_equal(t:outline(tree), { "0", "1", "  2", "3", "4" }), vim.inspect(t:outline(tree)))
assert(t:find(ID, { text = "notes.txt  4 changes · 1 branch" }))

step("current state marked, saves marked, line counts")
assert(t:current(tree) == "4", tostring(t:current(tree)))
assert(item(4).icon == "circle-dot")
assert(plain(item(4).badge) == "#4" and item(4).badge[1].mono, vim.inspect(item(4).badge))
assert(t:find(ID, { t = "split" }), "the tree and the diff share a split")
assert(vim.deep_equal(item(4).actions, {}))
assert(vim.deep_equal(item(3).actions, { "restore" }))
assert(item(3).badge[1].icon == "save", vim.inspect(item(3).badge))
assert(item(2).icon == "git-fork")
assert(plain(item(4).text) == "+0 \u{2212}1", vim.inspect(item(4).text))
assert(plain(item(3).text) == "+1 \u{2212}0", vim.inspect(item(3).text))
assert(plain(item(1).text) == "+1 \u{2212}1")
assert(item(3).desc == "just now · added", item(3).desc)
assert(item(4).desc == "just now · onex", item(4).desc)
assert(plain(item(0).text) == "Original")

step("the user's buffer is untouched by reading old states")
local function snapshot()
  return {
    lines = api.nvim_buf_get_lines(buf, 0, -1, false),
    tick = api.nvim_buf_get_changedtick(buf),
    modified = vim.bo[buf].modified,
    ut = vim.fn.undotree(buf),
    cursor = api.nvim_win_get_cursor(0),
    view = vim.fn.winsaveview(),
    marks = { vim.fn.getpos("'["), vim.fn.getpos("']"), vim.fn.getpos("'.") },
    changelist = vim.fn.getchangelist(buf),
  }
end
local on_lines = 0
api.nvim_buf_attach(buf, false, {
  on_lines = function()
    on_lines = on_lines + 1
  end,
})
vim.bo[buf].modified = false -- pretend it was just written, to watch the flag
local before = snapshot()
for _, seq in ipairs({ 0, 1, 2, 3 }) do
  t:select(tree, tostring(seq))
end
t:choose(ID, { t = "select" }, "change")
t:select(tree, "2")
t:choose(ID, { t = "select" }, "current")
local after = snapshot()
assert(vim.deep_equal(before, after), vim.inspect({ before, after }))
assert(on_lines == 0, "the buffer's on_lines fired " .. on_lines .. " times")
vim.bo[buf].modified = true

step("preview: the diff to now, then the state's own change")
t:select(tree, "2")
local d = diff_text()
assert(d[1] == "--- notes.txt  now", vim.inspect(d))
assert(d[2]:match("^%+%+%+ notes.txt  #2 "), vim.inspect(d))
assert(vim.tbl_contains(d, "+twoy") and vim.tbl_contains(d, "-two"), vim.inspect(d))
assert(vim.tbl_contains(d, "+onex") and vim.tbl_contains(d, "-added"), vim.inspect(d))
assert(vim.bo[vim.fn.bufnr("undo-history://diff")].filetype == "diff")
t:choose(ID, { t = "select" }, "change")
d = diff_text()
assert(vim.deep_equal(d, { "--- notes.txt  #1", "+++ notes.txt  #2", "@@ -1,3 +1,3 @@", " onex", "-two", "+twoy", " three" }), vim.inspect(d))
t:select(tree, "0")
assert(diff_text()[1] == "The original text: no change made it.")
t:choose(ID, { t = "select" }, "current")
t:select(tree, "4")
assert(diff_text()[1] == "Same text as now.")

step("preview off and on")
t:click(ID, { tooltip = "Show the diff of the selected state" })
assert(not t:find(ID, { t = "buffer" }))
assert(t:key(ID, "p"))
assert(t:find(ID, { t = "buffer" }))

step("a click on a row only selects it")
t:open(tree, "2", "click")
assert(vim.fn.undotree(buf).seq_cur == 4)
t:open(tree, "2", "mouse") -- the old name of a click
assert(vim.fn.undotree(buf).seq_cur == 4)

step("Enter goes back to a state on another branch")
t:open(tree, "2")
assert(vim.fn.undotree(buf).seq_cur == 2)
assert(vim.deep_equal(api.nvim_buf_get_lines(buf, 0, -1, false), { "onex", "twoy", "three" }))
settle()
assert(item(2).icon == "circle-dot" and t:current(tree) == "2")
-- Neovim's undotree() puts the branch you're on in the main line, so the
-- states after the branch point (3, 4) are the branch now, under 1.
assert(vim.deep_equal(t:outline(tree), { "0", "1", "  3", "  4", "2" }), vim.inspect(t:outline(tree)))
assert(diff_text()[1] == "Same text as now.")
assert(item(3).desc:match("next redo") == nil)

step("the row action goes back too, to the original")
t:action(tree, "0", "restore")
assert(vim.fn.undotree(buf).seq_cur == 0)
assert(vim.deep_equal(api.nvim_buf_get_lines(buf, 0, -1, false), { "one", "two", "three" }))
settle()
assert(t:current(tree) == "0")

step("a double-click goes back")
t:open(tree, "4", "double_click")
assert(vim.fn.undotree(buf).seq_cur == 4)
settle()
t:action(tree, "0", "restore")
assert(vim.fn.undotree(buf).seq_cur == 0)
settle()

step("menu")
local labels = vim.tbl_map(function(e)
  return e.label
end, t:menu(tree, "3"))
assert(vim.deep_equal(labels, { "Go back to this state", "Show its change", "Compare with now" }), vim.inspect(labels))
t:menu_click(tree, "3", "Go back to this state")
assert(vim.fn.undotree(buf).seq_cur == 3)

step("new edits show after the debounce")
keys("Gonew line<Esc>")
settle()
assert(last() == "5", vim.inspect(t:outline(tree)))
assert(t:current(tree) == "5")
assert(plain(item(5).text) == "+1 \u{2212}0")

step("special buffers are ignored: the panel keeps the file")
vim.cmd("help help")
settle()
assert(state.buf == buf)
assert(t:find(ID, { text = "notes.txt  5 changes · 2 branches" }))
vim.cmd("close")

step("switching buffers follows them")
vim.cmd("enew")
local other = api.nvim_get_current_buf()
settle()
assert(state.buf == other)
assert(#t:rows(tree) == 0)
assert(t:find(ID, { text = "[No Name]  0 changes" }))
keys("ihello<Esc>")
settle()
assert(vim.deep_equal(t:outline(tree), { "0", "1" }), vim.inspect(t:outline(tree)))
vim.cmd("bwipeout!")
settle()
vim.cmd.buffer(buf)
settle()
assert(state.buf == buf)
assert(last() == "5")

step("while hidden it doesn't read anything; showing it catches up")
t:show(ID, false)
keys("Golater<Esc>")
settle()
assert(last() == "5")
t:show(ID, true)
settle()
assert(last() == "6", vim.inspect(t:outline(tree)))

step("several branches from one state, and a branch off a branch")
vim.cmd("enew")
local fan = api.nvim_get_current_buf()
keys("iA<Esc>") -- 1
keys("u")
keys("iB<Esc>") -- 2
keys("u")
keys("iC<Esc>") -- 3
keys("oD<Esc>") -- 4, after 3
vim.cmd("undo 2")
keys("oE<Esc>") -- 5, after 2
settle()
assert(vim.deep_equal(t:outline(tree), { "0", "  1", "  3", "  4", "2", "5" }), vim.inspect(t:outline(tree)))
-- A fork marks where each branch starts.
assert(item(1).icon == "git-fork" and item(3).icon == "git-fork" and item(4).icon == "circle")
assert(t:find(ID, { text = "[No Name]  5 changes · 2 branches" }))
-- Folding a branch away sticks across refreshes.
t:expand(tree, "0", false)
panel.refresh()
assert(vim.deep_equal(t:outline(tree), { "0", "2", "5" }), vim.inspect(t:outline(tree)))
t:expand(tree, "0", true)
t:select(tree, "4")
assert(vim.tbl_contains(diff_text(), "+D") and vim.tbl_contains(diff_text(), "-E"), vim.inspect(diff_text()))
t:open(tree, "4")
assert(vim.deep_equal(api.nvim_buf_get_lines(fan, 0, -1, false), { "C", "D" }))
vim.cmd("bwipeout! " .. fan)
settle()

step("a longer history: many states and a big file stay fast")
local big = {}
for i = 1, 5000 do
  big[i] = "line " .. i
end
vim.cmd("enew")
local bigbuf = api.nvim_get_current_buf()
api.nvim_buf_set_lines(bigbuf, 0, -1, false, big)
for i = 1, 200 do
  keys(("%dGAz<Esc>"):format(i * 20))
end
local started = vim.uv.hrtime()
settle()
t:wait(function()
  local it = item(vim.fn.undotree(bigbuf).seq_last)
  return it and plain(it.text):match("^%+")
end, 10000)
local oldest = vim.fn.undotree(bigbuf).entries[2].seq
t:wait(function()
  return plain(item(oldest).text):match("^%+") ~= nil
end, 20000)
io.stdout:write(("    %d states counted in %.0f ms\n"):format(#vim.fn.undotree(bigbuf).entries, (vim.uv.hrtime() - started) / 1e6))
t:select(tree, tostring(oldest))
assert(#diff_text() > 3)

step("buffer wiped: the panel moves to the buffer left")
vim.cmd("bwipeout! " .. bigbuf)
vim.cmd("bwipeout! " .. buf)
settle()
assert(state.buf == api.nvim_get_current_buf(), tostring(state.buf))
assert(#t:rows(tree) == 0)

step("only special buffers left: says what to do")
vim.cmd("setlocal buftype=nofile")
panel.refresh()
assert(t:find(ID, { text = "Open a file to see its undo history" }))

vim.fn.delete(dir, "rf")
print("ok")
