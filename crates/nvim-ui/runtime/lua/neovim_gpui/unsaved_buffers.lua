-- The buffers `:qall` wouldn't abandon, by name: modified, and written to a
-- file (a `nofile`, `nowrite`, `prompt` or `terminal` buffer has nothing to
-- save). The app asks before a plain `:connect` leaves a Neovim it would
-- stop (#350). nil once Neovim is exiting, as after `:connect!`.
if vim.v.exiting ~= vim.NIL then return vim.NIL end
local names = {}
for _, buf in ipairs(vim.api.nvim_list_bufs()) do
  local bt = vim.bo[buf].buftype
  if vim.bo[buf].modified and (bt == "" or bt == "acwrite") then
    local name = vim.api.nvim_buf_get_name(buf)
    names[#names + 1] = name == "" and "[No Name]" or vim.fn.fnamemodify(name, ":~:.")
  end
end
return names
