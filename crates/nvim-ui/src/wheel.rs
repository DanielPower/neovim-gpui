//! Which wheel keys the user has mapped in the current mode (#195).
//!
//! Over a window the GUI scrolls smoothly itself rather than sending the
//! wheel to Neovim. A wheel mapping (`<ScrollWheelDown>`,
//! `<C-ScrollWheelUp>`, ...) must still win, as in Neovim's TUI, so such a
//! wheel goes to Neovim instead. A trackpad scrolls every frame, so the GUI
//! can't ask: `runtime/lua/neovim_gpui/wheel.lua` tells it, in a
//! [`crate::WHEEL_NOTIFICATION`], whenever the answer may have changed.

use rmpv::Value;

/// The wheel directions, as `nvim_input_mouse` names them.
pub const ACTIONS: [&str; 4] = ["up", "down", "left", "right"];

/// The modifiers a wheel can have, as `nvim_input_mouse` names them.
const MODIFIERS: [char; 4] = ['C', 'S', 'A', 'D'];

/// A set of wheel keys: one bit for each direction and each combination of
/// modifiers. Empty when nothing is mapped, which is the usual case.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WheelMaps(u64);

impl WheelMaps {
    /// Decode a [`crate::WHEEL_NOTIFICATION`]'s parameter: an array of keys
    /// such as `"up"` or `"CS-down"` (modifiers as `nvim_input_mouse` takes
    /// them, then the direction). Keys it doesn't know are left out.
    pub fn decode(params: &[Value]) -> Option<Self> {
        let keys = match params.first()? {
            Value::Array(keys) => keys.as_slice(),
            // An empty Lua table may come as a map.
            Value::Map(m) if m.is_empty() => &[],
            _ => return None,
        };
        let mut set = Self::default();
        for key in keys.iter().filter_map(Value::as_str) {
            let (mods, action) = key.rsplit_once('-').unwrap_or(("", key));
            if let Some(bit) = Self::bit(action, mods) {
                set.0 |= bit;
            }
        }
        Some(set)
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether the wheel going `action` with `mods` held (both as
    /// `nvim_input_mouse` takes them) is mapped.
    pub fn contains(self, action: &str, mods: &str) -> bool {
        Self::bit(action, mods).is_some_and(|bit| self.0 & bit != 0)
    }

    fn bit(action: &str, mods: &str) -> Option<u64> {
        let dir = ACTIONS.iter().position(|a| *a == action)?;
        let mut combo = 0;
        for c in mods.chars() {
            let c = if c == 'M' { 'A' } else { c };
            combo |= 1 << MODIFIERS.iter().position(|m| *m == c)?;
        }
        Some(1 << (dir * 16 + combo))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maps(keys: &[&str]) -> WheelMaps {
        let keys = keys.iter().map(|k| Value::from(*k)).collect();
        WheelMaps::decode(&[Value::Array(keys)]).unwrap()
    }

    #[test]
    fn keys_match_their_direction_and_exact_modifiers() {
        let set = maps(&["down", "C-up", "SA-left"]);
        assert!(set.contains("down", ""));
        assert!(!set.contains("down", "C"));
        assert!(!set.contains("up", ""));
        assert!(set.contains("up", "C"));
        assert!(set.contains("left", "SA"));
        assert!(!set.contains("left", "S"));
        assert!(!set.contains("right", "SA"));
    }

    #[test]
    fn an_empty_or_odd_set_maps_nothing() {
        assert!(maps(&[]).is_empty());
        assert!(maps(&["sideways", "X-up"]).is_empty());
        assert!(
            WheelMaps::decode(&[Value::Map(Vec::new())])
                .unwrap()
                .is_empty()
        );
        assert_eq!(WheelMaps::decode(&[Value::from(3)]), None);
    }
}
