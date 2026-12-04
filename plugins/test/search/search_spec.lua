-- The search panel against a temporary folder of files, without the GUI.
-- Needs ripgrep. Run from the repository's root:
--   nvim --headless --clean -l plugins/test/search/search_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local testing = require("neovim_gpui.testing")
local t = testing.start()
local plain = testing.plain
local api = vim.api
local ID = "search"

assert(vim.fn.executable("rg") == 1, "these tests need ripgrep (rg)")

local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
end

local function eq(a, b, what)
  check(vim.deep_equal(a, b), (what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a))
end

-- The project.
local dir = vim.fn.resolve(vim.fn.tempname())
vim.fn.mkdir(dir .. "/sub", "p")
local function write(name, lines)
  vim.fn.writefile(lines, dir .. "/" .. name, "b")
end
local function read(name)
  return vim.fn.readfile(dir .. "/" .. name, "b")
end
write("a.lua", { "local foo = 1", "print(foo)", "foobar = foo + 1", "" })
write("b.txt", { "Foo FOO foo", "" })
write("sub/c.md", { "foo.bar (foo)", "[special] a+b*c $x", "" })
write("bin.dat", { "foo\nbinary\n" }) -- a NUL in the middle (writefile turns \n into NUL)
write("uni.txt", { "naïve café — foo ünïcode 日本語 caFé", "" })
write("long.txt", { string.rep("x", 5000) .. "needle" .. string.rep("y", 5000), "" })
local many = {}
for i = 1, 3000 do
  many[i] = "hay " .. i
