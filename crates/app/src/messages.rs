//! When Neovim's messages (the toasts) go away: on a timer, on a click, or
//! by answering a "Press any key" prompt that only follows errors. Neovim
//! decides what the messages say (`nvim_ui::ui`), and the renderer draws
//! them (`renderer::chrome`); this is the policy in between.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Bounds, Context, Pixels, Point, px};
use nvim_ui::ui::{Message, UiState};

use crate::renderer::HistoryRange;

/// How long a one-line message stays up.
const DELAY: Duration = Duration::from_millis(4000);
/// How long a one-line error stays up.
const ERROR_DELAY: Duration = Duration::from_millis(8000);
/// What each line after the first adds, up to [`MAX_EXTRA_LINES`] of them.
const LINE_DELAY: Duration = Duration::from_millis(500);
const MAX_EXTRA_LINES: u32 = 10;

/// The editor's message state, other than the messages themselves (those
/// are in `UiState::messages`).
///
/// Part of it belongs to the attached Neovim and goes with it on a
/// reattach ([`Messages::reset`]): `timed`, `skipped_prompt` and `hits`
/// hold message serials, which a new Neovim starts over. The rest belongs
/// to the window and stays: `inset` (shared with the workspace).
pub struct Messages {
    /// Messages that already have a dismiss timer, by serial.
    timed: HashSet<u64>,
    /// The newest message when an error-only "Press any key" prompt was
    /// last answered for the user (see [`Messages::answer_error_prompt`]).
    skipped_prompt: Option<u64>,
    /// Message panels in the last frame, for clicking them away: bounds and
    /// message serial (`None` for the hit-enter hint on its own).
    hits: Vec<(Bounds<Pixels>, Option<u64>)>,
    /// Room the plugins' notifications take at the bottom right (set by
    /// the workspace as it lays them out), above which messages stack.
    inset: Rc<Cell<Pixels>>,
}

impl Default for Messages {
    fn default() -> Self {
        Self {
            timed: HashSet::new(),
            skipped_prompt: None,
            hits: Vec::new(),
            inset: Rc::new(Cell::new(px(0.))),
        }
    }
}

/// How long `message` stays up before it goes on its own, or `None` if it
/// doesn't: prompts (like `confirm()`) stay until Neovim clears them, and
/// what a typed command showed stays until the next key
/// ([`Message::stays_until_key`]). Errors stay longer, and long messages
/// longer still.
pub fn dismiss_delay(message: &Message) -> Option<Duration> {
    if message.is_confirm() || message.stays_until_key() {
        return None;
    }
    let base = if message.is_error() {
        ERROR_DELAY
    } else {
        DELAY
    };
    let lines = message.content.lines().max(1) as u32;
    Some(base + LINE_DELAY * (lines - 1).min(MAX_EXTRA_LINES))
}

impl Messages {
    /// Forget the old Neovim's messages when another one attaches: its
    /// serials start over, so a new message mustn't be taken for one that
    /// already has a timer, nor a new error prompt for one already
    /// answered (#153), nor a click on the old Neovim's panels, which may
    /// stay up until the new one draws, dismiss a new message (#190). The
    /// inset is about the window rather than the Neovim, and stays.
    pub fn reset(&mut self) {
        self.timed.clear();
        self.skipped_prompt = None;
        self.hits.clear();
    }

