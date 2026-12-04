# Bundled plugins

neovim-gpui ships with these plugins, written against its
[Lua API](../docs/plugins.md). There's nothing to install, and none of
them runs until you call its `setup()` and list its ids in your
[layout](../docs/layout.md):

```lua
if vim.g.neovim_gpui_running then
  require("gpui.file_tree").setup()
  require("gpui.git_explorer").setup()
  require("gpui.terminal").setup()
  require("gpui.problems").setup({ severity = "warn" })
  require("neovim_gpui").layout("me.layout")
end
```

| Plugin | Module | Panels | Status items |
| --- | --- | --- | --- |
| [File tree](#file-tree) | `gpui.file_tree` | `file-tree` | |
| [Git explorer](#git-explorer) | `gpui.git_explorer` | `git-explorer` | |
| [Agent](#agent) | `gpui.agent` | `agent` | `agent` (an agent waiting for you) |
| [Terminal](#terminal) | `gpui.terminal` | `terminal` | |
| [Branch picker](#branch-picker) | `gpui.branch_picker` | | `branch-picker` |
| [Problems](#problems) | `gpui.problems` | `problems` | `problems` (error and warning counts) |
| [LSP status](#lsp-status) | `gpui.lsp_status` | `lsp-status` | `lsp-status` |
| [Outline](#outline) | `gpui.outline` | `outline` | |
| [Search](#search) | `gpui.search` | `search` | |
| [Registers](#registers) | `gpui.registers` | `registers` | |
| [Undo history](#undo-history) | `gpui.undo_history` | `undo-history` | |
| [Tests](#tests) | `gpui.tests` | `tests` | `tests` (passes and failures) |
| [Tasks](#tasks) | `gpui.tasks` | `tasks` | `tasks` (running and failed tasks) |
| [Debug](#debug) | `gpui.debug` | `debug`, `debug.console` | `debug` (the session) |
| [Markdown preview](#markdown-preview) | `gpui.markdown_preview` | `markdown-preview` | |

Each plugin's options are at the top of its `lua/gpui/<name>/init.lua`;
an unknown one or one of the wrong type warns when `setup()` runs.
Keys listed below work while the panel has the keyboard in Normal mode
(in a text field, Esc gets there first); every button's tooltip
shows its key too, and `?` in a panel lists them all. Outside neovim-gpui
there's no `gpui` module, so keep the `setup()` calls inside the `if`.

Inside Neovim, `:help neovim-gpui-plugins.txt` has every panel's command,
subcommands, keys and options (`:help :Problems`, `:help :Terminal`, ...).

Every panel's command works the same way: `:FileTree` (bare) focuses the
panel, showing its dock; `:FileTree toggle` shows it, or hides it when it's
showing; and `:FileTree close` hides it. Tab completes these with the
panel's own subcommands, listed below. `:Terminal toggle` focuses the
terminal rather than only showing it, and `:Search` takes no verbs: its
argument is the text to search for, so `:Search toggle` searches for
"toggle".

## File tree

<img src="../docs/images/plugin-file-tree.png" alt="The file tree beside the editor" width="560">

A File tree panel like VS Code's Explorer. Folders load when opened and update as
files change on disk, and the current file is revealed as you switch
buffers. Uses nvim-web-devicons for icons if you have it.

Keys: `a` new file (end with `/` for a folder), `r` rename, `d` delete,
`y` copy the path, `R` refresh, `W` collapse folders; right-click for the
rest. `:FileTree` focuses it, `:FileTree reveal` shows the current file.

## Git explorer

<img src="../docs/images/plugin-git-explorer.png" alt="The git explorer with staged changes, changes and the file's history" width="300">

A Git explorer panel, like VS Code's Source Control: staged changes and changes (untracked files
included), then the current file's history. Click a change to compare it
side by side in Neovim's diff mode (in one tab, which the next change you
open reuses), or a commit to see what it changed in the file. It only runs
git while it's showing, and refreshes on save, when the index or HEAD
changes, and when the window regains focus.

Keys: `s` stage, `u` unstage, `X` discard (also buttons on each change),
`A` stage everything, `U` unstage everything, `c` commit, `R` refresh;
right-click for the rest. `:GitExplorer` focuses it.

## Agent

Chat with a coding agent that speaks the
[Agent Client Protocol](https://agentclientprotocol.com), such as Claude
Code (through `claude-agent-acp`) or Gemini CLI. Answers stream in as
Markdown, with the agent's thinking, plan and tool calls inline, and
buttons to open the files they touch or see an edit as a diff. Enter
sends, Shift+Enter adds a line, Escape goes to Normal mode, where the
panel's keys work and `j`/`k` go from message to message, and a second
Escape goes back to the editor.

**Agents.** `:AgentPanel browse` (or the download button) lists the agents
in the [ACP Registry](https://agentclientprotocol.com/registry); one click
installs one and starts it. Native agents are downloaded into
`stdpath("data")/agent_panel` with their checksum checked; Node and Python
ones run through `npx` or `uvx`. Agents that sign in from a terminal open
one in a new tab. To configure your own:
`agents = { Name = { cmd = { ... }, env = { ... } } }`. `registry` points
at another registry URL or a local file.

**What the agent sees.** Each prompt carries the current file (click its
`@file` chip to leave it out), the visual selection, and a short summary
of the editor (directory, cursor, splits, unsaved buffers, diagnostics,
language servers) when it has changed (`context = false` turns that
off). The agent also gets a `neovim` MCP server (`tools = false` turns it
off) with read-only tools: `editor_state`, `diagnostics`,
`document_symbols`, `workspace_symbols`, `definition`, `references`,
`hover`, `quickfix` and `open_file`. Add your own MCP servers with
`mcp_servers = { { name = "x", command = "x-mcp", args = {}, env = {} } }`
(or `{ type = "http", name, url, headers }`).

**Edits and commands.** The agent reads and writes files through Neovim,
so it sees unsaved changes and its edits land in open buffers as one undo
step. A write is refused if the buffer changed since the agent read it,
so it can't overwrite what you typed. Its shell commands run in the panel
(`terminal = false` leaves them to the agent), and it asks before running
tools. Answer from the prompt without reaching for the mouse: Alt+A
(⌥A on macOS) allows and Alt+R (⌥R) rejects, as the buttons show.

**Threads.** **+** (Ctrl+N, `:AgentPanel new`) starts a conversation, the title
switches between them (`:AgentPanel switch`), and the clock button
(Ctrl+T, `:AgentPanel threads`) lists the project's threads with a search field.
Threads keep running in the background; one that needs your permission
shows the `agent` status item and a dot on the panel's tab. They're kept between runs, along with
sessions you started in the agent's own CLI, in
`stdpath("data")/neovim-gpui/agent-threads` (`store = ...` moves it).
If a thread can't be saved there, it still runs, and you're warned once.
Right-click a thread to rename, archive or delete it.

**Worktrees.** The branch button under the title (`:AgentPanel worktree
[branch]`) gives a thread a git worktree of its own in
`.worktrees/<branch>`, opened in its own tab page with `:tcd` set, so the
file tree, git explorer and buffer tabs follow it. A bar under the
conversation counts the changes against the base branch, with Review,
Commit and Merge (a plain `git merge` into the base; conflicts are left to
you). Archive takes the worktree off disk and keeps the branch; Delete
removes both. Set up new worktrees with
`worktree = { setup = { copy = { ".env" }, run = "npm install" } }`.

Commands: `:AgentPanel` focuses it; `new`, `worktree [branch]`, `threads`,
`switch`, `stop`, `agent` (switch agents), `browse`, `review`,
`commit [message]`, `merge`, `rename [title]`, `archive` and `delete`. Any
other text is sent as a prompt, and `:'<,'>AgentPanel` attaches those lines
to the next one.

## Terminal

Terminals in a dock, like VS Code's terminal panel. Each is a Neovim
`:terminal`, so Normal mode (`<C-\><C-n>`), search, registers and macros
work in its scrollback. Several terminals are tabs, down the side when the
panel is wide and along the top when it's narrow.

`` Ctrl+` `` shows the panel and focuses the terminal, or hides it when
the terminal has focus (so does `:q`). Ctrl+W k (or h, l) leaves it for the
editor or the dock that way, even while you type; Ctrl+W . sends Ctrl+W to
the shell. `:Terminal` focuses it,
`:Terminal new [cmd]` starts another, `:Terminal kill` kills the
selected one (asking first while a program runs in it, as the tab's ×
does), `:Terminal next|prev` switches, `:Terminal toggle` does what
`` Ctrl+` `` does, and `:Terminal close` hides the panel. A
terminal closes when its process exits, unless `close_on_exit = false`
(also per terminal: `require("gpui.terminal").new({ cmd = ...,
close_on_exit = false })`). A click keeps typing going to the shell;
dragging or double-clicking selects in Normal mode
(`click_keeps_terminal_mode = false` for Neovim's usual behaviour).

## Branch picker

The current Git branch in the status bar, with how far it is ahead of or
behind its upstream. Click it to switch branches or make a new one.

## Problems

<img src="../docs/images/plugin-problems.png" alt="The problems panel with diagnostics grouped by file" width="640">

The diagnostics of every open buffer, from any source, grouped by file.
Moving through them moves the editor's cursor to each; Enter goes there.
The `problems` status item counts errors and warnings and toggles the
panel, and the panel's tab shows the errors (else the warnings).

Keys: `f` cycles the severity filter, `c` shows only the current file, `W`
collapses or expands everything, `a` asks for a quick fix, `y` copies the
message. `:Problems` focuses it; `:Problems current|all|error|warn|info`.

## LSP status

The `lsp-status` item shows a server's progress while it works
("rust_analyzer: Indexing 412/1830"), the current file's servers when
they're idle, and a red mark when one exits with an error. Click it for
the panel: servers under their root folders, with restart (`r`), stop
(`s`), details (`i`) and dismiss (`x`), and below them the LSP log, tailed
as it grows, with a log level dropdown (`L`) and a button to open the file
(`O`); `v` switches between the log and details. `:LspStatus` focuses it;
`:LspStatus toggle|log|details`, `restart [name]` and `stop [name]`.

## Outline

<img src="../docs/images/plugin-outline.png" alt="The outline of a Lua file from Treesitter, with the symbol at the cursor marked" width="300">

The current file's symbols, from the language server or, where there's
none, from Treesitter. The symbol at the cursor is marked as you move.
`/` types in the filter field (fuzzy); Enter or a click goes to a symbol.

Keys: `/` filter, `s` sort by name, `W`/`E` collapse and expand
everything, `r` references, `c` rename (servers only), `F` toggles
following the cursor, `R` refresh. Locals are left out unless
`locals = true`; `kinds = { "Class", "Function", ... }` keeps only some
kinds. `:Outline` focuses it; `:Outline show|follow|sort|refresh`.

## Search

<img src="../docs/images/plugin-search.png" alt="Project search with a replacement previewed" width="300">

Project-wide search and replace with ripgrep, as you type, in Neovim's
current directory. Toggles for match case (`Alt+c`), whole word (`Alt+w`)
and regex (`Alt+r`), and fields for files to include and exclude; Up and
Down in a field bring back earlier searches. Enter opens a match and
`j`/`k` preview each. With a replacement, rows show the
old text struck through beside the new (`$1`, `${name}` for groups); `r`
replaces a line or file, `R` everything, `x` dismisses a row (with the
keyboard on the rows, in Normal mode). Ctrl+L clears the search in Normal
mode: Esc first, or Ctrl+O Ctrl+L while you type. Replacing
goes through buffers, so `u` undoes it in an open file. A line that
changed since the search is skipped, and so is an open file whose copy
on disk changed after it was read (saving the buffer would undo that
change): a bar above the results names it, and reloads it and searches again.

<img src="../docs/images/plugin-search-stale.png" alt="The search panel's bar naming a file that changed on disk, with Reload and search again" width="300">

`:Search [text]` (or `:'<,'>Search`) focuses it;
`require("gpui.search").open_cursor()` searches the word under the cursor.

## Registers

Every register that holds something, labelled with what it is, with the
one being recorded marked live. Select one to edit it below: macros as
keys in Neovim's notation (`ciw"<C-r>""<Esc>w`), others as text (`m`
switches). Save writes it back, keeping it charwise, linewise or
blockwise. Run plays it (a count of times); Run on lines (the list
button, `L`) plays it on each line of a selection or range.

Keys: `p`/`P` paste, `@` run, `L` run on lines, `y` copy, `X` clear, `R`
refresh, Ctrl+S write back. They work in Normal mode; Ctrl+S on the field
too: press Esc first, or Ctrl+O Ctrl+S while you type. `:Registers` focuses it.

## Undo history

<img src="../docs/images/plugin-undo-history.png" alt="The undo tree with a branch, and the diff back to the selected state" width="300">

The current buffer's undo tree, oldest first, with each state's time and
the lines it changed; branches are indented and saves marked. Select a
state to see what going back to it would change (`d` shows the change
that made it instead, `p` hides the diff). Enter or a double-click goes
back to it; a single click only selects. Browsing never touches the
buffer itself. `:UndoHistory` focuses it.

## Tests

A Tests panel for [neotest](https://github.com/nvim-neotest/neotest): the
test tree with each test's result and time, and the selected test's output
beside it. Failures show in Problems and as a count on the panel's tab.
Add it to neotest's setup with
`consumers = { gpui_tests = require("gpui.tests").consumer }`.

Keys: `a` run all, `F` the current file, `n` the nearest test, `f` the
failed ones, `d` debug the nearest (nvim-dap), `x` stop, `w` run on save;
`R` looks again; on a row `r` runs and `D` debugs it. `:Tests` focuses
it; `:Tests all|file|nearest|failed|debug|stop|watch|toggle|reveal`.

## Tasks

<img src="../docs/images/plugin-tasks.png" alt="The tasks panel listing cargo tasks, with a task's output" width="300">

The tasks a project defines (cargo, package.json scripts, Makefile
targets, justfile recipes, `.vscode/tasks.json`) and your own
(`setup({ tasks = { name = "cmd" } })`), each with its last result, and
the selected task's output beside them. Compiler errors become
diagnostics in Problems, and are listed above the output: errors first,
then warnings, by file and line, each with the notes the compiler printed
after it. The panel's tab counts the tasks running, or
shows a red dot when one failed while you weren't looking. Stopping a
task stops everything it started, and tasks still running when Neovim
quits are stopped with it. Saving a file the tasks come from
(`Cargo.toml`, a Makefile or justfile, ...) refreshes the list.

Keys: `r` run, `x` stop, `.` run the last task again, `t` run it in the
terminal panel, `C` clear the output, `R` refresh. `:Tasks` focuses it;
`:Tasks run|stop|show [name]`, `rerun`, `toggle` and `refresh`.

## Debug

A Debug panel for [nvim-dap](https://github.com/mfussenegger/nvim-dap),
in place of nvim-dap-ui: a toolbar, configurations and threads, variables
(`e` sets a value, `w` watches it), watches, the call stack and
breakpoints. The debug console is a second panel, `debug.console`.

F5 continues, F6 pauses, F10/F11/Shift+F11 step, Shift+F5 stops and
Ctrl+Shift+F5 restarts while the panel has focus;
`require("gpui.debug").default_keymaps()` maps them everywhere, plus F9 for
breakpoints. `:DebugPanel` focuses it; `:DebugPanel toggle`, `repl` (the
console), `watch [expr]` and `start`.

## Markdown preview

<img src="../docs/images/plugin-markdown-preview.png" alt="The Markdown preview showing docs/plugins.md" width="300">

The current Markdown buffer, rendered as you type and scrolled with the
editor (`sync = "cursor"` follows the cursor instead; `f` toggles
following). `p` pins the file shown. `l` picks one of its links to follow
(`:MarkdownPreview link` follows the one under the cursor): relative files
open in the editor, `#anchors` scroll, web links open in the browser.
`auto_show = true` shows it when you enter a Markdown buffer.
`:MarkdownPreview` focuses it; `:MarkdownPreview
show|hide|pin|follow|link|links`.

## Changing a plugin

The plugins are built into the app. A module of the same name on your
`runtimepath` wins over the bundled one. To change one, copy it under a
name of your own (say `lua/me/tasks/`), rename its
`require("gpui.tasks...")` calls, and set that up instead. Their tests are
in [`test/`](test).
