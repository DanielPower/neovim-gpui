//! The GUI's own notifications (`neovim_gpui.*`), decoded into one typed
//! enum so the app matches variants rather than method names (#110).
//!
//! Each one's name and payload are described by its `*_NOTIFICATION`
//! constant in the crate root; the integration tests read those directly.

use rmpv::Value;

use crate::redraw::Handle;
use crate::wheel::WheelMaps;
use crate::{
    BufferState, CONFIG_NOTIFICATION, HOVER_NOTIFICATION, POPUP_MENU_NOTIFICATION,
    SCROLLED_NOTIFICATION, SESSION_NOTIFICATION, STATE_NOTIFICATION, Scrolled, UI_NOTIFICATION,
    VIEW_NOTIFICATION, WHEEL_NOTIFICATION, ZOOM_NOTIFICATION, config_disabled_extensions,
    decode_hover, decode_scrolled, decode_view,
};

/// A decoded `neovim_gpui.*` notification.
#[derive(Debug, Clone, PartialEq)]
pub enum GuiNotification {
    /// A window scrolled for us. See [`SCROLLED_NOTIFICATION`].
    Scrolled(Scrolled),
    /// A float showing hover docs, and the font scale to draw it at. See
    /// [`HOVER_NOTIFICATION`].
    Hover { win: Handle, scale: f32 },
    /// The current window's `leftcol` and its limit (`None`: no limit). See
    /// [`VIEW_NOTIFICATION`].
    View {
        win: Handle,
        leftcol: i64,
        max_leftcol: Option<i64>,
    },
    /// The user's `g:neovim_gpui` settings, and the `ext_*` options they
    /// turn off. See [`CONFIG_NOTIFICATION`].
    Config {
        config: Value,
        disabled_extensions: Vec<String>,
    },
    /// The current buffer, for the title and tabline. See
    /// [`STATE_NOTIFICATION`].
    State(BufferState),
    /// Change the font size by this step, or reset it for 0. See
    /// [`ZOOM_NOTIFICATION`].
    Zoom(i64),
    /// A batch of operations for the window around the editor. See
    /// [`UI_NOTIFICATION`].
    Ui(Vec<Value>),
    /// The wheel keys mapped in the current mode. See
    /// [`WHEEL_NOTIFICATION`].
    Wheel(WheelMaps),
    /// A session was loaded while Neovim was starting. See
    /// [`SESSION_NOTIFICATION`].
    SessionLoaded,
    /// The `PopUp` menu's entries, as Neovim is about to show it, and
    /// `'pumborder'`. See [`POPUP_MENU_NOTIFICATION`].
    PopupMenu {
        entries: Vec<String>,
        border: String,
    },
}

/// Why [`GuiNotification::decode`] gave nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotGui {
    /// Not one of the GUI's notifications.
    Unknown,
    /// One of them, but its params don't have the expected shape. It is
    /// ignored.
    Malformed,
}

