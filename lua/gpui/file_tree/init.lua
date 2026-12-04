-- A file explorer in a dock, like VS Code's. Folders load when first opened
-- and update when files change on disk; the current file is revealed as you
-- move between buffers.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local uv = vim.uv
local sep = package.config:sub(1, 1)

local config = {
  -- Names not shown, anywhere in the tree.
  hide = { ".git", ".DS_Store", ".jj" },
  show_hidden = true, -- other dotfiles
  -- Select the current buffer's file in the tree as you switch buffers.
  follow_current_file = true,
  -- Give the editor focus after opening a file from the keyboard.
  focus_editor_on_open = true,
}

local gui -- require("neovim_gpui")
local widget
local tree -- the tree model
local root -- the directory shown
local loaded = {} -- dir -> true once its children were sent
local watchers = {} -- dir -> fs_event
local refresh_timers = {} -- dir -> timer, to batch bursts of changes
local MAX_WATCHERS = 1000

local function join(dir, name)
  if dir:sub(-1) == sep then
    return dir .. name
  end
  return dir .. sep .. name
end

local function basename(path)
  return vim.fs.basename(path)
end

local function hidden(name)
  if vim.tbl_contains(config.hide, name) then
    return true
  end
  return not config.show_hidden and name:sub(1, 1) == "."
end

-- Icons: nvim-web-devicons if it's installed, else a few common ones.
local devicons_ok, devicons = pcall(require, "nvim-web-devicons")
local by_ext = {
  lua = { "\u{e620}", "Special" },
  rs = { "\u{e7a8}", "Special" },
  md = { "\u{f48a}", "Comment" },
  json = { "\u{e60b}", "Constant" },
  toml = { "\u{e6b2}", "Constant" },
  yaml = { "\u{e6a8}", "Constant" },
  yml = { "\u{e6a8}", "Constant" },
  py = { "\u{e606}", "Function" },
  js = { "\u{e74e}", "Constant" },
  ts = { "\u{e628}", "Function" },
  go = { "\u{e626}", "Function" },
  c = { "\u{e61e}", "Function" },
  h = { "\u{e61e}", "Comment" },
  sh = { "\u{f489}", "Comment" },
  lock = { "\u{f023}", "Comment" },
}
local function file_icon(name)
  if devicons_ok then
    local icon, hl = devicons.get_icon(name, vim.fn.fnamemodify(name, ":e"), { default = true })
    return icon, hl
  end
  local ext = name:match("%.([^.]+)$")
  local known = ext and by_ext[ext:lower()]
  if known then
    return known[1], known[2]
  end
  return "file", nil
end

local function item_for(dir, name, is_dir)
  local path = join(dir, name)
  if is_dir then
    return { key = path, text = name, icon = "folder", icon_hl = "Directory", has_children = true }
  end
  local icon, hl = file_icon(name)
  return { key = path, text = name, icon = icon, icon_hl = hl }
end

