-- The PopUp menu's entries for the GUI, past Neovim's menu grid (#253).
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/popup_menu_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local P = require("neovim_gpui.popup_menu")

-- Neovim's own MenuPopup handler enables entries of its default menu,
-- which these tests replace.
for _, au in ipairs(vim.api.nvim_get_autocmds({ event = "MenuPopup" })) do
  vim.api.nvim_del_autocmd(au.id)
end

local failures = 0
local function test(name, fn)
  local ok, err = pcall(fn)
  if not ok then
    failures = failures + 1
    io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
  end
end

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

-- A PopUp menu of its own, without Neovim's default entries.
local function menu(cmds)
  pcall(vim.cmd, "aunmenu PopUp")
  for _, cmd in ipairs(cmds) do
    vim.cmd(cmd)
  end
end

test("entries: separators, and only those enabled in the mode", function()
  menu({
    "amenu PopUp.One :let g:x = 1<CR>",
    "amenu PopUp.-sep- <Nop>",
    "amenu PopUp.Two :let g:x = 2<CR>",
    "nmenu PopUp.Normal\\ only :let g:x = 3<CR>",
    "amenu PopUp.Three :let g:x = 4<CR>",
    "amenu disable PopUp.Three",
  })
  eq(P.entries("n"), { "One", "", "Two", "Normal only" }, "Normal mode")
  eq(P.entries("i"), { "One", "", "Two" }, "Insert mode: no nmenu, no disabled")
end)

test("entries: none to tell with a submenu", function()
  menu({
    "amenu PopUp.One :let g:x = 1<CR>",
    "amenu PopUp.More.Deeper :let g:x = 2<CR>",
  })
  eq(P.entries("n"), nil)
end)

-- setup() sends the entries from the last MenuPopup handler, after the
-- config's own have enabled or disabled entries.
test("setup: sent after the other MenuPopup handlers", function()
  menu({
    "amenu PopUp.One :let g:x = 1<CR>",
    "amenu PopUp.Two :let g:x = 2<CR>",
  })
  local sent = {}
  local rpcnotify = vim.rpcnotify
  vim.rpcnotify = function(chan, method, entries)
    sent[#sent + 1] = { chan = chan, method = method, entries = entries }
  end
  local ok, err = pcall(function()
    local group = vim.api.nvim_create_augroup("popup_menu_spec", { clear = true })
    -- One of the config's, added before the GUI's (at VimEnter).
    vim.api.nvim_create_autocmd("MenuPopup", {
      callback = function()
        vim.cmd("amenu disable PopUp.Two")
      end,
    })
    P.setup(7, "neovim_gpui.popup_menu", group)
    vim.api.nvim_exec_autocmds("MenuPopup", { pattern = "n" })
    eq(#sent, 1, "one notification")
    eq(sent[1].chan, 7)
    eq(sent[1].method, "neovim_gpui.popup_menu")
    eq(sent[1].entries, { "One" }, "Two disabled by the config first")

    -- One added later, which runs after the GUI's: that menu gets no list
    -- (its handler may change what shows), and the GUI's moves to the end.
    vim.cmd("amenu enable PopUp.Two")
    vim.api.nvim_create_autocmd("MenuPopup", {
      callback = function()
        vim.cmd("amenu enable PopUp.Two")
      end,
    })
    vim.api.nvim_exec_autocmds("MenuPopup", { pattern = "n" })
    eq(#sent, 2)
    eq(sent[2].entries, {}, "not last: nothing to go by")
    local all = vim.api.nvim_get_autocmds({ event = "MenuPopup" })
    eq(all[#all].group_name, "popup_menu_spec", "the GUI's handler moved to the end")

    -- The next menu: after both of the config's handlers.
    vim.api.nvim_exec_autocmds("MenuPopup", { pattern = "n" })
    eq(#sent, 3, "one notification each time")
    eq(sent[3].entries, { "One", "Two" }, "Two enabled again by the later handler")
  end)
  vim.rpcnotify = rpcnotify
  if not ok then
    error(err, 0)
  end
end)

if failures > 0 then
  io.stderr:write(failures .. " failed\n")
  os.exit(1)
end
print("popup_menu_spec: ok")
