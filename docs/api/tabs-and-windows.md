# Buffer tabs, windows and prompts

## Buffer tabs

Each split has a strip of tabs for the buffers opened in it, drawn above
the window in room the GUI makes for it (the winbar stays free for your own
use). Opening a file adds a tab after the active one; closing
the last tab of a split closes the split. Drag a tab to reorder it, onto
another split's strip or middle to move it there, or onto a split's edge to
split it. Opening a file in a new window (`:tabnew`, `:vnew`, then
`:edit`) replaces the empty buffer the window started with, rather than
leaving an empty tab beside it.

`neovim-gpui a.rs b.rs` opens a tab for each file in the first window.
`:mksession` keeps each split's tabs: the app appends a few lines to the
session file that put them back when you load it in the app (`-S` or
`:source`), skipping files that are gone, and that do nothing in plain
Neovim. Your own `<session>x.vim` is left alone.

A tab is named after its file, with the folder added where two different
buffers would read the same (one buffer open in two splits doesn't count).
Buffers of `scheme://` URLs are named after the last part of their path
(or their filetype), never the raw URL, which stays in the tooltip:
fugitive's and diffview's views of a file in git show the file's name and
the revision (`menu.rs  index`, `menu.rs  37fa250`), and
fugitive's status is `Git`. A terminal's tab shows the title its program
set, or else its command (`sh`, `lazygit`; `env` and `NAME=value` before
it are skipped), with toggleterm's number after it (`sh #1`). Two that
read the same get their folder, or their pid when that's the same too.
The quickfix list, prompts, side panels and
plugins' placeholder buffers (an empty, unnamed, unlisted scratch buffer, or
`diffview://null`) get no tab. Their split keeps its strip, so it lines up
with its neighbours: the quickfix and location lists show a title there
("Quickfix list" and the list's title, such as `:vimgrep /x/ *.rs`),
prompts their buffer's name, and side panels what they are ("Files",
"Changed files", "Undo tree"); a click on it moves the cursor there. A
side panel is a known filetype (NvimTree, neo-tree, DiffviewFiles,
undotree, aerial, Outline, Trouble, ...) or a scratch buffer in a window
with a fixed width or height; set `b:neovim_gpui_tabs` to `false` or
`true` to decide for a buffer.

Buffers `:ls` leaves out keep their tab only while they're shown: an
unlisted buffer (a help page, netrw's listing, an explorer's view of a
folder) loses it once no window shows it, and a folder's own buffer
(`neovim-gpui .`, `:edit src/`) once something, such as netrw, takes its
place in the window. Shown again, they get a tab again.

The window title follows the same names. A file shows its name and folder
(`main.rs — ~/proj/src`). A terminal or a `scheme://` buffer shows what its
tab says, with the revision if there is one, and then the folder of what it
stands for on disk, when that exists: oil's folder (`app — ~/proj/crates`),
the work-tree file behind a fugitive or diffview revision
(`menu.rs (index) — ~/proj/src`), a terminal's own folder (`sh — ~/proj`).
Otherwise it shows the working folder: fugitive's status (`Git — ~/proj`),
and the quickfix list and side panels, which show their strip's title
(`Quickfix list (References) — ~/proj`, `Changed files — ~/proj`).
`tabs.name(buf, win)` gives the name and `tabs.path(buf)` the path on disk.

When a split has more tabs than fit, its strip scrolls (the wheel, or
the active tab is brought into view), fades where tabs run under its
edges, and ends in a button that says how many are out of view; click it
for a list of the split's tabs.

Right-click a tab for its menu: close it, the others, the ones to its
right or the saved ones, show it in a split to the right or below as well,
copy its path, or reveal it in the file tree. Up, Down and Enter work it
from the keyboard.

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
what the drags do. The menu's entries are `tabs.close_others(buf, win)`,
`tabs.close_right(buf, win)`, `tabs.close_saved(win)`,
`tabs.split_copy(buf, win, "right"|"below")`, `tabs.copy_path(buf,
relative)` and `tabs.reveal(buf, win)`. A buffer whose last tab closes is deleted, unless
`vim.g.neovim_gpui = { tabs_close = "hide" }`. Turn the tabs off with
`vim.g.neovim_gpui = { tabs = false }`.

## Tab pages

With buffer tabs on, there's no tab bar above them for Neovim's tab pages.
Tab pages still work (`:tabnew`, `gt`, `:tabclose`, and plugins such as
diffview that open their own), and when there are two or more the
`tabpages` item lists them, wherever your [layout](../layout.md) puts it
(with no layout, at the left of the title bar):
click one to switch to it, middle-click to close
it, or drop a buffer tab on one to move the tab there
(`tabs.to_tabpage(buf, from_win, tabnr)` does the same). A tab page is
named after the file it shows, as its tab is (`menu.rs (37fa250)` for a
revision), with the folder where two would read the same: the
file in its current window, or if that's a side panel (a `nofile` buffer,
such as diffview's file list), the first file in it. A tab page that sets
`t:neovim_gpui_label` is called that instead (then call `tabs.refresh()`). If you'd rather
`gt` moved between buffer tabs, map it to `tabs.next`. With
`tabs = false`, the tabline shows the tab pages as before.