-- Read a directory (on libuv's thread pool) and call back with its items,
-- folders first.
local function scan(dir, on_done)
  uv.fs_scandir(dir, function(err, handle)
    local dirs, files = {}, {}
    if not err and handle then
      while true do
        local name, kind = uv.fs_scandir_next(handle)
        if not name then
          break
        end
        if not hidden(name) then
          if kind == "link" then
            local st = uv.fs_stat(join(dir, name))
            kind = st and st.type or "file"
          end
          table.insert(kind == "directory" and dirs or files, name)
        end
      end
    end
    local function by_name(a, b)
      local la, lb = a:lower(), b:lower()
      if la == lb then
        return a < b
      end
      return la < lb
    end
    table.sort(dirs, by_name)
    table.sort(files, by_name)
    vim.schedule(function()
      local items = {}
      for _, name in ipairs(dirs) do
        items[#items + 1] = item_for(dir, name, true)
      end
      for _, name in ipairs(files) do
        items[#items + 1] = item_for(dir, name, false)
      end
      on_done(items, err)
    end)
  end)
end

local refresh
local shown = {} -- dir -> keys of its children, as the tree has them

-- A folder went away: stop watching it and everything under it.
local function forget(dir)
  local prefix = join(dir, "")
  for _, t in ipairs({ watchers, loaded, shown }) do
    for d, v in pairs(t) do
      if d == dir or vim.startswith(d, prefix) then
        if t == watchers then
          v:stop()
          v:close()
        end
        t[d] = nil
      end
    end
  end
end

-- Give the tree a directory's children. When only a few changed (a file
-- saved, a build output added), send just those, so a folder of 30,000 files
-- isn't sent again for each one.
local function apply_children(dir, items)
  local old = shown[dir]
  local keys = {}
  for i, item in ipairs(items) do
    keys[i] = item.key
  end
  shown[dir] = keys
  local parent = dir ~= root and dir or nil
  if not old then
    if parent then
      tree:children(dir, items)
    else
      tree:set(items)
    end
    return
  end
  local now = {}
  for _, k in ipairs(keys) do
    now[k] = true
  end
  local before = {}
  local removed = {}
  for _, k in ipairs(old) do
    before[k] = true
    if not now[k] then
      removed[#removed + 1] = k
    end
  end
  local added = 0
  for _, k in ipairs(keys) do
    if not before[k] then
      added = added + 1
    end
  end
  if added + #removed > 200 then
    if parent then
      tree:children(dir, items)
    else
      tree:set(items)
    end
    return
  end
  for _, k in ipairs(removed) do
    tree:remove(k)
    forget(k)
  end
  -- What's left is in the same order in both lists (they're sorted the same
  -- way), so inserting the new ones at their final places, first to last,
  -- ends with the new list.
  for i, item in ipairs(items) do
    if not before[item.key] then
      tree:splice(i - 1, 0, { item }, parent)
    end
  end
end

local function watch(dir)
  if watchers[dir] or vim.tbl_count(watchers) >= MAX_WATCHERS then
    return
  end
  local w = uv.new_fs_event()
  if not w then
    return
  end
  local ok = w:start(dir, {}, function(err)
    if err then
      return
    end
    vim.schedule(function()
      refresh(dir)
    end)
  end)
  if ok then
    watchers[dir] = w
  else
    w:close()
  end
end

local function unwatch_all()
  for _, w in pairs(watchers) do
    w:stop()
    w:close()
  end
  watchers = {}
  for _, t in pairs(refresh_timers) do
    t:stop()
    t:close()
  end
  refresh_timers = {}
end

-- Load a directory's children into the tree.
local function load(dir, done)
  scan(dir, function(items, err)
    if err and dir ~= root then
      -- Gone: the parent's refresh will remove it.
      done({})
      return
    end
    loaded[dir] = true
    watch(dir)
    done(items)
  end)
end

-- A directory changed on disk: read it again, after changes settle.
refresh = function(dir)
  if not loaded[dir] or not tree then
    return
  end
  local t = refresh_timers[dir]
  if not t then
    t = uv.new_timer()
    refresh_timers[dir] = t
  end
  t:stop()
  t:start(80, 0, function()
    vim.schedule(function()
      if refresh_timers[dir] then
        refresh_timers[dir]:close()
        refresh_timers[dir] = nil
      end
      if not loaded[dir] then
        return
      end
      scan(dir, function(items, err)
        if err then
          forget(dir)
          return
        end
        apply_children(dir, items)
      end)
    end)
  end)
end

-- Load each folder on the way down to `path` that isn't loaded yet (in
-- order, since each needs its parent), then select it.
local function reveal(path)
  if not tree or not vim.startswith(path, join(root, "")) then
    return
  end
  local rel = path:sub(#join(root, "") + 1)
  local parts = vim.split(rel, sep, { plain = true })
  local dirs = { root }
  for i = 1, #parts - 1 do
    dirs[#dirs + 1] = join(dirs[#dirs], parts[i])
  end
  for _, part in ipairs(parts) do
    if hidden(part) then
      return
    end
  end
  local function step(i)
    if i > #dirs then
      tree:reveal(path)
      return
    end
    local dir = dirs[i]
    if loaded[dir] then
      return step(i + 1)
    end
    load(dir, function(items)
      apply_children(dir, items)
      step(i + 1)
    end)
  end
  step(1)
end

-- A normal editor window to open files in: the current one unless it's a
-- terminal, help or other special window.
local function target_window()
  local function normal(win)
    local buf = vim.api.nvim_win_get_buf(win)
    return gui.is_normal_win(win) and vim.bo[buf].buftype == ""
  end
  local cur = vim.api.nvim_get_current_win()
  if normal(cur) then
    return cur
  end
  local prev = vim.fn.win_getid(vim.fn.winnr("#"))
  if prev ~= 0 and normal(prev) then
    return prev
  end
  for _, win in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    if normal(win) then
      return win
    end
  end
  return cur
end

local function is_dir(path)
  local st = uv.fs_stat(path)
  return st and st.type == "directory"
end

-- Open a file in the editor. `focus` moves keyboard focus there too
-- (opening from the keyboard); a click leaves it in the tree, like VS Code.
local function open(path, how, focus)
  if is_dir(path) then
    return
  end
  vim.api.nvim_set_current_win(target_window())
  local rel = vim.fn.fnamemodify(path, ":.")
  if how and how ~= "edit" then
    vim.cmd({ cmd = how, args = { vim.fn.fnameescape(rel) } })
  else
    gui.edit_file(rel)
  end
  if focus and config.focus_editor_on_open then
    gui.focus_editor()
  end
end


local function dir_for_new(path)
  path = path or tree:selected() or root
  if is_dir(path) then
    return path
  end
  return vim.fs.dirname(path)
end

local function rel(path)
  return path:sub(#join(root, "") + 1)
end

-- Refresh the folder that shows `path`: the nearest loaded one above it.
-- (A folder made on the way to `path` isn't loaded, so refreshing it would do
-- nothing, and the new folder would only show up if the watcher saw it.)
local function refresh_above(path)
  local dir = vim.fs.dirname(path)
  while not loaded[dir] and dir ~= root and vim.startswith(dir, join(root, "")) do
    dir = vim.fs.dirname(dir)
  end
  refresh(dir)
end

-- Take `path` out of its folder's listing now. Its old folder and its new
-- one rescan separately and can finish in either order, and until the old
-- one does, a moved file would show in both.
local function drop(path)
  local keys = shown[vim.fs.dirname(path)]
  for i, k in ipairs(keys or {}) do
    if k == path then
      table.remove(keys, i)
      tree:remove(path)
      forget(path)
      return
    end
  end
end

-- File operations. Each one refreshes what changed right away, rather than
-- waiting for the watcher.
local actions = {}

function actions.new_file(path)
  local dir = dir_for_new(path)
  vim.ui.input({ prompt = "New file (end with / for a folder): ", default = rel(join(dir, "")) }, function(name)
    if not name or name == "" or name == rel(join(dir, "")) then
      return
    end
    local target = join(root, name)
    if vim.endswith(name, "/") then
      vim.fn.mkdir(target, "p")
    else
      vim.fn.mkdir(vim.fs.dirname(target), "p")
      if not uv.fs_stat(target) then
        local fd = uv.fs_open(target, "w", 420)
        if fd then
          uv.fs_close(fd)
        end
      end
      open(target, nil, true)
    end
    refresh_above((target:gsub(sep .. "$", "")))
    reveal((target:gsub(sep .. "$", "")))
  end)
end

function actions.rename(path)
  path = path or (tree and tree:selected())
  if not path or path == root then
    return
  end
  vim.ui.input({ prompt = "Rename to: ", default = rel(path) }, function(name)
    if not name or name == "" or name == rel(path) then
      return
    end
    local target = join(root, name)
    -- rename() replaces a file that's already there; don't lose it. (A
    -- change of case alone finds the same file on macOS and Windows.)
    local there, here = uv.fs_stat(target), uv.fs_stat(path)
    if there and not (here and there.ino == here.ino and there.dev == here.dev) then
      say("File tree", rel(target) .. " already exists", vim.log.levels.ERROR)
      return
    end
    vim.fn.mkdir(vim.fs.dirname(target), "p")
    local ok, err = uv.fs_rename(path, target)
    if not ok then
      say("File tree", "Rename failed: " .. tostring(err), vim.log.levels.ERROR)
      return
    end
    -- Buffers showing the file (or files under the folder) follow it. An
    -- unchanged buffer is written to its new name so Neovim knows the file
    -- is its own; one with unsaved changes keeps them for you to write.
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
      local name_ = vim.api.nvim_buf_get_name(buf)
      if name_ == path or vim.startswith(name_, join(path, "")) then
        vim.api.nvim_buf_set_name(buf, vim.fn.fnamemodify(target .. name_:sub(#path + 1), ":."))
        if not vim.bo[buf].modified then
          vim.api.nvim_buf_call(buf, function()
            vim.cmd("silent! write!")
          end)
        end
      end
    end
    -- Within one folder, its one rescan swaps the names in place.
    if vim.fs.dirname(path) ~= vim.fs.dirname(target) then
      drop(path)
    end
    refresh(vim.fs.dirname(path))
    refresh_above(target)
    reveal(target)
  end)
end

function actions.delete(path)
  path = path or (tree and tree:selected())
  if not path or path == root then
    return
  end
  local what = is_dir(path) and "folder" or "file"
  vim.ui.select({ "Delete", "Cancel" }, { prompt = "Delete the " .. what .. " " .. rel(path) .. "?" }, function(choice)
    if choice ~= "Delete" then
      return
    end
    if vim.fn.delete(path, "rf") ~= 0 then
      say("File tree", "Could not delete " .. path, vim.log.levels.ERROR)
      return
    end
    for _, buf in ipairs(vim.api.nvim_list_bufs()) do
      local name = vim.api.nvim_buf_get_name(buf)
      if (name == path or vim.startswith(name, join(path, ""))) and not vim.bo[buf].modified then
        pcall(vim.api.nvim_buf_delete, buf, {})
      end
    end
    refresh(vim.fs.dirname(path))
  end)
end

function actions.copy_path(path)
  path = path or (tree and tree:selected())
  if path then
    vim.fn.setreg("+", path)
    vim.fn.setreg('"', path)
    say("File tree", "Copied " .. path)
  end
end

function actions.refresh()
  for dir in pairs(loaded) do
    refresh(dir)
  end
end

function actions.collapse_all()
  if not tree then
    return
  end
  for dir in pairs(loaded) do
    if dir ~= root then
      tree:expand(dir, false)
    end
  end
end

local function render()
  widget:set(gui.col({
    grow = true,
    gui.section({
      title = basename(root) ~= "" and basename(root) or root,
      grow = true,
      actions = {
        gui.button({ icon = "file-plus", tooltip = "New file", key = "a", on_click = function() actions.new_file() end }),
        gui.button({ icon = "refresh-cw", tooltip = "Refresh", key = "R", on_click = function() actions.refresh() end }),
        gui.button({ icon = "chevrons-down-up", tooltip = "Collapse folders", key = "W", on_click = function() actions.collapse_all() end }),
      },
      gui.tree({
        model = tree,
        on_open = function(item)
          open(item.key, nil, item.via == "key")
        end,
        empty = "This folder is empty",
        menu = {
          { label = "Open to the side", on_click = function(item) open(item.key, "vsplit", true) end },
          { label = "New file\u{2026}", key = "a", on_click = function(item) actions.new_file(item.key) end },
          { label = "Rename\u{2026}", key = "r", on_click = function(item) actions.rename(item.key) end },
          { label = "Delete", key = "d", on_click = function(item) actions.delete(item.key) end },
          { label = "Copy path", key = "y", on_click = function(item) actions.copy_path(item.key) end },
        },
      }),
    }),
  }))
end

--- Show `dir` (default: the current directory).
function M.set_root(dir)
  if not widget then
    return
  end
  dir = vim.fs.normalize(vim.fn.fnamemodify(dir or vim.fn.getcwd(), ":p"))
  if #dir > 1 then
    dir = dir:gsub(sep .. "$", "")
  end
  if dir == root then
    return
  end
  unwatch_all()
  loaded = {}
  shown = {}
  if tree then
    tree:drop()
  end
  root = dir
  tree = gui.tree_model({
    -- The user opened a folder for the first time.
    load = function(dir, done)
      load(dir, function(items)
        shown[dir] = vim.tbl_map(function(i)
          return i.key
        end, items)
        done(items)
      end)
    end,
  })
  -- The root's children are the top level.
  load(root, function(items)
    apply_children(root, items)
    if config.follow_current_file then
      M.reveal_current()
    end
  end)
  render()
end

--- Select the current buffer's file in the tree.
function M.reveal_current()
  local name = vim.api.nvim_buf_get_name(0)
  if name ~= "" and vim.bo.buftype == "" then
    reveal(vim.fs.normalize(name))
  end
end

M.actions = actions

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.file_tree.setup", config, opts)
  end
  config = vim.tbl_deep_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  widget = gui.widget({
    id = "file-tree",
    title = "File tree",
    icon = "folder-tree",
    keys = {
      r = { function() actions.rename() end, desc = "Rename the selected file" },
      d = { function() actions.delete() end, desc = "Delete the selected file" },
      y = { function() actions.copy_path() end, desc = "Copy the selected file's path" },
    },
  })
  -- A new widget starts empty: load the tree again even if the folder is
  -- the same, as when a config calls setup() twice (#293).
  root = nil
  M.set_root()
  local group = vim.api.nvim_create_augroup("gpui.file_tree", { clear = true })
  vim.api.nvim_create_autocmd("DirChanged", {
    group = group,
    callback = function()
      M.set_root()
    end,
  })
  if config.follow_current_file then
    vim.api.nvim_create_autocmd("BufEnter", { group = group, callback = M.reveal_current })
  end
  vim.api.nvim_create_autocmd("VimLeavePre", { group = group, callback = unwatch_all })
  require("gpui.panel_command")("FileTree", {
    title = "File tree",
    widget = widget,
    subs = {
      reveal = function()
        widget:show()
        M.reveal_current()
      end,
    },
    desc = "File tree panel: focus it, or reveal, toggle, close",
  })
end

return M
