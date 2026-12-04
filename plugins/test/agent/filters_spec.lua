-- The Agent panel's filter fields: Enter keeps what's typed, so the list
-- stays filtered by text the user can see. Run from the repository's root:
--   nvim --headless --clean -l plugins/test/agent/filters_spec.lua

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h:h:h")
vim.opt.rtp:prepend(root .. "/crates/nvim-ui/runtime")
vim.opt.rtp:prepend(root)

local dir = vim.fn.tempname()
vim.fn.mkdir(dir, "p")
for _, name in ipairs({ "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME" }) do
  vim.env[name] = dir .. "/" .. name:lower()
end

local t = require("neovim_gpui.testing").start()
local ID = "agent"

local passed = 0
local function check(cond, what, extra)
  if not cond then
    error(what .. (extra ~= nil and (": " .. vim.inspect(extra)) or ""), 2)
  end
  passed = passed + 1
end
local function eq(a, b, what)
  check(vim.deep_equal(a, b), (what or "not equal") .. "\nwant " .. vim.inspect(b) .. "\nhave " .. vim.inspect(a))
end

local reg_file = dir .. "/registry.json"
vim.fn.writefile({ vim.json.encode({
  version = "1.0.0",
  agents = {
    { id = "fake", name = "Fake Agent", version = "1.0.0", description = "For tests", distribution = {} },
    { id = "other", name = "Other Agent", version = "1.0.0", description = "Also for tests", distribution = {} },
  },
}) }, reg_file)

local agent = require("gpui.agent")
agent.setup({ agents = {}, registry = reg_file })
t:show(ID)

local function has_text(text)
  return t:find(ID, { t = "text", text = text }) ~= nil
end

-- The registry's filter.
agent.browse()
t:wait(function()
  return agent._state().registry.count == 2
end)
check(has_text("Fake Agent") and has_text("Other Agent"), "both agents listed")
local field = t:find(ID, { t = "input", key = "registry-filter" })
check(field, "a registry filter")
eq(field.clear_on_submit, false, "Enter keeps the registry filter's text")
t:type(ID, "registry-filter", "fake", true)
t:wait(function()
  return not has_text("Other Agent")
end, 1000)
check(has_text("Fake Agent"), "still filtered after Enter")

-- The thread history's filter.
agent.history()
t:wait(function()
  field = t:find(ID, { t = "input", key = "history-filter" })
  return field ~= nil
end, 1000)
eq(field.clear_on_submit, false, "Enter keeps the thread filter's text")

print(("filters_spec: %d checks passed"):format(passed))
