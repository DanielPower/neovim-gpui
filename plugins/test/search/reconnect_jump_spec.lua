-- #313 (#282 with #296): the window is closed with the keyboard in the
-- Search panel after a browse. The next window that `:connect`s starts
-- with the keyboard in the editor, so its first browse in Search adds a
-- jump and Ctrl+O comes back.
--   nvim --headless --clean -l plugins/test/search/reconnect_jump_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local testing = require("neovim_gpui.testing")
local t = testing.start()
local api = vim.api
local ID = "search"
assert(vim.fn.executable("rg") == 1, "these tests need ripgrep (rg)")

local dir = vim.fn.resolve(vim.fn.tempname())
vim.fn.mkdir(dir, "p")
vim.fn.writefile({ "local foo = 1", "print(foo)", "foobar = foo + 1", "" }, dir .. "/a.lua")
vim.cmd.cd(dir)

local panel = require("gpui.search")
panel.setup({ debounce = 10, typing_pause = 0 })
local state, tree = panel._state()
t:show(ID)
panel.open({ query = "foo" })
t:wait(function()
  return state.run ~= nil and state.run.status ~= "running" and not state.run.flush_pending
end)
t:flush()

-- A browse in the first window, the keyboard still in the panel when the
-- window goes.
vim.cmd.edit("a.lua")
t:focus(ID)
t:select(tree, "m\31a.lua\0313")
t:flush()

-- The next window: the keyboard in the editor. The user moves, then
-- browses Search's results, then Enter.
local next = testing.start()
next:flush()
next:show(ID)
vim.cmd.edit("a.lua")
local a_buf = api.nvim_get_current_buf()
api.nvim_win_set_cursor(0, { 2, 0 })
vim.cmd("clearjumps")
next:focus(ID)
next:select(tree, "m\31a.lua\0311")
next:open(tree, "m\31a.lua\0313", "key")
next:flush()
local jumps = vim.tbl_map(function(j)
  return { j.bufnr, j.lnum }
end, vim.fn.getjumplist()[1])
if not vim.deep_equal(jumps, { { a_buf, 2 } }) then
  error("want one jump at the pre-browse spot { a.lua, 2 }, have " .. vim.inspect(jumps))
end
print("ok")
