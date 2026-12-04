# Design guide

This is how the parts of the window around the editor look and behave: the
docks, tab strips, status bar, command palette, menus, messages and plugin
widgets. Follow it when you add or change any of them. The editor itself
stays a grid of cells drawn exactly as Neovim says; everything else is a
GUI and should look like one.

The tokens live in `crates/app/src/theme.rs` (`Chrome`, `UiMetrics`, the
radius and spacing constants). Use them instead of literal colours and sizes.

## Principles

1. **Clarity first.** This is a power user's tool. Dense, scannable and
   predictable beats decorative. Never hide information to look clean.
2. **The editor is the content.** Chrome recedes: quieter colours, smaller
   text, hairline borders. The one place with full contrast and the
   editor's font is the editor.
3. **Monospace means "this is text you edit or type".** Code, paths in a
   prompt, the command line, completion words, hashes and positions use the
   editor's font. Labels, titles, buttons, tabs and prose use the UI font.
4. **One accent, used for focus.** The accent says "the keyboard is here" or
   "this is the current one". Don't spend it on decoration.
5. **Follow the colorscheme, but stay readable.** Colours are derived from
   it, with a contrast check, so every theme works without its own GUI
   theme.
6. **Keyboard parity.** Anything you can click has a key, and the keyboard's
   location is always visible. Keys show where the mouse looks: in the
   tooltip of the button, tab or toggle that does the same
   (`tooltip_with_key`; the user's keys for the docks' and widgets'
   commands come from `Host::shortcuts`), and `?` in a dock lists them all.

## Typography

| Use | Font | Size | Weight |
| --- | --- | --- | --- |
| Labels, tabs, buttons, list rows, prose | UI font | `ui.text` (13px) | regular |
| Section headers, palette titles, dock tabs without an icon | UI font | `ui.text` | medium (tabs), semibold (headers) |
| Badges, key hints, sources, counts, status items | UI font, or mono for data | `ui.small` (about 11.5px) | regular or medium |
| Code, paths being typed, command line, completion words, hashes, positions | editor's font (`mono_font()`) | the editor's size or `ui.small` | regular |

- The UI font is the bundled Inter subset, family `Neovim GPUI Sans`
  (`theme::UI_FAMILY`). Users can pick another with `ui_font` and size it
  with `ui_font_size`. Always get it from `editor.ui_font()` or
  `layout.ui_font`, which carries the icon and mono fallbacks; never name a
  family yourself.
- Sentence case everywhere ("Git explorer", "Staged changes"). Capitals
  only for the mode pill, which mirrors Neovim's own words.
- Don't use bold for emphasis in chrome. Use weight medium or semibold for
  headers, and colour (`gui.fg` against `gui.muted`) for hierarchy.

## Sizes and spacing

`UiMetrics` (from `editor.ui_metrics()`) scales with the UI text size and the
zoom, and has two densities. Comfortable is the default;
`density = "compact"` is for people who want more rows.

| Metric | Comfortable | Compact | Used for |
| --- | --- | --- | --- |
| `row` | 24 | 22 | list and tree rows, icon buttons |
| `tab_bar` | 36 | 30 | dock tab bars, buffer tab strips, the tabline |
| `status` | 26 | 24 | the status bar, and status items in either bar |
| `tab_bar - 4` | 32 | 26 | the title bar |
| `popup_row` | 28 | 24 | palette, picker and menu rows |

Spacing is a 4px scale: `SPACE_1` 4, `SPACE_2` 8, `SPACE_3` 12, `SPACE_4` 16.
Inside a row, 6 or 8 between icon and label. Around a panel body, 4. Between
blocks in a feed (the agent panel), 10. Avoid other values unless you're
lining something up with the cell grid.

## Title bar

The window draws its own title bar: on macOS under the traffic lights (the
system bar is made transparent), on Linux with client-side decorations,
where we also draw minimize, maximize and close, the resize edges and the
shadow (`titlebar.rs`), and on Windows, where we draw minimize, maximize
and close but Windows handles their clicks, dragging and double clicks (so
snap layouts work). Where the window manager draws its own frame anyway,
the bar is a toolbar under it.

- It is a second status bar: the same status items, in `left`, `center`
  and `right` zones, placed by the user's [layout](layout.md)
  (`titlebar`). Don't give it controls that exist nowhere else; an item
  there is a shortcut.
- It always shows, since it holds the window's controls. The status bar
  and the docks don't: a dock the layout puts nothing in has no toggle,
  menu item or working shortcut, and a status bar with nothing listed takes
  no room. Never draw an empty dock or bar as a place to put things.
- It uses the status bar's colours (`status_bg`, `status_fg`) and a 1px
  `border` hairline below.
- The free space beside the centre zone drags the window, and a double
  click maximizes it (on macOS, does what the system setting says). Items
  are not drag areas; keep that space free rather than filling the bar.
- The window controls go through Neovim (`confirm qall`), never close the
  window directly.

