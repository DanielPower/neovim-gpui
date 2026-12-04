local chan, method, zoom_method, platform, state_method, view_method, ui_method, runtime, hover_method, shared, plugins_dir, environment, wheel_method, session_method, popup_menu_method = ...
vim.g.neovim_gpui_running = 1

-- This runs again on a Neovim it has run on before: `:connect` back to a
-- server this app drew, or going back after a failed `:connect`. So every
-- autocmd here goes in this group, cleared first, and what can't be undone
-- (a wrapped function, a package loader) is added once and reads the
-- current run's values from `hook`.
local group = vim.api.nvim_create_augroup("neovim_gpui_hook", { clear = true })
local hook = package.loaded["neovim_gpui._hook"] or {}
package.loaded["neovim_gpui._hook"] = hook
-- Whether the window on `chan` is still there (see the UILeave below).
local attached = true
local function notify(...)
  if attached then vim.rpcnotify(chan, ...) end
end

-- Hover docs, signature help and diagnostic floats all open through
-- vim.lsp.util.open_floating_preview. Tell the GUI which windows those are,
-- so it draws them in a smaller font, in a frame of its own (so Neovim's
-- border is turned off). `hover = false` in g:neovim_gpui leaves them alone,
-- and `hover = { font_scale = 0.8 }` sets the size.
local function hover_scale()
  local config = vim.g.neovim_gpui
  local hover = nil
  if type(config) == "table" then hover = config.hover end
  if hover == false then return nil end
  local scale = type(hover) == "table" and tonumber(hover.font_scale) or 0.85
  return math.min(math.max(scale, 0.5), 1.5)
end
hook.hover_scale = hover_scale
hook.report_hover = function(win, scale)
  notify(hover_method, win, scale)
end
local function wrap_util(util)
  local open = util.open_floating_preview
  if hook.wrapped == util or type(open) ~= "function" then return end
  hook.wrapped = util
  util.open_floating_preview = function(contents, syntax, opts, ...)
    local scale = hook.hover_scale()
    if not scale then return open(contents, syntax, opts, ...) end
    opts = vim.tbl_extend("force", opts or {}, { border = "none" })
    local buf, win = open(contents, syntax, opts, ...)
    if type(win) == "number" and vim.api.nvim_win_is_valid(win)
      and vim.api.nvim_win_get_config(win).relative ~= "" then
      hook.report_hover(win, scale)
    end
    return buf, win
  end
end
-- vim.lsp.util loads on first use; wrap it then rather than load it now.
if package.loaded["vim.lsp.util"] then
  wrap_util(package.loaded["vim.lsp.util"])
else
  package.preload["vim.lsp.util"] = function(name)
    package.preload[name] = nil
    for i = 2, #package.loaders do
      local loader = package.loaders[i](name)
      if type(loader) == "function" then
        local util = loader(name)
        if type(util) == "table" then wrap_util(util) end
        return util
      end
    end
    error("module '" .. name .. "' not found")
  end
end

-- Our Lua modules (require("neovim_gpui") and friends), for the user's config
-- and plugins.
for name, source in pairs(runtime) do
  package.preload[name] = function()
    return assert(loadstring(source, "@" .. name:gsub("%.", "/") .. ".lua"))()
  end
end
-- The bundled plugins (require("gpui.tasks") and so on), found after
-- anything on 'runtimepath', so a copy of the user's own wins. A loader
-- rather than a 'runtimepath' entry, which plugin managers often reset.
hook.plugins_dir = plugins_dir
if not hook.loader then
  hook.loader = function(name)
    local dir = hook.plugins_dir
    if type(dir) ~= "string" or (name ~= "gpui" and name:sub(1, 5) ~= "gpui.") then
      return nil
    end
    local rel = dir .. "/lua/" .. name:gsub("%.", "/")
    for _, path in ipairs({ rel .. ".lua", rel .. "/init.lua" }) do
      if vim.uv.fs_stat(path) then
        return assert(loadfile(path))
      end
    end
    return "\n\tno bundled plugin '" .. rel .. ".lua'"
  end
  table.insert(package.loaders, hook.loader)
