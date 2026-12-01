-- shot: crop=right
local doc = gui.text_model()
doc:set([[
# Release notes

Smooth scrolling now works with **'nowrap'**, and `gui.split` keeps its
ratio across restarts.

- [x] Buffer tabs
- [ ] Shared registers

| Key | Does |
| --- | --- |
| <kbd>Ctrl</kbd>+<kbd>B</kbd> | Toggle the left dock |

```lua
gui.dock("toggle", "left")
```
]])

gui.widget({
  id = "example.markdown",
  title = "Notes",
  icon = "book-open",
  render = function()
    return gui.markdown({ model = doc, scroll = true })
  end,
})
shot_layout({ right = { "example.markdown" } })
