-- What leaving would lose, by name: buffers `:qall` wouldn't abandon,
-- modified and written to a file (a `nofile`, `nowrite`, `prompt` or
-- `terminal` buffer has nothing to save), and terminals running a program,
-- as "python3 in a terminal" (#356). Which terminals count is the rule
-- closing a terminal's tab asks by (process.terminal_busy): an idle shell
-- or an exited job doesn't. The app asks before a plain `:connect` leaves a
-- Neovim it would stop (#350). nil once Neovim is exiting, as after
-- `:connect!`.
if vim.v.exiting ~= vim.NIL then return vim.NIL end
-- Installed with the config hook, as it always is in a Neovim the app owns.
local ok, process = pcall(require, "neovim_gpui.process")
local names = {}
for _, buf in ipairs(vim.api.nvim_list_bufs()) do
  local bt = vim.bo[buf].buftype
  if vim.bo[buf].modified and (bt == "" or bt == "acwrite") then
    local name = vim.api.nvim_buf_get_name(buf)
    names[#names + 1] = name == "" and "[No Name]" or vim.fn.fnamemodify(name, ":~:.")
  elseif bt == "terminal" and ok then
    local running = process.terminal_busy(buf)
    if running then names[#names + 1] = running .. " in a terminal" end
  end
end
return names
