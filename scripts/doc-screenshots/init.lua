-- Config for scripts/doc-screenshots/run.sh: a colorscheme, then the shot's
-- Lua from shots/<name>.lua with `gui` in scope.
local here = vim.fs.dirname(debug.getinfo(1, "S").source:sub(2))
local deps = os.getenv("DOC_DEPS")
if deps then
  vim.opt.rtp:prepend(deps .. "/tokyonight.nvim")
end
vim.o.termguicolors = true
vim.o.number = true
vim.o.signcolumn = "yes"
vim.o.laststatus = 0
vim.o.swapfile = false
vim.o.shortmess = vim.o.shortmess .. "I"
local scheme = os.getenv("DOC_SCHEME") or "tokyonight"
if scheme ~= "default" then
  pcall(vim.cmd.colorscheme, scheme)
end

local shot = os.getenv("DOC_SHOT")
if not vim.g.neovim_gpui_running or not shot then
  return
end
_G.gui = require("neovim_gpui")
-- The layout every shot starts from: the README's suggested bars. A shot
-- adds its docks (and can replace a bar) with shot_layout{...}.
local layout = {
  status = { left = { "mode" }, right = { "progress", "showcmd", "search", "ruler" } },
  titlebar = { left = { "project", "tabpages" }, center = { "title" }, right = { "docks" } },
}
function _G.shot_layout(extra)
  layout = vim.tbl_extend("force", layout, extra)
end
dofile(here .. "/shots/" .. shot .. ".lua")
gui.layout(layout)
-- Show what the shot made.
vim.api.nvim_create_autocmd("VimEnter", {
  callback = function()
    vim.defer_fn(function()
      for _, id in ipairs(gui.widget_ids()) do
        local w = gui.get_widget(id)
        if w and id:match("^example") then
          w:show()
        end
      end
      if _G.after_show then
        _G.after_show()
      end
    end, 300)
  end,
})
