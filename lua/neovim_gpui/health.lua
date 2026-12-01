-- Lets :checkhealth find neovim-gpui's check. Inside the app, the app's own
-- neovim_gpui.health (built into it) runs instead of this file.
return {
  check = function()
    vim.health.start("neovim-gpui")
    vim.health.info("Not running inside neovim-gpui: nothing to check here.")
  end,
}
