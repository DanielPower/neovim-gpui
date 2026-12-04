-- Checking options: g:neovim_gpui at startup and in :checkhealth, and the
-- tables plugins take in setup() (require("neovim_gpui").check_opts). A
-- mistake warns, worded the way vim.validate words it, once per Neovim; it
-- never stops anything from starting.

local M = {}

-- The options g:neovim_gpui takes (docs/configuration.md): the types each
-- may have, and for some the values or the fields of a table.
M.OPTIONS = {
  native_ui = { "boolean" },
  ext_cmdline = { "boolean" },
  ext_popupmenu = { "boolean" },
  ext_messages = { "boolean" },
  ext_tabline = { "boolean" },
  tabs = { "boolean" },
  tabs_close = { "string", values = { "hide" } },
  picker = { "boolean" },
  hover = { "boolean", "table", fields = { font_scale = { "number" } } },
  floats = { "boolean" },
  default_mappings = { "boolean" },
  ui_font = { "string" },
  ui_font_size = { "number" },
  lsp_progress = { "boolean" },
  density = { "string", values = { "comfortable", "compact" } },
}

-- The widget ids of the bundled plugins (plugins/README.md), for
-- :checkhealth's "did you mean" when a layout lists one that isn't there.
M.BUNDLED_WIDGETS = {
  "agent",
  "debug",
  "debug.console",
  "file-tree",
  "git-explorer",
  "lsp-status",
  "markdown-preview",
  "outline",
  "problems",
  "registers",
  "search",
  "tasks",
  "terminal",
  "tests",
  "undo-history",
}

-- The built-in status and title bar items (docs/layout.md), and the
-- bundled plugins' (plugins/README.md): what a bar's ids are checked
-- against for a near miss. BUILTIN_ITEMS is Rust's status::BUILTIN plus
-- the two items this runtime's Lua makes (progress, project), and
-- BUNDLED_ITEMS the ids lua/gpui/ passes to gui.status_item: tests in
-- crates/app/src/status.rs and options_spec.lua keep them so (#326).
M.BUILTIN_ITEMS = {
  "mode",
  "showcmd",
  "search",
  "ruler",
  "progress",
  "project",
  "title",
  "tabpages",
  "docks",
}
M.BUNDLED_ITEMS = {
  "agent",
  "branch-picker",
  "debug",
  "lsp-status",
  "problems",
  "tasks",
  "tests",
}

--- The module of the bundled plugin that makes widget `id`, under gpui.:
--- the id's part before any ".", with "-" as "_" ("file-tree" is
--- "file_tree", "debug.console" is "debug").
---@param id string
---@return string
function M.bundled_module(id)
  return (id:match("^[^.]*"):gsub("%-", "_"))
end

-- What has been warned about in this Neovim. It lives as long as the module,
-- so the config hook running again (:connect) doesn't say it twice.
local warned = {}