end
local gui = require("neovim_gpui")
local say = gui.message
gui._environment = environment
gui._setup(chan, ui_method)
require("neovim_gpui.pum")._setup(function(win)
  local scale = hover_scale()
  if scale then notify(hover_method, win, scale) end
end)
local sides = { left = true, right = true, bottom = true }
local usage = "usage: :Gpui toggle|open|close left|right|bottom, :Gpui focus {panel}|left|right|bottom, "
  .. ":Gpui layout [{module}], :Gpui window, :Gpui folder [{dir}], :Gpui recent"
vim.api.nvim_create_user_command("Gpui", function(opts)
  local sub, a = opts.fargs[1], opts.fargs[2]
  if (sub == "toggle" or sub == "open" or sub == "close") and sides[a] then
    gui.dock(sub, a)
  elseif sub == "window" then
    gui.new_window()
  elseif sub == "recent" then
    gui.open_recent()
  elseif sub == "folder" then
    gui.open_folder(a and table.concat(vim.list_slice(opts.fargs, 2), " ") or nil)
  elseif sub == "focus" and sides[a] then
    gui.focus_dock(a)
  elseif sub == "focus" and a then
    local w = gui.get_widget(a)
    if not w then
      local options = require("neovim_gpui.options")
      if vim.tbl_contains(options.BUNDLED_WIDGETS, a) then
        say("neovim-gpui", ('the "%s" panel isn\'t set up. Call require("gpui.%s").setup() and add it to your '
          .. "layout (:help neovim-gpui-bundled)"):format(a, options.bundled_module(a)), vim.log.levels.WARN)
      else
        local near = options.closest(a, vim.list_extend(gui.widget_ids(), options.BUNDLED_WIDGETS))
        say("neovim-gpui", ('no panel "%s".'):format(a) .. (near and (' Did you mean "%s"?'):format(near) or ""),
          vim.log.levels.ERROR)
      end
    else
      w:focus()
    end
  elseif sub == "layout" then
    if a then
      gui.layout(a)
    else
      -- Edit the layout module in use.
      local module = gui.layout_module()
      local file = module and (vim.api.nvim_get_runtime_file("lua/" .. module:gsub("%.", "/") .. ".lua", false)[1]
        or vim.api.nvim_get_runtime_file("lua/" .. module:gsub("%.", "/") .. "/init.lua", false)[1])
      if file then
        vim.cmd.edit(vim.fn.fnameescape(file))
      else
        say("neovim-gpui", "no layout module in use; see require(\"neovim_gpui\").layout()", vim.log.levels.WARN)
      end
    end
  else
    say("neovim-gpui", usage, vim.log.levels.ERROR)
  end
end, {
  nargs = "+",
  desc = "neovim-gpui: control the window around the editor",
  complete = function(arg, line)
    local words = vim.split(line, "%s+")
    local n, sub = #words, words[2]
    local choices
    if n <= 2 then
      choices = { "toggle", "open", "close", "focus", "layout", "window", "folder", "recent" }
    elseif sub == "folder" then
      return vim.fn.getcompletion(arg, "dir")
    elseif n == 3 and sub == "focus" then
      choices = vim.list_extend({ "left", "right", "bottom" }, gui.widget_ids())
    elseif n == 3 and sub == "layout" then
      choices = {}
    elseif n == 3 then
      choices = { "left", "right", "bottom" }
    else
      choices = {}
    end
    return vim.tbl_filter(function(w) return vim.startswith(w, arg) end, choices)
  end,
})

-- Tell the GUI how far the current window is scrolled sideways and how far
-- `zl` could take it (to the end of the cursor line), so smooth scrolling
-- stops at the edges.
local sent_view, view_pending = {}, false
local function send_view()
  view_pending = false
  local win = vim.api.nvim_get_current_win()
  local leftcol, max = 0, 0
  if not vim.wo[win].wrap then
    leftcol = vim.fn.winsaveview().leftcol
    if vim.api.nvim_get_option_value("virtualedit", {}):find("all") then
      max = -1
    else
      max = math.max(0, vim.fn.strdisplaywidth(vim.api.nvim_get_current_line()) - 1)
    end
  end
  local key = leftcol .. ":" .. max
  if sent_view[win] ~= key then
    sent_view[win] = key
    notify(view_method, win, leftcol, max)
  end
