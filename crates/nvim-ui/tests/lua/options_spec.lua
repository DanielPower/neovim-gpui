-- Checking options: require("neovim_gpui").check_opts, g:neovim_gpui, and
-- the bundled plugins' setup(). Run from the repository's root:
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/options_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
local root = vim.fn.fnamemodify(here .. "/../../../..", ":p"):gsub("/$", "")
vim.opt.rtp:prepend(here .. "/../../runtime")
vim.opt.rtp:prepend(root)
vim.o.swapfile = false

local t = require("neovim_gpui.testing").start()
local gui = t.gui
local options = require("neovim_gpui.options")

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

-- Warnings, as vim.notify gets them.
local warnings = {}
local notify = vim.notify
vim.notify = function(msg, level, ...)
  if level == vim.log.levels.WARN then
    warnings[#warnings + 1] = msg
  end
  return notify(msg, level, ...)
end
local function take()
  local out = warnings
  warnings = {}
  return out
end

local function step(what)
  print("  " .. what)
end

local defaults = {
  show_hidden = true,
  debounce = 150,
  hide = { ".git" },
  sources = { cargo = true, npm = true },
  empty = {},
}

step("an unknown option, with a near miss")
eq(gui.check_opts("demo.setup", defaults, { show_hiden = false }), {
  "demo.setup: show_hiden: unknown option (did you mean show_hidden?)",
})
eq(take(), { "demo.setup: show_hiden: unknown option (did you mean show_hidden?)" })

step("an unknown option with nothing near")
eq(gui.check_opts("demo.setup", defaults, { colour_scheme = 1 }), { "demo.setup: colour_scheme: unknown option" })
take()

step("a wrong type")
eq(gui.check_opts("demo.setup", defaults, { debounce = "fast" }), {
  "demo.setup: debounce: expected number, got string",
})
take()

step("nested tables, one level down")
eq(gui.check_opts("demo.setup", defaults, { sources = { carg = false, npm = "no" } }), {
  "demo.setup: sources.carg: unknown option (did you mean cargo?)",
  "demo.setup: sources.npm: expected boolean, got string",
})
take()
-- Lists and empty tables take anything.
eq(gui.check_opts("demo.setup", defaults, { hide = { "a", "b" }, empty = { x = 1 } }), {})

step("the allow-list: nil-able options, more types, values")
local extra = {
  shell = { "string", "table" },
  on_done = true,
  sort = { "string", values = { "name", "position" } },
}
eq(gui.check_opts("demo.setup", defaults, { shell = { "zsh" }, on_done = print, sort = "name" }, extra), {})
eq(gui.check_opts("demo.setup", defaults, { shell = 1, sort = "size" }, extra), {
  "demo.setup: shell: expected string|table, got number",
  'demo.setup: sort: expected "name"|"position", got "size"',
})
take()

step("each problem warns once")
gui.check_opts("demo.setup", defaults, { show_hiden = false, debounce = "x" })
eq(take(), {})
gui.check_opts("demo.setup", defaults, { show_hiden = false, debounce = true })
eq(take(), { "demo.setup: debounce: expected number, got boolean" })

step("never throws")
eq(gui.check_opts("demo.setup", defaults, "yes"), { "demo.setup: expected table, got string" })
eq(gui.check_opts("demo.setup", nil, { a = 1 }), { "demo.setup: a: unknown option" })
eq(gui.check_opts("demo.setup", defaults, nil), {})
eq(gui.check_opts("demo.setup", defaults, { [1] = "x", [true] = 2 }), {
  "demo.setup: 1: unknown option",
  "demo.setup: true: unknown option",
})
take()

step("closest ids: - and _ are the same")
eq(options.closest("file_tree", options.BUNDLED_WIDGETS), "file-tree")
eq(options.closest("problem", options.BUNDLED_WIDGETS), "problems")
eq(options.closest("xyz", options.BUNDLED_WIDGETS), nil)

step("g:neovim_gpui: one warning for every problem, once")
eq(options.config_problems(nil), {})
eq(options.config_problems({ density = "compact", hover = { font_scale = 0.8 }, tabs_close = "hide" }), {})
eq(options.config_problems(true), { "g:neovim_gpui: expected table, got boolean" })
local bad = {
  densty = "compact",
  tab = false,
  hover = 0.8,
  tabs_close = "hidden",
  density = "tight",
}
local problems = options.check_config(bad)
eq(problems, {
  'g:neovim_gpui.density: expected "comfortable"|"compact", got "tight"',
  "g:neovim_gpui.densty: unknown option (did you mean density?)",
  "g:neovim_gpui.hover: expected boolean|table, got number",
  "g:neovim_gpui.tab: unknown option (did you mean tabs?)",
  'g:neovim_gpui.tabs_close: expected "hide", got "hidden"',
})
local w = take()
eq(#w, 1, vim.inspect(w))
assert(w[1]:find("g:neovim_gpui.hover: expected boolean|table, got number", 1, true), w[1])
assert(w[1]:find(":checkhealth neovim_gpui", 1, true), w[1])
-- The hook running again (:connect) says nothing new.
options.check_config(bad)
eq(take(), {})
eq(options.config_problems({ hover = { font_scal = 1 } }), {
  "g:neovim_gpui.hover.font_scal: unknown option (did you mean font_scale?)",
})

-- The bundled plugins, by module, from the table in plugins/README.md.
local readme = table.concat(vim.fn.readfile(root .. "/plugins/README.md"), "\n")
local modules = {} -- section heading -> module
for name, module in readme:gmatch("\n| %[([^%]]+)%]%([^)]*%) | `(gpui%.[%w_]+)` |") do
  modules[name] = module
end
local plugins = vim.tbl_values(modules)
table.sort(plugins)
eq(#plugins, #vim.fn.glob(root .. "/lua/gpui/*/init.lua", false, true), "every plugin is in the README's table")

step("the known widget ids and options match the docs")
-- The Panels column of the README's table.
local panels = {}
for cell in readme:gmatch("\n| %[[^%]]+%]%([^)]*%) | `gpui%.[%w_]+` | ([^|]*) |") do
  for id in cell:gmatch("`([^`]+)`") do
    panels[#panels + 1] = id
  end
end
table.sort(panels)
local bundled = vim.deepcopy(options.BUNDLED_WIDGETS)
table.sort(bundled)
eq(bundled, panels, "BUNDLED_WIDGETS is the README's panels")
-- The options table in docs/configuration.md.
local documented = {}
local in_options = false
for line in io.lines(root .. "/docs/configuration.md") do
  if line:match("^## ") then in_options = line == "## Options" end
  local key = in_options and line:match("^| `([%w_]+)` |")
  if key then documented[#documented + 1] = key end
end
table.sort(documented)
local known = vim.tbl_keys(options.OPTIONS)
table.sort(known)
eq(known, documented, "OPTIONS is docs/configuration.md's options")

step("every plugin warns about a typo in setup(), and still sets up")
for _, module in ipairs(plugins) do
  local ok, err = pcall(function()
    require(module).setup({ not_an_option = true })
  end)
  assert(ok, module .. ": " .. tostring(err))
  local got = take()
  eq(got, { module .. ".setup: not_an_option: unknown option" }, module)
end

step("near misses in two plugins' setup()")
require("gpui.file_tree").setup({ show_hiden = true })
eq(take(), { "gpui.file_tree.setup: show_hiden: unknown option (did you mean show_hidden?)" })
require("gpui.terminal").setup({ startinsert = true })
eq(take(), { "gpui.terminal.setup: startinsert: unknown option (did you mean start_insert?)" })
require("gpui.problems").setup({ severity = "warning" })
eq(take(), { 'gpui.problems.setup: severity: expected "all"|"error"|"warn"|"info", got "warning"' })

step("the README's examples raise no warning")
-- Options are given in the README as `setup(...)` calls, and inline as
-- `key = value` in a plugin's section. `...` stands for more, which Lua
-- reads as nothing.
local examples = {} -- { module, opts source }
for module, args in readme:gmatch('require%("(gpui%.[%w_]+)"%)%.setup(%b())') do
  examples[#examples + 1] = { module, args:sub(2, -2) }
end
-- Options of other plugins' setup() shown in a section.
local not_ours = { consumers = true } -- neotest's
local section
for line in (readme .. "\n"):gmatch("([^\n]*)\n") do
  section = line:match("^## (.+)") or section
  local module = section and modules[section]
  if module then
    for args in line:gmatch("`setup(%b())`") do
      examples[#examples + 1] = { module, args:sub(2, -2) }
    end
    for snippet in line:gmatch("`([%a_]+ = [^`]+)`") do
      if not not_ours[snippet:match("^[%a_]+")] then
        examples[#examples + 1] = { module, "{ " .. snippet .. " }" }
      end
    end
  end
end
assert(#examples >= 12, "found the examples: " .. vim.inspect(examples))
for _, ex in ipairs(examples) do
  local module, src = ex[1], ex[2]
  local chunk = assert(loadstring("return " .. (src == "" and "nil" or src)), src)
  local ok, opts = pcall(chunk)
  assert(ok, src .. ": " .. tostring(opts))
  -- A placeholder (cmd = { ... }) can fail later in setup(); the options
  -- are checked first.
  pcall(require(module).setup, opts)
  eq(take(), {}, module .. ".setup(" .. src .. ")")
end

print("ok")
os.exit(0)
