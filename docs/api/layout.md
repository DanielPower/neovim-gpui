# Layout

Rows and columns are on the [Elements](elements.md#rows-and-columns) page.
This page has the elements that divide a widget: splits, tabs, and real
Neovim windows.

## Splits

<img src="../images/split.png" alt="A list and a log side by side in the bottom dock" width="1280">

<details>
<summary>The Lua for this screenshot</summary>

```lua
local runs = gui.list_model()
runs:set({
  { key = "build", text = "cargo build", icon = "circle-check", icon_hl = "gui.ok", desc = "4.2s" },
  { key = "test", text = "cargo test", icon = "circle-x", icon_hl = "gui.error", desc = "1 failed" },
  { key = "clippy", text = "cargo clippy", busy = true },
})
local log = gui.log_model()
log:set("running 2 tests\ntest scroll::lines_up ... \27[32mok\27[0m\ntest wrap::long_lines ... \27[31mFAILED\27[0m\n")

gui.widget({
  id = "example.split",
  title = "Tasks",
  icon = "list-checks",
  location = "bottom",
  render = function()
    return gui.col({ grow = true,
      gui.split({
        id = "main",
        ratio = 0.3,
        first = gui.list({ model = runs }),
        second = gui.log({ model = log }),
      }),
    })
  end,
})
```

</details>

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


## Tabs

<img src="../images/tab-view.png" alt="A tab view with two tabs and an action" width="361">

```lua
gui.tab_view({
  items = {
    { key = "output", label = "Output", icon = "scroll-text" },
    { key = "problems", label = "Problems", icon = "circle-alert", icon_hl = "gui.warn" },
  },
  active = active,
  on_select = function(args) active = args.key; w:render() end,
  actions = { gui.button({ icon = "plus", tooltip = "New" }) },
  gui.col({ pad = 12, gui.text("The active tab's content goes here.") }),
})
```

`gui.tab_view` shows tabs over its children (the active tab's content).

| Prop | `gui.tab_view{}` |
| --- | --- |
| `items` | `{ key, label, icon, icon_hl, tooltip }` |
| `active` | the active tab's key |
| `on_select(args)`, `on_close(args)` | the user picked or closed a tab: `args.key` |
| `actions` | buttons beside the tabs |
| `min_width` | the tabs go down the right side when the element is at least this wide (560 by default), and along the top when it's narrower |
| `vertical` | `true` or `false` fixes where the tabs go |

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