end
vim.api.nvim_create_autocmd({
  "WinScrolled", "CursorMoved", "CursorMovedI", "BufWinEnter", "WinEnter",
  "TextChanged", "TextChangedI", "OptionSet",
}, {
  group = group,
  callback = function()
    if not view_pending then
      view_pending = true
      vim.schedule(send_view)
    end
  end,
})

-- Tell the GUI about the current buffer and modified tabs whenever they may
-- have changed, at most once per event loop turn.
local pending = false
-- A floating or external window (a picker's prompt, an entered hover, a
-- terminal in a dock) never names the window title: the tab's normal
-- window does (see neovim_gpui.win).
local function title_win()
  return gui.normal_win() or vim.api.nvim_get_current_win()
end
local function send_state()
  pending = false
  local modified_tabs = {}
  for _, tab in ipairs(vim.api.nvim_list_tabpages()) do
    for _, win in ipairs(vim.api.nvim_tabpage_list_wins(tab)) do
      if vim.bo[vim.api.nvim_win_get_buf(win)].modified then
        table.insert(modified_tabs, tab)
        break
      end
    end
  end
  local win = title_win()
  local buf = vim.api.nvim_win_get_buf(win)
  -- What its tab calls it, for the window title of a buffer that isn't a file.
  local tabs = require("neovim_gpui.tabs")
  local ok, label = pcall(tabs.name, buf, win)
  local path_ok, path = pcall(tabs.path, buf)
  notify(state_method, {
    name = vim.api.nvim_buf_get_name(buf),
    label = ok and type(label) == "string" and label or "",
    path = path_ok and type(path) == "string" and path or "",
    buftype = vim.bo[buf].buftype,
    modified = vim.bo[buf].modified,
    cwd = vim.fn.getcwd(),
    modified_tabs = modified_tabs,
  })
end
vim.api.nvim_create_autocmd({
  "VimEnter", "BufEnter", "BufWinEnter", "BufModifiedSet", "BufWritePost", "BufFilePost",
  "WinEnter", "TabEnter", "TabNew", "TabClosed", "DirChanged",
}, {
  group = group,
  callback = function()
    if not pending then
      pending = true
      vim.schedule(send_state)
    end
  end,
})