## Radii

| Constant | px | For |
| --- | --- | --- |
| `RADIUS_SM` | 4 | badges' inner corners, small chips, scrollbar thumbs |
| `RADIUS_ROW` | 5 | selected and hovered rows, buttons, tabs' top corners |
| `RADIUS_POPOVER` | 8 | menus, completion, toasts, tooltips, cards |
| `RADIUS_PALETTE` | 10 | the command palette and the picker |

Pills (the mode, badges, counts) are fully round. Editor cells are never
rounded.

## Surfaces

There are three levels, from back to front.

| Surface | Token | What sits on it |
| --- | --- | --- |
| Base | `editor_bg` | the editor, the active buffer tab, code blocks |
| Side | `panel_bg` | docks, tab strips, the status bar |
| Raised | `raised_bg` + `border_strong` hairline + `popover_shadow` | palettes, menus, completion, toasts, tooltips, text fields, cards |

- Surfaces are separated by a 1px `border` hairline, never by a thick bar
  or a box-drawing character.
- Only raised surfaces get a shadow (`elements::popover_shadow`, or
  `shadow: Some(chrome.shadow)` on a renderer `Item::Panel`).
- Plugins pick a surface with a container's `surface`: `"raised"` (a card),
  `"outline"` (a bordered box on the panel) or `"sunken"` (a well in the
  editor's background, for output and code).

## Colour

### Where colours come from

`Chrome::from_ui` derives every token from a few highlight groups that are
safe to use:

- `Normal` (foreground and background), `NormalFloat` (background),
  `Visual`, `CursorLine` and `Search` or `IncSearch` (backgrounds), which
  a colorscheme designs to sit together;
- foreground-only accents: `Function` (the accent), `Comment` (muted),
  diagnostics (`DiagnosticOk/Warn/Error/Info`) and `Added`/`Changed`/`Removed`.

**Never take a group's foreground without its own background.** Groups such
as `TabLineSel`, `StatusLine` or `PmenuSel` pair a foreground with a
background the GUI doesn't draw, and in some schemes (tokyonight's
`TabLineSel`) the foreground is invisible on anything else. If you need a
new colour, derive it in `Chrome::derive` with `mix`, then pass text through
`readable(fg, bg, min)`.

### Contrast

- Body text: 7:1 on its surface (`panel_fg`).
- Muted text: 4.5:1 (`muted`). That's the floor for anything you need to read.
- Icons, accents and status colours: 3:1.
- Text on a filled colour (a pill, a primary button): `on_color(bg, chrome)`.
- Text from Neovim shown in chrome (status items, messages): pass it through
  `readable(…, status_bg, 4.5)` like `workspace::chunks_text` does.

`theme.rs` tests the contrast of the derived tokens in several schemes. Add
the scheme to those tests if you change the derivation.

### Tokens

