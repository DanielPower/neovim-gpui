-- shot: crop=right docks=right file=docs/plugins.md
-- plugins/README.md: the Markdown preview.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.markdown_preview").setup()
shot_layout({ right = { "markdown-preview" } })
