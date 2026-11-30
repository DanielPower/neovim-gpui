# Writing plugins for neovim-gpui

Plugins are ordinary Neovim plugins written in Lua. Inside neovim-gpui,
`require("neovim_gpui")` gives them panels in the docks around the editor and
items in the status bar. Elsewhere the module doesn't exist, so check first:

```lua
if not vim.g.neovim_gpui_running then return end
local gui = require("neovim_gpui")
```

`vim.g.neovim_gpui_running` is set (and the module is available) before your
`init.lua` runs, so a plugin's `plugin/*.lua` file can use it directly.

The example plugins in [`plugins/`](../plugins) show the API in use.

## Widgets

A widget is a panel in the left, right or bottom dock. Its `location` is only
where it starts: users drag tabs between docks, and their choice is saved.

```lua
local clicks = 0
local w
w = gui.widget({
  id = "my-plugin.counter",  -- stable: the saved layout refers to it
  title = "Counter",
  icon = "info",              -- the dock tab (title in its tooltip): a bundled Lucide icon, or any Nerd Font glyph
  location = "right",         -- "left" (default), "right" or "bottom"
  keys = { r = function() clicks = 0; w:render() end },  -- while focused
  on_show = function() end,   -- the tab became visible
  on_hide = function() end,   -- skip expensive updates while hidden
  on_focus = function() end,  -- the keyboard came into the widget
  on_blur = function() end,   -- ... and left it
  render = function()
    return gui.col({ gap = 4, pad = 8,
      gui.text({ { "Clicks: ", "gui.muted" }, { tostring(clicks) } }),
      gui.button({ label = "Click me", on_click = function()
        clicks = clicks + 1
        w:render()
      end }),
    })
  end,
})
```

Other props: `order`, the widget's place among the dock's widgets when it's
first added (100 by default, lower first).

`on_focus(w)` and `on_blur(w)` are called when the keyboard comes into the
widget and leaves it: its dock gets focus, or a text field in it does, or
the cursor goes into a Neovim window it shows (`gui.buffer`); closing its
dock or switching to another of its tabs is a blur too. A widget's
`focused` field says whether it has the keyboard.

A widget has `:render()` (call its render function again), `:set(tree)` (show
an element tree), `:update{ title, icon }`, `:show()`, `:focus(opts)`,
`:focus_input(key)`, `:hide()` (close its dock if it's the tab showing
there), `:move(side)` (to another dock, as if the user dragged its tab
there), `:remove()` and `visible` and `focused` fields.
`gui.get_widget(id)` finds a widget by id and `gui.widget_ids()` lists them
all.

`:focus()` shows the widget and gives it the keyboard: a text field with
`autofocus` gets it, else its lists and keys do. In a widget that shows a
Neovim window (`gui.buffer`), the cursor goes into the window instead;
`:focus({ view = false })` gives the widget's lists the keyboard anyway.
`:focus_input(key)` puts the keyboard in the text field with that `key`,
say from a `/` in the widget's `keys` for a filter field. From a one-line
field, Down or Tab moves the keyboard to the widget's list (selecting its
first row), as does a click on a row; the field's `autofocus` takes it
back the next time the dock gets focus.

`gui.focus_editor()` gives the keyboard back to the editor, which a panel
usually wants after opening a file from the keyboard:

```lua
on_open = function(args)
  vim.cmd.edit(args.key)
  if args.via == "key" then gui.focus_editor() end
end
```

Changes are sent to the window once per event-loop turn, so building a tree
and updating models in the same function costs one message.

## Elements

Containers take their children in the list part of the table. A `nil` or
`false` child is skipped, so `gui.col{ busy and gui.spinner(), list }` works.

