# Example plugins

Plugins that ship with neovim-gpui, written against its Lua API
([docs/plugins.md](../docs/plugins.md)). There's nothing to install: the
app makes `require("gpui.<name>")` find them, and none of them runs until
you call its `setup()`. Their source is in [`lua/gpui/`](../lua/gpui) and
their tests in [`test/`](test).

- **file-tree**: an Explorer panel like VS Code's. Folders load when opened
  and update as files change on disk (a folder of 30,000 files opens in about
  a quarter of a second, and a change in it sends only what changed). The
  current file is revealed as you switch buffers. Keys while it has focus:
  `a` new file (end with `/` for a folder), `r` rename, `d` delete, `y` copy
  the path, `R` refresh, `W` collapse folders; right-click for a menu.
  `:FileTree` focuses it and `:FileTree reveal` shows the current file.
  Uses nvim-web-devicons for icons if you have it.
- **git-explorer**: a Source Control panel. Staged changes and changes
  (including untracked files); click one to compare it side by side in a new
  tab, in Neovim's diff mode. Right-click to stage, unstage, discard or open
  the file. Below them is the history of the current file, which loads more
  commits as you scroll; click a commit to see its change to the file. Keys
  while it has focus: `s` stage, `u` unstage, `X` discard the selected change,
  `A` stage everything, `c` commit, `R` refresh. It only asks git while it's
  showing, and refreshes when you save, when the index or HEAD changes, and
  when the window regains focus. `:GitExplorer` focuses it.
