# Configuration

What goes in the docks and bars is set by your layout: see
[Laying out the window](layout.md). Inside the app, `:help neovim-gpui`
has the essentials of these pages, and `:checkhealth neovim_gpui` checks
your setup (options, layout, clipboard, shortcuts).

neovim-gpui is configured from your Neovim config. It sets
`vim.g.neovim_gpui_running` before your config runs, so you can check for
it, and reads `vim.g.neovim_gpui` after startup:

```lua
if vim.g.neovim_gpui_running then
  vim.o.guifont = "JetBrains Mono:h14"
  vim.g.neovim_gpui = {
    density = "compact",
    hover = { font_scale = 0.8 },
  }
end
```

## Options

| Option | Default | |
| --- | --- | --- |
| `native_ui` | `true` | the app's own command line, messages and completion menu. `false` turns off the three `ext_*` below together, for noice.nvim (see [below](#noicenvim-and-other-command-line-plugins)) |
| `ext_cmdline` | `true` | the command line as a panel at the top of the window. Only turns off with `ext_messages` (see [below](#noicenvim-and-other-command-line-plugins)) |
| `ext_popupmenu` | `true` | the native completion menu |
| `ext_messages` | `true` | messages in the bottom right. `false` brings back Neovim's message line (`cmdheight` 1) |
| `ext_tabline` | `true` | the native tabline, for when buffer tabs are off. Turn it off for bufferline.nvim or your own `'tabline'` |
| `tabs` | `true` | a strip of buffer tabs above each split. `false` brings back the tabline for tab pages. Side panels in splits (file trees, outlines, diffview's file list) get a title instead; set `vim.b.neovim_gpui_tabs` to `true` or `false` in a buffer to decide for it |
| `tabs_close` | | a buffer whose last tab closes is deleted; `"hide"` keeps it loaded instead, with any unsaved changes, and closing the tab asks nothing. Deleting asks first about unsaved changes, and about a terminal with something running in it ("Stop python3?"); an idle shell or an exited job closes without asking |
| `picker` | `true` | `vim.ui.select()` and `vim.ui.input()` as a quick pick at the top of the window (an input with `completion` stays on the command line, so Tab completes) |
| `hover` | `{ font_scale = 0.85 }` | the font size of hover docs, signature help and completion docs; `false` for full size |
| `floats` | `true` | draw floating windows on cards; `false` draws them as Neovim does. A float with 'winblend' above 0 gets no card, since it shows what's under it: a config that sets a small 'winblend' everywhere (`vim.o.winblend = 10`, or Telescope's or nvim-cmp's `winblend`) loses every card, and 'winblend' 0 keeps them |
| `default_mappings` | `true` | the Cmd shortcuts below, added only for keys you haven't mapped |
| `ui_font` | `"Neovim GPUI Sans"` | the proportional font for the chrome (docks, tabs, status bar, popups). The default is the bundled Inter, which `"Inter"` also names, installed or not |
| `ui_font_size` | `13` | in pixels |
| `lsp_progress` | `true` | language servers' progress in the status bar's progress item; `false` leaves it to a plugin such as fidget.nvim |
| `density` | `"comfortable"` | `"compact"` for shorter rows and bars |

`hover` is read each time a hover opens, so it can change at any time.

`vim.g` returns a copy of a table, so `vim.g.neovim_gpui.tabs = false`
does nothing: set the whole table, or copy it, change the copy and assign
it back. Mistakes (an unknown option, a wrong type or value) show one
warning at startup, as do mistakes in a bundled plugin's `setup()`;
`:checkhealth neovim_gpui` lists those in `vim.g.neovim_gpui` too.

## noice.nvim and other command line plugins

[noice.nvim](https://github.com/folke/noice.nvim) draws the command line,
messages and completion menu itself, and won't start while a GUI draws any
of them. Turn the app's own off with `native_ui`:

```lua
if vim.g.neovim_gpui_running then
  vim.g.neovim_gpui = { native_ui = false }
end
```

Set it before your plugins load, and load noice on `VeryLazy` (as its README
does with lazy.nvim): the app turns the options off when startup ends, and
holds plugins back until it has.

`native_ui = false` is the same as `ext_cmdline`, `ext_popupmenu` and
`ext_messages` all `false`. For finer control set those instead, or as
well: one you set yourself wins over `native_ui`, so
`{ native_ui = false, ext_popupmenu = true }` keeps the app's completion
menu (for a plugin that doesn't draw one).

`ext_cmdline` off with `ext_messages` on does nothing but warn: Neovim's
`ext_messages` needs the command line to be external too, so the app keeps
drawing it until `ext_messages` is off as well. Once an option is off, the
app draws none of it, even when a plugin asks Neovim for it.

## Fonts

The editor's font comes from `'guifont'` (`set guifont=JetBrains\ Mono:h14`),
with the platform's usual monospace font as the fallback. `:b` and `:i` pick
bold and italic, `'linespace'` adds room between lines, and a font that
isn't installed gets a warning, which `:checkhealth neovim_gpui` repeats
with the font used instead.

Nerd Font and Powerline icons work without installing anything, since the
app bundles Nerd Fonts' symbols. If your `guifont` includes a patched Nerd
Font, its icons are used instead. Box-drawing and block characters are drawn
as shapes, so borders and statuslines join up even with `'linespace'`.

## Keys

- Cmd sends `<D-…>`. Unless you've mapped them yourself, the usual Mac
  shortcuts work: Cmd+S save, Cmd+C/X/V copy, cut and paste (system
  clipboard), Cmd+Z and Cmd+Shift+Z undo and redo, Cmd+A select all, Cmd+W
  `:confirm quit` (closes the split, or the app's window if it's the last),
  Cmd+Q quit. On Linux and Windows, Ctrl+Shift+C and Ctrl+Shift+V copy and
  paste. `:map <D-s>` shows what they run, and `:checkhealth neovim_gpui`
  lists the ones skipped because the key was already mapped.
- Alt sends `<M-…>` on Linux. On macOS, Option types characters (é, ß),
  except on special keys like arrows, where it's `<M-…>`. Option counts as
  Meta whenever Cmd or Ctrl is held, so Cmd+Option+B is `<D-M-b>`.
- Cmd+B, Cmd+Option+B and Cmd+J toggle the left, right and bottom docks
  (Ctrl+Shift+B, Ctrl+Shift+Alt+B and Ctrl+Shift+J on Linux and Windows;
  `:Gpui toggle left|right|bottom` everywhere).
- Ctrl+W h, j or l at the edge of Neovim's windows moves the keyboard into
  the dock that way (the bottom dock is below), from Visual mode too, where
  the selection stays (the agent panel sends it with the prompt), and
  Ctrl+W h, k or l moves it back, as do Esc and Ctrl+W p. That works from
  the terminal panel too, even while you type in it: there Ctrl+W . sends
  Ctrl+W to the shell, and Ctrl+W followed by any other key sends both. If
  you map `<C-h>` and friends to `<C-w>h`, use
  `require("neovim_gpui").wincmd("h")` instead to keep the docks in reach.
  They then work from a panel too, leaving it as its own Ctrl+W h/j/k/l
  does:

  ```lua
  for _, dir in ipairs({ "h", "j", "k", "l" }) do
    vim.keymap.set("n", "<C-" .. dir .. ">", function()
      if vim.g.neovim_gpui_running then
        require("neovim_gpui").wincmd(dir)
      else
        vim.cmd.wincmd(dir)
      end
    end)
  end
  ```

- In a panel's Normal mode, a Ctrl or Alt chord you've mapped in Normal
  mode runs your mapping, as in the editor, unless the panel uses the chord
  itself: its own keys and its buttons', Ctrl+[ (Esc), Ctrl+W,
  Ctrl+Tab/Ctrl+Shift+Tab, Ctrl+PageUp/PageDown, and the list and
  scrolling keys Ctrl+N, Ctrl+P, Ctrl+D, Ctrl+U, Ctrl+F, Ctrl+B, Ctrl+E and
  Ctrl+Y. A chord you haven't mapped does nothing there. (Ctrl+O is Insert
  mode's, so it isn't one of them.)
- A panel is in Normal or Insert mode, as a Neovim window is, and the
  status bar's mode item (or the message line, without one) shows the mode
  of the panel with the keyboard. A panel's keys work in Normal mode. In
  Insert mode they don't: keys type into the field, and Esc gets you out.
  Ctrl+W into a dock, a click on its tab and `:Gpui focus` land in Normal mode; `:Search`, `:AgentPanel` and a
  click in a field start Insert mode. On a field in Normal mode, `i`, `a`,
  `I`, `A`, `cc`, `S`, `c` and a motion (`cw`, `c$`) or Enter start Insert
  mode, `h`/`l`/`w`/`b`/`e`/`0`/`^`/`$` move the cursor and `j`/`k` (or
  Tab/Shift+Tab) go to the next stop: a field, a toggle,
  checkbox or select (Enter or Space presses it), a list, or an Agent
  panel message; Esc (or Ctrl+[) goes back to the editor. In Insert mode Tab and
  Shift+Tab in a one-line field go to Normal mode on the next or previous
  stop, Ctrl+O runs one Normal-mode key (Ctrl+O `gt`, Ctrl+O `:`), and the Agent
  panel's Alt+A and Alt+R still answer its permission prompt. `:help neovim-gpui-panel-modes` has the whole list.
- In a dock: `?` lists the keys that work there, `gt`/`gT` (or
  Ctrl+Tab/Ctrl+Shift+Tab, Ctrl+PageDown/PageUp) switch its tabs, Shift+F10
  opens the selected row's menu, `:` opens Neovim's command line and
  comes back to the panel after the command (unless the command moved
  the keyboard or closed the dock), and `q` or Ctrl+W c closes the dock.
  Whichever way a dock with the keyboard in it closes (also its toggle
  shortcut, its title bar button, `:Gpui toggle` or `:Gpui close`), the
  editor gets the keyboard back. `/` types in the panel's main field
  (Search's query, Outline's filter). In
  a panel without one, `/` opens a find field at the bottom of the dock: typing selects
  the next row that has the text (smart-case, as `'smartcase'`; rows in
  closed folders aren't searched), Enter keeps it with the keyboard on the
  rows and Esc goes back to where you were, and
  `n`/`N` then go to the next and previous match, or say so ("Problems:
  No match: …") and leave the selection when no row has it. Enter in an empty field
  finds the last text again, from the selected row on, as Vim's `/<CR>`
  does. A panel that uses `q`, `/`, `n`, `N` or `:` itself keeps its own.
- In a context menu (a dock row's, a buffer tab's, a status item's, or
  Neovim's mouse menu): `j`/`k`, the arrows, Ctrl+N/P or Tab/Shift+Tab
  move, `gg`/`G` or Home/End go to the first or last entry, Enter or Space
  picks, and Esc, Ctrl+[, Ctrl+C or `q` closes it. Any other key closes the menu
  and does what it would have done without it. The keyboard goes back to
  where it was when the menu opened.
- In the Messages panel (`g<` or `:messages`): it opens at the end of the
  output, with a note saying how many earlier lines are above when it
  doesn't all fit. Then `j`/`k` scroll it a line, Ctrl+D/Ctrl+U half a
  page, and the wheel scrolls it too. Any other key, or any key when it
  all fits, closes it and does what it would have done without it.
- Map your own keys to the `<Plug>` mappings below and they show in the
  tooltips of the buttons and tabs that do the same:
  `<Plug>(gpui-toggle-left)` (and `-open-`, `-close-`, for `right` and
  `bottom` too), `<Plug>(gpui-focus-left)` (open a dock with the keyboard in
  it), and `<Plug>(gpui-focus-{widget})`:

  ```lua
  vim.keymap.set("n", "<leader>e", "<Plug>(gpui-focus-file-tree)")
  ```

  They work from a panel too. There, as in Neovim, the first key of one
  like `<leader>e` waits up to 'timeoutlen' for the rest, and goes to the
  panel if it doesn't come. So with `mapleader` set to Space, Space in a
  panel (the File tree's expand and collapse) waits too before it acts, as
  it would in a buffer: set a shorter 'timeoutlen' (`vim.o.timeoutlen =
  300`) or a different leader if that's too slow.
- The wheel scrolls a window smoothly, unless you've mapped it: a mapping
  of `<ScrollWheelDown>`, `<C-ScrollWheelUp>` and so on (any direction,
  with any of Ctrl, Shift, Alt and Cmd) in the current mode, the buffer's
  own included, runs instead, once per notch, as in the terminal. A
  mapping made from Lua with no mode change counts from the next
  `CursorHold`. Smooth-scroll plugins map the wheel too: if scrolling
  stopped being smooth, `:verbose map <ScrollWheelDown>` shows which
  mapping took it.
- Cmd+= / Cmd+- / Cmd+0 zoom (Ctrl on Linux and Windows).
- The mouse's back and forward buttons reach Neovim as `<X1Mouse>` and
  `<X2Mouse>`. Nothing is mapped to them; to walk the jumplist:

  ```lua
  vim.keymap.set("n", "<X1Mouse>", "<C-o>")
  vim.keymap.set("n", "<X2Mouse>", "<C-i>")
  ```
- Cmd+N opens another window, Cmd+O opens a folder in a new window
  (Ctrl+Shift+N and Ctrl+Shift+O on Linux and Windows).
- Shortcuts work wherever the keyboard is: a Cmd chord pressed in a panel
  runs Neovim's mapping for it, unless the panel takes the key itself.

The clipboard uses Neovim's own providers (`pbcopy` on macOS, `wl-copy` or
`xclip` on Linux).

## Commands

| Command | |
| --- | --- |
| `:Gpui toggle\|open\|close left\|right\|bottom` | show or hide a dock (one with panels in it) |
| `:Gpui focus {panel}` | show a panel and give it the keyboard; for a panel that isn't set up or listed, says what's missing |
| `:Gpui focus left\|right\|bottom` | open a dock and give its panel the keyboard |
| `:Gpui layout [{module}]` | open the layout module in use, or switch to another |
| `:Gpui window` | open another window, with its own Neovim, in the same folder |
| `:Gpui folder [{dir}]` | open a window in another folder; with no `{dir}`, pick one |
| `:Gpui recent` | move this window to a recent folder (as the title bar's `project` item does); its Neovim restarts there, asking about unsaved changes first. Ctrl+Enter (Cmd+Enter on macOS) opens a new window instead; Shift+Delete or × forgets a folder |

Neovim's own `:restart` (and `ZR`) keeps the window: the new Neovim reopens
your session, your config runs again, and your layout and plugins' panels
come back. `:connect {address}` moves the window to the Neovim server at
`{address}` (macOS and Linux). That server isn't the window's: closing the
window (or Cmd+Q) detaches from it and leaves it running, unsaved changes
and all, so `:connect` can come back to it, its panels and layout as they
were, with any notification still waiting for an answer (a log, such
as a task's output, shows only what comes next); `:qa`
still quits it. If nothing answers at `{address}` (a typo, or a server
that isn't up yet), the window stays with the Neovim it had and shows why
as an error message. The Neovim the window leaves keeps running if it's a
server you connected to, but the window's own Neovim (the one the app
started, or the one `:restart` started) stops, so while it has unsaved
changes or a terminal running a program (as for closing its tab, an idle
shell doesn't count), a plain `:connect` doesn't leave it: the window stays
and an error message names them. Write the files (`:wall`) and stop the
programs, or use `:connect!` to stop that Neovim anyway. `:detach` closes the window. Once the window has
gone, the server is as it was before: `vim.g.neovim_gpui_running` is unset,
and `vim.ui.select` and `vim.ui.input` are Neovim's own again, for a
terminal UI still attached or the next one.

A server you started yourself (`nvim --listen {address}`) ran your config
before the app attached, while `vim.g.neovim_gpui_running` was still unset,
so a config that checks it sets up no layout or panels. Check again when a
UI attaches:

```lua
local set_up = false
local function gui_setup()
  if not set_up then -- plugins once
    set_up = true
    require("gpui.file_tree").setup()
  end
  require("neovim_gpui").layout("me.layout") -- the layout on every attach
end
if vim.g.neovim_gpui_running then
  gui_setup()
else
  vim.api.nvim_create_autocmd("UIEnter", {
    callback = function()
      if vim.g.neovim_gpui_running then gui_setup() end
    end,
  })
end
```

`:connect` takes the path of a Unix socket (`nvim --listen /tmp/nvim.sock`),
not a `host:port`.

## Statuslines

The app's status bar can show the mode, pending keys (`'showcmd'`), the
search count and the ruler, which a statusline plugin repeats. Leave them
out of your layout, or set `laststatus=0` (or `3` for one global line).
Left out, the mode, pending keys and search count show at the bottom of
the editor instead, as Neovim's message line would ([layout.md](layout.md#built-in-items)).

## Environment

| Variable | |
| --- | --- |
| `NVIM_GPUI_NVIM` | the `nvim` to run, if it isn't on `PATH` |
| `NVIM_GPUI_NO_LOGIN_SHELL` | any value but empty or `0` (`1`, `true`, `yes`) runs Neovim in the environment the app was started with, without asking the login shell |
| `RUST_LOG` | `debug` logs RPC traffic and which font drew each icon, `trace` unhandled UI events |

On macOS and Linux, started without a terminal (from the Dock, Finder or
a desktop launcher, or detached with `nohup`, `setsid`, tmux `run-shell`
or a script), the app asks your login shell (`$SHELL -l -i`) for its environment and adds what
its own lacks, so Neovim finds the same `PATH` and language servers as
your terminal. Nothing the app was started with is replaced: its
variables keep their values and its `PATH` keeps every entry, in order.
The login shell starts from the system's default `PATH` (`getconf PATH`),
and the entries your profile and rc files add go in where they put them:
a launcher's bare `/usr/bin:/bin` gets `~/.local/bin` or Homebrew in
front, while an activated virtualenv, `nix develop` or direnv still comes
first.

If mise, direnv or asdf works in your terminal but not in the app, your rc
file probably runs it by name (`eval "$(mise activate zsh)"`) while its
folder is put on `PATH` somewhere else, such as your desktop session or a
parent shell. The login shell starts from the default `PATH`, so it can't
find the tool there. Put the tool's folder on `PATH` in the rc file before
that line, or set `NVIM_GPUI_NO_LOGIN_SHELL=1`.
`:checkhealth neovim_gpui` says which environment Neovim got and why. To
find `nvim`, the app also looks in the usual install folders (Homebrew,
Nix, `~/.local/bin`, bob).

Started without files, the app works in the folder it was started in,
as `nvim` does: a terminal's folder, or the one a file manager's "Open
here", a `.desktop` file's `Path=` or another tool chose. Started in your
home folder or `/`, where a desktop launcher, the Dock, `open -a` and a
new terminal start, it opens the folder you used last: the folder of
the window you were last in, or the last one you `:cd`'d to.
`neovim-gpui ~/project` starts in `~/project` (Neovim lists it, as
`nvim ~/project` does), and `neovim-gpui .` in the folder you're in.
Files, `-t`, `-q` and `-S` start where you are, as in a terminal. Your
home folder and `/` aren't remembered, since that's where the app lands
when nothing chose a folder.

Dock sizes, which docks are open and their selected tabs are saved for
each layout in `layout.json` in `~/.local/state/neovim-gpui` (or
`$XDG_STATE_HOME/neovim-gpui`), and the last 20 folders you used in
`recent-folders` beside it. `last-size.json` there keeps the size the
first window settled at, with the cell size your `guifont` and
`linespace` gave: the next launch starts Neovim at that grid, so your
config, a session (`-S`, `-c 'source Session.vim'`, or a session plugin
at `VimEnter`) and side panels lay their windows out for the size the
window will have. If the window comes back at another size (another
monitor, a tiling layout that changed), a session loaded as Neovim
starts is scaled to the new size once, in proportion, as a terminal
Neovim started at that size would have laid it out; windows with
`winfixwidth` or `winfixheight` keep their size. Deleting it only costs
one resize at the next launch.
