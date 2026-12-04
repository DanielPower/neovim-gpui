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

step("renamed options: the value moves to the new name, with one warning")
local renamed = { wait = "debounce", hidden = "show_hidden" }
local problems, moved = gui.check_opts("demo.setup", defaults, { wait = 50, hide = { "x" } }, nil, renamed)
eq(problems, { 'demo.setup: "wait" is now "debounce"' })
eq(moved, { debounce = 50, hide = { "x" } })
eq(take(), { 'demo.setup: "wait" is now "debounce"' })
-- Once per Neovim.
gui.check_opts("demo.setup", defaults, { wait = 60 }, nil, renamed)
eq(take(), {})
-- The new name's type is checked, and the old one isn't unknown.
eq(gui.check_opts("demo.setup", defaults, { wait = "x" }, nil, renamed), {
  'demo.setup: "wait" is now "debounce"',
  "demo.setup: debounce: expected number, got string",
})
take()
-- Both given: the new one wins.
problems, moved = gui.check_opts("demo.setup", defaults, { wait = 1, debounce = 2 }, nil, renamed)
eq(problems, { 'demo.setup: "wait" is now "debounce" (both are given: using "debounce")' })
eq(moved, { debounce = 2 })
take()
-- The caller's table is left alone, and one with nothing renamed comes back.
local given = { hidden = false }
_, moved = gui.check_opts("demo.setup", defaults, given, nil, renamed)
eq(given, { hidden = false })
eq(moved, { show_hidden = false })
take()
given = { debounce = 3 }
eq(select(2, gui.check_opts("demo.setup", defaults, given, nil, renamed)) == given, true)
eq(select(2, gui.check_opts("demo.setup", defaults, nil, nil, renamed)), nil)
eq({ gui.check_opts("demo.setup", defaults, "yes", nil, renamed) }, { { "demo.setup: expected table, got string" }, "yes" })
take()

step("closest ids: - and _ are the same")
eq(options.closest("file_tree", options.BUNDLED_WIDGETS), "file-tree")
eq(options.closest("problem", options.BUNDLED_WIDGETS), "problems")
eq(options.closest("xyz", options.BUNDLED_WIDGETS), nil)

step("closest ids: two letters swapped are one edit (#330)")
eq(options._distance("titel", "title"), 1)
eq(options._distance("ab", "ba"), 1)
eq(options._distance("abc", "ca"), 3)
eq(options.closest("titel", options.BUILTIN_ITEMS), "title")
eq(options.closest("ruelr", options.BUILTIN_ITEMS), "ruler")
eq(options.closest("modee", options.BUILTIN_ITEMS), "mode")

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
-- The Status items column, and docs/layout.md's built-in items (#305).
local items = {}
for cell in readme:gmatch("\n| %[[^%]]+%]%([^)]*%) | `gpui%.[%w_]+` |[^|]*|([^|]*)|") do
  local id = cell:match("`([^`]+)`")
  if id then items[#items + 1] = id end
end
table.sort(items)
eq(options.BUNDLED_ITEMS, items, "BUNDLED_ITEMS is the README's status items, sorted")
-- ... and the ids the bundled plugins' code makes (#326).
local made = {}
for _, file in ipairs(vim.fn.glob(root .. "/lua/gpui/**/*.lua", false, true)) do
  local src = table.concat(vim.fn.readfile(file), "\n")
  eq(src:find("status_item%(%s*[^{%s]"), nil, file .. " makes its status item with a literal { id = ... }")
  for id in src:gmatch("status_item%(%s*{%s*id%s*=%s*\"([^\"]+)\"") do
    made[id] = true
  end
end
made = vim.tbl_keys(made)
table.sort(made)
eq(options.BUNDLED_ITEMS, made, "BUNDLED_ITEMS is the ids lua/gpui/ passes to gui.status_item")
local builtin = {}
local in_builtin = false
for line in io.lines(root .. "/docs/layout.md") do
  if line:match("^## ") then in_builtin = line == "## Built-in items" end
  local id = in_builtin and line:match("^| `([%w_-]+)` |")
  if id then builtin[#builtin + 1] = id end
end
eq(options.BUILTIN_ITEMS, builtin, "BUILTIN_ITEMS is docs/layout.md's built-in items")
-- :Gpui focus names the module to set up for each of them.
for _, id in ipairs(options.BUNDLED_WIDGETS) do
  local module = options.bundled_module(id)
  eq(vim.fn.isdirectory(root .. "/lua/gpui/" .. module), 1, id .. " is made by lua/gpui/" .. module)
end
eq(options.bundled_module("file-tree"), "file_tree")
eq(options.bundled_module("debug.console"), "debug")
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
-- A key or false; "auto", true or false (#308). Neither throws.
require("gpui.terminal").setup({ toggle_key = true, vertical_tabs = "always" })
eq(take(), {
  "gpui.terminal.setup: toggle_key: expected string|false, got true",
  'gpui.terminal.setup: vertical_tabs: expected "auto"|true|false, got "always"',
})
require("gpui.terminal").setup({ toggle_key = false, vertical_tabs = true })
require("gpui.terminal").setup({ toggle_key = "<C-t>", vertical_tabs = "auto" })
eq(take(), {})
require("gpui.problems").setup({ severity = "warning" })
eq(take(), { 'gpui.problems.setup: severity: expected "all"|"error"|"warn"|"info", got "warning"' })

step("the bundled plugins' old option names still work")
-- A plugin's options as setup() left them.
local function config_of(module)
  local setup = require(module).setup
  for i = 1, math.huge do
    local name, value = debug.getupvalue(setup, i)
    if not name then break end
    if name == "config" then return value end
  end
  error(module .. ": no config")
end
local old_names = {
  { "gpui.search", "preview_on_select", "jump_on_select", false },
  { "gpui.search", "max_line", "max_line_bytes", 120 },
  { "gpui.outline", "follow", "follow_cursor", false },
  { "gpui.outline", "follow_debounce", "cursor_debounce", 33 },
  { "gpui.markdown_preview", "follow", "scroll_with_editor", false },
  { "gpui.lsp_status", "log_line_max", "max_log_line_bytes", 99 },
  { "gpui.lsp_status", "max_log_line", "max_log_line_bytes", 98 },
  { "gpui.lsp_status", "log_lines", "max_log_lines", 77 },
  { "gpui.lsp_status", "log_bytes", "max_log_bytes", 4096 },
  { "gpui.registers", "edit_chars", "max_edit_chars", 500 },
  { "gpui.tests", "expand_files_max", "max_files_to_expand", 5 },
}
for _, r in ipairs(old_names) do
  local module, old, new, value = r[1], r[2], r[3], r[4]
  local what = module .. " " .. old
  require(module).setup({ [old] = value })
  eq(take(), { ('%s.setup: "%s" is now "%s"'):format(module, old, new) }, what)
  local config = config_of(module)
  eq(config[new], value, what)
  eq(config[old], nil, what)
  -- Once per Neovim.
  require(module).setup({ [old] = value })
  eq(take(), {}, what)
end
-- Both names: the new one wins.
require("gpui.search").setup({ preview_on_select = false, jump_on_select = true })
eq(take(), { 'gpui.search.setup: "preview_on_select" is now "jump_on_select" (both are given: using "jump_on_select")' })
eq(config_of("gpui.search").jump_on_select, true)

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
