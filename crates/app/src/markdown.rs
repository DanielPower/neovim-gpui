//! Markdown from a text model, drawn with GPUI: headings, paragraphs,
//! emphasis, inline code, code blocks, lists (with task items), quotes,
//! rules, links (and bare URLs), GFM tables, footnotes, local images, and
//! the bits of HTML READMEs use: `<details>`/`<summary>`, `<kbd>`, `<br>`
//! (other tags are dropped, their text kept).
//!
//! Agents stream their answers into a text model a few words at a time, so
//! the parse is cached per model version and only redone when text arrives.
//!
//! Every block keeps the source line it came from, so a preview can follow
//! the editor: `scroll_to_line` scrolls the block from a line to the top.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, FontStyle, FontWeight, HighlightStyle, InteractiveText, Pixels,
    ScrollHandle, SharedString, StrikethroughStyle, StyledText, UnderlineStyle, WeakEntity, Window,
    canvas, div, img, linear_color_stop, linear_gradient, point, prelude::*, px,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::theme::Chrome;

/// A block and the source line it starts on (1-based).
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub line: u32,
    pub block: Block,
}

/// A block of a parsed document.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    Code {
        lang: Option<String>,
        text: String,
    },
    List {
        /// The first number of an ordered list.
        start: Option<u64>,
        items: Vec<ListItem>,
    },
    Quote(Vec<Node>),
    Rule,
    /// A GFM table: a header row, column alignments and body rows (each
    /// padded to the header's width).
    Table {
        align: Vec<ColAlign>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    /// An image on a local path (`![alt](path)`), as written.
    Image {
        src: String,
        alt: String,
    },
    /// `<details>`: a summary that opens and closes what's under it.
    Details {
        summary: Inline,
        /// Open to start with (`<details open>`).
        open: bool,
        blocks: Vec<Node>,
    },
    /// The footnotes, numbered by first reference, gathered at the end.
    Footnotes(Vec<Footnote>),
}

/// A footnote's definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Footnote {
    /// Its number, as the references show it.
    pub n: u32,
    pub label: String,
    pub blocks: Vec<Node>,
}

/// The anchor line a footnote is drawn under: past any source line, so
/// following the editor never lands on one, and found by an exact match.
pub fn note_line(n: u32) -> u32 {
    u32::MAX - n
}

/// One item of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    pub line: u32,
    /// A task item (`- [ ]`, `- [x]`): whether it's done.
    pub task: Option<bool>,
    pub blocks: Vec<Node>,
}

/// How a table column's cells line up.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ColAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Text with styled ranges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub runs: Vec<(Range<usize>, Mark)>,
    /// Links: their text range and target.
    pub links: Vec<(Range<usize>, String)>,
    /// Footnote references (`[^1]`): their text range and number.
    pub notes: Vec<(Range<usize>, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Bold,
    Italic,
    Code,
    Strike,
    Link,
    /// `<kbd>`: a key, drawn as a chip.
    Kbd,
}

/// Parse Markdown into blocks.
pub fn parse(text: &str) -> Vec<Node> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    let lines = LineIndex::new(text);
    let mut builder = Builder::default();
    builder.blocks();
    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        builder.at = lines.line(range.start);
        builder.event(event);
    }
    builder.finish()
}

/// Byte offsets to 1-based line numbers.
struct LineIndex(Vec<usize>);

impl LineIndex {
    fn new(text: &str) -> Self {
        LineIndex(
            text.bytes()
                .enumerate()
                .filter(|(_, b)| *b == b'\n')
                .map(|(i, _)| i)
                .collect(),
        )
    }

    fn line(&self, offset: usize) -> u32 {
        // The number of newlines before the offset, plus one.
        self.0.partition_point(|&nl| nl < offset) as u32 + 1
    }
}

/// Whether an image's target is a file here (not a URL), so it can be drawn.
fn is_local(src: &str) -> bool {
    if src.starts_with("file://") {
        return true;
    }
    // A scheme (`https:`, `data:`) but not a Windows drive (`C:\`).
    match src.find(':') {
        Some(i) => {
            i == 1
                && src[..1].chars().all(|c| c.is_ascii_alphabetic())
                && src[2..].starts_with(['/', '\\'])
        }
        None => !src.is_empty(),
    }
}

/// Where a clicked link goes.
#[derive(Debug, PartialEq)]
pub enum LinkTarget {
    /// A URL with a scheme (`https:`, `mailto:`), for the system to open.
    Web(String),
    /// `#anchor`: a heading in this document.
    Anchor(String),
    /// A file (relative to the document, or `file://`), and the anchor
    /// after its `#`, if any.
    Path(String, String),
}

pub fn link_target(url: &str) -> LinkTarget {
    let url = url.trim();
    if let Some(anchor) = url.strip_prefix('#') {
        return LinkTarget::Anchor(anchor.to_string());
    }
    if let Some(i) = url.find(':') {
        let scheme = &url[..i];
        // Not a Windows drive (`C:`), and not file:.
        if scheme.len() > 1
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            && !scheme.eq_ignore_ascii_case("file")
        {
            return LinkTarget::Web(url.to_string());
        }
    }
    let (path, anchor) = url.split_once('#').unwrap_or((url, ""));
    LinkTarget::Path(path.to_string(), anchor.to_string())
}

