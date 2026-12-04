-- What `:qall` wouldn't abandon, by name: buffers modified and written to a
-- file (a `nofile`, `nowrite`, `prompt` or `terminal` buffer has nothing to
-- save), and terminals whose job still runs (E947), as "terminal (bash)".
-- The app asks before a plain `:connect` leaves a Neovim it would stop
-- (#350, #356). nil once Neovim is exiting, as after `:connect!`.
if vim.v.exiting ~= vim.NIL then return vim.NIL end
local names = {}
for _, buf in ipairs(vim.api.nvim_list_bufs()) do
  local bt = vim.bo[buf].buftype
  local name = vim.api.nvim_buf_get_name(buf)
  if vim.bo[buf].modified and (bt == "" or bt == "acwrite") then
    names[#names + 1] = name == "" and "[No Name]" or vim.fn.fnamemodify(name, ":~:.")
  elseif bt == "terminal" then
    local chan = vim.bo[buf].channel
    if chan > 0 and vim.fn.jobwait({ chan }, 0)[1] == -1 then
      -- term://{cwd}//{pid}:{cmd}; a lone program by its name, not its path.
      local cmd = name:match("^term://.-//%d+:(.*)$") or name
      if not cmd:find("%s") then cmd = vim.fn.fnamemodify(cmd, ":t") end
      names[#names + 1] = ("terminal (%s)"):format(cmd)
    end
  end
end
return names
