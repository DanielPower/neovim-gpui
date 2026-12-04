//! What the editor knows of the Neovim it is attached to. `:restart` and
//! `:connect` move the window to another Neovim, and the error screen's
//! Retry starts a new one: each starts a new [`Session`], so a field added
//! here starts over then without either path having to remember it.

use nvim_ui::ui::UiState;

/// The state of one attached Neovim.
pub struct Session {
    /// Everything Neovim has drawn and said, from its redraw events.
    pub ui: UiState,
    /// Set once `nvim_ui_attach` has succeeded; resizes before that are moot.
    pub attached: bool,
    /// `g:neovim_gpui` has arrived, which Neovim sends once the user's
    /// config has run: on `VimEnter`, or at once for a server that has
    /// entered already (`:connect`). Until then a `guifont` may still be
    /// the config's own, so the font list isn't refreshed for it early.
    pub config_loaded: bool,
    /// A frame built from `ui` has been drawn. Until then the window shows
    /// the last Neovim's frame, if any (see [`Session::takes_mouse`]).
    pub drawn: bool,
    /// The `guifont` last checked for missing fonts, so each is reported
    /// once to this Neovim (see [`Session::first_check`]).
    warned_guifont: Option<String>,
    /// `guifont`, zoom and `linespace` of the last font report this Neovim
    /// was sent (see [`Session::font_report_due`]).
    metrics_key: Option<(String, i32, i64)>,
}

impl Session {
    /// A Neovim that hasn't attached yet and has drawn nothing.
    pub fn new() -> Self {
        Session {
            ui: UiState::new(),
            attached: false,
            config_loaded: false,
            drawn: false,
            warned_guifont: None,
            metrics_key: None,
        }
    }

    /// Whether mouse input (clicks, drags, the wheel, tabline clicks) goes
    /// to this Neovim. Not before it has attached, nor until a frame of its
    /// own is drawn: until then the window may still show the last Neovim's
    /// frame (for a frame, or up to [`crate::sizing::HOLD_FOR_LAYOUT`]
    /// while a layout hold keeps it up), and a click there means nothing to
    /// this one (#190).
    pub fn takes_mouse(&self) -> bool {
        self.attached && self.drawn
    }

    /// Whether `guifont` is checked for missing fonts for the first time
    /// for this Neovim, which a warning for them is given once for.
    pub fn first_check(&mut self, guifont: &str) -> bool {
        if self.warned_guifont.as_deref() == Some(guifont) {
            return false;
        }
        self.warned_guifont = Some(guifont.to_string());
        true
    }

    /// Whether the font is resolved for `guifont`, `zoom` and `linespace`,
    /// and the font report that `:checkhealth neovim_gpui` reads sent with
    /// it: one of them changed since the last report this Neovim got, or it
    /// has had none. A report made before Neovim attached didn't go, so it
    /// is due again once it has (#201).
    pub fn font_report_due(&self, guifont: &str, zoom: i32, linespace: i64) -> bool {
        !matches!(&self.metrics_key, Some((f, z, l)) if f == guifont && *z == zoom && *l == linespace)
    }

    /// Note whether the font report for `guifont`, `zoom` and `linespace`
    /// was `sent`: only one that went is recorded, so one that didn't stays
    /// due. Returns `sent`.
    pub fn record_font_report(
        &mut self,
        guifont: &str,
        zoom: i32,
        linespace: i64,
        sent: bool,
    ) -> bool {
        if sent {
            self.metrics_key = Some((guifont.to_string(), zoom, linespace));
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::Session;

    #[test]
    fn a_new_session_is_unattached_and_empty() {
        let session = Session::new();
        assert!(!session.attached);
        assert!(!session.config_loaded);
        assert!(!session.drawn);
        assert!(session.font_report_due("", 0, 0));
        assert!(session.ui.grids.is_empty());
        assert!(session.ui.messages.is_empty());
        assert!(session.ui.cursor.is_none());
        assert!(session.ui.tabline.is_none());
    }

    #[test]
    fn a_click_during_the_layout_hold_doesnt_reach_neovim() {
        // The new Neovim has attached, turned the mouse on and drawn its
        // screen into `ui`, but a layout hold still shows the old frame.
        let mut session = Session::new();
        session.attached = true;
        session.ui.mouse_enabled = true;
        assert!(!session.takes_mouse());
        // Render built and drew a frame of the new Neovim's own.
        session.drawn = true;
        assert!(session.takes_mouse());
    }

    #[test]
    fn a_frame_before_attaching_doesnt_take_the_mouse() {
        let mut session = Session::new();
        session.drawn = true;
        assert!(!session.takes_mouse());
    }

    #[test]
    fn a_new_neovim_with_the_same_guifont_is_warned_again() {
        let mut old = Session::new();
        assert!(old.first_check("Missing Mono:h12"));
        assert!(!old.first_check("Missing Mono:h12"));
        old.record_font_report("Missing Mono:h12", 0, 0, true);
        // `:restart`: the font is resolved again, so the new Neovim gets
        // the font report, and its warning.
        let mut new = Session::new();
        assert!(new.font_report_due("Missing Mono:h12", 0, 0));
        assert!(new.first_check("Missing Mono:h12"));
    }

    /// One frame's font resolve, through the same `Session` calls as
    /// `Editor::resolve_metrics`; the report goes only to an attached
    /// Neovim, as `Editor::send_to` decides. Returns whether it was sent.
    fn frame(session: &mut Session, guifont: &str, zoom: i32, linespace: i64) -> bool {
        if !session.font_report_due(guifont, zoom, linespace) {
            return false;
        }
        let sent = session.attached;
        session.record_font_report(guifont, zoom, linespace, sent)
    }

    #[test]
    fn a_font_resolved_before_attaching_is_reported_once_after() {
        let mut session = Session::new();
        // Frames drawn while Neovim starts resolve the font, but the report
        // can't go yet, so it stays due.
        assert!(!frame(&mut session, "", 0, 0));
        assert!(!frame(&mut session, "", 0, 0));
        assert!(session.font_report_due("", 0, 0));
        // Neovim attaches with the same guifont, zoom and linespace: the
        // next frame sends the report, and no frame after it does again.
        session.attached = true;
        assert!(frame(&mut session, "", 0, 0));
        assert!(!frame(&mut session, "", 0, 0));
        assert!(!frame(&mut session, "", 0, 0));
    }

    #[test]
    fn a_new_zoom_linespace_or_guifont_is_reported_again() {
        let mut session = Session::new();
        session.attached = true;
        assert!(frame(&mut session, "Menlo:h12", 0, 0));
        assert!(frame(&mut session, "Menlo:h12", 1, 0));
        assert!(frame(&mut session, "Menlo:h12", 1, 2));
        assert!(frame(&mut session, "Iosevka:h12", 1, 2));
        assert!(!frame(&mut session, "Iosevka:h12", 1, 2));
    }
}
