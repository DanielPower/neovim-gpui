//! Translating GPUI input into Neovim's key and mouse notation.
//!
//! Keys split two ways, as in a terminal:
//!
//! - Special keys (Escape, Enter, arrows, F-keys, ...) and anything with Ctrl,
//!   Cmd, or (outside macOS) Alt become `<...>` key notation in `key_down`.
//! - Everything else is text. It's left for the platform's text input, so dead
//!   keys, Option-composed characters on macOS and IMEs all work, and arrives
//!   through the input handler, where [`escape_text`] makes it safe for
//!   `nvim_input`.

use gpui::{Keystroke, Modifiers};

/// Neovim's name for a special key, from GPUI's key name.
fn special_key_name(key: &str) -> Option<String> {
    let name = match key {
        "escape" => "Esc",
        "enter" => "CR",
        "tab" => "Tab",
        "backspace" => "BS",
        "delete" => "Del",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "space" => "Space",
        _ => {
            let n = key.strip_prefix('f')?.parse::<u8>().ok()?;
            return (1..=37).contains(&n).then(|| format!("F{n}"));
        }
    };
    Some(name.to_string())
}

/// Characters that can't appear literally inside `<...>` or in `nvim_input` text.
fn char_name(c: char) -> Option<&'static str> {
    Some(match c {
        '<' => "lt",
        '\\' => "Bslash",
        '|' => "Bar",
        _ => return None,
    })
}

/// Make typed text safe for `nvim_input`, where `<` starts key notation.
pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("<lt>"),
            // Raw newlines from a paste or IME commit mean Enter.
            '\n' => out.push_str("<CR>"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Modifier prefix in Neovim's order, e.g. `C-S-`.
fn modifier_prefix(m: &Modifiers, alt: bool, shift: bool) -> String {
    let mut s = String::new();
    if m.control {
        s.push_str("C-");
    }
    if shift {
        s.push_str("S-");
    }
    if alt {
        s.push_str("M-");
    }
    if m.platform {
        s.push_str("D-");
    }
    s
}

/// Translate a key press into `nvim_input` notation, or `None` if it should be
/// left to text input.
///
/// `alt_is_meta`: whether Alt/Option sends `<M-...>`. Off on macOS by default,
/// where Option types characters (ß, é, ...).
pub fn keystroke_to_nvim(k: &Keystroke, alt_is_meta: bool) -> Option<String> {
    let m = &k.modifiers;
    let alt = m.alt && alt_is_meta;

    if let Some(name) = special_key_name(&k.key) {
        // A plain space is text, like any other character.
        if name == "Space" && !(m.control || alt || m.platform || m.shift) {
            return None;
        }
        // Alt on a special key never types a character, so it's always Meta.
        let prefix = modifier_prefix(m, m.alt, m.shift);
        return Some(if prefix.is_empty() {
            format!("<{name}>")
        } else {
            format!("<{prefix}{name}>")
        });
    }

    // Character keys: only chords go through here; plain (and shifted, and
    // Option-composed) characters are text.
    if !(m.control || alt || m.platform) {
        return None;
    }
    let mut chars = k.key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        // A multi-character key name we don't know (media keys and the like).
        return None;
    };
    // GPUI reports the unshifted key plus `shift` for letters only, so Shift
    // matters for letters; for symbols the key already is the shifted character.
    let shift = m.shift && c.is_ascii_alphabetic();
    let prefix = modifier_prefix(m, alt, shift);
    let key = match char_name(c) {
        Some(name) => name.to_string(),
        None => c.to_string(),
    };
    Some(format!("<{prefix}{key}>"))
}

/// Modifier string for `nvim_input_mouse`, e.g. `"CS"`.
pub fn mouse_modifiers(m: &Modifiers) -> String {
    let mut s = String::new();
    if m.control {
        s.push('C');
    }
    if m.shift {
        s.push('S');
    }
    if m.alt {
        s.push('A');
    }
    if m.platform {
        s.push('D');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: &str, mods: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control: mods.contains('c'),
                alt: mods.contains('a'),
                shift: mods.contains('s'),
                platform: mods.contains('d'),
                function: false,
            },
            key: key.into(),
            key_char: None,
        }
    }

    fn t(k: &str, mods: &str) -> Option<String> {
        keystroke_to_nvim(&key(k, mods), true)
    }

    #[test]
    fn special_keys() {
        assert_eq!(t("escape", "").as_deref(), Some("<Esc>"));
        assert_eq!(t("enter", "").as_deref(), Some("<CR>"));
        assert_eq!(t("tab", "s").as_deref(), Some("<S-Tab>"));
        assert_eq!(t("left", "cs").as_deref(), Some("<C-S-Left>"));
        assert_eq!(t("f12", "").as_deref(), Some("<F12>"));
        assert_eq!(t("backspace", "a").as_deref(), Some("<M-BS>"));
        assert_eq!(t("space", "c").as_deref(), Some("<C-Space>"));
    }

    #[test]
    fn plain_characters_are_text() {
        assert_eq!(t("a", ""), None);
        assert_eq!(t("a", "s"), None);
        assert_eq!(t("space", ""), None);
        assert_eq!(t("[", ""), None);
    }

    #[test]
    fn chords() {
        assert_eq!(t("w", "c").as_deref(), Some("<C-w>"));
        assert_eq!(t("a", "cs").as_deref(), Some("<C-S-a>"));
        assert_eq!(t("x", "a").as_deref(), Some("<M-x>"));
        assert_eq!(t("s", "d").as_deref(), Some("<D-s>"));
        assert_eq!(t("[", "c").as_deref(), Some("<C-[>"));
        assert_eq!(t("<", "c").as_deref(), Some("<C-lt>"));
        assert_eq!(t("\\", "c").as_deref(), Some("<C-Bslash>"));
        // Shift isn't added for symbols: the key is already the shifted one.
        assert_eq!(t("?", "cs").as_deref(), Some("<C-?>"));
    }

    #[test]
    fn option_types_text_on_macos() {
        assert_eq!(keystroke_to_nvim(&key("s", "a"), false), None);
        assert_eq!(
            keystroke_to_nvim(&key("left", "a"), false).as_deref(),
            Some("<M-Left>")
        );
    }

    #[test]
    fn text_escaping() {
        assert_eq!(escape_text("a<b"), "a<lt>b");
        assert_eq!(escape_text("x\r\ny"), "x<CR>y");
        assert_eq!(escape_text("日本"), "日本");
    }

    #[test]
    fn mouse_modifier_string() {
        let m = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(mouse_modifiers(&m), "CS");
    }
}
