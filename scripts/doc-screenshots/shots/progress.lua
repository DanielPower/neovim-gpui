-- shot: crop=right
local opts = { format = true, hints = false }
local w
w = gui.widget({
  id = "example.progress",
  title = "Settings",
  icon = "settings",
  render = function()
    return gui.col({ gap = 12, pad = 12,
      gui.progress({ value = 0.62, label = "Indexing workspace" }),
      gui.progress({ label = "Downloading rust-analyzer" }),
      gui.progress({ value = 1, hl = "gui.ok" }),
      gui.divider(),
      gui.col({ gap = 2,
        gui.checkbox({
          label = "Format on save", desc = "Run the formatter when a buffer is written",
          checked = opts.format, key = "f",
          on_change = function(v) opts.format = v; w:render() end,
        }),
        gui.checkbox({
          label = "Inlay hints", desc = "Show types and parameter names in the code",
          checked = opts.hints,
          on_change = function(v) opts.hints = v; w:render() end,
        }),
        gui.checkbox({ label = "Needs a language server", disabled = true }),
      }),
    })
  end,
})
shot_layout({ right = { "example.progress" } })
