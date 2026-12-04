# Elements

A widget's `render` returns a tree of elements. Containers take their
children in the list part of the table, and a `nil` or `false` child is
skipped, so `gui.col{ busy and gui.spinner(), list }` works.

Colours are highlight groups. For UI meaning (muted text, errors, changes)
use the `gui.*` tokens from [Colours and icons](colours-and-icons.md),
which stay readable in every colorscheme.

## Rows and columns

<img src="../images/surfaces.png" alt="Surfaces, justify and a centred empty state" width="361">

```lua
gui.col({ gap = 10, pad = 12,
  gui.col({ surface = "raised", pad = 10, gap = 4,
    gui.text("raised"), gui.text("A card", "gui.muted"),
  }),
  gui.col({ surface = "outline", pad = 10, gap = 4,
    gui.text("outline"), gui.text("A bordered box", "gui.muted"),
  }),
  gui.col({ surface = "sunken", pad = 10, gap = 4,
    gui.text("sunken"), gui.text("$ cargo build", nil, { mono = true }),
  }),
  gui.row({ justify = "between",
    gui.text("justify = \"between\""), gui.button({ label = "Action" }),
  }),
  gui.divider(),
  gui.text("Nothing here yet", "gui.muted", { align = "center" }),
})
```

| Prop | `gui.col{}` and `gui.row{}` |
| --- | --- |
| `gap`, `pad` | pixels between children, and around them |
| `surface` | `"raised"` (a card), `"outline"` (a bordered box) or `"sunken"` (a well for output or code) |
| `align` | `"center"` or `"end"` (a column then aligns the lines of its text the same way). A column stretches its children across and a row centres them by default; `"stretch"` makes a row's children as tall as the row |
| `justify` | rows: `"center"`, `"end"` or `"between"` |
| `grow` | fill the space left |
| `scroll` | columns: scroll when the content is taller |
| `follow` | with `scroll`: stay at the bottom as content is added, unless the user scrolled up |
| `wrap` | rows: let children flow onto more lines instead of being cut off at the dock's edge |

Rows don't shrink their buttons: what doesn't fit is cut off at the dock's
edge (text with `wrap = false` truncates first). Give a row of actions
`wrap = true` so it works in a narrow dock.

`gui.spacer()` takes up the space left in a row or column, and
`gui.divider()` draws a line. For two panes the user can resize, and for
tabs, see [Layout](layout.md).

## Text

<img src="../images/text.png" alt="Text styles, icons, badges and a spinner" width="361">

```lua
gui.col({ gap = 6, pad = 12,
  gui.text("Plain text in the UI font, which wraps when it reaches the edge of the panel."),
  gui.text("A hint in the muted colour", "gui.muted"),
  gui.text("src/editor.rs:120", nil, { mono = true }),
  gui.text("Small secondary text", "gui.muted", { size = "small" }),
  gui.text({
    { "let " }, { "count", "gui.match", mono = true }, { " = " },
    { "total", "gui.removed", strike = true }, { " sum", "gui.added" },
  }),
  gui.row({ gap = 6,
    gui.icon("circle-check", "gui.ok"), gui.text("Passed", "gui.ok"),
    gui.icon("triangle-alert", "gui.warn"), gui.text("2 warnings", "gui.warn"),
    gui.icon("circle-x", "gui.error"), gui.text("1 failed", "gui.error"),
  }),
  gui.row({ gap = 6,
    gui.badge({ text = "12" }),
    gui.badge({ text = { { "M", "gui.changed" } } }),
    gui.badge({ text = { gui.dot("gui.ok"), gui.dot("gui.muted") } }),
    gui.spinner(),
  }),
})
```