| Element | Props |
| --- | --- |
| `gui.col{...}`, `gui.row{...}` | `surface` (`"raised"`: a card, `"outline"`: a bordered box, `"sunken"`: a well for output or code), `gap`, `pad`, `align` (`"center"` or `"end"`; by default a column stretches its children across and a row centres them; `"stretch"` makes a row's children as tall as the row), `justify` (rows, also `"between"`), `grow` (fill the space left), `scroll` (columns), `follow` (with `scroll`: stay at the bottom as content is added, unless the user scrolled up), `wrap` (rows: see below) |
| `gui.text(text, hl, opts)` | `text` is a string or chunks `{ { "M ", "gui.changed" }, { "main.rs" } }`; opts `wrap = false` truncates instead of wrapping, `mono = true` sets it in the editor's font (paths, code, hashes), `size = "small"` for secondary text, `align = "center"` (or `"end"`) lines it up across its width (an empty state's sentence under a centred icon), `grow` |
| `gui.icon(icon, hl, opts)` | an icon in a highlight group's colour, with `opts.tooltip`. Put icons here or in an `icon` prop rather than inside text, so they're drawn right on every platform |
| `gui.button{...}` | `label`, `icon`, `tooltip`, `on_click(args)` (`args.via` is `"mouse"` or `"key"`), `disabled`, `hl` (`"gui.primary"` for the one main action), `pressed` (a toggle that's on), `key` (see below) |
| `gui.select{...}` | a choice of one value: `items` (`{ value, label, icon, tooltip }`; `label` defaults to the value), `value`, `on_change(value)` (the value as given, number or string), `placeholder`, `tooltip`, `disabled`, `key` (moves to the next choice), `segmented = true` for a row of segments instead of a dropdown, for two to four short choices |
| `gui.section{...}` | a collapsible header like VS Code's side bar views: `title`, `collapsed`, `actions` (buttons in the header), `on_toggle(collapsed)`, `grow`, `id` (keeps it collapsed or open when the title changes) |
| `gui.badge{...}` | `text`, `hl`: a small label such as a count. `text` can hold icons and dots (see below) |
| `gui.spacer()`, `gui.divider()`, `gui.spinner()` | |
| `gui.list{...}`, `gui.tree{...}` | see below |
| `gui.log{...}` | a process's output from a `gui.log_model()`, see below |
| `gui.markdown{...}` | `model` (a `gui.text_model()`), `grow`, `scroll`, `scroll_to_line`, `scroll_token`, `base`, `on_link`: see [Markdown](#markdown) |
| `gui.split{...}` | two panes with a divider the user drags: `id`, `first`, `second`, `ratio`, `min_width`, `vertical`, `min_size`; see [Splits](#splits) |
| `gui.tab_view{...}` | tabs over its children: `items` (`{ key, label, icon, icon_hl, tooltip }`), `active` (a key), `on_select(args)` and `on_close(args)` (`args.key`), `actions` (buttons beside the tabs). The tabs go down the right side when the element is at least `min_width` pixels wide (560 by default) and along the top when it's narrower; `vertical = true` or `false` fixes it |
| `gui.buffer{...}` | a Neovim window, see below |
| `gui.input{...}` | a text field: `key` (keeps what's typed across re-renders), `value` (a new value replaces it), `placeholder`, `multiline` (wraps; Enter submits, Shift+Enter adds a line), `on_change(text)`, `on_submit(text)` (the field then clears, unless `clear_on_submit = false`), `autofocus` (takes the keyboard when the dock gets focus; Escape goes back to the editor), `grow`, `mono` (the typed text is in the editor's font: for keys and code; the placeholder stays in the UI font) |

**Text** is a string, or a list of chunks: `{ { "text", "hl_group" }, ... }`,
where a chunk can also be a plain string (in the element's `hl`). That's
also what the GUI gets, and what `neovim_gpui.testing` shows you. In a
badge (`gui.badge{ text }` or an item's `badge`), a chunk can be an icon,
`{ icon = "circle-check", hl = "gui.ok" }` (or `gui.icon("circle-check",
"gui.ok")`), or a status dot, `gui.dot("gui.error")`, which line up at any
size where a `●` character wouldn't. Icons and dots can have their own
`tooltip`, shown when the pointer is on them (the item's `tooltip` shows on
the rest of the row):

```lua
badge = {
  gui.dot(p1.ok and "gui.ok" or "gui.muted", { tooltip = "Part 1: " .. p1.status }),
  gui.dot(p2.ok and "gui.ok" or "gui.muted", { tooltip = "Part 2: " .. p2.status }),
}
-- or { dot = true, hl = "gui.ok", tooltip = "..." }, { icon = "star", tooltip = "..." }
```

A text chunk can carry a style: `mono = true` sets it in the editor's font
(a symbol or path inside a sentence), and `strike = true` strikes it
through, for text a change takes out. The pseudo-group `gui.match` draws a
chunk as a match, a fill like a search highlight, for the part of a row
that matched a filter or a search:

```lua
-- a search result, and a replace preview
text = { { "let " }, { "count", "gui.match", mono = true }, { " = 0" } }
desc = { { "count", "gui.removed", strike = true }, { " total", "gui.added" } }
```

**Rows** centre their children on the row's middle. With `align =
"stretch"` they're as tall as the row instead, so a list beside a log
fills the row's height; give the children `grow = true` to share its
width (`gui.row{ align = "stretch", grow = true, gui.col{ grow = true,
gui.tree{...} }, gui.log{...} }`). For two panes the user can resize, use
[`gui.split`](#splits).

Rows don't wrap or shrink their buttons: what doesn't fit is cut off at
the dock's edge (text in a row truncates first if it has `wrap = false`).
In a narrow dock, give a row of actions `wrap = true` to let them flow onto
more lines.

**Keys.** A button or select with `key = "t"` (Neovim notation: `"<C-r>"`,
`"<CR>"`) gets that key while its widget has focus, and shows it in its
tooltip; you don't also list it in the widget's `keys`. A widget's own
`keys` win over its buttons', and both over list movement (`j`, `k`, ...),
so don't take those for a widget with a list. Ctrl and Alt chords
(`"<C-r>"`, `"<M-c>"`) work while a text field in the widget has the
keyboard too, unless the field uses them itself (Ctrl+U, Ctrl+W and the
arrows with Ctrl): use them for actions a filter field sits beside. An Alt
chord the widget doesn't take is typed as usual (Option+E is é on macOS).
Toggle buttons say they're on
with `pressed = true`, not with a colour. A button's `on_click` gets
`{ via = "mouse" }` or `{ via = "key" }`, so a button that opens a file can
give the editor the keyboard (`gui.focus_editor()`) only when it was
pressed from the keyboard, as list handlers do.

**Symbol icons.** `gui.symbol_icon(kind)` gives the icon and colour for an
LSP symbol kind, so outlines, symbol pickers and completion lists look
alike: `kind` is a `SymbolKind` number (as `textDocument/documentSymbol`
returns it) or a name (`"Class"`, `"EnumMember"`, and the
`CompletionItemKind` names such as `"Snippet"`; case and `_` don't matter).
With `{ completion = true }`, a number is a `CompletionItemKind`. It returns
`icon, hl`, where `hl` is a `gui.*` token: types are `gui.warn`, functions
and methods `gui.info`, fields, variables and constants `gui.ok`, and
modules, literals and the rest `gui.muted`. An unknown kind gets a muted
`circle`.

```lua
local icon, hl = gui.symbol_icon(symbol.kind)
items[#items + 1] = { key = id, text = symbol.name, icon = icon, icon_hl = hl, mono = true }
```

Wherever an element takes an `icon`, give it the name of one of the bundled
[Lucide](https://lucide.dev) icons (`"folder"`, `"git-branch"`, `"refresh-cw"`)
to match the app's own icons, or a Nerd Font glyph (`"\u{e7a8}"`) for
anything else, such as file type icons. Nerd Font glyphs work without a font
install, but they look different beside Lucide's, so use a bundled icon
where there is one. If you need one that isn't bundled, ask for it to be
added to [`scripts/build-icons.py`](../scripts/build-icons.py).

<details>
<summary>The bundled icons</summary>

`activity`, `archive`, `arrow-down`, `arrow-down-up`, `arrow-down-wide-narrow`, `arrow-left`, `arrow-right`, `arrow-right-left`, `arrow-up`, `arrow-up-down`, `at-sign`, `ban`, `bell`, `binary`, `book`, `book-open`, `bookmark`, `bot`, `box`, `boxes`, `braces`, `brackets`, `bug`, `bug-play`, `calendar`, `calendar-days`, `case-sensitive`, `chart-bar`, `chart-line`, `chart-no-axes-column`, `check`, `chevron-down`, `chevron-left`, `chevron-right`, `chevron-up`, `chevrons-down-up`, `chevrons-up-down`, `circle`, `circle-alert`, `circle-check`, `circle-dot`, `circle-help`, `circle-minus`, `circle-pause`, `circle-play`, `circle-plus`, `circle-slash`, `circle-stop`, `circle-x`, `clipboard`, `clipboard-check`, `clipboard-copy`, `clock`, `cloud`, `code`, `code-xml`, `cog`, `columns-2`, `command`, `component`, `container`, `copy`, `cpu`, `crosshair`, `database`, `diff`, `download`, `ellipsis`, `ellipsis-vertical`, `external-link`, `eye`, `fast-forward`, `file`, `file-code`, `file-diff`, `file-plus`, `file-search`, `file-text`, `files`, `filter`, `flag`, `flask-conical`, `folder`, `folder-git-2`, `folder-open`, `folder-plus`, `folder-tree`, `gauge`, `gift`, `git-branch`, `git-commit-horizontal`, `git-compare`, `git-fork`, `git-graph`, `git-merge`, `git-pull-request`, `globe`, `grip-vertical`, `hammer`, `hash`, `heart`, `history`, `hourglass`, `house`, `inbox`, `info`, `key`, `keyboard`, `laptop`, `layers`, `layout-grid`, `lightbulb`, `link`, `list`, `list-checks`, `list-filter`, `list-minus`, `list-ordered`, `list-todo`, `list-tree`, `loader-circle`, `lock`, `mail`, `map-pin`, `maximize-2`, `menu`, `merge`, `message-square`, `minimize-2`, `minus`, `monitor`, `moon`, `move`, `notebook-pen`, `octagon-alert`, `package`, `palette`, `panels-top-left`, `pause`, `pencil`, `pin`, `pin-off`, `play`, `plug`, `plus`, `power`, `puzzle`, `quote`, `refresh-cw`, `regex`, `repeat`, `replace`, `rocket`, `rotate-ccw`, `rotate-cw`, `rows-2`, `ruler`, `save`, `scissors`, `scroll-text`, `search`, `send`, `send-horizontal`, `server`, `settings`, `share`, `share-2`, `shield`, `shield-check`, `shuffle`, `sigma`, `skip-back`, `skip-forward`, `sliders-horizontal`, `smartphone`, `sparkle`, `sparkles`, `split`, `square`, `square-check`, `square-dashed`, `square-function`, `square-play`, `square-terminal`, `star`, `step-forward`, `sun`, `tag`, `tags`, `target`, `terminal`, `test-tube`, `test-tube-diagonal`, `text`, `text-search`, `timer`, `toggle-left`, `toggle-right`, `trash-2`, `tree-pine`, `triangle-alert`, `trophy`, `type`, `undo-2`, `unplug`, `upload`, `user`, `users`, `variable`, `wand-sparkles`, `whole-word`, `workflow`, `wrench`, `x`, `zap`

</details>

Colours come from highlight groups, so widgets follow the colorscheme. For
UI meaning rather than syntax, use the design tokens below instead of groups
like `Comment` or `DiffAdd`: they're derived from the colorscheme with a
contrast check, so they stay readable on the panel's background in every
theme.

| Token | For |
| --- | --- |
| `gui.fg` | normal panel text |
| `gui.muted` | hints, secondary text, empty states |
| `gui.accent` | the focused or current thing, links |
| `gui.ok`, `gui.warn`, `gui.error`, `gui.info` | status: done, needs attention, failed, neutral notes |
| `gui.added`, `gui.changed`, `gui.removed` | version control |
| `gui.primary` | buttons only: the filled accent button |
| `gui.match` | text chunks only: the part that matched a search or filter, drawn on a fill |

See [design.md](design.md) for when to use which.

## Markdown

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
vim.api.nvim_create_autocmd({ "CursorMoved", "TextChanged" }, { buffer = buf, callback = function()
  doc:set(table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), "\n"))
  line = vim.fn.line(".")
  w:render()
end })
```

A line inside a block (a long code block, a table) scrolls to the start of
that block; list items, quotes and their paragraphs are blocks of their
own.

## Neovim windows

`gui.buffer{ buf = n }` shows a buffer in a real Neovim window inside the
widget, filling the space left: a terminal, help, a scratch buffer. It's an
external window (`nvim_open_win` with `external = true`), drawn like the
editor's and sized to fit, so everything works in it as in a split. Clicking
it puts the cursor there and gives Neovim the keyboard.

The window is open while the widget shows and closed while it's hidden; the
buffer lives on either way. Rendering the element with another `buf` shows
that buffer in the same window.

| Prop | |
| --- | --- |
| `buf` | the buffer |
| `key` | tells two apart in one widget (`"buffer"` by default) |
| `wo` | window options, e.g. `{ number = true }`. It opens with `style = "minimal"`, `winfixbuf` and `Normal` colours |
| `on_close(info)` | called when something else closes the window: `:q` in it (`info.current`), `:only`, its buffer wiped. By default it opens again |

`widget:focus_view(key)` shows the widget and moves the cursor into the
window; `widget:view_win(key)` gives the window while it's open. A widget
showing one gets the keyboard that way from `widget:focus()` too. When a
widget handles a click or key while the cursor is in another widget's
window, the cursor first goes back to the editor, so opening a file from a
panel opens it there.

## Lists and trees

Lists hold their items in a model, so a list of 100,000 files costs nothing to
re-render: the window keeps the items and draws only the rows in view, and
changing an item sends only that item.

```lua
local files = gui.list_model()
files:set({
  { key = "src/main.rs", text = "main.rs", desc = "src", icon = "\u{e7a8}", icon_hl = "Special" },
  { key = "README.md", text = "README.md", badge = { { "M", "gui.changed" } } },
})

w:set(gui.list({
  model = files,
  on_open = function(args) vim.cmd.edit(args.key) end,    -- click or Enter
  on_select = function(args) end,
  on_near_end = function() end,                           -- load the next page
  menu = { { label = "Delete", on_click = function(args) end } },  -- right click
  empty = "No files",
}))
```

An item has a `key` (unique in the model) and `text`, and optionally `icon`,
`icon_hl`, `desc` (dimmed text after it), `badge` (text, icons or dots at the
right), `tooltip`, `busy` (a spinner in place of its icon while work on it
runs), `actions` (which row actions it shows, see below), `mono` (its `text`
is in the editor's font, for symbols, keys and code; `desc` stays in the UI
font), `wrap` (see below), `has_children`, `expanded` and `children`. Other
fields are yours: they come back in `args.item`.

**Wrapping rows.** A row is one line, cut off at the dock's edge. Give an
item `wrap = true` to let its text wrap onto more lines instead, for
messages that must be read whole (diagnostics, test failures); its `desc`
follows the text in the same paragraph, and the icon, badge and actions sit
by the first line. Rows then differ in height, so a list with any wrapping
item measures its rows as they scroll into view rather than assuming one
height: fine for thousands of rows, but keep `wrap` off in a list of a
hundred thousand files.

### What handlers get

| Handler | Called | `args` |
| --- | --- | --- |
| `on_open(args)` | a click on a leaf, a double-click, Enter, `o`, `l` | `key`, `item`, `via` (`"click"`, `"double_click"` or `"key"`: see below), `mouse` (`true` for either click) |
| `on_select(args)` | the user selects a row: a click, `j`/`k`, ... (not `model:reveal()`, which you called yourself) | `key`, `item` |
| a menu entry's `on_click(args)` | its entry is picked | `key`, `item` |
| a row action's `on_click(args)` | its button is clicked, or its `key` pressed on the selected row | `key`, `item` |
| `menu(args)` | an item is right-clicked (see below) | `key`, `item` |
| `on_near_end()` | the list is scrolled near its end | none |
| the tree model's `on_expand(args)` | the user (or a reveal) opens or closes a node | `key`, `item`, `expanded`, `via` (`"user"` or `"reveal"`) |

`key` is always a string, even if the item's key was a number. `item` is
the table you gave the model, tree children included, so you don't need a
`by_key` table of your own; `model:get(key)` gives it too.

**How an item was opened.** A single click opens a leaf (a node with
children expands instead), which is what a file tree wants. A
double-click then calls `on_open` again, so a double-click on a leaf
gives `via = "click"` and then `via = "double_click"`; on a node with
children, only the second. Opening from the keyboard is `via = "key"`,
where you usually also give the editor the keyboard. An open that
destroys or changes something (going back in the undo history, deleting)
should ignore single clicks, so a stray click only selects:

```lua
on_open = function(args)
  if args.via == "click" then return end   -- Enter or a double-click
  restore(args.key)
end
```

Before `"click"` and `"double_click"`, a click was `via = "mouse"`; a
handler that checks for that should check `args.mouse` (true for either
click) instead.

### Changing a model

`model:set(items)` compares keys with what the window has and sends only the
items that changed when the keys are the same; otherwise it replaces the
list. For bigger lists, edit in place: `model:append(items)`,
`model:splice(at, delete, items)`, `model:update(item)`, `model:remove(key)`,
`model:reveal(key)` (select and scroll to it), `model:set_current(key)` (see
below) and `model:drop()`.
`model:get(key)` and `model:parent(key)` read it back.

### Trees

A small tree can be given whole, with `children`, and given again whenever
anything in it changes. Nodes keep what the user did with them, by key:

```lua
local tree = gui.tree_model()
local function refresh()
  tree:set(vim.tbl_map(function(year)
    return {
      key = year.name, text = year.name, icon = "calendar",
      expanded = year.latest,   -- open when it first appears
      children = vim.tbl_map(function(day)
        return { key = year.name .. "/" .. day.n, text = "Day " .. day.n,
                 badge = { gui.dot(day.ok and "gui.ok" or "gui.muted") } }
      end, year.days),
    }
  end, years))
end
```

**Expansion.** `expanded` is where a node starts: it's only read when its
key first appears. After that the user's choice is kept, whether or not the
item brings its own `children`, so refreshing a tree never folds it up or
opens what the user closed. That holds for a node that leaves the tree and
comes back, as when a filter hides it and is cleared: whether it was open
is remembered by key (for the last 10,000 nodes with children that left),
though children it loaded are loaded again. `tree:expand(key, expanded)` opens or closes a
node yourself, `tree:is_expanded(key)` tells you whether it's open, and
`on_expand` on the model tells you when the user opens or closes one, say
to save it for next time:

```lua
local tree = gui.tree_model({
  on_expand = function(args) state.open[args.key] = args.expanded or nil end,
})
```

**Loading children lazily.** For a big tree, give nodes `has_children = true`
and a `load` function, called when a node is first expanded:

```lua
local tree = gui.tree_model({
  load = function(key, done)
    vim.uv.fs_scandir(key, function(err, handle) ... done(children) end)
  end,
})
tree:set({ { key = root, text = "project", has_children = true, expanded = true } })
w:set(gui.tree({ model = tree, on_open = function(args) vim.cmd.edit(args.key) end }))
```

`tree:children(key, items)` replaces a node's children (after a file watcher
fires, say). Children that were there before keep their expansion and what
was loaded under them.

`tree:unload(key)` forgets what was loaded under a node: if it's open, `load`
runs again at once, otherwise when it's next opened. Use it when a lazily
loaded node goes stale (a directory changed on disk) and you'd rather fetch
again than build the children yourself.

**Revealing.** `tree:reveal(key)` selects a node and scrolls to it, opening
its parents. If the node isn't loaded yet, because its parents were never
expanded, give its ancestors, top down: `tree:reveal(key, { path = { "2025",
"2025/3" } })`. Each is expanded and loaded in turn (with `load`) and the
node is revealed when it arrives; if it never does, nothing happens. For a
node the model already has, the path is worked out for you. A reveal
doesn't call `on_select`, but it does call `on_expand` for the parents it
opens.

### The current item

The selection is where the keyboard is. Some panels also follow something
else: an outline the symbol under the cursor, a debugger the paused frame.
`model:set_current(key, { scroll = true })` marks that item as current (its
row is tinted with the accent and has a thick accent edge on its left,
apart from the selection's look), and `model:set_current(nil)` clears
it. It never moves the selection or calls `on_select`, so following the
cursor doesn't fight the user's `j`/`k`. A tree opens the item's parents
(calling `on_expand` with `via = "reveal"`); with `scroll` the view scrolls
just enough to show it. Calling it again with the same key does nothing
unless `scroll` is set, so a parent the user closed stays closed while the
cursor stays inside it. `model:current()` gives the key back. The mark
stays through `set()` and `update()` by key; if the key isn't in the model
yet, the row is marked when it arrives (its parents aren't opened then).

```lua
vim.api.nvim_create_autocmd("CursorHold", { callback = function()
  outline:set_current(symbol_at_cursor(), { scroll = true })
end })
```

### Context menus

`menu` is a list of entries, `{ label, icon, on_click, disabled, key }`
(`key` is only a hint shown at the right). When the entries depend on the
item, make `menu` a function: it gets `{ key, item }` when an item is
right-clicked and returns that item's entries (an empty list shows no
menu):

```lua
menu = function(args)
  if args.item.kind ~= "day" then return {} end
  return {
    { label = "Test", icon = "flask-conical", on_click = function(a) test(a.key) end },
    { label = "Run", icon = "play", on_click = function(a) run(a.key) end },
  }
end
```

Menus have the keyboard while they're open: `j`/`k` or the arrows move,
Enter picks, Escape closes.

### Row actions

The one or two things you do to an item most often, such as "test this
day" or "stage this file", can be buttons on its row, like the ▶ on a
test in VS Code. They show on the hovered row and the selected one, before
the badge. They go on the element, in the same shape as menu entries, and
each item names the ones it shows by `id` (an item without `actions` shows
them all):

```lua
gui.tree({
  model = tree,
  row_actions = {
    { id = "test", icon = "flask-conical", label = "Test", key = "t", on_click = function(a) test(a.key) end },
    { id = "run", icon = "play", label = "Run", key = "r", on_click = function(a) run(a.key) end },
  },
})
-- items: { key = "2025/3", text = "Day 3", actions = { "test", "run" } }, { key = "2025", actions = {} }
```

A row action is an icon button: give it an `icon`, and a `label`, which is
its tooltip. Its `key` acts on the selected row while the widget has focus
(and shows in the tooltip), after the widget's own `keys`. Keep row actions
to two or three, and put the rest in the menu. Because the actions are on
the element and items only name them, items stay plain data, and showing a
run in progress is a `busy` field:

```lua
tree:update({ key = "2025/3", text = "Day 3", busy = true, actions = {} })
```

### Fitting a list to its rows

A list or tree fills the space left in its column (`grow`, `true` by
default), which suits one big list. For several short ones in a column
(staged and unstaged changes, say), give each `max_rows = n`: it's as tall
as its rows up to `n`, then it scrolls, and its `empty` text takes one
row. Rows that wrap (`wrap = true` items) count at their real height, so a
list of a few wrapped rows is no taller than they are. A list whose model
was never set shows its `empty` text too. Lists with `max_rows` don't grow, so they sit one under the other
without gaps, and something else (a tree with `grow`, a spacer) can take
the rest:

```lua
gui.col({ grow = true,
  gui.section({ title = "Staged", gui.list({ model = staged, max_rows = 8, empty = "Nothing staged" }) }),
  gui.section({ title = "Changes", gui.list({ model = changes, max_rows = 12 }) }),
  gui.section({ title = "Files", grow = true, gui.tree({ model = files }) }),
})
```

### Keys

Lists and trees have Vim keys when focused: `j`/`k`, `gg`/`G`, `<C-d>`/`<C-u>`,
`<CR>` or `o` to open, `l`/`h` to expand and collapse, and `<Esc>` to go back
to the editor. With more than one list in a widget, the keys go to the one
last clicked; `<Tab>` and `<S-Tab>` move the keyboard to the next or
previous list (selecting its first row if none is), and only that list's
selection shows in the accent. A row action's `key` acts on that list's
selected row.

## Splits

`gui.split` shows two panes with a 1px divider between them that the user
drags to resize (double-click it to go back to `ratio`). The panes sit side
by side when the element is at least `min_width` pixels wide, so the
same widget works in a side bar and in the bottom panel:

```lua
gui.split({
  id = "main",           -- remembers where the user dragged the divider
  ratio = 0.4,           -- the first pane's share, before any drag (0.5)
  min_width = 560,       -- side by side from this width, stacked below it (560)
  vertical = nil,        -- true: always side by side; false: always stacked
  min_size = 120,        -- neither pane can be dragged smaller than this (120)
  first = gui.tree({ model = files }),
  second = gui.log({ model = log }),
})
-- or with the panes in the list part: gui.split{ id = "main", files_tree, log_view }
```

A split fills the space left, like a list: put it in a column, not in one
that scrolls. Each pane is a column as big as its share, so a list or log
in it gets the pane's whole height, and a pane that should scroll is a
`gui.col{ scroll = true, ... }`. A missing pane (`first = nil`) is left
empty. The dragged ratio is kept by `id` (per widget, so two plugins can
both use `"main"`) and saved with the layout, so it survives a restart.

## Logs

`gui.log{ model = log }` shows a process's output: in the editor's font, on
the sunken surface, with its ANSI colours, drawing only the lines in view
and staying at the end as lines come in, unless the user scrolls up. A
carriage return starts its line again, so progress bars update in place.
Only the last `max_lines` lines are kept (10,000 by default; 0 keeps them
all):

```lua
local log = gui.log_model({ max_lines = 2000 })
w:set(gui.col{ grow = true, gui.log{ model = log, empty = "Nothing run yet" } })

log:clear()
vim.system({ "cargo", "test", "--color=always" }, {
  stdout = function(_, data) if data then vim.schedule(function() log:append(data) end) end end,
  stderr = function(_, data) if data then vim.schedule(function() log:append(data) end) end end,
})
```

`log:append(text)` adds output (it needn't end in a newline: the next
append continues the line), `log:clear()` drops it and `log:set(text)` does
both. The colours are the colorscheme's terminal colours
(`g:terminal_color_0` to `15`), or the design's status colours where it
doesn't set them, kept readable on the log's background. Props: `model`,
`follow` (default `true`), `grow` (default `true`; otherwise it's as tall as
its lines, up to twelve) and `empty`. The log only shows the output: to act
on it (to update a badge when a test fails), read it yourself where you
append it.

**Links.** Source locations in the output are links: `src/main.rs:42:17`,
`--> day07/src/lib.rs:12:5`, `/abs/path.js:10`, and Python's
`File "x.py", line 3`. They underline under the pointer, and a click opens
the file at that line in the editor. Relative paths resolve against the
model's `cwd` (Neovim's by default), so a plugin that runs commands
elsewhere says where:

```lua
local log = gui.log_model({ cwd = root })   -- or later: log.cwd = root
```

To do something else with a link (a remote path, a path inside a
container), give `on_link(args)`: it replaces opening the file, and gets
`path` (as written), `abs` (resolved against `cwd`, if that file exists),
`line` and `col`. `gui.open_location(path, line, col)` opens a file the way
links do, in the window last used for editing, and gives the editor the
keyboard; `gui.open_location(path, line, col, { focus = false })` leaves
the keyboard where it is (for an open from a click in a panel). To send the locations to the quickfix list instead, keep the text
and use `vim.fn.setqflist({}, " ", { lines = lines, efm = ... })`.

**Selecting.** Dragging selects text (a double-click takes a line, and
Shift+click extends), and `y`, Ctrl+C or Cmd+C copies it while the dock has
focus; Escape lets go of it.

## Notifications

`vim.notify()` works as usual. When a message has an obvious next step,
`gui.notify(msg, level, opts)` shows it with buttons, at the bottom right
of the editor:

```lua
gui.notify("Day 3 part 1 passed", vim.log.levels.INFO, {
  actions = {
    { label = "Scaffold part 2", icon = "plus", on_click = function() scaffold(3, 2) end },
    { label = "Submit", on_click = function() submit(3, 1) end },
  },
})
```

The first action is drawn as the main one. Clicking a button runs it and
closes the notification. A notification with buttons stays until it's
answered or closed; one without goes after a few seconds, as do both when
you give `opts.timeout` (milliseconds). `level` is a `vim.log.levels` value
(`WARN` and `ERROR` show an icon). It returns a handle: `n:close()`,
`n:is_open()`, and `gui.notify(msg, level, { replace = n, ... })` updates it
in place. Keep the buttons to one or two: a notification is a shortcut, so
whatever it offers should also be in your panel or commands.

## Status bar items

```lua
local item = gui.status_item({ id = "my-plugin.branch", align = "left", priority = 50 })
item:set({
  icon = "git-branch",
  text = "main",            -- or chunks
  hl = "Normal",
  tooltip = "Switch branch",
  on_click = function() ... end,
})
item:remove()
```

`text` takes the same chunks as a badge, so one item can hold icons and
status dots between its words, each in its own colour (and with its own
`tooltip`):

```lua
diagnostics:set({
  text = { gui.icon("circle-x", "gui.error"), { " 1 " }, gui.icon("triangle-alert", "gui.warn"), { " 4" } },
  tooltip = "1 error, 4 warnings",
  on_click = function() gui.get_widget("problems"):show() end,
})
```

While work runs, `busy = true` shows a spinner in place of the icon (the
same as a busy list row), with the text beside it:

```lua
item:set({ icon = "hammer", text = "Building", busy = true })
-- later
item:set({ icon = "circle-check", icon_hl = "gui.ok", text = "Built" })
```

`align` is the half of the bar it starts in and `priority` its place there:
lower sits nearer the bar's edge. Users can drag items to reorder them, but status
items never move into a dock.

## Buffer tabs

Each split has a strip of tabs for the buffers opened in it, drawn above
the window in room the GUI makes for it (the winbar stays free for your own
use). Opening a file adds a tab after the active one; closing
the last tab of a split closes the split. Drag a tab to reorder it, onto
another split's strip or middle to move it there, or onto a split's edge to
split it. Opening a file in a new window (`:tabnew`, `:vnew`, then
`:edit`) replaces the empty buffer the window started with, rather than
leaving an empty tab beside it.

A tab is named after its file, with the folder added where two tabs would
read the same. Buffers of `scheme://` URLs are named after the last part of
their path (or their filetype), never the raw URL, which stays in the
tooltip: fugitive's and diffview's views of a file in git show the file's
name and the revision (`menu.rs  index`, `menu.rs  37fa250`), and
fugitive's status is `Git`. The quickfix list, prompts and plugins'
placeholder buffers (an empty, unnamed, unlisted scratch buffer, or
`diffview://null`) get no tab. Their split keeps its strip, so it lines up
with its neighbours: the quickfix and location lists show a title there
("Quickfix list" and the list's title, such as `:vimgrep /x/ *.rs`), and
prompts their buffer's name; a click on it moves the cursor there.

The lists are kept in Lua, so keymaps can drive them:

```lua
local tabs = require("neovim_gpui").tabs
vim.keymap.set("n", "]b", tabs.next)
vim.keymap.set("n", "[b", tabs.prev)
vim.keymap.set("n", "<leader>x", function() tabs.close() end)
```

When the same folder holds several checkouts (git worktrees, say),
`tabs.set_roots({ [path] = label, ... })` names them: a file's tab shows
its folder's label when the tab page works in another one (`main.rs
agent/fix-x`). `tabs.refresh()` sends the tabs again.

`tabs.list(win)` gives a window's buffers in order, also in
`w:neovim_gpui_tabs`. `tabs.close(buf, win)` asks before dropping unsaved
changes; `tabs.move(buf, from_win, to_win, index)` and
`tabs.split(buf, from_win, target_win, "left"|"right"|"above"|"below")` do
what the drags do. A buffer whose last tab closes is deleted, unless
`vim.g.neovim_gpui = { tabs_close = "hide" }`. Turn the tabs off with
`vim.g.neovim_gpui = { tabs = false }`.

### Tab pages

With buffer tabs on, there's no tab bar above them for Neovim's tab pages.
Tab pages still work (`:tabnew`, `gt`, `:tabclose`, and plugins such as
diffview that open their own), and when there are two or more the status
bar lists them as layouts: click one to switch to it, middle-click to close
it, or drop a buffer tab on one to move the tab there
(`tabs.to_tabpage(buf, from_win, tabnr)` does the same). A layout is
named after the file it shows, as its tab is (`menu.rs (37fa250)` for a
revision), with the folder where two layouts would read the same: the
file in its current window, or if that's a side panel (a `nofile` buffer,
such as diffview's file list), the first file in it. A tab page that sets
`t:neovim_gpui_label` is called that instead (then call `tabs.refresh()`). If you'd rather
`gt` moved between buffer tabs, map it to `tabs.next`. With
`tabs = false`, the tabline shows the tab pages as before.

### Other windows

Every window of the app runs its own Neovim. `gui.new_window()` (or
`:Gpui window`) opens one in the current folder, started with the app's
options (`-u`, `--cmd`, ...) but not its files. `gui.open_folder(dir)` (or
`:Gpui folder {dir}`) opens one in `dir`; with no `dir` it asks with the
system's folder picker (File > Open Folder…, Cmd+O on macOS, Ctrl+Shift+O
elsewhere). On Linux the picker needs an xdg-desktop-portal file chooser;
without one, the path is asked for in the quick pick instead. A tab dragged to another
window, or out of all of them into a new one, moves its buffer there: the
first Neovim writes its undo history and any unsaved text to temporary
files and wipes the buffer, freeing the swap file, and the other loads them.
Only file buffers move; a help or terminal tab stays put. If you open a file
already open in another window of the app, it opens read-only instead of
stopping at the swap file prompt.

## Prompts

`vim.ui.select()` and `vim.ui.input()` show as a quick pick at the top of
the window, like VS Code's, instead of on the command line: type to filter
(fuzzy), Up/Down or Ctrl+N/Ctrl+P to move, Enter to pick, Escape to cancel.
Plugins that use them (and the buffer tabs' save prompt) get this for free.
To keep Neovim's own prompts, or a plugin's such as telescope's, set
`vim.g.neovim_gpui = { picker = false }`; a plugin that replaces
`vim.ui.select` after startup wins anyway.

## Remembering things between sessions

There's no state store in the API: a plugin keeps what it wants to remember
(nodes the user opened, the last target, a toggle) in a file of its own
under `stdpath("state")`. Write it when it changes, not on exit, since more
than one Neovim may be running:

```lua
local file = vim.fs.joinpath(vim.fn.stdpath("state"), "aoc_panel.json")
local function load()
  local ok, state = pcall(function()
    return vim.json.decode(table.concat(vim.fn.readfile(file), "\n"))
  end)
  return ok and state or {}
end
local function save(state)
  vim.fn.writefile({ vim.json.encode(state) }, file)
end
```

## Docks

`gui.dock(action, side)` with `"toggle"`, `"open"` or `"close"` and `"left"`,
`"right"` or `"bottom"`, the same as `:Gpui toggle left`.

## Layout from your config

```lua
vim.g.neovim_gpui = {
  layout = {
    left = { "my-plugin.counter" },          -- widgets pinned to a dock, in order
    status = { right = { "search", "ruler" } }, -- status items, left to right
  },
}
```

Widgets named in the config lead their dock and stay there; others follow
where the user last put them. The built-in status items are `mode`,
`layouts`, `showcmd`, `search` and `ruler`.

## Testing

`require("neovim_gpui.testing")` stands in for the window, so a plugin can
be tested in `nvim --headless` without the GUI. It records what the plugin
sends and acts as the user would:

```lua
-- test/panel_spec.lua: nvim --headless -l test/panel_spec.lua
vim.opt.rtp:prepend("path/to/neovim-gpui/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(".")
local t = require("neovim_gpui.testing").start() -- before loading the plugin
local panel = require("my_plugin")
panel.setup()

t:show("my-plugin.panel")                       -- on_show
t:click("my-plugin.panel", { label = "Run" })   -- or { tooltip = "Run" }, { icon = "play" }
assert(t:key("my-plugin.panel", "t"))           -- a widget key, or a button's `key`
t:expand(panel.tree, "2025")                    -- loads children, calls on_expand
assert(vim.deep_equal(t:outline(panel.tree), { "2025", "  2025/1", "  2025/2", "2024" }))
t:open(panel.tree, "2025/1")                    -- on_select, then on_open (via = "key")
assert(t:find("my-plugin.panel", { t = "text", text = "Day 1" }))
```

| Method | Does |
| --- | --- |
| `testing.start()` | starts recording (and sets `vim.g.neovim_gpui_running`): call it before loading the plugin |
| `t:show(id, visible)` | the widget's tab is shown (or hidden, with `false`) |
| `t:tree(id)` | the widget's element tree as the GUI got it: text props are chunks, functions `{ ["$fn"] = id }` |
| `t:find(id, want)`, `t:find_all(id, want)` | elements whose props match `want` (text props as plain text), or for which `want(el)` is true |
| `t:click(id, want)` | click the element that matches (a string matches a `label`); a button gets `via = "mouse"` |
| `t:choose(id, want, value)` | pick a value in a `gui.select` |
| `t:type(id, key, text, submit)` | type in a `gui.input` (by its `key`): `on_change`, and `on_submit` if `submit` |
| `t:key(id, lhs)` | press a key in the widget (its `keys`, a button's `key`, or a row action's `key` on the selected row); returns whether anything took it |
| `t:focus(id)` | move the keyboard into a widget as the user would (`on_blur` for the one that had it, `on_focus` for this one); `nil` gives it back to the editor |
| `t.focused`, `t.focused_input` | the widget with the keyboard, and the input `key` that `widget:focus_input` asked for |
| `t:select(model, key)`, `t:open(model, key, via)` | select or open a list or tree item (`via`: `"key"` by default, `"click"` or `"double_click"`) |
| `t:expand(model, key, expanded)` | open (or close, with `false`) a tree node as the user would |
| `t:rows(model)`, `t:outline(model)` | the visible rows (`{ key, depth, item }`), or their keys indented two spaces a level |
| `t:menu(model, key)`, `t:menu_click(model, key, label)` | an item's context menu (fixed or from a function), and picking from it |
| `t:selected(model)` | the selected item's key (from `t:select`, `t:open` or a reveal), or `nil` |
| `t:current(model)` | the key `model:set_current()` marked, or `nil` (its parents are opened as in the window) |
| `t:actions(model, key)`, `t:action(model, key, which)` | the row actions an item shows, and clicking one (by `id` or label) |
| `t:tab(id, key)`, `t:close_tab(id, key)` | pick or close a tab in a `gui.tab_view` (`on_select`, `on_close`) |
| `t:log(model)` | a log's text as lines, without its colours, carriage returns played out |
| `t:link(model, path, line, col)` | click a source location in a log, as if it were in the text |
| `t:md_link(id, url, want)` | click a link in the widget's `gui.markdown` (the first, or the one matching `want`): `on_link`, or the default; returns `"on_link"`, `"web"`, `"anchor"` or `"path"` |
| `t:notices()`, `t:notice_click(label)` | the `gui.notify` notifications showing (`{ id, text, level, actions }`), and clicking a button on one |
| `t:answer(answer)` | answer the oldest `vim.ui.select` (an index) or `vim.ui.input` (text) waiting, or cancel it with `nil` |
| `t:models(id)` | the models of the widget's lists, trees and logs, in order, for a plugin that keeps them to itself |
| `t:wait(cond, ms)` | run the event loop until `cond()` is true, for async work (fails after `ms`, 5000 by default) |
| `t:ops(kind)` | every op sent so far (of one kind: `"widget"`, `"tree"`, `"model"`, `"status"`) |
| `t:flush()` | send what's queued now (the others do this first) |

A `model:reveal()` plays out as in the window: its parents open (loading
through `load`, calling `on_expand` with `via = "reveal"`) and the node is
selected once it's there, so `t:outline()` and `t:selected()` show it.
With a slow `load`, use `t:wait`. Status items are in `t.status[id]`. A
`gui.buffer` opens its window as a hidden float (headless Neovim has no
external windows), so the buffer is in a window while the widget shows and
`vim.fn.win_findbuf` finds it. [`plugins/git-explorer/test`](../plugins/git-explorer/test)
tests a plugin this way.
