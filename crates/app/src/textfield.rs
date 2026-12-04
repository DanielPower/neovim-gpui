//! A text field for widgets (`gui.input`): typing, IME, selection with the
//! mouse and keyboard, clipboard, and, when multiline, wrapping and Enter to
//! submit (Shift+Enter for a new line).
//!
//! Keys are handled here rather than through actions and key bindings, so
//! the field works in a dock without contexts of its own. Plain characters
//! are left to the platform's input handler, which also does IME.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, GlobalElementId, Hsla, KeyDownEvent, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Style,
    TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, div, fill, point, prelude::*, px,
    relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::Chrome;

/// What the field tells its owner.
pub enum FieldEvent {
    Changed(String),
    Submitted(String),
    /// Escape: the user is done with the field.
    Cancelled,
}

impl EventEmitter<FieldEvent> for TextField {}

/// One line of the text (between newlines), shaped and wrapped.
struct LaidLine {
    /// Where the line starts in the text.
    start: usize,
    /// Its top, from the field's top.
    y: Pixels,
    line: WrappedLine,
}

pub struct TextField {
    pub focus_handle: FocusHandle,
    pub text: String,
    pub placeholder: SharedString,
    pub multiline: bool,
    pub chrome: Chrome,
    /// Drawn without its own edge and background, inside something that
    /// has them (the quick pick).
    pub bare: bool,
    /// The `value` a plugin last gave, so a new one replaces the text but
    /// re-renders with the same value don't.
    pub last_value: Option<String>,
    /// The font typed text is set in, when it isn't the UI font: the
    /// editor's, for keys and code (`gui.input{ mono = true }`). The
    /// placeholder stays in the UI font.
    pub font: Option<gpui::Font>,
    /// Empty the field when it's submitted (the default; `clear_on_submit
    /// = false` keeps the text, for an editor that saves on Enter).
    pub clear_on_submit: bool,
    /// Let Ctrl chords it doesn't use go on to what it's in (a widget's
    /// field: to the widget's keys) instead of stopping them.
    pub pass_chords: bool,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    selecting: bool,
    /// The last layout, for mouse and IME positions.
    lines: Rc<Vec<LaidLine>>,
    bounds: Option<Bounds<Pixels>>,
    line_height: Pixels,
    /// The x a run of Up/Down presses keeps to.
    goal_x: Option<Pixels>,
    /// Earlier entries, oldest first (`gui.input{ history }`), that Up and
    /// Down walk in a one-line field; which one shows, and what was typed
    /// before Up was first pressed.
    history: Vec<String>,
    history_at: Option<usize>,
    draft: String,
}

impl TextField {
    pub fn new(multiline: bool, chrome: Chrome, cx: &mut Context<Self>) -> Self {
        TextField {
            focus_handle: cx.focus_handle(),
            text: String::new(),
            placeholder: SharedString::default(),
            multiline,
            chrome,
            bare: false,
            last_value: None,
            font: None,
            clear_on_submit: true,
            pass_chords: false,
            selected: 0..0,
            reversed: false,
            marked: None,
            selecting: false,
            lines: Rc::default(),
            bounds: None,
            line_height: px(16.),
            goal_x: None,
            history: Vec::new(),
            history_at: None,
            draft: String::new(),
        }
    }

