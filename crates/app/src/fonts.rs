//! The installed font families, listed once for the whole app.
//!
//! Listing them is slow on macOS (CoreText enumerates every font on each
//! call: 60-290 ms on CI), so windows share one list instead of each making
//! its own. It's made in the background at startup, and again when a
//! `guifont` names a family the list doesn't have, in case it was installed
//! since.

use std::sync::Arc;

use gpui::{App, Global};

#[derive(Default)]
struct InstalledFonts(Option<Arc<[String]>>);

impl Global for InstalledFonts {}

/// Start listing the fonts in the background. Call it after adding the
/// bundled fonts, so they're in the list.
pub fn preload(cx: &mut App) {
    let text_system = cx.text_system().clone();
    cx.spawn(async move |cx| {
        let names = cx
            .background_executor()
            .spawn(async move { text_system.all_font_names() })
            .await;
        // A window that couldn't wait has listed them already.
        cx.update(|cx| {
            let fonts = cx.default_global::<InstalledFonts>();
            if fonts.0.is_none() {
                fonts.0 = Some(names.into());
            }
        });
    })
    .detach();
}

/// The installed families, listing them now if the background listing
/// hasn't finished.
pub fn installed(cx: &mut App) -> Arc<[String]> {
    match cx.try_global::<InstalledFonts>().and_then(|f| f.0.clone()) {
        Some(names) => names,
        None => refresh(cx),
    }
}

/// List the families again, for a font that may have been installed since.
pub fn refresh(cx: &mut App) -> Arc<[String]> {
    let names: Arc<[String]> = cx.text_system().all_font_names().into();
    cx.set_global(InstalledFonts(Some(names.clone())));
    names
}
