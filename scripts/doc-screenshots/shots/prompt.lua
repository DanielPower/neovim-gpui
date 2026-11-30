-- shot: crop=window rect=340,30,600,200
function _G.after_show()
  vim.ui.select({ "Debug", "Release", "Release with debug info" }, { prompt = "Build profile" },
    function(choice) end)
end
