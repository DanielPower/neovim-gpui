-- The bundled panels' user commands, so they all take the same verbs:
--
--   :Name          focus the panel (showing its dock)
--   :Name toggle   show the panel, or hide it when it's showing
--   :Name close    hide the panel
--   :Name {sub}    the panel's own subcommands
--
-- and complete their subcommands, toggle and close included.
--
--   require("gpui.panel_command")("Registers", {
--     title = "Registers",      -- names the panel in messages
--     widget = widget,          -- or a function returning it
--     focus = fn,               -- instead of widget:focus()
--     bare = fn(o),             -- called first when no argument is given
--     subs = { name = fn(o, rest) }, -- rest: the text after the name;
--                               -- toggle and close here replace the defaults
--     fallback = fn(o),         -- other arguments (free text), instead of
--                               -- an error; then toggle and close only
--                               -- count when they're the whole argument
--     complete = fn(lead, line), -- the arguments after the first
--     range = true, desc = "...",
--   })

local say = require("gpui.message")

local function filter(names, lead)
  return vim.tbl_filter(function(s)
    return s:find(lead, 1, true) == 1
  end, names)
end

return function(name, spec)
  local function widget()
    if type(spec.widget) == "function" then
      return spec.widget()
    end
    return spec.widget
  end
  local focus = spec.focus or function()
    local w = widget()
    if w then
      w:focus()
    end
  end
  local subs = {
    toggle = function()
      local w = widget()
      if not w then
        return
      elseif w.visible then
        w:hide()
      else
        w:show()
      end
    end,
    close = function()
      local w = widget()
      if w then
        w:hide()
      end
    end,
  }
  for k, fn in pairs(spec.subs or {}) do
    subs[k] = fn
  end
  local names = vim.tbl_keys(subs)
  table.sort(names)
  local verbs = { toggle = not (spec.subs or {}).toggle, close = not (spec.subs or {}).close }

  vim.api.nvim_create_user_command(name, function(o)
    local sub = o.fargs[1]
    local rest = vim.trim((o.args or ""):gsub("^%s*%S+", "", 1))
    if not sub then
      if spec.bare then
        spec.bare(o)
      end
      return focus()
    end
    local fn = subs[sub]
    -- With free text, "close the file" is text, not :Name close.
    if fn and spec.fallback and verbs[sub] and rest ~= "" then
      fn = nil
    end
    if fn then
      return fn(o, rest)
    elseif spec.fallback then
      return spec.fallback(o)
    end
    say(
      spec.title or name,
      "unknown argument " .. sub .. " for :" .. name .. " (" .. table.concat(names, ", ") .. ")",
      vim.log.levels.ERROR
    )
  end, {
    nargs = "*",
    range = spec.range,
    desc = spec.desc,
    complete = function(lead, line)
      -- The first argument: a subcommand.
      if line:match("^%s*%S+%s+%S*$") then
        return filter(names, lead)
      end
      return spec.complete and spec.complete(lead, line) or {}
    end,
  })
end
