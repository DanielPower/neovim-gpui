//! A log: lines of a process's output, appended as it streams, with ANSI
//! colours. Behind `gui.log{}` (see `gui.log_model()` in the Lua runtime).
//!
//! The text is parsed here as it arrives: SGR escapes (`\x1b[31m`) become
//! styles, a carriage return starts its line again (progress bars), and
//! other escapes (cursor movement, titles) are dropped. Only the last
//! `max_lines` lines are kept.

use std::collections::VecDeque;

/// A colour a program asked for: one of the 256 indexed colours (0-15 are
/// the terminal's palette) or an RGB value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnsiColor {
    Index(u8),
    Rgb(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogStyle {
    pub fg: Option<AnsiColor>,
    pub bg: Option<AnsiColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LogSpan {
    pub text: String,
    pub style: LogStyle,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LogLine {
    pub spans: Vec<LogSpan>,
}

impl LogLine {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn len_chars(&self) -> usize {
        self.spans.iter().map(|s| s.text.chars().count()).sum()
    }

    fn push(&mut self, c: char, style: LogStyle) {
        match self.spans.last_mut() {
            Some(last) if last.style == style => last.text.push(c),
            _ => self.spans.push(LogSpan {
                text: c.to_string(),
                style,
            }),
        }
    }

    fn pop(&mut self) {
        if let Some(last) = self.spans.last_mut() {
            last.text.pop();
            if last.text.is_empty() {
                self.spans.pop();
            }
        }
    }
}

/// The lines kept by default.
pub const DEFAULT_MAX_LINES: usize = 10_000;

#[derive(Debug, Clone)]
pub struct LogModel {
    lines: VecDeque<LogLine>,
    /// The last line hasn't ended yet.
    open: bool,
    style: LogStyle,
    /// The start of an escape sequence cut off at the end of an append.
    pending: String,
    /// A carriage return was the last thing seen: the next character
    /// starts the line again, unless it's a newline.
    cr: bool,
    pub max_lines: usize,
    /// Lines dropped from the top so far.
    pub dropped: u64,
    /// Bumped on every change, so views know to redraw.
    pub version: u64,
}

impl Default for LogModel {
    fn default() -> Self {
        LogModel {
            lines: VecDeque::new(),
            open: false,
            style: LogStyle::default(),
            pending: String::new(),
            cr: false,
            max_lines: DEFAULT_MAX_LINES,
            dropped: 0,
            version: 0,
        }
    }
}

impl LogModel {
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line(&self, ix: usize) -> Option<&LogLine> {
        self.lines.get(ix)
    }

    pub fn lines(&self) -> impl Iterator<Item = &LogLine> {
        self.lines.iter()
    }

    pub fn clear(&mut self) {
        let max = self.max_lines;
        *self = LogModel {
            max_lines: max,
            version: self.version + 1,
            ..LogModel::default()
        };
    }

    pub fn set_max_lines(&mut self, max: usize) {
        self.max_lines = max;
        self.trim();
        self.version += 1;
    }

    fn trim(&mut self) {
        if self.max_lines == 0 {
            return;
        }
        while self.lines.len() > self.max_lines {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }

    fn current(&mut self) -> &mut LogLine {
        if !self.open {
            self.lines.push_back(LogLine::default());
            self.open = true;
        }
        self.lines.back_mut().expect("just pushed")
    }

    fn put(&mut self, c: char) {
        if std::mem::take(&mut self.cr) {
            // A carriage return then text: the line starts again.
            *self.current() = LogLine::default();
        }
        let style = self.style;
        self.current().push(c, style);
    }

    fn newline(&mut self) {
        self.cr = false;
        self.current();
        self.open = false;
    }

    /// Add output.
    pub fn append(&mut self, text: &str) {
        self.version += 1;
        let mut input = std::mem::take(&mut self.pending);
        input.push_str(text);
        let mut chars = input.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            match c {
                '\x1b' => {
                    let rest = &input[at..];
                    match escape_len(rest) {
                        Some(len) => {
                            self.escape(&rest[..len]);
                            // Skip the rest of the sequence.
                            while chars.peek().is_some_and(|(i, _)| *i < at + len) {
                                chars.next();
                            }
                        }
                        None => {
                            // Cut off: finish it with the next append.
                            self.pending = rest.to_string();
                            break;
                        }
                    }
                }
                '\n' => self.newline(),
                '\r' => self.cr = true,
                '\t' => {
                    let col = if self.open {
                        self.lines.back().map_or(0, LogLine::len_chars)
                    } else {
                        0
                    };
                    for _ in 0..(8 - col % 8) {
                        self.put(' ');
                    }
                }
                '\x08' => {
                    if self.open {
                        self.current().pop();
                    }
                }
                c if (c as u32) < 0x20 || c == '\x7f' => {}
                c => self.put(c),
            }
        }
        self.trim();
    }

    /// Act on a complete escape sequence.
    fn escape(&mut self, seq: &str) {
        let Some(body) = seq.strip_prefix("\x1b[") else {
            return; // OSC, charset selection, ...: nothing to draw
        };
        let Some(last) = body.chars().last() else {
            return;
        };
        let params = &body[..body.len() - last.len_utf8()];
        match last {
            'm' => self.sgr(params),
            // Erase the line (2K), e.g. before redrawing a progress bar.
            'K' if params == "2" && self.open => *self.current() = LogLine::default(),
            _ => {}
        }
    }

    fn sgr(&mut self, params: &str) {
        let codes: Vec<u32> = if params.is_empty() {
            vec![0]
        } else {
            params
                .split([';', ':'])
                .map(|p| p.parse().unwrap_or(0))
                .collect()
        };
        let s = &mut self.style;
        let mut i = 0;
        while i < codes.len() {
            let code = codes[i];
            match code {
                0 => *s = LogStyle::default(),
                1 => s.bold = true,
                2 => s.dim = true,
                3 => s.italic = true,
                4 => s.underline = true,
                7 => s.inverse = true,
                9 => s.strikethrough = true,
                21 | 22 => {
                    s.bold = false;
                    s.dim = false;
                }
                23 => s.italic = false,
                24 => s.underline = false,
                27 => s.inverse = false,
                29 => s.strikethrough = false,
                30..=37 => s.fg = Some(AnsiColor::Index((code - 30) as u8)),
                39 => s.fg = None,
                40..=47 => s.bg = Some(AnsiColor::Index((code - 40) as u8)),
                49 => s.bg = None,
                90..=97 => s.fg = Some(AnsiColor::Index((code - 90 + 8) as u8)),
                100..=107 => s.bg = Some(AnsiColor::Index((code - 100 + 8) as u8)),
                38 | 48 => {
                    let color = match codes.get(i + 1) {
                        Some(5) => {
                            let c = codes
                                .get(i + 2)
                                .map(|&n| AnsiColor::Index(n.min(255) as u8));
                            i += 2;
                            c
                        }
                        Some(2) => {
                            let rgb = |k: usize| codes.get(i + k).copied().unwrap_or(0).min(255);
                            let c = AnsiColor::Rgb((rgb(2) << 16) | (rgb(3) << 8) | rgb(4));
                            i += 4;
                            Some(c)
                        }
                        _ => None,
                    };
                    if code == 38 {
                        s.fg = color;
                    } else {
                        s.bg = color;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// The length in bytes of the escape sequence at the start of `s`, or
/// `None` if it's cut off.
fn escape_len(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    match bytes.get(1)? {
        // CSI: parameters, then a final byte in @..~.
        b'[' => bytes[2..]
            .iter()
            .position(|b| (0x40..=0x7e).contains(b))
            .map(|p| p + 3),
        // OSC: ends with BEL or ESC \.
        b']' => {
            let rest = &bytes[2..];
            for (i, b) in rest.iter().enumerate() {
                if *b == 0x07 {
                    return Some(i + 3);
                }
                if *b == 0x1b {
                    return rest.get(i + 1).map(|_| i + 4);
                }
            }
            None
        }
        // Charset selection and the like: ESC, an intermediate, a final.
        b'(' | b')' | b'#' | b'%' => bytes.get(2).map(|_| 3),
        // Two-character sequences (ESC =, ESC 7, ...). The character after
        // ESC may be multi-byte if the input is odd.
        _ => Some(1 + s[1..].chars().next()?.len_utf8()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(m: &LogModel) -> Vec<String> {
        m.lines().map(LogLine::text).collect()
    }

    #[test]
    fn lines_split_and_continue_across_appends() {
        let mut m = LogModel::default();
        m.append("one\ntw");
        m.append("o\nthree");
        assert_eq!(texts(&m), ["one", "two", "three"]);
        m.append("\n");
        assert_eq!(texts(&m), ["one", "two", "three"]);
        m.append("four\r\nfive\n");
        assert_eq!(texts(&m), ["one", "two", "three", "four", "five"]);
    }

    #[test]
    fn colours_and_resets() {
        let mut m = LogModel::default();
        m.append("\x1b[1;31merror\x1b[0m: bad \x1b[38;5;208mx\x1b[38;2;1;2;3my\x1b[39mz\n");
        let line = m.line(0).unwrap();
        assert_eq!(line.text(), "error: bad xyz");
        assert_eq!(line.spans[0].text, "error");
        assert!(line.spans[0].style.bold);
        assert_eq!(line.spans[0].style.fg, Some(AnsiColor::Index(1)));
        assert_eq!(line.spans[1].style, LogStyle::default());
        assert_eq!(line.spans[2].style.fg, Some(AnsiColor::Index(208)));
        assert_eq!(line.spans[3].style.fg, Some(AnsiColor::Rgb(0x010203)));
        assert_eq!(line.spans[4].style.fg, None);
    }

    #[test]
    fn an_escape_cut_off_between_appends_still_works() {
        let mut m = LogModel::default();
        m.append("a\x1b[3");
        m.append("2mb\x1b]0;title\x07c\n");
        let line = m.line(0).unwrap();
        assert_eq!(line.text(), "abc");
        assert_eq!(line.spans[1].style.fg, Some(AnsiColor::Index(2)));
    }

    #[test]
    fn carriage_returns_redraw_the_line() {
        let mut m = LogModel::default();
        m.append("Building [=  ]\r");
        m.append("Building [== ]\rBuilding [===]\n");
        m.append("done\x1b[2Kok\n");
        assert_eq!(texts(&m), ["Building [===]", "ok"]);
    }

    #[test]
    fn keeps_the_last_max_lines() {
        let mut m = LogModel {
            max_lines: 3,
            ..Default::default()
        };
        for i in 0..10 {
            m.append(&format!("{i}\n"));
        }
        assert_eq!(texts(&m), ["7", "8", "9"]);
        assert_eq!(m.dropped, 7);
        m.set_max_lines(1);
        assert_eq!(texts(&m), ["9"]);
        m.clear();
        assert!(m.is_empty());
        assert_eq!(m.max_lines, 1);
    }

    #[test]
    fn tabs_backspaces_and_controls() {
        let mut m = LogModel::default();
        m.append("a\tb\x07\nxy\x08z\n");
        assert_eq!(texts(&m), ["a       b", "xz"]);
    }
}
