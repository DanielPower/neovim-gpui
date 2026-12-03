//! The bundled Lucide icons (`scripts/build-icons.py`): what the chrome
//! draws its icons with, and what plugins name with `icon = "folder"`.
//! See docs/design.md.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

include!("../assets/icons/icons.rs");

/// An icon's SVG, if `name` is a bundled icon.
pub fn get(name: &str) -> Option<&'static [u8]> {
    ICONS
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| ICONS[i].1)
}

/// The asset path GPUI's `svg()` loads an icon from.
pub fn path(name: &str) -> SharedString {
    format!("icons/{name}.svg").into()
}

/// A filled circle, for dots that animate (an SVG can pulse in the
/// scene without its view being drawn again; a div can't). Not a Lucide
/// icon, so plugins can't name it.
pub const DOT: &str = "app/dot.svg";
const DOT_SVG: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><circle cx="4" cy="4" r="4"/></svg>"#;

/// Serves the icons to GPUI.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        if path == DOT {
            return Ok(Some(Cow::Borrowed(DOT_SVG)));
        }
        Ok(path
            .strip_prefix("icons/")
            .and_then(|p| p.strip_suffix(".svg"))
            .and_then(get)
            .map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(if path.trim_end_matches('/') == "icons" {
            ICONS.iter().map(|(n, _)| self::path(n)).collect()
        } else {
            Vec::new()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_and_found() {
        assert!(ICONS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(get("chevron-down").is_some());
        assert!(get("\u{f07b}").is_none());
        assert!(Assets.load("icons/x.svg").unwrap().is_some());
        assert!(Assets.load(DOT).unwrap().is_some());
    }

    /// Plugins find the icons in docs/api/colours-and-icons.md: keep its list whole.
    #[test]
    fn every_icon_is_listed_for_plugins() {
        let docs = include_str!("../../../docs/api/colours-and-icons.md");
        let missing: Vec<&str> = ICONS
            .iter()
            .map(|(n, _)| *n)
            .filter(|n| !docs.contains(&format!("`{n}`")))
            .collect();
        assert!(
            missing.is_empty(),
            "add to docs/api/colours-and-icons.md: {missing:?}"
        );
    }
}
