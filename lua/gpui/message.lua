-- The bundled plugins' messages: require("gpui.message")(source, msg, level)
-- says "<source>: <msg>" with { title = source }. In the app that's
-- require("neovim_gpui").message; a plugin running elsewhere gets the same.

local ok, message = pcall(require, "neovim_gpui.message")
if ok then
  return message
end

return function(source, msg, level)
  source = tostring(source)
  return vim.notify(source .. ": " .. tostring(msg), level or vim.log.levels.INFO, { title = source })
end
