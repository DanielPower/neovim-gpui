-- The Lua API through neovim_gpui.testing: what plugin authors rely on.
--   nvim --headless --clean -l crates/nvim-ui/tests/lua/api_spec.lua

local here = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h")
vim.opt.rtp:prepend(here .. "/../../runtime")

local t = require("neovim_gpui.testing").start()
local gui = require("neovim_gpui")

local failures = 0
local function test(name, fn)
  local ok, err = xpcall(fn, debug.traceback)
  if not ok then
    failures = failures + 1
    io.stderr:write("FAIL " .. name .. "\n" .. tostring(err) .. "\n")
  end
end

local function eq(a, b, what)
  if not vim.deep_equal(a, b) then
    error((what or "") .. "\nexpected " .. vim.inspect(b) .. "\ngot " .. vim.inspect(a), 2)
  end
end

test("a whole tree given again keeps what the user opened, in Lua too", function()
  local seen = {}
  local tree = gui.tree_model({
    on_expand = function(a)
      seen[#seen + 1] = ("%s %s %s %s"):format(a.key, tostring(a.expanded), a.via, a.item and a.item.text)
    end,
  })
  local function give(badge)
    tree:set({
      {
        key = "2025",
        text = "2025",
        expanded = true,
        children = {
          { key = "2025/1", text = "Day 1", children = { { key = "2025/1/a", badge = badge } } },
          { key = "2025/2", text = "Day 2", children = {} },
        },
      },
      { key = 2024, text = "2024", has_children = true },
    })
  end
  gui.widget({ id = "spec.tree", render = function()
    return gui.tree({ model = tree })
  end })
  give({ gui.dot("gui.ok") })
  eq(t:outline(tree), { "2025", "  2025/1", "  2025/2", "2024" })
  t:expand(tree, "2025/1")
  give({ gui.dot("gui.error") })
  eq(t:outline(tree), { "2025", "  2025/1", "    2025/1/a", "  2025/2", "2024" })
  t:expand(tree, "2025", false)
  give({ gui.dot("gui.error") })
  eq(t:outline(tree), { "2025", "2024" })
  assert(not tree:is_expanded("2025") and tree:is_expanded("2025/1"))
  eq(seen, { "2025/1 true user Day 1", "2025 false user 2025" })
  -- get(), parent(), and a number key as a string.
  eq(tree:get("2025/1/a").badge, { { dot = true, hl = "gui.error" } })
  eq(tree:parent("2025/1/a"), "2025/1")
  eq(tree:get(2024).text, "2024")
  eq(tree:parent("2025"), nil)
  -- An unloaded node with no load function gets no children.
  t:expand(tree, 2024)
  eq(t:outline(tree), { "2025", "2024" })
end)

test("reveal works out the path, or takes one for nodes not loaded yet", function()
  local tree = gui.tree_model({
    load = function(key, done)
      done({ { key = key .. "/x", has_children = true }, { key = key .. "/y" } })
    end,
  })
  gui.widget({ id = "spec.reveal", render = function()
    return gui.tree({ model = tree })
  end })
  tree:set({ { key = "r", has_children = true } })
  local function last_reveal()
    local found
    for _, op in ipairs(t:ops("model")) do
      for _, c in ipairs(op.changes or {}) do
        if c.k == "reveal" then
          found = c
        end
      end
    end
    return found
  end
  tree:reveal("r/x/y", { path = { "r", "r/x" } })
  eq(last_reveal(), { k = "reveal", key = "r/x/y", path = { "r", "r/x" } })
  -- The harness plays it out as the window would: r and r/x load and open.
  eq(t:outline(tree), { "r", "  r/x", "    r/x/x", "    r/x/y", "  r/y" })
  eq(t:selected(tree), "r/x/y")
  -- Once Lua has them, the path is known.
  tree:reveal("r/x/y")
  eq(last_reveal().path, { "r", "r/x" })
end)

test("handlers get the item, and menus can be made per item", function()
  local list = gui.list_model()
  local got = {}
  list:set({ { key = 1, text = "one", kind = "year" }, { key = "d1", text = "Day 1", kind = "day" } })
  gui.widget({ id = "spec.list", render = function()
    return gui.list({
      model = list,
      on_open = function(a)
        got[#got + 1] = "open " .. a.key .. " " .. a.item.text .. " " .. a.via
      end,
      on_select = function(a)
        got[#got + 1] = "select " .. a.item.text
      end,
      menu = function(a)
        if a.item.kind ~= "day" then
          return {}
        end
        return { { label = "Test", on_click = function(x)
          got[#got + 1] = "test " .. x.item.text
        end }, { label = "Run", disabled = true } }
      end,
    })
  end })
  t:open(list, "d1")
  eq(#t:menu(list, 1), 0)
  local menu = t:menu(list, "d1")
  eq({ menu[1].label, menu[2].label, menu[2].disabled }, { "Test", "Run", true })
  t:menu_click(list, "d1", "Test")
  eq(got, { "select Day 1", "open d1 Day 1 key", "test Day 1" })
end)

test("buttons and selects: pressed, keys, values as given", function()
  local mode, runs = 2, 0
  local w
  w = gui.widget({ id = "spec.buttons", render = function()
    return gui.row({
      wrap = true,
      gui.button({ icon = "play", tooltip = "Run", key = "r", on_click = function()
        runs = runs + 1
      end }),
      gui.button({ label = "Test on save", pressed = mode == 2 }),
      gui.select({
        key = "m",
        value = mode,
        items = { { value = 1, label = "Host" }, { value = 2, label = "Container", icon = "container" } },
        on_change = function(v)
          mode = v
          w:render()
        end,
      }),
    })
  end })
  assert(t:key("spec.buttons", "r"))
  eq(runs, 1)
  t:click("spec.buttons", { tooltip = "Run" })
  eq(runs, 2)
  local sel = t:find("spec.buttons", { t = "select" })
  -- Numbers stay numbers in the tree (the window reads them as text).
  eq(sel.value, 2)
  eq(sel.items[2].value, 2)
  assert(t:find("spec.buttons", { label = "Test on save" }).pressed)
  assert(t:key("spec.buttons", "m"))
  eq(mode, 1) -- a number again, and the key wrapped around
  t:choose("spec.buttons", nil, 2)
  eq(mode, 2)
  assert(not t:key("spec.buttons", "z"))
  eq(t:find("spec.buttons", { t = "row" }).wrap, true)
end)

test("logs coalesce appends and send their limit", function()
  local log = gui.log_model({ max_lines = 50 })
  log:append("a\n")
  log:append("\27[31mb")
  log:append("")
  local ops = t:ops("model")
  local mine = vim.tbl_filter(function(op)
    return op.id == log.id
  end, ops)
  eq(mine[#mine].changes, { { k = "log_max", max = 50 }, { k = "log", text = "a\n\27[31mb" } })
  log:set("x\n")
  ops = t:ops("model")
  eq(ops[#ops].changes, { { k = "log_clear" }, { k = "log", text = "x\n" } })
end)

test("badge chunks: icons and dots", function()
  local w = gui.widget({ id = "spec.badge" })
  w:set(gui.badge({ text = { { "2", "gui.muted" }, gui.icon("star", "gui.warn"), gui.dot("gui.ok") } }))
  eq(t:tree("spec.badge").text, {
    { "2", "gui.muted" },
    { icon = "star", hl = "gui.warn" },
    { dot = true, hl = "gui.ok" },
  })
end)

test("reveals wait for a slow load, and call on_expand with via reveal", function()
  local pending, seen = {}, {}
  local tree = gui.tree_model({
    load = function(key, done)
      pending[#pending + 1] = function()
        done({ { key = key .. "/1" } })
      end
    end,
    on_expand = function(a)
      seen[#seen + 1] = a.key .. " " .. a.via
    end,
  })
  gui.widget({ id = "spec.slow", render = function()
    return gui.tree({ model = tree })
  end })
  tree:set({ { key = "a", has_children = true } })
  tree:reveal("a/1", { path = { "a" } })
  eq(t:selected(tree), nil)
  pending[1]()
  eq(t:selected(tree), "a/1")
  eq(seen, { "a reveal" })
  -- A user selection is kept too, until the item goes.
  t:select(tree, "a")
  eq(t:selected(tree), "a")
  tree:set({ { key = "b" } })
  eq(t:selected(tree), nil)
end)

test("row actions: per item, with keys, and busy rows", function()
  local tree = gui.tree_model()
  local got = {}
  tree:set({
    { key = "2025", children = { { key = "d3", text = "Day 3", busy = true, actions = { "test" } } } },
  })
  gui.widget({ id = "spec.actions", render = function()
    return gui.tree({
      model = tree,
      row_actions = {
        { id = "test", icon = "flask-conical", label = "Test", key = "t", on_click = function(a)
          got[#got + 1] = "test " .. a.key .. " " .. a.item.text
        end },
        { id = "run", icon = "play", label = "Run", on_click = function() end },
      },
    })
  end })
  local el = t:find("spec.actions", { t = "tree" })
  eq(el.row_actions[1].id, "test")
  eq(el.row_actions[1].label, { { "Test" } })
  eq(#t:actions(tree, "2025"), 2)
  eq(vim.tbl_map(function(a)
    return a.label
  end, t:actions(tree, "d3")), { "Test" })
  t:action(tree, "d3", "test")
  t:action(tree, "d3", "Test")
  eq(got, { "test d3 Day 3", "test d3 Day 3" })
  assert(not pcall(t.action, t, tree, "d3", "run"))
  local sent = t:ops("model")
  local items = sent[#sent].changes[1].items
  eq(items[1].children[1].busy, true)
  eq(items[1].children[1].actions, { "test" })
end)

test("badge chunk tooltips and button via", function()
  local w = gui.widget({ id = "spec.tips" })
  local via = {}
  w:set(gui.row({
    gui.badge({ text = { gui.dot("gui.error", { tooltip = "Part 2: wrong" }), { icon = "star", tooltip = "Gold" } } }),
    gui.button({ label = "Go", key = "g", on_click = function(a)
      via[#via + 1] = a.via
    end }),
  }))
  eq(t:find("spec.tips", { t = "badge" }).text, {
    { dot = true, hl = "gui.error", tooltip = "Part 2: wrong" },
    { icon = "star", tooltip = "Gold" },
  })
  t:click("spec.tips", "Go")
  t:key("spec.tips", "g")
  eq(via, { "mouse", "key" })
end)

test("notifications with buttons", function()
  local got = {}
  local n = gui.notify("Part 1 passed", vim.log.levels.INFO, {
    actions = { { label = "Scaffold part 2", icon = "plus", on_click = function(a)
      got[#got + 1] = a.id
    end } },
  })
  local shown = t:notices()
  eq(#shown, 1)
  eq({ shown[1].text, shown[1].level, shown[1].actions[1].label }, { "Part 1 passed", 2, "Scaffold part 2" })
  -- Replacing keeps its place and id.
  gui.notify("Part 1 passed again", nil, { replace = n, actions = { { label = "Scaffold part 2", on_click = function(a)
    got[#got + 1] = "again " .. a.id
  end } } })
  eq(#t:notices(), 1)
  t:notice_click("Scaffold part 2")
  eq(got, { "again " .. n.id })
  eq(#t:notices(), 0)
  assert(not n:is_open())
  local m = gui.notify("plain")
  eq(t:notices()[1].text, "plain")
  m:close()
  eq(#t:notices(), 0)
  eq(t:ops("unnotify")[1].id, m.id)
end)

test("log links resolve against cwd, and the text reads back plain", function()
  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir .. "/src", "p")
  -- Neovim names buffers by the real path (macOS's temp folder is a link).
  dir = vim.uv.fs_realpath(dir)
  vim.fn.writefile({ "one", "two", "three" }, dir .. "/src/main.rs")
  local got
  local log = gui.log_model({ cwd = dir })
  gui.widget({ id = "spec.log", render = function()
    return gui.log({ model = log })
  end })
  log:append("\27[1;31merror\27[0m: bad\n  --> src/main.rs:2:3\nBuilding [=  ]\rBuilding [==]\n")
  eq(t:log(log), { "error: bad", "  --> src/main.rs:2:3", "Building [==]" })
  t:link(log, "src/main.rs", 2, 3)
  eq(vim.api.nvim_buf_get_name(0), vim.fs.normalize(dir .. "/src/main.rs"))
  eq(vim.api.nvim_win_get_cursor(0), { 2, 2 })
  eq(t:ops("focus_editor")[1] ~= nil, true)
  log.on_link = function(a)
    got = a
  end
  t:link(log, "src/main.rs", 3)
  eq({ got.abs, got.line, got.col }, { vim.fs.normalize(dir .. "/src/main.rs"), 3, nil })
  t:link(log, "nope.rs", 1)
  eq(got.abs, nil)
end)

test("rows and text: mono, matches, strikes, wrapping", function()
  local list = gui.list_model()
  gui.widget({ id = "spec.rows", render = function()
    return gui.col({
      gui.input({ key = "keys", mono = true, placeholder = "Type a key" }),
      gui.input({ key = "macro", clear_on_submit = false }),
      gui.text({ { "fn " }, { "main", "gui.match", mono = true }, { "old", "gui.removed", strike = true } }),
      gui.list({ model = list }),
    })
  end })
  t:show("spec.rows")
  list:set({
    { key = "k", text = "<leader>ff", desc = "Find files", mono = true },
    { key = "d", text = "a long diagnostic message", wrap = true },
    { key = "p", text = "plain" },
  })
  eq(t:find("spec.rows", { t = "input", key = "keys" }).mono, true)
  eq(t:find("spec.rows", { t = "input", key = "macro" }).clear_on_submit, false)
  local text = t:find("spec.rows", { t = "text" }).text
  eq(text, {
    { "fn " },
    { "main", "gui.match", { mono = true } },
    { "old", "gui.removed", { strike = true } },
  })
  eq(t:find("spec.rows", { t = "text", text = "fn mainold" }) ~= nil, true, "plain text reads through styles")
  -- What goes to the window: flags on the item, and nothing for plain ones.
  local sent = {}
  for _, op in ipairs(t:ops("model")) do
    for _, c in ipairs(op.changes or {}) do
      for _, item in ipairs(c.items or {}) do
        sent[item.key] = item
      end
    end
  end
  eq({ sent.k.mono, sent.k.wrap }, { true, nil })
  eq({ sent.d.mono, sent.d.wrap }, { nil, true })
  eq({ sent.p.mono, sent.p.wrap }, { nil, nil })
  eq(sent.k.desc, { { "Find files", "gui.muted" } }, "desc stays as given")
  -- A styled chunk without a group still sends a group slot.
  local chunks = gui._spans({ { "x", strike = true } })
  eq(chunks[1][1], "x")
  eq(chunks[1][2], vim.NIL)
  eq(chunks[1][3], { strike = true })
end)

test("set_current marks an item apart from the selection", function()
  local selected, expanded = {}, {}
  local tree = gui.tree_model({
    on_expand = function(a)
      expanded[#expanded + 1] = a.key .. " " .. a.via
    end,
  })
  gui.widget({ id = "spec.current", render = function()
    return gui.tree({ model = tree, on_select = function(a)
      selected[#selected + 1] = a.key
    end })
  end })
  t:show("spec.current")
  tree:set({
    { key = "mod", text = "mod", children = {
      { key = "mod/S", text = "S", children = { { key = "mod/S/new", text = "new" } } },
    } },
    { key = "main", text = "main" },
  })
  t:select(tree, "main")
  selected = {}
  tree:set_current("mod/S/new")
  eq(t:current(tree), "mod/S/new")
  eq(tree:current(), "mod/S/new")
  eq(t:selected(tree), "main", "the selection stays")
  eq(selected, {}, "on_select isn't called")
  eq(t:outline(tree), { "mod", "  mod/S", "    mod/S/new", "main" }, "parents open")
  eq(expanded, { "mod reveal", "mod/S reveal" })

  -- The same key again sends nothing (a parent the user closed stays
  -- closed), unless it asks to scroll.
  t:expand(tree, "mod", false)
  local before = #t:ops("model")
  tree:set_current("mod/S/new")
  eq(#t:ops("model"), before)
  eq(t:outline(tree), { "mod", "main" })
  tree:set_current("mod/S/new", { scroll = true })
  local last = t:ops("model")[#t:ops("model")]
  eq(last.changes[#last.changes], { k = "current", key = "mod/S/new", scroll = true })
  eq(t:outline(tree), { "mod", "  mod/S", "    mod/S/new", "main" })

  -- nil clears it; a number key is a string.
  tree:set_current(nil)
  eq(t:current(tree), nil)
  eq(tree:current(), nil)
  local list = gui.list_model()
  list:set({ { key = 1, text = "frame 1" }, { key = 2, text = "frame 2" } })
  list:set_current(2)
  eq(list:current(), "2")
  eq(t:selected(tree), "main")
end)

test("symbol_icon maps LSP kinds to bundled icons and gui tokens", function()
  eq({ gui.symbol_icon(5) }, { "box", "gui.warn" }, "SymbolKind 5 is Class")
  eq({ gui.symbol_icon(12) }, { "square-function", "gui.info" })
  eq({ gui.symbol_icon("Method") }, { "square-function", "gui.info" })
  eq({ gui.symbol_icon("enum_member") }, { "list-minus", "gui.ok" })
  eq({ gui.symbol_icon("typeparameter") }, { "type", "gui.warn" })
  eq({ gui.symbol_icon(15, { completion = true }) }, { "scissors", "gui.muted" }, "CompletionItemKind 15 is Snippet")
  eq({ gui.symbol_icon(99) }, { "circle", "gui.muted" })
  eq({ gui.symbol_icon(nil) }, { "circle", "gui.muted" })
  eq({ gui.symbol_icon("Nonsense") }, { "circle", "gui.muted" })
  -- Every kind, by number, as Neovim names them, uses a bundled icon and a
  -- gui token.
  local bundled = {}
  for name in io.lines(here .. "/../../../app/assets/icons/icons.rs") do
    local n = name:match('^%s+%("([%w-]+)"')
    if n then
      bundled[n] = true
    end
  end
  for i = 1, 26 do
    local icon, hl = gui.symbol_icon(i)
    assert(bundled[icon], "not bundled: " .. icon)
    assert(hl:match("^gui%."), hl)
    eq({ gui.symbol_icon(vim.lsp.protocol.SymbolKind[i]) }, { icon, hl }, "by name " .. i)
  end
  for i = 1, 25 do
    local icon = gui.symbol_icon(i, { completion = true })
    assert(icon ~= "circle" and bundled[icon], "completion kind " .. i)
    eq({ gui.symbol_icon(vim.lsp.protocol.CompletionItemKind[i]) }, { gui.symbol_icon(i, { completion = true }) })
  end
end)

test("tab views", function()
  local active, closed = "a", {}
  local w
  w = gui.widget({ id = "spec.tabs", render = function()
    return gui.tab_view({
      items = { { key = "a", label = "A" }, { key = 2, label = "B" } },
      active = active,
      on_select = function(a)
        active = a.key
        w:render()
      end,
      on_close = function(a)
        closed[#closed + 1] = a.key
      end,
      gui.text(active),
    })
  end })
  t:show("spec.tabs")
  t:tab("spec.tabs", 2)
  eq(active, "2")
  eq(t:find("spec.tabs", { t = "text" }).text, { { "2" } })
  t:close_tab("spec.tabs", "a")
  eq(closed, { "a" })
end)

test("splits take their panes by name or position, and keep an empty one", function()
  local files, log = gui.list_model(), gui.log_model()
  files:set({ { key = "a", text = "a" } })
  local by_name = gui.split({ id = "main", ratio = 0.3, min_width = 400, vertical = false,
    first = gui.list({ model = files, max_rows = 4 }), second = gui.log({ model = log }) })
  gui.widget({ id = "spec.split", render = function()
    return gui.col({ grow = true, by_name })
  end })
  t:show("spec.split")
  local s = t:find("spec.split", { t = "split" })
  eq({ s.id, s.ratio, s.min_width, s.vertical, s.first, s.second }, { "main", 0.3, 400, false, nil, nil })
  eq(#s.c, 2)
  eq({ s.c[1].t, s.c[1].max_rows, s.c[2].t }, { "list", 4, "log" })
  -- The models of both panes are found, in order.
  eq(#t:models("spec.split"), 2)

  local positional = gui.split({ id = "x", gui.text("left"), gui.text("right") })
  eq({ positional[1].t, positional[2].t, positional.t }, { "text", "text", "split" })
  local one = gui.split({ id = "y", second = gui.text("only the second") })
  eq({ one[1].t, one[2].t }, { "col", "text" })
  local none = gui.split({ id = "z", false, gui.text("b") })
  eq(none[1].t, "col")
end)

test("rows stretch, and fitted lists say how many rows", function()
  local m = gui.tree_model()
  m:set({})
  gui.widget({ id = "spec.fit", render = function()
    return gui.row({ align = "stretch",
      gui.tree({ model = m, max_rows = 6, empty = "Nothing yet" }),
      gui.col({ gui.text("beside") }) })
  end })
  t:show("spec.fit")
  eq(t:find("spec.fit", { t = "row" }).align, "stretch")
  local tree = t:find("spec.fit", { t = "tree" })
  eq({ tree.max_rows, tree.empty }, { 6, "Nothing yet" })
end)

test("status items can be busy", function()
  local item = gui.status_item({ id = "spec.build" })
  item:set({ icon = "hammer", text = "Building", busy = true })
  t:flush()
  eq({ t.status["spec.build"].busy, t.status["spec.build"].icon }, { true, "hammer" })
  item:set({ icon = "hammer", text = "Built" })
  t:flush()
  eq(t.status["spec.build"].busy, nil)
  -- Icons and dots in the text, as in a badge.
  item:set({ text = { gui.icon("circle-x", "gui.error"), { " 1 " }, gui.icon("triangle-alert", "gui.warn"), { " 4" }, gui.dot("gui.ok") } })
  t:flush()
  eq(t.status["spec.build"].text, {
    { icon = "circle-x", hl = "gui.error" }, { " 1 " },
    { icon = "triangle-alert", hl = "gui.warn" }, { " 4" }, { dot = true, hl = "gui.ok" },
  })
  item:remove()
end)

test("markdown scrolls to a line and finds images from a base folder", function()
  local doc = gui.text_model()
  doc:set("# A\n\n| x | y |\n|---|--:|\n| 1 | 2 |\n\n- [ ] task\n")
  local line = 3
  local w
  w = gui.widget({ id = "spec.md", render = function()
    return gui.markdown({ model = doc, scroll = true, scroll_to_line = line, base = "~/notes" })
  end })
  t:show("spec.md")
  local md = t:find("spec.md", { t = "markdown" })
  eq({ md.scroll, md.scroll_to_line, md.model }, { true, 3, doc.id })
  eq(md.base, vim.fn.fnamemodify(vim.fn.expand("~/notes"), ":p"))
  line = 7
  w:render()
  eq(t:find("spec.md", { t = "markdown" }).scroll_to_line, 7)
  -- Without a base, images are found from Neovim's current directory.
  gui.widget({ id = "spec.md2", render = function()
    return gui.markdown({ model = doc })
  end })
  t:show("spec.md2")
  eq(t:find("spec.md2", { t = "markdown" }).base, vim.fn.getcwd())
end)

test("typing into a field that re-renders the widget loses nothing", function()
  local typed, w = {}, nil
  local clicks = 0
  w = gui.widget({ id = "spec.typing", render = function()
    return gui.col({
      gui.input({ key = "filter", on_change = function(text)
        typed[#typed + 1] = text
        w:render()
      end, on_submit = function(text)
        typed[#typed + 1] = "submit " .. text
      end }),
      gui.button({ label = "Go", on_click = function()
        clicks = clicks + 1
      end }),
    })
  end })
  -- The window still has the first tree's ids while Lua renders again
  -- for every keystroke.
  local first = t:find("spec.typing", { t = "input" })
  local go = t:find("spec.typing", { t = "button" }).on_click["$fn"]
  for i, text in ipairs({ "h", "hi", "hig", "high" }) do
    gui._event(first.on_change["$fn"], text)
    eq(#typed, i)
  end
  gui._event(first.on_submit["$fn"], "high")
  eq(typed, { "h", "hi", "hig", "high", "submit high" })
  -- Until the window has the new trees, the old buttons work; once it
  -- has, the tree before its last is let go.
  gui._event(go, { via = "mouse" })
  eq(clicks, 1)
  t:flush()
  w:render()
  t:flush()
  gui._event(go, { via = "mouse" })
  eq(clicks, 1)
end)

test("a click that selects and re-renders still opens", function()
  local list = gui.list_model()
  list:set({ { key = "a" }, { key = "b" } })
  local got, w = {}, nil
  w = gui.widget({ id = "spec.race", render = function()
    return gui.list({ model = list,
      on_select = function(a)
        got[#got + 1] = "select " .. a.key
        w:render()
      end,
      on_open = function(a)
        got[#got + 1] = "open " .. a.key
      end })
  end })
  -- A click on a leaf: on_select and on_open, both with the ids of the
  -- tree the window drew, before it has the one on_select made.
  local el = t:find("spec.race", { t = "list" })
  gui._event(el.on_select["$fn"], { key = "b" })
  gui._event(el.on_open["$fn"], { key = "b", via = "click" })
  eq(got, { "select b", "open b" })
end)

test("a node filtered out and back keeps what the user did with it", function()
  local tree = gui.tree_model()
  local function give(filter)
    local all = {
      { key = "src", children = { { key = "src/a" } } },
      { key = "lib", expanded = true, children = { { key = "lib/b" } } },
      { key = "x" },
    }
    tree:set(vim.tbl_filter(function(i)
      return not filter or i.key == "x"
    end, all))
  end
  gui.widget({ id = "spec.filter", render = function()
    return gui.tree({ model = tree })
  end })
  give()
  t:expand(tree, "src")
  t:expand(tree, "lib", false)
  give(true)
  eq(t:outline(tree), { "x" })
  give()
  eq(t:outline(tree), { "src", "  src/a", "lib", "x" })
end)

test("on_open says how an item was opened", function()
  local list = gui.list_model()
  list:set({ { key = "a" } })
  local got = {}
  gui.widget({ id = "spec.via", render = function()
    return gui.list({ model = list, on_open = function(a)
      got[#got + 1] = ("%s %s %s"):format(a.key, a.via, tostring(a.mouse))
    end })
  end })
  local el = t:find("spec.via", { t = "list" })
  -- As the window sends them: a click on a leaf, then the double-click's
  -- second click, then Enter.
  for _, via in ipairs({ "click", "double_click", "key" }) do
    gui._event(el.on_open["$fn"], { key = "a", via = via })
  end
  t:open(list, "a", "mouse") -- the old name of a click
  eq(got, { "a click true", "a double_click true", "a key false", "a click true" })
end)

test("gui.buffer opens a window for its buffer without the GUI", function()
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "preview" })
  local said = {}
  local notify = vim.notify
  vim.notify = function(msg)
    said[#said + 1] = tostring(msg)
  end
  gui.widget({ id = "spec.buffer", render = function()
    return gui.buffer({ buf = buf })
  end })
  t:show("spec.buffer")
  vim.notify = notify
  eq(said, {})
  local wins = vim.fn.win_findbuf(buf)
  eq(#wins, 1)
  eq(vim.api.nvim_win_get_config(wins[1]).hide, true)
  t:show("spec.buffer", false)
  eq(#vim.fn.win_findbuf(buf), 0)
end)

test("markdown links: on_link, or a path opens at its heading", function()
  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir, "p")
  dir = vim.uv.fs_realpath(dir)
  vim.fn.writefile({ "# Top", "", "text", "", "## Second part", "more" }, dir .. "/b.md")
  local doc = gui.text_model()
  local got = {}
  local handled = false
  local w = gui.widget({ id = "spec.md", render = function()
    return gui.markdown({ model = doc, base = dir, on_link = handled and function(a)
      got[#got + 1] = a.url .. " " .. a.via
    end or nil })
  end })
  t:show("spec.md")
  eq(t:md_link("spec.md", "https://x.y"), "web")
  eq(t:md_link("spec.md", "#top"), "anchor")
  eq(t:md_link("spec.md", "b.md#second-part"), "path")
  eq(vim.api.nvim_buf_get_name(0), vim.fs.normalize(dir .. "/b.md"))
  eq(vim.api.nvim_win_get_cursor(0)[1], 5)
  local said
  local notify = vim.notify
  vim.notify = function(msg)
    said = msg
  end
  t:md_link("spec.md", "nope.md")
  vim.notify = notify
  assert(said and said:match("Can't find"), tostring(said))
  handled = true
  w:render()
  eq(t:md_link("spec.md", "#top"), "on_link")
  eq(got, { "#top click" })
end)

test("model:selected() follows the user's selection and reveals", function()
  local m = gui.list_model()
  m:set({ { key = "a", text = "a" }, { key = 2, text = "two" } })
  local moved
  gui.widget({
    id = "spec.selected",
    keys = { J = function() moved = m:selected() end },
    render = function()
      return gui.list({ model = m })
    end,
  })
  t:show("spec.selected")
  eq(m:selected(), nil)
  t:select(m, 2)
  eq(m:selected(), "2")
  assert(t:key("spec.selected", "J"))
  eq(moved, "2")
  m:reveal("a")
  t:flush()
  eq(m:selected(), "a")
  m:remove("a")
  eq(m:selected(), nil, "a removed item isn't selected")
end)

test("static Markdown and text tooltips", function()
  local text = "**one**"
  local w = gui.widget({ id = "spec.static", render = function()
    return gui.col({
      gui.markdown({ text = text }),
      gui.text("120 ms", "gui.muted", { tooltip = "DNS 3 ms, connect 20 ms" }),
    })
  end })
  t:show("spec.static")
  local el = t:find("spec.static", { t = "markdown" })
  assert(type(el.model) == "number" and el.text == nil, vim.inspect(el))
  eq(gui._model(el.model).text, "**one**")
  assert(t:find("spec.static", { t = "text", tooltip = "DNS 3 ms, connect 20 ms" }))
  local sent = #t:ops("model")
  w:render()
  t:flush()
  eq(#t:ops("model"), sent, "the same text again sends nothing")
  text = "**two**"
  w:render()
  t:flush()
  eq(t:find("spec.static", { t = "markdown" }).model, el.model, "the same model")
  eq(gui._model(el.model).text, "**two**")
  w:remove()
  eq(gui._model(el.model), nil, "dropped with the widget")
end)

test("a highlight group changed after it was sent is sent again", function()
  vim.api.nvim_set_hl(0, "SpecSwatch", { fg = "#112233" })
  local m = gui.list_model()
  gui.widget({ id = "spec.hl", render = function() return gui.list({ model = m }) end })
  m:set({ { key = "x", text = "x", icon = "circle", icon_hl = "SpecSwatch" } })
  t:flush()
  local function last()
    local g
    for _, op in ipairs(t:ops("theme")) do
      g = op.groups.SpecSwatch or g
    end
    return g
  end
  eq(last().fg, 0x112233)
  local themes = #t:ops("theme")
  m:set({ { key = "x", text = "y", icon = "circle", icon_hl = "SpecSwatch" } })
  t:flush()
  eq(#t:ops("theme"), themes, "unchanged: not sent again")
  vim.api.nvim_set_hl(0, "SpecSwatch", { fg = "#445566" })
  m:set({ { key = "x", text = "z", icon = "circle", icon_hl = "SpecSwatch" } })
  t:flush()
  eq(last().fg, 0x445566)
end)

test("a table sends its columns and each item's cells, and sorts through on_sort", function()
  local files = gui.list_model()
  local rows = { { key = "a", name = "a.rs", size = 40 }, { key = "b", name = "b.rs", size = 7 } }
  local sort = { key = "name", desc = false }
  local function fill()
    table.sort(rows, function(x, y)
      if sort.desc then
        return x[sort.key] > y[sort.key]
      end
      return x[sort.key] < y[sort.key]
    end)
    files:set(vim.tbl_map(function(r)
      return { key = r.key, cells = { name = r.name, size = { { tostring(r.size), "gui.muted" } } } }
    end, rows))
  end
  fill()
  local w
  w = gui.widget({ id = "spec.table", render = function()
    return gui.table({
      id = "files",
      model = files,
      columns = { { key = "name", label = "Name" }, { key = "size", label = "Size", width = 60, align = "end" } },
      sort = sort,
      on_sort = function(a)
        sort = { key = a.key, desc = a.desc }
        fill()
        w:render()
      end,
    })
  end })
  t:show("spec.table")
  local el = t:find("spec.table", { t = "list" })
  eq(#el.columns, 2)
  eq(el.columns[2].width, 60)
  eq(el.id, "files")
  eq(t:rows(files)[1].item.cells.name, "a.rs")
  local sent = t:ops("model")
  local last = sent[#sent].changes[#sent[#sent].changes]
  local item = (last.items or { last.item })[1]
  eq(item.cells.size, { { "40", "gui.muted" } }, "cells go as chunks")
  t:sort("spec.table", "name")
  eq(sort, { key = "name", desc = true }, "the sorted column again: descending")
  eq(t:rows(files)[1].key, "b")
  t:sort("spec.table", "size")
  eq(sort, { key = "size", desc = false })
  eq(t:rows(files)[1].key, "b")
end)

test("rows dragged in a list call on_move with the item", function()
  local m = gui.list_model()
  m:set({ { key = 1, text = "one" }, { key = 2, text = "two" }, { key = 3, text = "three" } })
  local got
  gui.widget({ id = "spec.move", render = function()
    return gui.list({ model = m, on_move = function(a)
      got = { a.key, a.index, a.target, a.item.text }
    end })
  end })
  t:show("spec.move")
  t:move(m, 1, 3)
  eq(got, { "1", 3, "3", "one" })
end)

test("progress bars and checkboxes", function()
  local on = false
  local w
  w = gui.widget({ id = "spec.check", render = function()
    return gui.col({
      gui.progress({ value = 0.4, label = "Indexing" }),
      gui.progress({}),
      gui.checkbox({ label = "Format on save", desc = "Run the formatter", checked = on, key = "f",
        on_change = function(v) on = v; w:render() end }),
    })
  end })
  t:show("spec.check")
  assert(t:find("spec.check", { t = "progress", value = 0.4, label = "Indexing" }))
  t:click("spec.check", { t = "checkbox" })
  eq(on, true)
  assert(t:key("spec.check", "f"))
  eq(on, false)
end)

test("widget keys with descriptions, and dock tab badges", function()
  local pressed
  local w = gui.widget({
    id = "spec.keys",
    badge = 3,
    keys = {
      J = { function() pressed = "J" end, desc = "Move down" },
      r = function() pressed = "r" end,
    },
  })
  local op
  for _, o in ipairs(t:ops("widget")) do
    if o.id == "spec.keys" then
      op = o
    end
  end
  eq(op.keys, { "J", "r" })
  eq(op.key_descs, { J = "Move down" })
  eq(op.badge, "3")
  assert(t:key("spec.keys", "J"))
  eq(pressed, "J")
  w:update({ badge = true, badge_hl = "gui.error" })
  op = t:ops("widget")[#t:ops("widget")]
  eq({ op.badge, op.badge_hl }, { true, "gui.error" })
  w:update({ badge = 0 })
  op = t:ops("widget")[#t:ops("widget")]
  eq(op.badge, nil)
  eq(op.badge_hl, "gui.error", "the colour stays")
end)

test("status items have a right-click menu", function()
  local done
  local item = gui.status_item({ id = "spec.pomodoro" })
  item:set({ text = "25:00", menu = {
    { label = "Reset", icon = "rotate-ccw", on_click = function() done = "reset" end },
    { label = "Skip break", disabled = true },
  } })
  eq(t:status_menu("spec.pomodoro"), {
    { label = "Reset", icon = "rotate-ccw", disabled = nil, key = nil },
    { label = "Skip break", disabled = true },
  })
  t:status_menu_click("spec.pomodoro", "Reset")
  eq(done, "reset")
end)

test("text fields take a history", function()
  gui.widget({ id = "spec.history", render = function()
    return gui.input({ key = "url", history = { "a", "b" } })
  end })
  t:show("spec.history")
  eq(t:find("spec.history", { t = "input" }).history, { "a", "b" })
end)

test("open_location on the file being edited keeps its unsaved changes (#298)", function()
  local path = vim.fn.tempname() .. ".txt"
  vim.fn.writefile({ "one", "two", "three" }, path)
  vim.cmd.edit(vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "ONE" })
  gui.open_location(path, 3, 2)
  eq(vim.api.nvim_get_current_buf(), buf)
  eq(vim.bo[buf].modified, true, "modified")
  eq(vim.api.nvim_buf_get_lines(buf, 0, 1, false), { "ONE" })
  eq(vim.api.nvim_win_get_cursor(0), { 3, 1 })
  -- From another file: back to the loaded buffer, with a jump to return by.
  local other = vim.fn.tempname() .. ".txt"
  vim.fn.writefile({ "x" }, other)
  gui.open_location(other, 1)
  gui.open_location(path, 2, 1)
  eq(vim.api.nvim_get_current_buf(), buf)
  eq(vim.api.nvim_win_get_cursor(0), { 2, 0 })
  eq(vim.bo[buf].modified, true, "still modified")
  vim.cmd("normal! \15")
  -- Resolved: on macOS the buffer is named /private/var/..., tempname() /var/....
  eq(vim.uv.fs_realpath(vim.api.nvim_buf_get_name(0)), vim.uv.fs_realpath(other), "Ctrl+O goes back")
  vim.cmd("silent! %bwipeout!")
  vim.fn.delete(path)
  vim.fn.delete(other)
end)

test("edit_file finds the file being edited through a symlink (#359)", function()
  -- Neovim names a buffer with its folders' links resolved, so a path
  -- through a link (or macOS's /var, behind /private/var) differs from it.
  local dir = vim.fn.tempname()
  vim.fn.mkdir(dir .. "/real", "p")
  assert(vim.uv.fs_symlink(dir .. "/real", dir .. "/link"))
  vim.fn.writefile({ "one" }, dir .. "/real/file.txt")
  for _, pair in ipairs({ { "link", "real" }, { "real", "link" } }) do
    vim.cmd.edit(vim.fn.fnameescape(dir .. "/" .. pair[1] .. "/file.txt"))
    local buf = vim.api.nvim_get_current_buf()
    vim.api.nvim_buf_set_lines(buf, 0, 1, false, { "ONE" })
    gui.edit_file(dir .. "/" .. pair[2] .. "/file.txt")
    eq(vim.api.nvim_get_current_buf(), buf, pair[2] .. " is the same buffer")
    eq(vim.api.nvim_buf_get_lines(buf, 0, 1, false), { "ONE" })
    eq(vim.bo[buf].modified, true, "modified")
    vim.cmd("silent! %bwipeout!")
  end
  -- A file that doesn't exist yet matches through its folder.
  vim.cmd.edit(vim.fn.fnameescape(dir .. "/real/new.txt"))
  local buf = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "new" })
  gui.edit_file(dir .. "/link/new.txt")
  eq(vim.api.nvim_get_current_buf(), buf, "new file")
  vim.cmd("silent! %bwipeout!")
  vim.fn.delete(dir, "rf")
end)

test("a panel's handler errors name the panel, the app's name neovim-gpui (#334)", function()
  local said = {}
  local notify = vim.notify
  vim.notify = function(msg, level, opts)
    said[#said + 1] = { msg = msg, level = level, title = opts and opts.title }
  end
  local function boom()
    error("boom")
  end
  local list, entries = gui.list_model(), gui.list_model()
  list:set({ { key = "a", text = "A" } })
  entries:set({ { key = "a", text = "A" } })
  local tree = gui.tree_model({ load = boom, on_expand = boom })
  tree:set({ { key = "n", has_children = true } })
  local ok, err = pcall(function()
    gui.widget({
      id = "spec.errors",
      title = "Problems",
      keys = { x = boom },
      on_show = boom,
      render = function()
        return gui.col({
          gui.button({ label = "Go", on_click = boom }),
          gui.list({ model = list, menu = boom }),
          gui.list({ model = entries, menu = function()
            return { { label = "Bad", on_click = boom } }
          end }),
          gui.tree({ model = tree }),
        })
      end,
    })
    t:show("spec.errors")
    t:click("spec.errors", "Go")
    t:key("spec.errors", "x")
    t:menu(list, "a")
    t:expand(tree, "n")
    local status = gui.status_item({ id = "spec.errors", content = { text = "s", on_click = boom } })
    t:status_click("spec.errors")
    status:remove()
  end)
  vim.notify = notify
  assert(ok, err)
  local got = {}
  for _, s in ipairs(said) do
    eq(s.level, vim.log.levels.ERROR)
    eq(s.msg:sub(1, #s.title + 2), s.title .. ": ")
    assert(s.msg:find("boom", 1, true), s.msg)
    got[#got + 1] = s.title
  end
  -- on_show, on_click, the key, the menu, the tree's load and on_expand;
  -- then the status item, which is the app's.
  eq(got, { "Problems", "Problems", "Problems", "Problems", "Problems", "Problems", "neovim-gpui" })
  -- A menu entry's handler, owned by the menu, names the panel too.
  said = {}
  vim.notify = function(msg, level, opts)
    said[#said + 1] = { msg = msg, title = opts and opts.title }
  end
  ok, err = pcall(t.menu_click, t, entries, "a", "Bad")
  vim.notify = notify
  assert(ok, err)
  eq(#said, 1)
  eq(said[1].title, "Problems")
  gui.widget({ id = "spec.errors" }):remove()
end)

if failures > 0 then
  os.exit(1)
end
print("ok")
