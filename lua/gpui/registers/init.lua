-- Registers and macros: every register that holds something, with its kind,
-- the register being recorded into marked live, and an editor for the
-- selected one. Macros are edited as keys in Neovim's notation
-- (`ciw"<C-r>""<Esc>w`), other registers as text; Save writes it back with
-- its type (charwise, linewise or blockwise) kept, and Run plays it on the
-- current line, a count of times or over a range of lines.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api

local config = {
  -- Show the clipboard registers (+ and *). Reading them asks the clipboard
  -- provider (xclip, pbpaste, ...) each time the list refreshes.
  system = true,
  -- Characters of a register shown on its row (the rest is cut with …).
  row_chars = 60,
  -- Registers longer than this (in characters) show only their start in the
  -- editor, which is then read-only so a save can't cut them short.
  max_edit_chars = 20000,
}

-- Options' old names, which still work with a warning (gui.check_opts).
local RENAMED = { edit_chars = "max_edit_chars" }

local gui
local widget
local list -- list model

-- Registers in the order they're listed.
local ORDER = { '"' }
for c in ("abcdefghijklmnopqrstuvwxyz"):gmatch(".") do
  ORDER[#ORDER + 1] = c
end
for _, r in ipairs({ "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "-", "+", "*", "/", ":", ".", "=", "%", "#" }) do
  ORDER[#ORDER + 1] = r
end

-- What each kind of register is called, its icon, and what it allows.
local KINDS = {
  macro = { label = "macro", icon = "repeat" },
  named = { label = "text", icon = "text" },
  unnamed = { label = "unnamed", icon = "clipboard" },
  yank = { label = "yank", icon = "clipboard" },
  delete = { label = "delete", icon = "scissors" },
  small = { label = "small delete", icon = "scissors" },
  system = { label = "clipboard", icon = "clipboard-copy" },
  selection = { label = "selection", icon = "clipboard-copy" },
  search = { label = "search", icon = "search" },
  command = { label = "command", icon = "terminal" },
  inserted = { label = "last insert", icon = "pencil" },
  expression = { label = "expression", icon = "square-function" },
  file = { label = "file name", icon = "file" },
  alternate = { label = "alternate file", icon = "files" },
}

-- Registers setreg() can't write: they're set by Neovim itself.
local READ_ONLY = { ["."] = true, ["%"] = true, ["#"] = true, [":"] = true }
-- Registers `@x` can't play (`@=` would ask for an expression).
local NO_RUN = { ["/"] = true, ["%"] = true, ["#"] = true, ["="] = true }
-- Registers `"xp` can't paste without a prompt.
local NO_PASTE = { ["="] = true }

local state = {
  regs = {}, -- name -> { name, raw, lines, regtype, kind, keys }
  selected = nil, -- the register in the editor
  mode = nil, -- "keys" or "text" in the editor (nil: what suits the register)
  draft = nil, -- the editor's text, when it differs from the register's
  gen = 0, -- bumped to give the editor a fresh field (after a save, a revert)
  count = "", -- the Run count field
  recording = "", -- reg_recording()
  recorded = {}, -- registers recorded into this session: macros for sure
}

-- Does this look like keys rather than text: control characters (other
-- than a tab or a line break) or Neovim's special-key bytes?
local function looks_like_keys(raw)
  return raw:find("[%z\1-\8\11-\31\127\128]") ~= nil
end

local function kind_of(r, raw)
  if r:match("^%l$") then
    return (state.recorded[r] or looks_like_keys(raw)) and "macro" or "named"
  end
  return ({
    ['"'] = "unnamed",
    ["0"] = "yank",
    ["-"] = "small",
    ["+"] = "system",
    ["*"] = "selection",
    ["/"] = "search",
    [":"] = "command",
    ["."] = "inserted",
    ["="] = "expression",
    ["%"] = "file",
    ["#"] = "alternate",
  })[r] or "delete"
end

local function has_clipboard()
  return vim.fn.has("clipboard") == 1
end

-- Read one register: nil when it's empty (or can't be read).
local function read(r)
  if (r == "+" or r == "*") and not (config.system and has_clipboard()) then
    return nil
  end
  -- getreg("=") would evaluate the expression again; the 1 gives it as typed.
  local ok, raw = pcall(vim.fn.getreg, r, 1)
  if not ok or type(raw) ~= "string" or raw == "" then
    return nil
  end
  local ok2, lines = pcall(vim.fn.getreg, r, 1, 1)
  local regtype = vim.fn.getregtype(r)
  local kind = kind_of(r, raw)
  local reg = {
    name = r,
    raw = raw,
    lines = ok2 and lines or vim.split(raw, "\n", { plain = true }),
    regtype = regtype,
    kind = kind,
    keys = kind == "macro" or (r ~= "=" and looks_like_keys(raw)),
  }
  if r == '"' then
    local info = vim.fn.getreginfo('"')
    reg.points_to = info.points_to
  end
  return reg
end

local function regtype_label(regtype)
  local c = regtype:sub(1, 1)
  if c == "V" then
    return "linewise"
  elseif c == "\22" then
    return "blockwise"
  end
  return "charwise"
end

-- The register's contents as the editor shows them.
local function shown(reg, mode)
  if mode == "keys" then
    return vim.fn.keytrans(reg.raw)
  end
  return table.concat(reg.lines, "\n")
end

local function editor_mode(reg)
  if state.mode then
    return state.mode
  end
  return reg.keys and "keys" or "text"
end

-- The first line of a register for its row, cut to row_chars.
local function row_text(reg)
  local s
  if reg.keys then
    -- Cut before translating too: keytrans of a huge register is slow.
    s = vim.fn.keytrans(reg.raw:sub(1, config.row_chars * 4))
  else
    local first = reg.lines[1] or ""
    if vim.trim(first) == "" and #reg.lines > 1 then
      first = reg.lines[2]
    end
    -- Indentation says little on a narrow row.
    s = vim.fn.strtrans(vim.trim(first:sub(1, config.row_chars * 4)))
  end
  if vim.fn.strchars(s) > config.row_chars then
    s = vim.fn.strcharpart(s, 0, config.row_chars - 1) .. "…"
  end
  return s
end

local function item_for(reg)
  local kind = KINDS[reg.kind]
  local recording = state.recording == reg.name
  local desc = recording and "recording" or kind.label
  if reg.name == '"' and reg.points_to and reg.points_to ~= "" then
    desc = desc .. " · from " .. reg.points_to
  end
  local n = #reg.lines
  if reg.regtype:sub(1, 1) == "V" and n > 1 then
    desc = desc .. " · " .. n .. " lines"
  elseif n > 1 and not reg.keys then
    desc = desc .. " · " .. n .. " lines"
  end
  local actions = {}
  if not NO_PASTE[reg.name] then
    actions[#actions + 1] = "paste"
  end
  if reg.kind == "macro" and not recording then
    actions[#actions + 1] = "run"
  end
  -- The register's name leads the row, as in :registers: a badge at the
  -- right is pushed out of a narrow dock by a long first line.
  -- Name and contents are typed text: the editor's font.
  local text = {
    { '"' .. reg.name, recording and "gui.error" or "gui.fg", mono = true },
    { "  " },
    reg.raw == "" and { "Recording…", "gui.muted" } or { row_text(reg), "gui.fg", mono = true },
  }
  return {
    key = reg.name,
    text = text,
    icon = recording and "circle-dot" or kind.icon,
    icon_hl = recording and "gui.error" or "gui.muted",
    desc = desc,
    tooltip = ('"%s: %s, %s'):format(reg.name, recording and "recording" or kind.label, regtype_label(reg.regtype)),
    actions = actions,
  }
end

local render

-- Read every register again and update the list.
function M.refresh()
  if not widget then
    return
  end
  state.recording = vim.fn.reg_recording()
  local regs, items = {}, {}
  for _, r in ipairs(ORDER) do
    local reg = read(r)
    if not reg and r == state.recording then
      -- Recording into an empty register: show it anyway.
      reg = { name = r, raw = "", lines = { "" }, regtype = "v", kind = "macro", keys = true }
    end
    if reg then
      regs[r] = reg
      items[#items + 1] = item_for(reg)
    end
  end
  -- Recording goes first, so it's seen.
  if state.recording ~= "" then
    for i, item in ipairs(items) do
      if item.key == state.recording then
        table.remove(items, i)
        table.insert(items, 1, item)
        break
      end
    end
  end
  local old = state.selected and state.regs[state.selected]
  local new = state.selected and regs[state.selected]
  state.regs = regs
  if state.selected and not new then
    state.selected, state.draft, state.mode = nil, nil, nil
  elseif old and new and old.raw ~= new.raw then
    -- Changed under the editor: show the new contents, keep nothing typed.
    -- After our own save the field stays (and keeps the keyboard); it's
    -- only given the contents as Neovim normalised them.
    state.draft = nil
    if state.saved == state.selected then
      state.refill = true
    else
      state.gen = state.gen + 1
    end
  end
  state.saved = nil
  list:set(items)
  render()
end

local pending = false
-- Refresh once at the end of this turn of the event loop (several events
-- often come together), and only while the panel shows.
local function schedule_refresh()
  if pending or not (widget and widget.visible) then
    return
  end
  pending = true
  vim.schedule(function()
    pending = false
    M.refresh()
  end)
end

local function notify(msg, level)
  say("Registers", msg, level or vim.log.levels.INFO)
end

---------------------------------------------------------------------------
-- Actions
---------------------------------------------------------------------------

local actions = {}

local function sel()
  return state.selected and state.regs[state.selected]
end

-- Run a Normal-mode command in the editor, reporting errors.
local function normal(cmd)
  local ok, err = pcall(vim.cmd, cmd)
  if not ok then
    notify(tostring(err):gsub("^Vim[^:]*:", ""), vim.log.levels.ERROR)
  end
  return ok
end

function actions.paste(r, before)
  if NO_PASTE[r] then
    return
  end
  normal(("normal! %s%s%s"):format('"', r, before and "P" or "p"))
  schedule_refresh()
end

-- Play register r: `count` times on the current line, or on each line of a
-- range (":5,9", "'<,'>").
function actions.run(r, count, range)
  if NO_RUN[r] then
    return
  end
  if state.recording ~= "" then
    notify("Stop recording first (q)", vim.log.levels.WARN)
    return
  end
  count = tonumber(count)
  local n = (count and count > 1) and tostring(math.floor(count)) or ""
  if range then
    normal(("%snormal! @%s"):format(range, r))
  else
    normal(("normal! %s@%s"):format(n, r))
  end
  schedule_refresh()
end

-- Ask for the lines to run register r on. A visual selection in the editor
-- is used straight away.
function actions.run_on_lines(r)
  local mode = vim.fn.mode()
  if mode == "v" or mode == "V" or mode == "\22" then
    local a, b = vim.fn.line("v"), vim.fn.line(".")
    api.nvim_feedkeys(api.nvim_replace_termcodes("<Esc>", true, false, true), "nx", false)
    actions.run(r, nil, ("%d,%d"):format(math.min(a, b), math.max(a, b)))
    return
  end
  local default = "."
  if vim.fn.line("'<") > 0 then
    default = "'<,'>"
  end
  vim.ui.input({ prompt = ("Run @%s on lines (5,20 or %%)"):format(r), default = default }, function(range)
    if range and vim.trim(range) ~= "" then
      actions.run(r, nil, vim.trim(range))
    end
  end)
end

-- Write the editor's text back to register r, keeping its type.
function actions.save(r, text, mode)
  local reg = state.regs[r]
  if not reg or READ_ONLY[r] then
    return
  end
  local regtype = reg.regtype:sub(1, 1)
  local how = ({ v = "c", V = "l", ["\22"] = "b" })[regtype] or "c"
  local value
  if mode == "keys" then
    value = api.nvim_replace_termcodes(text, true, true, true)
    -- replace_termcodes escapes a 0x80 byte inside a character (😀 ends in
    -- one) for the typeahead; a register holds it as is (`@` escapes it
    -- again when it plays the register).
    value = value:gsub("\128\254X", "\128")
  else
    value = text
  end
  local lines = vim.split(value, "\n", { plain = true })
  if how == "l" and #lines > 1 and lines[#lines] == "" then
    -- A linewise register's last line break is its type, not a line.
    table.remove(lines)
  end
  local ok, err = pcall(vim.fn.setreg, r, lines, how)
  if not ok then
    notify(("can't write %s: %s"):format(r, err), vim.log.levels.ERROR)
    return
  end
  state.draft = nil
  state.saved = r
  M.refresh()
end

function actions.clear(r)
  if READ_ONLY[r] then
    return
  end
  local ok, err = pcall(vim.fn.setreg, r, {})
  if not ok then
    notify(("can't clear %s: %s"):format(r, err), vim.log.levels.ERROR)
  end
  state.recorded[r] = nil
  M.refresh()
end

function actions.copy(r)
  local reg = state.regs[r]
  if not reg then
    return
  end
  if not has_clipboard() then
    notify("no clipboard provider (see :help clipboard)", vim.log.levels.ERROR)
    return
  end
  local ok, err = pcall(vim.fn.setreg, "+", reg.lines, reg.regtype)
  if ok then
    notify(("copied %s to the clipboard"):format(r))
  else
    notify("can't copy: " .. tostring(err), vim.log.levels.ERROR)
  end
  M.refresh()
end

local function revert()
  state.draft = nil
  state.gen = state.gen + 1
  render()
end

---------------------------------------------------------------------------
-- Rendering
---------------------------------------------------------------------------

local function select_register(r)
  if state.selected ~= r then
    state.selected = r
    state.draft, state.mode = nil, nil
    state.gen = state.gen + 1
  end
  render()
end

local function editor()
  local reg = sel()
  if not reg then
    return nil
  end
  local r = reg.name
  local mode = editor_mode(reg)
  local read_only = READ_ONLY[r]
  local too_big = #reg.raw > config.max_edit_chars
  local recording = state.recording == r
  local original = shown(reg, mode)
  local value = original
  if too_big then
    value = shown({ raw = reg.raw:sub(1, config.max_edit_chars), lines = vim.split(reg.raw:sub(1, config.max_edit_chars), "\n", { plain = true }) }, mode)
  end
  local dirty = state.draft ~= nil and state.draft ~= value
  -- The field's value only changes with a new field (state.gen), so
  -- re-rendering while typing never moves the cursor.
  if state.field_gen ~= state.gen or state.field_key ~= r .. mode then
    state.field_gen, state.field_key = state.gen, r .. mode
    state.field_value = state.draft or value
  elseif state.refill then
    state.field_value = value
  end
  state.refill = false
  local can_save = not read_only and not too_big and not recording and dirty

  local note
  if recording then
    note = { { "Recording into this register. Press q in the editor to stop.", "gui.warn" } }
  elseif too_big then
    note = {
      {
        ("Showing the first %d of %d characters, so it can't be saved here."):format(config.max_edit_chars, #reg.raw),
        "gui.muted",
      },
    }
  elseif read_only then
    note = { { "Neovim sets this register itself: it can't be changed here.", "gui.muted" } }
  else
    local n = #reg.lines
    local what = regtype_label(reg.regtype)
    if n > 1 then
      what = what .. ", " .. n .. " lines"
    end
    note = {
      { what, "gui.muted" },
      { dirty and " · unsaved" or "", "gui.warn" },
      { mode == "keys" and " · keys in Neovim's notation" or "", "gui.muted" },
    }
  end

  local title = (reg.kind == "macro" and "Macro @" or 'Register "') .. r
  return gui.section({
    id = "editor",
    title = title,
    actions = {
      gui.button({
        icon = "copy",
        tooltip = "Copy to the clipboard",
        key = "y",
        disabled = r == "+",
        on_click = function()
          actions.copy(r)
        end,
      }),
      gui.button({
        icon = "trash-2",
        tooltip = "Clear the register",
        key = "X",
        disabled = read_only,
        on_click = function()
          actions.clear(r)
        end,
      }),
    },
    gui.col({
      pad = 4,
      gap = 6,
      gui.row({
        gap = 4,
        gui.select({
          segmented = true,
          value = mode,
          tooltip = "Edit as keys or as text",
          key = "m",
          items = {
            { value = "keys", label = "Keys", tooltip = "Neovim's key notation: <Esc>, <CR>, <C-r>" },
            { value = "text", label = "Text", tooltip = "The text as it is, line by line" },
          },
          on_change = function(v)
            if v ~= mode then
              state.mode = v
              state.draft = nil
              state.gen = state.gen + 1
              render()
            end
          end,
        }),
        gui.spacer(),
        dirty and gui.button({
          icon = "rotate-ccw",
          tooltip = "Revert to what's in the register",
          key = "u",
          on_click = revert,
        }),
        not read_only and gui.button({
          label = "Save",
          icon = "save",
          key = "<C-s>",
          tooltip = "Write back to the register (⏎ in the field)",
          disabled = not can_save,
          on_click = function()
            actions.save(r, state.draft, mode)
          end,
        }),
      }),
      gui.input({
        mono = true,
        clear_on_submit = false,
        key = ("reg:%s:%s:%d"):format(r, mode, state.gen),
        value = state.field_value,
        multiline = true,
        placeholder = read_only and "" or "Empty",
        on_change = function(text)
          local was = state.draft ~= nil and state.draft ~= value
          state.draft = text
          if was ~= (text ~= value) then
            render()
          end
        end,
        on_submit = function(text)
          -- Enter saves; the field keeps its text and the keyboard.
          if read_only or too_big or recording then
            return
          end
          actions.save(r, text, mode)
        end,
      }),
      gui.text(note, nil, { size = "small" }),
      not NO_RUN[r] and gui.row({
        gap = 4,
        gui.button({
          label = "Run",
          icon = "play",
          hl = "gui.primary",
          key = "@",
          tooltip = "Run on the current line, Count times",
          disabled = recording,
          on_click = function()
            actions.run(r, state.count)
          end,
        }),
        gui.input({
          key = "count",
          mono = true,
          clear_on_submit = false,
          value = state.count,
          placeholder = "Count",
          grow = true,
          on_change = function(text)
            state.count = text
          end,
          on_submit = function(text)
            -- Enter runs it; the count stays for the next run.
            state.count = text
            actions.run(r, text)
          end,
        }),
        -- An icon, so the count field keeps room in a narrow dock.
        gui.button({
          icon = "list",
          key = "L",
          tooltip = "Run on lines: each line of a range or the visual selection",
          disabled = recording,
          on_click = function()
            actions.run_on_lines(r)
          end,
        }),
      }),
    }),
  })
end

render = function()
  if not widget then
    return
  end
  local recording = state.recording ~= "" and gui.badge({
    text = { gui.dot("gui.error"), { " Recording @" .. state.recording, "gui.error" } },
  })
  widget:set(gui.col({
    grow = true,
    gui.section({
      id = "registers",
      title = "Registers",
      grow = true,
      actions = {
        recording,
        gui.button({ icon = "refresh-cw", tooltip = "Read the registers again", key = "R", on_click = M.refresh }),
      },
      gui.list({
        model = list,
        empty = "Nothing in the registers yet. Yank, delete or record a macro with qa…q",
        on_select = function(args)
          select_register(args.key)
        end,
        on_open = function(args)
          select_register(args.key)
        end,
        row_actions = {
          {
            id = "paste",
            icon = "clipboard",
            label = "Paste after the cursor",
            key = "p",
            on_click = function(args)
              actions.paste(args.key)
            end,
          },
          {
            id = "run",
            icon = "play",
            label = "Run on the current line",
            key = "@",
            on_click = function(args)
              actions.run(args.key, state.count)
            end,
          },
        },
        menu = function(args)
          local r = args.key
          local reg = state.regs[r]
          if not reg then
            return {}
          end
          return {
            { label = "Paste after the cursor", icon = "clipboard", key = "p", disabled = NO_PASTE[r], on_click = function() actions.paste(r) end },
            { label = "Paste before the cursor", icon = "clipboard", key = "P", disabled = NO_PASTE[r], on_click = function() actions.paste(r, true) end },
            { label = "Run", icon = "play", key = "@", disabled = NO_RUN[r], on_click = function() actions.run(r, state.count) end },
            { label = "Run on lines…", icon = "list", key = "L", disabled = NO_RUN[r], on_click = function() actions.run_on_lines(r) end },
            { label = "Copy to the clipboard", icon = "copy", key = "y", disabled = r == "+", on_click = function() actions.copy(r) end },
            { label = "Clear", icon = "trash-2", key = "X", disabled = READ_ONLY[r], on_click = function() actions.clear(r) end },
          }
        end,
      }),
    }),
    editor(),
  }))
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    local _, moved = gpui.check_opts("gpui.registers.setup", config, opts, nil, RENAMED)
    opts = moved
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  list = gui.list_model()
  M.list = list
  widget = gui.widget({
    id = "registers",
    title = "Registers",
    icon = "clipboard",
    on_show = function()
      M.refresh()
    end,
    keys = {
      P = { function()
        if state.selected then
          actions.paste(state.selected, true)
        end
      end, desc = "Paste the selected register before the cursor" },
    },
  })
  render()
  local group = api.nvim_create_augroup("gpui.registers", { clear = true })
  -- Nothing fires for `:let @a = ...` or setreg(), so also read them again
  -- after each command line and when the window gets focus.
  api.nvim_create_autocmd({ "TextYankPost", "FocusGained", "CmdlineLeave", "BufEnter", "InsertLeave" }, {
    group = group,
    callback = schedule_refresh,
  })
  api.nvim_create_autocmd("RecordingEnter", {
    group = group,
    callback = function()
      schedule_refresh()
    end,
  })
  api.nvim_create_autocmd("RecordingLeave", {
    group = group,
    callback = function()
      state.recorded[vim.v.event.regname] = true
      -- The register is written after this event: read it on the next turn.
      vim.schedule(function()
        if widget and widget.visible then
          M.refresh()
        end
      end)
    end,
  })
  require("gpui.panel_command")("Registers", {
    widget = widget,
    desc = "Registers panel: focus it, or toggle, close",
  })
end

-- For tests.
M._state = state
M._actions = actions

return M
