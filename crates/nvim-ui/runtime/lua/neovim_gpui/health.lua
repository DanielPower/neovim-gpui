-- :checkhealth neovim_gpui, inside the app. (The file of the same name on
-- 'runtimepath' only lets :checkhealth find this; the app's copy runs.)

local M = {}

local health = vim.health

-- The options g:neovim_gpui takes (docs/configuration.md).
local OPTIONS = {
  native_ui = "boolean",
  ext_cmdline = "boolean",
  ext_popupmenu = "boolean",
  ext_messages = "boolean",
  ext_tabline = "boolean",
  tabs = "boolean",
  tabs_close = "string",
  picker = "boolean",
  hover = { "boolean", "table" },
  floats = "boolean",
  default_mappings = "boolean",
  ui_font = "string",
  ui_font_size = "number",
  lsp_progress = "boolean",
  density = "string",
}

-- Whether g:neovim_gpui turns an ext_* option off: its own value wins over
-- native_ui = false, which turns off the three noice.nvim needs
-- (config_ext_off in crates/nvim-ui/src/lib.rs).
local function ext_off(config, name)
  if type(config[name]) == "boolean" then return not config[name] end
  return config.native_ui == false and name ~= "ext_tabline"
end

-- noice.nvim draws the command line, messages and completion menu, and
-- refuses to while the app draws any of them.
local function check_noice(config)
  if not package.loaded["noice"] then return true end
  local on = vim.tbl_filter(function(name)
    return not ext_off(config, name)
  end, { "ext_cmdline", "ext_popupmenu", "ext_messages" })
  if #on == 0 then return true end
  local advice = "Set native_ui = false: :help neovim-gpui-noice"
  if config.native_ui == false then
    advice = "Take out " .. table.concat(on, " = true, ") .. " = true: they win over native_ui = false."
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
  local fine = true
  for key, value in pairs(config) do
    local want = OPTIONS[key]
    if want == nil then
      fine = false
      health.warn(("Unknown option %q: it does nothing."):format(tostring(key)), {
        "The options there are: :help neovim-gpui-options",
      })
    else
      local types = type(want) == "table" and want or { want }
      if not vim.tbl_contains(types, type(value)) then
        fine = false
        health.warn(("%s is a %s, but should be a %s."):format(key, type(value), table.concat(types, " or ")))
      end
    end
  end
  if config.tabs_close ~= nil and config.tabs_close ~= "hide" then
    fine = false
    health.warn(('tabs_close is %q; the only value it takes is "hide".'):format(tostring(config.tabs_close)))
  end
  if config.density ~= nil and config.density ~= "compact" and config.density ~= "comfortable" then
    fine = false
    health.warn(('density is %q; it takes "comfortable" or "compact".'):format(tostring(config.density)))
  end
  if ext_off(config, "ext_cmdline") and not ext_off(config, "ext_messages") then
    fine = false
    health.warn("ext_cmdline is off, but does nothing while ext_messages is on: Neovim's ext_messages needs it.", {
      "Turn off ext_messages too (or set native_ui = false for all three), or take ext_cmdline out.",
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
  if not info.set then
    health.warn("No layout is set, so the docks are empty and the status bar is hidden.", {
      'Call require("neovim_gpui").layout("me.layout") in your config, with a module listing what goes where.',
      "README.md and :help neovim-gpui-layout have one to start from.",
    })
    return
  end
  health.ok(info.module and ("Layout module: " .. info.module) or "Layout set from a table.")
  if #info.missing > 0 then
    health.warn("No plugin has made these widgets the layout lists: " .. table.concat(info.missing, ", "), {
      'Call the plugin\'s setup() (require("gpui.<name>").setup() for a bundled one), or take the id out of the layout.',
      "A plugin that loads later (lazily) is fine: its widget shows up when it does.",
    })
  elseif #info.listed > 0 then
    health.ok("Every widget the layout lists is there: " .. table.concat(info.listed, ", "))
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
  check_config()
  check_layout()
  check_plugins()
end

return M