| Token | Use |
| --- | --- |
| `panel_fg` | labels and text in chrome |
| `muted` | secondary text: descriptions, hints, inactive tabs, empty states |
| `accent` | focus and "current": active tab underline, focused selection edge, mode pill, primary button, drop indicator, cursor in the palette |
| `on_accent` | text on the accent |
| `selection_bg` / `selection_fg` | the selected row where the keyboard is |
| `selection_inactive_bg` | the selected row elsewhere |
| `selection_muted`, `selection_inactive_muted` | `muted` text (a row's `desc`, `gui.muted` chunks) on a selected row; every other colour in a selected row's text is also kept at 4.5:1 on the fill (`elements::styled_on`) |
| `hover_bg` | rows and buttons under the mouse |
| `current_bg` | the current item's row (`model:set_current`): the accent mixed into the panel, at least 1.12:1 from it and 1.2:1 from the selection |
| `badge_bg` | chips, inline code, neutral badges, key hints: from the raised surface toward the text in a dark scheme, from the panel in a light one, at least 1.15:1 from the panel |
| `match_bg` / `match_fg` | the matched part of a row's text (`gui.match`): `Search`'s background (or `IncSearch`'s, else `Visual` pushed toward the accent), kept 1.3:1 from the panel and 1.5:1 from the selection, with text at 4.5:1 on it |
| `border`, `border_strong` | hairlines between surfaces, around raised surfaces |
| `ok`, `warn`, `error`, `info` | status and severity |
| `added`, `changed`, `removed` | version control |

Lua widgets name these as `gui.*` highlight "groups" (see
[Colours and icons](api/colours-and-icons.md)): `gui.fg`, `gui.muted`, `gui.accent`,
`gui.ok`, `gui.warn`, `gui.error`, `gui.info`, `gui.added`, `gui.changed`,
`gui.removed`, `gui.primary` for the main button, and `gui.match` for the
matched part of a text (a fill, not a colour). Use real highlight
groups (`Special`, `Number`, a file type's icon colour) only for content
that's syntax, not for UI meaning.

## Focus and state

The keyboard's location must always be visible.

- **Focused dock:** its active tab's 2px underline is `accent`, and the
  selected row is `selection_bg` with an `accent_line` edge. An unfocused dock
  has a `border_strong` underline and an `selection_inactive_bg` row.
- **Current split:** its active buffer tab has a 2px `accent` top edge.
- **Current tab page:** with buffer tabs on, Neovim's tab pages are
  pills in the `tabpages` item (shown only when there are two or more), the
  current one on `selection_bg`; there is never a row of tabs above the
  buffer tabs. With `tabs = false`, the tabline is back and the current tab
  page has the accent top edge.
- **Text fields:** `border_strong` hairline, `accent` when focused (Insert
  mode), with a 2px `accent` bar cursor. In Normal mode, the field the
  keyboard is on looks like a focused selected row (`selection_bg`,
  `selection_fg`, `accent_line` hairline) with a block cursor (`accent` at
  half alpha, under the text) on the character at the cursor. The mode's
  name is the status bar's mode item, never text in the panel.
- **Other Normal-mode stops** (`dock/mode.rs`): a toggle button or a select
  the keyboard is on gets a 1px `accent` edge, the "keyboard is here" of a
  focused field, and a toggle that's off also gets `hover_bg`. They don't
  take the selected row's fill, since on a toggle that fill already means
  "on". A checkbox, which is a row, takes the selected row's look
  (`selection_bg`, `selection_fg`, `accent_line` hairline; a checked box
  gets a `selection_fg` edge so it stays visible on the fill). An entry of
  a scrolling column (an Agent message) gets the selected row's fill and
  `accent_line` hairline behind it, reaching 2px into the column's
  padding. In each case the edge takes the padding's place, so nothing
  moves when the keyboard arrives.
- **A dock's find field** (`/` in a list): a text field across the bottom
  of the dock, inset like the rows, with a `muted` `/` before the text, both
  in the editor's font (it's typed, like the command line). When no row
  has the text its edge turns `warn` and "No match" shows at its right in
  `warn`, in the UI font at `small`; the selection doesn't move.
- **Current item** (`model:set_current`: the symbol under the cursor, the
  paused frame): the row is on `current_bg`, a tint of the accent, with a
  3px `accent` left edge that is part of the row's rounded shape (a left
  border, so it follows the corners), not a mark in the gutter. It's the
  "this is the current one" use of the accent, separate from the
  selection's fill and hairline (where the keyboard is) and from hover
  (`current_bg` stays under the pointer, a step toward the text). On a
  selected row the selection's fill wins and the thick accent edge stays
  (with a focused selection, its whole hairline is the accent). The
  padding gives back what the edges take, so the text doesn't move when a
  row becomes selected or current. Text on it is kept readable like on a
  selection.
- **Hover:** `hover_bg`, never a change of text colour alone.
- **Disabled:** `muted` text, no hover.
- **Busy:** a spinner and a muted "Working…", not a blocking overlay.
  Spinners and pulsing dots (`elements::spinner`, `elements::pulsing_dot`)
  are SVGs animated in the scene (`with_timed_transformation`, capped at
  `SCENE_ANIMATION_FPS`), so they don't draw their view, or with it the
  editor, again every frame. Don't loop a `with_animation` for something
  that can stay on screen for minutes (a language server indexing).
- **Empty:** a muted icon and one sentence that says what to do next
  ("No changes", "Open a folder to see its files"), centred, wrapped lines
  included (a column with `align = "center"` centres its text).

## Icons

- The chrome's icons are SVGs from [Lucide](https://lucide.dev), bundled by
  `scripts/build-icons.py` (stroke 1.75) and named by their Lucide name:
  `chevron-down`, `chevron-right`, `x`, `plus`, `circle-x` (error),
  `triangle-alert` (warning), `info`, `circle-help` (question), `file`,
  `folder`, and so on. The list in the script is the whole set; add to it
  when you need a new one rather than reaching for a font glyph.
- Draw them with `elements::icon_view`/`icon_sized` (or `icon_hover` when the
  colour changes on hover: SVGs don't inherit the text colour), and in the
  renderer with `Builder::icon`, which paints an `Item::Icon`.
- Plugins name the same icons (`icon = "folder"`). A string that isn't a
  bundled name is drawn as a Nerd Font glyph, which is still right for file
  type icons (devicons), and those keep their own colours.
- Glyphs are drawn in the icon font by name (`elements::glyph`, `ui_line`'s
  icon runs). Never rely on the UI font's fallbacks for them: macOS's
  fallback cascade can't see fonts the app loads itself. For the same reason
  icons go in `icon` props, not inside text.
- Icons are `ui.icon` big (14px for chevrons and close buttons), `muted`
  unless they carry state, and sit 6 to 8px from their label.
- An icon-only button needs a `tooltip`.

## Floating windows

A float's text is Neovim's cells and stays as Neovim draws it. The GUI owns
the frame (`renderer/floats.rs`):

- Every float sits on a raised card: `RADIUS_POPOVER`, a hairline mixed from
  the float's own background, and the popover shadow. A float without a
  border gets 4px of padding in its background colour.
- A border drawn in box characters, inside the float or as a separate
  window behind it (plenary, Telescope), is hidden. The card's edge runs
  through the middle of the border cells, and a title in the top edge moves
  into a header in the UI font (`ui.small`, semibold). A title with its own
  background becomes a badge in its colours; otherwise its colour is made
  readable on the card.
- Floats of the same z-index that touch share one card, with hairlines
  between the parts, so a picker reads as one thing.
- The keyboard's float shows it: the card's edge is the accent (or, in a
  shared card, the part's title is), and a shared card dims the editor
  behind it.
- Floats narrower than 4 cells (scrollbars, markers) get no card.
- A float whose cells blend ('winblend', or a highlight's `blend`) gets no
  card either: an opaque card would hide what the float lets through. It's
  composed the way Neovim composes it (`renderer/blend.rs`): a blank cell
  is a translucent rectangle of its background, so the text under it shows
  through, dimmed (lazy.nvim's backdrop dims the editor this way); a cell
  with text hides the text under it and gets the mix of the two
  backgrounds, opaque. The text itself keeps its own colour. Nothing here
  runs for a float without blended cells.
- Hover docs, signature help and diagnostics (anything opened with
  `vim.lsp.util.open_floating_preview`) are prose next to the code, so their
  cells are drawn smaller than the editor's (`hover.font_scale`, 0.85 by
  default) and Neovim's border is turned off in favour of the card. The card
  keeps the edge Neovim anchored the float by: a hover above the cursor sits
  right above it. Clicks, the cursor and scrolling use the smaller cells
  (`renderer/hover.rs`'s `GridBox`); anything mapping pixels to a grid's
  cells must go through it.
- The completion docs float (the selected item's `info`, with `popup` in
  'completeopt') is prose too and gets the same smaller font. Neovim only
  places that float beside a menu it draws itself, so the GUI tells it where
  the native menu is (`nvim_ui_pum_set_bounds`, in global-grid cells rounded
  outward, so the float can't overlap the menu) and `neovim_gpui.pum` opens
  the float: on the menu's right, or its left when there's more room there,
  level with the menu's top (its bottom when the menu opens above the
  cursor), as markdown. It never takes the keyboard; the wheel scrolls it.
- `vim.g.neovim_gpui = { floats = false }` turns all of this off.

## Components

- **Dock tab bar:** `tab_bar` tall, one icon per widget with its title in a
  tooltip, so more tabs fit; a widget with no icon shows its title in
  medium weight instead. Inactive tabs are `tab_fg`, the active one
  `tab_active_fg` with an underline (see Focus). Give every widget an
  `icon`.
- **Docks in a small window:** the editor keeps at least 32 columns and 8
  rows (plus its tab strip). Side bars that don't fit at their sizes shrink
  in proportion, down to `MIN_DOCK_SIZE` (120); below that the right one is
  left out, then the left; the bottom panel shrinks to the room left, then
  is left out. This is only how they're drawn: the saved sizes and open
  states don't change, so the docks come back as they were when the window
  grows, and nothing is ever cut off at the window's edge. Focus in a dock
  that's left out goes to the editor. Dragging a dock's edge stops where the
  editor would get smaller than its minimum.
- **Splits (`gui.split`):** two panes and a 1px `border` divider in a 5px
  grab area with the resize cursor; the line turns `accent` under the
  pointer and while dragged (2px), like a dock's edge. Side by side from
  `min_width` (560), stacked below it, so a widget reads the same in a side
  bar and in the bottom panel. No padding of their own: the panes' content
  brings it.
- **Fitted lists (`max_rows`):** as tall as their rows, then scrolling; the
  empty state is one `row` tall, `muted`. Use them for several short lists
  in a column, so there are no gaps between them.
- **Tables (`gui.table`):** a list's rows with their cells in columns
  `COLUMN_GAP` (12) apart, under a `row`-tall header in `ui.small`,
  medium weight, `muted`, with a `border` hairline below. A sortable
  header turns `panel_fg` under the pointer; the sorted column has a 12px
  `chevron-up`/`chevron-down` after its label. The edge between two
  columns is a 6px grab area with the resize cursor whose 1px line turns
  `accent` under the pointer. Cells cut off with an ellipsis; numbers are
  right-aligned (`align = "end"`). Room for every row action is kept at
  the end of each row and the header, so the columns line up.
- **Dragging rows (`on_move`):** the dragged row's label follows the
  pointer (`DragGhost`), and the row under it gets a 2px `accent` edge on
  the side the row will go in on.
- **Progress bars:** a 4px `badge_bg` track, fully round, with the done
  part in the accent (as busy rows' spinners are) or the bar's `hl`. Work
  of unknown length is a third-wide segment moving across. A label sits
  above in `ui.text`, the percent at its right in `muted` `ui.small`.
- **Checkboxes:** a 14px box with a 3px radius, on `raised_bg` with a
  `border_strong` hairline; checked, it's `selection_bg` with a
  `selection_fg` check, like a toggle button that's on (never the
  accent). The label and its `muted` `ui.small` description are part of
  the click target, which gets `hover_bg`.
- **Dock tab badges:** at the top right of a widget's tab icon: a count in
  a round pill (`ui.small × 0.85`, semibold) on `badge_bg`, or a 6px dot
  in `panel_fg`; with a `badge_hl`, its colour (the pill at 16% behind
  it, as coloured badges are).
- **Status item menus:** a right-click on an item with a `menu` opens the
  docks' context menu at the pointer.
- **List and tree rows:** `row` tall, rounded selection inset 4px from the
  edges, indent guides as hairlines, Lucide chevrons, `desc` in
  `muted`, badges at the right in `ui.small`. A `busy` row shows the
  accent spinner in place of its icon. Row actions are `row - 4` square
  icon buttons (14px icons) before the badge, `muted` (`selection_fg` on a
  focused selection) with `hover_bg`. They show on the hovered and the
  selected row only, and keep their space while hidden so the text doesn't
  move under the pointer. Each has a tooltip with its key. An item's text
  can be `mono` (symbols, keys, code; the `desc` stays in the UI font);
  text cut at the dock's edge ends in an ellipsis in either font (GPUI
  measures truncation in the container's font, so text with mono runs is
  laid out in a mono container with the UI runs overridden back), and
  a `wrap` row grows to fit its text: lines `ui.text × 1.25` tall, padded
  so the first line sits where a one-line row's text does, with the icon,
  chevron, actions and badge beside the first line and the `desc` running
  on in the same paragraph. Matched text (`gui.match`) is on `match_bg`;
  struck text (`strike`) keeps its colour.
- **Symbol icons:** LSP kinds use `gui.symbol_icon`'s Lucide icons, in
  `warn` for types, `info` for callables, `ok` for fields, variables and
  constants, `muted` for the rest, so outlines and symbol lists match.
- **Section headers:** `row + 4` tall, semibold, a chevron, actions on the
  right shown as icon buttons.
- **Buttons:** icon-only buttons are a `row`-sized square, `muted`, with
  `hover_bg`. Text buttons are raised with a `border_strong` hairline.
  `gui.primary` is filled with the accent: use it for at most one button in
  a group, for the action the user most likely wants.
- **Toggle buttons** (`pressed = true`): on `selection_bg` with a
  `border_strong` hairline and `selection_fg` text and icon, so "on" reads
  as selected. Never show a toggle's state with the accent, which is for focus.
- **Tooltips:** raised, `ui.text` in the UI font. GPUI draws them as views of
  their own that inherit nothing, so `elements::Tooltip` takes the window's
  font from `set_tooltip_font` (the workspace sets it as it draws); always
  build them with `elements::tooltip`/`tooltip_with_key`.
- **Key hints:** a button or select with a `key` shows it after its tooltip
  text, in a `badge_bg` chip in `muted` (`elements::key_label` turns
  Neovim's notation into symbols: ⏎, ⎋, ⌃R or Ctrl+R; typed characters
  keep their case, since `s` and `S` differ, and sequences read `gt`,
  `Ctrl+W l`). Keys are drawn with `theme::key_features()`, the UI font's
  `l` with a tail, so `l` doesn't read as `I`.
  A text button with `show_key` also shows its key after the label, in
  `ui.small` and `muted` (on a primary button, the label's colour faded
  toward the accent), like a menu row's key. Use it only for keys that
  work while the keyboard is in a prompt (the agent's Allow and Reject),
  where hover and `?` are out of reach.
- **Selects:** a dropdown is a text button (raised, `border_strong`
  hairline) with the current choice and a `muted` chevron; its menu is a
  context menu with the current choice checked in the accent. A segmented
  control is a `badge_bg` track, `row` tall, with `ui.small` segments; the
  chosen one is raised with a `border_strong` hairline and medium weight,
  the others `muted` with `hover_bg`.
- **Badges:** fully round pills in `ui.small`. A coloured badge uses its
  colour at 16% opacity behind the coloured text. Badges (and list rows'
  badges) can hold icons, `ui.small + 2` big, and status dots, 7px filled
  circles, each in its chunk's token colour. Use them instead of `●` or
  `★` characters, whose size and baseline depend on the font.
- **Context menus:** raised, `popup_row` rows, an icon column when any
  entry has an icon (or a check), key hints right-aligned in `muted`
  `ui.small`, disabled entries `muted` without hover, and a
  `border_strong` hairline between groups (`border` hardly shows on the
  raised surface). They take the keyboard while open: the keyboard's
  entry is on `selection_bg`. Build them with `context_menu::ContextMenu`
  (on `elements::menu_panel`, `menu_row`, `menu_separator`) and take their
  keys with `context_menu::MenuState::key` (on `menu_step`), so they all
  look and move alike: j/k, the arrows, Ctrl+N/P and Tab/Shift+Tab move
  (wrapping, skipping separators and disabled entries), gg/G and
  Home/End jump, Enter or Space picks (nothing, with no entry selected),
  Esc, Ctrl+[, Ctrl+C or q closes, and any other key closes the menu and goes on
  to where the keyboard was. A menu that takes the keyboard gives it back
  there when it closes. Every menu is capped to the window and scrolls
  (below).
- **A strip with more tabs than fit** fades (`tabbar_bg` to clear, 24px)
  where tabs run under an edge, and ends in an overflow button: the count
  of tabs out of view and a chevron, on `tabbar_bg`, which lists the
  split's tabs as a context menu with the active one checked. It's
  measured from the strip's scroll as last drawn, and drawn again if that
  was stale. A tab brought into view (a new current tab) stops clear of
  the fades and the button, so its name and close button show whole,
  the last tab too (the strip scrolls a button and a fade past it).
- **Any context menu taller than the window** (a list of 100 tabs) is
  capped at the room on the taller side of where it opens, less
  `SPACE_2` (`elements::menu_max_height`), and scrolls: with the wheel,
  and with the keyboard, which keeps its entry in view. It opens scrolled
  to its keyboard entry (the active tab).
- **A buffer tab's menu** (right-click) is one of these too, drawn by the
  workspace (`Workspace::tab_menu_element`): it takes the keyboard while
  open, hands it back to the editor when it closes, and the tab's tooltip
  stays hidden under it. Entries that can't apply are left out rather
  than disabled (no path to copy for a buffer with no file, no reveal
  without the file tree).
- **Neovim's mouse menu** (`'mousemodel'` `popup`, `:popup`) is one of
  these context menus. Neovim draws it itself even with `ext_popupmenu`,
  into a float grid of no window, and waits in a loop for a key or click
  on it; `UiState::mouse_menu` reads the entries back from that grid
  (blank rows are separators; Neovim has already run `MenuPopup` and left
  out entries that are disabled or not for the mode, so LSP's and the
  user's `PopUp` entries just show up). The grid isn't drawn: the editor
  shows the menu where Neovim placed it, and answers Neovim's loop with a
  click on the chosen entry's row of the grid, or `<Esc>`. Neovim's grid
  is only as tall as the screen allows and never scrolls, so a
  `MenuPopup` autocmd sends the GUI all the `PopUp` menu's entries as
  Neovim is about to show it, and the menu lists them all; one past the
  grid is picked by moving Neovim's selection to it with keys (#253).
  When the list might not match (a `MenuPopup` handler added after ours,
  a submenu), none is sent and the menu shows the grid's rows alone. A
  click off the menu closes it and goes no further, except a right click,
  which opens it again there; letting go of the right button on an entry
  picks it, as in Neovim.
- **Logs:** a process's output on the sunken surface (`editor_bg`, `border`
  hairline, 6px radius and padding), in the editor's font at `ui.small`,
  one line per row with no wrapping (it scrolls sideways). ANSI colours are
  the colorscheme's terminal colours, or `muted`, `error`, `ok`, `warn`,
  `info` and mixes of them where it has none, always passed through
  `readable(…, editor_bg, 4.5)`. Bold is bold; dim mixes toward the
  background. Source locations underline under the pointer, which turns
  into a hand; elsewhere it's a text cursor. A selection is on
  `selection_bg` (`selection_inactive_bg` while the dock doesn't have
  focus), with its text passed through `readable` against that.
- **Buffer tabs:** a `tab_bar`-tall strip above each split, `ui.small` text,
  on `tabbar_bg`. The GUI makes the room by moving windows down
  (`renderer/strips.rs`); Neovim's winbar is left to the user. Splits that
  start on the same row share a band, so their strips and edges line up
  across columns (a shorter column ends with a strip's worth of blank
  editor background). Anything placed on the editor's cells goes through
  `GridBox` (`at`, `cell_at`) so it follows the shift; never convert rows
  to pixels with the cell height alone. When the number of bands changes
  the editor keeps the last frame until Neovim has laid out again, so no
  frame is drawn without room for a strip. The active tab is on
  `editor_bg` and joins the buffer; unsaved shows a dot that turns into a
  close button on hover, and a buffer whose `'busy'` is set shows the dot
  pulsing. Every split gets its strip, tabs or not: a
  window whose buffer gets no tab (the quickfix or location list, a
  prompt, or a side panel a plugin opened as a split: a known filetype
  such as NvimTree, or a scratch buffer in a fixed-width window) shows a
  title in its place ("Quickfix list", then the command
  that filled it in `muted`), drawn like an active tab with the accent
  while it's the current split, but with no close button and no drag; a
  click only moves the cursor there. A plugin's stand-in (diffview's empty
  side) gets an empty strip. Don't drop the band for tab-less windows: the
  GUI learns which windows have tabs from Lua only after Neovim has laid
  them out, so leaving room depending on it would lay the grid out twice
  (and shift the splits' heights) every time such a window opens. The strips sit between the windows and everything
  that floats: the editor paints its windows, the strips go over them, and
  the floating layer (floats and their cards, messages, the command
  palette, the completion menu, the cursor) is painted after the strips
  (`editor::floating_layer`). Where a float covers a strip it also takes
  the mouse there, so a click on it goes to Neovim, not to a tab.
- **Status bar:** `status` tall on `panel_bg`. The mode is a pill in the mode's
  colour; recording adds a red dot. Data items (position, search count,
  pending keys) are `ui.small` mono; the ruler's padding is cut to two
  spaces, so it doesn't leave a hole between position and percentage. Plugins' items are UI font, and their text can hold icons and dots
  like a badge's (`ui.small + 2` icons, 7px dots, each in its token). A busy
  item shows the accent spinner in its icon's place (the icon's width, so
  the text doesn't move).
  Progress messages (`nvim_echo` with `kind = "progress"`, and language
  servers' progress) share one busy item at the right, never a message
  card each: the newest task, capped at 60 characters, then "(+N)".
- **Message line:** what Neovim says on its message line (the mode, or a
  panel's while it has the keyboard, as the `mode` item;
  "recording @q", pending keys, the search count) when the layout lists no
  `mode`, `showcmd` or `search` item for it. The mode is a pill in its colour
  like the status bar's, recording gets the red dot, the pending keys are
  mono `panel_fg` and the search count mono `muted`. Where it goes:
  - With 'cmdheight' 1 or more, in the last row of Neovim's message area
    (empty with `ext_messages`), flat on the editor background, a column in.
  - With 'cmdheight' 0, a raised strip (`RADIUS_POPOVER`) one editor row
    tall, `MARGIN` from the left, floating over the windows rather than
    taking a row: in the last row above the bottom statusline (never over
    it, since a statusline plugin shows its own mode at its left end), or
    the grid's last row without one. It never straddles two rows. While the
    cursor's line is on its row, at any column (any of the line's rows when
    it wraps), or a float's card is under it, it moves to the bottom right
    of the lowest row above that's clear of the cursor's line, the floats
    and the plugins' notifications, so it never hides the cursor, the line
    being edited or a float.

  Wherever a toast or a notification card would cover it, in either case,
  that stack starts just above it instead (`SPACE_1` up), as it does above
  the statusline. Clicks go through it. With nothing to say (Normal mode, nothing pending)
  it isn't drawn.
- **Command palette:** a raised panel at least 560px wide near the top, a
  label chip ("Command", "Search", a short prompt), the typed text in mono
  with a bar cursor in the accent. Its completions sit directly under it,
  with file and folder icons for paths. It must not hide what the command
  is about: the spot to keep clear is the current match (Neovim highlights
  it with `IncSearch` while searching and while `:s///c` asks about it), or
  else the cursor's cell. When the palette, with its completions, would
  cover that spot, it moves to the bottom of the editor (completions then
  above it), and back to the top only when the bottom covers the spot and
  the top doesn't. It never moves while it covers nothing, so it doesn't
  jump as you type; each command line starts at the top. A prompt longer
  than the chip goes on its own line above the input (the chip then says
  "Input"). A prompt with several lines shows the lines before its last
  above the input, wrapped like a confirm question, and only its last line
  becomes the chip or the line above. A prompt that asks for one key (`confirm()`, `:s///c`) shows its
  question above the input, a "Confirm" chip, and its choices as a footer
  of key hints: the key in a `badge_bg` chip, its name in `muted` (the
  default choice in `panel_fg`).
- **Completion menu:** raised, kind icons in a coloured column, the word in
  mono, the kind or source right-aligned in `muted`. The selected item's
  docs sit in a float beside it (see "Floating windows"). 'pumblend'
  makes the panel and the selection translucent (by that percentage) and
  drops the shadow, which would darken what shows through; the text stays
  opaque. The command-line completion list does the same.
- **Picker (`vim.ui.select`/`input`):** like the palette, with a footer of key
  hints ("↑↓ move", "⏎ pick", "Esc cancel", each key in a `badge_bg` chip
  like a confirm prompt's) and a count. What's typed for `input()` is in
  the editor's font (a name, a path); a `select()` filter is in the UI font,
  like the rows it matches. A row can have a `muted` `ui.icon` icon before
  its text and a `muted` `ui.small` detail after it (a folder's path, a
  shortcut; `selection_muted` on the selected row), cut off with an
  ellipsis before the text is. A removable row shows a 14px `muted` `x`
  at its right end in a 20px `hover_bg` button while it's selected or
  hovered (so the keyboard's row always shows it), and the footer adds the
  keys a picker has beyond the usual ("Ctrl+⏎ new window", "Shift+Del
  remove"). A pinned row (an action like "Open Folder…") goes first in the
  list and stays, after the matches, whatever is typed.
- **Messages:** toasts at the bottom right, raised, with a severity
  icon, `×N` for repeats, and a note when lines are cut off ("… 101 more
  lines, press g< to see them": `g<` shows the whole of the last
  command's output, including `:!` and `:echo` output, which `:messages`
  doesn't keep). Like everything in the bottom-right corner, they stack
  up from `MARGIN` above the bottom edge, or `SPACE_1` above the
  statusline under the windows when there's one (the global one, or the
  bottom window's, where the grid draws it, below the buffer tab
  strips), never over it: a statusline plugin shows the position,
  filetype and encoding at its right end. They go after a few seconds,
  except what a command typed on the command line printed (`:ls`,
  `:echo`, `:!cmd`, or several lines of anything), which stays until the
  next key, like Neovim's message area. Repeats and joined output still
  merge though Neovim (0.12 on) gives every message an id: only an id
  that matches a message still shown replaces it. `:messages` and `g<`
  show a raised panel titled "Messages", at most 7/10 of the editor tall,
  opening at the end of the output. When it doesn't all fit, a `muted`
  `ui.small` note over the rows says how many lines are above ("… 46
  earlier lines: k, Ctrl+U or the wheel", which teaches the keys in
  place) or, at the top, below; j/k, Ctrl+D/Ctrl+U and the wheel scroll
  it then, and any other key closes it. A panel that fits doesn't scroll:
  every key closes it and does what it would have done.
- **Notifications (`gui.notify`):** 380px cards at the bottom right (above
  the bottom statusline, and the message line where they'd cover it, as
  for messages), under Neovim's messages (which
  move up to make room), raised with
  `border_strong` and the popover shadow: a severity icon for warnings and
  errors, the text, a `muted` × to close, and the buttons right-aligned
  below. The first button is filled with the accent and the others are
  raised text buttons, so there's one obvious choice.
- **Markdown:** UI font for prose, semibold headings at most 1.3× the text
  size, code blocks in mono on `editor_bg` with a hairline.
  - Inline code in mono, `panel_fg` on a `badge_bg` fill (which stays
    visible on the panel in light schemes too); `<kbd>` the same fill in
    the UI font, medium weight.
  - Links `accent`, underlined; footnote references `accent` without the
    underline. Footnotes sit at the end under a `border` hairline, in the
    small size, numbered in `muted`.
  - `<details>`: a `chevron-right`/`chevron-down` icon (`muted`, `ui.icon`)
    and the summary in medium weight; the row is `hover_bg` under the mouse
    (`RADIUS_SM`), and what it opens is indented by the icon's width.
  - Tables: UI font, a `border` hairline round the table (6px radius) and
    between rows and columns, cells padded 8 by 4, the header row `muted`
    in medium weight (no fill). Cells don't wrap: a wide table scrolls
    sideways, and fades out (28px, to `panel_bg`) on each side that has
    more, so it's clear there's more.
  - Task items: a `square` icon (`muted`) or `square-check` (`ok`), `ui.icon`
    big, in the bullet's place.
  - Images at their own size, never wider than the text; one that can't be
    read is a `muted` file icon with its alt text and path.
  - A markdown that scrolls by itself (`scroll = true`) has `SPACE_2` of
    padding, and `scroll_to_line` puts its block `SPACE_2` below the top
    (as do `#anchors` and footnote references). With the panel focused and
    no list to drive, j/k, Ctrl+D/U and gg/G scroll it.

## Writing

- Say what something does in plain words: "Open a folder to see its files", not
  "No widgets".
- Sentence case, no trailing full stop on labels, buttons or tooltips.
- Key hints use symbols for keys (⏎, ⎋, ↑↓, ⌘ on macOS) and words for
  actions.
- Error messages say what failed and, where there is one, what to do.
- Messages say where they come from: send them through
  `gui.message(source, msg, level)` (`require("gpui.message")` in a
  bundled plugin), never bare `vim.notify`. The source is the panel's
  title ("Terminal", "Undo history"), or "neovim-gpui" for the app
  itself, and a usage error follows it: "Terminal: usage: :Terminal …".

## Checklist for a change to the chrome

1. Colours come from `Chrome` tokens (or `gui.*` in Lua), sizes from
   `UiMetrics`, radii and spacing from the constants. No new literal colours.
2. Screenshot it in at least **tokyonight** (dark), **tokyonight-day**
   (light) and Neovim's **default** scheme. Check that text is readable and
   that the focused thing is obvious in each.
3. Check it at `density = "compact"` and zoomed in (Zoom In in the menu, ⌘= on macOS).
4. Check focus: with the keyboard in the editor, in a dock, and in a
   popup, can you tell where it is?
5. Check empty, busy and error states.
6. If you add a token or derivation, add it to the contrast tests in
   `theme.rs` and to this guide.