impl GuiNotification {
    /// Decode a notification by its method name and params.
    pub fn decode(method: &str, params: Vec<Value>) -> Result<Self, NotGui> {
        let decoded = match method {
            SCROLLED_NOTIFICATION => decode_scrolled(&params).map(Self::Scrolled),
            HOVER_NOTIFICATION => {
                decode_hover(&params).map(|(win, scale)| Self::Hover { win, scale })
            }
            VIEW_NOTIFICATION => {
                decode_view(&params).map(|(win, leftcol, max_leftcol)| Self::View {
                    win,
                    leftcol,
                    max_leftcol,
                })
            }
            CONFIG_NOTIFICATION => {
                let disabled_extensions = config_disabled_extensions(&params);
                params.into_iter().next().map(|config| Self::Config {
                    config,
                    disabled_extensions,
                })
            }
            STATE_NOTIFICATION => params
                .first()
                .and_then(BufferState::from_value)
                .map(Self::State),
            // A missing or non-integer step resets the size.
            ZOOM_NOTIFICATION => Some(Self::Zoom(
                params.first().and_then(Value::as_i64).unwrap_or(0),
            )),
            UI_NOTIFICATION => match params.into_iter().next() {
                Some(Value::Array(ops)) => Some(Self::Ui(ops)),
                _ => None,
            },
            WHEEL_NOTIFICATION => WheelMaps::decode(&params).map(Self::Wheel),
            SESSION_NOTIFICATION => Some(Self::SessionLoaded),
            POPUP_MENU_NOTIFICATION => match (params.first(), params.get(1)) {
                (Some(Value::Array(entries)), Some(Value::String(border))) => entries
                    .iter()
                    .map(|e| e.as_str().map(str::to_string))
                    .collect::<Option<_>>()
                    .zip(border.as_str())
                    .map(|(entries, border)| Self::PopupMenu {
                        entries,
                        border: border.to_string(),
                    }),
                _ => None,
            },
            _ => return Err(NotGui::Unknown),
        };
        decoded.ok_or(NotGui::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(method: &str, params: Vec<Value>) -> Result<GuiNotification, NotGui> {
        GuiNotification::decode(method, params)
    }

    fn ints(values: &[i64]) -> Vec<Value> {
        values.iter().map(|&i| Value::from(i)).collect()
    }

    #[test]
    fn scrolled() {
        let params = vec![
            1000.into(),
            true.into(),
            3.into(),
            2.into(),
            4.into(),
            7.into(),
            (-1).into(),
        ];
        assert_eq!(
            decode(SCROLLED_NOTIFICATION, params),
            Ok(GuiNotification::Scrolled(Scrolled {
                win: Handle(1000),
                sideways: true,
                requested: 3,
                done: 2,
                textoff: 4,
                leftcol: 7,
                max_leftcol: None,
                jump: false,
                by_rows: false,
            }))
        );
        assert_eq!(
            decode(SCROLLED_NOTIFICATION, ints(&[1000])),
            Err(NotGui::Malformed)
        );
    }

    #[test]
    fn hover() {
        assert_eq!(
            decode(HOVER_NOTIFICATION, vec![1001.into(), 0.9.into()]),
            Ok(GuiNotification::Hover {
                win: Handle(1001),
                scale: 0.9,
            })
        );
        assert_eq!(
            decode(HOVER_NOTIFICATION, ints(&[1001, 2])),
            Ok(GuiNotification::Hover {
                win: Handle(1001),
                scale: 2.0,
            })
        );
        assert_eq!(
            decode(HOVER_NOTIFICATION, ints(&[1001, 0])),
            Err(NotGui::Malformed)
        );
    }

    #[test]
    fn view() {
        assert_eq!(
            decode(VIEW_NOTIFICATION, ints(&[1000, 5, 40])),
            Ok(GuiNotification::View {
                win: Handle(1000),
                leftcol: 5,
                max_leftcol: Some(40),
            })
        );
        assert_eq!(
            decode(VIEW_NOTIFICATION, vec!["x".into(), 5.into(), 40.into()]),
            Err(NotGui::Malformed)
        );
    }

    #[test]
    fn config() {
        let config = Value::Map(vec![("font".into(), "Iosevka".into())]);
        let params = vec![
            config.clone(),
            Value::Array(vec!["ext_messages".into(), "ext_bogus".into()]),
        ];
        assert_eq!(
            decode(CONFIG_NOTIFICATION, params),
            Ok(GuiNotification::Config {
                config: config.clone(),
                disabled_extensions: vec!["ext_messages".into()],
            })
        );
        // An older runtime sent the config alone.
        assert_eq!(
            decode(CONFIG_NOTIFICATION, vec![config.clone()]),
            Ok(GuiNotification::Config {
                config,
                disabled_extensions: Vec::new(),
            })
        );
        assert_eq!(decode(CONFIG_NOTIFICATION, vec![]), Err(NotGui::Malformed));
    }

    #[test]
    fn state() {
        let payload = Value::Map(vec![
            ("name".into(), "/tmp/a.rs".into()),
            ("modified".into(), true.into()),
            ("modified_tabs".into(), Value::Array(ints(&[1, 3]))),
        ]);
        assert_eq!(
            decode(STATE_NOTIFICATION, vec![payload]),
            Ok(GuiNotification::State(BufferState {
                name: "/tmp/a.rs".into(),
                modified: true,
                modified_tabs: vec![1, 3],
                ..Default::default()
            }))
        );
        assert_eq!(
            decode(STATE_NOTIFICATION, vec!["nope".into()]),
            Err(NotGui::Malformed)
        );
    }

    #[test]
    fn zoom() {
        assert_eq!(
            decode(ZOOM_NOTIFICATION, ints(&[-1])),
            Ok(GuiNotification::Zoom(-1))
        );
        // As before, anything but a step resets the size.
        assert_eq!(
            decode(ZOOM_NOTIFICATION, vec!["big".into()]),
            Ok(GuiNotification::Zoom(0))
        );
        assert_eq!(
            decode(ZOOM_NOTIFICATION, vec![]),
            Ok(GuiNotification::Zoom(0))
        );
    }

    #[test]
    fn ui() {
        let op = Value::Map(vec![("op".into(), "dock".into())]);
        assert_eq!(
            decode(UI_NOTIFICATION, vec![Value::Array(vec![op.clone()])]),
            Ok(GuiNotification::Ui(vec![op.clone()]))
        );
        assert_eq!(decode(UI_NOTIFICATION, vec![op]), Err(NotGui::Malformed));
        assert_eq!(decode(UI_NOTIFICATION, vec![]), Err(NotGui::Malformed));
    }

    #[test]
    fn wheel() {
        let Ok(GuiNotification::Wheel(maps)) =
            decode(WHEEL_NOTIFICATION, vec![Value::Array(vec!["C-up".into()])])
        else {
            panic!("wheel didn't decode");
        };
        assert!(maps.contains("up", "C"));
        assert_eq!(
            decode(WHEEL_NOTIFICATION, vec!["up".into()]),
            Err(NotGui::Malformed)
        );
    }

    #[test]
    fn session_loaded() {
        assert_eq!(
            decode(SESSION_NOTIFICATION, vec![]),
            Ok(GuiNotification::SessionLoaded)
        );
    }

    #[test]
    fn popup_menu() {
        let entries = Value::Array(vec!["Inspect".into(), "".into()]);
        assert_eq!(
            decode(POPUP_MENU_NOTIFICATION, vec![entries, "rounded".into()]),
            Ok(GuiNotification::PopupMenu {
                entries: vec!["Inspect".into(), "".into()],
                border: "rounded".into(),
            })
        );
        assert_eq!(
            decode(
                POPUP_MENU_NOTIFICATION,
                vec![Value::Array(vec![1.into()]), "".into()]
            ),
            Err(NotGui::Malformed)
        );
    }

    /// #277: the runtime sends 'pumborder' after the entries (`""` where
    /// Neovim has none). Without it, as a runtime from before #277 sent,
    /// the notification is ignored rather than read with a guessed border,
    /// and so is a border that isn't a string.
    #[test]
    fn popup_menu_without_its_border() {
        let entries = || Value::Array(vec!["Inspect".into()]);
        assert_eq!(
            decode(POPUP_MENU_NOTIFICATION, vec![entries()]),
            Err(NotGui::Malformed)
        );
        assert_eq!(
            decode(POPUP_MENU_NOTIFICATION, vec![entries(), Value::Nil]),
            Err(NotGui::Malformed)
        );
        assert_eq!(
            decode(POPUP_MENU_NOTIFICATION, vec![entries(), "".into()]),
            Ok(GuiNotification::PopupMenu {
                entries: vec!["Inspect".into()],
                border: "".into(),
            })
        );
    }

    #[test]
    fn unknown() {
        assert_eq!(decode("redraw", vec![]), Err(NotGui::Unknown));
        assert_eq!(decode("neovim_gpui.bogus", vec![]), Err(NotGui::Unknown));
    }
}