-- Edit distance, ignoring case and taking - and _ as the same. Swapping two
-- letters next to each other is one edit ("titel" for "title"), as is
-- adding, dropping or changing one (optimal string alignment, #330).
local function distance(a, b)
  a = a:lower():gsub("%-", "_")
  b = b:lower():gsub("%-", "_")
  if a == b then return 0 end
  local before, prev = nil, {}
  for j = 0, #b do prev[j] = j end
  for i = 1, #a do
    local cur = { [0] = i }
    for j = 1, #b do
      local cost = a:byte(i) == b:byte(j) and 0 or 1
      cur[j] = math.min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + cost)
      if i > 1 and j > 1 and a:byte(i) == b:byte(j - 1) and a:byte(i - 1) == b:byte(j) then
        cur[j] = math.min(cur[j], before[j - 2] + 1)
      end
    end
    before, prev = prev, cur
  end
  return prev[#b]
end
M._distance = distance

--- The candidate closest to `word`, if one is close enough to be a typo of
--- it: an edit or two, scaled to the word's length.
---@param word string
---@param candidates string[]
---@return string?
function M.closest(word, candidates)
  local most = math.max(1, math.min(3, math.floor(#word / 3)))
  local best, best_d
  local sorted = vim.deepcopy(candidates)
  table.sort(sorted)
  for _, c in ipairs(sorted) do
    if type(c) == "string" and c ~= word then
      local d = distance(word, c)
      if d <= most and (not best_d or d < best_d) then
        best, best_d = c, d
      end
    end
  end
  return best
end

local function sorted_keys(t)
  local keys = vim.tbl_keys(t)
  table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
  return keys
end

-- The problems with `opts` against `spec` (key -> { types..., values =,
-- fields =, any = }), each "<label><key>: <what>", appended to `out`.
-- `values` lists the values allowed (strings or not); with `strings = true`
-- any string is allowed too ({ "string", "boolean", values = { false },
-- strings = true } is a string or false).
local function validate(label, spec, opts, out)
  for _, key in ipairs(sorted_keys(opts)) do
    local value = opts[key]
    local s = type(key) == "string" and spec[key] or nil
    local at = label .. tostring(key)
    if not s then
      local near = type(key) == "string" and M.closest(key, vim.tbl_keys(spec))
      out[#out + 1] = at .. ": unknown option" .. (near and (" (did you mean " .. near .. "?)") or "")
    elseif not s.any then
      if #s > 0 and not vim.tbl_contains(s, type(value)) then
        out[#out + 1] = ("%s: expected %s, got %s"):format(at, table.concat(s, "|"), type(value))
      elseif s.values and not vim.tbl_contains(s.values, value)
        and not (s.strings and type(value) == "string") then
        local quoted = vim.tbl_map(vim.inspect, s.values)
        if s.strings then table.insert(quoted, 1, "string") end
        out[#out + 1] = ("%s: expected %s, got %s"):format(at, table.concat(quoted, "|"), vim.inspect(value))
      elseif s.fields and type(value) == "table" then
        validate(at .. ".", s.fields, value, out)
      end
    end
  end
  return out
end

-- A spec from a plugin's defaults: each key takes its default's type, and a
-- table of named fields is checked one level down. `extra` adds keys with no
-- default (nil-able options) or overrides one: true takes anything, a type
-- name or a list of them ({ "boolean", "number" }) those types, and a list
-- may have `fields` too. A key in `extra` isn't checked any deeper unless
-- it says so.
local function spec_of(defaults, extra, deep)
  local spec = {}
  for key, value in pairs(defaults or {}) do
    local s = { type(value) }
    if deep and type(value) == "table" and next(value) ~= nil and not vim.islist(value) then
      s.fields = spec_of(value, nil, false)
    end
    spec[key] = s
  end
  for key, want in pairs(extra or {}) do
    if want == true then
      spec[key] = { any = true }
    elseif type(want) == "string" then
      spec[key] = { want }
    elseif type(want) == "table" then
      spec[key] = want
    end
  end
  return spec
end

--- Options given under an old name (`renamed` maps old to new): a copy of
--- `opts` with each one's value moved to its new name, or `opts` itself when
--- none is there, and a problem for each, "<name>: "old" is now "new"". When
--- both names are given the new one's value wins.
---@param name string
---@param opts any
---@param renamed? table<string, string>
---@return any opts
---@return string[]
function M.rename(name, opts, renamed)
  local out, problems = opts, {}
  if type(opts) ~= "table" or type(renamed) ~= "table" then return out, problems end
  for _, old in ipairs(sorted_keys(renamed)) do
    local new = renamed[old]
    if opts[old] ~= nil and type(new) == "string" then
      if out == opts then
        out = {}
        for k, v in pairs(opts) do out[k] = v end
      end
      out[old] = nil
      local msg = ('%s: "%s" is now "%s"'):format(name, old, new)
      if opts[new] ~= nil then
        msg = msg .. (' (both are given: using "%s")'):format(new)
      else
        out[new] = opts[old]
      end
      problems[#problems + 1] = msg
    end
  end
  return out, problems
end

--- The problems with a plugin's options, without warning.
---@param name string what took them, e.g. "gpui.file_tree.setup"
---@param defaults table
---@param opts any
---@param extra? table<string, true|string|string[]>
---@return string[]
function M.problems(name, defaults, opts, extra)
  if opts == nil then return {} end
  if type(opts) ~= "table" then
    return { ("%s: expected table, got %s"):format(name, type(opts)) }
  end
  return validate(name .. ": ", spec_of(defaults, extra, true), opts, {})
end

-- Once per Neovim for the same message, from `source` (the setup() a
-- problem is in, or the app for g:neovim_gpui).
local function notify(source, msg)
  if warned[source .. msg] then return end
  warned[source .. msg] = true
  pcall(require("neovim_gpui.message"), source, msg, vim.log.levels.WARN)
end

--- Check a plugin's options against its defaults, warning about each
--- problem once per Neovim. Options under an old name (`renamed`, old ->
--- new) move to the new one, with a warning, rather than being unknown.
--- Returns the problems and the options to use (see M.rename). Never
--- throws.
---@param name string
---@param defaults table
---@param opts any
---@param extra? table<string, true|string|string[]>
---@param renamed? table<string, string>
---@return string[]
---@return any opts
function M.check(name, defaults, opts, extra, renamed)
  local ok, problems, moved = pcall(function()
    local moved, problems = M.rename(name, opts, renamed)
    vim.list_extend(problems, M.problems(name, defaults, moved, extra))
    return problems, moved
  end)
  if not ok then return {}, opts end
  for _, p in ipairs(problems) do
    -- Each starts "<name>: ", which says where it's from.
    local prefix = tostring(name) .. ": "
    if p:sub(1, #prefix) == prefix then
      notify(tostring(name), p:sub(#prefix + 1))
    else
      notify(tostring(name), p)
    end
  end
  return problems, moved
end

--- The problems with g:neovim_gpui (or `config`, as read from it).
---@param config any
---@return string[]
function M.config_problems(config)
  if config == nil then return {} end
  if type(config) ~= "table" then
    return { "g:neovim_gpui: expected table, got " .. type(config) }
  end
  return validate("g:neovim_gpui.", M.OPTIONS, config, {})
end

--- At startup: one warning listing every problem with g:neovim_gpui, once
--- per Neovim for the same problems. Returns them. Never throws.
---@param config any
---@return string[]
function M.check_config(config)
  local ok, problems = pcall(M.config_problems, config)
  if not ok or #problems == 0 then return {} end
  notify("neovim-gpui", "g:neovim_gpui has mistakes, which it ignores:\n  "
    .. table.concat(problems, "\n  ")
    .. "\nSee :checkhealth neovim_gpui and :help neovim-gpui-options")
  return problems
end

return M
