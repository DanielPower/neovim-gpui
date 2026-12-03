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
}

impl Session {
    /// A Neovim that hasn't attached yet and has drawn nothing.
    pub fn new() -> Self {
        Session {
            ui: UiState::new(),
            attached: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Session;

    #[test]
    fn a_new_session_is_unattached_and_empty() {
        let session = Session::new();
        assert!(!session.attached);
        assert!(session.ui.grids.is_empty());
        assert!(session.ui.messages.is_empty());
        assert!(session.ui.cursor.is_none());
        assert!(session.ui.tabline.is_none());
    }
}