    /// Select all the text, so typing replaces it.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = 0..self.text.len();
        self.reversed = false;
        cx.notify();
    }

    /// The entries Up and Down walk. A new list stops a walk in progress.
    pub fn set_history(&mut self, history: Vec<String>) {
        if history != self.history {
            self.history = history;
            self.history_at = None;
        }
    }

    /// Up (`back`) or Down in the history: returns whether it moved. Down
    /// past the newest entry brings back what was typed.
    fn walk_history(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        if self.multiline || self.history.is_empty() {
            return false;
        }
        let next = match (self.history_at, back) {
            (None, true) => {
                self.draft = self.text.clone();
                Some(self.history.len() - 1)
            }
            (None, false) => return false,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) => (i + 1 < self.history.len()).then_some(i + 1),
        };
        let text = match next {
            Some(i) => self.history[i].clone(),
            None => std::mem::take(&mut self.draft),
        };
        self.set_text(text.clone(), cx);
        self.history_at = next;
        cx.emit(FieldEvent::Changed(text));
        true
    }

    /// Replace the text, cursor at the end, without telling the owner.
    pub fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if !self.multiline {
            self.text = text.replace('\n', " ");
        } else {
            self.text = text;
        }
        let end = self.text.len();
        self.selected = end..end;
        self.reversed = false;
        self.marked = None;
        cx.notify();
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        cx.notify();
    }

    fn move_or_select(&mut self, offset: usize, select: bool, cx: &mut Context<Self>) {
        if select {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .rev()
            .find_map(|(i, _)| (i < offset).then_some(i))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .find_map(|(i, _)| (i > offset).then_some(i))
            .unwrap_or(self.text.len())
    }

    fn prev_word(&self, offset: usize) -> usize {
        self.text
            .unicode_word_indices()
            .rev()
            .find_map(|(i, _)| (i < offset).then_some(i))
            .unwrap_or(0)
    }

    fn next_word(&self, offset: usize) -> usize {
        self.text
            .unicode_word_indices()
            .find_map(|(i, w)| (i + w.len() > offset).then_some(i + w.len()))
            .unwrap_or(self.text.len())
    }

    fn line_start(&self, offset: usize) -> usize {
        self.text[..offset].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |i| offset + i)
    }

    /// Replace the selection (or `range`) with `new`, and tell the owner.
    fn insert(&mut self, range: Option<Range<usize>>, new: &str, cx: &mut Context<Self>) {
        let new = if self.multiline {
            new.to_string()
        } else {
            new.replace('\n', " ")
        };
        let range = range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone());
        self.text.replace_range(range.clone(), &new);
        self.history_at = None;
        let at = range.start + new.len();
        self.selected = at..at;
        self.reversed = false;
        self.marked = None;
        self.goal_x = None;
        cx.emit(FieldEvent::Changed(self.text.clone()));
        cx.notify();
    }

    fn selected_text(&self) -> Option<String> {
        (!self.selected.is_empty()).then(|| self.text[self.selected.clone()].to_string())
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        self.history_at = None;
        if !self.clear_on_submit {
            self.marked = None;
            cx.emit(FieldEvent::Submitted(self.text.clone()));
            cx.notify();
            return;
        }
        let text = std::mem::take(&mut self.text);
        self.selected = 0..0;
        self.reversed = false;
        self.marked = None;
        cx.emit(FieldEvent::Submitted(text));
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let m = k.modifiers;
        let shift = m.shift;
        // Word moves: Option on macOS, Ctrl elsewhere.
        let word = if cfg!(target_os = "macos") {
            m.alt
        } else {
            m.control
        };
        let sec = m.secondary(cx);
        let cursor = self.cursor();
        let handled = match k.key.as_str() {
            "left" => {
                let to = if m.platform {
                    self.line_start(cursor)
                } else if word {
                    self.prev_word(cursor)
                } else if !shift && !self.selected.is_empty() {
                    self.selected.start
                } else {
                    self.prev_boundary(cursor)
                };
                self.move_or_select(to, shift, cx);
                true
            }
            "right" => {
                let to = if m.platform {
                    self.line_end(cursor)
                } else if word {
                    self.next_word(cursor)
                } else if !shift && !self.selected.is_empty() {
                    self.selected.end
                } else {
                    self.next_boundary(cursor)
                };
                self.move_or_select(to, shift, cx);
                true
            }
            "up" | "down" if self.walk_history(k.key == "up", cx) => {
                return cx.stop_propagation();
            }
            "up" | "down" if self.multiline => {
                let down = k.key == "down";
                match self.vertical(cursor, down) {
                    Some(to) => self.move_or_select(to, shift, cx),
                    // Past the first or last line: to the start or end.
                    None => self.move_or_select(if down { self.text.len() } else { 0 }, shift, cx),
                }
                return cx.stop_propagation();
            }
            "home" => {
                self.move_or_select(self.line_start(cursor), shift, cx);
                true
            }
            "end" => {
                self.move_or_select(self.line_end(cursor), shift, cx);
                true
            }
            "backspace" => {
                let from = if m.platform {
                    self.line_start(cursor)
                } else if word {
                    self.prev_word(cursor)
                } else {
                    self.prev_boundary(cursor)
                };
                self.delete_back(from, cx);
                true
            }
            "delete" => {
                if self.selected.is_empty() {
                    let to = if word {
                        self.next_word(cursor)
                    } else {
                        self.next_boundary(cursor)
                    };
                    self.selected = cursor..to;
                }
                if !self.selected.is_empty() {
                    self.insert(None, "", cx);
                }
                true
            }
            "enter" => {
                if self.multiline && (shift || m.alt) {
                    self.insert(None, "\n", cx);
                } else if !m.modified() || sec {
                    self.submit(cx);
                }
                true
            }
            "escape" => {
                if self.selected.is_empty() {
                    cx.emit(FieldEvent::Cancelled);
                } else {
                    self.move_to(cursor, cx);
                }
                true
            }
            "a" if sec => {
                self.select_all(cx);
                true
            }
            "c" | "x" if sec => {
                if let Some(text) = self.selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    if k.key == "x" {
                        self.insert(None, "", cx);
                    }
                }
                true
            }
            "v" if sec => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    self.insert(None, &text, cx);
                }
                true
            }
            // Emacs-style line keys, as in macOS text fields and shells.
            "u" if m.control && !m.platform => {
                let start = self.line_start(cursor);
                self.selected = start..cursor;
                self.insert(None, "", cx);
                true
            }
            // Backspace, as in insert mode, the command line and terminals.
            "h" if m.control && !m.platform && !m.alt => {
                self.delete_back(self.prev_boundary(cursor), cx);
                true
            }
            "w" if m.control && !m.platform => {
                let start = self.prev_word(cursor);
                self.selected = start..cursor;
                self.insert(None, "", cx);
                true
            }
            // Typed text comes through the input handler. App shortcuts
            // (Cmd+B) go on to the workspace, which hands them to Neovim;
            // With `pass_chords`, Ctrl chords the field doesn't use go on
            // to its dock, for the widget's and its buttons' keys (the dock
            // stops the rest); other chords stop here.
            _ => ((m.control && !self.pass_chords) || m.platform) && !crate::input::is_shortcut(k),
        };
        if handled {
            self.goal_x = None;
            cx.stop_propagation();
        }
        let _ = window;
    }

    /// Delete the selection, or with none, from `from` to the cursor.
    fn delete_back(&mut self, from: usize, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.selected = from..self.cursor();
        }
        if !self.selected.is_empty() {
            self.insert(None, "", cx);
        }
    }

    /// The offset a line up or down from `offset`, keeping to the column.
    fn vertical(&mut self, offset: usize, down: bool) -> Option<usize> {
        let pos = self.position_of(offset)?;
        let x = *self.goal_x.get_or_insert(pos.x);
        let y = if down {
            pos.y + self.line_height * 1.5
        } else {
            pos.y - self.line_height * 0.5
        };
        let total = self
            .lines
            .last()
            .map(|l| l.y + l.line.size(self.line_height).height)?;
        if y < px(0.) || y >= total {
            return None;
        }
        let goal = self.goal_x;
        let to = self.offset_at(point(x, y));
        self.goal_x = goal;
        Some(to)
    }

    /// Where an offset is drawn, from the field's top-left.
    fn position_of(&self, offset: usize) -> Option<Point<Pixels>> {
        let l = self
            .lines
            .iter()
            .rev()
            .find(|l| l.start <= offset && offset <= l.start + l.line.len())?;
        let p = l
            .line
            .position_for_index(offset - l.start, self.line_height)?;
        Some(point(p.x, l.y + p.y))
    }

    /// The offset nearest a point from the field's top-left.
    fn offset_at(&self, p: Point<Pixels>) -> usize {
        if self.text.is_empty() {
            return 0;
        }
        let Some(l) = self
            .lines
            .iter()
            .rev()
            .find(|l| l.y <= p.y)
            .or(self.lines.first())
        else {
            return 0;
        };
        let local = point(p.x.max(px(0.)), (p.y - l.y).max(px(0.)));
        let i = match l.line.closest_index_for_position(local, self.line_height) {
            Ok(i) | Err(i) => i,
        };
        (l.start + i).min(self.text.len())
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.focus_handle.focus(window, cx);
        let Some(bounds) = self.bounds else { return };
        let at = self.offset_at(e.position - bounds.origin);
        if e.click_count >= 2 {
            // Select the word under the pointer.
            let start = self.prev_word(self.next_boundary(at).min(self.text.len()));
            let end = self.next_word(start);
            self.selected = start..end;
            self.reversed = false;
            cx.notify();
            return;
        }
        self.selecting = true;
        self.move_or_select(at, e.modifiers.shift, cx);
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting
            && let Some(bounds) = self.bounds
        {
            let at = self.offset_at(e.position - bounds.origin);
            self.select_to(at, cx);
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn utf16_to_utf8(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for c in self.text.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += c.len_utf16();
            utf8 += c.len_utf8();
        }
        utf8
    }

    fn utf8_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())]
            .chars()
            .map(char::len_utf16)
            .sum()
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_to_utf8(r.start)..self.utf16_to_utf8(r.end)
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.utf8_to_utf16(r.start)..self.utf8_to_utf16(r.end)
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.range_from_utf16(&range);
        self.reversed = false;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.utf8_to_utf16(self.text.len()))
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range.map(|r| self.range_from_utf16(&r));
        self.insert(range, text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        new_selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone());
        self.text.replace_range(range.clone(), text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        let start16 = self.utf8_to_utf16(range.start);
        let len16 = text.encode_utf16().count();
        self.selected = match new_selected {
            Some(s) => {
                self.range_from_utf16(&(start16 + s.start.min(len16)..start16 + s.end.min(len16)))
            }
            None => {
                let end = range.start + text.len();
                end..end
            }
        };
        self.reversed = false;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range);
        let p = self.position_of(range.start)?;
        Some(Bounds::new(
            bounds.origin + p,
            size(px(2.), self.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.bounds?;
        Some(self.utf8_to_utf16(self.offset_at(p - bounds.origin)))
    }
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let chrome = self.chrome;
        let focused = self.focus_handle.is_focused(window);
        div()
            .id("text-field")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .cursor(CursorStyle::IBeam)
            .w_full()
            .text_color(chrome.panel_fg)
            .when(!self.bare, |d| frame(d, chrome, border(chrome, focused)))
            .when(self.multiline, |d| d.max_h(px(240.)).overflow_y_scroll())
            .child(TextElement {
                field: cx.entity(),
                focused,
            })
    }
}

