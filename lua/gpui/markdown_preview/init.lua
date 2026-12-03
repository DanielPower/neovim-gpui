-- Markdown preview: the current Markdown buffer rendered with gui.markdown
-- in a dock, updated as you type and scrolled with the editor.
--
-- The preview shows the current buffer when it's Markdown (filetype
-- markdown, or a name ending in .md / .markdown). Other file buffers show
-- an empty state; panels, help, terminals and floats are ignored, so moving
-- into them keeps the last preview. Pin keeps one file showing while you
-- edit others.
--
-- Links: a click in the preview (on_link), the panel's "Go to a link"
-- button (key l) and :MarkdownPreview link (the link under the editor's
-- cursor) all follow links the way an editor should: relative Markdown and
-- source files open in the editor, #anchors scroll the preview to the
-- heading, web links open with vim.ui.open.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api

local config = {
  -- Wait this long (ms) after a change before sending the text again.
  debounce = 150,
  -- Scroll the preview with the editor (the toggle's starting state).
  follow = true,
  -- What the preview follows: "top" (the window's top visible line) or
  -- "cursor" (the cursor's line).
  sync = "top",
  -- Show the panel when you enter a Markdown buffer (once per buffer).
  auto_show = false,
}

local gui
local widget
local doc -- the text model

local state = {
  buf = nil, -- the buffer shown, or nil (the empty state)
  pinned = false,
  follow = true,
  line = nil, -- the editor line the preview follows
  jump = nil, -- a heading line picked from a link, until the editor scrolls
  jumps = 0, -- counts jumps, so the same heading twice scrolls twice
  sent = nil, -- the text the model has
  sent_buf = nil,
  rendered = nil, -- what the last render showed, to skip identical ones
  auto_shown = {}, -- buf -> true once auto_show showed the panel for it
}

local text_timer

local function valid(buf)
  return buf and api.nvim_buf_is_valid(buf)
end

--- Whether a buffer holds Markdown.
function M.is_markdown(buf)
  if not valid(buf) then
    return false
  end
  local ft = vim.bo[buf].filetype
  if ft == "markdown" or ft:match("^markdown%.") then
    return true
  end
  local name = api.nvim_buf_get_name(buf):lower()
  return name:match("%.md$") ~= nil or name:match("%.markdown$") ~= nil
end

-- Buffers that decide what the preview shows: files and new buffers, not
-- help, terminals, quickfix, panels' scratch buffers or floats.
local function drives(buf, win)
  if not valid(buf) or vim.bo[buf].buftype ~= "" then
    return false
  end
  win = win or api.nvim_get_current_win()
  return api.nvim_win_get_config(win).relative == ""
end

local function base_of(buf)
  local name = valid(buf) and api.nvim_buf_get_name(buf) or ""
  if name == "" then
    return vim.fn.getcwd()
  end
  return vim.fs.dirname(vim.fn.fnamemodify(name, ":p"))
end

local function display_name(buf)
  local name = api.nvim_buf_get_name(buf)
  return name == "" and "Untitled" or vim.fs.basename(name)
end

---------------------------------------------------------------------------
-- Reading the source: headings and links
---------------------------------------------------------------------------

-- Blank out inline code spans, keeping columns, so links inside them
-- aren't found.
local function blank_code(line)
  return (line:gsub("(`+)(.-)%1", function(ticks, body)
    return string.rep(" ", #ticks * 2 + #body)
  end))
end

-- Iterate over lines outside fenced code blocks: fn(lnum, line).
local function each_prose_line(lines, fn)
  local fence
  for i, line in ipairs(lines) do
    local f = line:match("^%s*(```+)") or line:match("^%s*(~~~+)")
    if fence then
      if f and f:sub(1, 1) == fence:sub(1, 1) and #f >= #fence and line:match("^%s*[`~]+%s*$") then
        fence = nil
      end
    elseif f then
      fence = f
    else
      fn(i, line)
    end
  end
end

--- GitHub's anchor for a heading's text.
function M.slug(text)
  local s = text
    :gsub("!?%[([^%]]*)%]%b()", "%1") -- links and images: their text
    :gsub("[`*]", "")
    :gsub("<[^>]+>", "")
  s = vim.fn.tolower(s):gsub("[^%w%s%-_\128-\255]", ""):gsub("%s", "-")
  return s
end

local function heading_text(line)
  local hashes, text = line:match("^ ? ? ?(#+)%s+(.-)%s*$")
  if not hashes then
    hashes = line:match("^ ? ? ?(#+)$")
    text = hashes and ""
  end
  if hashes and #hashes <= 6 then
    return (text:gsub("%s+#+$", ""))
  end
end

--- Headings: a list of { line, text, slug } (with GitHub's -1, -2 for
--- repeats).
function M.headings(lines)
  local out, seen = {}, {}
  local prev
  each_prose_line(lines, function(i, line)
    local text = heading_text(line)
    if not text and prev and prev.lnum == i - 1 and prev.text:match("%S") then
      -- A setext heading: the line above, underlined.
      if line:match("^ ? ? ?=+%s*$") or line:match("^ ? ? ?%-+%s*$") then
        local above = prev.text
        if not above:match("^%s*[-*+]%s") and not above:match("^%s*%d+[.)]%s") and not heading_text(above)
          and not above:match("^%s*>") and not above:match("^%s*|")
        then
          text = vim.trim(above)
          i = i - 1
        end
      end
    end
    if text then
      local slug = M.slug(text)
      local n = seen[slug]
      seen[slug] = (n or 0) + 1
      if n then
        slug = slug .. "-" .. n
      end
      out[#out + 1] = { line = i, text = text, slug = slug }
    end
    prev = { lnum = i, text = line }
  end)
  return out
end

--- Links: a list of { text, target, line, col, end_col } (columns 1-based,
--- inclusive), images left out. Reference links get their definition's
--- target.
function M.links(lines)
  local defs, out = {}, {}
  each_prose_line(lines, function(_, line)
    local ref, url = line:match("^ ? ? ?%[([^%]]+)%]:%s*<?([^%s>]+)>?")
    if ref then
      defs[ref:lower()] = url
    end
  end)
  each_prose_line(lines, function(i, raw)
    if raw:match("^ ? ? ?%[[^%]]+%]:%s") then
      return
    end
    local line = blank_code(raw)
    local found = {}
    -- [text](target "title")
    local pos = 1
    while true do
      local s, e, text, inner = line:find("%[([^%]]*)%](%b())", pos)
      if not s then
        break
      end
      if line:sub(s - 1, s - 1) ~= "!" then
        local target = inner:sub(2, -2):match("^%s*<([^>]*)>") or inner:sub(2, -2):match("^%s*(%S+)")
        if target then
          found[#found + 1] = { text = text, target = target, line = i, col = s, end_col = e }
        end
      end
      pos = e + 1
    end
    -- [text][ref], [ref][]
    pos = 1
    while true do
      local s, e, text, ref = line:find("%[([^%]]+)%]%[([^%]]*)%]", pos)
      if not s then
        break
      end
      local url = defs[(ref ~= "" and ref or text):lower()]
      if url and line:sub(s - 1, s - 1) ~= "!" then
        found[#found + 1] = { text = text, target = url, line = i, col = s, end_col = e }
      end
      pos = e + 1
    end
    -- <https://...>
    pos = 1
    while true do
      local s, e, url = line:find("<(%a[%w+.-]*://[^%s>]+)>", pos)
      if not s then
        break
      end
      found[#found + 1] = { text = url, target = url, line = i, col = s, end_col = e }
      pos = e + 1
    end
    table.sort(found, function(a, b)
      return a.col < b.col
    end)
    vim.list_extend(out, found)
  end)
  return out
end

local function buf_lines(buf)
  return api.nvim_buf_get_lines(buf, 0, -1, false)
end

---------------------------------------------------------------------------
-- Showing it
---------------------------------------------------------------------------

local function render()
  if not widget then
    return
  end
  local buf = state.buf
  local key
  if valid(buf) then
    local line = state.jump or (state.follow and state.line) or nil
    key = table.concat({
      buf, display_name(buf), tostring(line), state.jumps, tostring(state.pinned), tostring(state.follow),
      tostring(state.sent == ""), base_of(buf),
    }, "\0")
  else
    key = "empty"
  end
  if key == state.rendered then
    return
  end
  state.rendered = key
  if not valid(buf) then
    widget:set(gui.row({
      pad = 8,
      gap = 6,
      gui.icon("book-open", "gui.muted"),
      gui.text("Open a Markdown file to preview it", "gui.muted"),
    }))
    return
  end
  local line = state.jump or (state.follow and state.line) or nil
  widget:set(gui.col({
    grow = true,
    gap = 0,
    gui.row({
      pad = 4,
      gap = 4,
      gui.icon("file-text", "gui.muted"),
      gui.text(display_name(buf), nil, { grow = true, wrap = false }),
      gui.button({
        icon = "crosshair",
        tooltip = "Scroll with the editor",
        pressed = state.follow,
        key = "f",
        on_click = function()
          M.toggle_follow()
        end,
      }),
      gui.button({
        icon = "pin",
        tooltip = state.pinned and "Unpin: show the current buffer" or "Keep showing this file",
        pressed = state.pinned,
        key = "p",
        on_click = function()
          M.toggle_pin()
        end,
      }),
      gui.button({
        icon = "link",
        tooltip = "Go to a link",
        key = "l",
        on_click = function(args)
          M.pick_link(args)
        end,
      }),
    }),
    gui.divider(),
    state.sent == "" and gui.row({
      pad = 8,
      gap = 6,
      gui.icon("file-text", "gui.muted"),
      gui.text("This file is empty", "gui.muted"),
    }) or gui.markdown({
      model = doc,
      scroll = true,
      scroll_to_line = line,
      scroll_token = state.jumps,
      base = base_of(buf),
      on_link = function(args)
        M.open_link(args.url, { buf = buf, via = args.via })
      end,
    }),
  }))
end

-- Send the shown buffer's text to the model: only what was added when the
-- text grew at the end, nothing when it's the same.
local function sync_text()
  local buf = state.buf
  local text = valid(buf) and table.concat(buf_lines(buf), "\n") or ""
  if state.sent_buf == buf and state.sent == text then
    return
  end
  local old = state.sent
  if state.sent_buf == buf and old and old ~= "" and #text > #old and text:sub(1, #old) == old then
    doc:append(text:sub(#old + 1))
  else
    doc:set(text)
  end
  state.sent, state.sent_buf = text, buf
end

-- The window the preview follows: the current one if it shows the buffer,
-- else the first in the tab page that does.
local function source_win()
  local buf = state.buf
  if not valid(buf) then
    return nil
  end
  local cur = api.nvim_get_current_win()
  if api.nvim_win_get_buf(cur) == buf then
    return cur
  end
  for _, win in ipairs(api.nvim_tabpage_list_wins(0)) do
    if api.nvim_win_get_buf(win) == buf and api.nvim_win_get_config(win).relative == "" then
      return win
    end
  end
end

local function sync_line()
  local win = source_win()
  if not win then
    return
  end
  local line
  if config.sync == "cursor" then
    line = api.nvim_win_get_cursor(win)[1]
  else
    line = vim.fn.line("w0", win)
  end
  if line ~= state.line then
    state.line = line
    state.jump = nil
  end
end

--- Bring the preview up to date now (when it's visible).
function M.refresh()
  if not widget or not widget.visible then
    return
  end
  if text_timer then
    text_timer:stop()
  end
  sync_text()
  sync_line()
  render()
end

local function schedule_text()
  if not widget.visible then
    return
  end
  text_timer = text_timer or vim.uv.new_timer()
  text_timer:stop()
  text_timer:start(config.debounce, 0, vim.schedule_wrap(M.refresh))
end

local scroll_queued = false
local function schedule_scroll()
  if not widget.visible or not state.follow or scroll_queued then
    return
  end
  scroll_queued = true
  vim.schedule(function()
    scroll_queued = false
    if widget.visible then
      sync_line()
      render()
    end
  end)
end

-- Pick the buffer to show from the current one.
local function follow_current()
  if state.pinned and valid(state.buf) then
    return
  end
  local buf = api.nvim_get_current_buf()
  if not drives(buf) then
    return
  end
  local new = M.is_markdown(buf) and buf or nil
  if new ~= state.buf then
    state.buf = new
    state.line, state.jump = nil, nil
  end
end

---------------------------------------------------------------------------
-- Toggles
---------------------------------------------------------------------------

function M.toggle_follow(on)
  if on == nil then
    on = not state.follow
  end
  state.follow = on
  if on then
    state.line = nil
    sync_line()
  end
  state.jump = nil
  render()
end

function M.toggle_pin(on)
  if on == nil then
    on = not state.pinned
  end
  state.pinned = on and valid(state.buf) or false
  if not state.pinned then
    follow_current()
  end
  M.refresh()
  render()
end

---------------------------------------------------------------------------
-- Links
---------------------------------------------------------------------------

local function decode(s)
  return (s:gsub("%%(%x%x)", function(h)
    return string.char(tonumber(h, 16))
  end))
end

-- Files opened with the system's handler rather than in the editor.
local external = {
  png = true, jpg = true, jpeg = true, gif = true, svg = true, webp = true, bmp = true, ico = true,
  pdf = true, html = true, htm = true, mp4 = true, webm = true, mov = true, mp3 = true, zip = true,
}

local function heading_line(lines, anchor)
  anchor = decode(anchor):lower()
  for _, h in ipairs(M.headings(lines)) do
    if h.slug == anchor then
      return h.line
    end
  end
end

local function edit_window()
  local win = api.nvim_get_current_win()
  if api.nvim_win_get_config(win).relative ~= "" then
    for _, w in ipairs(api.nvim_tabpage_list_wins(0)) do
      if api.nvim_win_get_config(w).relative == "" then
        return w
      end
    end
  end
  return win
end

--- Follow a link from a Markdown buffer (the shown one by default): web
--- links open with vim.ui.open, #anchors scroll the preview to their
--- heading, local files open in the editor (images, PDFs and HTML with
--- vim.ui.open), at the heading for file.md#anchor. opts.via = "key" gives
--- the editor the keyboard after opening a file. Returns what it did:
--- "url", "anchor", "edit", "open" or nil (with a warning) when it couldn't.
function M.open_link(target, opts)
  opts = opts or {}
  local from = opts.buf or state.buf
  target = vim.trim(target or ""):gsub("^<(.*)>$", "%1")
  if target == "" then
    return
  end
  local scheme = target:match("^(%a[%w+.-]*):")
  if scheme and scheme:lower() ~= "file" and #scheme > 1 then
    vim.ui.open(target)
    return "url"
  end
  local path, anchor = target:match("^([^#]*)#?(.*)$")
  if scheme then
    path = path:gsub("^[Ff][Ii][Ll][Ee]://", "")
  end
  path = decode(path)
  if path == "" then
    -- #anchor: in the buffer the link is in.
    if not valid(from) then
      return
    end
    local line = heading_line(buf_lines(from), anchor)
    if not line then
      say("Markdown preview", "No heading #" .. anchor .. " in " .. display_name(from), vim.log.levels.WARN)
      return
    end
    if from == state.buf then
      state.jump = line
      state.jumps = state.jumps + 1
      render()
      return "anchor", line
    end
    -- From the editor (not the shown buffer): move the cursor there.
    local win = vim.fn.bufwinid(from)
    if win ~= -1 then
      api.nvim_win_set_cursor(win, { line, 0 })
    end
    return "anchor", line
  end
  local base = base_of(from)
  if not path:match("^/") and not path:match("^~") and not path:match("^%a:[/\\]") then
    path = vim.fs.joinpath(base, path)
  end
  path = vim.fs.normalize(path)
  if not vim.uv.fs_stat(path) then
    say("Markdown preview", "Can't find " .. vim.fn.fnamemodify(path, ":~:."), vim.log.levels.WARN)
    return
  end
  local ext = (path:match("%.([%w]+)$") or ""):lower()
  if external[ext] then
    vim.ui.open(path)
    return "open"
  end
  api.nvim_set_current_win(edit_window())
  vim.cmd.edit(vim.fn.fnameescape(path))
  if anchor ~= "" then
    local line = heading_line(buf_lines(0), anchor)
    if line then
      api.nvim_win_set_cursor(0, { line, 0 })
      vim.cmd("normal! zt")
    end
  end
  if opts.via == "key" then
    gui.focus_editor()
  end
  return "edit"
end

--- Pick one of the shown file's links and follow it.
function M.pick_link(args)
  local buf = state.buf
  if not valid(buf) then
    return
  end
  local links = M.links(buf_lines(buf))
  if #links == 0 then
    say("Markdown preview", "No links in " .. display_name(buf), vim.log.levels.INFO)
    return
  end
  local seen, items = {}, {}
  for _, l in ipairs(links) do
    if not seen[l.target] then
      seen[l.target] = true
      items[#items + 1] = l
    end
  end
  vim.ui.select(items, {
    prompt = "Go to a link",
    format_item = function(l)
      local text = vim.trim(l.text:gsub("[`*]", ""))
      if text == "" or text == l.target then
        return l.target
      end
      return text .. "  " .. l.target
    end,
  }, function(choice)
    if choice then
      M.open_link(choice.target, { buf = buf, via = args and args.via })
    end
  end)
end

--- Follow the link under the cursor in the current (Markdown) buffer.
function M.follow_cursor_link()
  local buf = api.nvim_get_current_buf()
  local lnum, col = unpack(api.nvim_win_get_cursor(0))
  col = col + 1
  for _, l in ipairs(M.links({ api.nvim_buf_get_lines(buf, lnum - 1, lnum, false)[1] or "" })) do
    if col >= l.col and col <= l.end_col then
      return M.open_link(l.target, { buf = buf })
    end
  end
  say("Markdown preview", "No link under the cursor", vim.log.levels.INFO)
end

---------------------------------------------------------------------------
-- Setup
---------------------------------------------------------------------------

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.markdown_preview.setup", config, opts, { sync = { "string", values = { "top", "cursor" } } })
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  state.follow = config.follow
  doc = gui.text_model()
  M.doc = doc
  widget = gui.widget({
    id = "markdown-preview",
    title = "Markdown preview",
    icon = "book-open",
    on_show = function()
      follow_current()
      M.refresh()
    end,
    on_hide = function()
      if text_timer then
        text_timer:stop()
      end
    end,
  })
  M.widget = widget
  follow_current()
  render()

  local group = api.nvim_create_augroup("gpui.markdown_preview", { clear = true })
  api.nvim_create_autocmd({ "BufEnter", "BufWinEnter", "FileType", "BufFilePost" }, {
    group = group,
    callback = function(args)
      -- Scheduled: on BufEnter the window may not show the buffer yet, and
      -- FileType fires before the buffer is current.
      vim.schedule(function()
        local buf = api.nvim_get_current_buf()
        if config.auto_show and not widget.visible and M.is_markdown(buf) and drives(buf)
          and not state.auto_shown[buf]
        then
          state.auto_shown[buf] = true
          follow_current()
          widget:show()
          return
        end
        if args.event == "BufFilePost" and args.buf == state.buf then
          state.rendered = nil
        end
        if widget.visible then
          follow_current()
          M.refresh()
        end
      end)
    end,
  })
  api.nvim_create_autocmd({ "TextChanged", "TextChangedI", "TextChangedP", "BufReadPost" }, {
    group = group,
    callback = function(args)
      if args.buf == state.buf then
        schedule_text()
      end
    end,
  })
  api.nvim_create_autocmd({ "CursorMoved", "CursorMovedI" }, {
    group = group,
    callback = function(args)
      if args.buf == state.buf then
        schedule_scroll()
      end
    end,
  })
  -- Any window: v:event names the ones that scrolled, but checking which
  -- shows the buffer costs as much as reading the line again.
  api.nvim_create_autocmd("WinScrolled", { group = group, callback = schedule_scroll })
  api.nvim_create_autocmd({ "BufWipeout", "BufDelete" }, {
    group = group,
    callback = function(args)
      state.auto_shown[args.buf] = nil
      if args.buf == state.buf then
        state.buf, state.pinned = nil, false
        vim.schedule(function()
          follow_current()
          M.refresh()
          render()
        end)
      end
    end,
  })

  local subs = {
    toggle = function()
      if widget.visible then
        widget:hide()
      else
        widget:show()
      end
    end,
    show = function()
      widget:show()
    end,
    hide = function()
      widget:hide()
    end,
    pin = function()
      M.toggle_pin()
    end,
    follow = function()
      M.toggle_follow()
    end,
    link = M.follow_cursor_link,
    links = function()
      M.pick_link({ via = "key" })
    end,
  }
  api.nvim_create_user_command("MarkdownPreview", function(cmd)
    local fn = subs[cmd.args ~= "" and cmd.args or "toggle"]
    if not fn then
      say("Markdown preview", "unknown command " .. cmd.args .. " for :MarkdownPreview", vim.log.levels.ERROR)
      return
    end
    fn()
  end, {
    nargs = "?",
    desc = "Markdown preview: toggle, show, hide, pin, follow, link (under the cursor), links",
    complete = function()
      return vim.tbl_keys(subs)
    end,
  })
end

-- For tests.
M._state = state
M._config = function()
  return config
end

return M
