# Colours and icons

## Colours

Colours come from highlight groups, so widgets follow the colorscheme. For
UI meaning rather than syntax, use these tokens instead of groups like
`Comment` or `DiffAdd`: they're derived from the colorscheme with a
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

[design.md](../design.md) says when to use which. Say a toggle is on with
`pressed = true`, not with a colour.

## Icons

Wherever an element takes an `icon`, give it the name of one of the bundled
[Lucide](https://lucide.dev) icons (`"folder"`, `"git-branch"`,
`"refresh-cw"`) to match the app's own icons, or a Nerd Font glyph
(`"\u{e7a8}"`) for anything else, such as file type icons. Nerd Font glyphs
work without a font install, but look different beside Lucide's, so use a
bundled icon where there is one. To add one, add it to
[`scripts/build-icons.py`](../../scripts/build-icons.py).

The bundled icons:

`activity`, `archive`, `arrow-down`, `arrow-down-up`, `arrow-down-wide-narrow`, `arrow-left`, `arrow-right`, `arrow-right-left`, `arrow-up`, `arrow-up-down`, `at-sign`, `ban`, `bell`, `binary`, `book`, `book-open`, `bookmark`, `bot`, `box`, `boxes`, `braces`, `brackets`, `bug`, `bug-play`, `calendar`, `calendar-days`, `case-sensitive`, `chart-bar`, `chart-line`, `chart-no-axes-column`, `check`, `chevron-down`, `chevron-left`, `chevron-right`, `chevron-up`, `chevrons-down-up`, `chevrons-up-down`, `circle`, `circle-alert`, `circle-check`, `circle-dot`, `circle-help`, `circle-minus`, `circle-pause`, `circle-play`, `circle-plus`, `circle-slash`, `circle-stop`, `circle-x`, `clipboard`, `clipboard-check`, `clipboard-copy`, `clock`, `cloud`, `code`, `code-xml`, `cog`, `columns-2`, `command`, `component`, `container`, `copy`, `cpu`, `crosshair`, `database`, `diff`, `download`, `ellipsis`, `ellipsis-vertical`, `external-link`, `eye`, `fast-forward`, `file`, `file-code`, `file-diff`, `file-plus`, `file-search`, `file-text`, `files`, `filter`, `flag`, `flask-conical`, `folder`, `folder-git-2`, `folder-open`, `folder-plus`, `folder-tree`, `gauge`, `gift`, `git-branch`, `git-commit-horizontal`, `git-compare`, `git-fork`, `git-graph`, `git-merge`, `git-pull-request`, `globe`, `grip-vertical`, `hammer`, `hash`, `heart`, `history`, `hourglass`, `house`, `inbox`, `info`, `key`, `keyboard`, `laptop`, `layers`, `layout-grid`, `lightbulb`, `link`, `list`, `list-checks`, `list-filter`, `list-minus`, `list-ordered`, `list-todo`, `list-tree`, `loader-circle`, `lock`, `mail`, `map-pin`, `maximize-2`, `menu`, `merge`, `message-square`, `minimize-2`, `minus`, `monitor`, `moon`, `move`, `notebook-pen`, `octagon-alert`, `package`, `palette`, `panel-bottom`, `panel-left`, `panel-right`, `panels-top-left`, `pause`, `pencil`, `pin`, `pin-off`, `play`, `plug`, `plus`, `power`, `puzzle`, `quote`, `refresh-cw`, `regex`, `repeat`, `replace`, `rocket`, `rotate-ccw`, `rotate-cw`, `rows-2`, `ruler`, `save`, `scissors`, `scroll-text`, `search`, `send`, `send-horizontal`, `server`, `settings`, `share`, `share-2`, `shield`, `shield-check`, `shuffle`, `sigma`, `skip-back`, `skip-forward`, `sliders-horizontal`, `smartphone`, `sparkle`, `sparkles`, `split`, `square`, `square-check`, `square-dashed`, `square-function`, `square-play`, `square-terminal`, `star`, `step-forward`, `sun`, `tag`, `tags`, `target`, `terminal`, `test-tube`, `test-tube-diagonal`, `text`, `text-search`, `timer`, `toggle-left`, `toggle-right`, `trash-2`, `tree-pine`, `triangle-alert`, `trophy`, `type`, `undo-2`, `unplug`, `upload`, `user`, `users`, `variable`, `wand-sparkles`, `whole-word`, `workflow`, `wrench`, `x`, `zap`

## Symbol icons

`gui.symbol_icon(kind)` gives the icon and colour for an LSP symbol kind, so
outlines, symbol pickers and completion lists look alike. `kind` is a
`SymbolKind` number (as `textDocument/documentSymbol` returns it) or a name
(`"Class"`, `"EnumMember"`, or a `CompletionItemKind` name such as
`"Snippet"`; case and `_` don't matter). With `{ completion = true }`, a
number is a `CompletionItemKind`.

It returns `icon, hl`: types are `gui.warn`, functions and methods
`gui.info`, fields, variables and constants `gui.ok`, and the rest
`gui.muted`. An unknown kind gets a muted `circle`.

```lua
local icon, hl = gui.symbol_icon(symbol.kind)
items[#items + 1] = { key = id, text = symbol.name, icon = icon, icon_hl = hl, mono = true }
```
