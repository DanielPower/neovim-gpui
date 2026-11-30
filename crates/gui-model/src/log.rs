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
    /// Bumped on every clear, so views can drop selections.
    pub clears: u64,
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
            clears: 0,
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
            clears: self.clears + 1,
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

/// A source location in a line of output: `src/main.rs:42:17`,
/// `--> day07/src/lib.rs:12:5`, `/abs/x.js:10`, or Python's
/// `File "x.py", line 3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLink {
    /// Where it is in the line's text, in bytes.
    pub range: std::ops::Range<usize>,
    /// The path as written.
    pub path: String,
    pub line: u32,
    pub col: Option<u32>,
}

fn is_path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '/' | '\\' | '-' | '~' | '+' | '@')
}

/// Whether `before` ends with a lone letter, as before a drive's colon.
fn is_drive(before: &str) -> bool {
    let mut rev = before.chars().rev();
    rev.next().is_some_and(|c| c.is_ascii_alphabetic())
        && rev.next().is_none_or(|c| !is_path_char(c))
}

/// The digits at the start of `s`, as a number, and how many bytes they
/// take.
fn number(s: &str) -> Option<(u32, usize)> {
    let len = s.bytes().take_while(u8::is_ascii_digit).count();
    let n = s[..len].parse().ok()?;
    Some((n, len))
}

/// The source locations in a line of output, in order.
pub fn links(text: &str) -> Vec<LogLink> {
    let mut out: Vec<LogLink> = Vec::new();
    // Python: File "path", line N
    let mut from = 0;
    while let Some(at) = text[from..].find("File \"") {
        let start = from + at + 6;
        from = start;
        let Some(end) = text[start..].find('"').map(|e| start + e) else {
            break;
        };
        let Some(rest) = text[end..].strip_prefix("\", line ") else {
            continue;
        };
        let Some((line, len)) = number(rest) else {
            continue;
        };
        let stop = end + 8 + len;
        out.push(LogLink {
            range: start - 1..stop,
            path: text[start..end].to_string(),
            line,
            col: None,
        });
        from = stop;
    }
    // path:line[:col]
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b':' || !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
            continue;
        }
        // The path before the colon.
        let mut start = i;
        for (at, c) in text[..i].char_indices().rev() {
            if is_path_char(c) {
                start = at;
            } else if c == ':'
                && at + 1 == start
                && text[start..].starts_with(['\\', '/'])
                && is_drive(&text[..at])
            {
                // A drive letter: C:\src\main.rs.
                start = at - 1;
                break;
            } else {
                break;
            }
        }
        let path = &text[start..i];
        let Some((line, len)) = number(&text[i + 1..]) else {
            i += 1;
            continue;
        };
        let mut stop = i + 1 + len;
        let col = text[stop..]
            .strip_prefix(':')
            .and_then(number)
            .map(|(col, len)| {
                stop += 1 + len;
                col
            });
        let looks_like_path = path.chars().any(char::is_alphabetic)
            && path.contains(['.', '/', '\\'])
            // Not a URL's host and port.
            && !path.starts_with("//")
            && !path.ends_with('.');
        if looks_like_path
            && line > 0
            && !out
                .iter()
                .any(|l| l.range.start < stop && start < l.range.end)
        {
            out.push(LogLink {
                range: start..stop,
                path: path.to_string(),
                line,
                col,
            });
        }
        i = stop;
    }
    out.sort_by_key(|l| l.range.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(String, u32, Option<u32>, &str)> {
        links(text)
            .into_iter()
            .map(|l| (l.path, l.line, l.col, &text[l.range]))
            .collect()
    }

    #[test]
    fn finds_source_locations() {
        assert_eq!(
            found("  --> day07/src/main.rs:12:5"),
            [(
                "day07/src/main.rs".into(),
                12,
                Some(5),
                "day07/src/main.rs:12:5"
            )]
        );
        assert_eq!(
            found("thread 'main' panicked at src/lib.rs:42:17:"),
            [("src/lib.rs".into(), 42, Some(17), "src/lib.rs:42:17")]
        );
        assert_eq!(
            found("    at f (/home/me/x.js:10:5)"),
            [("/home/me/x.js".into(), 10, Some(5), "/home/me/x.js:10:5")]
        );
        assert_eq!(
            found("main.go:7: oops"),
            [("main.go".into(), 7, None, "main.go:7")]
        );
        assert_eq!(
            found(r"C:\src\main.rs:3:1 and D:/a.c:2"),
            [
                (r"C:\src\main.rs".into(), 3, Some(1), r"C:\src\main.rs:3:1"),
                ("D:/a.c".into(), 2, None, "D:/a.c:2"),
            ]
        );
        assert_eq!(
            found(r#"  File "/tmp/day3.py", line 14, in solve"#),
            [(
                "/tmp/day3.py".into(),
                14,
                None,
                r#""/tmp/day3.py", line 14"#
            )]
        );
    }

    #[test]
    fn leaves_other_numbers_alone() {
        assert!(found("at 12:30:45 took 1.5s").is_empty());
        assert!(found("see https://example.com:8080/x").is_empty());
        assert!(found("error: expected 3, got 4").is_empty());
        assert!(found("ratio 1.5:2").is_empty());
        assert!(found("src/main.rs:0").is_empty());
        assert!(found("Finished in 0.2s.: 3").is_empty());
    }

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
