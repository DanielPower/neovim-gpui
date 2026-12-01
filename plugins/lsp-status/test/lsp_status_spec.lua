-- The language servers' status item and panel, with in-process fake
-- servers, without the GUI. Run from the repository's root:
--   nvim --headless --clean -l plugins/lsp-status/test/lsp_status_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root .. "/plugins/lsp-status")

-- Progress in this plugin's own item; neovim-gpui's progress item is
-- checked at the end.
vim.g.neovim_gpui = { lsp_progress = false }
local t = require("neovim_gpui.testing").start()
local plain = require("neovim_gpui.testing").plain
local fake = dofile(root .. "/plugins/lsp-status/test/fake_server.lua")
local api = vim.api
local ID = "lsp-status"

local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
end
local function eq(a, b, what)
  check(vim.deep_equal(a, b), (what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a))
end

local dir = vim.fn.tempname()
vim.fn.mkdir(dir .. "/alpha", "p")
vim.fn.mkdir(dir .. "/beta", "p")
local log_file = dir .. "/lsp.log"
-- A big log: only its end is read.
local big = {}
for i = 1, 20000 do
  big[i] = ("[DEBUG][2026-11-30 10:00:00] line %05d %s"):format(i, string.rep("x", 40))
end
big[#big + 1] = "[ERROR][2026-11-30 10:00:01] rpc stderr: something broke"
vim.fn.writefile(big, log_file)

require("gpui.lsp_status").setup({ throttle = 20, poll = 50, log_path = log_file, log_lines = 300 })
local lsp_status = require("gpui.lsp_status")
local function st()
  return (lsp_status._state())
end
local _, tree, log, details = lsp_status._state()

local function status()
  t:flush()
  return t.status[ID] or {}
end
local function status_text()
  return plain(status().text or {})
end
local function settle(ms)
  vim.wait(ms or 80, function()
    return false
  end)
  t:flush()
end

----------------------------------------------------------------------------
-- No servers
----------------------------------------------------------------------------
check(status().icon == nil and status_text() == "", "no status item without servers", status())
t:show(ID)
settle()
check(t:find(ID, { t = "text", text = "No language servers running. Open a file a server is set up for (:help lsp-quickstart)" }), "empty state")

-- The log: the end of the file, whole lines, at most log_lines.
t:wait(function()
  local lines = t:log(log)
  return #lines > 0 and lines[#lines]:find("something broke", 1, true) ~= nil
end)
local lines = t:log(log)
check(#lines <= 301, "only the last lines are kept", #lines)
check(lines[1]:match("^%[DEBUG%]"), "starts at a whole line", lines[1])
-- Colours: the level tag is coloured, the rest isn't.
local raw = t.logs[log.id] or ""
check(raw:find("\27[31m[ERROR]\27[0m", 1, true), "error tag in red")
check(raw:find("\27[2m[DEBUG]\27[0m", 1, true), "debug tag dimmed")

-- Lines added later are tailed.
local f = io.open(log_file, "a")
f:write("[WARN][2026-11-30 10:00:02] appended\n")
f:close()
t:wait(function()
  local l = t:log(log)
  return l[#l] == "[WARN][2026-11-30 10:00:02] appended" or l[#l - 1] == "[WARN][2026-11-30 10:00:02] appended"
end)
-- A truncated log starts again.
vim.fn.writefile({ "[INFO][2026-11-30 11:00:00] fresh start" }, log_file)
t:wait(function()
  local l = t:log(log)
  return #l <= 2 and l[1] == "[INFO][2026-11-30 11:00:00] fresh start"
end)
-- A missing log file: empty.
vim.fn.delete(log_file)
t:wait(function()
  return #t:log(log) == 0
end)
vim.fn.writefile({ "[START][2026-11-30 11:00:00] LSP logging initiated" }, log_file)
t:wait(function()
  return #t:log(log) >= 1
end)

----------------------------------------------------------------------------
-- A server
----------------------------------------------------------------------------
vim.fn.writefile({ "a" }, dir .. "/alpha/main.x")
vim.cmd.edit(dir .. "/alpha/main.x")
local buf_a = api.nvim_get_current_buf()
local cfg_alpha = {
  name = "alpha",
  cmd = fake.cmd({ name = "alpha", server_info = { name = "alpha-ls", version = "2.3.1" } }),
  root_dir = dir .. "/alpha",
  settings = { alpha = { strict = true } },
}
local id1 = vim.lsp.start(cfg_alpha)
t:wait(function()
  local c = vim.lsp.get_client_by_id(id1)
  return c and c.initialized
end)
settle()
eq(status().icon, "server")
eq(status_text(), "alpha", "idle: the current buffer's servers")
check(status().tooltip:find("alpha: ready", 1, true), "tooltip lists servers", status().tooltip)

local key_a = "c\31alpha\31" .. dir .. "/alpha"
local root_a = "r\31" .. dir .. "/alpha"
eq(t:outline(tree), { root_a, "  " .. key_a }, "servers under their root")
local row = tree:get(key_a)
eq(row.icon, "circle-check")
eq(row.desc, "ready \u{b7} 1 buffer")
eq(row.badge[1][1], "2.3.1", "server version")
eq(row.badge[1].mono, true, "in mono")
check(t:find(ID, { t = "split", id = "servers" }), "servers and log in a split")
eq(tree:get(root_a).text, "alpha")
eq(vim.tbl_map(function(a)
  return a.id
end, t:actions(tree, key_a)), { "restart", "stop", "info" })
eq(t:actions(tree, root_a), {}, "roots have no actions")

----------------------------------------------------------------------------
-- Progress
----------------------------------------------------------------------------
local srv = fake.servers.alpha
srv.progress("idx", { kind = "begin", title = "Indexing", percentage = 0 })
settle()
eq(status().busy, true, "a spinner while busy")
eq(status().icon, "server")
eq(status_text(), "alpha: Indexing 0%")
check(tree:get(key_a).busy, "busy row")
local before = #t:ops("status")
for i = 1, 200 do
  srv.progress("idx", { kind = "report", message = i .. "/1830", percentage = math.floor(i / 18.3) })
end
settle()
check(#t:ops("status") - before <= 3, "progress is throttled", #t:ops("status") - before)
eq(status_text(), "alpha: Indexing 200/1830", "the message wins over the percentage")
eq(tree:get(key_a).desc, "Indexing 200/1830")

-- A second server working at the same time.
vim.fn.writefile({ "b" }, dir .. "/beta/b.y")
vim.cmd.edit(dir .. "/beta/b.y")
local buf_b = api.nvim_get_current_buf()
local id2 = vim.lsp.start({ name = "beta", cmd = fake.cmd({ name = "beta" }), root_dir = dir .. "/beta" })
t:wait(function()
  local c = vim.lsp.get_client_by_id(id2)
  return c and c.initialized
end)
fake.servers.beta.progress(7, { kind = "begin", title = "Loading", message = "workspace" })
settle()
check(status_text():find("(+1)", 1, true), "more than one working", status_text())
-- With neovim-gpui's progress item on, it shows the work, not this item.
vim.g.neovim_gpui = nil
fake.servers.beta.progress(7, { kind = "report", message = "more" })
settle()
check(not status().busy, "no second spinner", status())
check(t.status.progress and t.status.progress.busy, "in the progress item")
vim.g.neovim_gpui = { lsp_progress = false }
fake.servers.beta.progress(7, { kind = "end" })
srv.progress("idx", { kind = "end", message = "done" })
settle()
eq(status().icon, "server", "idle again")
check(not status().busy, "no spinner when idle")
eq(status_text(), "beta", "the current buffer's server")
check(not tree:get(key_a).busy, "not busy")
eq(#t:rows(tree), 4, "two roots, two servers")

-- No server on the current buffer: just the icon.
vim.cmd.enew()
settle()
eq(status_text(), "", "no names for a buffer without servers")
eq(status().icon, "server")

----------------------------------------------------------------------------
-- Stop, restart, crash
----------------------------------------------------------------------------
t:action(tree, key_a, "stop")
t:wait(function()
  return vim.lsp.get_client_by_id(id1) == nil
end)
settle()
eq(tree:get(key_a).icon, "circle-stop")
eq(tree:get(key_a).desc, "stopped")
eq(vim.tbl_map(function(a)
  return a.id
end, t:actions(tree, key_a)), { "restart", "info", "dismiss" })

t:action(tree, key_a, "restart")
local id3
t:wait(function()
  local c = vim.lsp.get_clients({ name = "alpha" })[1]
  id3 = c and c.id
  return c and c.initialized and c.attached_buffers[buf_a]
end)
check(id3 ~= id1, "a new client")
settle()
eq(tree:get(key_a).icon, "circle-check", "running again, same row")

-- Restarting a running server stops it first.
t:select(tree, key_a)
t:action(tree, key_a, "restart")
local id4
t:wait(function()
  local c = vim.lsp.get_clients({ name = "alpha" })[1]
  id4 = c and c.id
  return c and c.id ~= id3 and c.initialized
end)
check(vim.lsp.get_client_by_id(id3) == nil, "the old one went")

-- A crash keeps the row, with the exit code.
fake.servers.alpha.crash(3)
t:wait(function()
  return st().servers[key_a].state == "exited"
end)
settle()
eq(tree:get(key_a).desc, "exited with code 3")
eq(tree:get(key_a).icon, "circle-x")
eq(status().icon, "circle-x", "status shows the failure")
eq(status_text(), "alpha exited")

-- Details, like checkhealth.
t:action(tree, key_a, "info")
eq(st().view, "details")
local md = details.text
check(md:find("## alpha", 1, true), "details title", md)
check(md:find("exited with code 3", 1, true), "details state", md)
check(md:find('"strict":true', 1, true), "settings", md)
t:find(ID, { t = "markdown" })
-- Selecting another server follows in the details.
local key_b = "c\31beta\31" .. dir .. "/beta"
t:select(tree, key_b)
check(details.text:find("## beta", 1, true), "details follow the selection")
check(details.text:find("**Capabilities:** codeAction, hover", 1, true), "capabilities", details.text)
check(details.text:find("**Server:** beta 1.0.0", 1, true), "server info", details.text)
check(details.text:find("b.y", 1, true), "buffers", details.text)
-- Back to the log with the view key.
assert(t:key(ID, "v"))
eq(st().view, "log")
check(t:find(ID, { t = "log" }), "log view")

-- Dismiss the crashed one.
t:action(tree, key_a, "dismiss")
settle()
check(tree:get(key_a) == nil, "dismissed")
eq(status().icon, "server", "no failure left")

----------------------------------------------------------------------------
-- The log level
----------------------------------------------------------------------------
local lvl = vim.lsp.log.get_level()
t:choose(ID, { tooltip = "What the LSP log records" }, vim.log.levels.DEBUG)
eq(vim.lsp.log.get_level(), vim.log.levels.DEBUG)
vim.lsp.log.set_level(lvl)

----------------------------------------------------------------------------
-- Hidden, commands, the status click
----------------------------------------------------------------------------
t:show(ID, false)
local tree_ops = #t:ops("tree")
fake.servers.beta.progress("x", { kind = "begin", title = "Busy" })
settle()
eq(#t:ops("tree"), tree_ops, "no panel work while hidden")
vim.cmd.buffer(buf_b)
settle()
eq(status_text(), "beta: Busy", "the status item still updates")
fake.servers.beta.progress("x", { kind = "end" })

local shows = #t:ops("show")
t.gui._event(status().on_click["$fn"])
eq(#t:ops("show"), shows + 1, "status click shows the panel")
t:show(ID)
local hides = #t:ops("hide")
t.gui._event(status().on_click["$fn"])
eq(#t:ops("hide"), hides + 1, "and hides it")

vim.cmd("LspStatus stop beta")
t:wait(function()
  return #vim.lsp.get_clients({ name = "beta" }) == 0
end)
vim.cmd("LspStatus restart")
t:wait(function()
  local c = vim.lsp.get_clients({ name = "beta" })[1]
  return c and c.initialized
end)
eq(vim.fn.getcompletion("LspStatus ", "cmdline"), { "toggle", "log", "details", "restart", "stop" })
eq(vim.fn.getcompletion("LspStatus restart ", "cmdline"), { "beta" })
local focus = #t:ops("focus")
vim.cmd("LspStatus")
eq(#t:ops("focus"), focus + 1)

for _, c in ipairs(vim.lsp.get_clients()) do
  c:stop(true)
end
vim.fn.delete(dir, "rf")
print("ok")
