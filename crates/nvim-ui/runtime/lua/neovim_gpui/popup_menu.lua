-- The PopUp menu's entries as Neovim's mouse menu lists them, for the GUI
-- (see POPUP_MENU_NOTIFICATION in crates/nvim-ui/src/lib.rs). It follows
-- Neovim's pum_show_popupmenu(): every separator, and each entry that's
-- enabled in `mode` (MenuPopup's pattern: "n", "v", "s", "o", "i", "c" or
-- "t"), by its name as the menu shows it.
local M = {}

function M.entries(mode)
  local menu = vim.fn.menu_get("PopUp")[1]
  local entries = {}
  for _, e in ipairs(menu and menu.submenus or {}) do
    if e.name:match("^%-.*%-$") then
      entries[#entries + 1] = ""
    elseif e.submenus or (e.mappings and e.mappings[mode] and e.mappings[mode].enabled == 1) then
      entries[#entries + 1] = e.name
    end
  end
  return entries
end

return M
