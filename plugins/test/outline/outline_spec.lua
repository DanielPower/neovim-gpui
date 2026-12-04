-- The Outline panel without the GUI, with an in-process fake language
-- server and Neovim's bundled Treesitter parsers. Run from the
-- repository's root:
--   nvim --headless --clean -l plugins/test/outline/outline_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local fake = dofile(root .. "/plugins/test/outline/fake_server.lua")
local api = vim.api
local ID = "outline"
vim.o.swapfile = false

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
local function settle(ms)
  vim.wait(ms or 60, function()
    return false
  end)
  t:flush()
end
local function has_text(text)
  return t:find(ID, { t = "text", text = text }) ~= nil
end
local function texts()
  local out = {}
  for _, el in ipairs(t:find_all(ID, { t = "text" })) do
    out[#out + 1] = plain(el.text)
  end
  return out
end

local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
-- Buffer names resolve links (macOS: /var is /private/var): match them.
dir = vim.uv.fs_realpath(dir)
local function write(name, lines)
  vim.fn.writefile(lines, dir .. "/" .. name)
  return dir .. "/" .. name
end

local lua_file = write("mod.lua", {
  "local M = {}", -- 1
  "", -- 2
  "local function helper(a, b)", -- 3
  "  local function inner() end", -- 4
  "  return a + b", -- 5
  "end", -- 6
  "", -- 7
  "function M.setup(opts)", -- 8
  "  vim.api.nvim_create_autocmd('X', { callback = function() end })", -- 9
  "end", -- 10
  "", -- 11
  "function M:render() end", -- 12
  "return M", -- 13
})
local txt_file = write("notes.txt", { "just some text" })
local c_file = write("prog.c", {
  "struct point { int x; int y; };",
  "static int add(int a, int b) { return a + b; }",
  "int main(void) { return add(1, 2); }",
})

local outline = require("gpui.outline")
outline.setup({ debounce = 30, cursor_debounce = 10, filter_debounce = 0, locals = true })
local state, tree = outline._state()

----------------------------------------------------------------------------
-- Before any file: an empty [No Name] buffer has nothing to outline.
----------------------------------------------------------------------------
t:show(ID)
settle()
check(has_text("Open a file to see its symbols"), "empty state without a file", texts())
check(state.buf == nil, "the [No Name] buffer isn't tracked")
check(t:find(ID, { t = "input", key = "filter" }), "a filter field")
local collapse = t:find(ID, { t = "button", tooltip = "Expand all" })
check(collapse and collapse.disabled, "collapse/expand all is disabled without symbols")

----------------------------------------------------------------------------
-- A file with no language server and no parser.
----------------------------------------------------------------------------
vim.cmd.edit(txt_file)
settle()
eq(vim.bo.filetype, "text", "filetype")
check(
  has_text("No language server or Treesitter parser for text. Set one up to see its symbols"),
  "no provider empty state",
  texts()
)

----------------------------------------------------------------------------
-- Treesitter fallback: Lua, no server.
----------------------------------------------------------------------------
vim.cmd.edit(lua_file)
settle()
eq(state.source, "treesitter", "source")
eq(t:outline(tree), {
  "helper:Function",
  "  helper:Function/inner:Function",
  "M.setup:Function",
  "M:render:Method",
}, "Treesitter outline (the callback passed as an argument is left out)")
local helper = tree:get("helper:Function")
eq(helper.desc, "(a, b)", "parameters as desc")
eq(helper.icon, "square-function", "symbol icon")
eq(helper.icon_hl, "gui.info", "symbol icon colour")
check(helper.mono, "names are mono")
eq(helper.actions, {}, "no LSP row actions for Treesitter symbols")
check(has_text("mod.lua  4 symbols \u{b7} Treesitter"), "summary line", texts())

-- Jump: Enter from the keyboard puts the cursor on the name and focuses the editor.
local focus_ops = #t:ops("focus_editor")
t:open(tree, "helper:Function/inner:Function", "key")
eq(api.nvim_win_get_cursor(0), { 4, 17 }, "cursor on inner's name")
eq(#t:ops("focus_editor"), focus_ops + 1, "keyboard Enter focuses the editor")
-- A double-click jumps but leaves the keyboard where it is.
t:open(tree, "M.setup:Function", "mouse")
eq(api.nvim_win_get_cursor(0), { 8, 9 }, "cursor on M.setup")
eq(#t:ops("focus_editor"), focus_ops + 1, "a click doesn't move the keyboard")

-- C, through the same generic walk.
vim.cmd.edit(c_file)
settle()
eq(t:outline(tree), { "point:Struct", "add:Function", "main:Function" }, "C outline")
eq(tree:get("add:Function").desc, "(int a, int b)", "C parameters")

-- Vim script, Markdown.
local vim_file = write("plug.vim", {
  "function! s:Hello(name) abort",
  "  echo a:name",
  "endfunction",
})
vim.cmd.edit(vim_file)
settle()
eq(t:outline(tree), { "s:Hello:Function" }, "Vim script outline")
local md_file = write("README.md", { "# Title", "", "## Install", "", "### From source", "", "## Usage" })
vim.cmd.edit(md_file)
settle()
eq(t:outline(tree), {
  "Title:String",
  "  Title:String/Install:String",
  "    Title:String/Install:String/From source:String",
  "  Title:String/Usage:String",
}, "Markdown headings nest by section")

-- Help files: headings nested by level, and the cursor's section marked.
vim.cmd("help lsp")
settle()
check(vim.bo.buftype == "help", "a help window")
local rows = t:outline(tree)
check(vim.tbl_contains(rows, "  DEFAULTS:String/GLOBAL DEFAULTS:String"), "h2 under h1", rows)
vim.fn.search("^GLOBAL DEFAULTS")
vim.fn.cursor(vim.fn.line(".") + 2, 1)
vim.api.nvim_exec_autocmds("CursorMoved", { buffer = 0 })
settle(40)
eq(t:current(tree), "DEFAULTS:String/GLOBAL DEFAULTS:String", "the section around the cursor")
vim.cmd("helpclose")
settle()

----------------------------------------------------------------------------
-- A language server: DocumentSymbol trees.
----------------------------------------------------------------------------
local function pos(l, c)
  return { line = l, character = c }
end
local function rng(l1, c1, l2, c2)
  return { start = pos(l1, c1), ["end"] = pos(l2, c2) }
end
local lsp_file = write("app.lua", {
  "local Chrome = {}", -- 0
  "function Chrome.from_ui(ui)", -- 1
  "  return ui", -- 2
  "end", -- 3
  "function Chrome.derive(s)", -- 4
  "  local naïve = 1", -- 5
  "  return s", -- 6
  "end", -- 7
  "local Source = { fg = 1, bg = 2 }", -- 8
  "local function readable(fg, bg, min) end", -- 9
  "local function mix(a, b) end", -- 10
})
local symbols -- what the server answers; tests change it
local function default_symbols()
  return {
    { name = "Chrome", kind = 23, detail = "struct", range = rng(0, 0, 7, 3), selectionRange = rng(0, 6, 0, 12),
      children = {
        { name = "from_ui", kind = 12, detail = "fn", range = rng(1, 0, 3, 3), selectionRange = rng(1, 16, 1, 23) },
        { name = "derive", kind = 12, detail = "fn", range = rng(4, 0, 7, 3), selectionRange = rng(4, 16, 4, 22),
          children = {
            -- UTF-16: "naïve" starts at 8; the "1" after "naïve = " is at
            -- character 16, byte 17.
            { name = "naïve", kind = 13, range = rng(5, 8, 5, 17), selectionRange = rng(5, 16, 5, 17) },
          } },
      } },
    { name = "Source", kind = 23, detail = "struct", range = rng(8, 0, 8, 33), selectionRange = rng(8, 6, 8, 12),
      children = {
        { name = "fg", kind = 8, detail = "Hsla", range = rng(8, 17, 8, 23), selectionRange = rng(8, 17, 8, 19) },
        { name = "bg", kind = 8, detail = "Hsla", range = rng(8, 25, 8, 31), selectionRange = rng(8, 25, 8, 27) },
      } },
    { name = "readable", kind = 12, detail = "fn(fg, bg,\n   min) -> Hsla", range = rng(9, 0, 9, 40), selectionRange = rng(9, 15, 9, 23) },
    { name = "mix", kind = 12, detail = "fn", range = rng(10, 0, 10, 28), selectionRange = rng(10, 15, 10, 18) },
  }
end
symbols = default_symbols()

local function start_server(opts)
  opts = opts or {}
  return vim.lsp.start({
    name = opts.name or "fakels",
    cmd = fake.cmd({
      name = opts.name or "fakels",
      capabilities = opts.capabilities or { textDocumentSync = 1, documentSymbolProvider = true },
      handlers = opts.handlers or {
        ["textDocument/documentSymbol"] = function()
          return symbols
        end,
      },
      delay = opts.delay,
    }),
    root_dir = dir,
  }, { bufnr = opts.buf })
end

vim.cmd.edit(lsp_file)
settle()
-- No server yet: Treesitter.
eq(state.source, "treesitter", "Treesitter before the server attaches")
local client_id = start_server()
local srv = fake.servers.fakels
t:wait(function()
  return state.source == "lsp"
end)
check(has_text("app.lua  9 symbols \u{b7} fakels"), "summary names the server", texts())
eq(t:outline(tree), {
  "Chrome:Struct",
  "  Chrome:Struct/from_ui:Function",
  "  Chrome:Struct/derive:Function",
  "    Chrome:Struct/derive:Function/naïve:Variable",
  "Source:Struct",
  "  Source:Struct/fg:Field",
  "  Source:Struct/bg:Field",
  "readable:Function",
  "mix:Function",
}, "LSP outline, all open")
local readable = tree:get("readable:Function")
eq(readable.desc, "fn(fg, bg, min) -> Hsla", "detail on one line as desc")
eq(readable.icon_hl, "gui.info", "functions in info")
eq(tree:get("Chrome:Struct").icon_hl, "gui.warn", "types in warn")
eq(tree:get("Source:Struct/fg:Field").icon_hl, "gui.ok", "fields in ok")
eq(readable.actions, { "refs", "rename" }, "LSP rows get the row actions")
eq(#t:actions(tree, "readable:Function"), 2, "two row actions")

-- UTF-16 positions become byte columns.
t:open(tree, "Chrome:Struct/derive:Function/naïve:Variable", "key")
eq(api.nvim_win_get_cursor(0), { 6, 17 }, "UTF-16 column 16 is byte 17")

----------------------------------------------------------------------------
-- Following the cursor.
----------------------------------------------------------------------------
check(t:find(ID, { t = "button", tooltip = "Follow cursor", pressed = true }), "follow is on")
local function move(row, col)
  api.nvim_win_set_cursor(0, { row, col })
  vim.api.nvim_exec_autocmds("CursorMoved", { buffer = 0 })
  settle(40)
end
t:select(tree, "mix:Function") -- the user's selection
move(3, 2) -- inside from_ui
eq(t:current(tree), "Chrome:Struct/from_ui:Function", "innermost symbol is current")
eq(t:selected(tree), "mix:Function", "following doesn't move the selection")
move(6, 10) -- inside derive, on naïve
eq(t:current(tree), "Chrome:Struct/derive:Function/naïve:Variable", "deepest symbol")
move(10, 0) -- readable
eq(t:current(tree), "readable:Function", "top-level symbol")
eq(t:selected(tree), "mix:Function", "still the user's selection")
-- A closed parent stays closed while the cursor stays inside it.
move(2, 0)
eq(t:current(tree), "Chrome:Struct/from_ui:Function", "from_ui")
t:expand(tree, "Chrome:Struct", false)
move(3, 1)
check(not tree:is_expanded("Chrome:Struct"), "the user's closed node stays closed")
-- Moving to another symbol under it opens it to show the mark.
move(5, 0)
check(tree:is_expanded("Chrome:Struct"), "a new current symbol opens its parents")

-- Turning follow off clears the mark; on again sets it.
assert(t:key(ID, "F"))
check(t:find(ID, { t = "button", tooltip = "Follow cursor", pressed = false }), "follow is off")
eq(t:current(tree), nil, "no mark while not following")
move(10, 0)
eq(t:current(tree), nil, "still no mark")
assert(t:key(ID, "F"))
eq(t:current(tree), "readable:Function", "mark is back")

----------------------------------------------------------------------------
-- Filtering.
----------------------------------------------------------------------------
-- `/` goes to the filter field at the top, not a prompt of its own.
do
  local input = vim.ui.input
  local prompted = false
  vim.ui.input = function()
    prompted = true
  end
  t:focus(ID)
  check(t:key(ID, "/"), "/ is a key")
  vim.ui.input = input
  check(not prompted, "/ opens no prompt")
  eq(t.focused, ID, "/ keeps the keyboard in Outline")
  eq(t.focused_input, "filter", "/ goes to the filter field")
  t:focus(nil)
end

t:type(ID, "filter", "fg")
eq(t:outline(tree), { "~Source:Struct", "  ~Source:Struct/fg:Field" }, "fuzzy matches and their parents")
eq(tree:get("~Source:Struct/fg:Field").text, { { "fg", "gui.match" } }, "the match is highlighted")
eq(tree:get("~Source:Struct").text, { { "Source", "gui.muted" } }, "a parent that doesn't match is muted")
check(has_text("app.lua  1 of 9 \u{b7} fakels"), "summary counts the matches", texts())

t:type(ID, "filter", "rdbl")
eq(t:outline(tree), { "~readable:Function" }, "fuzzy, not substring")
eq(tree:get("~readable:Function").text, {
  { "r", "gui.match" }, { "ea" }, { "d", "gui.match" }, { "a" }, { "bl", "gui.match" }, { "e" },
}, "matched characters highlighted, runs merged")
eq(t:current(tree), "~readable:Function", "the mark follows into the filtered tree")

-- Non-ASCII names: positions are characters.
t:type(ID, "filter", "ve")
local naive = tree:get("~Chrome:Struct/derive:Function/naïve:Variable")
check(naive, "naïve matches", t:outline(tree))
eq(naive.text, { { "na\u{ef}" }, { "ve", "gui.match" } }, "match after a multibyte character")
-- Parents are open while filtering, even ones the user closed before.
t:type(ID, "filter", "")
move(11, 0) -- the mark away from Chrome, which would open it
t:expand(tree, "Chrome:Struct", false)
t:type(ID, "filter", "nav")
check(vim.tbl_contains(t:outline(tree), "    ~Chrome:Struct/derive:Function/naïve:Variable"), "filtered parents open", t:outline(tree))

t:type(ID, "filter", "zzz")
eq(t:outline(tree), {}, "nothing matches")
check(t:find(ID, { t = "tree", empty = "No symbols match \u{201c}zzz\u{201d}" }), "no-match empty text")
-- Clearing the filter brings back the tree as the user left it.
t:type(ID, "filter", "")
check(not tree:is_expanded("Chrome:Struct"), "the user's closed node is still closed")
t:expand(tree, "Chrome:Struct", true)
eq(#t:outline(tree), 9, "everything back")

-- Typing fast filters once, after the last key.
outline._config().filter_debounce = 30
local sets = #t:ops("model")
t:type(ID, "filter", "m")
t:type(ID, "filter", "mi")
t:type(ID, "filter", "mix")
eq(#t:outline(tree), 9, "not filtered yet")
t:wait(function()
  return #t:outline(tree) == 1
end)
eq(t:outline(tree), { "~mix:Function" }, "filtered after the last key")
check(#t:ops("model") - sets <= 2, "one update for three keys", #t:ops("model") - sets)
outline._config().filter_debounce = 0
t:type(ID, "filter", "")

-- A filter set from Lua shows in the field.
outline.set_filter("mix")
eq(t:outline(tree), { "~mix:Function" }, "filter from Lua")
check(t:find(ID, { t = "input", key = "filter", value = "mix" }), "the field shows it")
t:type(ID, "filter", "")
check(not t:find(ID, { t = "input", key = "filter", value = "mix" }), "value is only sent once")

----------------------------------------------------------------------------
-- Sorting, collapsing.
----------------------------------------------------------------------------
assert(t:key(ID, "s"))
check(t:find(ID, { t = "button", tooltip = "Sort by name", pressed = true }), "sort is on")
eq(t:outline(tree), {
  "Chrome:Struct",
  "  Chrome:Struct/derive:Function",
  "    Chrome:Struct/derive:Function/naïve:Variable",
  "  Chrome:Struct/from_ui:Function",
  "mix:Function",
  "readable:Function",
  "Source:Struct",
  "  Source:Struct/bg:Field",
  "  Source:Struct/fg:Field",
}, "sorted by name, case-insensitively, at every level")
assert(t:key(ID, "s"))
eq(t:outline(tree)[1], "Chrome:Struct", "back to position")
eq(t:outline(tree)[2], "  Chrome:Struct/from_ui:Function", "from_ui first again")

check(t:find(ID, { t = "button", tooltip = "Collapse all", key = "W" }), "collapse all button")
assert(t:key(ID, "W"))
eq(t:outline(tree), { "Chrome:Struct", "Source:Struct", "readable:Function", "mix:Function" }, "collapsed")
check(t:find(ID, { t = "button", tooltip = "Expand all", key = "E" }), "the button turns into expand all")
assert(t:key(ID, "E"))
eq(#t:outline(tree), 9, "expanded")

----------------------------------------------------------------------------
-- Row actions and the menu.
----------------------------------------------------------------------------
local calls = {}
local orig_refs, orig_rename = vim.lsp.buf.references, vim.lsp.buf.rename
vim.lsp.buf.references = function()
  calls[#calls + 1] = { "refs", api.nvim_win_get_cursor(0) }
end
vim.lsp.buf.rename = function()
  calls[#calls + 1] = { "rename", api.nvim_win_get_cursor(0) }
end
t:action(tree, "mix:Function", "refs")
eq(calls[1], { "refs", { 11, 15 } }, "references from the symbol's name")
-- The row action's key, on the selected row.
t:select(tree, "Source:Struct/bg:Field")
assert(t:key(ID, "c"))
eq(calls[2], { "rename", { 9, 25 } }, "rename from the symbol's name")
local menu = t:menu(tree, "mix:Function")
eq(vim.tbl_map(function(e)
  return e.label
end, menu), { "Go to symbol", "Find references", "Rename", "Copy name" }, "menu")
t:menu_click(tree, "mix:Function", "Copy name")
eq(vim.fn.getreg('"'), "mix", "copied the name")
vim.lsp.buf.references, vim.lsp.buf.rename = orig_refs, orig_rename

----------------------------------------------------------------------------
-- Refreshing: edits, stale requests, hidden panel.
----------------------------------------------------------------------------
local function doc_symbol_requests()
  local n = 0
  for _, r in ipairs(srv.requests) do
    if r.method == "textDocument/documentSymbol" then
      n = n + 1
    end
  end
  return n
end
local function cancels()
  local n = 0
  for _, r in ipairs(srv.notifications) do
    if r.method == "$/cancelRequest" then
      n = n + 1
    end
  end
  return n
end

-- An edit asks again (debounced: many changes, one request).
local before = doc_symbol_requests()
symbols[#symbols + 1] = { name = "added", kind = 12, range = rng(11, 0, 11, 10), selectionRange = rng(11, 0, 11, 5) }
for i = 1, 5 do
  api.nvim_buf_set_lines(0, -1, -1, false, { "-- line " .. i })
  vim.api.nvim_exec_autocmds("TextChanged", { buffer = 0 })
end
t:wait(function()
  return tree:get("added:Function") ~= nil
end)
eq(doc_symbol_requests(), before + 1, "one request for a burst of edits")
-- Keys stay, so the user's closed node stays closed across the refresh.
t:expand(tree, "Source:Struct", false)
api.nvim_buf_set_lines(0, -1, -1, false, { "-- more" })
vim.api.nvim_exec_autocmds("TextChanged", { buffer = 0 })
settle(120)
check(not tree:is_expanded("Source:Struct"), "refresh keeps closed nodes closed")
t:expand(tree, "Source:Struct", true)

-- A slow server: a newer request cancels the old one, whose answer is dropped.
srv.delay["textDocument/documentSymbol"] = 150
local stale_symbols = { { name = "stale", kind = 12, range = rng(0, 0, 0, 1), selectionRange = rng(0, 0, 0, 1) } }
symbols = stale_symbols
outline.refresh(true)
check(state.pending, "a request in flight")
local cancels_before = cancels()
symbols = default_symbols()
outline.refresh(true)
eq(cancels(), cancels_before + 1, "the old request is cancelled")
t:wait(function()
  return state.pending == nil
end)
settle(200)
check(tree:get("stale:Function") == nil, "the stale answer is dropped")
check(tree:get("mix:Function") ~= nil, "the newer answer is shown")
check(not has_text("Loading symbols\u{2026}"), "no spinner when symbols are shown")
srv.delay["textDocument/documentSymbol"] = nil

-- Hidden: no requests; shown again: one.
t:show(ID, false)
before = doc_symbol_requests()
api.nvim_buf_set_lines(0, -1, -1, false, { "-- hidden" })
vim.api.nvim_exec_autocmds("TextChanged", { buffer = 0 })
move(1, 0)
settle(150)
eq(doc_symbol_requests(), before, "no requests while hidden")
t:show(ID, true)
t:wait(function()
  return doc_symbol_requests() == before + 1 and state.pending == nil
end)
eq(t:current(tree), "Chrome:Struct", "the mark is right after showing again")

-- Hiding cancels a request in flight.
srv.delay["textDocument/documentSymbol"] = 200
outline.refresh(true)
cancels_before = cancels()
t:show(ID, false)
eq(cancels(), cancels_before + 1, "hiding cancels")
srv.delay["textDocument/documentSymbol"] = nil
t:show(ID, true)
t:wait(function()
  return state.pending == nil and tree:get("mix:Function") ~= nil
end)

----------------------------------------------------------------------------
-- Special buffers are ignored; switching back uses the cached answer.
----------------------------------------------------------------------------
local lsp_buf = api.nvim_get_current_buf()
vim.cmd("botright new")
vim.bo.buftype = "nofile"
vim.cmd.doautocmd("BufEnter")
settle()
eq(state.buf, lsp_buf, "a nofile scratch buffer is ignored")
vim.cmd("close")
vim.cmd("copen")
settle()
eq(state.buf, lsp_buf, "the quickfix list is ignored")
vim.cmd("cclose")
before = doc_symbol_requests()
vim.cmd.edit(lua_file)
settle()
eq(state.source, "treesitter", "another file without a server")
vim.cmd.edit(lsp_file)
settle()
eq(state.source, "lsp", "back to the server's file")
eq(doc_symbol_requests(), before, "unchanged buffer: the cached answer, no request")

----------------------------------------------------------------------------
-- Flat SymbolInformation lists nest by range.
----------------------------------------------------------------------------
local uri = vim.uri_from_fname(lsp_file)
symbols = {
  { name = "mix", kind = 12, location = { uri = uri, range = rng(10, 0, 10, 28) } },
  { name = "Chrome", kind = 5, location = { uri = uri, range = rng(0, 0, 7, 3) } },
  { name = "derive", kind = 6, containerName = "Chrome", location = { uri = uri, range = rng(4, 0, 7, 3) } },
  { name = "from_ui", kind = 6, containerName = "Chrome", location = { uri = uri, range = rng(1, 0, 3, 3) } },
  { name = "elsewhere", kind = 12, location = { uri = "file:///other.lua", range = rng(0, 0, 1, 0) } },
}
outline.refresh(true)
t:wait(function()
  return tree:get("Chrome:Class") ~= nil
end)
eq(t:outline(tree), {
  "Chrome:Class",
  "  Chrome:Class/from_ui:Method",
  "  Chrome:Class/derive:Method",
  "mix:Function",
}, "SymbolInformation nested by range, other files left out")
t:open(tree, "Chrome:Class/derive:Method", "mouse")
eq(api.nvim_win_get_cursor(0), { 5, 0 }, "jumps to the location's start")

-- JSON nulls (vim.NIL since Neovim 0.12) where a server leaves fields out.
symbols = {
  { name = "nulls", kind = 12, detail = vim.NIL, tags = vim.NIL, deprecated = vim.NIL, children = vim.NIL,
    range = rng(10, 0, 10, 28), selectionRange = rng(10, 15, 10, 18) },
}
outline.refresh(true)
t:wait(function()
  return state.pending == nil and tree:get("nulls:Function") ~= nil
end)
check(true, "null fields in symbols are ignored")

-- An empty answer, an error.
symbols = {}
outline.refresh(true)
t:wait(function()
  return has_text("No symbols in this file")
end)
check(true, "no symbols empty state")
-- An error after a good answer keeps the last answer.
symbols = default_symbols()
outline.refresh(true)
t:wait(function()
  return state.pending == nil and tree:get("mix:Function") ~= nil
end)
symbols = fake.ERROR("content modified")
outline.refresh(true)
t:wait(function()
  return state.pending == nil
end)
settle()
eq(state.source, "lsp", "an error keeps the last answer")
check(tree:get("mix:Function") ~= nil, "same symbols")
-- An error with nothing to keep falls back to Treesitter.
local other = write("other.lua", { "local function fallback() end" })
vim.cmd.edit(other)
start_server({ buf = api.nvim_get_current_buf() })
t:wait(function()
  return state.pending == nil and state.source == "treesitter" and #vim.lsp.get_clients({ bufnr = 0 }) == 1
end)
settle(100)
eq(t:outline(tree), { "fallback:Function" }, "an error falls back to Treesitter")
vim.cmd.edit(lsp_file)
settle()
eq(state.source, "lsp", "back to the file's last answer")

----------------------------------------------------------------------------
-- Locals (data inside functions) are left out by default; `kinds` keeps
-- only some kinds, moving the children of the others up.
----------------------------------------------------------------------------
local opts = outline._config()
symbols = default_symbols()
-- a local function inside derive, under a local table: it moves up to derive
table.insert(symbols[1].children[2].children, { name = "tbl", kind = 19, range = rng(6, 0, 6, 10), selectionRange = rng(6, 2, 6, 5),
  children = { { name = "cb", kind = 12, range = rng(6, 4, 6, 9), selectionRange = rng(6, 4, 6, 6) } } })
opts.locals = false
outline.refresh(true)
t:wait(function()
  return tree:get("Chrome:Struct/derive:Function/cb:Function") ~= nil
end)
eq(t:outline(tree), {
  "Chrome:Struct",
  "  Chrome:Struct/from_ui:Function",
  "  Chrome:Struct/derive:Function",
  "    Chrome:Struct/derive:Function/cb:Function",
  "Source:Struct",
  "  Source:Struct/fg:Field",
  "  Source:Struct/bg:Field",
  "readable:Function",
  "mix:Function",
}, "locals hidden, a function inside one moved up; a struct's fields stay")
opts.kinds = { "Struct", "Function" }
outline.refresh(true)
t:wait(function()
  return tree:get("Source:Struct/fg:Field") == nil
end)
eq(#t:outline(tree), 7, "only structs and functions")
opts.locals, opts.kinds = true, nil

----------------------------------------------------------------------------
-- A server without documentSymbol: Treesitter.
----------------------------------------------------------------------------
vim.lsp.get_client_by_id(client_id):stop(true)
t:wait(function()
  return #vim.lsp.get_clients({ bufnr = 0 }) == 0
end)
vim.cmd.edit(c_file)
start_server({ name = "nosyms", capabilities = { textDocumentSync = 1 } })
t:wait(function()
  return #vim.lsp.get_clients({ bufnr = 0, name = "nosyms" }) == 1
end)
settle(150)
eq(state.source, "treesitter", "a server without documentSymbol: Treesitter")
eq(#t:outline(tree), 3, "C symbols")

----------------------------------------------------------------------------
-- The buffer going away.
----------------------------------------------------------------------------
vim.cmd("enew")
settle()
local cbuf = vim.fn.bufnr(c_file)
check(state.buf == cbuf, "an empty [No Name] buffer keeps the last file")
vim.cmd("bwipeout! " .. cbuf)
settle(100)
check(state.buf ~= cbuf, "a wiped buffer isn't shown")

for _, c in ipairs(vim.lsp.get_clients()) do
  c:stop(true)
end
print(("outline_spec: %d checks passed"):format(passed))
