-- #313, #314: a window that attaches to a Neovim another window drew
-- (`:connect` after a detach) starts with no panel shown and none focused,
-- so the panel's on_show and on_focus run again when it shows and focuses
-- it, and it gets the notification that is still open.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/reconnect_state_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local testing = require("neovim_gpui.testing")
local first = testing.start()
local gui = require("neovim_gpui")

local calls = {}
local panel = gui.widget({
  id = "panel",
  title = "Panel",
  on_show = function() calls[#calls + 1] = "show" end,
  on_hide = function() calls[#calls + 1] = "hide" end,
  on_focus = function() calls[#calls + 1] = "focus" end,
  on_blur = function() calls[#calls + 1] = "blur" end,
})
panel:set({ t = "col" })
gui.layout({ left = { "panel" } })
-- A notification that waits for an answer.
local answered = false
local notice = gui.notify("Part 1 passed", vim.log.levels.INFO, {
  actions = { { label = "Scaffold part 2", on_click = function() answered = true end } },
})
-- And one that would go after a few seconds, still up when the window goes.
local plain = gui.notify("Saved", vim.log.levels.INFO)
first:flush()
assert(#first.notified == 2, "the first window shows the notifications")
-- The first window shows the panel with the keyboard in it, then goes away
-- (closed: it detaches, and says nothing more).
first:show("panel")
first:focus("panel")
assert(vim.deep_equal(calls, { "show", "focus" }), vim.inspect(calls))

-- The next window draws the panel, hidden, and nothing has the keyboard:
-- the panel is blurred and hidden, as the last window's focus and show had
-- it, so its callbacks stay balanced.
calls = {}
local next = testing.start()
next:flush()
local errors = {}
if not vim.deep_equal(calls, { "blur", "hide" }) then
  errors[#errors + 1] = "on_blur/on_hide when the new window attaches: expected { blur, hide }, got "
    .. vim.inspect(calls)
end
calls = {}
if notice:is_open() and #next.notified == 0 then
  errors[#errors + 1] = "the notification is still open in Lua (is_open()) but the new window never got it"
end
-- The one without buttons isn't sent again, and is closed.
if #next.notified > 1 or plain:is_open() then
  errors[#errors + 1] = "the notification without buttons: sent "
    .. #next.notified
    .. " notifications, is_open() "
    .. tostring(plain:is_open())
end
if panel.visible then
  errors[#errors + 1] = "the panel is still `visible` though the new window hasn't shown it"
end
if panel.focused then
  errors[#errors + 1] = "the panel is still `focused` though the new window has the keyboard in the editor"
end
-- The user opens the dock and focuses the panel.
next:show("panel")
next:focus("panel")
if not vim.deep_equal(calls, { "show", "focus" }) then
  errors[#errors + 1] = "on_show/on_focus in the new window: expected { show, focus }, got " .. vim.inspect(calls)
end
if #errors > 0 then
  error(table.concat(errors, "\n"))
end
print("ok")
