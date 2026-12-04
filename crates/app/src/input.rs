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

/// Whether Alt/Option sends Meta (`<M-x>`) rather than typing a character. On
/// macOS Option is how people type é, ß and friends, so it types there.
pub const ALT_IS_META: bool = !cfg!(target_os = "macos");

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
    // With Cmd or Ctrl down, Option can't type a character (macOS reports
    // the plain key, `b` for Cmd+Option+B), so it's Meta there too.
    // Dropping it would turn `<D-M-b>` into `<D-b>`.
    let alt = m.alt && (alt_is_meta || m.platform || m.control);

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

/// Keys (`<C-N><Space>e`, as `keytrans()` writes them, or `<C-n>`, as
/// `keystroke_to_nvim` does) in one notation, so that two ways of writing
/// the same keys compare equal the way Neovim compares them: modifiers in
/// one order (`<M-C-x>` is `<C-M-x>`, `<A-x>` is `<M-x>`), a letter's case
/// doesn't matter with Ctrl (`<C-N>` is `<C-n>`), Shift on a letter without
/// Ctrl is the capital (`<S-D-b>` is `<D-B>`), and key names are in lower
/// case (`<space>` is `<Space>`). For comparing only: Neovim is given the
/// keys as they were.
pub fn key_notation(keys: &str) -> String {
    let mut out = String::with_capacity(keys.len());
    let mut rest = keys;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('>').filter(|&e| e > 1) else {
            break;
        };
        // `<C->>` is Ctrl and `>`.
        let end = if rest[1..end].ends_with('-') && rest[end + 1..].starts_with('>') {
            end + 1
        } else {
            end
        };
        out.push_str(&one_key(&rest[1..end]));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// What's between the `<` and `>` of a key, in `key_notation`'s notation.
fn one_key(inner: &str) -> String {
    let (mut ctrl, mut shift, mut meta, mut cmd) = (false, false, false, false);
    let mut other = String::new();
    let mut name = inner;
    while name.len() > 2 && name.as_bytes()[1] == b'-' {
        match name.as_bytes()[0].to_ascii_uppercase() {
            b'C' => ctrl = true,
            b'S' => shift = true,
            b'M' | b'A' => meta = true,
            b'D' => cmd = true,
            b'T' => other.push_str("T-"),
            _ => break,
        }
        name = &name[2..];
    }
    let mut chars = name.chars();
    let name = match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() && ctrl => c.to_ascii_lowercase().to_string(),
        (Some(c), None) if c.is_ascii_alphabetic() && shift => {
            shift = false;
            c.to_ascii_uppercase().to_string()
        }
        (Some(_), None) => name.to_string(),
        _ => name.to_ascii_lowercase(),
    };
    let mut s = String::from("<");
    for (on, m) in [(ctrl, "C-"), (shift, "S-"), (meta, "M-"), (cmd, "D-")] {
        if on {
            s.push_str(m);
        }
    }
    s.push_str(&other);
    s.push_str(&name);
    s.push('>');
    s
}

/// Whether a key press is an app shortcut, which works wherever the
/// keyboard is: Cmd (Super on Linux) chords, and Ctrl+Shift chords outside
/// macOS, where GUI apps put theirs. The dock, text fields and palettes
/// leave these alone and the workspace hands them to Neovim's mappings.
/// Plain Ctrl and Alt chords stay where the keyboard is: they're line
/// editing and list keys there (Ctrl+N, Ctrl+W), and Neovim's own keys.
pub fn is_shortcut(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    m.platform || (!cfg!(target_os = "macos") && m.control && m.shift)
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
        // Option can't type with Cmd or Ctrl down, so it's Meta there.
        assert_eq!(
            keystroke_to_nvim(&key("b", "ad"), false).as_deref(),
            Some("<M-D-b>")
        );
        assert_eq!(
            keystroke_to_nvim(&key("x", "ac"), false).as_deref(),
            Some("<C-M-x>")
        );
    }

    #[test]
    fn shortcuts() {
        assert!(is_shortcut(&key("b", "d")));
        assert!(is_shortcut(&key("b", "ad")));
        assert!(!is_shortcut(&key("n", "c")));
        assert!(!is_shortcut(&key("x", "a")));
        assert!(!is_shortcut(&key("j", "")));
        assert_eq!(is_shortcut(&key("n", "cs")), !cfg!(target_os = "macos"));
    }

    /// keytrans() and the dock write some keys differently (#369).
    #[test]
    fn key_notation_compares_as_neovim_does() {
        let same = [
            ("<C-N><C-W>", "<C-n><C-w>"),
            ("<M-C-X>", "<C-M-x>"),
            ("<A-x>", "<M-x>"),
            ("<C-S-N>", "<C-S-n>"),
            ("<D-B>", "<S-D-b>"),
            ("<Space>e", "<space>e"),
            ("<C-Space>", "<c-space>"),
            ("<C->>", "<c->>"),
            ("\\tb", "\\tb"),
        ];
        for (a, b) in same {
            assert_eq!(key_notation(a), key_notation(b), "{a} and {b}");
        }
        let different = [
            ("<M-x>", "<M-X>"),
            ("<C-n>", "<C-S-n>"),
            ("<D-b>", "<D-B>"),
            ("e", "E"),
            ("<C-n>", "<C-m>"),
        ];
        for (a, b) in different {
            assert_ne!(key_notation(a), key_notation(b), "{a} and {b}");
        }
        assert_eq!(key_notation("<lt>a"), key_notation("<lt>a"));
        assert_eq!(key_notation("a<b"), "a<b");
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
