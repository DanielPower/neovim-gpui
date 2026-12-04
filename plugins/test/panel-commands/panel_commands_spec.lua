-- Every bundled panel's command takes the same verbs: bare, it focuses the
-- panel; `toggle` shows or hides it; `close` hides it; and it completes
-- toggle and close with its own subcommands. And every panel is called what
-- its command is (#162). Run from the repository's root:
--   nvim --headless --clean -l plugins/test/panel-commands/panel_commands_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local t = require("neovim_gpui.testing").start()
local gui = require("neovim_gpui")

-- What the commands ask of each widget: { "focus" | "focus_view" | "show"
-- | "hide", ... } by widget id.
local calls = {}
local widgets = {}
local make = gui.widget
gui.widget = function(spec)
  local w = make(spec)
  widgets[w.id] = w
  for _, method in ipairs({ "focus", "focus_view", "show", "hide" }) do
    local real = w[method]
    w[method] = function(self, ...)
      calls[self.id] = calls[self.id] or {}
      table.insert(calls[self.id], method)
      return real(self, ...)
    end
  end
  return w
end

local function step(what)
  print("  " .. what)
end

-- Messages the commands send, to see none of them is an error.
local errors = {}
local notify = vim.notify
vim.notify = function(msg, level, opts)
  if level == vim.log.levels.ERROR then
    errors[#errors + 1] = msg
    return
  end
  return notify(msg, level, opts)
end

local panels = {
  { cmd = "AgentPanel", id = "agent", mod = "gpui.agent" },
  { cmd = "DebugPanel", id = "debug", mod = "gpui.debug" },
  { cmd = "FileTree", id = "file-tree", mod = "gpui.file_tree" },
  { cmd = "GitExplorer", id = "git-explorer", mod = "gpui.git_explorer" },
  { cmd = "LspStatus", id = "lsp-status", mod = "gpui.lsp_status" },
  { cmd = "MarkdownPreview", id = "markdown-preview", mod = "gpui.markdown_preview" },
  { cmd = "Outline", id = "outline", mod = "gpui.outline" },
  { cmd = "Problems", id = "problems", mod = "gpui.problems" },
  { cmd = "Registers", id = "registers", mod = "gpui.registers", opts = { system = false } },
  { cmd = "Tasks", id = "tasks", mod = "gpui.tasks" },
  -- Its toggle (like VS Code's Ctrl+`) hides the panel when the terminal has
  -- the cursor, else focuses it.
  {
    cmd = "Terminal",
    id = "terminal",
    mod = "gpui.terminal",
    opts = { shell = { "sh" } },
    in_view = function()
      t:wait(function()
        return widgets.terminal:view_win("term") ~= nil
      end)
      vim.api.nvim_set_current_win(widgets.terminal:view_win("term"))
    end,
  },
  { cmd = "Tests", id = "tests", mod = "gpui.tests" },
  { cmd = "UndoHistory", id = "undo-history", mod = "gpui.undo_history" },
}

for _, p in ipairs(panels) do
  require(p.mod).setup(p.opts)
end
-- :Search takes a query rather than the verbs, so it's only in the titles.
require("gpui.search").setup()
t:flush()

-- A panel's title (its tab, and the prefix of its messages) is its command's
-- name in words, in sentence case, without a trailing "Panel" (which is
-- only there so the command doesn't clash with another). The table spells
-- each one out, so a rename shows up here too.
local titles = {
  AgentPanel = "Agent",
  DebugPanel = "Debug",
  FileTree = "File tree",
  GitExplorer = "Git explorer",
  LspStatus = "LSP status",
  MarkdownPreview = "Markdown preview",
  Outline = "Outline",
  Problems = "Problems",
  Registers = "Registers",
  Search = "Search",
  Tasks = "Tasks",
  Terminal = "Terminal",
  Tests = "Tests",
  UndoHistory = "Undo history",
}
local acronyms = { Lsp = "LSP" }
local function title_for(cmd)
  local words = {}
  for word in cmd:gsub("Panel$", ""):gmatch("%u%l*") do
    words[#words + 1] = acronyms[word] or (#words > 0 and word:lower() or word)
  end
  return table.concat(words, " ")
end

local function is(have, want, what)
  assert(vim.deep_equal(have, want), what .. ": want " .. vim.inspect(want) .. ", have " .. vim.inspect(have))
end

step("titles match commands")
local ids = { Search = "search" }
for _, p in ipairs(panels) do
  ids[p.cmd] = p.id
end
local commands = vim.api.nvim_get_commands({})
for cmd, title in pairs(titles) do
  assert(ids[cmd], "the titles list a panel the spec doesn't set up: " .. cmd)
  is(title_for(cmd), title, ":" .. cmd .. "'s title by the rule")
  is(widgets[ids[cmd]].title, title, ":" .. cmd .. "'s widget title")
  local desc = commands[cmd] and commands[cmd].definition or ""
  assert(desc:find(title .. " panel: ", 1, true) == 1, ":" .. cmd .. "'s description names its panel: " .. desc)
end
for _, p in ipairs(panels) do
  assert(titles[p.cmd], "no title listed for :" .. p.cmd)
end

local function run(p, args)
  calls[p.id] = {}
  vim.cmd(p.cmd .. (args and (" " .. args) or ""))
  t:flush()
  return calls[p.id]
end

for _, p in ipairs(panels) do
  step(":" .. p.cmd)
  assert(widgets[p.id], p.cmd .. ": no widget " .. p.id)
  t:show(p.id, false)

  -- Bare: the panel gets the keyboard (focus, or focus_view for a panel
  -- showing a Neovim window), which shows its dock.
  local did = run(p)
  assert(did[1] == "focus" or did[1] == "focus_view", ":" .. p.cmd .. " focuses: " .. vim.inspect(did))
  t:show(p.id, false)

  -- toggle: shows it when hidden, hides it when showing.
  did = run(p, "toggle")
  is(did[#did], "show", ":" .. p.cmd .. " toggle, hidden")
  t:show(p.id)
  if p.in_view then
    p.in_view()
  end
  is(run(p, "toggle"), { "hide" }, ":" .. p.cmd .. " toggle, showing")

  -- close hides it, and does nothing more.
  is(run(p, "close"), { "hide" }, ":" .. p.cmd .. " close")
  t:show(p.id, false)

  -- Completion offers the verbs with the panel's own subcommands.
  local subs = vim.fn.getcompletion(p.cmd .. " ", "cmdline")
  for _, verb in ipairs({ "toggle", "close" }) do
    assert(vim.tbl_contains(subs, verb), ":" .. p.cmd .. " completes " .. verb .. ": " .. vim.inspect(subs))
  end
  is(vim.fn.getcompletion(p.cmd .. " tog", "cmdline"), { "toggle" }, ":" .. p.cmd .. " completes a prefix")

  -- A word it doesn't know is an error that lists the verbs.
  if p.cmd ~= "AgentPanel" then
    errors = {}
    run(p, "bogus")
    assert(#errors == 1 and errors[1]:match("toggle") and errors[1]:match("close"), vim.inspect(errors))
    -- Its messages start with the panel's title.
    assert(errors[1]:find(titles[p.cmd] .. ": ", 1, true) == 1, vim.inspect(errors))
  end
end

errors = {}
step(":AgentPanel close with more words is a prompt, not the verb")
local agent = require("gpui.agent")
local sent
local send = agent.send
agent.send = function(text)
  sent = text
end
is(run(panels[1], "close the file"), { "focus" }, ":AgentPanel close the file")
is(sent, "close the file", "the prompt sent")
agent.send = send

step(":Terminal close hides the panel and leaves the terminal running")
local term = require("gpui.terminal")
t:wait(function()
  return #term.list() == 1
end)
vim.cmd("Terminal close")
is(#term.list(), 1, "terminals after :Terminal close")

step(":Terminal kill closes an idle terminal without asking")
local asked = {}
local confirm = vim.fn.confirm
local answer = 2
vim.fn.confirm = function(msg, choices)
  asked[#asked + 1] = msg
  return answer
end
vim.cmd("Terminal kill")
t:wait(function()
  return #term.list() == 0
end)
is(asked, {}, "questions for an idle terminal")

step(":Terminal kill asks first while a program runs, naming it")
local busy = term.new({ cmd = { "sleep", "30" } })
t:wait(function()
  return require("neovim_gpui.process").terminal_busy(busy) ~= nil
end)
vim.cmd("Terminal kill")
t:wait(function()
  return #asked == 1
end)
is(asked, { "Stop sleep?" }, "the question")
is(#term.list(), 1, "terminals after Cancel")
answer = 1
vim.cmd("Terminal kill")
t:wait(function()
  return #term.list() == 0
end)
vim.fn.confirm = confirm

is(errors, {}, "no errors")
print("panel_commands_spec: all passed")
vim.cmd("qa!")
