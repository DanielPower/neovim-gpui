# Logs

<img src="../images/log.png" alt="Cargo output in a log, with its colours and a source link" width="760">

<details>
<summary>The Lua for this screenshot</summary>

```lua
local log = gui.log_model()
log:set(table.concat({
  "\27[1m\27[32m   Compiling\27[0m app v0.1.0",
  "\27[1m\27[33mwarning\27[0m: unused variable: `count`",
  "  \27[1m\27[34m-->\27[0m crates/app/src/editor.rs:120:9",
  "\27[1m\27[32m    Finished\27[0m `test` profile in 4.21s",
  "\27[1m\27[32m     Running\27[0m unittests src/lib.rs",
  "test scroll::tests::lines_up ... \27[32mok\27[0m",
  "test wrap::tests::long_lines ... \27[31mFAILED\27[0m",
  "",
}, "\n"))

gui.widget({
  id = "example.log",
  title = "Output",
  icon = "scroll-text",
  render = function()
    return gui.col({ grow = true, gui.log({ model = log }) })
  end,
})
```

</details>

`gui.log{ model = log }` shows a process's output: in the editor's font, on
the sunken surface, with its ANSI colours, drawing only the lines in view
and staying at the end as lines come in, unless the user scrolls up. A
carriage return starts its line again, so progress bars update in place.
Only the last `max_lines` lines are kept (10,000 by default; 0 keeps them
all). To fill it from a command, give the model to
[`gui.run`](processes.md), which streams the output in without holding
Neovim up and can stop the command and everything it started:

```lua
local log = gui.log_model({ max_lines = 2000 })
w:set(gui.col{ grow = true, gui.log{ model = log, empty = "Nothing run yet" } })

log:clear()
local job = gui.run({ "cargo", "test", "--color=always" }, { log = log, cwd = root })
-- job:stop() stops it
```

`log:append(text)` adds output (it needn't end in a newline: the next
append continues the line), `log:clear()` drops it and `log:set(text)` does
both. The colours are the colorscheme's terminal colours
(`g:terminal_color_0` to `15`), or the design's status colours where it
doesn't set them, kept readable on the log's background. Props: `model`,
`follow` (default `true`), `grow` (default `true`; otherwise it's as tall as
its lines, up to twelve) and `empty`. The log only shows the output: to act
on it (to update a badge when a test fails), read it where it comes in:
`gui.run`'s `on_line(line, stream)` gives you whole lines without their
colours.

### How much is sent

A log sends what you append to the window, and a command can print far
more than anyone can read (a loop that prints, a test that dumps a
buffer). So each log has a byte budget, `max_bytes` (1 MB by default; 0
for none): a burst of output, until a second passes without any, sends at
most that much. Past it the log holds the output back, keeping only its
last 64 KB, and shows "… 48.2 MB not shown …" followed by those 64 KB
once a second and as soon as the output pauses. `log:flush()` shows what's
held back now (`gui.run` does when the command ends). That bounds what
crosses to the window whatever a plugin appends: `max_bytes`, then 64 KB
each time it shows what it held, however much more comes. The next burst
gets the whole budget again.

```lua
local log = gui.log_model({ max_bytes = 4 * 1024 * 1024 })
```

**Links.** Source locations in the output are links: `src/main.rs:42:17`,
`--> day07/src/lib.rs:12:5`, `/abs/path.js:10`, and Python's
`File "x.py", line 3`. They underline under the pointer, and a click opens
the file at that line in the editor. Relative paths resolve against the
model's `cwd` (Neovim's by default), so a plugin that runs commands
elsewhere says where:

```lua
local log = gui.log_model({ cwd = root })   -- or later: log.cwd = root
```

To do something else with a link (a remote path, a path inside a
container), give `on_link(args)`: it replaces opening the file, and gets
`path` (as written), `abs` (resolved against `cwd`, if that file exists),
`line` and `col`. `gui.open_location(path, line, col)` opens a file the way
links do, in the window last used for editing, and gives the editor the
keyboard; `gui.open_location(path, line, col, { focus = false })` leaves
the keyboard where it is (for an open from a click in a panel). To send the locations to the quickfix list instead, keep the text
and use `vim.fn.setqflist({}, " ", { lines = lines, efm = ... })`.

**Selecting.** Dragging selects text (a double-click takes a line, and
Shift+click extends), and `y`, Ctrl+C or Cmd+C copies it while the dock has
focus; Escape lets go of it.

