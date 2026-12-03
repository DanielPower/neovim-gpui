vim.api.nvim_create_autocmd("UILeave", {
  callback = function()
    vim.schedule(function()
      if #vim.api.nvim_list_uis() == 0 then vim.cmd("qall!") end
    end)
  end,
})
