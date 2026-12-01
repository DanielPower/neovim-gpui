# Lists and trees

Lists and trees hold their items in a model, so a list of 100,000 files
costs nothing to re-render: the window keeps the items and draws only the
rows in view, and changing an item sends only that item.

<img src="../images/list.png" alt="A list of tests with a running item, a wrapped failure and row actions" width="361">

```lua
local tests = gui.list_model()
tests:set({
  { key = "parse", text = "parses_empty_input", icon = "circle-check", icon_hl = "gui.ok", desc = "4 ms" },
  { key = "scroll", text = "smooth_scroll_lines_up", icon = "circle-check", icon_hl = "gui.ok", desc = "12 ms" },
  { key = "tabs", text = "tab_moves_between_windows", busy = true, desc = "running" },
  {
    key = "wrap", text = "wraps_long_lines", icon = "circle-x", icon_hl = "gui.error", wrap = true,
    desc = "assertion failed: left == right (left: 3, right: 4) at src/wrap.rs:88",
    badge = { { "1", "gui.error" } },
  },
  { key = "unicode", text = "measures_wide_glyphs", icon = "circle", icon_hl = "gui.muted", desc = "skipped" },
})
tests:set_current("tabs")

gui.widget({
  id = "example.list",
  title = "Tests",
  icon = "flask-conical",
  render = function()
    return gui.list({
      model = tests,
      row_actions = {
        { id = "run", icon = "play", label = "Run", key = "r", on_click = function(args) end },
        { id = "debug", icon = "bug-play", label = "Debug", key = "d", on_click = function(args) end },
      },
      on_open = function(args) end,
      empty = "No tests",
    })
  end,
})
```

## The element

| Prop | `gui.list{}` and `gui.tree{}` |
| --- | --- |
| `model` | a `gui.list_model()` or `gui.tree_model()` |
| `on_open(args)` | a click on a leaf, a double-click, Enter, `o` or `l` |
| `on_select(args)` | the user selected a row |
| `on_near_end()` | the list was scrolled near its end: load the next page |
| `menu` | the right-click menu: a list of entries, or a function ([Context menus](#context-menus)) |
| `row_actions` | buttons on the hovered and selected row ([Row actions](#row-actions)) |
| `empty` | text shown when there are no items |
| `max_rows` | as tall as its rows, up to this many ([Fitting a list to its rows](#fitting-a-list-to-its-rows)) |
| `grow` | fill the space left (`true` by default) |

## Items

| Field | |
| --- | --- |
| `key` | unique in the model (a string or a number) |
| `text` | a string or chunks |
| `icon`, `icon_hl` | |
| `desc` | dimmed text after it |
| `badge` | text, icons or dots at the right |
| `tooltip` | |
| `busy` | a spinner in place of the icon while work on it runs |
| `actions` | the ids of the row actions it shows (all of them by default) |
| `mono` | its `text` in the editor's font, for symbols, keys and code (`desc` stays in the UI font) |
| `wrap` | let the text wrap instead of being cut off (see below) |
| `has_children`, `expanded`, `children` | trees: see [Trees](#trees) |

Other fields are yours: they come back to handlers in `args.item`.

**Wrapping rows.** A row is one line, cut off at the dock's edge. Give an
item `wrap = true` to let its text wrap onto more lines instead, for
messages that must be read whole (diagnostics, test failures); its `desc`
follows the text in the same paragraph, and the icon, badge and actions sit
by the first line. Rows then differ in height, so a list with any wrapping
item measures its rows as they scroll into view rather than assuming one
height: fine for thousands of rows, but keep `wrap` off in a list of a
hundred thousand files.

## What handlers get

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

`args.mouse` is `true` for either click.

## Changing a model

`model:set(items)` compares keys with what the window has and sends only the
items that changed when the keys are the same; otherwise it replaces the
list. For bigger lists, edit in place: `model:append(items)`,
`model:splice(at, delete, items)`, `model:update(item)`, `model:remove(key)`,
`model:reveal(key)` (select and scroll to it), `model:set_current(key)` (see
below) and `model:drop()`.
`model:get(key)` and `model:parent(key)` read it back, and
`model:selected()` gives the selected item's key (or `nil`), so a widget's
`keys` can act on it:

```lua
keys = {
  ["J"] = function() move(marks:selected(), 1) end,
},
```

## Trees

<img src="../images/tree.png" alt="A file tree with its context menu open" width="361">

<details>
<summary>The Lua for this screenshot</summary>

```lua
local tree = gui.tree_model()
tree:set({
  { key = "src", text = "src", icon = "folder-open", expanded = true, children = {
    { key = "src/main.rs", text = "main.rs", icon = "file-code" },
    { key = "src/editor.rs", text = "editor.rs", icon = "file-code", badge = { { "M", "gui.changed" } } },
    { key = "src/ui", text = "ui", icon = "folder", has_children = true },
  } },
  { key = "docs", text = "docs", icon = "folder", expanded = true, children = {
    { key = "docs/plugins.md", text = "plugins.md", icon = "file-text", badge = { { "A", "gui.added" } } },
  } },
  { key = "Cargo.toml", text = "Cargo.toml", icon = "file", desc = "workspace" },
})
tree:reveal("src/editor.rs")

gui.widget({
  id = "example.tree",
  title = "Files",
  icon = "folder-tree",
  render = function()
    return gui.tree({
      model = tree,
      on_open = function(args) vim.cmd.edit(args.key) end,
      menu = {
        { label = "Open", icon = "file", on_click = function(args) vim.cmd.edit(args.key) end },
        { label = "Copy path", icon = "copy", key = "y", on_click = function(args) vim.fn.setreg("+", args.key) end },
        { label = "Delete", icon = "trash-2", on_click = function(args) end },
      },
    })
  end,
})
```

</details>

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

## The current item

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

## Context menus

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

## Row actions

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

## Fitting a list to its rows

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

## Keys

Lists and trees have Vim keys when focused: `j`/`k`, `gg`/`G`, `<C-d>`/`<C-u>`,
`<CR>` or `o` to open, `l`/`h` to expand and collapse, and `<Esc>` to go back
to the editor. With more than one list in a widget, the keys go to the one
last clicked; `<Tab>` and `<S-Tab>` move the keyboard to the next or
previous list (selecting its first row if none is), and only that list's
selection shows in the accent. A row action's `key` acts on that list's
selected row.

