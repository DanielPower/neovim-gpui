# Running commands

A panel that runs builds, tests or scripts should start them with
`gui.run`. It streams the output into a [log](logs.md) and to your
callbacks without ever holding Neovim up, and stopping a command stops
everything it started:

```lua
local log = gui.log_model()
local job

local function run_tests()
  log:clear()
  job = gui.run({ "cargo", "test", "--color=always" }, {
    cwd = root,
    log = log,
    on_line = function(line, stream)
      if line:match("^test result: FAILED") then failed = true end
    end,
    on_exit = function(res)
      w:render()  -- res.code, res.signal, res.stopped
    end,
    task = { title = "cargo test" },
  })
end

-- A Stop button:
gui.button({ icon = "circle-stop", tooltip = "Stop", on_click = function() job:stop() end })
```

## Options

| Option | |
| --- | --- |
| `cwd`, `env` | where it runs, and variables added to Neovim's (`clear_env = true` passes only `env`) |
| `log` | a [log model](logs.md): both streams go in as they arrive, colours and all. Its links resolve against `cwd` unless the model has its own |
| `on_output(text, stream)` | the output as it comes, in batches; `stream` is `"stdout"` or `"stderr"` |
| `on_line(line, stream)` | whole lines, each stream's apart, without colours or other escapes, as a terminal shows them (after a carriage return, only what follows it). A line over 1 MB is cut |
| `on_exit(res)` | once it has exited and its output has been handed over: `res.code`, `res.signal`, `res.stopped` (stopped by `job:stop()` or the user), `res.timed_out`, and `res.error` when it couldn't start (then `code` is -1). With `task`, it can say how the run went: see below |
| `task` | `true` or `{ title, text, source, notify }`: show it in the status bar's [progress item](status-bar.md#progress), from which the user can cancel it. It ends as "cancel" when stopped, else "success" when the code is 0 and "failed" otherwise (with a notification unless `notify = false`), unless `on_exit` says otherwise |
| `stdin` | a string to write to its input, or `true` to write with `job:write()` |
| `timeout` | ms after which it's stopped (`res.timed_out`) |
| `grace` | ms between SIGTERM and SIGKILL when stopping (3000 by default; `false` never sends SIGKILL) |

A command is a list of arguments, or a string, which runs with your
`'shell'`. Callbacks run in Neovim's main loop, so they can use the whole
API. If the program can't be started, `gui.run` still returns a job:
`job.error` says why, the log (if any) shows it, and `on_exit` is called
with `res.error`.

### When the exit code doesn't say how it went

Some programs exit 0 when they failed (a wrong answer, a test runner without
`--strict`) and say so only in their output. Read the output, and return
the result from `on_exit`: `"success"`, `"failed"` or `"cancel"`, or
`{ status = "failed", text = "wrong answer" }`. The progress item ends with
that instead of the exit code's verdict:

```lua
on_exit = function(res)
  if not res.stopped and wrong then
    return { status = "failed", text = "wrong answer" }
  end
end,
```

## The job

| | |
| --- | --- |
| `job:stop()` | stop it and everything it started; returns false if it had already finished or been stopped |
| `job:is_running()` | true until `on_exit` has run (a job that is stopping is still running) |
| `job:write(text)` | write to its input (`stdin = true`); `job:write(nil)` closes it |
| `job:wait(ms)` | wait for it, for tests and scripts; returns `res`, or nil after `ms` |
| `job.pid`, `job.task` | its process id, and its progress handle (`job.task:update(text, percent)`) |

## What it does for you

**Output never holds Neovim up.** Output is read in the background and
handed to your callbacks in pieces of at most 16 KB, cut after a newline
where there is one (a pipe can still split a line, or a character, between
two calls). Each turn of Neovim's event loop stops handing them over
after 8 ms or 256 KB, so typing and a click (the user pressing Stop) are
handled between two batches however much output is waiting and however
slow your callbacks are. When more than 1 MB is waiting the program is
made to wait for us, as a terminal would, rather than filling
Neovim's memory. Every line still reaches `on_line`, about a microsecond
each plus what your function does: a program that prints ten million lines
costs that many calls, spread over turns so Neovim stays usable and Stop
still works. Keep `on_line` cheap (a `find` or `match` before any real
work), or stop the command when you've seen what you need. What the log sends to
the window is bounded by its [byte budget](logs.md#how-much-is-sent).

**Streams stay apart.** In the log, when one stream takes over while the
other is in the middle of a line, it starts a line of its own, so an
error on stderr never ends up after half a line of stdout.

**Stopping stops the whole tree.** `job:stop()` sends SIGTERM to the
command, every process it started (found by parent, whatever process group
or session they moved to), and its process group. They're frozen while
they're found, so none can start another in between. Whatever is left
after `grace` gets SIGKILL. Output that arrives after the stop is dropped
unread, and `on_exit` comes once the command has exited.

**Quitting stops everything.** When Neovim quits, every job that is still
running is stopped, and whatever ignores SIGTERM for a second gets SIGKILL
before Neovim exits. Nothing you start with `gui.run` outlives the editor.

Some processes aren't descendants of the command, so stopping can't reach
them: a container belongs to the Docker daemon, not to `docker run` (run
it with `--rm --init`, so that stopping the client stops the container),
and a daemon that hands its work to a server process (a build server)
keeps it. On Windows a stop ends the processes at once: there's no
SIGTERM to catch.

## `vim.system` is fine for short commands

For a command whose output you take as a whole at the end (`git status`,
`git rev-parse`), `vim.system(cmd, { text = true }, on_exit)` is simpler and
fine. Reach for `gui.run` when a command runs for long, streams output,
can be stopped, or starts other programs. If you use `vim.system` with
`stdout = function(err, data)` callbacks, don't schedule one callback per
chunk: queue the chunks and schedule one handler, and ignore data once
you've stopped the command.

## Other helpers

`gui.strip_ansi(text)` takes out terminal escapes: colours, cursor moves,
window titles.

`gui.confirm_stop_terminal(buf, on_stop)` is for closing a terminal
buffer. When only the shell's prompt runs in it, it calls `on_stop()` at
once. Otherwise it asks "Stop {program}?" (with `confirm()`, scheduled)
and calls `on_stop()` on Stop. Closing a busy terminal's editor tab asks
the same way.