-- Shortcuts people expect from a GUI app. Each applies only where the user
-- (or a plugin) hasn't mapped the key, and `default_mappings = false` in
-- g:neovim_gpui turns them all off. One of ours from an earlier run of this
-- hook is replaced, as it talks to the channel of that run. For
-- :checkhealth neovim_gpui, require("neovim_gpui")._added_mappings and
-- _skipped_mappings list those added and those skipped because the key was
-- taken ({ mode, lhs, desc, how }); health looks at what each key does now.
local function default_mappings()
  local added, skipped = {}, {}
  gui._added_mappings, gui._skipped_mappings = added, skipped
  -- A call of the public API, as one string: it is both what the key runs
  -- and what health tells people to map another key to.
  local function api(code)
    return { code = code, fn = assert(loadstring(code, "=neovim-gpui shortcut")) }
  end
  -- `rhs` is a string, a function (nothing to map another key to), or
  -- api(...).
  local function map(modes, lhs, rhs, desc)
    local how = type(rhs) == "string" and rhs or nil
    if type(rhs) == "table" then
      how, rhs = rhs.code, rhs.fn
    end
    for _, mode in ipairs(modes) do
      local current = vim.fn.maparg(lhs, mode, false, true)
      local record = { mode = mode, lhs = lhs, desc = desc, how = how }
      if vim.tbl_isempty(current) or (current.desc or ""):find("^neovim%-gpui: ") then
        -- <Plug> mappings need remapping; they also name the key in the
        -- tooltips of the buttons that do the same.
        local plug = type(rhs) == "string" and rhs:find("^<Plug>") ~= nil
        vim.keymap.set(mode, lhs, rhs, { desc = "neovim-gpui: " .. desc, silent = true, remap = plug })
        table.insert(added, record)
      else
        table.insert(skipped, record)
      end
    end
  end
  local function paste()
    local text = vim.fn.getreg("+")
    if text ~= "" then
      vim.api.nvim_paste(text, true, -1)
    end
  end
  local function zoom(step)
    return function() notify(zoom_method, step) end
  end
  local all = { "n", "v", "i", "c", "t" }
  -- <C-w> and a direction carries on into the docks at the edge of
  -- Neovim's windows (see gui.wincmd), from Normal and Visual mode.
  for dir, keys in pairs({
    h = { "h", "<C-h>", "<Left>" },
    j = { "j", "<C-j>", "<Down>" },
    k = { "k", "<C-k>", "<Up>" },
    l = { "l", "<C-l>", "<Right>" },
  }) do
    for _, key in ipairs(keys) do
      map({ "n", "x" }, "<C-w>" .. key, api(('require("neovim_gpui").wincmd("%s")'):format(dir)),
        "window " .. dir .. ", or the dock that way")
    end
  end
  -- And from the terminal panel in Terminal mode (`<C-w>.` sends <C-w>).
  map({ "t" }, "<C-w>", api('require("neovim_gpui").term_ctrl_w()'),
    "window command in the terminal panel")
  if platform == "macos" then
    map({ "n", "v", "i" }, "<D-s>", "<Cmd>write<CR>", "save")
    map({ "v" }, "<D-c>", '"+y', "copy")
    map({ "v" }, "<D-x>", '"+d', "cut")
    map(all, "<D-v>", paste, "paste")
    map({ "n" }, "<D-z>", "u", "undo")
    map({ "i" }, "<D-z>", "<C-o>u", "undo")
    map({ "n" }, "<D-S-z>", "<C-r>", "redo")
    map({ "i" }, "<D-S-z>", "<C-o><C-r>", "redo")
    map({ "n", "v", "i" }, "<D-a>", "<C-\\><C-n>ggVG", "select all")
    map(all, "<D-w>", "<Cmd>confirm quit<CR>", "close window")
    -- A server we only connected to keeps running: leave it instead.
    map(all, "<D-q>", shared and "<Cmd>detach<CR>" or "<Cmd>confirm qall<CR>", "quit")
    map(all, "<D-=>", zoom(1), "zoom in")
    map(all, "<D-+>", zoom(1), "zoom in")
    map(all, "<D-->", zoom(-1), "zoom out")
    map(all, "<D-0>", zoom(0), "reset zoom")
    map(all, "<D-n>", api('require("neovim_gpui").new_window()'), "new window")
    map(all, "<D-o>", api('require("neovim_gpui").open_folder()'), "open folder")
    map(all, "<D-b>", "<Plug>(gpui-toggle-left)", "toggle left panel")
    map(all, "<D-M-b>", "<Plug>(gpui-toggle-right)", "toggle right panel")
    map(all, "<D-j>", "<Plug>(gpui-toggle-bottom)", "toggle bottom panel")
  else
    map({ "v" }, "<C-S-c>", '"+y', "copy")
    map(all, "<C-S-v>", paste, "paste")
    map(all, "<C-=>", zoom(1), "zoom in")
    map(all, "<C-+>", zoom(1), "zoom in")
    map(all, "<C-->", zoom(-1), "zoom out")
    map(all, "<C-0>", zoom(0), "reset zoom")
    map(all, "<C-S-n>", api('require("neovim_gpui").new_window()'), "new window")
    map(all, "<C-S-o>", api('require("neovim_gpui").open_folder()'), "open folder")
    -- Ctrl+B and Ctrl+J are Neovim's own keys, so these take Shift too.
    map(all, "<C-S-b>", "<Plug>(gpui-toggle-left)", "toggle left panel")
    map(all, "<C-M-S-b>", "<Plug>(gpui-toggle-right)", "toggle right panel")
    map(all, "<C-S-j>", "<Plug>(gpui-toggle-bottom)", "toggle bottom panel")
  end
end

-- The bundled plugins' folder also holds :help neovim-gpui and the stub
-- that lets :checkhealth find neovim_gpui's check. It goes on 'runtimepath'
-- after startup, at the end, as plugin managers reset it while the config
-- runs.
local function add_runtime()
  if type(plugins_dir) ~= "string" then return end
  if not vim.tbl_contains(vim.opt.runtimepath:get(), plugins_dir) then
    vim.opt.runtimepath:append(plugins_dir)
  end
  local doc = plugins_dir .. "/doc"
  if vim.uv.fs_stat(doc) and not vim.uv.fs_stat(doc .. "/tags") then
    pcall(vim.cmd.helptags, vim.fn.fnameescape(doc))
  end