/// A text field's edge: `accent` while it has the keyboard.
pub fn border(chrome: Chrome, focused: bool) -> Hsla {
    if focused {
        chrome.accent
    } else {
        chrome.border_strong
    }
}

/// A text field's padding, edge and background, for a field and for
/// something drawn as one around a `bare` field (the dock's find field).
pub fn frame<E: Styled>(d: E, chrome: Chrome, border: Hsla) -> E {
    d.px(px(10.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(chrome.raised_bg)
}

/// Draws the text, selection and cursor, and takes the platform's text
/// input while the field has focus.
struct TextElement {
    field: Entity<TextField>,
    focused: bool,
}

/// The width of the text cursor's bar.
const CURSOR_WIDTH: Pixels = px(2.);

struct Prepaint {
    selection: Vec<Bounds<Pixels>>,
    cursor: Option<Bounds<Pixels>>,
    /// How far the text is moved right: a placeholder clears the cursor
    /// bar in front of it.
    text_x: Pixels,
}

/// Shape the text (or the placeholder) at a width.
#[allow(clippy::too_many_arguments)]
fn layout(
    text: &str,
    placeholder: bool,
    color: Hsla,
    marked: Option<Range<usize>>,
    width: Option<Pixels>,
    font: Option<&gpui::Font>,
    window: &mut Window,
) -> (Vec<LaidLine>, Pixels) {
    let style = window.text_style();
    let font = match font {
        Some(f) if !placeholder => f.clone(),
        _ => style.font(),
    };
    let font_size = style.font_size.to_pixels(window.rem_size());
    let line_height = window.line_height();
    let mut lines = Vec::new();
    let mut y = px(0.);
    let mut start = 0;
    for piece in text.split('\n') {
        let base = TextRun {
            len: piece.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // Underline the IME's marked text.
        let runs = match &marked {
            Some(m) if !placeholder && m.start < start + piece.len() && m.end > start => {
                let a = m.start.max(start) - start;
                let b = m.end.min(start + piece.len()) - start;
                vec![
                    TextRun {
                        len: a,
                        ..base.clone()
                    },
                    TextRun {
                        len: b - a,
                        underline: Some(UnderlineStyle {
                            color: Some(color),
                            thickness: px(1.),
                            wavy: false,
                        }),
                        ..base.clone()
                    },
                    TextRun {
                        len: piece.len() - b,
                        ..base
                    },
                ]
            }
            _ => vec![base],
        };
        let shaped = window
            .text_system()
            .shape_text(
                SharedString::from(piece.to_string()),
                font_size,
                &runs,
                width,
                None,
            )
            .ok()
            .and_then(|mut v| (!v.is_empty()).then(|| v.remove(0)))
            .unwrap_or_default();
        let height = shaped.size(line_height).height;
        lines.push(LaidLine {
            start,
            y,
            line: shaped,
        });
        y += height;
        start += piece.len() + 1;
    }
    (lines, y.max(line_height))
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let field = self.field.read(cx);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        if !field.multiline {
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        }
        // An empty field is as tall as its placeholder.
        let placeholder = field.text.is_empty();
        let text = if placeholder {
            field.placeholder.to_string()
        } else {
            field.text.clone()
        };
        let entity = self.field.clone();
        let id = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
            let field = entity.read(cx);
            let (color, font) = (field.chrome.panel_fg, field.font.clone());
            let (_, height) = layout(
                &text,
                placeholder,
                color,
                None,
                width,
                font.as_ref(),
                window,
            );
            size(width.unwrap_or(px(0.)), height)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let field = self.field.read(cx);
        let placeholder = field.text.is_empty();
        let (text, color) = if placeholder {
            (field.placeholder.to_string(), field.chrome.muted)
        } else {
            (field.text.clone(), field.chrome.panel_fg)
        };
        let wrap = field.multiline.then_some(bounds.size.width);
        let marked = field.marked.clone();
        let font = field.font.clone();
        let (lines, _) = layout(
            &text,
            placeholder,
            color,
            marked,
            wrap,
            font.as_ref(),
            window,
        );
        let line_height = window.line_height();
        let selected = field.selected.clone();
        let cursor = field.cursor();
        let accent = field.chrome.accent;
        let _ = accent;
        self.field.update(cx, |f, _| {
            f.lines = Rc::new(lines);
            f.bounds = Some(bounds);
            f.line_height = line_height;
        });
        let field = self.field.read(cx);
        let mut selection = Vec::new();
        if !placeholder && !selected.is_empty() {
            // A rectangle per visual row the selection covers.
            for l in field.lines.iter() {
                let end = l.start + l.line.len();
                if selected.end < l.start || selected.start > end {
                    continue;
                }
                let a = selected.start.max(l.start) - l.start;
                let b = selected.end.min(end) - l.start;
                let (Some(pa), Some(pb)) = (
                    l.line.position_for_index(a, line_height),
                    l.line.position_for_index(b, line_height),
                ) else {
                    continue;
                };
                let width = l.line.width().max(px(4.));
                let mut y = pa.y;
                while y <= pb.y {
                    let x0 = if y == pa.y { pa.x } else { px(0.) };
                    let x1 = if y == pb.y { pb.x } else { width };
                    // An empty line in the selection still shows.
                    let x1 = if x1 <= x0 { x0 + px(4.) } else { x1 };
                    selection.push(Bounds::new(
                        bounds.origin + point(x0, l.y + y),
                        size(x1 - x0, line_height),
                    ));
                    y += line_height;
                }
            }
        }
        let cursor = (self.focused && selected.is_empty())
            .then(|| {
                let p = if placeholder {
                    Some(point(px(0.), px(0.)))
                } else {
                    field.position_of(cursor)
                }?;
                Some(Bounds::new(
                    bounds.origin + p,
                    size(CURSOR_WIDTH, line_height),
                ))
            })
            .flatten();
        // Focused or not, so the placeholder doesn't shift as focus comes.
        let text_x = if placeholder {
            CURSOR_WIDTH + px(2.)
        } else {
            px(0.)
        };
        Prepaint {
            selection,
            cursor,
            text_x,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let field = self.field.read(cx);
        let focus = field.focus_handle.clone();
        let chrome = field.chrome;
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        for rect in prepaint.selection.drain(..) {
            window.paint_quad(fill(
                rect,
                Hsla {
                    a: 0.35,
                    ..chrome.accent
                },
            ));
        }
        let line_height = window.line_height();
        let lines = self.field.read(cx).lines.clone();
        for l in lines.iter() {
            l.line
                .paint(
                    bounds.origin + point(prepaint.text_x, l.y),
                    line_height,
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                )
                .ok();
        }
        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(fill(cursor, chrome.accent));
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use nvim_ui::ui::UiState;

    use super::*;

    fn field(cx: &mut TestAppContext, text: &str) -> (Entity<TextField>, VisualTestContext) {
        let (field, cx) = cx.add_window_view(|_, cx| {
            let mut f = TextField::new(false, Chrome::from_ui(&UiState::default()), cx);
            f.set_text(text.into(), cx);
            f
        });
        let mut cx = cx.clone();
        cx.update(|window, cx| field.read(cx).focus_handle.clone().focus(window, cx));
        (field, cx)
    }

    #[gpui::test]
    fn ctrl_h_deletes_the_character_before_the_cursor(cx: &mut TestAppContext) {
        let (field, mut cx) = field(cx, "foo bar");
        cx.simulate_keystrokes("ctrl-h");
        assert_eq!(field.read_with(&cx, |f, _| f.text.clone()), "foo ba");
        cx.simulate_keystrokes("ctrl-h ctrl-h ctrl-h");
        assert_eq!(field.read_with(&cx, |f, _| f.text.clone()), "foo");
    }

    #[gpui::test]
    fn ctrl_h_deletes_the_selection(cx: &mut TestAppContext) {
        let (field, mut cx) = field(cx, "foo bar");
        field.update(&mut cx, |f, _| f.selected = 1..5);
        cx.simulate_keystrokes("ctrl-h");
        assert_eq!(field.read_with(&cx, |f, _| f.text.clone()), "far");
    }
}
