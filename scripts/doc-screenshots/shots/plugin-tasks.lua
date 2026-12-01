-- shot: crop=right docks=right file=Cargo.toml
-- plugins/README.md: the tasks panel with a run's output.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.tasks").setup({ tasks = { ["list plugins"] = "ls lua/gpui" } })
shot_layout({ right = { "tasks" } })
function _G.after_show()
  require("gpui.tasks").run("list plugins")
end
