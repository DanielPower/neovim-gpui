-- shot: crop=right docks=right file=README.md
-- plugins/README.md: project search with a replacement.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.search").setup()
shot_layout({ right = { "search" } })
function _G.after_show()
  require("gpui.search").open({ query = "dock", replace = "panel", include = "docs/*.md" })
end