    /// Start a timer for each message in `messages` that should go away
    /// on its own and doesn't have one yet. When it fires, `dismiss` drops
    /// the message from the view, returning whether it was still showing.
    pub fn schedule_dismissal<T: 'static>(
        &mut self,
        messages: &[Message],
        cx: &mut Context<T>,
        dismiss: fn(&mut T, u64) -> bool,
    ) {
        for (serial, delay) in self.new_timers(messages) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                this.update(cx, |view, cx| {
                    if dismiss(view, serial) {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// The timers [`Messages::schedule_dismissal`] starts: the serial and
    /// delay of each message that times out and has no timer yet.
    fn new_timers(&mut self, messages: &[Message]) -> Vec<(u64, Duration)> {
        self.timed
            .retain(|s| messages.iter().any(|m| m.serial == *s));
        messages
            .iter()
            .filter_map(|message| {
                let delay = dismiss_delay(message)?;
                self.timed
                    .insert(message.serial)
                    .then_some((message.serial, delay))
            })
            .collect()
    }

    /// Whether to answer Neovim's "Press any key to continue" now, after
    /// a command that only failed (`:q` with unsaved changes says E37,
    /// then E162): the errors already show as toasts, which stay up, so
    /// answer the prompt rather than make the user press a key that's then
    /// thrown away. A prompt after anything else (output to read) is left
    /// alone, and each prompt is answered once.
    pub fn answer_error_prompt(&mut self, ui: &UiState) -> bool {
        let prompt = ui.cmdlines.len() == 1
            && ui.cmdlines.values().all(|c| {
                c.firstc.is_empty()
                    && c.content.iter().all(|chunk| chunk.text.is_empty())
                    && c.prompt.starts_with("Press any key")
            });
        let shown: Vec<_> = ui
            .messages
            .iter()
            .filter(|m| !m.is_search_count())
            .collect();
        let serial = shown.iter().map(|m| m.serial).max();
        if prompt
            && !shown.is_empty()
            && shown.iter().all(|m| m.is_error())
            && serial != self.skipped_prompt
        {
            self.skipped_prompt = serial;
            return true;
        }
        false
    }

    /// Keep the message panels' bounds from the frame just built.
    pub fn set_hits(&mut self, hits: Vec<(Bounds<Pixels>, Option<u64>)>) {
        self.hits = hits;
    }

    /// A click at `position` (in the editor's coordinates): `None` if it
    /// missed the message panels. Otherwise it goes no further, and clicking
    /// a message dismisses it, unless it's a prompt waiting for an answer;
    /// returns whether one went.
    pub fn click(&self, position: Point<Pixels>, ui: &mut UiState) -> Option<bool> {
        let &(_, serial) = self.hits.iter().find(|(b, _)| b.contains(&position))?;
        Some(serial.is_some_and(|serial| {
            ui.messages
                .iter()
                .any(|m| m.serial == serial && !m.is_confirm())
                && ui.dismiss_message(serial)
        }))
    }

    /// The room the plugins' notifications take, shared with the workspace,
    /// which sets it as it lays them out.
    pub fn inset(&self) -> Rc<Cell<Pixels>> {
        self.inset.clone()
    }
}

/// How many rows a key scrolls the `:messages` panel (down is positive),
/// as it was last drawn: `j`/`k` a row, Ctrl+D/Ctrl+U half a page. Only a
/// panel cut short scrolls; in one that fits, and for any other key, it
/// isn't a scroll: the key goes to Neovim and closes the panel.
pub fn history_scroll_key(k: &gpui::Keystroke, range: HistoryRange) -> Option<isize> {
    let m = &k.modifiers;
    if range.max_scroll == 0 || m.alt || m.platform || m.function || m.shift {
        return None;
    }
    let half = (range.page / 2).max(1) as isize;
    match (k.key.as_str(), m.control) {
        ("j", false) => Some(1),
        ("k", false) => Some(-1),
        ("d", true) => Some(half),
        ("u", true) => Some(-half),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size};
    use nvim_ui::redraw::StyledChunk;
    use nvim_ui::ui::{Cmdline, MessageText};

    fn message(serial: u64, kind: &str, text: &str) -> Message {
        Message {
            kind: kind.into(),
            content: MessageText::from_iter([StyledChunk {
                hl: 0,
                text: text.into(),
            }]),
            id: None,
            serial,
            count: 1,
            typed: false,
        }
    }

    fn ms(n: u64) -> Option<Duration> {
        Some(Duration::from_millis(n))
    }

    #[test]
    fn errors_stay_longer() {
        assert_eq!(dismiss_delay(&message(1, "", "written")), ms(4000));
        assert_eq!(dismiss_delay(&message(1, "wmsg", "W10")), ms(4000));
        assert_eq!(dismiss_delay(&message(1, "emsg", "E37")), ms(8000));
        assert_eq!(dismiss_delay(&message(1, "lua_error", "E5108")), ms(8000));
    }

    #[test]
    fn each_line_adds_half_a_second_up_to_ten() {
        assert_eq!(dismiss_delay(&message(1, "", "")), ms(4000));
        assert_eq!(dismiss_delay(&message(1, "", "a\n")), ms(4000));
        assert_eq!(dismiss_delay(&message(1, "", "a\nb")), ms(4500));
        assert_eq!(dismiss_delay(&message(1, "", "a\nb\nc")), ms(5000));
        assert_eq!(dismiss_delay(&message(1, "emsg", "a\nb\nc")), ms(9000));
        let eleven = ["x"; 11].join("\n");
        assert_eq!(dismiss_delay(&message(1, "", &eleven)), ms(9000));
        let many = ["x"; 50].join("\n");
        assert_eq!(dismiss_delay(&message(1, "", &many)), ms(9000));
        assert_eq!(dismiss_delay(&message(1, "emsg", &many)), ms(13000));
    }

    #[test]
    fn prompts_and_typed_output_have_no_timer() {
        assert_eq!(dismiss_delay(&message(1, "confirm", "Save?")), None);
        assert_eq!(dismiss_delay(&message(1, "confirm_sub", "y/n")), None);
        let mut echo = message(1, "echo", "hi");
        assert_eq!(dismiss_delay(&echo), ms(4000));
        echo.typed = true;
        assert_eq!(dismiss_delay(&echo), None);
        // A typed command's error times out, unless it's several lines.
        let mut error = message(1, "emsg", "E492");
        error.typed = true;
        assert_eq!(dismiss_delay(&error), ms(8000));
        let mut long = message(1, "emsg", "E5108\ntraceback");
        long.typed = true;
        assert_eq!(dismiss_delay(&long), None);
    }

    #[test]
    fn each_message_gets_one_timer() {
        let mut messages = Messages::default();
        let shown = vec![
            message(1, "", "one"),
            message(2, "confirm", "Save?"),
            message(3, "emsg", "E37"),
        ];
        assert_eq!(
            messages.new_timers(&shown),
            vec![
                (1, Duration::from_millis(4000)),
                (3, Duration::from_millis(8000))
            ]
        );
        assert_eq!(messages.new_timers(&shown), vec![]);
        // A new message gets one; the others still have theirs.
        let mut more = shown.clone();
        more.push(message(4, "", "four"));
        assert_eq!(
            messages.new_timers(&more),
            vec![(4, Duration::from_millis(4000))]
        );
        // One that went (cleared by Neovim) and comes back gets a new one.
        messages.new_timers(&more[1..]);
        assert_eq!(
            messages.new_timers(&more),
            vec![(1, Duration::from_millis(4000))]
        );
    }

    #[test]
    fn reattaching_forgets_the_timers() {
        let mut messages = Messages::default();
        let shown = vec![message(1, "", "old Neovim")];
        assert_eq!(messages.new_timers(&shown).len(), 1);
        let hit = (
            Bounds::new(point(px(0.), px(0.)), size(px(10.), px(10.))),
            Some(1),
        );
        messages.set_hits(vec![hit]);
        messages.inset.set(px(30.));
        let inset = messages.inset();

        messages.reset();
        // The new Neovim's serials start over.
        let shown = vec![message(1, "", "new Neovim")];
        assert_eq!(messages.new_timers(&shown).len(), 1);
        // A click on the old panels hits nothing.
        assert!(messages.hits.is_empty());
        let mut ui = UiState::new();
        ui.messages = vec![message(1, "", "new Neovim")];
        assert_eq!(messages.click(point(px(5.), px(5.)), &mut ui), None);
        assert_eq!(ui.messages.len(), 1);
        // The inset stays, and the workspace's handle still works.
        inset.set(px(40.));
        assert_eq!(messages.inset().get(), px(40.));
    }

    #[test]
    fn clicking_a_message_dismisses_it() {
        let mut ui = UiState::new();
        ui.messages = vec![
            message(1, "", "one"),
            message(2, "confirm", "Save?"),
            message(3, "", "three"),
        ];
        let at = |y: f32| Bounds::new(point(px(0.), px(y)), size(px(100.), px(20.)));
        let mut messages = Messages::default();
        messages.set_hits(vec![
            (at(0.), Some(1)),
            (at(30.), Some(2)),
            (at(60.), None),
            (at(60.), Some(3)),
        ]);
        let click = |messages: &Messages, ui: &mut UiState, y: f32| {
            messages.click(point(px(50.), px(y)), ui)
        };

        // Off the panels: the click goes on to the grid.
        assert_eq!(click(&messages, &mut ui, 25.), None);
        assert_eq!(click(&messages, &mut ui, 200.), None);
        // A prompt stays, and so does a message under the hint, which is
        // found first; neither click goes further.
        assert_eq!(click(&messages, &mut ui, 40.), Some(false));
        assert_eq!(click(&messages, &mut ui, 70.), Some(false));
        assert_eq!(ui.messages.len(), 3);
        // A message goes; its panel is still there until the next frame,
        // and takes the click.
        assert_eq!(click(&messages, &mut ui, 10.), Some(true));
        assert_eq!(click(&messages, &mut ui, 10.), Some(false));
        let serials: Vec<_> = ui.messages.iter().map(|m| m.serial).collect();
        assert_eq!(serials, vec![2, 3]);
    }

    #[test]
    fn answers_a_prompt_after_errors_once() {
        let mut ui = UiState::new();
        ui.cmdlines.insert(
            1,
            Cmdline {
                prompt: "Press any key to continue".into(),
                ..Default::default()
            },
        );
        ui.messages = vec![message(1, "emsg", "E37"), message(2, "emsg", "E162")];
        let mut messages = Messages::default();
        assert!(messages.answer_error_prompt(&ui));
        assert!(!messages.answer_error_prompt(&ui));
        // A new error with the prompt still up: answer again.
        ui.messages.push(message(3, "emsg", "E37"));
        assert!(messages.answer_error_prompt(&ui));
        // The search count doesn't count.
        ui.messages.push(message(4, "search_count", "[1/2]"));
        ui.messages.push(message(5, "emsg", "E37"));
        assert!(messages.answer_error_prompt(&ui));

        // Output to read: leave it.
        let mut messages = Messages::default();
        ui.messages.push(message(6, "", "output"));
        assert!(!messages.answer_error_prompt(&ui));
        ui.messages.pop();
        // No messages, or another prompt: leave it.
        let errors = std::mem::take(&mut ui.messages);
        assert!(!messages.answer_error_prompt(&ui));
        ui.messages = errors;
        let cmdline = ui.cmdlines.get_mut(&1).unwrap();
        cmdline.firstc = ":".into();
        assert!(!messages.answer_error_prompt(&ui));
        let cmdline = ui.cmdlines.get_mut(&1).unwrap();
        cmdline.firstc.clear();
        cmdline.prompt = "Name: ".into();
        assert!(!messages.answer_error_prompt(&ui));
        // Back to the prompt: these errors weren't answered yet.
        ui.cmdlines.get_mut(&1).unwrap().prompt = "Press any key".into();
        assert!(messages.answer_error_prompt(&ui));
    }

    #[test]
    fn reattaching_answers_the_new_prompt() {
        let mut ui = UiState::new();
        ui.cmdlines.insert(
            1,
            Cmdline {
                prompt: "Press any key to continue".into(),
                ..Default::default()
            },
        );
        ui.messages = vec![message(1, "emsg", "E37"), message(2, "emsg", "E162")];
        let mut messages = Messages::default();
        assert!(messages.answer_error_prompt(&ui));
        assert!(!messages.answer_error_prompt(&ui));

        messages.reset();
        // The new Neovim's serials start over, and its prompt has the same
        // newest serial as the one answered before.
        assert!(messages.answer_error_prompt(&ui));
    }

    #[test]
    fn history_panel_scroll_keys() {
        let key = |k: &str, control, shift| gpui::Keystroke {
            modifiers: gpui::Modifiers {
                control,
                shift,
                ..Default::default()
            },
            key: k.into(),
            key_char: None,
        };
        let cut = HistoryRange {
            max_scroll: 46,
            page: 20,
        };
        assert_eq!(history_scroll_key(&key("j", false, false), cut), Some(1));
        assert_eq!(history_scroll_key(&key("k", false, false), cut), Some(-1));
        assert_eq!(history_scroll_key(&key("d", true, false), cut), Some(10));
        assert_eq!(history_scroll_key(&key("u", true, false), cut), Some(-10));
        let one = HistoryRange {
            max_scroll: 46,
            page: 1,
        };
        assert_eq!(history_scroll_key(&key("d", true, false), one), Some(1));
        // Anything else closes it: `J`, Ctrl+J, plain `d`, Escape.
        assert_eq!(history_scroll_key(&key("j", false, true), cut), None);
        assert_eq!(history_scroll_key(&key("j", true, false), cut), None);
        assert_eq!(history_scroll_key(&key("d", false, false), cut), None);
        assert_eq!(history_scroll_key(&key("escape", false, false), cut), None);
        // A panel that fits doesn't scroll: `j` closes it and moves the
        // cursor, as before. So does one not drawn yet.
        let fits = HistoryRange {
            max_scroll: 0,
            page: 5,
        };
        for (k, control) in [("j", false), ("k", false), ("d", true), ("u", true)] {
            assert_eq!(history_scroll_key(&key(k, control, false), fits), None);
        }
        assert_eq!(
            history_scroll_key(&key("j", false, false), HistoryRange::default()),
            None
        );
    }
}
