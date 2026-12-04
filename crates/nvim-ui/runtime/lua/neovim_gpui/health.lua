-- :checkhealth neovim_gpui, inside the app. (The file of the same name on
-- 'runtimepath' only lets :checkhealth find this; the app's copy runs.)

local M = {}

local health = vim.health

-- noice.nvim draws the command line, messages and completion menu, and
-- refuses to while the app draws any of them.
local function check_noice(config)
  if not package.loaded["noice"] then return true end
  local off = require("neovim_gpui")._ext_plan(config).off
  local on = vim.tbl_filter(function(name)
    return not vim.tbl_contains(off, name)
  end, { "ext_cmdline", "ext_popupmenu", "ext_messages" })
  if #on == 0 then return true end
  local advice = "Set native_ui = false: :help neovim-gpui-noice"
  local explicit = vim.tbl_filter(function(name)
    return config[name] == true
  end, on)
  if config.native_ui == false and #explicit > 0 then
    advice = "Take out " .. table.concat(explicit, " = true, ") .. " = true: they win over native_ui = false."
  end
  health.warn("noice.nvim is loaded, but the app still draws " .. table.concat(on, ", ") .. ".", { advice })
  return false
end

local function check_config()
  health.start("Configuration (g:neovim_gpui)")
  local config = vim.g.neovim_gpui
  if config == nil then
    if not check_noice({}) then return end
    health.ok("Not set: every option has its default.")
    return
  end
  if type(config) ~= "table" then
    health.error("g:neovim_gpui is a " .. type(config) .. ", not a table.", {
      "Set it to a table, e.g. vim.g.neovim_gpui = { density = \"compact\" }.",
    })
    return
  end
  -- The same checks as the warning at startup (neovim_gpui.options).
  local problems = require("neovim_gpui.options").config_problems(config)
  local fine = #problems == 0
  for _, problem in ipairs(problems) do
    health.warn(problem, { "The options there are: :help neovim-gpui-options" })
  end
  local warning = require("neovim_gpui")._ext_plan(config).warning
  if warning then
    fine = false
    health.warn(warning, {
      "For noice.nvim, set native_ui = false: :help neovim-gpui-noice. Otherwise turn off ext_messages too, or take ext_cmdline out.",
    })
  end
  if not check_noice(config) then
    fine = false
  end
  if fine then
    health.ok("Every option is known and of the right type.")
  end
end

local function check_layout()
  health.start("Layout")
  local gui = require("neovim_gpui")
  local info = gui._layout_health()
  if info.error then
    -- The same message as the notice, which may have been missed (#329).
    health.error("The layout was rejected: " .. info.error, {
      info.set and "The last layout that worked is in use until it's fixed."
        or "The built-in default is in use until it's fixed.",
      "See :help neovim-gpui-layout",
    })
    if not info.set then
      return
    end
  end
  if not info.set then
    -- Supported, not a mistake: the app is also a plain Neovim front end.
    -- No full stop after the tag, which :checkhealth would take into its link.
    health.ok("No layout: the built-in default (Neovim's tab pages in the title bar). "
      .. "To add panels, see :help neovim-gpui-layout")
    return
  end
  health.ok(info.module and ("Layout module: " .. info.module) or "Layout set from a table.")
  if #info.missing > 0 then
    -- Not a mistake: a panel may load lazily, on an event. But a near miss
    -- of an id that exists, or of a bundled plugin's (file_tree for
    -- file-tree), says which one was meant.
    local options = require("neovim_gpui.options")
    local known = gui.widget_ids()
    for _, id in ipairs(options.BUNDLED_WIDGETS) do
      if not vim.tbl_contains(known, id) then known[#known + 1] = id end
    end
    local waiting = vim.tbl_map(function(id)
      local near = options.closest(id, known)
      return near and ("%s (did you mean %s?)"):format(id, near) or id
    end, info.missing)
    health.info("Waiting for these widgets the layout lists (fine if they load lazily): "
      .. table.concat(waiting, ", ")
      .. '. If one should be there already, call its plugin\'s setup() (require("gpui.<name>").setup() for a bundled one), or fix its id.')
  elseif #info.listed > 0 then
    health.ok("Every widget the layout lists is there: " .. table.concat(info.listed, ", "))
  end
  -- Status and title bar items: a near miss is a mistake (#305); any other
  -- unknown id may be an item a plugin makes later.
  local typos, waiting = {}, {}
  for _, u in ipairs(info.unknown_items) do
    if u.near then
      typos[#typos + 1] = ("%s (did you mean %s?)"):format(u.id, u.near)
    else
      waiting[#waiting + 1] = u.id
    end
  end
  if #typos > 0 then
    health.warn("No such status items, which take no room: " .. table.concat(typos, ", ") .. ".",
      { "The built-in items are " .. table.concat(require("neovim_gpui.options").BUILTIN_ITEMS, ", ")
        .. "; a bundled plugin's is named after it (see :help neovim-gpui-plugins.txt)." })
  end
  if #waiting > 0 then
    health.info("Waiting for these status items the bars list (fine if a plugin makes them later): "
      .. table.concat(waiting, ", ") .. ".")
  end
end

-- With buffer tabs on, the app takes Neovim's tabline, so the `tabpages`
-- item is the only place tab pages show. The built-in default lists it; a
-- layout of the user's replaces that, and one without it hides a second tab
-- page with no sign (gt switches the whole screen, :tabnew seems to do
-- nothing). The layout still decides: this only says why.
local function check_tabpages()
  local config = vim.g.neovim_gpui
  config = type(config) == "table" and config or {}
  if config.tabs == false then return end
  -- ext_tabline off: Neovim draws its own tabline ('tabline', bufferline.nvim).
  if vim.tbl_contains(require("neovim_gpui")._ext_plan(config).off, "ext_tabline") then return end
  local info = require("neovim_gpui")._layout_health()
  if not info.set or info.tabpages then return end
  local msg = "Tab pages won't show: buffer tabs are on and your layout has no tabpages item."
  local advice = 'Add "tabpages" to a titlebar or status zone, e.g. titlebar = { left = { "tabpages" } },'
    .. " or set tabs = false in g:neovim_gpui: see :help neovim-gpui-layout"
  -- A warning only once a second tab page is hidden: one who never uses
  -- them shouldn't have a WARNING for good. :checkhealth opens its report
  -- in a tab of its own, which doesn't count.
  local pages = 0
  for _, tab in ipairs(vim.api.nvim_list_tabpages()) do
    for _, win in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
      if vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(win)) ~= "health://" then
        pages = pages + 1
        break
      end
    end
  end
  if pages > 1 then
    health.warn(msg, { advice })
  else
    health.info(msg .. " " .. advice)
  end
end

local function check_neovim()
  health.start("Neovim")
  local v = vim.version()
  local version = ("%d.%d.%d"):format(v.major, v.minor, v.patch)
  if vim.version.lt(v, { 0, 12, 0 }) then
    health.error("Neovim " .. version .. " is too old: the app needs 0.12 or newer.")
  else
    health.ok("Neovim " .. version)
  end
  if vim.fn.has("clipboard") == 1 then
    health.ok("A clipboard provider is available, for copy and paste with the system.")
  else
    health.warn("No clipboard provider: copy and paste with other apps won't work.", {
      "Install pbcopy (macOS), wl-clipboard (Wayland) or xclip (X11): see :help clipboard",
    })
  end
end

-- Which environment Neovim runs in, and why (crates/nvim-ui/src/env.rs).
local function check_environment()
  health.start("Environment")
  local env = require("neovim_gpui")._environment
  local uses = "Neovim uses the environment the app was started with"
  if type(env) ~= "table" then
    health.info("Not known: the app didn't start this Neovim (:connect), so it has the environment of what did.")
  elseif env.source == "inherited" then
    health.ok(("%s (%s)."):format(uses, tostring(env.reason)))
  elseif env.source == "opted_out" then
    health.ok(uses .. ": NVIM_GPUI_NO_LOGIN_SHELL is set, so the login shell wasn't asked.")
  elseif env.source == "merged" then
    local added, path_added = env.added or {}, env.path_added or {}
    health.ok(("%s, plus what it lacked from your login shell (%s, %d ms)."):format(
      uses,
      tostring(env.shell),
      env.ms or 0
    ))
    if #added > 0 then
      health.info("Variables from the login shell: " .. table.concat(added, ", "))
    end
    if #path_added > 0 then
      health.info("PATH entries from the login shell: " .. table.concat(path_added, ", "))
    end
    if #added == 0 and #path_added == 0 then
      health.info("The login shell had nothing the app wasn't started with.")
    end
  elseif env.source == "shell_failed" then
    health.warn(("%s: your login shell (%s) didn't answer: it %s. What only it sets up may be missing."):format(
      uses,
      tostring(env.shell),
      tostring(env.reason)
    ), {
      "Start the app from a terminal, or speed up your shell's startup files.",
      "Set NVIM_GPUI_NO_LOGIN_SHELL=1 to stop asking the login shell: :help neovim-gpui-environment",
    })
  end
  local path = vim.split(vim.env.PATH or "", vim.fn.has("win32") == 1 and ";" or ":", { plain = true })
  health.info("PATH, in the order Neovim searches it:\n" .. table.concat(path, "\n"))
end

-- What the app made of 'guifont' (Neovim::set_font_report sends it each
-- time it resolves the font): the families it found, those it didn't, and
-- the one it uses instead.
local function check_font()
  health.start("Font")
  local font = require("neovim_gpui")._font
  if type(font) ~= "table" then
    health.info("Not known yet: the app hasn't drawn with 'guifont' since this Neovim started.")
    return
  end
  local resolved = font.resolved or {}
  local missing = font.missing or {}
  if font.guifont == "" then
    health.ok(("'guifont' is empty, so the app uses %s."):format(tostring(font.using)))
    return
  end
  health.info(("'guifont' is %q."):format(font.guifont))
  if #missing > 0 and not font.default then
    local advice = { "Install the font, or set 'guifont' to one you have." }
    if #resolved == 0 then
      -- Their own list has no fallback that's installed.
      table.insert(advice, "List fallbacks after a comma, e.g. vim.o.guifont = \"JetBrains Mono,DejaVu Sans Mono:h14\".")
    end
    health.warn(("Not installed: %s. Using %s instead."):format(table.concat(missing, ", "), tostring(font.using)), advice)
  elseif #missing > 0 then
    health.ok(("Neovim's default 'guifont': using %s, the first of its fonts installed here."):format(tostring(font.using)))
  elseif #resolved > 0 then
    health.ok("Installed: " .. table.concat(resolved, ", "))
  else
    health.ok(("Using %s."):format(tostring(font.using)))
  end
end

-- The app's default shortcuts (the config hook's default_mappings in
-- config_hook.lua): those it added that are still its own, and
-- each it skipped because the key was already mapped, or that was mapped
-- over after it added it (a lazy-loaded plugin, an on_attach). Either
-- leaves the key doing something other than :help neovim-gpui-keys says.
local function check_shortcuts()
  health.start("Shortcuts")
  local config = vim.g.neovim_gpui
  if type(config) == "table" and config.default_mappings == false then
    health.info("default_mappings = false: the app adds none of its shortcuts (:help neovim-gpui-keys).")
    return
  end
  local gui = require("neovim_gpui")
  local added, skipped = gui._added_mappings, gui._skipped_mappings
  if type(added) ~= "table" or type(skipped) ~= "table" then
    health.info("Not known yet: the app hasn't added its shortcuts to this Neovim.")
    return
  end
  -- What the key is mapped to now, and where that was set.
  local function now(s)
    local m = vim.fn.maparg(s.lhs, s.mode, false, true)
    if vim.tbl_isempty(m) then
      return { ours = false }
    end
    local source
    if (m.sid or 0) > 0 then
      local ok, info = pcall(vim.fn.getscriptinfo, { sid = m.sid })
      if ok and info[1] then
        source = info[1].name .. ((m.lnum or 0) > 0 and (":" .. m.lnum) or "")
      end
    end
    local desc = m.desc ~= "" and m.desc or nil
    return {
      ours = (desc or ""):find("^neovim%-gpui: ") ~= nil,
      desc = desc,
      rhs = m.rhs ~= "" and m.rhs or nil,
      lua = m.callback ~= nil,
      source = source,
    }
  end
  local ours, lost = {}, {}
  for _, s in ipairs(added) do
    local e = now(s)
    if e.ours then
      ours[s.lhs] = true
    else
      table.insert(lost, { s = s, e = e, over = true })
    end
  end
  for _, s in ipairs(skipped) do
    table.insert(lost, { s = s, e = now(s) })
  end
  health.ok(("%d of the app's shortcuts are mapped (:help neovim-gpui-keys)."):format(vim.tbl_count(ours)))
  -- One warning per key and mapping that's in the way, with its modes.
  local groups, order = {}, {}
  for _, l in ipairs(lost) do
    local s, e = l.s, l.e
    local id = table.concat({ s.lhs, tostring(l.over), tostring(s.how), tostring(e.desc), tostring(e.rhs),
      tostring(e.source) }, "\0")
    if not groups[id] then
      groups[id] = { l = l, modes = {} }
      table.insert(order, id)
    end
    table.insert(groups[id].modes, s.mode)
  end
  for _, id in ipairs(order) do
    local l, modes = groups[id].l, groups[id].modes
    local s, e = l.s, l.e
    local what = e.desc and ('"' .. e.desc .. '"') or e.rhs or (e.lua and "a Lua function")
    if e.desc and e.rhs then
      what = what .. " (" .. e.rhs .. ")"
    end
    local from = e.source and (" (set in " .. e.source .. ")") or ""
    local head = ('%s in %s mode isn\'t the app\'s "%s"'):format(s.lhs, table.concat(modes, ", "), s.desc)
    local msg
    if not what then
      msg = head .. ": the key was mapped when the app started, and isn't mapped now."
    elseif l.over then
      msg = ("%s any more: it was mapped again after the app added it, to %s."):format(head, what)
    else
      msg = ("%s: the key is already mapped to %s."):format(head, what)
    end
    local advice
    if not what then
      advice = s.how and ("Map a key to %s."):format(s.how) or "Restart Neovim to get the app's."
    else
      advice = s.how and ("Remove that mapping%s, or map another key to %s."):format(from, s.how)
        or ("Remove that mapping%s to get the app's."):format(from)
    end
    health.warn(msg, { advice })
  end
end

local function check_plugins()
  health.start("Bundled plugins")
  local ok = pcall(require, "gpui.file_tree")
  if ok then
    health.ok('The bundled plugins load (require("gpui.file_tree") and the others).')
  else
    health.warn("The bundled plugins can't be loaded.", {
      "The app unpacks them to its data folder (~/.local/share/neovim-gpui) on its first start: check that it can write there.",
    })
  end
end

function M.check()
  check_neovim()
  check_environment()
  check_config()
  check_layout()
  check_tabpages()
  check_font()
  check_shortcuts()
  check_plugins()
end

return M
