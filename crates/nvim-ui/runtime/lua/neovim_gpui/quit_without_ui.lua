-- Quit a server that exists only for the app (the one `:restart` starts)
-- once no UI is attached, in case the app goes away without saying so.
-- `:connect` detaches the app too, and the app comes back if nothing answers
-- at the address (#99, #333): so wait `after` ms, longer than the app waits
-- there, and quit only if no UI has come back and none has left since.
local after = ...
local leaves = 0
vim.api.nvim_create_autocmd("UILeave", {
  group = vim.api.nvim_create_augroup("neovim_gpui_quit_without_ui", { clear = true }),
  callback = function()
    leaves = leaves + 1
    local this = leaves
    vim.defer_fn(function()
      if leaves == this and #vim.api.nvim_list_uis() == 0 then vim.cmd("qall!") end
    end, after)
  end,
})
