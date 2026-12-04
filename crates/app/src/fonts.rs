//! The installed font families, shared by the app's windows.
//!
//! Listing them is slow on macOS (CoreText enumerates every font on each
//! call: 60-290 ms on CI), so windows share one list instead of each making
//! its own on the UI thread. The first window lists them; later ones use
//! the list at once and list again in the background, so fonts installed
//! since still reach new windows. A `guifont` naming a family the list
//! lacks lists them again then and there (see `RefreshOnMiss`).

use std::sync::Arc;

use gpui::{App, Global};

/// The newest listing, and the generations that say which one is newest.
#[derive(Default)]
struct InstalledFonts {
    names: Option<Arc<[String]>>,
    /// The generation of the listing in `names`.
    stored: u64,
    /// The generation of the last listing started.
    started: u64,
}

impl Global for InstalledFonts {}

impl InstalledFonts {
    /// Number a listing that's about to start.
    fn start(&mut self) -> u64 {
        self.started += 1;
        self.started
    }

    /// Number a background listing, unless one is still running: windows
    /// opened in quick succession then share one listing.
    fn start_background(&mut self) -> Option<u64> {
        (self.started <= self.stored).then(|| self.start())
    }

    /// Keep a finished listing unless one started after it was kept first.
    fn store(&mut self, generation: u64, names: Arc<[String]>) {
        if self.names.is_none() || generation > self.stored {
            self.names = Some(names);
            self.stored = generation;
        }
    }
}

/// The list for a window that's opening, and whether it was made just now.
/// The first window lists the fonts; later ones get the shared list and
/// start a background listing that replaces it.
pub fn for_new_window(cx: &mut App) -> (Arc<[String]>, bool) {
    match cx
        .try_global::<InstalledFonts>()
        .and_then(|f| f.names.clone())
    {
        Some(names) => {
            refresh_in_background(cx);
            (names, false)
        }
        None => (refresh(cx), true),
    }
}

/// The shared list, listing the fonts now if there's none yet.
pub fn installed(cx: &mut App) -> Arc<[String]> {
    match cx
        .try_global::<InstalledFonts>()
        .and_then(|f| f.names.clone())
    {
        Some(names) => names,
        None => refresh(cx),
    }
}

/// List the fonts now, for a font that may have been installed since.
pub fn refresh(cx: &mut App) -> Arc<[String]> {
    let generation = cx.default_global::<InstalledFonts>().start();
    let names: Arc<[String]> = cx.text_system().all_font_names().into();
    cx.global_mut::<InstalledFonts>()
        .store(generation, names.clone());
    names
}

fn refresh_in_background(cx: &mut App) {
    let Some(generation) = cx.default_global::<InstalledFonts>().start_background() else {
        return;
    };
    let text_system = cx.text_system().clone();
    cx.spawn(async move |cx| {
        let names = cx
            .background_executor()
            .spawn(async move { text_system.all_font_names() })
            .await;
        cx.update(|cx| {
            cx.default_global::<InstalledFonts>()
                .store(generation, names.into());
        });
    })
    .detach();
}

/// When a window lists the fonts again because its `guifont` names one the
/// list lacks: once for each `guifont` value (zoom and `linespace` don't
/// count), and not for the first one when the window has just listed them,
/// as long as that one comes with the user's config.
#[derive(Debug, Default)]
pub struct RefreshOnMiss {
    checked: Option<String>,
    fresh: bool,
}

impl RefreshOnMiss {
    /// `fresh`: the window listed the fonts as it opened.
    pub fn new(fresh: bool) -> Self {
        Self {
            checked: None,
            fresh,
        }
    }

    /// The user's config has run: a `guifont` set after this may name a font
    /// installed since the window listed them.
    pub fn config_loaded(&mut self) {
        self.fresh = false;
    }

    /// The window moved to another Neovim: its `guifont` is checked again,
    /// even one the last Neovim had, as a font may have been installed
    /// since (install it, then `:restart`). The list wasn't just made, so
    /// a miss lists again.
    pub fn new_session(&mut self) {
        self.checked = None;
        self.fresh = false;
    }

    /// Whether to list again for `guifont`, which `missing` says names a
    /// font the list lacks. Call it for each `guifont` the user chose (not
    /// Neovim's default).
    pub fn should_refresh(&mut self, guifont: &str, missing: bool) -> bool {
        if self.checked.as_deref() == Some(guifont) {
            return false;
        }
        self.checked = Some(guifont.to_string());
        let fresh = std::mem::take(&mut self.fresh);
        missing && !fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(names: &[&str]) -> Arc<[String]> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_newer_listing_wins_whatever_order_they_finish_in() {
        let mut fonts = InstalledFonts::default();
        let old = fonts.start();
        let new = fonts.start();
        fonts.store(new, list(&["New"]));
        fonts.store(old, list(&["Old"]));
        assert_eq!(fonts.names.as_deref(), Some(&list(&["New"])[..]));

        let newer = fonts.start();
        fonts.store(newer, list(&["Newer"]));
        assert_eq!(fonts.names.as_deref(), Some(&list(&["Newer"])[..]));
    }

    #[test]
    fn one_background_listing_at_a_time() {
        let mut fonts = InstalledFonts::default();
        let first = fonts.start();
        fonts.store(first, list(&["A"]));
        let running = fonts.start_background();
        assert!(running.is_some());
        // More windows open while it runs.
        assert_eq!(fonts.start_background(), None);
        assert_eq!(fonts.start_background(), None);
        fonts.store(running.unwrap(), list(&["A", "B"]));
        assert!(fonts.start_background().is_some());
    }

    #[test]
    fn refreshes_once_per_guifont() {
        let mut refresh = RefreshOnMiss::new(false);
        assert!(refresh.should_refresh("Foo:h12", true));
        // Zooming or changing linespace resolves the same guifont again.
        assert!(!refresh.should_refresh("Foo:h12", true));
        assert!(refresh.should_refresh("Bar:h12", true));
        assert!(!refresh.should_refresh("Menlo:h12", false));
        assert!(refresh.should_refresh("Foo:h12", true));
    }

    #[test]
    fn a_window_that_just_listed_skips_its_first_guifont() {
        let mut refresh = RefreshOnMiss::new(true);
        assert!(!refresh.should_refresh("Foo:h12", true));
        assert!(!refresh.should_refresh("Foo:h12", true));
        assert!(refresh.should_refresh("Bar:h12", true));
    }

    #[test]
    fn a_new_session_checks_its_guifont_again() {
        let mut refresh = RefreshOnMiss::new(true);
        assert!(!refresh.should_refresh("Foo:h12", true));
        refresh.new_session();
        assert!(refresh.should_refresh("Foo:h12", true));
        assert!(!refresh.should_refresh("Foo:h12", true));
        // A session that ends before its first guifont doesn't carry the
        // window's fresh list over.
        let mut refresh = RefreshOnMiss::new(true);
        refresh.new_session();
        assert!(refresh.should_refresh("Foo:h12", true));
    }

    #[test]
    fn the_skip_ends_with_the_config_even_without_a_guifont() {
        let mut refresh = RefreshOnMiss::new(true);
        // The config set no guifont; later a font is installed and set.
        refresh.config_loaded();
        assert!(refresh.should_refresh("NewFont:h13", true));
    }
}
