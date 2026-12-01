# Markdown

<img src="../images/markdown.png" alt="Markdown with a task list, a table, keys and a code block" width="361">

<details>
<summary>The Lua for this screenshot</summary>

````lua
local doc = gui.text_model()
doc:set([[
# Release notes

Smooth scrolling now works with **'nowrap'**, and `gui.split` keeps its
ratio across restarts.

- [x] Buffer tabs
- [ ] Shared registers

| Key | Does |
| --- | --- |
| <kbd>Ctrl</kbd>+<kbd>B</kbd> | Toggle the left dock |

```lua
gui.dock("toggle", "left")
```
]])

gui.widget({
  id = "example.markdown",
  title = "Notes",
  icon = "book-open",
  render = function()
    return gui.markdown({ model = doc, scroll = true })
  end,
})
````

</details>

For Markdown that doesn't change much (help text, a description), give
the text itself: `gui.markdown{ text = "Press **r** to run" }`. It's sent
again only when it changes.

A text model holds Markdown that can be streamed in, which only sends what
was added:

```lua
local answer = gui.text_model()
w:set(gui.col{ scroll = true, follow = true, grow = true, gui.markdown{ model = answer } })
answer:set("# Result\n\n")
answer:append("some **streamed** text")
```

`gui.markdown{ model }` draws headings, emphasis, inline code (in the
editor's font), code blocks, lists, quotes, rules and links, and GitHub's
additions:

- **Tables**, with the header row, column alignment (`|:--|--:|:-:|`) and
  inline styles in cells. A table wider than the panel scrolls sideways.
- **Task items** (`- [ ] todo`, `- [x] done`) get a checkbox in place of
  the bullet. It's only drawn: clicking it doesn't change the text.
- **Images** from local files: `![alt](path)`, with a relative path (to
  `base`), an absolute one or a `file://` URL. They're drawn at their own
  size, or the panel's width if that's less. One that can't be read shows
  its alt text and path; images on the web stay links.
- **Bare URLs** (`https://...`, `www....`) are links, without the
  sentence's closing punctuation.
- **Footnotes**: a reference (`[^note]`) shows as `[1]`, numbered in
  the order they're first used, and clicking it scrolls to the note; the
  notes are gathered at the end, under a rule.
- **HTML**, the bits READMEs use: `<details>` with its `<summary>` is a
  section the reader opens and closes (closed to start with, open with
  `<details open>`), `<kbd>` is a key chip and `<br>` a line break. Other
  tags are dropped and their text kept; comments are dropped.

| Prop | |
| --- | --- |
| `model` | the `gui.text_model()` |
| `grow` | fill the space left (in a column that scrolls) |
| `scroll` | fill the space left and scroll by itself, with a little padding |
| `scroll_to_line` | scroll so the block from this line of the text (1-based) is at the top. It's applied when the value changes, when the text does, and when the panel's width does; in between, the user scrolls freely. It scrolls the markdown itself (with `scroll = true`) or the scrolling column it's in |
| `scroll_token` | a number: change it to scroll to `scroll_to_line` again when the line hasn't changed (the reader scrolled away and picked the same heading) |
| `base` | the folder relative image and link paths are in (`~` works); Neovim's current directory by default |
| `on_link(args)` | a link was clicked: `args.url` as written, `args.via` (`"click"`). Without it, web links (`https:`, `mailto:`) open in the browser, `#anchors` scroll to their heading (as GitHub names them: `#using-it` for "Using it"), and paths, relative to `base`, open in the editor, at the heading after a `#`; images, PDFs and the like open with the system |

When the panel has the keyboard and no list in it to move in, `j`/`k`
scroll a markdown a line, `<C-d>`/`<C-u>` half a page, `<C-f>`/`<C-b>` a
page, `gg`/`G` to the top and the bottom.

In a spec, `t:md_link(id, url)` clicks a link: it calls `on_link`, or runs
the default (a path opens in the editor) and says what it did (`"on_link"`,
`"web"`, `"anchor"` or `"path"`).

A preview that follows the cursor sets `scroll_to_line` from the source
window and renders again when the cursor moves:

```lua
local doc = gui.text_model()
local line = 1
local w = gui.widget({ id = "my-plugin.preview", title = "Preview", icon = "book-open",
  render = function()
    return gui.markdown({ model = doc, scroll = true, scroll_to_line = line,
                          base = vim.fs.dirname(vim.api.nvim_buf_get_name(buf)) })
  end })
vim.api.nvim_create_autocmd({ "CursorMoved", "TextChanged" }, { buf = buf, callback = function()
  doc:set(table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n"))
  line = vim.fn.line(".")
  w:render()
end })
```

A line inside a block (a long code block, a table) scrolls to the start of
that block; list items, quotes and their paragraphs are blocks of their
own.