`gui.text(text, hl, opts)` takes a string, or a list of chunks:
`{ { "M ", "gui.changed" }, { "main.rs" } }`. A chunk can be a plain string
(in the element's `hl`), and can carry a style:

- `mono = true` sets it in the editor's font, for paths, symbols and code;
- `strike = true` strikes it through, for text a change takes out;
- the pseudo-group `gui.match` draws it on a fill, like a search
  highlight, for the part that matched a filter or search.

| Option | |
| --- | --- |
| `wrap = false` | truncate instead of wrapping |
| `mono = true` | the whole text in the editor's font |
| `size = "small"` | secondary text |
| `align` | `"center"` or `"end"` across its width |
| `grow` | fill the space left in a row |
| `tooltip` | shown on hovering it: what a figure is made of, a path cut short |

Use the UI font for labels and prose, and `mono` only for code and typed
text.

**Icons.** `gui.icon(icon, hl, opts)` draws an icon in a highlight group's
colour, with `opts.tooltip`. Give it a bundled icon name or a Nerd Font
glyph ([the list](colours-and-icons.md#icons)). Put icons in their own
element or an `icon` prop rather than inside text, so they're drawn right on
every platform.

**Badges.** `gui.badge{ text, hl }` is a small label such as a count. Its
`text` takes chunks, and also icons (`gui.icon("circle-check", "gui.ok")`)
and status dots (`gui.dot("gui.error")`), which line up where a `●`
character wouldn't. Icons and dots take their own `tooltip`:

```lua
badge = {
  gui.dot(p1.ok and "gui.ok" or "gui.muted", { tooltip = "Part 1: " .. p1.status }),
  gui.dot(p2.ok and "gui.ok" or "gui.muted", { tooltip = "Part 2: " .. p2.status }),
}
```

The same chunks work in list items' `badge` and in status bar items.

`gui.spinner()` shows that work is running.

## Buttons

<img src="../images/buttons.png" alt="Buttons: primary, plain, disabled, icon buttons and a pressed toggle" width="361">

```lua
gui.col({ gap = 8, pad = 12,
  gui.row({ gap = 6,
    gui.button({ label = "Run", icon = "play", hl = "gui.primary" }),
    gui.button({ label = "Stop", icon = "circle-stop" }),
    gui.button({ label = "Disabled", disabled = true }),
  }),
  gui.row({ gap = 2,
    gui.button({ icon = "refresh-cw", tooltip = "Refresh", key = "R" }),
    gui.button({ icon = "case-sensitive", tooltip = "Match case", pressed = true }),
    gui.button({ icon = "whole-word", tooltip = "Whole word" }),
    gui.button({ icon = "regex", tooltip = "Regex" }),
  }),
})
```

| Prop | `gui.button{}` |
| --- | --- |
| `label`, `icon`, `tooltip` | a button with only an icon needs a `tooltip` |
| `on_click(args)` | `args.via` is `"mouse"` or `"key"` |
| `hl` | `"gui.primary"` for the one main action |
| `pressed` | makes it a toggle: `true` when on, `false` when off. A toggle is a stop for hjkl and Tab in the dock's Normal mode, and Enter or Space presses it; a plain button (no `pressed`) isn't ([Focus](widgets.md#focus)) |
| `disabled` | |
| `key` | a key that presses it in the dock's Normal mode, but on a text field only a Ctrl, Alt or function key does (a letter is Vim's there); shown in the tooltip |
| `show_key` | also show `key` after the label, muted (`Allow ⌥A`), for a key that works while the user types in a prompt, where the tooltip and `?` are out of reach |

A button that opens a file can give the editor the keyboard
(`gui.focus_editor()`) only when `args.via == "key"`.

## Select

<img src="../images/select.png" alt="A dropdown and a segmented select" width="361">

```lua
gui.select({
  items = { { value = "debug", label = "Debug" }, { value = "release", label = "Release" } },
  value = target,
  on_change = function(v) target = v; w:render() end,
}),
gui.select({
  segmented = true,
  items = {
    { value = "file", label = "File", icon = "file" },
    { value = "project", label = "Project", icon = "folder" },
  },
  value = mode,
  on_change = function(v) mode = v; w:render() end,
}),
```

| Prop | `gui.select{}` |
| --- | --- |
| `items` | `{ value, label, icon, tooltip }`; `label` defaults to the value |
| `value` | the chosen value |
| `on_change(value)` | the value as given, number or string |
| `segmented` | a row of segments instead of a dropdown, for two to four short choices |
| `placeholder`, `tooltip`, `disabled` | |
| `key` | moves to the next choice |

## Text fields

<img src="../images/input.png" alt="A filter field above a list, and a multi-line field" width="361">

```lua
gui.col({ gap = 8, pad = 8, grow = true,
  gui.input({ key = "filter", value = "src", placeholder = "Filter files", on_change = filter }),
  gui.list({ model = results, max_rows = 6, empty = "No matches" }),
  gui.input({ key = "message", multiline = true, placeholder = "Message (Enter to send)" }),
})
```

| Prop | `gui.input{}` |
| --- | --- |
| `key` | keeps what's typed across renders; `w:focus_input(key)` types in it (Insert mode) |
| `value` | a new value replaces what's typed |
| `placeholder` | |
| `on_change(text)`, `on_submit(text)` | Enter submits, and the field clears unless `clear_on_submit = false` |
| `multiline` | wraps; Enter submits and Shift+Enter adds a line |
| `autofocus` | the widget's main field: `/` and `w:focus({ insert = true })` type in it, and the keyboard starts on it the first time the widget gets it. Esc in any field goes to Normal mode on it ([Focus](widgets.md#focus)) |
| `mono` | the typed text in the editor's font, for keys and code |
| `history` | earlier entries, oldest first: Up and Down walk them in a one-line field, and Down past the newest brings back what was typed |
| `grow` | |

A one-line field with a `history` keeps its own place in it; give the list
again when it changes:

```lua
gui.input({ key = "url", history = sent_urls, clear_on_submit = false, on_submit = send })
```

## Progress and checkboxes

<img src="../images/progress.png" alt="Progress bars and checkboxes" width="361">

```lua
gui.col({ gap = 12, pad = 12,
  gui.progress({ value = 0.62, label = "Indexing workspace" }),
  gui.progress({ label = "Downloading rust-analyzer" }),  -- no value: unknown length
  gui.progress({ value = 1, hl = "gui.ok" }),
  gui.divider(),
  gui.col({ gap = 2,
    gui.checkbox({
      label = "Format on save", desc = "Run the formatter when a buffer is written",
      checked = opts.format, key = "f",
      on_change = function(checked) opts.format = checked; w:render() end,
    }),
    gui.checkbox({ label = "Inlay hints", desc = "Show types and parameter names in the code",
      checked = opts.hints, on_change = function(v) opts.hints = v; w:render() end }),
    gui.checkbox({ label = "Needs a language server", disabled = true }),
  }),
})
```

| Prop | `gui.progress{}` |
| --- | --- |
| `value` | 0 to 1; without one, a segment moves along the bar for work of unknown length |
| `label` | above the bar, with the percent at the right |
| `hl` | its colour (the accent by default) |

For a task the status bar should show, use a
[progress message](status-bar.md#progress) instead.

| Prop | `gui.checkbox{}` |
| --- | --- |
| `label`, `desc` | the label, and quieter text under it; both are part of what you click |
| `checked`, `on_change(checked)` | |
| `disabled`, `tooltip` | |
| `key` | toggles it in the dock's Normal mode, as a button's `key`; shown in the tooltip |

## Sections

<img src="../images/sections.png" alt="Collapsible sections with header actions" width="361">

```lua
gui.col({
  gui.section({
    title = "Staged",
    actions = { gui.button({ icon = "minus", tooltip = "Unstage all" }) },
    gui.col({ pad = 8, gui.text("Nothing staged", "gui.muted") }),
  }),
  gui.section({
    title = "Changes",
    actions = {
      gui.badge({ text = "3" }),
      gui.button({ icon = "plus", tooltip = "Stage all" }),
    },
    gui.col({ pad = 8, gap = 4,
      gui.text({ { "M ", "gui.changed" }, { "src/main.rs" } }),
      gui.text({ { "A ", "gui.added" }, { "src/theme.rs" } }),
      gui.text({ { "D ", "gui.removed" }, { "src/old.rs" } }),
    }),
  }),
  gui.section({ title = "History", collapsed = true }),
})
```

A section is a collapsible header like VS Code's side bar views.

| Prop | `gui.section{}` |
| --- | --- |
| `title` | |
| `actions` | elements in the header (buttons, badges) |
| `collapsed`, `on_toggle(collapsed)` | its starting state, and when the user toggles it |
| `grow` | fill the space left (for a section holding a big list) |
| `id` | keeps it open or closed when the title changes |

## All elements

| Element | See |
| --- | --- |
| `gui.col`, `gui.row`, `gui.spacer`, `gui.divider` | [Rows and columns](#rows-and-columns) |
| `gui.text`, `gui.icon`, `gui.badge`, `gui.dot`, `gui.spinner` | [Text](#text) |
| `gui.button` | [Buttons](#buttons) |
| `gui.select` | [Select](#select) |
| `gui.progress`, `gui.checkbox` | [Progress and checkboxes](#progress-and-checkboxes) |
| `gui.input` | [Text fields](#text-fields) |
| `gui.section` | [Sections](#sections) |
| `gui.list`, `gui.tree`, `gui.table` | [Lists and trees](lists-and-trees.md) |
| `gui.markdown` | [Markdown](markdown.md) |
| `gui.log` | [Logs](logs.md) |
| `gui.split`, `gui.tab_view`, `gui.buffer` | [Layout](layout.md) |
