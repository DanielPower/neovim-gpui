-- One message for the user, saying where it comes from: "<source>: <msg>"
-- through vim.notify, with { title = source } so nvim-notify and noice show
-- it as the notification's title. The app's own messages use the source
-- "neovim-gpui"; a plugin's use the user-facing name of its panel, as in
-- the panel's title ("Terminal", "Tests", "Undo history").
--
-- require("neovim_gpui").message("Terminal", "can't start bash", vim.log.levels.ERROR)

---@param source string
---@param msg any
---@param level? integer vim.log.levels, INFO by default
return function(source, msg, level)
  source = tostring(source)
  return vim.notify(source .. ": " .. tostring(msg), level or vim.log.levels.INFO, { title = source })
end