/// Where a local image is: `file://` and `%20`s undone, a relative path
/// joined to `base`.
pub fn image_path(src: &str, base: Option<&Path>) -> PathBuf {
    let src = src.strip_prefix("file://").unwrap_or(src);
    let path = PathBuf::from(percent_decode(src));
    match base {
        Some(base) if path.is_relative() => base.join(path),
        _ => path,
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) =
                u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What's open while parsing: each level collects the blocks inside it.
enum Frame {
    Root,
    Quote(u32),
    List(u32, Option<u64>, Vec<ListItem>),
    Item(u32, Option<bool>),
    /// `<details>`: its line, whether it starts open, and its summary once
    /// read.
    Details(u32, bool, Inline),
    /// A footnote's definition, by label.
    Note(String),
}

/// A table being filled.
struct TableFrame {
    line: u32,
    align: Vec<ColAlign>,
    head: Vec<Inline>,
    rows: Vec<Vec<Inline>>,
    row: Vec<Inline>,
}

#[derive(Default)]
struct Builder {
    stack: Vec<(Frame, Vec<Node>)>,
    /// The line of the event being read.
    at: u32,
    /// The paragraph or heading being filled, and its line.
    inline: Option<(u32, Inline)>,
    heading: Option<u8>,
    /// Open marks and where they started.
    marks: Vec<(Mark, usize)>,
    link: Option<(usize, String)>,
    code: Option<(u32, Option<String>, String)>,
    table: Option<TableFrame>,
    /// A local image being read: its line, target and alt text.
    image: Option<(u32, String, String)>,
    /// A remote image's link: where its text started, and its target.
    remote_image: Option<(usize, String)>,
    /// Inside `<summary>`: its text goes to the open `<details>`.
    summary: bool,
    /// Inside an HTML block: whitespace runs are one space.
    html_block: bool,
    /// Footnote numbers by label, in order of first reference.
    note_numbers: HashMap<String, u32>,
    footnotes: Vec<Footnote>,
}

impl Builder {
    fn blocks(&mut self) -> &mut Vec<Node> {
        if self.stack.is_empty() {
            self.stack.push((Frame::Root, Vec::new()));
        }
        &mut self.stack.last_mut().unwrap().1
    }

    fn push(&mut self, line: u32, block: Block) {
        self.blocks().push(Node { line, block });
    }

    fn inline(&mut self) -> &mut Inline {
        let at = self.at;
        &mut self.inline.get_or_insert_with(|| (at, Inline::default())).1
    }

    /// End loose text (in a tight list item there's no paragraph around it).
    fn flush_inline(&mut self) {
        if self.summary {
            return;
        }
        if let Some((line, mut inline)) = self.inline.take()
            && !inline.text.trim().is_empty()
        {
            autolink(&mut inline);
            let block = match self.heading {
                Some(level) => Block::Heading(level, inline),
                None => Block::Paragraph(inline),
            };
            self.push(line, block);
        }
    }

    fn push_text(&mut self, text: &str) {
        self.inline().text.push_str(text);
    }

    fn open_mark(&mut self, mark: Mark) {
        let at = self.inline().text.len();
        self.marks.push((mark, at));
    }

    fn close_mark(&mut self, mark: Mark) {
        if let Some(i) = self.marks.iter().rposition(|(m, _)| *m == mark) {
            let (_, start) = self.marks.remove(i);
            let inline = self.inline();
            let end = inline.text.len();
            if end > start {
                inline.runs.push((start..end, mark));
            }
        }
    }

    /// A table cell ended: its text joins the row.
    fn end_cell(&mut self) {
        let mut cell = self.inline.take().map(|(_, i)| i).unwrap_or_default();
        autolink(&mut cell);
        self.marks.clear();
        if let Some(t) = &mut self.table {
            t.row.push(cell);
        }
    }

    fn note_number(&mut self, label: &str) -> u32 {
        let next = self.note_numbers.len() as u32 + 1;
        *self.note_numbers.entry(label.to_string()).or_insert(next)
    }

    /// Close `<details>` left open inside a block that's ending.
    fn close_details(&mut self) {
        while matches!(self.stack.last(), Some((Frame::Details(..), _))) {
            self.end_details();
        }
    }

    fn end_details(&mut self) {
        self.end_summary();
        self.flush_inline();
        if let Some((Frame::Details(line, open, summary), blocks)) = self.stack.pop() {
            self.push(
                line,
                Block::Details {
                    summary,
                    open,
                    blocks,
                },
            );
        }
    }

    /// Raw HTML: `<details>`, `<summary>`, `<kbd>` and `<br>` mean what
    /// they do on GitHub; other tags are dropped and their text kept.
    fn html(&mut self, raw: &str) {
        for piece in html_pieces(raw) {
            match piece {
                Html::Text(t) => {
                    let t = decode_entities(&t);
                    if self.html_block {
                        // After a space (or at the start), a space is one
                        // too many.
                        let empty = self
                            .inline
                            .as_ref()
                            .is_none_or(|(_, i)| i.text.is_empty() || i.text.ends_with(' '));
                        let t = collapse_spaces(&t);
                        let t = if empty { t.trim_start() } else { &t[..] };
                        if !t.is_empty() {
                            self.push_text(t);
                        }
                    } else {
                        self.push_text(&t);
                    }
                }
                Html::Tag { name, close, open } => match (name.as_str(), close) {
                    ("details", false) => {
                        self.flush_inline();
                        self.stack
                            .push((Frame::Details(self.at, open, Inline::default()), Vec::new()));
                    }
                    ("details", true) => {
                        if matches!(self.stack.last(), Some((Frame::Details(..), _))) {
                            self.end_details();
                        }
                    }
                    ("summary", false) => {
                        if matches!(self.stack.last(), Some((Frame::Details(..), _))) {
                            self.flush_inline();
                            self.summary = true;
                        }
                    }
                    ("summary", true) => self.end_summary(),
                    ("br", _) => self.push_text("\n"),
                    ("kbd", false) => self.open_mark(Mark::Kbd),
                    ("kbd", true) => self.close_mark(Mark::Kbd),
                    ("p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6", _)
                        if self.html_block =>
                    {
                        self.trim_end();
                        self.flush_inline()
                    }
                    _ => {}
                },
            }
        }
    }

    /// Drop the trailing space HTML's line ends leave.
    fn trim_end(&mut self) {
        if let Some((_, i)) = &mut self.inline {
            let len = i.text.trim_end_matches(' ').len();
            i.text.truncate(len);
            for (r, _) in &mut i.runs {
                r.end = r.end.min(len);
                r.start = r.start.min(len);
            }
            for (r, _) in &mut i.links {
                r.end = r.end.min(len);
                r.start = r.start.min(len);
            }
        }
    }

    fn end_summary(&mut self) {
        if !self.summary {
            return;
        }
        self.summary = false;
        self.trim_end();
        let mut text = self.inline.take().map(|(_, i)| i).unwrap_or_default();
        self.marks.clear();
        autolink(&mut text);
        if let Some((Frame::Details(_, _, summary), _)) = self.stack.last_mut() {
            *summary = text;
        }
    }

    fn event(&mut self, event: Event) {
        if let Some((_, _, code)) = &mut self.code {
            match event {
                Event::Text(t) => {
                    code.push_str(&t);
                    return;
                }
                Event::End(TagEnd::CodeBlock) => {
                    let (line, lang, mut text) = self.code.take().unwrap();
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.push(line, Block::Code { lang, text });
                    return;
                }
                _ => return,
            }
        }
        if let Some((_, _, alt)) = &mut self.image {
            match event {
                Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                Event::End(TagEnd::Image) => {
                    let (line, src, alt) = self.image.take().unwrap();
                    self.push(line, Block::Image { src, alt });
                }
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => self.flush_inline(),
                Tag::HtmlBlock => {
                    self.flush_inline();
                    self.html_block = true;
                }
                Tag::FootnoteDefinition(label) => {
                    self.flush_inline();
                    self.stack
                        .push((Frame::Note(label.to_string()), Vec::new()));
                }
                Tag::Heading { level, .. } => {
                    self.flush_inline();
                    self.heading = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        _ => 4,
                    });
                }
                Tag::BlockQuote(_) => {
                    self.flush_inline();
                    self.stack.push((Frame::Quote(self.at), Vec::new()));
                }
                Tag::CodeBlock(kind) => {
                    self.flush_inline();
                    let lang = match kind {
                        CodeBlockKind::Fenced(lang) if !lang.is_empty() => Some(lang.to_string()),
                        _ => None,
                    };
                    self.code = Some((self.at, lang, String::new()));
                }
                Tag::List(start) => {
                    self.flush_inline();
                    self.stack
                        .push((Frame::List(self.at, start, Vec::new()), Vec::new()));
                }
                Tag::Item => {
                    self.flush_inline();
                    self.stack.push((Frame::Item(self.at, None), Vec::new()));
                }
                Tag::Table(align) => {
                    self.flush_inline();
                    self.table = Some(TableFrame {
                        line: self.at,
                        align: align
                            .iter()
                            .map(|a| match a {
                                Alignment::Center => ColAlign::Center,
                                Alignment::Right => ColAlign::Right,
                                _ => ColAlign::Left,
                            })
                            .collect(),
                        head: Vec::new(),
                        rows: Vec::new(),
                        row: Vec::new(),
                    });
                }
                Tag::TableCell => {
                    self.inline = None;
                    self.marks.clear();
                    self.inline();
                }
                Tag::Emphasis => self.open_mark(Mark::Italic),
                Tag::Strong => self.open_mark(Mark::Bold),
                Tag::Strikethrough => self.open_mark(Mark::Strike),
                Tag::Link { dest_url, .. } => {
                    let at = self.inline().text.len();
                    self.link = Some((at, dest_url.to_string()));
                    self.open_mark(Mark::Link);
                }
                Tag::Image { dest_url, .. } => {
                    // A local image is drawn as a block of its own (text
                    // around it goes before and after it); in a heading or
                    // a table, or from the web, it stays a link.
                    if is_local(&dest_url) && self.heading.is_none() && self.table.is_none() {
                        self.flush_inline();
                        self.image = Some((self.at, dest_url.to_string(), String::new()));
                    } else {
                        self.push_text("[image: ");
                        let at = self.inline().text.len();
                        self.remote_image = Some((at, dest_url.to_string()));
                        self.open_mark(Mark::Link);
                    }
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph => self.flush_inline(),
                TagEnd::HtmlBlock => {
                    self.html_block = false;
                    self.trim_end();
                    self.flush_inline();
                }
                TagEnd::FootnoteDefinition => {
                    self.close_details();
                    self.flush_inline();
                    if let Some((Frame::Note(label), blocks)) = self.stack.pop() {
                        let n = self.note_number(&label);
                        self.footnotes.push(Footnote { n, label, blocks });
                    }
                }
                TagEnd::Heading(_) => {
                    self.flush_inline();
                    self.heading = None;
                }
                TagEnd::BlockQuote(_) => {
                    self.close_details();
                    self.flush_inline();
                    if let Some((Frame::Quote(line), blocks)) = self.stack.pop() {
                        self.push(line, Block::Quote(blocks));
                    }
                }
                TagEnd::Item => {
                    self.close_details();
                    self.flush_inline();
                    if let Some((Frame::Item(line, task), blocks)) = self.stack.pop()
                        && let Some((Frame::List(_, _, items), _)) = self.stack.last_mut()
                    {
                        items.push(ListItem { line, task, blocks });
                    }
                }
                TagEnd::List(_) => {
                    self.close_details();
                    self.flush_inline();
                    if let Some((Frame::List(line, start, items), _)) = self.stack.pop() {
                        self.push(line, Block::List { start, items });
                    }
                }
                TagEnd::TableCell => self.end_cell(),
                TagEnd::TableHead => {
                    if let Some(t) = &mut self.table {
                        t.head = std::mem::take(&mut t.row);
                    }
                }
                TagEnd::TableRow => {
                    if let Some(t) = &mut self.table {
                        let row = std::mem::take(&mut t.row);
                        t.rows.push(row);
                    }
                }
                TagEnd::Table => self.end_table(),
                TagEnd::Emphasis => self.close_mark(Mark::Italic),
                TagEnd::Strong => self.close_mark(Mark::Bold),
                TagEnd::Strikethrough => self.close_mark(Mark::Strike),
                TagEnd::Link => {
                    self.close_mark(Mark::Link);
                    if let Some((start, url)) = self.link.take() {
                        let end = self.inline().text.len();
                        self.inline().links.push((start..end, url));
                    }
                }
                TagEnd::Image => {
                    if let Some((start, url)) = self.remote_image.take() {
                        if self.inline().text.len() == start {
                            self.push_text(&url.clone());
                        }
                        self.close_mark(Mark::Link);
                        let end = self.inline().text.len();
                        self.inline().links.push((start..end, url));
                        self.push_text("]");
                    }
                }
                _ => {}
            },
            Event::Text(t) => self.push_text(&t),
            Event::Code(t) => {
                self.open_mark(Mark::Code);
                self.push_text(&t);
                self.close_mark(Mark::Code);
            }
            Event::SoftBreak => self.push_text(" "),
            Event::HardBreak => self.push_text("\n"),
            Event::Rule => {
                self.flush_inline();
                let line = self.at;
                self.push(line, Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some((Frame::Item(_, task), _)) = self
                    .stack
                    .iter_mut()
                    .rev()
                    .find(|(f, _)| matches!(f, Frame::Item(..)))
                {
                    *task = Some(done);
                }
            }
            Event::Html(t) | Event::InlineHtml(t) => self.html(&t),
            Event::FootnoteReference(label) => {
                let n = self.note_number(&label);
                let start = self.inline().text.len();
                self.push_text(&format!("[{n}]"));
                let end = self.inline().text.len();
                self.inline().notes.push((start..end, n));
            }
            _ => {}
        }
    }

    fn end_table(&mut self) {
        let Some(mut t) = self.table.take() else {
            return;
        };
        if !t.row.is_empty() {
            let row = std::mem::take(&mut t.row);
            t.rows.push(row);
        }
        let width = t.align.len().max(t.head.len());
        t.align.resize(width, ColAlign::Left);
        t.head.resize(width, Inline::default());
        for row in &mut t.rows {
            row.resize(width, Inline::default());
        }
        self.push(
            t.line,
            Block::Table {
                align: t.align,
                head: t.head,
                rows: t.rows,
            },
        );
    }

    fn finish(mut self) -> Vec<Node> {
        if self.table.is_some() {
            if self.inline.is_some() {
                self.end_cell();
            }
            self.end_table();
        }
        if let Some((line, src, alt)) = self.image.take() {
            self.push(line, Block::Image { src, alt });
        }
        if let Some((line, lang, text)) = self.code.take() {
            self.push(line, Block::Code { lang, text });
        }
        self.end_summary();
        self.flush_inline();
        // Close whatever a stream cut off mid-way.
        while self.stack.len() > 1 {
            let (frame, blocks) = self.stack.pop().unwrap();
            match frame {
                Frame::Details(line, open, summary) => self.push(
                    line,
                    Block::Details {
                        summary,
                        open,
                        blocks,
                    },
                ),
                Frame::Note(label) => {
                    let n = self.note_number(&label);
                    self.footnotes.push(Footnote { n, label, blocks });
                }
                Frame::Quote(line) => self.push(line, Block::Quote(blocks)),
                Frame::Item(line, task) => {
                    if let Some((Frame::List(_, _, items), _)) = self.stack.last_mut() {
                        items.push(ListItem { line, task, blocks });
                    }
                }
                Frame::List(line, start, items) => self.push(line, Block::List { start, items }),
                Frame::Root => {}
            }
        }
        let mut blocks = self.stack.pop().map(|(_, b)| b).unwrap_or_default();
        if !self.footnotes.is_empty() {
            let mut notes = std::mem::take(&mut self.footnotes);
            notes.sort_by_key(|f| f.n);
            let line = blocks.last().map_or(1, |n| n.line);
            blocks.push(Node {
                line,
                block: Block::Footnotes(notes),
            });
        }
        blocks
    }
}

/// A piece of raw HTML: text, or a tag (`close` for `</x>`, `open` when it
/// has an `open` attribute).
#[derive(Debug, PartialEq)]
enum Html {
    Text(String),
    Tag {
        name: String,
        close: bool,
        open: bool,
    },
}

fn html_pieces(raw: &str) -> Vec<Html> {
    let mut out = Vec::new();
    let mut rest = raw;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            out.push(Html::Text(rest.to_string()));
            break;
        };
        if lt > 0 {
            out.push(Html::Text(rest[..lt].to_string()));
        }
        rest = &rest[lt..];
        if let Some(body) = rest.strip_prefix("<!--") {
            rest = body.find("-->").map_or("", |e| &body[e + 3..]);
            continue;
        }
        let Some(gt) = rest.find('>') else {
            // A tag cut off (a stream mid-way): wait for the rest.
            break;
        };
        let inner = &rest[1..gt];
        rest = &rest[gt + 1..];
        let close = inner.starts_with('/');
        let inner = inner.trim_start_matches('/');
        let name = inner
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if name.is_empty() {
            continue;
        }
        let attrs = &inner[name.len()..];
        let open = attrs
            .split(|c: char| c.is_whitespace() || c == '/')
            .any(|a| {
                let a = a.to_ascii_lowercase();
                a == "open" || a.starts_with("open=")
            });
        out.push(Html::Tag { name, close, open });
    }
    out
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&nbsp;", "\u{a0}")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() && c != '\u{a0}' {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

