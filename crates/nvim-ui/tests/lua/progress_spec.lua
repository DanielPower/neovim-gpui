-- Progress messages (nvim_echo with kind = "progress") in the status bar.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/progress_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local t = require("neovim_gpui.testing").start()
local api = vim.api

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

local function settle()
  vim.wait(30, function()
    return false
  end)
  t:flush()
end

local function item_text()
  local op = t.status.progress
  if not op then
    return nil
  end
  local out = {}
  for _, s in ipairs(op.text or {}) do
    out[#out + 1] = s.text or s[1]
  end
  return table.concat(out)
end

local function echo(text, opts)
  return api.nvim_echo({ { text } }, false, vim.tbl_extend("force", { kind = "progress", source = "spec" }, opts))
end

-- Nothing running: no item.
settle()
eq(t.status.progress, nil, "no item while idle")

-- A task starts, moves on, and another joins.
local a = echo("scanning", { title = "Index", percent = 10, status = "running" })
settle()
eq(item_text(), "Index: scanning 10%")
eq(t.status.progress.busy, true, "spinner")
eq(t.status.progress.on_click, nil, "nothing to cancel")
echo("parsing", { id = a, title = "Index", percent = 40, status = "running" })
local b = echo("", { title = "Build", status = "running", data = { cancellable = true } })
settle()
eq(item_text(), "Build (+1)", "the newest, and how many more")
eq(t.status.progress.tooltip, "Index: parsing 40%\nBuild\nClick to cancel")

-- Cancel: the owner hears about it through the Progress event.
local asked
api.nvim_create_autocmd("Progress", {
  pattern = "spec",
  callback = function(ev)
    if ev.data.status == "cancel" then
      asked = ev.data.id
    end
  end,
})
t:status_click("progress")
local p = t:answer(1)
eq(p ~= nil, true)
eq(asked, b, "the owner was asked to cancel")
settle()
eq(item_text(), "Index: parsing 40%", "a cancelled task goes")

-- Done: the item goes. A failure is a notification.
echo("done", { id = a, title = "Index", percent = 100, status = "success" })
settle()
eq(t.status.progress, nil, "no item once all are done")
local c = echo("", { title = "Deploy", status = "running" })
echo("permission denied", { id = c, title = "Deploy", status = "failed" })
settle()
local n = t:notices()
eq(n[#n].text, "Deploy: permission denied")
eq(n[#n].level, vim.log.levels.ERROR)

-- gui.task: a handle that does the bookkeeping.
local gui = require("neovim_gpui")
local cancelled = 0
local task = gui.task({ title = "Lint", text = "a.lua", source = "spec", on_cancel = function()
  cancelled = cancelled + 1
end })
eq(type(task.id), "number", "a real handle")
settle()
eq(item_text(), "Lint: a.lua")
task:update("b.lua", 50)
settle()
eq(item_text(), "Lint: b.lua 50%")
eq(t.status.progress.tooltip, "Lint: b.lua 50%\nClick to cancel")
t:status_click("progress")
t:answer(1)
settle()
eq(cancelled, 1, "on_cancel ran")
eq(t.status.progress, nil, "a cancelled task goes")
local seen = #t:notices()
task:done("failed")
settle()
eq(cancelled, 1, "done after cancel does nothing more")
eq(#t:notices(), seen, "not even a failure notification")
-- Ending it ourselves, even as a cancel, doesn't call on_cancel.
local own = gui.task({ title = "Own", on_cancel = function()
  cancelled = cancelled + 1
end })
own:done("cancel")
settle()
eq(cancelled, 1, "our own cancel")
-- notify = false: a failure the owner reports itself.
local before = #t:notices()
local quiet = gui.task({ title = "Quiet", notify = false })
quiet:done("failed", "nope")
settle()
eq(#t:notices(), before, "no notification")
eq(t.status.progress, nil)

-- Language servers' $/progress comes through as progress messages.
local function lsp(token, value)
  api.nvim_exec_autocmds("LspProgress", {
    pattern = value.kind,
    data = { client_id = 999, params = { token = token, value = value } },
  })
end
lsp("t1", { kind = "begin", title = "Indexing", percentage = 0 })
lsp("t1", { kind = "report", message = "3/10 crates", percentage = 30 })
settle()
eq(item_text(), "LSP: Indexing: 3/10 crates 30%")
lsp("t1", { kind = "end" })
settle()
eq(t.status.progress, nil, "the server's work is done")
-- A server that goes away mid-task takes its tasks with it.
lsp("t3", { kind = "begin", title = "Indexing" })
settle()
eq(item_text(), "LSP: Indexing")
require("neovim_gpui.progress")._on_lsp_detach(999)
settle()
eq(t.status.progress, nil, "gone with its server")

-- lsp_progress = false leaves it out.
vim.g.neovim_gpui = { lsp_progress = false }
lsp("t2", { kind = "begin", title = "Indexing" })
settle()
eq(t.status.progress, nil, "turned off")

print("ok")