end
many[#many + 1] = ""
write("many.txt", many)
vim.fn.mkdir(dir .. "/pages", "p")
for f = 1, 30 do
  local lines = {}
  for i = 1, 40 do
    lines[i] = "pin " .. i
  end
  lines[#lines + 1] = ""
  write(("pages/p%02d.txt"):format(f), lines)
end
write("crlf.txt", { "one foo\r", "two foo\r", "" })
vim.cmd.cd(dir)

local panel = require("gpui.search")
panel.setup({ debounce = 10, max_results = 2500, page = 500, typing_pause = 0 })
local state, tree = panel._state()
t:show(ID)

local function field_key(placeholder)
  local el = t:find(ID, function(e)
    return e.t == "input" and plain(e.placeholder or {}):find(placeholder, 1, true) == 1
  end)
  check(el, "no field " .. placeholder, t:tree(ID))
  return el.key
end

local function settle()
  t:wait(function()
    return state.run == nil or (state.run.status ~= "running" and not state.run.flush_pending)
  end)
  -- Regex replacements on their way.
  t:wait(function()
    if not state.reps then
      return true
    end
    for _, v in pairs(state.reps.files) do
      if v == "pending" then
        return false
      end
    end
    return true
  end)
  vim.wait(20)
  t:flush()
end

local function typ(placeholder, text, submit)
  t:type(ID, field_key(placeholder), text, submit)
  if not submit then
    vim.wait(30)
  end
  settle()
end

local function summary()
  local el = t:find(ID, function(e)
    return e.t == "text" and e.size == "small" and plain(e.text or {}):match("result")
  end)
  return el and plain(el.text)
end

-- Files in the tree, as "path count".
local function files()
  local out = {}
  for _, r in ipairs(t:rows(tree)) do
    if r.item.kind == "file" then
      out[#out + 1] = r.item.file.path .. " " .. plain(r.item.badge)
    end
  end
  table.sort(out)
  return out
end

local function row(path, lnum)
  return tree:get("m\31" .. path .. "\31" .. lnum)
end

-- A row's text, with the matched parts in [brackets] (and replacements as
-- [-old-]{+new+}).
local function marked(item)
  local out = {}
  for _, c in ipairs(item.text) do
    if c[2] == "gui.match" then
      out[#out + 1] = "[" .. c[1] .. "]"
    elseif c[2] == "gui.removed" then
      check(c.strike, "removed text is struck through")
      out[#out + 1] = "[-" .. c[1] .. "-]"
    elseif c[2] == "gui.added" then
      out[#out + 1] = "{+" .. c[1] .. "+}"
    else
      out[#out + 1] = c[1]
    end
  end
  return table.concat(out)
end

local function action_ids(key)
  return vim.tbl_map(function(a)
    return a.id
  end, t:actions(tree, key))
end

local function press(tooltip)
  t:click(ID, { tooltip = tooltip })
  settle()
end

----------------------------------------------------------------------------
-- Empty
----------------------------------------------------------------------------
check(t:find(ID, function(e)
  return e.t == "text" and plain(e.text or {}):match("^Type to search")
end), "empty state", t:tree(ID))
check(t:find(ID, { t = "icon", glyph = "search" }), "empty state icon")
check(not t:find(ID, { t = "tree" }), "no tree while empty")
for _, tip in ipairs({ "Match case", "Match whole word", "Use regular expression" }) do
  local b = t:find(ID, { t = "button", tooltip = tip })
  check(b and not b.pressed, "toggle " .. tip)
end
eq(t:find(ID, { t = "button", tooltip = "Match case" }).icon, "case-sensitive")
eq(t:find(ID, { t = "button", tooltip = "Match whole word" }).icon, "whole-word")
eq(t:find(ID, { t = "button", tooltip = "Use regular expression" }).icon, "regex")
check(t:find(ID, { t = "input", placeholder = "Search" }).mono, "the query is mono")
check(t:find(ID, { t = "input", placeholder = "Search" }).autofocus, "the query takes the keyboard")

----------------------------------------------------------------------------
-- Literal, case-insensitive by default; binary files skipped
----------------------------------------------------------------------------
typ("Search", "foo")
eq(files(), { "a.lua 4", "b.txt 3", "crlf.txt 2", "sub/c.md 2", "uni.txt 1" }, "files with foo")
eq(summary(), "12 results in 5 files")
eq(marked(row("a.lua", 3)), "[foo]bar = [foo] + 1", "two matches on a line")
eq(row("a.lua", 3).badge[1][1], "3", "the line number is a badge")
check(row("a.lua", 3).mono, "lines are mono")
eq(marked(row("b.txt", 1)), "[Foo] [FOO] [foo]")
eq(marked(row("crlf.txt", 1)), "one [foo]", "CRLF lines lose their CR")
check(not tree:get("f\31bin.dat"), "binary file skipped")
eq(tree:get("f\31sub/c.md").desc, "sub", "the folder is the desc")
eq(tree:get("f\31sub/c.md").text, "c.md")

-- Opening a result: the editor goes there.
t:open(tree, "m\31a.lua\0313", "mouse")
eq(vim.fn.expand("%:t"), "a.lua", "opened the file")
eq(api.nvim_win_get_cursor(0), { 3, 0 }, "at the match")
eq(t:current(tree), "m\31a.lua\0313", "marked current")
t:open(tree, "m\31b.txt\0311", "key")

-- One jump per browse, from where the editor was before it (#278): Ctrl+O
-- comes back there, not to each result passed, in this file or others.
local had = t.focused
t:focus(nil)
vim.cmd.edit("a.lua")
local a_buf = api.nvim_get_current_buf()
api.nvim_win_set_cursor(0, { 2, 0 })
vim.cmd("clearjumps")
t:focus(ID)
t:select(tree, "m\31a.lua\0311")
t:select(tree, "m\31a.lua\0313")
t:select(tree, "m\31b.txt\0311") -- loaded: switches buffer
t:select(tree, "m\31sub/c.md\0311") -- not loaded: :edit
t:open(tree, "m\31a.lua\0313", "key")
t:flush()
eq(t.focused, nil, "Enter gave the editor the keyboard")
eq(api.nvim_win_get_cursor(0), { 3, 0 })
eq(vim.tbl_map(function(j)
  return { j.bufnr, j.lnum }
end, vim.fn.getjumplist()[1]), { { a_buf, 2 } }, "one jump, at the pre-browse spot")
vim.cmd([[execute "normal! \<C-o>"]])
eq({ api.nvim_get_current_buf(), api.nvim_win_get_cursor(0)[1] }, { a_buf, 2 }, "Ctrl+O comes back")
t:focus(had)

----------------------------------------------------------------------------
-- Match case, whole word, regex
----------------------------------------------------------------------------
check(t:key(ID, "<M-c>"), "Alt+c toggles match case")
settle()
check(t:find(ID, { t = "button", tooltip = "Match case" }).pressed, "match case pressed")
eq(files(), { "a.lua 4", "b.txt 1", "crlf.txt 2", "sub/c.md 2", "uni.txt 1" }, "case-sensitive")
check(t:key(ID, "<M-w>"), "Alt+w toggles whole word")
settle()
eq(files(), { "a.lua 3", "b.txt 1", "crlf.txt 2", "sub/c.md 2", "uni.txt 1" }, "whole word drops foobar")
eq(marked(row("a.lua", 3)), "foobar = [foo] + 1")
press("Match whole word")
press("Match case")

check(t:key(ID, "<M-r>"), "Alt+r toggles regular expressions")
settle()
check(t:find(ID, { t = "input", placeholder = "Replace ($1 for a group)" }), "regex hint in the replace field")
typ("Search", "fo+b")
eq(files(), { "a.lua 1" }, "regex")
eq(marked(row("a.lua", 3)), "[foob]ar = foo + 1")
typ("Search", "(foo")
check(t:find(ID, { t = "text", text = "The search failed" }), "error state", t:tree(ID))
check(t:find(ID, function(e)
  return e.t == "text" and e.mono and plain(e.text):match("unclosed group")
end), "rg's message shows", t:tree(ID))
check(not t:find(ID, { t = "tree" }), "no tree on error")
press("Use regular expression")
eq(files(), { "a.lua 1", "sub/c.md 1" }, "(foo as text")
eq(marked(row("sub/c.md", 1)), "foo.bar [(foo])")

----------------------------------------------------------------------------
-- Special characters, unicode, long lines
----------------------------------------------------------------------------
typ("Search", "a+b*c $x")
eq(files(), { "sub/c.md 1" }, "special characters as text")
eq(marked(row("sub/c.md", 2)), "[special] [a+b*c $x]")
typ("Search", "[special]")
eq(marked(row("sub/c.md", 2)), "[[special]] a+b*c $x")
typ("Search", "café")
eq(files(), { "uni.txt 2" }, "unicode, case folded")
eq(marked(row("uni.txt", 1)), "naïve [café] — foo ünïcode 日本語 [caFé]")
typ("Search", "日本")
eq(marked(row("uni.txt", 1)), "…é — foo ünïcode [日本]語 caFé", "cut by characters, not bytes")
typ("Search", "needle")
local long = marked(row("long.txt", 1))
check(#long < 400, "a long line is cut", #long)
check(long:find("[needle]", 1, true), "the match shows", long)
check(long:sub(1, 3) == "\u{2026}" and long:sub(-3) == "\u{2026}", "with ellipses at both ends", long)
check(vim.startswith(long, "\u{2026}" .. string.rep("x", 16) .. "[needle]"), "16 characters before the match", long)

----------------------------------------------------------------------------
-- Globs
----------------------------------------------------------------------------
typ("Search", "foo")
typ("Files to include", "*.md")
eq(files(), { "sub/c.md 2" }, "include *.md")
typ("Files to include", "sub")
eq(files(), { "sub/c.md 2" }, "include a folder by name")
typ("Files to include", "a.lua, b.txt")
eq(files(), { "a.lua 4", "b.txt 3" }, "include two")
typ("Files to include", "*.{lua,md}")
eq(files(), { "a.lua 4", "sub/c.md 2" }, "braces")
typ("Files to include", "")
typ("Files to exclude", "sub, *.txt")
eq(files(), { "a.lua 4" }, "exclude")
typ("Files to include", "nothing-here")
check(t:find(ID, { t = "text", text = "No results for foo" }), "no results", t:tree(ID))
check(t:find(ID, { t = "text", text = "Check the files to include and exclude" }), "no results hint")
typ("Files to include", "")
typ("Files to exclude", "")

----------------------------------------------------------------------------
-- Many results: capped, and shown a page at a time
----------------------------------------------------------------------------
typ("Search", "hay")
eq(state.run.matches, 2500, "stopped at max_results")
eq(summary(), "More than 2,500 results: first 2,500 shown")
eq(#t:rows(tree), 2501, "one file, so all its rows")
typ("Search", "pin")
eq(summary(), "1,200 results in 30 files: first 520 shown", "a page at a time, by file")
eq(#vim.tbl_filter(function(r)
  return r.depth == 0
end, t:rows(tree)), 13)
local tr = t:find(ID, { t = "tree" })
t.gui._event(tr.on_near_end["$fn"], vim.NIL)
t:flush()
eq(summary(), "1,200 results in 30 files: first 1,000 shown", "more on scroll")
tr = t:find(ID, { t = "tree" })
t.gui._event(tr.on_near_end["$fn"], vim.NIL)
t:flush()
eq(summary(), "1,200 results in 30 files", "all")
eq(#t:rows(tree), 1230)
typ("Search", "zzz-not-anywhere")
check(t:find(ID, { t = "text", text = "No results for zzz-not-anywhere" }), "no results")
check(t:find(ID, { t = "text", text = "Files ignored by git and hidden files aren't searched" }), "hint")

----------------------------------------------------------------------------
-- Dismiss
----------------------------------------------------------------------------
typ("Search", "foo")
t:action(tree, "m\31a.lua\0313", "dismiss")
t:flush()
check(not row("a.lua", 3), "dismissed the line")
eq(tree:get("f\31a.lua").badge[1][1], "2", "the file's count")
eq(summary(), "10 results in 5 files")
t:action(tree, "f\31b.txt", "dismiss")
check(not tree:get("f\31b.txt"), "dismissed the file")
eq(summary(), "7 results in 4 files")
press("Search again")
check(not tree:get("f\31b.txt"), "dismissed stays dismissed when searching again")
typ("Search", "foo ")
typ("Search", "foo")
check(tree:get("f\31b.txt"), "a new query brings it back")

----------------------------------------------------------------------------
-- Replace: preview, one line, a file, all
----------------------------------------------------------------------------
vim.cmd("silent! %bwipeout!")
eq(action_ids("m\31a.lua\0311"), { "dismiss" }, "no replace action without a replacement")
check(t:find(ID, { t = "button", tooltip = "Replace all" }).disabled, "replace all disabled")
typ("Replace", "qux")
eq(marked(row("a.lua", 3)), "[-foo-]{+qux+}bar = [-foo-]{+qux+} + 1", "preview")
eq(action_ids("m\31a.lua\0311"), { "replace", "dismiss" })
check(not t:find(ID, { t = "button", tooltip = "Replace all" }).disabled, "replace all enabled")

-- One line.
t:action(tree, "m\31a.lua\0313", "replace")
settle()
eq(read("a.lua"), { "local foo = 1", "print(foo)", "quxbar = qux + 1", "" }, "replaced one line on disk")
eq(files(), { "a.lua 2", "b.txt 3", "crlf.txt 2", "sub/c.md 2", "uni.txt 1" }, "searched again")
eq(vim.fn.bufexists(dir .. "/a.lua"), 0, "a file that wasn't open is let go")
eq(t:selected(tree), "m\31b.txt\0311", "the next result is selected")

-- A file, keeping CRLF.
t:action(tree, "f\31crlf.txt", "replace")
settle()
eq(read("crlf.txt"), { "one qux\r", "two qux\r", "" }, "CRLF kept")
eq(t:selected(tree), "m\31sub/c.md\0311", "the next file's first result is selected")

----------------------------------------------------------------------------
-- Replace in open buffers: unsaved ones stay unsaved, and u undoes
----------------------------------------------------------------------------
vim.cmd.edit(dir .. "/b.txt")
local b_buf = api.nvim_get_current_buf()
vim.cmd.edit(dir .. "/sub/c.md")
local c_buf = api.nvim_get_current_buf()
api.nvim_buf_set_lines(c_buf, 1, 2, false, { "an unsaved change" })
check(vim.bo[c_buf].modified, "c.md modified")
press("Search again")
check(t:key(ID, "R"), "R is replace all")
settle()
check(#t.pickers > 0, "replace all asks first")
check(t.pickers[#t.pickers].prompt:match("^Replace 8 results in 4 files with “qux”%?"), "the question", t.pickers[#t.pickers].prompt)
t:answer(1)
settle()
eq(read("b.txt"), { "qux qux qux", "" }, "open, unmodified buffer: written")
check(not vim.bo[b_buf].modified, "and saved")
eq(api.nvim_buf_get_lines(c_buf, 0, -1, false), { "qux.bar (qux)", "an unsaved change" }, "modified buffer changed")
check(vim.bo[c_buf].modified, "still modified")
eq(read("sub/c.md"), { "foo.bar (foo)", "[special] a+b*c $x", "" }, "but not written")
eq(read("a.lua"), { "local qux = 1", "print(qux)", "quxbar = qux + 1", "" }, "closed file written")
check(#t:notices() > 0 and t:notices()[#t:notices()].text:match("unsaved"), "a notice about the unsaved file", t:notices())
eq(vim.fn.bufexists(dir .. "/a.lua"), 0, "a file that wasn't open is let go")
-- Undo: one step per buffer.
api.nvim_buf_call(b_buf, function()
  vim.cmd("silent undo")
end)
eq(api.nvim_buf_get_lines(b_buf, 0, -1, false), { "Foo FOO foo" }, "u undoes the whole replace in b.txt")
api.nvim_buf_call(c_buf, function()
  vim.cmd("silent undo")
end)
eq(api.nvim_buf_get_lines(c_buf, 0, -1, false), { "foo.bar (foo)", "an unsaved change" }, "u undoes it in c.md")
local before_save = state.run
t:notice_click("Save it")
vim.cmd("silent! %bwipeout!")
-- Saving searches again 300 ms later (refresh_on_write): let that search
-- run now, or it lands in the middle of the next check.
t:wait(function()
  return state.run ~= before_save
end)
settle()

----------------------------------------------------------------------------
-- A line that changed since the search is skipped
----------------------------------------------------------------------------
write("d.txt", { "stale foo", "" })
typ("Search", "stale foo")
typ("Replace", "fresh")
write("d.txt", { "changed stale foo", "" })
t:action(tree, "m\31d.txt\0311", "replace")
settle()
eq(read("d.txt"), { "changed stale foo", "" }, "a changed line isn't touched")

----------------------------------------------------------------------------
-- An open file that changed on disk isn't written over, even when its
-- time didn't change (a write in the same tick, a file system with coarse
-- times, cp -p): writing the buffer would put back what was there before
----------------------------------------------------------------------------
local function the_stale_bar()
  return t:find(ID, function(e)
    return e.t == "text" and plain(e.text or {}):match(" changed on disk since ")
  end)
end
local stamp = vim.fn.tempname()
write("o.txt", { "keep foo", "other line", "" })
vim.fn.writefile({}, stamp)
vim.fn.system({ "touch", "-r", dir .. "/o.txt", stamp })
vim.cmd.edit(dir .. "/o.txt")
local o_buf = api.nvim_get_current_buf()
vim.cmd.enew()
typ("Search", "keep foo")
typ("Replace", "fresh")
-- Another program changes the line, and the file keeps its time.
write("o.txt", { "changed keep foo", "other line", "" })
vim.fn.system({ "touch", "-r", stamp, dir .. "/o.txt" })
eq(vim.uv.fs_stat(dir .. "/o.txt").mtime, vim.uv.fs_stat(stamp).mtime, "the same time")
t:action(tree, "m\31o.txt\0311", "replace")
settle()
eq(read("o.txt"), { "changed keep foo", "other line", "" }, "the change on disk survives")
eq(api.nvim_buf_get_lines(o_buf, 0, -1, false), { "keep foo", "other line" }, "the buffer is left as it was")
check(not vim.bo[o_buf].modified, "and unmodified")
local bar = the_stale_bar()
check(bar, "the panel says which file was skipped", t:tree(ID))
check(plain(bar.text):match("^o%.txt changed on disk since it was opened, so it was skipped"), "and why", plain(bar.text))
-- A change on another line counts too: the whole buffer would be written.
write("o.txt", { "keep foo", "EXTERNAL EDIT", "" })
vim.fn.system({ "touch", "-r", stamp, dir .. "/o.txt" })
press("Search again")
t:action(tree, "m\31o.txt\0311", "replace")
settle()
eq(read("o.txt"), { "keep foo", "EXTERNAL EDIT", "" }, "a change on another line survives")
-- Reload it, and the replace goes through.
t:click(ID, { label = "Reload and search again" })
settle()
check(not the_stale_bar(), "reloading closes the bar")
eq(api.nvim_buf_get_lines(o_buf, 0, -1, false), { "keep foo", "EXTERNAL EDIT" }, "the buffer has the change")
t:action(tree, "m\31o.txt\0311", "replace")
settle()
eq(read("o.txt"), { "fresh", "EXTERNAL EDIT", "" }, "replaced after reloading")
check(not the_stale_bar(), "no bar when nothing was skipped")
-- An open file that matches its disk copy is replaced and saved, CRLF too.
write("n.txt", { "keep foo\r", "two\r", "" })
vim.cmd.edit(dir .. "/n.txt")
local n_buf = api.nvim_get_current_buf()
eq(vim.bo[n_buf].fileformat, "dos")
vim.cmd.enew()
press("Search again")
t:action(tree, "m\31n.txt\0311", "replace")
settle()
eq(read("n.txt"), { "fresh\r", "two\r", "" }, "an open CRLF file is replaced")
-- The bar goes when it's closed, and with a new search.
write("o.txt", { "keep foo", "", "" })
vim.fn.system({ "touch", "-r", stamp, dir .. "/o.txt" })
press("Search again")
t:action(tree, "m\31o.txt\0311", "replace")
settle()
check(the_stale_bar(), "skipped again")
t:click(ID, { tooltip = "Close" })
check(not the_stale_bar(), "closed")
t:action(tree, "m\31o.txt\0311", "replace")
settle()
check(the_stale_bar(), "skipped again")
typ("Search", "other")
check(not the_stale_bar(), "a new search clears it")
vim.cmd("silent! %bwipeout!")
os.remove(stamp)
os.remove(dir .. "/o.txt")
os.remove(dir .. "/n.txt")

----------------------------------------------------------------------------
-- Regex replacements with captures, following rg's syntax
----------------------------------------------------------------------------
write("e.txt", { "x = 1", "yy = 22", "zzz = 333 // $1", "" })
press("Use regular expression")
typ("Search", "(\\w+) = (\\d+)")
typ("Replace", "$2 = ${1}_v $$")
eq(files(), { "a.lua 1", "e.txt 3" }, "regex search")
eq(marked(row("e.txt", 2)), "[-yy = 22-]{+22 = yy_v $+}", "preview with groups")
eq(marked(row("e.txt", 3)), "[-zzz = 333-]{+333 = zzz_v $+} // $1")
t:action(tree, "f\31e.txt", "replace")
settle()
eq(read("e.txt"), { "1 = x_v $", "22 = yy_v $", "333 = zzz_v $ // $1", "" }, "regex replace")
-- Named groups and $0.
write("e.txt", { "key: value", "" })
typ("Search", "(?P<k>\\w+): (?P<v>\\w+)")
typ("Replace", "$v=$k ($0)")
eq(marked(row("e.txt", 1)), "[-key: value-]{+value=key (key: value)+}")
t:action(tree, "m\31e.txt\0311", "replace")
settle()
eq(read("e.txt"), { "value=key (key: value)", "" }, "named groups")
press("Use regular expression")
-- Literal mode: $ is just a dollar.
write("e.txt", { "price", "" })
typ("Search", "price")
typ("Replace", "$1 $0")
eq(marked(row("e.txt", 1)), "[-price-]{+$1 $0+}", "literal replacement")
t:action(tree, "f\31e.txt", "replace")
settle()
eq(read("e.txt"), { "$1 $0", "" })

----------------------------------------------------------------------------
-- Enter moves to the results; :Search and open{}
----------------------------------------------------------------------------
typ("Replace", "")
typ("Search", "foo", true)
eq(t.focus_to, "list", "Enter moves the keyboard to the results")
check(t:find(ID, { t = "input", placeholder = "Search" }).autofocus, "the query stays the main field, for /")
check(t:selected(tree), "and selects the first result")

vim.cmd("Search print(")
settle()
eq(t:find(ID, { t = "input", placeholder = "Search" }).value, "print(", ":Search text fills in the query")
eq(t.focus_to, "insert", ":Search starts in Insert mode in the query")
eq(files(), { "a.lua 1" })
vim.cmd.edit(dir .. "/uni.txt")
api.nvim_win_set_cursor(0, { 1, 8 })
panel.open_cursor()
settle()
eq(state.query, "café", "the word under the cursor")
vim.cmd("normal! 0v4l")
panel.open_cursor()
settle()
eq(state.query, "naïve", "the selection")
panel.open({ query = "a+b", regex = false })
settle()
eq(state.query, "a+b")
press("Use regular expression")
panel.open({ query = "a+b" })
eq(state.query, "a\\+b", "escaped for a regex search")
press("Use regular expression")
press("Clear search")
check(t:find(ID, function(e)
  return e.t == "text" and plain(e.text or {}):match("^Type to search")
end), "cleared")

----------------------------------------------------------------------------
-- Saving a file searches again; a buffer that can't be changed is reported
----------------------------------------------------------------------------
write("w.txt", { "wanted", "wanted", "" })
typ("Search", "wanted")
eq(files(), { "w.txt 2" })
vim.cmd.edit(dir .. "/w.txt")
api.nvim_buf_set_lines(0, 0, 1, false, { "done" })
vim.cmd("silent write")
t:wait(function()
  return files()[1] == "w.txt 1"
end)
typ("Replace", "x")
vim.bo.modifiable = false
t:action(tree, "f\31w.txt", "replace")
settle()
eq(read("w.txt"), { "done", "wanted", "" }, "a buffer that isn't modifiable is left alone")
vim.bo.modifiable = true
typ("Replace", "")
vim.cmd("silent! %bwipeout!")

----------------------------------------------------------------------------
-- ripgrep missing
----------------------------------------------------------------------------
panel._config().rg = "rg-that-is-not-installed"
typ("Search", "foo")
check(t:find(ID, { t = "text", text = "ripgrep isn't installed, so there's nothing to search with" }), "rg missing", t:tree(ID))
check(t:find(ID, { t = "icon", glyph = "circle-x" }), "error icon")
panel._config().rg = "rg"
press("Search again")
check(summary(), "back")

----------------------------------------------------------------------------
-- History: Enter remembers what the fields held, for Up and Down
----------------------------------------------------------------------------
typ("Search", "first", true)
typ("Search", "second", true)
typ("Search", "first", true)
local q = t:find(ID, function(el)
  return el.t == "input" and plain(el.placeholder or "") == "Search"
end)
local h = q.history or {}
check(h[#h] == "first" and h[#h - 1] == "second" and not vim.tbl_contains(vim.list_slice(h, 1, #h - 1), "first"),
  "the query's history, newest last, no repeats", h)

vim.fn.delete(dir, "rf")
print("search_spec: all passed")
