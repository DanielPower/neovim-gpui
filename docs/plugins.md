# Writing plugins

Plugins for neovim-gpui are ordinary Neovim plugins written in Lua. Inside
neovim-gpui, `require("neovim_gpui")` lets them add panels to the docks
around the editor and items to the status bar. In other Neovim frontends
the module doesn't exist, so check first:

```lua
if not vim.g.neovim_gpui_running then return end
local gui = require("neovim_gpui")
```

`vim.g.neovim_gpui_running` is set, and the module available, before your
`init.lua` runs, so a plugin's `plugin/*.lua` can use it directly.

## A first panel

<img src="images/counter.png" alt="A counter widget in the right dock" width="361">

```lua
local gui = require("neovim_gpui")

local clicks = 0
local w
w = gui.widget({
  id = "example.counter",
  title = "Counter",
  icon = "info",
  render = function()
    return gui.col({ gap = 8, pad = 12,
      gui.text({ { "Clicks: ", "gui.muted" }, { tostring(clicks) } }),
      gui.button({ label = "Click me", hl = "gui.primary", on_click = function()
        clicks = clicks + 1
        w:render()
      end }),
    })
  end,
})
```

It shows once the user's [layout](layout.md) names it, say
`right = { "example.counter" }`.

A widget's `render` function returns a tree of elements: rows, columns,
text, buttons, lists and so on. Call `w:render()` when your state changes.
Big or fast-changing content (lists, trees, logs, streamed Markdown) lives
in a model that you update in place, so only what changed is sent to the
window.

## Checking setup() options

`gui.check_opts(name, defaults, opts, extra, renamed)` checks the table a user
passed to your `setup()` against your defaults, and warns once per Neovim
about each mistake, worded as `vim.validate` words them:

```lua
local config = { debounce = 150, sources = { git = true } }

function M.setup(opts)
  gui.check_opts("myplugin.setup", config, opts, { on_open = "function" })
  config = vim.tbl_deep_extend("force", config, opts or {})
end
```

`myplugin.setup({ debounse = 100 })` warns
`myplugin.setup: debounse: unknown option (did you mean debounce?)`. A
value of a different type from its default warns (`expected number, got
string`), and so does a key in a table of named fields one level down
(`sources.gti`); lists and empty tables take anything. `extra` names the
options with no default (`nil` isn't a key), or changes what one takes:
`true` for anything, a type name, or a list of them that may have `values`
(`{ "string", values = { "top", "cursor" } }`, or not only strings:
`{ "string", "boolean", values = { "auto", true, false } }`) or `fields`.
With `strings = true` any string is allowed besides the `values`
(`{ "string", "boolean", values = { false }, strings = true }` is a key or
`false`). It returns the problems, and never throws.

When you rename an option, pass `renamed`, a table of old names to new ones,
so your users' configs keep working. An old name warns once
(`myplugin.setup: "wait" is now "debounce"`) and its value moves to the new
name; if both are given, the new one wins. `check_opts` returns the options
to use as its second value:

```lua
function M.setup(opts)
  local _, moved = gui.check_opts("myplugin.setup", config, opts, nil, { wait = "debounce" })
  config = vim.tbl_deep_extend("force", config, moved or {})
end
```

The bundled plugins share some names (`jump_on_select`, `follow_cursor`,
`cursor_debounce`, `max_` for limits): see `:help neovim-gpui-shared-options`
and use them where they fit.

## Reference

| Page | |
| --- | --- |
| [Widgets](api/widgets.md) | panels in the docks: options, methods, focus, keys |
| [Elements](api/elements.md) | rows, columns, text, icons, badges, buttons, selects, text fields, sections |
| [Lists and trees](api/lists-and-trees.md) | models, handlers, lazy loading, context menus, row actions |
| [Layout](api/layout.md) | splits, tab views, and Neovim windows inside a panel |
| [Markdown](api/markdown.md) | rendered Markdown that can be streamed in |
| [Logs](api/logs.md) | a process's output with ANSI colours and clickable locations |
| [Running commands](api/processes.md) | `gui.run`: stream a command's output, stop it and everything it started |
| [Status bar and notifications](api/status-bar.md) | status bar items, progress (`gui.task`), `gui.message`, `gui.notify` |
| [Buffer tabs, windows and prompts](api/tabs-and-windows.md) | the `tabs` API, tab pages, `gui.is_normal_win`, `gui.normal_win` and `gui.edit_file`, `gui.new_window`, `gui.open_folder`, `gui.switch_folder`, recent folders, `vim.ui.select` |
| [Colours and icons](api/colours-and-icons.md) | `gui.*` colour tokens, bundled icons, `gui.symbol_icon` |
| [Testing](api/testing.md) | `neovim_gpui.testing`: test a plugin in `nvim --headless` |

The [bundled plugins](../plugins/README.md) in [`lua/gpui/`](../lua/gpui)
use the API, from a small branch picker to a debugger panel. [design.md](design.md) has the visual
rules the app's own chrome follows, which are worth following in a plugin
too.

The screenshots in these pages are of the Lua shown beside them, taken
by [`scripts/doc-screenshots`](../scripts/doc-screenshots).
