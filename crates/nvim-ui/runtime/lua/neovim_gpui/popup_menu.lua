-- The PopUp menu's entries as Neovim's mouse menu lists them, for the GUI
-- (see POPUP_MENU_NOTIFICATION in crates/nvim-ui/src/lib.rs). It follows
-- Neovim's pum_show_popupmenu(): every separator, and each entry that's
-- enabled in `mode` (MenuPopup's pattern: "n", "v", "s", "o", "i", "c" or
-- "t"), by its name as the menu shows it.
local M = {}

-- The entries, or nil when they can't be told exactly: Neovim shows a
-- submenu when it's enabled for the mode, which menu_get() and menu_info()
-- don't say, so a PopUp menu with one gets no list (the GUI then shows
-- only the rows Neovim drew, rather than risk picking the wrong entry).
function M.entries(mode)
  local menu = vim.fn.menu_get("PopUp")[1]
  local entries = {}
  for _, e in ipairs(menu and menu.submenus or {}) do
    if e.submenus then
      return nil
    elseif e.name:match("^%-.*%-$") then
      entries[#entries + 1] = ""
    elseif e.mappings and e.mappings[mode] and e.mappings[mode].enabled == 1 then
      entries[#entries + 1] = e.name
    end
  end
  return entries
end

-- Send them to the GUI from a MenuPopup autocmd, which must run after every
-- other MenuPopup handler, as they may enable and disable entries. One
-- added since this autocmd runs after it, so then send none (Neovim adds
-- an autocmd at the end and doesn't run one added while the event runs),
-- and move this one to the end for the next menu.
function M.setup(chan, method, group)
  local id
  local function create()
    id = vim.api.nvim_create_autocmd("MenuPopup", {
      group = group,
      callback = function(args)
        local all = vim.api.nvim_get_autocmds({ event = "MenuPopup" })
        local last = all[#all] and all[#all].id == id
        local entries = last and M.entries(args.match) or {}
        -- Neovim draws 'pumborder' into the menu's grid (Neovim 0.12+).
        local ok, border = pcall(function()
          return vim.o.pumborder
        end)
        vim.rpcnotify(chan, method, entries, ok and border or "")
        if not last then
          create()
          return true
        end
      end,
    })
  end
  create()
end

return M
