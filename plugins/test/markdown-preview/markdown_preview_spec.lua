-- The Markdown preview without the GUI. Run from the repository's root:
--   nvim --headless --clean -l plugins/test/markdown-preview/markdown_preview_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local t = require("neovim_gpui.testing").start()
local ID = "markdown-preview"
local api = vim.api

local preview = require("gpui.markdown_preview")
preview.setup({ debounce = 20 })
local doc = preview.doc
local state = preview._state

local function step(name)
  io.stdout:write("  " .. name .. "\n")
end

-- Notifications and vim.ui.open, recorded.
local notes, opened = {}, {}
vim.notify = function(msg, level)
  notes[#notes + 1] = { msg = msg, level = level }
end
vim.ui.open = function(url)
  opened[#opened + 1] = url
  return nil
end

local dir = vim.fn.tempname()
vim.fn.mkdir(dir .. "/sub", "p")
-- Buffer names resolve links (macOS: /var is /private/var): match them.
dir = vim.uv.fs_realpath(dir)
local function write(name, lines)
  vim.fn.writefile(lines, dir .. "/" .. name)
  return dir .. "/" .. name
end

local long = { "# Top", "" }
for i = 1, 200 do
  long[#long + 1] = i % 20 == 0 and ("## Part " .. i) or ("Line " .. i)
  long[#long + 1] = ""
end
local a_md = write("a.md", long)
local b_md = write("sub/b.md", { "# B file", "", "## Deep part", "", "text" })
local c_txt = write("c.lua", { "return 1" })
write("pic.png", { "not really a png" })
local notes_md = write("notes.markdown", { "# Notes" })
local empty_md = write("empty.md", {})
local links_md = write("links.md", {
  "# Links",
  "",
  "See [B](sub/b.md), [deep](sub/b.md#deep-part), [web](https://example.com/x) and [top](#links).",
  "Also [code file](c.lua), [image link](pic.png), [gone](missing.md) and <https://auto.link/>.",
  "A ref: [the ref][r1] and [r2][].",
  "![an image](pic.png) is not a link, nor is `[x](y.md)` in code.",
  "",
  "```md",
  "[inside](fence.md)",
  "# Not a heading",
  "```",
  "",
  "Setext heading",
  "--------------",
  "",
  "## Links",
  "",
  "## Ça & `co` [x](y)!",
  "",
  "[r1]: https://ref.one",
  "[r2]: <sub/b.md>",
})

local function wait_text(want)
  t:wait(function()
    return doc.text == want
  end, 2000)
end
local function md_el()
  return t:find(ID, { t = "markdown" })
end
local function changes()
  local out = {}
  for _, op in ipairs(t:ops("model")) do
    if op.id == doc.id then
      for _, c in ipairs(op.changes or {}) do
        out[#out + 1] = c.k
      end
    end
  end
  return out
end
local function buf_text(buf)
  return table.concat(api.nvim_buf_get_lines(buf or 0, 0, -1, false), "\n")
end

---------------------------------------------------------------------------
step("hidden: nothing is read or sent")
vim.cmd.edit(a_md)
vim.wait(60)
t:flush()
assert(doc.text == nil, "text sent while hidden")
assert(#t:ops("show") == 0, "auto_show is off by default")

step("shown: the current Markdown buffer, with its folder as base")
t:show(ID)
assert(doc.text == buf_text(), "text not sent on show")
local el = md_el()
assert(el and el.scroll == true, "no markdown element")
assert(el.base == dir .. "/" or el.base == dir, "base: " .. tostring(el.base))
assert(t:find(ID, { t = "text", text = "a.md" }), "file name in the header")
assert(el.scroll_to_line == 1, "follows the top line: " .. tostring(el.scroll_to_line))

step("typing at the end appends; an edit elsewhere sends the text")
local before = #changes()
api.nvim_buf_set_lines(0, -1, -1, false, { "appended" })
vim.cmd("doautocmd TextChanged")
assert(doc.text ~= buf_text(), "not debounced")
wait_text(buf_text())
local ch = changes()
assert(ch[#ch] == "append" and #ch == before + 1, "expected one append: " .. vim.inspect(ch))
api.nvim_buf_set_lines(0, 0, 1, false, { "# Top changed" })
vim.cmd("doautocmd TextChanged")
wait_text(buf_text())
ch = changes()
assert(ch[#ch] == "set_text", "expected a set: " .. vim.inspect(ch))
-- Insert-mode changes and a burst of them: one send.
before = #changes()
for i = 1, 5 do
  api.nvim_buf_set_lines(0, 3, 3, false, { "burst " .. i })
  vim.cmd("doautocmd TextChangedI")
end
wait_text(buf_text())
assert(#changes() == before + 1, "a burst should be one send")
-- No change, nothing sent.
before = #changes()
vim.cmd("doautocmd TextChanged")
vim.wait(60)
preview.refresh()
assert(#changes() == before, "same text sent again")

step("scroll sync: the window's top line")
api.nvim_win_set_cursor(0, { 200, 0 })
vim.cmd("normal! zt")
vim.cmd("doautocmd WinScrolled")
vim.wait(20)
t:wait(function()
  return md_el().scroll_to_line == vim.fn.line("w0")
end, 1000)
assert(vim.fn.line("w0") == 200)

step("scroll sync: the cursor line, when configured")
preview._config().sync = "cursor"
api.nvim_win_set_cursor(0, { 205, 0 })
vim.cmd("doautocmd CursorMoved")
t:wait(function()
  return md_el().scroll_to_line == 205
end, 1000)
preview._config().sync = "top"

step("follow off: no scroll_to_line; on again: back to the editor")
t:click(ID, { tooltip = "Scroll with the editor" })
assert(md_el().scroll_to_line == nil, "still scrolling")
assert(not t:find(ID, { tooltip = "Scroll with the editor" }).pressed)
vim.cmd("normal! gg")
vim.cmd("doautocmd WinScrolled")
vim.wait(20)
t:flush()
assert(md_el().scroll_to_line == nil, "scrolled while off")
assert(t:key(ID, "f"))
assert(md_el().scroll_to_line == 1, "on again: " .. tostring(md_el().scroll_to_line))
assert(t:find(ID, { tooltip = "Scroll with the editor" }).pressed)

step("a non-Markdown file: the empty state")
vim.cmd.edit(c_txt)
vim.wait(20)
t:flush()
assert(t:find(ID, { text = "Open a Markdown file to preview it" }), "no empty state")
assert(doc.text == "", "old text kept")

step("help, floats and scratch buffers keep the last preview")
vim.cmd.edit(a_md)
vim.wait(20)
t:flush()
assert(md_el(), "a.md not back")
local scratch = api.nvim_create_buf(false, true)
local float = api.nvim_open_win(scratch, true, { relative = "editor", row = 1, col = 1, width = 10, height = 3 })
vim.wait(20)
t:flush()
assert(md_el(), "a float blanked the preview")
api.nvim_win_close(float, true)
vim.cmd("help help")
vim.wait(20)
t:flush()
assert(md_el() and t:find(ID, { t = "text", text = "a.md" }), "help blanked the preview")
vim.cmd("close")

step("pin: keeps showing a.md while other files are current")
assert(t:key(ID, "p"))
assert(t:find(ID, { tooltip = "Unpin: show the current buffer" }).pressed)
vim.cmd.edit(b_md)
vim.wait(20)
t:flush()
assert(t:find(ID, { t = "text", text = "a.md" }), "pin didn't hold")
assert(doc.text:match("^# Top changed"), "text of b.md shown while pinned")
vim.cmd.edit(c_txt)
vim.wait(20)
t:flush()
assert(t:find(ID, { t = "text", text = "a.md" }), "pin didn't hold for a non-Markdown file")
-- Edits to the pinned buffer from elsewhere still show.
local a_buf = vim.fn.bufnr(a_md)
api.nvim_buf_set_lines(a_buf, 0, 1, false, { "# Pinned edit" })
api.nvim_exec_autocmds("TextChanged", { buffer = a_buf })
wait_text(buf_text(a_buf))
step("unpin: back to the current buffer")
t:click(ID, { tooltip = "Unpin: show the current buffer" })
assert(t:find(ID, { text = "Open a Markdown file to preview it" }), "unpin didn't follow")

step(".markdown files and unnamed buffers with ft=markdown")
vim.cmd.edit(notes_md)
vim.wait(20)
t:flush()
assert(t:find(ID, { t = "text", text = "notes.markdown" }))
vim.cmd.enew()
vim.bo.filetype = "markdown"
api.nvim_buf_set_lines(0, 0, -1, false, { "# Scratch" })
vim.wait(60)
t:flush()
assert(t:find(ID, { t = "text", text = "Untitled" }), "unnamed markdown buffer")
assert(md_el().base == vim.fn.getcwd() or md_el().base == vim.fn.getcwd() .. "/")
assert(doc.text == "# Scratch", tostring(doc.text))
vim.cmd("bwipeout!")

step("an empty file")
vim.cmd.edit(empty_md)
vim.wait(20)
t:flush()
assert(t:find(ID, { text = "This file is empty" }), "no empty-file state")
vim.cmd("normal! iHello")
vim.cmd("doautocmd TextChanged")
wait_text("Hello")
assert(md_el(), "markdown after typing")

step("hidden again: no work; showing catches up")
vim.cmd.edit(a_md)
vim.wait(20)
t:flush()
t:show(ID, false)
before = #changes()
api.nvim_buf_set_lines(0, 0, 1, false, { "# While hidden" })
vim.cmd("doautocmd TextChanged")
vim.cmd.edit(b_md)
vim.wait(80)
assert(#changes() == before, "sent while hidden")
t:show(ID)
assert(doc.text == buf_text(), "show didn't catch up")
assert(t:find(ID, { t = "text", text = "b.md" }))

step("headings and anchors")
local lines = vim.fn.readfile(links_md)
local hs = preview.headings(lines)
local slugs = vim.tbl_map(function(h)
  return h.slug .. "@" .. h.line
end, hs)
assert(vim.deep_equal(slugs, { "links@1", "setext-heading@13", "links-1@16", "ça--co-x@18" }), vim.inspect(slugs))
assert(preview.slug("Design guide") == "design-guide")
assert(preview.slug("`gui.markdown{...}` props") == "guimarkdown-props", preview.slug("`gui.markdown{...}` props"))

step("links: inline, reference, autolinks; not images or code")
local ls = vim.tbl_map(function(l)
  return l.target
end, preview.links(lines))
assert(vim.deep_equal(ls, {
  "sub/b.md", "sub/b.md#deep-part", "https://example.com/x", "#links",
  "c.lua", "pic.png", "missing.md", "https://auto.link/",
  "https://ref.one", "sub/b.md",
  "y",
}), vim.inspect(ls))

step("following links")
vim.cmd.edit(links_md)
vim.wait(20)
t:flush()
assert(t:find(ID, { t = "text", text = "links.md" }))
assert(preview.open_link("https://example.com/x") == "url" and opened[#opened] == "https://example.com/x")
assert(preview.open_link("mailto:a@b.c") == "url")
local what, line = preview.open_link("#setext-heading")
assert(what == "anchor" and line == 13)
assert(md_el().scroll_to_line == 13, "anchor didn't scroll: " .. tostring(md_el().scroll_to_line))
-- The same heading again scrolls again (the reader may have scrolled away).
local token = md_el().scroll_token
preview.open_link("#setext-heading")
t:flush()
assert(md_el().scroll_to_line == 13 and md_el().scroll_token == token + 1, "same anchor didn't scroll again")
-- A click in the preview comes to the plugin, which follows it the same way.
assert(t:md_link(ID, "https://example.com/clicked") == "on_link")
assert(opened[#opened] == "https://example.com/clicked")
assert(preview.open_link("#nope") == nil and notes[#notes].msg:match("No heading #nope"))
assert(preview.open_link("missing.md") == nil and notes[#notes].msg:match("Can't find"))
assert(preview.open_link("pic.png") == "open" and opened[#opened] == dir .. "/pic.png")
assert(preview.open_link("sub/b.md#deep-part") == "edit")
assert(api.nvim_buf_get_name(0) == b_md and api.nvim_win_get_cursor(0)[1] == 3, "not at the heading")
vim.wait(20)
t:flush()
assert(t:find(ID, { t = "text", text = "b.md" }), "preview didn't follow the opened file")
-- Relative to the shown file, not the cwd: ../ from sub/.
assert(preview.open_link("../c.lua") == "edit" and api.nvim_buf_get_name(0) == c_txt)
assert(preview.open_link("file://" .. links_md) == "edit" and api.nvim_buf_get_name(0) == links_md)
vim.wait(20) -- the preview follows links.md
assert(preview.open_link("sub%2Fb.md") == "edit" and api.nvim_buf_get_name(0) == b_md, "percent-encoded path")
-- A link to the file being edited, with unsaved text (#298): no E37, and
-- the text is kept.
do
  local buf = api.nvim_get_current_buf()
  local before = api.nvim_buf_get_lines(buf, 0, -1, false)
  api.nvim_buf_set_lines(buf, -1, -1, false, { "not saved" })
  local ok, res = pcall(preview.open_link, b_md)
  assert(ok and res == "edit", "a link to the edited file: " .. tostring(res))
  assert(api.nvim_get_current_buf() == buf, "the same buffer")
  assert(vim.bo[buf].modified, "the buffer is still modified")
  assert(api.nvim_buf_get_lines(buf, -2, -1, false)[1] == "not saved", "the text is kept")
  api.nvim_buf_set_lines(buf, 0, -1, false, before)
  vim.bo[buf].modified = false
end

step("the links picker")
vim.cmd.edit(links_md)
vim.wait(20)
t:flush()
assert(t:key(ID, "l"))
local p = t.pickers[1]
assert(p, "no picker")
t:answer(3) -- https://example.com/x
assert(opened[#opened] == "https://example.com/x", vim.inspect(opened))
t:click(ID, { tooltip = "Go to a link" })
t:answer(1) -- sub/b.md
assert(api.nvim_buf_get_name(0) == b_md)
t:click(ID, { tooltip = "Go to a link" })
t:answer(nil) -- cancelled: nothing happens
assert(api.nvim_buf_get_name(0) == b_md)
vim.cmd.edit(c_txt)
vim.cmd.edit(empty_md)
api.nvim_buf_set_lines(0, 0, -1, false, { "no links" })
vim.cmd("doautocmd TextChanged")
vim.wait(60)
t:flush()
t:click(ID, { tooltip = "Go to a link" })
assert(notes[#notes].msg:match("No links in empty.md"))
vim.cmd("e!")

step("the link under the editor's cursor")
vim.cmd.edit(links_md)
vim.wait(20)
api.nvim_win_set_cursor(0, { 3, 8 }) -- on [B](sub/b.md)
vim.cmd("MarkdownPreview link")
assert(api.nvim_buf_get_name(0) == b_md)
vim.cmd.edit(links_md)
vim.wait(20)
api.nvim_win_set_cursor(0, { 3, 1 })
vim.cmd("MarkdownPreview link")
assert(notes[#notes].msg == "Markdown preview: No link under the cursor", notes[#notes].msg)
local l3 = api.nvim_buf_get_lines(0, 2, 3, false)[1]
api.nvim_win_set_cursor(0, { 3, l3:find("[top](#links)", 1, true) + 2 }) -- inside [top](#links)
vim.cmd("MarkdownPreview link")
assert(state.buf == api.nvim_get_current_buf())
assert(md_el().scroll_to_line == 1, "anchor from the editor")

step("wiping the shown buffer: empty state, unpinned")
t:key(ID, "p")
assert(state.pinned and state.buf == vim.fn.bufnr(links_md))
vim.cmd.edit(c_txt)
vim.cmd("bwipeout! " .. vim.fn.bufnr(links_md))
vim.wait(30)
t:flush()
assert(not state.pinned, "still pinned")
assert(t:find(ID, { text = "Open a Markdown file to preview it" }))

step("auto_show: shows the panel once per Markdown buffer")
t:show(ID, false)
preview._config().auto_show = true
local shows = #t:ops("show")
vim.cmd.edit(a_md)
vim.wait(30)
assert(#t:ops("show") == shows + 1, "not shown")
t:show(ID)
t:show(ID, false)
vim.cmd.edit(c_txt)
vim.cmd.edit(a_md)
vim.wait(30)
assert(#t:ops("show") == shows + 1, "shown again for the same buffer")
vim.cmd.edit(c_txt)
vim.wait(30)
assert(#t:ops("show") == shows + 1, "shown for a non-Markdown buffer")
preview._config().auto_show = false

step(":MarkdownPreview subcommands")
vim.cmd("MarkdownPreview show")
assert(#t:ops("show") == shows + 2)
vim.cmd("MarkdownPreview bogus")
assert(notes[#notes].msg:match("unknown argument bogus for :MarkdownPreview"))

io.stdout:write("markdown_preview_spec: all passed\n")
vim.fn.delete(dir, "rf")
vim.cmd("qa!")