/// Bare URLs (`https://...`, `www....`) become links, as on GitHub, except
/// in code and in links already there.
fn autolink(inline: &mut Inline) {
    let text = &inline.text;
    let taken = |r: &Range<usize>| {
        inline
            .links
            .iter()
            .any(|(l, _)| l.start < r.end && r.start < l.end)
            || inline
                .runs
                .iter()
                .any(|(c, m)| *m == Mark::Code && c.start < r.end && r.start < c.end)
    };
    let mut found = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let at_word = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || "(<[*_~\"'".contains(c));
        let prefix = ["https://", "http://", "www."].into_iter().find(|p| {
            rest.len() > p.len()
                && rest.is_char_boundary(p.len())
                && rest[..p.len()].eq_ignore_ascii_case(p)
        });
        let Some(prefix) = prefix.filter(|_| at_word) else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let mut end = rest
            .find(|c: char| c.is_whitespace() || c == '<')
            .unwrap_or(rest.len());
        // Trailing punctuation is the sentence's, and a `)` the URL didn't
        // open is the text's.
        while let Some(last) = rest[..end].chars().next_back() {
            let url = &rest[..end];
            let unbalanced = last == ')' && url.matches('(').count() < url.matches(')').count();
            if ".,:;!?'\"*_~".contains(last) || unbalanced {
                end -= last.len_utf8();
            } else {
                break;
            }
        }
        if end > prefix.len() {
            let range = i..i + end;
            if !taken(&range) {
                let url = &rest[..end];
                let target = if prefix == "www." {
                    format!("https://{url}")
                } else {
                    url.to_string()
                };
                found.push((range, target));
            }
        }
        i += end.max(1);
    }
    for (range, url) in found {
        inline.runs.push((range.clone(), Mark::Link));
        inline.links.push((range, url));
    }
}