- **agent**: chat with a coding agent that speaks the
  [Agent Client Protocol](https://agentclientprotocol.com), such as Claude
  Code (through `claude-agent-acp`) or Gemini CLI (`gemini
  --experimental-acp`). Answers stream in as Markdown; thinking, the agent's
  plan and its tool calls show inline, with buttons to open the files they
  touch or see an edit as a diff. The agent reads and writes files through
  Neovim, so it sees unsaved changes and its edits land in open buffers, and
  it asks before running tools. The current file is attached to each prompt
  (click the `@file` chip to leave it out). Enter sends, Shift+Enter adds a
  line, Escape goes back to the editor. `:AgentPanel` focuses it;
  `:AgentPanel stop` and `:AgentPanel agent` stop the agent or switch agents. `:AgentPanel browse` (or the download button) lists the agents in
  the [ACP Registry](https://agentclientprotocol.com/registry), the same
  list Zed and JetBrains offer: one click installs an agent and starts using
  it. Native agents are downloaded (and their checksum checked) into
  `stdpath("data")/agent_panel`; Node and Python ones run through `npx` or
  `uvx`. Agents that sign in from a terminal open one in a new tab. You can
  also configure agents yourself with
  `agents = { Name = { cmd = { ... }, env = { ... } } }`, and point
  `registry` at another registry URL or a local file.

  The agent knows what you're looking at. Each prompt carries a short
  summary of the editor (working directory, current file and cursor, the
  splits and their tabs, unsaved buffers, diagnostic counts, language
  servers), sent again only when it changes (`context = false` turns it
  off). A visual selection goes along too, shown as a chip you can click to
  leave out. Tab-local directories (`:tcd`) become extra roots of the
  session. For more, the agent gets a `neovim` MCP server (`tools = false`
  turns it off) with `editor_state`, `diagnostics`, `document_symbols`,
  `workspace_symbols`, `definition`, `references`, `hover`, `quickfix` and
  `open_file`; the language server tools work on files that aren't open
  too. None of them edits text or runs commands. The agent's shell commands
  run through the panel (`terminal = false` leaves them to the agent), with
  their output in the tool card and Stop ending them. An agent write is
  refused if the buffer changed since the agent read it, or has unsaved
  changes it never read, so it can't overwrite what you typed; a write that
  goes through is one undo step. Give every agent your own MCP servers with
  `mcp_servers = { { name = "x", command = "x-mcp", args = {}, env = {} } }`
  (or `{ type = "http", name, url, headers }` for agents that take those).

  Conversations are threads. The **+** button (`:AgentPanel new`) starts
  one; the title at the top switches between them (`:AgentPanel switch`),
  and the clock button (`:AgentPanel threads`) lists every thread of the
  project, newest first, with a search field and a toggle for every
  project's. Threads keep running when you look at another one; one that
  asks permission in the background puts an item in the status bar that
  takes you to it. Right-click a thread in the list to rename, archive or
  delete it. Threads are kept between runs: the agent keeps the
  conversation (ACP `session/list`, `session/load`, `session/resume`), and
  the panel keeps which agent, folder and worktree each one belongs to, in
  `stdpath("data")/neovim-gpui/agent-threads` (`store = ...` moves it).
  Sessions you started in the agent's own CLI in this project show in the
  list too. A thread whose agent can't reload conversations opens read-only
  from the panel's own copy, with a button to continue it in a new thread
  (seeded with the old one) or delete it. A thread open in another window
  of the app can't be opened twice.

  A thread can work in a git worktree of its own: the branch button under
  the title (`:AgentPanel worktree [branch]`) asks for a branch name (and,
  if you have uncommitted changes, whether to bring them along), makes the
  worktree in `.worktrees/<branch>` in the repository (added to
  `.git/info/exclude`, so it stays out of your searches and `git status`),
  and opens it in a tab page of its own, named after the branch in the
  `tabpages` item, with its working directory set there (`:tcd`), so
  the file tree, git explorer and buffer tabs follow it. Switching to the
  thread switches to its tab page and back. Files from the other checkout
  get the branch they come from on their buffer tab. Set up new worktrees
  with `worktree = { setup = { copy = { ".env" }, run = "npm install" } }`.
  Under the conversation, the worktree's bar counts the changes against
  the base branch, with Review (the diff), Commit and Merge (a plain
  `git merge` into the base in your main checkout, which waits until both
  sides are committed; conflicts are left for you, as git leaves them).
  Archive closes the thread and takes the worktree off disk, keeping the
  branch (it asks about uncommitted work first); reopening the thread puts
  the worktree back. Delete removes the worktree and the branch too.
  `:AgentPanel review`, `commit [message]`, `merge`, `rename [title]`,
  `archive` and `delete` do the same from the command line.
- **terminal**: terminals in a dock, like VS Code's terminal
  panel. Each is a Neovim `:terminal` buffer in a window in the dock, so
  Normal mode (`<C-\><C-n>`), search, yanking into registers and macros
  work in its scrollback, and it keeps out of your splits and tab pages.
  Several terminals are tabs: down the right side when the panel is wide,
  along the top when it's narrow. `` Ctrl+` `` shows the panel and focuses
  the terminal, or hides the panel when the terminal has focus (so does
  `:q` in it). `:Terminal` focuses it (starting one if needed),
  `:Terminal new [cmd]` starts another, and `:Terminal close|next|prev`.
  A terminal's tab closes when its process exits (`close_on_exit`, also
  per terminal: `require("gpui.terminal").new({ cmd = ..., close_on_exit
  = false })` keeps a task's output). A plain click in a
  terminal keeps typing going to the shell; dragging or double-clicking
  selects in Normal mode (`click_keeps_terminal_mode = false` for Neovim's
  usual behaviour).
- **branch-picker**: the current Git branch in the status bar, with how far
  it is ahead of or behind its upstream. Click it to switch branches or make a
  new one.
- **problems**: a Problems panel like VS Code's: the
  diagnostics of every open buffer, from any source (language servers,
  linters, or a plugin's own `vim.diagnostic` namespace), grouped by file
  with counts. Filter by severity (`f` cycles All, Errors, Warnings, Info) or
  to the current file (`c`), and collapse or expand everything (`W`). Moving
  through the problems moves the editor's cursor to each one; Enter goes
  there and gives the editor the keyboard. On a problem, `a` asks the
  language server for a quick fix and `y` copies the message; right-click to
  copy it with its location. The status bar counts errors and warnings, and
  a click shows or hides the panel. `:Problems` focuses it; `:Problems
  toggle`, `current`, `all`, `error`, `warn` and `info` do what they say.
- **lsp-status**: what your language servers are doing. A status bar item
  shows a server's progress while it works ("rust_analyzer: Indexing
  412/1830"), the current file's servers when they're idle, and a red mark
  when one exits with an error; click it for the Language servers panel.
  There, servers are listed under their root folders as ready, busy, stopped
  or "exited with code N", with buttons to restart (`r`), stop (`s`), see
  details (`i`) and dismiss a dead one (`x`). Below them is the end of the
  LSP log, tailed as it grows, with a log level dropdown (`L`) and a button
  to open the file (`O`); `v` switches between the log and details.
  `:LspStatus` focuses it; `:LspStatus restart [name]` and `stop [name]`.
- **registers**: every register that holds something, with what it is
  (a macro, a yank, a delete, the clipboard, the last search, command or
  insert, the file names), and the register being recorded into marked
  live. Select one to edit it below: macros as keys in Neovim's notation
  (`ciw"<C-r>""<Esc>w`), other registers as text (`m` switches). Save, or
  Enter in the field, writes it back, keeping it charwise, linewise or
  blockwise. Run plays it on the current line (a Count of times), and Run on
  lines… on each line of the visual selection or a range you type. Rows have
  buttons to paste after the cursor and to run a macro; right-click for more.
  Registers Neovim sets itself (`.`, `:`, `%`, `#`) can't be saved. Keys:
  `p`/`P` paste, `@` run, `L` run on lines, `y` copy, `X` clear, `R`
  refresh. Nothing fires when `:let @a = …` or `setreg()` changes a
  register, so the panel reads them again after each command line, yank,
  recording and insert, and when it shows. `:Registers` focuses it.
- **undo-history**: the current buffer's undo tree, oldest first, with each
  state's time, the lines it added and removed and the first line it
  touched. Branches are indented under the state they grew from, saves are
  marked, and so is the current state. Select a state to see its diff in a
  Neovim window below: what going back to it would change, or (`d`) the
  change that made it. Enter, a double-click, the row's button or the menu
  goes back to it (`:undo N`); a single click only selects. Browsing works
  on a hidden copy of the buffer (`:wundo`/`:rundo`), so it never touches
  the buffer, its language servers or its 'modified' flag. `p` hides or
  shows the diff.
  `:UndoHistory` shows it.
- **outline** (`gpui.outline`): the current file's symbols in a
  panel, from the language server (`textDocument/documentSymbol`) or,
  where no server lists them, from Treesitter (functions, classes, structs
  and so on in most grammars, Markdown and help headings). The symbol around
  the cursor is marked as you move (the crosshair, `F`) without moving the
  panel's selection. Type in the field to filter (fuzzy, matches
  highlighted, parents kept); `s` sorts by name, `W`/`E` collapse and expand
  everything, Enter or a click goes to a symbol, `r` finds its references
  and `c` renames it (servers only), `R` asks again, and `/` filters from
  the keyboard. Locals inside functions are left out unless `locals = true`;
  `kinds = { "Class", "Function", ... }` keeps only some kinds. `:Outline`
  focuses it.
- **search** (`gpui.search`): project-wide search and replace in a
  panel. ripgrep searches Neovim's current directory as you type, with
  toggles for match case (`Alt+c`), whole word (`Alt+w`) and regular
  expressions (`Alt+r`), which work from the fields too, and files to include and exclude (globs or folder names). Results
  are a tree of files and their matching lines in the editor's font, with
  the matches highlighted; Enter opens one and `j`/`k` previews each. With a
  replacement, rows show the old text struck through beside the new one
  (regex groups follow rg's syntax, `$1`, `${name}`); `r` replaces a line or
  a file, `R` everything after asking, `x` dismisses a row. Replacing goes
  through buffers, so `u` undoes it in an open file, and a file with unsaved
  changes is changed but not saved. `:Search [text]` (or `:'<,'>Search`)
  focuses it; `require("gpui.search").open_cursor()` suits a mapping. Needs
  ripgrep.
- **tests** (`gpui.tests`): a Tests panel for
  [neotest](https://github.com/nvim-neotest/neotest): the
  test tree of every adapter with each test's result and time, and the
  selected test's output and errors beside it (links open the file). The
  test nearest the cursor is marked. Keys: `a` run all, `F` the current
  file, `n` the nearest test, `f` the failed ones again, `d` debug the
  nearest with nvim-dap, `x` stop, `w` run on save; on a row, `r` runs it,
  `D` debugs it, Enter goes to it. Failures show in Problems, and the status
  bar counts passes and failures. Add it to neotest's setup as
  `consumers = { gpui_tests = require("gpui.tests").consumer }`. `:Tests`
  focuses it.
- **tasks** (`gpui.tasks`): a Tasks panel: the tasks
  a project defines (cargo build/check/clippy/test/run, package.json
  scripts, Makefile targets, justfile recipes, shell and process tasks in
  `.vscode/tasks.json`) and your own from `setup({ tasks = { name = "cmd"
  } })`, each with its last result, problem count and time, and the
  selected task's output beside them. `r` runs, `x` stops, `.` runs the last
  task again, `t` runs it in the terminal panel (for interactive tasks), `C`
  clears the output, `R` looks again. Compiler output (rustc/cargo,
  gcc/clang, tsc, eslint, `file:line:col: message`) becomes diagnostics,
  shown in Problems and cleared when the task runs again. `:Tasks` focuses
  it.
- **debug** (`gpui.debug`): a Run and debug panel for
  [nvim-dap](https://github.com/mfussenegger/nvim-dap), in place of
  nvim-dap-ui. A toolbar continues or starts (F5), pauses (F6), steps over,
  into and out (F10, F11, Shift+F11), restarts and stops (Shift+F5) while the
  panel has focus; `require("gpui.debug").default_keymaps()` maps them
  globally, plus F9 for breakpoints. Pick the configuration and thread;
  variables load as you open them, stay open from stop to stop and mark what
  changed (`e` sets a value, `w` watches it); watch expressions, the call
  stack (select a frame to inspect it) and breakpoints with their
  conditions, log messages and the adapter's exception filters (`t`
  disables one, `x` removes it). The debug console is a panel in the bottom
  dock, and the status bar shows the session. `:DebugPanel` focuses it.
- **markdown-preview** (`gpui.markdown_preview`): the current Markdown buffer
  rendered in a panel, updated as you type, scrolling with the
  editor's top line (or the cursor, `sync = "cursor"`) while the crosshair
  (`f`) is on. Pin (`p`) keeps one file showing while you edit others.
  Images load from the file's folder. Go to a link (`l`, or
  `:MarkdownPreview link` for the one under the cursor) opens relative files
  in the editor, scrolls to `#anchor` headings and opens web links.
  `auto_show = true` shows it when you enter a Markdown buffer.
  `:MarkdownPreview` toggles it.

## Ids

Each plugin's panel and status item is named after the plugin, and shows
only where your [layout](../docs/layout.md) puts it:

| Plugin | Panels | Status items |
| --- | --- | --- |
| file-tree | `file-tree` | |
| git-explorer | `git-explorer` | |
| agent | `agent` | `agent` (an agent waiting for you) |
| terminal | `terminal` | |
| branch-picker | | `branch-picker` |
| problems | `problems` | `problems` (error and warning counts) |
| lsp-status | `lsp-status` | `lsp-status` |
| outline | `outline` | |
| search | `search` | |
| registers | `registers` | |
| undo-history | `undo-history` | |
| tests | `tests` | `tests` (passes and failures) |
| tasks | `tasks` | `tasks` (running and failed tasks) |
| debug | `debug`, `debug.console` | `debug` (the session) |
| markdown-preview | `markdown-preview` | |

## Setting up

Call `setup()` for the plugins you want, and list their ids in your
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

Each plugin's module is `gpui.` and its name, with `_` for `-`
(`gpui.tasks`, `gpui.file_tree`), and its options are at the top of its
`lua/gpui/<name>/init.lua`. Outside neovim-gpui there's no `gpui` module,
so keep the calls inside the `if`.

The app unpacks the plugins to `~/.local/share/neovim-gpui/plugins-<hash>`
(or under `$XDG_DATA_HOME`) the first time a build runs; a debug build run
from its checkout loads them from the repository. A module of the same name
on your `runtimepath` wins over the bundled one. To change a plugin, copy
it under a name of your own (say `lua/me/tasks/`), rename its own
`require("gpui.tasks...")` calls, and set that up instead.