## Normal windows

A panel that opens a file or reads the cursor wants one of the editor's own
Neovim windows, not a float (a picker's prompt, a hover) or an external
window (a terminal or other buffer a widget shows in a dock).
`gui.is_normal_win(win)` is true for a valid window that is neither.
`gui.normal_win(tab)` is the one to act on in tab page `tab` (the current
one when nil or 0): the current window if it's normal, else the normal
window last entered in that tab, else the tab's first; nil if the tab has
none.

```lua
local win = gui.normal_win() or vim.api.nvim_get_current_win()
vim.api.nvim_win_call(win, function() gui.edit_file(path) end)
```

`gui.edit_file(path)` shows a file in the current window as `:edit` does,
but when the window already shows it, it leaves it as it is, and when the
file is loaded in another buffer, it switches with `:buffer`. A plain
`:edit` of the file being edited reloads it, and refuses with E37 when it
has unsaved changes. Like `:edit`, it raises an error when it can't.

## Other windows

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

`gui.recent_folders()` is the list of folders the app was used in, most
recent first (absolute paths that still exist; every window shares it): a
window's folder goes to the front when Neovim starts or `:cd`s there and
whenever the window comes to the front. `gui.open_recent()` (or
`:Gpui recent`, or a click on the title bar's `project` item) offers them
in the quick pick, after "Open Folder…" (which stays whatever you type).
Folders with the same name get as much of their parent path as tells them
apart ("app — work", "app — personal"). Enter moves this window there;
Ctrl+Enter (Cmd+Enter on macOS) opens a new window instead. A row's ×, or
Shift+Delete, takes the folder off the list, as
`gui.forget_recent_folder(dir)` does; it comes back once it's used again.

`gui.switch_folder(dir)` moves this window to `dir`: its Neovim quits and
a new one starts there, so buffers, terminals and language servers don't
carry over, but the window, its size and its docks stay, and plugins'
panels come back as after `:restart`. With unsaved changes it asks first:
save all and switch, discard and switch, open `dir` in a new window
instead, or cancel. Opening or switching to a folder that a window is
already in, from there or with `gui.open_folder(dir)`, brings that window
to the front instead of starting another.


## Prompts

<img src="../images/prompt.png" alt="vim.ui.select shown as a quick pick" width="600">

`vim.ui.select()` and `vim.ui.input()` show as a quick pick at the top of
the window, like VS Code's, instead of on the command line: type to filter
(fuzzy), Up/Down or Ctrl+N/Ctrl+P to move, Enter to pick, Escape to cancel.
Plugins that use them get this for free. A `vim.ui.input()` with
`completion` (such as the buffer tabs' "Save as" or a folder to open) is
Neovim's own prompt on the command line instead, so Tab completes: the
quick pick can't complete yet.
To keep Neovim's own prompts, or a plugin's such as telescope's, set
`vim.g.neovim_gpui = { picker = false }`; a plugin that replaces
`vim.ui.select` after startup wins anyway.

Two options of our own go beside `format_item`: `format_detail(item)`
returns muted text shown after the item (a path, a shortcut), which the
filter also matches below the items' own text, and `format_icon(item)` an
icon name ([Colours and icons](colours-and-icons.md)) shown before it.
Other `vim.ui.select` implementations ignore them, and these:

- `pinned(item)`: true for an item shown whatever is typed, after the
  matches (an action such as "Open Folder…", so it's there when nothing
  matches).
- `on_remove(item, idx)`: every item but the pinned ones gets a × on the
  selected or hovered row, and Shift+Delete; either removes the row,
  keeps the picker open on the next one, and calls `on_remove`.
- `alt = { label = "new window", on_choice = function(item, idx) end }`:
  Ctrl+Enter (Cmd+Enter on macOS) or a Ctrl-click picks with `alt.on_choice`
  instead of `on_choice`; the footer shows the key with `label`.

```lua
vim.ui.select(dirs, {
  prompt = "Project",
  format_item = function(d) return vim.fn.fnamemodify(d, ":t") end,
  format_detail = function(d) return vim.fn.fnamemodify(d, ":~") end,
  format_icon = function() return "folder" end,
  on_remove = function(d) gui.forget_recent_folder(d) end,
  alt = { label = "new tab", on_choice = function(d) vim.cmd.tcd(d) end },
}, function(dir) if dir then vim.cmd.cd(dir) end end)
```