/// A heading's anchor as GitHub makes it: lower case, spaces to `-`, other
/// punctuation dropped.
pub fn slug(text: &str) -> String {
    text.trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

/// The line of the heading an `#anchor` names (`foo-1` for the second
/// "Foo"), anywhere in the document.
pub fn heading_line(blocks: &[Node], anchor: &str) -> Option<u32> {
    fn walk(blocks: &[Node], out: &mut Vec<(String, u32)>) {
        for n in blocks {
            match &n.block {
                Block::Heading(_, inline) => out.push((slug(&inline.text), n.line)),
                Block::Quote(inner) => walk(inner, out),
                Block::Details { blocks, .. } => walk(blocks, out),
                Block::List { items, .. } => {
                    for item in items {
                        walk(&item.blocks, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut headings = Vec::new();
    walk(blocks, &mut headings);
    let want = percent_decode(anchor).to_lowercase();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (slug, line) in headings {
        let count = seen.entry(slug.clone()).or_default();
        let name = if *count == 0 {
            slug
        } else {
            format!("{slug}-{count}")
        };
        *count += 1;
        if name == want {
            return Some(line);
        }
    }
    None
}

/// What Markdown is drawn with: prose in the UI font, code in the
/// editor's.
#[derive(Clone)]
pub struct MdStyle {
    pub chrome: Chrome,
    pub mono: Option<gpui::Font>,
    pub text: gpui::Pixels,
    pub small: gpui::Pixels,
    pub icon: gpui::Pixels,
    /// The folder relative image paths are in.
    pub base: Option<PathBuf>,
    /// Where each block is drawn, for scrolling to a line; `None` when
    /// nothing scrolls.
    pub anchors: Option<Anchors>,
    /// What clicking a link does (the plugin's `on_link`, or the default).
    pub on_link: Option<LinkFn>,
    /// The dock's state and view, for what the reader opens and scrolls
    /// (`<details>`, footnotes, wide tables).
    pub ui: Option<MdUi>,
}

/// Follow a link: its target, and the window and app to do it with.
pub type LinkFn = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// Where a Markdown element keeps what the reader did.
#[derive(Clone)]
pub struct MdUi {
    pub state: Rc<RefCell<crate::dock::DockState>>,
    pub dock: WeakEntity<crate::dock::DockView>,
    /// The element's key in [`crate::dock::DockState::md_scroll`].
    pub key: String,
}

impl MdUi {
    fn notify(&self, cx: &mut App) {
        self.dock.update(cx, |_, cx| cx.notify()).ok();
    }

    /// Scroll so the block drawn under `line` is at the top.
    pub fn jump(&self, line: u64, cx: &mut App) {
        self.state
            .borrow_mut()
            .md_scroll
            .entry(self.key.clone())
            .or_default()
            .jump = Some(line);
        self.notify(cx);
    }

    /// Whether a `<details>` is open: as the reader left it, else as the
    /// document says.
    fn is_open(&self, id: &str, default: bool) -> bool {
        self.state
            .borrow()
            .md_scroll
            .get(&self.key)
            .and_then(|s| s.details.get(id).copied())
            .unwrap_or(default)
    }

    fn toggle(&self, id: &str, default: bool, cx: &mut App) {
        let open = self.is_open(id, default);
        self.state
            .borrow_mut()
            .md_scroll
            .entry(self.key.clone())
            .or_default()
            .details
            .insert(id.to_string(), !open);
        self.notify(cx);
    }

    /// A wide table's horizontal scroll, kept across frames.
    fn table_scroll(&self, id: &str) -> ScrollHandle {
        self.state
            .borrow_mut()
            .md_scroll
            .entry(self.key.clone())
            .or_default()
            .tables
            .entry(id.to_string())
            .or_default()
            .clone()
    }
}

/// The blocks drawn this frame: their source lines and bounds, in document
/// order.
pub type Anchors = Rc<RefCell<Vec<(u32, Bounds<Pixels>)>>>;

/// A Markdown element's scrolling to a line.
#[derive(Default)]
pub struct ScrollState {
    /// The line, token, text version and width last scrolled for: a new
    /// width reflows the text, so it scrolls again.
    pub applied: Option<(u64, u64, u64, i32)>,
    pub anchors: Anchors,
    /// A line to scroll to once (an `#anchor` or a footnote clicked, or a
    /// key).
    pub jump: Option<u64>,
    /// `<details>` the reader opened or closed, by element id.
    pub details: HashMap<String, bool>,
    /// Wide tables' horizontal scrolls, by element id.
    pub tables: HashMap<String, ScrollHandle>,
}

/// What a Markdown element scrolls to, and with what.
pub struct ScrollTo {
    /// `scroll_to_line`, and `scroll_token` (setting the same line again
    /// with a new token scrolls again).
    pub line: Option<u64>,
    pub token: u64,
    pub version: u64,
    /// The scrolling element: the Markdown itself or a column around it.
    pub handle: ScrollHandle,
    pub state: Rc<RefCell<crate::dock::DockState>>,
    pub dock: WeakEntity<crate::dock::DockView>,
    /// The element's key in [`crate::dock::DockState::md_scroll`].
    pub key: String,
}

/// The anchor a line scrolls to: the last block that starts on or before
/// it (the deepest, among blocks that start on the same line), or the first
/// block for a line before them all.
pub fn anchor_for(anchors: &[(u32, Bounds<Pixels>)], line: u64) -> Option<Bounds<Pixels>> {
    if let Some((_, b)) = anchors.iter().find(|(l, _)| u64::from(*l) == line) {
        return Some(*b);
    }
    anchors
        .iter()
        .rev()
        .find(|(l, _)| u64::from(*l) <= line)
        .or_else(|| anchors.first())
        .map(|(_, b)| *b)
}

/// Draw parsed blocks. `id` makes element ids unique. With `scroll`, the
/// block from that line is scrolled to the top once its place is known.
pub fn render(
    blocks: &Rc<Vec<Node>>,
    id: &str,
    st: &MdStyle,
    scroll: Option<ScrollTo>,
) -> AnyElement {
    let mut root = div().flex().flex_col().gap_2().w_full().min_w_0().children(
        blocks
            .iter()
            .enumerate()
            .map(|(i, b)| node(b, &format!("{id}.{i}"), st)),
    );
    if let (Some(to), Some(anchors)) = (scroll, st.anchors.clone()) {
        // After every block has said where it is (they prepaint first).
        root = root.child(
            canvas(
                move |bounds, window, _| {
                    let line = {
                        let mut state = to.state.borrow_mut();
                        let s = state.md_scroll.entry(to.key.clone()).or_default();
                        if let Some(line) = s.jump.take() {
                            line
                        } else {
                            let Some(line) = to.line else { return };
                            let key = (
                                line,
                                to.token,
                                to.version,
                                f32::from(bounds.size.width) as i32,
                            );
                            if s.applied == Some(key) {
                                return;
                            }
                            s.applied = Some(key);
                            line
                        }
                    };
                    let target = anchor_for(&anchors.borrow(), line);
                    let Some(target) = target else { return };
                    let view = to.handle.bounds();
                    let offset = to.handle.offset();
                    let max = to.handle.max_offset();
                    let y = (offset.y - (target.top() - view.top()) + crate::theme::SPACE_2)
                        .min(px(0.))
                        .max(-max.y);
                    if y != offset.y {
                        to.handle.set_offset(point(offset.x, y));
                        let dock = to.dock.clone();
                        window.on_next_frame(move |_, cx| {
                            dock.update(cx, |_, cx| cx.notify()).ok();
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .h(px(0.))
            .w_full(),
        );
    }
    root.into_any_element()
}

fn blocks_col(blocks: &[Node], id: &str, st: &MdStyle) -> gpui::Div {
    div().flex().flex_col().gap_1().min_w_0().children(
        blocks
            .iter()
            .enumerate()
            .map(|(i, b)| node(b, &format!("{id}.{i}"), st)),
    )
}

/// A block, noting where it's drawn when something scrolls to lines.
fn node(n: &Node, id: &str, st: &MdStyle) -> AnyElement {
    anchored(n.line, block(&n.block, id, st), st)
}

/// Wrap an element so its bounds are recorded under `line`.
fn anchored(line: u32, el: AnyElement, st: &MdStyle) -> AnyElement {
    let Some(anchors) = st.anchors.clone() else {
        return el;
    };
    div()
        .relative()
        .min_w_0()
        .child(el)
        .child(
            canvas(
                move |bounds, _, _| anchors.borrow_mut().push((line, bounds)),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .into_any_element()
}

fn block(b: &Block, id: &str, st: &MdStyle) -> AnyElement {
    match b {
        Block::Paragraph(inline) => div()
            .min_w_0()
            .child(inline_text(inline, id, st))
            .into_any_element(),
        Block::Heading(level, inline) => {
            let scale = match level {
                1 => 1.3,
                2 => 1.15,
                _ => 1.0,
            };
            div()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(st.chrome.panel_fg)
                .text_size(st.text * scale)
                .child(inline_text(inline, id, st))
                .into_any_element()
        }
        Block::Code { text, .. } => div()
            .id(SharedString::from(format!("md-code-{id}")))
            .w_full()
            .px(px(10.))
            .py(px(8.))
            .rounded(px(6.))
            .border_1()
            .border_color(st.chrome.border)
            .bg(st.chrome.editor_bg)
            .when_some(st.mono.clone(), |d, f| d.font(f))
            .text_size(st.small)
            .overflow_x_scroll()
            .child(
                div()
                    .whitespace_nowrap()
                    .flex()
                    .flex_col()
                    .children(text.lines().map(|l| {
                        // An empty line still takes a line's height.
                        SharedString::from(if l.is_empty() { " " } else { l }.to_string())
                    })),
            )
            .into_any_element(),
        Block::List { start, items } => div()
            .flex()
            .flex_col()
            .gap_1()
            .min_w_0()
            .children(items.iter().enumerate().map(|(i, item)| {
                let marker = match (item.task, start) {
                    (Some(done), _) => checkbox(done, st),
                    (None, Some(n)) => div()
                        .text_color(st.chrome.muted)
                        .child(format!("{}.", n + i as u64))
                        .into_any_element(),
                    (None, None) => div()
                        .text_color(st.chrome.muted)
                        .child("•")
                        .into_any_element(),
                };
                let row = div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .min_w_0()
                    .child(div().flex_none().child(marker))
                    .child(blocks_col(&item.blocks, &format!("{id}.{i}"), st).flex_1())
                    .into_any_element();
                anchored(item.line, row, st)
            }))
            .into_any_element(),
        Block::Quote(inner) => div()
            .flex()
            .flex_row()
            .min_w_0()
            .child(
                div()
                    .flex_none()
                    .w(px(3.))
                    .rounded_sm()
                    .bg(st.chrome.border),
            )
            .child(
                blocks_col(inner, id, st)
                    .flex_1()
                    .pl_2()
                    .text_color(st.chrome.muted),
            )
            .into_any_element(),
        Block::Rule => div()
            .h(px(1.))
            .w_full()
            .bg(st.chrome.border)
            .into_any_element(),
        Block::Table { align, head, rows } => table(align, head, rows, id, st),
        Block::Image { src, alt } => image(src, alt, id, st),
        Block::Details {
            summary,
            open,
            blocks,
        } => details(summary, *open, blocks, id, st),
        Block::Footnotes(notes) => footnotes(notes, id, st),
    }
}

/// `<details>`: the summary with a chevron, which opens and closes what's
/// under it.
fn details(summary: &Inline, open: bool, blocks: &[Node], id: &str, st: &MdStyle) -> AnyElement {
    let is_open = st.ui.as_ref().map_or(open, |ui| ui.is_open(id, open));
    let ui = st.ui.clone();
    let key = id.to_string();
    let summary_text = if summary.text.is_empty() {
        Inline {
            text: "Details".into(),
            ..Default::default()
        }
    } else {
        summary.clone()
    };
    let head = div()
        .id(SharedString::from(format!("md-details-{id}")))
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .min_w_0()
        .cursor_pointer()
        .rounded(crate::theme::RADIUS_SM)
        .hover(|d| d.bg(st.chrome.hover_bg))
        .child(
            gpui::svg()
                .path(crate::icons::path(if is_open {
                    "chevron-down"
                } else {
                    "chevron-right"
                }))
                .flex_none()
                .size(st.icon)
                .text_color(st.chrome.muted),
        )
        .child(
            div()
                .min_w_0()
                .font_weight(FontWeight::MEDIUM)
                .text_color(st.chrome.panel_fg)
                .child(inline_text(&summary_text, &format!("{id}.s"), st)),
        )
        .on_click(move |_, _, cx| {
            if let Some(ui) = &ui {
                ui.toggle(&key, open, cx);
            }
        });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .child(head)
        .when(is_open, |d| {
            d.child(blocks_col(blocks, id, st).pl(st.icon + px(4.)))
        })
        .into_any_element()
}

/// The footnotes, under a rule, in the small size: each numbered, and
/// anchored so a reference scrolls to it.
fn footnotes(notes: &[Footnote], id: &str, st: &MdStyle) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .pt_2()
        .border_t_1()
        .border_color(st.chrome.border)
        .text_size(st.small)
        .children(notes.iter().enumerate().map(|(i, note)| {
            let row = div()
                .flex()
                .flex_row()
                .gap_1()
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .text_color(st.chrome.muted)
                        .child(format!("{}.", note.n)),
                )
                .child(blocks_col(&note.blocks, &format!("{id}.{i}"), st).flex_1())
                .into_any_element();
            anchored(note_line(note.n), row, st)
        }))
        .into_any_element()
}

/// A task item's box: checked in the "done" colour, open in muted, as tall
/// as a line of text so it sits on the first line.
fn checkbox(done: bool, st: &MdStyle) -> AnyElement {
    let (name, color) = if done {
        ("square-check", st.chrome.ok)
    } else {
        ("square", st.chrome.muted)
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .child(
            gpui::svg()
                .path(crate::icons::path(name))
                .flex_none()
                .size(st.icon)
                .text_color(color),
        )
        // A zero-width line of text gives the row a line's height.
        .child(div().w(px(0.)).overflow_hidden().child("\u{200b}"))
        .into_any_element()
}

/// A GFM table: hairlines between rows and columns, the header in muted
/// medium weight, each column as wide as its widest cell. A table wider
/// than the panel scrolls sideways.
fn table(
    align: &[ColAlign],
    head: &[Inline],
    rows: &[Vec<Inline>],
    id: &str,
    st: &MdStyle,
) -> AnyElement {
    let cols = head.len().max(1);
    let border = st.chrome.border;
    let last_row = rows.len();
    let cell = |inline: &Inline, r: usize, c: usize| {
        let d = div()
            .flex()
            .flex_row()
            .items_center()
            .px(px(8.))
            .py(px(4.))
            .whitespace_nowrap()
            .border_color(border)
            .when(c > 0, |d| d.border_l_1())
            .when(r < last_row, |d| d.border_b_1())
            .when(r == 0, |d| {
                d.text_color(st.chrome.muted)
                    .font_weight(FontWeight::MEDIUM)
            });
        let d = match align.get(c).copied().unwrap_or_default() {
            ColAlign::Left => d.justify_start(),
            ColAlign::Center => d.justify_center(),
            ColAlign::Right => d.justify_end(),
        };
        d.child(inline_text(inline, &format!("{id}.{r}.{c}"), st))
    };
    let cells = std::iter::once(head)
        .chain(rows.iter().map(Vec::as_slice))
        .enumerate()
        .flat_map(|(r, row)| {
            row.iter()
                .enumerate()
                .map(move |(c, inline)| (r, c, inline))
                .collect::<Vec<_>>()
        })
        .map(|(r, c, inline)| cell(inline, r, c));
    let grid = div()
        .flex_none()
        .grid()
        .grid_cols_max_content(cols as u16)
        .border_1()
        .border_color(border)
        .rounded(px(6.))
        .children(cells);
    let scroller = div()
        .id(SharedString::from(format!("md-table-{id}")))
        .flex()
        .flex_row()
        .w_full()
        .min_w_0()
        .overflow_x_scroll();
    let Some(ui) = st.ui.clone() else {
        return scroller.child(grid).into_any_element();
    };
    // A table wider than the panel fades out on the side there's more:
    // the scroll's extent from the last frame says which.
    let handle = ui.table_scroll(id);
    let max = handle.max_offset().x;
    let x = -handle.offset().x;
    let more_right = max > px(1.) && x < max - px(1.);
    let more_left = x > px(1.);
    let bg = st.chrome.panel_bg;
    let fade = |right: bool| {
        let clear = bg.opacity(0.);
        let d = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(28.))
            .rounded(px(6.));
        if right {
            d.right_0().bg(linear_gradient(
                90.,
                linear_color_stop(clear, 0.),
                linear_color_stop(bg, 1.),
            ))
        } else {
            d.left_0().bg(linear_gradient(
                90.,
                linear_color_stop(bg, 0.),
                linear_color_stop(clear, 1.),
            ))
        }
    };
    let drawn = (more_left, more_right);
    let check = {
        let handle = handle.clone();
        let ui = ui.clone();
        canvas(
            move |_, window, _| {
                let max = handle.max_offset().x;
                let x = -handle.offset().x;
                let now = (x > px(1.), max > px(1.) && x < max - px(1.));
                if now != drawn {
                    let ui = ui.clone();
                    window.on_next_frame(move |_, cx| ui.notify(cx));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
    };
    div()
        .relative()
        .w_full()
        .min_w_0()
        .child(
            scroller
                .track_scroll(&handle)
                .on_scroll({
                    let ui = ui.clone();
                    move |_, _, cx| ui.notify(cx)
                })
                .child(grid),
        )
        .when(more_left, |d| d.child(fade(false)))
        .when(more_right, |d| d.child(fade(true)))
        .child(check)
        .into_any_element()
}

/// An image's modification time and size (`None` if it can't be read), and
/// when that was last checked.
type SizeEntry = (
    Option<std::time::SystemTime>,
    Option<(u32, u32)>,
    std::time::Instant,
);

thread_local! {
    /// Image sizes, by path and modification time, so a redraw doesn't
    /// read the file again.
    static SIZES: RefCell<HashMap<PathBuf, SizeEntry>> = RefCell::new(HashMap::new());
}

/// How long a size is trusted before the file's modification time is
/// checked again (so frames in between don't touch the disk).
const SIZE_RECHECK: std::time::Duration = std::time::Duration::from_secs(1);

/// An image's size in pixels, read from its header.
fn image_size(path: &Path) -> Option<(u32, u32)> {
    let now = std::time::Instant::now();
    SIZES.with(|sizes| {
        let mut sizes = sizes.borrow_mut();
        if let Some((_, size, checked)) = sizes.get(path)
            && now.duration_since(*checked) < SIZE_RECHECK
        {
            return *size;
        }
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if let Some((t, size, checked)) = sizes.get_mut(path)
            && *t == mtime
        {
            *checked = now;
            return *size;
        }
        let size = image::image_dimensions(path).ok();
        sizes.insert(path.to_path_buf(), (mtime, size, now));
        size
    })
}

/// A local image, at its own size or the panel's width if that's less,
/// keeping its shape. One that can't be read shows its alt text and path.
fn image(src: &str, alt: &str, id: &str, st: &MdStyle) -> AnyElement {
    let path = image_path(src, st.base.as_deref());
    let missing = {
        let chrome = st.chrome;
        let text = if alt.is_empty() {
            format!("Image not found: {src}")
        } else {
            format!("{alt} (image not found: {src})")
        };
        move || {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_color(chrome.muted)
                .child(
                    gpui::svg()
                        .path(crate::icons::path("file"))
                        .flex_none()
                        .size(px(14.))
                        .text_color(chrome.muted),
                )
                .child(text.clone())
                .into_any_element()
        }
    };
    let Some((w, h)) = image_size(&path).filter(|(w, h)| *w > 0 && *h > 0) else {
        return missing();
    };
    let mut frame = div()
        .id(SharedString::from(format!("md-img-{id}")))
        .w_full()
        .max_w(px(w as f32))
        .min_w_0();
    frame.style().aspect_ratio = Some(w as f32 / h as f32);
    frame
        .child(img(path).size_full().with_fallback(missing))
        .into_any_element()
}

fn code_bg(st: &MdStyle) -> gpui::Hsla {
    st.chrome.badge_bg
}

fn inline_text(inline: &Inline, id: &str, st: &MdStyle) -> AnyElement {
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = inline
        .runs
        .iter()
        .map(|(range, mark)| {
            let style = match mark {
                Mark::Bold => HighlightStyle {
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                },
                Mark::Italic => HighlightStyle {
                    font_style: Some(FontStyle::Italic),
                    ..Default::default()
                },
                Mark::Code => HighlightStyle {
                    background_color: Some(code_bg(st)),
                    color: Some(st.chrome.panel_fg),
                    ..Default::default()
                },
                Mark::Kbd => HighlightStyle {
                    background_color: Some(code_bg(st)),
                    color: Some(st.chrome.panel_fg),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
                Mark::Strike => HighlightStyle {
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                },
                Mark::Link => HighlightStyle {
                    color: Some(st.chrome.accent),
                    underline: Some(UnderlineStyle {
                        thickness: px(1.),
                        color: None,
                        wavy: false,
                    }),
                    ..Default::default()
                },
            };
            (range.clone(), style)
        })
        .collect();
    // GPUI wants highlights in order and not overlapping: split overlaps
    // into pieces with both styles.
    for (range, _) in &inline.notes {
        highlights.push((
            range.clone(),
            HighlightStyle {
                color: Some(st.chrome.accent),
                ..Default::default()
            },
        ));
    }
    highlights = flatten(highlights);
    let mut text =
        StyledText::new(SharedString::from(inline.text.clone())).with_highlights(highlights);
    // Inline code in the editor's font.
    if let Some(family) = st.mono.as_ref().map(|f| f.family.clone()) {
        let fonts: Vec<_> = inline
            .runs
            .iter()
            .filter(|(_, m)| *m == Mark::Code)
            .map(|(r, _)| (r.clone(), family.clone()))
            .collect();
        if !fonts.is_empty() {
            text = text.with_font_family_overrides(fonts);
        }
    }
    if inline.links.is_empty() && inline.notes.is_empty() {
        return text.into_any_element();
    }
    let ranges: Vec<Range<usize>> = inline
        .links
        .iter()
        .map(|(r, _)| r.clone())
        .chain(inline.notes.iter().map(|(r, _)| r.clone()))
        .collect();
    let urls: Vec<String> = inline.links.iter().map(|(_, u)| u.clone()).collect();
    let notes: Vec<u32> = inline.notes.iter().map(|(_, n)| *n).collect();
    let on_link = st.on_link.clone();
    let ui = st.ui.clone();
    InteractiveText::new(SharedString::from(format!("md-{id}")), text)
        .on_click(ranges, move |i, window, cx| {
            if let Some(url) = urls.get(i) {
                match &on_link {
                    Some(f) => f(url, window, cx),
                    None => cx.open_url(url),
                }
            } else if let (Some(n), Some(ui)) = (notes.get(i - urls.len()), &ui) {
                ui.jump(u64::from(note_line(*n)), cx);
            }
        })
        .into_any_element()
}

/// Split overlapping highlight ranges so each byte has one combined style.
fn flatten(mut list: Vec<(Range<usize>, HighlightStyle)>) -> Vec<(Range<usize>, HighlightStyle)> {
    if list.len() < 2 {
        return list;
    }
    let mut points: Vec<usize> = list.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    points.sort_unstable();
    points.dedup();
    list.sort_by_key(|(r, _)| r.start);
    let mut out = Vec::new();
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let mut style: Option<HighlightStyle> = None;
        for (r, s) in &list {
            if r.start <= a && b <= r.end {
                style = Some(match style {
                    Some(acc) => acc.highlight(*s),
                    None => *s,
                });
            }
        }
        if let Some(style) = style {
            out.push((a..b, style));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn para(text: &str) -> Block {
        Block::Paragraph(Inline {
            text: text.into(),
            ..Default::default()
        })
    }

    fn blocks(nodes: &[Node]) -> Vec<&Block> {
        nodes.iter().map(|n| &n.block).collect()
    }

    fn lines(nodes: &[Node]) -> Vec<u32> {
        nodes.iter().map(|n| n.line).collect()
    }

    #[test]
    fn paragraphs_headings_and_marks() {
        let nodes = parse("# Title\n\nSome **bold** and `code`.\n\n---\n");
        let b = blocks(&nodes);
        assert_eq!(b.len(), 3);
        assert_eq!(
            *b[0],
            Block::Heading(
                1,
                Inline {
                    text: "Title".into(),
                    ..Default::default()
                }
            )
        );
        let Block::Paragraph(p) = b[1] else {
            panic!("{nodes:?}")
        };
        assert_eq!(p.text, "Some bold and code.");
        assert_eq!(p.runs, vec![(5..9, Mark::Bold), (14..18, Mark::Code)]);
        assert_eq!(*b[2], Block::Rule);
        assert_eq!(lines(&nodes), [1, 3, 5]);
    }

    #[test]
    fn a_heading_doesnt_leak_into_the_next_paragraph() {
        let nodes = parse("## A\nb\n");
        assert!(matches!(nodes[0].block, Block::Heading(2, _)));
        assert_eq!(nodes[1].block, para("b"));
        assert_eq!(lines(&nodes), [1, 2]);
        // An empty heading too.
        let nodes = parse("#\n\nb\n");
        assert_eq!(nodes[0].block, para("b"));
        assert_eq!(lines(&nodes), [3]);
    }

    #[test]
    fn lists_quotes_and_code() {
        let nodes = parse("1. one\n2. two\n   - nested\n\n> quoted\n\n```rust\nfn x() {}\n```\n");
        let Block::List { start, items } = &nodes[0].block else {
            panic!("{nodes:?}")
        };
        assert_eq!(*start, Some(1));
        assert_eq!(items.len(), 2);
        assert_eq!(blocks(&items[0].blocks), [&para("one")]);
        assert_eq!((items[0].line, items[1].line), (1, 2));
        assert!(matches!(
            items[1].blocks[1].block,
            Block::List { start: None, .. }
        ));
        assert_eq!(items[1].blocks[1].line, 3);
        let Block::Quote(q) = &nodes[1].block else {
            panic!()
        };
        assert_eq!(blocks(q), [&para("quoted")]);
        assert_eq!(
            nodes[2].block,
            Block::Code {
                lang: Some("rust".into()),
                text: "fn x() {}".into()
            }
        );
        assert_eq!(lines(&nodes), [1, 5, 7]);
    }

    #[test]
    fn a_stream_cut_off_mid_block_still_parses() {
        let nodes = parse("- a\n- b\n\n```\nunfinished");
        assert!(matches!(nodes[0].block, Block::List { .. }));
        assert_eq!(
            nodes[1].block,
            Block::Code {
                lang: None,
                text: "unfinished".into()
            }
        );
        // A table cut off mid-row.
        let nodes = parse("| a | b |\n| - | - |\n| 1 | 2");
        let Block::Table { rows, .. } = &nodes[0].block else {
            panic!("{nodes:?}")
        };
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn links_are_found() {
        let nodes = parse("see [docs](https://example.com) now");
        let Block::Paragraph(p) = &nodes[0].block else {
            panic!()
        };
        assert_eq!(p.links, vec![(4..8, "https://example.com".to_string())]);
    }

    #[test]
    fn tables_have_a_header_alignment_and_styled_cells() {
        let md = "Intro\n\n| Name | Count | Note |\n|:-----|------:|:----:|\n| `a.rs` | 3 | **big** |\n| b | 10 |\n";
        let nodes = parse(md);
        assert_eq!(lines(&nodes), [1, 3]);
        let Block::Table { align, head, rows } = &nodes[1].block else {
            panic!("{nodes:?}")
        };
        assert_eq!(*align, [ColAlign::Left, ColAlign::Right, ColAlign::Center]);
        let text = |row: &[Inline]| row.iter().map(|c| c.text.clone()).collect::<Vec<_>>();
        assert_eq!(text(head), ["Name", "Count", "Note"]);
        assert_eq!(text(&rows[0]), ["a.rs", "3", "big"]);
        assert_eq!(rows[0][0].runs, vec![(0..4, Mark::Code)]);
        assert_eq!(rows[0][2].runs, vec![(0..3, Mark::Bold)]);
        // A short row is padded to the header's width.
        assert_eq!(text(&rows[1]), ["b", "10", ""]);
    }

    #[test]
    fn task_items_are_marked_not_written() {
        let nodes = parse("- [ ] todo\n- [x] done\n- plain\n\n1. [X] loose\n\n   more\n");
        let Block::List { items, .. } = &nodes[0].block else {
            panic!("{nodes:?}")
        };
        let tasks: Vec<_> = items.iter().map(|i| i.task).collect();
        assert_eq!(tasks, [Some(false), Some(true), None]);
        assert_eq!(items[0].blocks[0].block, para("todo"));
        let Block::List { items, .. } = &nodes[1].block else {
            panic!("{nodes:?}")
        };
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[0].blocks[0].block, para("loose"));
    }

    #[test]
    fn local_images_are_blocks_and_remote_ones_links() {
        let nodes = parse("Before ![a cat](img/cat.png) after\n\n![](https://x.org/a.png)\n");
        assert_eq!(nodes[0].block, para("Before "));
        assert_eq!(
            nodes[1].block,
            Block::Image {
                src: "img/cat.png".into(),
                alt: "a cat".into()
            }
        );
        assert_eq!(nodes[2].block, para(" after"));
        assert_eq!(lines(&nodes), [1, 1, 1, 3]);
        let Block::Paragraph(p) = &nodes[3].block else {
            panic!("{nodes:?}")
        };
        assert_eq!(p.text, "[image: https://x.org/a.png]");
        assert_eq!(p.links[0].1, "https://x.org/a.png");
    }

    #[test]
    fn image_paths_resolve_against_the_base() {
        let base = Path::new("/notes");
        assert_eq!(
            image_path("a b.png", Some(base)),
            PathBuf::from("/notes/a b.png")
        );
        assert_eq!(
            image_path("img/a%20b.png", Some(base)),
            PathBuf::from("/notes/img/a b.png")
        );
        assert_eq!(
            image_path("/abs/x.png", Some(base)),
            PathBuf::from("/abs/x.png")
        );
        assert_eq!(
            image_path("file:///abs/x.png", Some(base)),
            PathBuf::from("/abs/x.png")
        );
        assert!(is_local("./x.png") && is_local("C:\\x.png") && is_local("file:///x"));
        assert!(!is_local("https://x/y.png") && !is_local("data:image/png;base64,AA"));
    }

    #[test]
    fn a_line_scrolls_to_the_block_it_is_in() {
        let b = |y: f32| Bounds::new(point(px(0.), px(y)), gpui::size(px(10.), px(10.)));
        let anchors = vec![(1, b(0.)), (4, b(40.)), (4, b(45.)), (9, b(90.))];
        assert_eq!(anchor_for(&anchors, 1), Some(b(0.)));
        // Inside the block that starts on line 4: its deepest anchor.
        assert_eq!(anchor_for(&anchors, 6), Some(b(45.)));
        assert_eq!(anchor_for(&anchors, 100), Some(b(90.)));
        assert_eq!(anchor_for(&[(3, b(5.))], 1), Some(b(5.)));
        assert_eq!(anchor_for(&[], 1), None);
    }

    #[test]
    fn line_numbers_count_newlines() {
        let index = LineIndex::new("a\nbb\n\nc");
        assert_eq!(index.line(0), 1);
        assert_eq!(index.line(1), 1);
        assert_eq!(index.line(2), 2);
        assert_eq!(index.line(6), 4);
    }

    fn inline_of(b: &Block) -> &Inline {
        match b {
            Block::Paragraph(i) | Block::Heading(_, i) => i,
            other => panic!("not text: {other:?}"),
        }
    }

    #[test]
    fn details_open_and_close_what_is_under_them() {
        let nodes = parse(
            "<details>\n<summary>More <b>info</b></summary>\n\nHidden *text*.\n\n- a\n\n</details>\n\nAfter\n",
        );
        let b = blocks(&nodes);
        let Block::Details {
            summary,
            open,
            blocks: inner,
        } = b[0]
        else {
            panic!("{b:?}");
        };
        assert_eq!(summary.text, "More info");
        assert!(!open);
        assert_eq!(inner.len(), 2);
        assert_eq!(inline_of(&inner[0].block).text, "Hidden text.");
        assert_eq!(b[1], &para("After"));
        // Open to start with, and cut off by a stream mid-way.
        let nodes = parse("<details open><summary>S</summary>\n\nbody");
        assert!(matches!(
            &nodes[0].block,
            Block::Details { open: true, blocks, .. } if blocks.len() == 1
        ));
    }

    #[test]
    fn kbd_br_and_other_tags() {
        let nodes = parse("Press <kbd>Ctrl</kbd>+<kbd>S</kbd><br>to save <span>it</span>.\n");
        let p = inline_of(&nodes[0].block);
        assert_eq!(p.text, "Press Ctrl+S\nto save it.");
        assert_eq!(p.runs, vec![(6..10, Mark::Kbd), (11..12, Mark::Kbd)]);
        // An HTML block: tags gone, the text kept, comments dropped.
        let nodes = parse("<p align=\"center\">\n  Centered <!-- note -->\n  text\n</p>\n");
        assert_eq!(blocks(&nodes), vec![&para("Centered text")]);
    }

    #[test]
    fn footnotes_are_numbered_and_gathered_at_the_end() {
        let nodes = parse("One[^b] and two[^a].\n\n[^a]: First def.\n[^b]: Second.\n\nEnd\n");
        let p = inline_of(&nodes[0].block);
        assert_eq!(p.text, "One[1] and two[2].");
        assert_eq!(p.notes, vec![(3..6, 1), (14..17, 2)]);
        let Block::Footnotes(notes) = &nodes.last().unwrap().block else {
            panic!("{nodes:?}");
        };
        assert_eq!(
            notes
                .iter()
                .map(|n| (n.n, n.label.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "b"), (2, "a")]
        );
        assert_eq!(inline_of(&notes[1].blocks[0].block).text, "First def.");
        assert_eq!(blocks(&nodes)[1], &para("End"));
    }

    #[test]
    fn bare_urls_are_links() {
        let nodes = parse(
            "See https://example.com/a_(b)_c, www.rust-lang.org. Not `https://x.y` or [l](https://z.z).\n",
        );
        let p = inline_of(&nodes[0].block);
        let urls: Vec<(&str, &str)> = p
            .links
            .iter()
            .map(|(r, u)| (&p.text[r.clone()], u.as_str()))
            .collect();
        assert_eq!(
            urls,
            vec![
                ("l", "https://z.z"),
                ("https://example.com/a_(b)_c", "https://example.com/a_(b)_c"),
                ("www.rust-lang.org", "https://www.rust-lang.org"),
            ]
        );
        // In a sentence's brackets, the `)` is the sentence's.
        let nodes = parse("(at https://a.b/c)\n");
        let p = inline_of(&nodes[0].block);
        assert_eq!(&p.text[p.links[0].0.clone()], "https://a.b/c");
    }

    #[test]
    fn links_go_to_the_web_an_anchor_or_a_file() {
        assert_eq!(
            link_target("https://x.y/z#a"),
            LinkTarget::Web("https://x.y/z#a".into())
        );
        assert_eq!(
            link_target("mailto:a@b"),
            LinkTarget::Web("mailto:a@b".into())
        );
        assert_eq!(link_target("#usage"), LinkTarget::Anchor("usage".into()));
        assert_eq!(
            link_target("docs/plugins.md#testing"),
            LinkTarget::Path("docs/plugins.md".into(), "testing".into())
        );
        assert_eq!(
            link_target("file:///tmp/a.md"),
            LinkTarget::Path("file:///tmp/a.md".into(), String::new())
        );
        assert_eq!(
            link_target("C:/notes/a.md"),
            LinkTarget::Path("C:/notes/a.md".into(), String::new())
        );
    }

    #[test]
    fn anchors_find_their_heading() {
        let nodes = parse("# Intro\n\n## Using it: `gui.text`!\n\n> ## Intro\n\ntext\n");
        assert_eq!(heading_line(&nodes, "intro"), Some(1));
        assert_eq!(heading_line(&nodes, "using-it-guitext"), Some(3));
        assert_eq!(heading_line(&nodes, "intro-1"), Some(5));
        assert_eq!(heading_line(&nodes, "Intro"), Some(1));
        assert_eq!(heading_line(&nodes, "nope"), None);
    }

    #[test]
    fn footnote_anchors_are_found_exactly_and_never_followed() {
        let b = |y: f32| Bounds::new(point(px(0.), px(y)), gpui::size(px(10.), px(10.)));
        let anchors = vec![(1, b(0.)), (5, b(50.)), (note_line(1), b(90.))];
        assert_eq!(anchor_for(&anchors, 7), Some(b(50.)));
        assert_eq!(anchor_for(&anchors, u64::from(note_line(1))), Some(b(90.)));
    }

    #[test]
    fn overlapping_highlights_are_split() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let italic = HighlightStyle {
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        };
        let out = flatten(vec![(0..10, bold), (5..8, italic)]);
        let ranges: Vec<_> = out.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(ranges, vec![0..5, 5..8, 8..10]);
        assert_eq!(out[1].1.font_style, Some(FontStyle::Italic));
        assert_eq!(out[1].1.font_weight, Some(FontWeight::BOLD));
    }
}
