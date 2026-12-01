-- shot: crop=right docks=right file=lua/gpui/branch_picker/init.lua click=1,1100,140 hover=300,400
-- plugins/README.md: the undo tree, with a branch, and a state selected.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.undo_history").setup()
shot_layout({ right = { "undo-history" } })
function _G.after_show()
  local function change(first, last, lines)
    vim.api.nvim_buf_set_lines(0, first, last, false, lines)
    vim.o.undolevels = vim.o.undolevels -- a new undo state for each change
  end
  change(0, 0, { "-- Shows the branch in the status bar." })
  change(5, 6, {})
  change(9, 10, { "local ahead_behind = true" })
  vim.cmd("silent write! " .. vim.fn.tempname())
  vim.cmd("undo")
  change(11, 11, { "-- TODO: remotes" })
end
