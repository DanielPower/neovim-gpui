# Example plugins

Plugins for neovim-gpui, written against its Lua API
([docs/plugins.md](../docs/plugins.md)). Each is a normal Neovim plugin
directory; in other Neovim frontends they do nothing.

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
- **agent-panel**: chat with a coding agent that speaks the
  [Agent Client Protocol](https://agentclientprotocol.com), such as Claude
  Code (through `claude-code-acp`) or Gemini CLI (`gemini
  --experimental-acp`). Answers stream in as Markdown; thinking, the agent's
  plan and its tool calls show inline, with buttons to open the files they
  touch or see an edit as a diff. The agent reads and writes files through
  Neovim, so it sees unsaved changes and its edits land in open buffers, and
  it asks before running tools. The current file is attached to each prompt
  (click the `@file` chip to leave it out). Enter sends, Shift+Enter adds a
  line, Escape goes back to the editor. `:AgentPanel` focuses it;
  `:AgentPanel new`, `stop` and `agent` start over, stop the agent, or switch
  agents. `:AgentPanel browse` (or the download button) lists the agents in
  the [ACP Registry](https://agentclientprotocol.com/registry), the same
  list Zed and JetBrains offer: one click installs an agent and starts using
  it. Native agents are downloaded (and their checksum checked) into
  `stdpath("data")/agent_panel`; Node and Python ones run through `npx` or
  `uvx`. Agents that sign in from a terminal open one in a new tab. You can
  also configure agents yourself with
  `agents = { Name = { cmd = { ... }, env = { ... } } }`, and point
  `registry` at another registry URL or a local file.
- **terminal-panel**: terminals in the bottom dock, like VS Code's terminal
  panel. Each is a Neovim `:terminal` buffer in a window in the dock, so
  Normal mode (`<C-\><C-n>`), search, yanking into registers and macros
  work in its scrollback, and it keeps out of your splits and tab pages.
  Several terminals are tabs: down the right side when the panel is wide,
  along the top when it's narrow. `` Ctrl+` `` shows the panel and focuses
  the terminal, or hides the panel when the terminal has focus (so does
  `:q` in it). `:Terminal` focuses it (starting one if needed),
  `:Terminal new [cmd]` starts another, and `:Terminal close|next|prev`.
  A terminal's tab closes when its process exits.
- **branch-picker**: the current Git branch in the status bar, with how far
  it is ahead of or behind its upstream. Click it to switch branches or make a
  new one.

Install one with your plugin manager by path, e.g. with lazy.nvim:

```lua
{ dir = "/path/to/neovim-gpui/plugins/branch-picker", opts = {} }
```

or add it to `runtimepath` yourself. Each sets itself up with defaults; to
pass options without a plugin manager, set `vim.g.file_tree = { ... }` (or
`vim.g.branch_picker`, `vim.g.terminal_panel`, ...) before it loads, or call
`require("file_tree").setup({ ... })`. The options are at the top of each
plugin's `lua/*/init.lua`.