end

-- The GUI turns off the ext_* options g:neovim_gpui does once the config
-- reaches it, which is after VimEnter. Plugins check nvim_list_uis() as soon
-- as VimEnter is over (noice.nvim on VeryLazy), so wait here, briefly, until
-- they're off.
local function wait_for_extensions(want)
  if #want == 0 then return end
  local done = vim.wait(2000, function()
    for _, ui in ipairs(vim.api.nvim_list_uis()) do
      if ui.chan == chan then
        for _, name in ipairs(want) do
          if ui[name] then return false end
        end
      end
    end
    return true
  end, 5)
  if not done then
    say("neovim-gpui", "waited 2 s at startup for the app to turn off "
      .. table.concat(want, ", ") .. "; it hasn't yet. See :help neovim-gpui-noice",
      vim.log.levels.WARN)
  end
end

local function on_enter()
  add_runtime()
  local config = vim.g.neovim_gpui
  -- Mistakes in it warn (once per Neovim), but never stop startup.
  pcall(function() require("neovim_gpui.options").check_config(config) end)
  if type(config) ~= "table" then config = {} end
  if config.default_mappings ~= false then
    default_mappings()
  else
    gui._added_mappings, gui._skipped_mappings = {}, {}
  end
  gui._shortcuts_changed()
  local plan = gui._ext_plan(config)
  if plan.warning then
    say("neovim-gpui", plan.warning
      .. " For noice.nvim, set native_ui = false. See :help neovim-gpui-noice",
      vim.log.levels.WARN)
  end
  notify(method, vim.tbl_isempty(config) and vim.empty_dict() or config, plan.off)
  -- The wheel keys the config mapped, for the GUI's scrolling.
  require("neovim_gpui.wheel").setup(chan, wheel_method, group)
  -- The PopUp menu's entries, as Neovim is about to show it, for the
  -- entries its grid has no room for (it never scrolls, and answers no
  -- request while it waits). Added after the config's own MenuPopup
  -- autocmds, which may enable and disable entries, so it runs after them.
  require("neovim_gpui.popup_menu").setup(chan, popup_menu_method, group)
  wait_for_extensions(plan.off)
end
-- A session loaded while Neovim starts (`-S`, or `source Session.vim` at
-- VimEnter, as session plugins do) lays its windows out for the size
-- Neovim started at. If the window's first real size differs, the app
-- scales them to it once (neovim_gpui.proportions), so tell it. A session
-- sourced from a VimEnter autocmd that isn't `nested` fires no
-- SessionLoadPost, but it does set v:this_session, which UIEnter (after
-- VimEnter, before the first screen) looks at. Nothing is sent without a
-- session, and a server already running isn't starting.
if vim.v.vim_did_enter == 0 then
  local told = false
  local function tell()
    if not told then
      told = true
      notify(session_method)
    end
  end
  vim.api.nvim_create_autocmd("SessionLoadPost", { group = group, once = true, callback = tell })
  vim.api.nvim_create_autocmd("UIEnter", {
    group = group,
    once = true,
    callback = function()
      if vim.v.this_session ~= "" then tell() end
    end,
  })
end

-- The window has gone (closed, `:detach`, `:connect`, or its channel closed):
-- leave the server as it was before it came (#332). Stop sending to the
-- channel, put back what was replaced, and unset g:neovim_gpui_running. A
-- window that attaches later runs this hook again, which sets it all up.
vim.api.nvim_create_autocmd("UILeave", {
  group = group,
  callback = function()
    if vim.v.event.chan ~= chan then return end
    attached = false
    vim.api.nvim_clear_autocmds({ group = group })
    require("neovim_gpui.wheel").stop()
    -- Completion docs floats placed where the window drew the menu.
    pcall(vim.api.nvim_del_augroup_by_name, "neovim_gpui.pum")
    gui._detach()
    vim.g.neovim_gpui_running = nil
  end,
})

if vim.v.vim_did_enter == 1 then
  -- A server that was already running (`:connect`): its startup is over.
  vim.schedule(on_enter)
  vim.schedule(send_state)
else
  vim.api.nvim_create_autocmd("VimEnter", { group = group, once = true, callback = on_enter })
end
