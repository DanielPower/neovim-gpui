-- Undo history: the current buffer's undo tree (:help undo-tree), with each
-- state's time and how many lines it added and removed, alternate branches
-- as children of the change they branch beside, saves marked and the
-- current state clearly shown. Selecting a state shows its diff in a real
-- Neovim window (ft=diff) below; Enter (or the row's button) goes back to it
-- with :undo N.
--
-- The text of an old state comes from a hidden copy of the buffer: its undo
-- history is written with :wundo and read into the copy with :rundo, and the
-- copy is undone instead. The buffer itself is never touched, so its
-- language servers, marks, view and 'modified' see nothing.
--
-- Works in neovim-gpui only; elsewhere setup() does nothing.

local M = {}

local say = require("gpui.message")

local api = vim.api

local config = {
  -- Wait this long (ms) after a change before reading the tree again.
  debounce = 300,
  -- Count the lines each state added and removed. It replays the history in
  -- a hidden copy of the buffer, a few states at a time; these limits keep
  -- that cheap.
  stats = true,
  stats_max_lines = 20000, -- skip buffers longer than this
  stats_max_states = 1000, -- only the newest this many states
  -- Lines of context in the diff.
  context = 3,
  -- Show the diff of the selected state.
  preview = true,
  -- "current": what going back to the state would change; "change": the
  -- change that made the state.
  diff = "current",
}

local gui
local widget
local tree -- tree model

local state = {
  buf = nil, -- the buffer whose history shows
  ut = nil, -- its undotree()
  nodes = {}, -- seq -> { seq, time, parent, save, curhead, newhead, branch, branches }
  n_branches = 0,
  selected = nil, -- the selected seq
  pinned = false, -- the user selected a state other than the current one
  has_branches = {}, -- seq -> true for states shown with branches
  preview = true,
  diff = "current",
  stats = {}, -- buf -> { ["seq:time"] = { add, del, snippet } }
  opened = {}, -- buf -> time it was read
}

local diff_buf -- the preview's scratch buffer
local copy = { buf = nil, src = nil, tick = nil, seq_last = nil } -- the hidden copy

local function valid(buf)
  return buf and api.nvim_buf_is_valid(buf)
end

-- Buffers whose history we show: normal ones (files, or a new unnamed one),
-- not help, terminals, quickfix, our own preview...
local function wanted(buf)
  return valid(buf) and vim.bo[buf].buftype == "" and buf ~= copy.buf and buf ~= diff_buf
end

---------------------------------------------------------------------------
-- The hidden copy, and the text at a state
---------------------------------------------------------------------------

-- Make the copy hold `buf`'s text and undo history. Reused until the buffer
-- changes (by its changedtick).
local function sync_copy(buf)
  local tick = api.nvim_buf_get_changedtick(buf)
  if copy.src == buf and copy.tick == tick and valid(copy.buf) then
    return true
  end
  local tmp = vim.fn.tempname()
  local ok, err = pcall(api.nvim_buf_call, buf, function()
    vim.cmd("silent wundo! " .. vim.fn.fnameescape(tmp))
  end)
  if not ok or vim.fn.filereadable(tmp) == 0 then
    -- No history to write (an empty tree), or the write failed.
    copy.src = nil
    if not ok then
      say("Undo history", "can't read the undo tree: " .. tostring(err), vim.log.levels.WARN)
    end
    return false
  end
  if not valid(copy.buf) then
    copy.buf = api.nvim_create_buf(false, true)
    vim.bo[copy.buf].bufhidden = "hide"
    vim.bo[copy.buf].swapfile = false
  end
  local b = copy.buf
  vim.bo[b].undolevels = -1
  api.nvim_buf_set_lines(b, 0, -1, false, api.nvim_buf_get_lines(buf, 0, -1, false))
  vim.bo[b].undolevels = math.max(vim.o.undolevels, 1000)
  ok, err = pcall(api.nvim_buf_call, b, function()
    vim.cmd("silent rundo " .. vim.fn.fnameescape(tmp))
  end)
  vim.fn.delete(tmp)
  if not ok then
    copy.src = nil
    say("Undo history", "can't copy the undo tree: " .. tostring(err), vim.log.levels.WARN)
    return false
  end
  copy.src, copy.tick = buf, tick
  copy.seq_last = vim.fn.undotree(b).seq_last
  return true
end

-- The lines of `buf` at undo state `seq`, without touching the buffer.
-- `stale_ok`: a copy made before the buffer last changed will do (old
-- states never change), so the stats don't copy the buffer for every edit.
local function text_at(buf, seq, stale_ok)
  local fresh = copy.src == buf and valid(copy.buf) and seq <= (copy.seq_last or -1)
  if not (stale_ok and fresh) and not sync_copy(buf) then
    return nil
  end
  local lines
  local ok = pcall(api.nvim_buf_call, copy.buf, function()
    vim.cmd("silent undo " .. seq)
    lines = api.nvim_buf_get_lines(0, 0, -1, false)
  end)
  return ok and lines or nil
end

local function joined(lines)
  return table.concat(lines, "\n") .. "\n"
end

---------------------------------------------------------------------------
-- The tree
---------------------------------------------------------------------------

local function stat_key(node)
  return node.seq .. ":" .. (node.time or 0)
end

local function stats_of(node)
  local s = state.stats[state.buf]
  return s and s[stat_key(node)]
end

local function time_label(t)
  if not t then
    return nil
  end
  local ago = os.time() - t
  if ago < 0 then
    ago = 0
  end
  if ago < 10 then
    return "just now"
  elseif ago < 60 then
    return ago .. "s ago"
  elseif ago < 3600 then
    return math.floor(ago / 60) .. " min ago"
  elseif os.date("%Y%m%d", t) == os.date("%Y%m%d") then
    return os.date("%H:%M", t)
  elseif os.date("%Y", t) == os.date("%Y") then
    return os.date("%b %d %H:%M", t)
  end
  return os.date("%Y-%m-%d %H:%M", t)
end

-- Walk a list of undotree() entries: each follows the one before (the
-- first follows `parent`); an entry's `alt` is a branch beside it, starting
-- from the same parent. The tree shows a branch as children of the state
-- it grew from (node.branches), so it reads "from here, another way went".
local function walk(entries, parent, nodes, depth)
  local prev = parent
  local out = {}
  for i, e in ipairs(entries or {}) do
    local node = {
      seq = e.seq,
      time = e.time,
      parent = prev,
      save = e.save,
      curhead = e.curhead,
      newhead = e.newhead,
      branch = depth > 0,
      fork = depth > 0 and i == 1, -- the first state of a branch
    }
    nodes[e.seq] = node
    if e.alt then
      state.n_branches = state.n_branches + 1
      local from = nodes[prev]
      from.branches = from.branches or {}
      table.insert(from.branches, walk(e.alt, prev, nodes, depth + 1))
    end
    out[#out + 1] = node
    prev = e.seq
  end
  return out
end

local item_for

-- The branches that grew from a node, as its children: each branch in
-- order, oldest first like the main line, its first state marked with a fork.
local function with_branches(item, node)
  if node.branches then
    local kids = {}
    for _, branch in ipairs(node.branches) do
      for _, n in ipairs(branch) do
        kids[#kids + 1] = item_for(n)
      end
    end
    item.children = kids
    -- Branches start open: seeing them is the point. `expanded` is only
    -- read when a key first appears, so a state that gains its first
    -- branch later is opened by set_items; after that the user's choice
    -- stays.
    item.expanded = true
    state.has_branches[node.seq] = true
  end
  return item
end

item_for = function(node)
  local ut = state.ut
  local current = node.seq == ut.seq_cur
  local s = stats_of(node)
  local text
  if s then
    text = { { "+" .. s.add, "gui.added" }, { " " }, { "\u{2212}" .. s.del, "gui.removed" } }
  else
    text = { { "Change " .. node.seq } }
  end
  local desc = {}
  desc[#desc + 1] = time_label(node.time)
  if s and s.snippet and s.snippet ~= "" then
    desc[#desc + 1] = s.snippet
  end
  if node.curhead then
    desc[#desc + 1] = "next redo"
  end
  local badge = {}
  if node.save then
    badge[#badge + 1] = {
      icon = "save",
      hl = "gui.muted",
      tooltip = node.save == ut.save_last and "Last written here" or ("Written here (write " .. node.save .. ")"),
    }
    badge[#badge + 1] = { " " }
  end
  -- The current state gets the model's current mark (set_items); the
  -- filled dot says it in shape too, not only in colour.
  badge[#badge + 1] = { "#" .. node.seq, "gui.muted", mono = true }
  local tip = ("State %d%s"):format(node.seq, node.time and (", " .. os.date("%Y-%m-%d %H:%M:%S", node.time)) or "")
  if node.branch then
    tip = tip .. ", on a branch"
  end
  local item = {
    key = tostring(node.seq),
    text = text,
    desc = table.concat(desc, " · "),
    icon = current and "circle-dot" or (node.fork and "git-fork" or "circle"),
    icon_hl = "gui.muted",
    badge = badge,
    tooltip = tip,
    actions = current and {} or { "restore" },
  }
  return with_branches(item, node)
end

local function original_item()
  local ut = state.ut
  local current = ut.seq_cur == 0
  local opened = state.opened[state.buf]
  return with_branches({
    key = "0",
    text = "Original",
    desc = opened and ("opened " .. time_label(opened)) or "before the first change",
    icon = current and "circle-dot" or "file",
    icon_hl = "gui.muted",
    badge = { { "#0", "gui.muted", mono = true } },
    tooltip = "The text before the oldest change Neovim remembers",
    actions = current and {} or { "restore" },
  }, state.nodes[0])
end

local render, update_preview, start_stats

local function set_items()
  if not state.ut or #state.ut.entries == 0 then
    tree:set({})
    tree:set_current(nil)
    return
  end
  local had = state.has_branches
  state.has_branches = {}
  -- Oldest first, so a branch reads down from where it forked, as the main
  -- line does; the current state is revealed, wherever it is.
  local items = { original_item() }
  for _, node in ipairs(state.main) do
    items[#items + 1] = item_for(node)
  end
  tree:set(items)
  tree:set_current(tostring(state.ut.seq_cur))
  for seq in pairs(state.has_branches) do
    if not had[seq] then
      tree:expand(tostring(seq), true)
    end
  end
end

-- Read the buffer's undo tree again.
function M.refresh()
  if not widget or not widget.visible then
    return
  end
  local buf = state.buf
  if not wanted(buf) then
    state.buf, state.ut, state.nodes, state.main = nil, nil, {}, {}
    tree:set({})
    render()
    return
  end
  local mode = api.nvim_get_mode().mode
  if mode:match("^[iR]") then
    -- Undo isn't synced while typing: InsertLeave refreshes.
    return
  end
  local ut = vim.fn.undotree(buf)
  local reset = state.ut and state.ut_buf == buf and ut.seq_last < state.ut.seq_last
  if reset then
    -- The history was cleared (or reloaded): seqs mean something else now.
    state.stats[buf] = nil
    copy.src = nil
  end
  local first = state.ut_buf ~= buf
  if first then
    -- Another buffer: its seqs are other states, so start the tree afresh.
    tree:set({})
    state.has_branches = {}
  end
  state.ut, state.ut_buf = ut, buf
  state.nodes, state.n_branches = { [0] = { seq = 0 } }, 0
  state.main = walk(ut.entries, 0, state.nodes, 0)
  if state.selected and not state.nodes[state.selected] then
    state.selected = nil
  end
  -- Until the user picks another state, the selection follows the current
  -- one.
  local follow_current = first or not state.pinned
  if follow_current then
    state.selected, state.pinned = ut.seq_cur, false
  end
  set_items()
  render()
  if follow_current and #ut.entries > 0 then
    tree:reveal(tostring(ut.seq_cur))
  end
  update_preview()
  start_stats()
end

local timer
local function schedule_refresh(delay)
  if not (widget and widget.visible) then
    return
  end
  timer = timer or vim.uv.new_timer()
  timer:stop()
  timer:start(delay or config.debounce, 0, vim.schedule_wrap(M.refresh))
end

-- Show the history of the current buffer, if it's one we follow.
local function follow()
  local buf = api.nvim_get_current_buf()
  if wanted(buf) and buf ~= state.buf then
    state.buf = buf
    state.selected = nil
    state.ut_buf = nil
    schedule_refresh(0)
  end
end

---------------------------------------------------------------------------
-- Line counts, a few states at a time
---------------------------------------------------------------------------

local stats_job = 0

local function count(a, b)
  local hunks = vim.text.diff(joined(a), joined(b), { result_type = "indices", algorithm = "histogram" })
  local add, del, snippet = 0, 0, nil
  for _, h in ipairs(hunks) do
    del = del + h[2]
    add = add + h[4]
    if not snippet then
      local from = h[4] > 0 and b or a
      local start, n = h[4] > 0 and h[3] or h[1], h[4] > 0 and h[4] or h[2]
      for i = start, start + n - 1 do
        local line = vim.trim(from[i] or "")
        if line ~= "" then
          snippet = vim.fn.strcharpart(line, 0, 40)
          break
        end
      end
    end
  end
  return { add = add, del = del, snippet = snippet }
end

start_stats = function()
  if not config.stats or not valid(state.buf) or not state.ut then
    return
  end
  local buf = state.buf
  if api.nvim_buf_line_count(buf) > config.stats_max_lines then
    return
  end
  local cache = state.stats[buf] or {}
  state.stats[buf] = cache
  -- The newest first: they matter most.
  local todo = {}
  for seq, node in pairs(state.nodes) do
    if seq > 0 and not cache[stat_key(node)] then
      todo[#todo + 1] = node
    end
  end
  if #todo == 0 then
    return
  end
  table.sort(todo, function(a, b)
    return a.seq > b.seq
  end)
  while #todo > config.stats_max_states do
    table.remove(todo)
  end
  stats_job = stats_job + 1
  local job = stats_job
  local i = 1
  local last_seq, last_lines -- the text fetched last, often the next one's
  local function fetch(seq)
    if seq == last_seq then
      return last_lines
    end
    local lines = text_at(buf, seq, true)
    last_seq, last_lines = seq, lines
    return lines
  end
  local function step()
    if job ~= stats_job or state.buf ~= buf or not valid(buf) or not (widget and widget.visible) then
      return
    end
    local started = vim.uv.hrtime()
    local changed = false
    while i <= #todo and (vim.uv.hrtime() - started) < 15e6 do
      local node = todo[i]
      i = i + 1
      local b = fetch(node.seq)
      local a = b and fetch(node.parent)
      -- fetch(parent) replaced the cache with the parent: the next node is
      -- usually that parent, whose text it then has.
      if a and b then
        cache[stat_key(node)] = count(a, b)
        changed = true
      end
    end
    if changed and state.buf == buf then
      set_items()
    end
    if i <= #todo then
      vim.defer_fn(step, 1)
    end
  end
  vim.schedule(step)
end

---------------------------------------------------------------------------
-- The preview
---------------------------------------------------------------------------

local function diff_lines()
  local buf, seq = state.buf, state.selected
  if not valid(buf) or not seq or not state.nodes[seq] then
    return { "Select a state to see its changes." }, nil
  end
  local name = vim.fn.fnamemodify(api.nvim_buf_get_name(buf), ":t")
  if name == "" then
    name = "[No Name]"
  end
  local node = state.nodes[seq]
  local a, b, a_label, b_label
  if state.diff == "change" then
    if seq == 0 then
      return { "The original text: no change made it." }, nil
    end
    a, b = text_at(buf, node.parent), text_at(buf, seq)
    a_label = ("%s  #%d"):format(name, node.parent)
    b_label = ("%s  #%d"):format(name, seq)
  else
    a = api.nvim_buf_get_lines(buf, 0, -1, false)
    b = text_at(buf, seq)
    a_label = name .. "  now"
    b_label = ("%s  #%d %s"):format(name, seq, time_label(node.time) or "original")
  end
  if not (a and b) then
    return { "Couldn't read that state's text." }, nil
  end
  local out = vim.text.diff(joined(a), joined(b), { result_type = "unified", ctxlen = config.context, algorithm = "histogram" })
  if out == "" then
    if state.diff == "change" then
      return { "This change left the text as it was." }, 0
    end
    return { "Same text as now." }, 0
  end
  local lines = { "--- " .. a_label, "+++ " .. b_label }
  vim.list_extend(lines, vim.split(out, "\n", { plain = true, trimempty = true }))
  return lines, #lines
end

update_preview = function()
  if not state.preview or not (widget and widget.visible) then
    return
  end
  if not valid(diff_buf) then
    diff_buf = api.nvim_create_buf(false, true)
    vim.bo[diff_buf].bufhidden = "hide"
    vim.bo[diff_buf].swapfile = false
    api.nvim_buf_set_name(diff_buf, "undo-history://diff")
    vim.bo[diff_buf].filetype = "diff"
  end
  local lines = diff_lines()
  vim.bo[diff_buf].modifiable = true
  api.nvim_buf_set_lines(diff_buf, 0, -1, false, lines)
  vim.bo[diff_buf].modifiable = false
  vim.bo[diff_buf].modified = false
  local win = widget:view_win("diff")
  if win then
    pcall(api.nvim_win_set_cursor, win, { 1, 0 })
  end
end

---------------------------------------------------------------------------
-- Going back to a state
---------------------------------------------------------------------------

function M.restore(seq)
  local buf = state.buf
  if not valid(buf) or not seq then
    return
  end
  local win = vim.fn.bufwinid(buf)
  if api.nvim_get_current_buf() == buf then
    win = api.nvim_get_current_win()
  end
  local function go()
    vim.cmd("undo " .. seq)
  end
  local ok, err
  if win ~= -1 then
    ok, err = pcall(api.nvim_win_call, win, go)
  else
    ok, err = pcall(api.nvim_buf_call, buf, go)
  end
  if not ok then
    say("Undo history", tostring(err):gsub("^Vim[^:]*:", ""), vim.log.levels.ERROR)
  end
  state.selected, state.pinned = seq, false
  M.refresh()
end

---------------------------------------------------------------------------
-- Rendering
---------------------------------------------------------------------------

local function header()
  local buf = state.buf
  local name = vim.fn.fnamemodify(api.nvim_buf_get_name(buf), ":t")
  if name == "" then
    name = "[No Name]"
  end
  local n = state.ut and #vim.tbl_keys(state.nodes) - 1 or 0
  local summary = ("%d change%s"):format(n, n == 1 and "" or "s")
  if state.n_branches > 0 then
    summary = summary .. (" · %d branch%s"):format(state.n_branches, state.n_branches == 1 and "" or "es")
  end
  return gui.row({
    pad = 4,
    gap = 6,
    gui.text({ { name, "gui.fg" }, { "  " .. summary, "gui.muted" } }, nil, { wrap = false, grow = true }),
    gui.button({
      icon = "diff",
      tooltip = "Show the diff of the selected state",
      pressed = state.preview,
      key = "p",
      on_click = function()
        state.preview = not state.preview
        render()
        update_preview()
      end,
    }),
  })
end

render = function()
  if not widget then
    return
  end
  if not valid(state.buf) then
    widget:set(gui.col({
      pad = 8,
      gap = 6,
      gui.row({ gap = 6, gui.icon("history", "gui.muted"), gui.text("Open a file to see its undo history", "gui.muted") }),
    }))
    return
  end
  local empty = not state.ut or #state.ut.entries == 0
  local states = gui.tree({
      model = tree,
      empty = "No changes yet. Edits to this buffer show here",
      on_select = function(args)
        state.selected = tonumber(args.key)
        state.pinned = state.ut ~= nil and state.selected ~= state.ut.seq_cur
        update_preview()
      end,
      on_open = function(args)
        -- A single click on a row (a leaf "opens" on one) only selects it:
        -- going back is Enter, a double-click, the row's button or the
        -- menu, so a stray click never changes the buffer.
        if args.via ~= "key" and args.via ~= "double_click" then
          return
        end
        M.restore(tonumber(args.key))
      end,
      row_actions = {
        {
          id = "restore",
          icon = "rotate-ccw",
          label = "Go back to this state",
          key = "<CR>",
          on_click = function(args)
            M.restore(tonumber(args.key))
          end,
        },
      },
      menu = function(args)
        local seq = tonumber(args.key)
        return {
          { label = "Go back to this state", icon = "rotate-ccw", key = "⏎", on_click = function() M.restore(seq) end },
          {
            label = "Show its change",
            icon = "diff",
            disabled = seq == 0,
            on_click = function()
              state.selected, state.diff, state.preview = seq, "change", true
              render()
              update_preview()
            end,
          },
          {
            label = "Compare with now",
            icon = "git-compare",
            on_click = function()
              state.selected, state.diff, state.preview = seq, "current", true
              render()
              update_preview()
            end,
          },
        }
      end,
    })
  local diff = (state.preview and not empty) and gui.section({
      id = "diff",
      title = "Diff",
      grow = true,
      actions = {
        gui.select({
          segmented = true,
          value = state.diff,
          key = "d",
          tooltip = "Compare the state with the text now, or show the change that made it",
          items = {
            { value = "current", label = "To now", tooltip = "What going back to it would change" },
            { value = "change", label = "Its change", tooltip = "The change that made this state" },
          },
          on_change = function(v)
            state.diff = v
            render()
            update_preview()
          end,
        }),
      },
      gui.buffer({
        key = "diff",
        buf = diff_buf,
        wo = { wrap = false, number = false, signcolumn = "no", foldcolumn = "0", cursorline = false, list = false },
      }),
    })
  widget:set(gui.col({
    grow = true,
    header(),
    -- The states and the diff share the panel: stacked in a side dock,
    -- side by side in a wide one, and the user can drag the divider.
    diff and gui.split({
      id = "undo",
      ratio = 0.45,
      min_size = 80,
      first = gui.col({ grow = true, states }),
      second = diff,
    }) or states,
  }))
end

function M.setup(opts)
  -- Warn about unknown options and wrong types (once; never throws).
  local has_gui, gpui = pcall(require, "neovim_gpui")
  if has_gui and gpui.check_opts then
    gpui.check_opts("gpui.undo_history.setup", config, opts, { diff = { "string", values = { "current", "change" } } })
  end
  config = vim.tbl_extend("force", config, opts or {})
  local ok, mod = pcall(require, "neovim_gpui")
  if not ok then
    return
  end
  gui = mod
  state.preview = config.preview
  state.diff = config.diff
  tree = gui.tree_model()
  M.tree = tree
  diff_buf = api.nvim_create_buf(false, true)
  vim.bo[diff_buf].bufhidden = "hide"
  vim.bo[diff_buf].swapfile = false
  pcall(api.nvim_buf_set_name, diff_buf, "undo-history://diff")
  vim.bo[diff_buf].filetype = "diff"
  local tick_timer
  widget = gui.widget({
    id = "undo-history",
    title = "Undo history",
    icon = "history",
    on_show = function()
      local buf = api.nvim_get_current_buf()
      if wanted(buf) then
        if buf ~= state.buf then
          state.selected, state.ut_buf = nil, nil
        end
        state.buf = buf
      end
      M.refresh()
      -- Keep "2 min ago" true.
      tick_timer = tick_timer or vim.uv.new_timer()
      tick_timer:start(30000, 30000, vim.schedule_wrap(function()
        if widget.visible and state.ut then
          set_items()
        end
      end))
    end,
    on_hide = function()
      if tick_timer then
        tick_timer:stop()
      end
      stats_job = stats_job + 1
    end,
  })
  render()
  local group = api.nvim_create_augroup("gpui.undo_history", { clear = true })
  api.nvim_create_autocmd({ "BufEnter", "BufWinEnter" }, {
    group = group,
    callback = follow,
  })
  api.nvim_create_autocmd({ "TextChanged", "InsertLeave", "BufWritePost" }, {
    group = group,
    callback = function(args)
      if args.buf == state.buf then
        schedule_refresh()
      end
    end,
  })
  api.nvim_create_autocmd("BufReadPost", {
    group = group,
    callback = function(args)
      state.opened[args.buf] = os.time()
      if args.buf == state.buf then
        schedule_refresh()
      end
    end,
  })
  api.nvim_create_autocmd({ "BufWipeout", "BufDelete" }, {
    group = group,
    callback = function(args)
      state.stats[args.buf] = nil
      state.opened[args.buf] = nil
      if copy.src == args.buf then
        copy.src = nil
      end
      if args.buf == state.buf then
        state.buf = nil
        vim.schedule(M.refresh)
      end
    end,
  })
  for _, b in ipairs(api.nvim_list_bufs()) do
    if api.nvim_buf_is_loaded(b) then
      state.opened[b] = state.opened[b] or os.time()
    end
  end
  require("gpui.panel_command")("UndoHistory", {
    title = "Undo history",
    widget = widget,
    -- The states get the keyboard, not the diff's window.
    focus = function()
      widget:focus({ view = false })
    end,
    desc = "Undo history panel: focus it, or toggle, close",
  })
end

-- For tests.
M._state = state
M._text_at = text_at

return M
