-- shot: crop=window rect=0,0,760,500 docks=left file=lua/gpui/file_tree/init.lua
-- plugins/README.md: the file tree beside the editor.
vim.opt.rtp:append(vim.fn.getcwd())
require("gpui.file_tree").setup()
shot_layout({ left = { "file-tree" } })
vim.o.wrap = false
vim.o.cursorline = true
