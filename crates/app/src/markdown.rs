//! Markdown from a text model, drawn with GPUI: headings, paragraphs,
//! emphasis, inline code, code blocks, lists (with task items), quotes,
//! rules, links, GFM tables and local images.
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
    AnyElement, Bounds, FontStyle, FontWeight, HighlightStyle, InteractiveText, Pixels,
    ScrollHandle, SharedString, StrikethroughStyle, StyledText, UnderlineStyle, WeakEntity, canvas,
    div, img, point, prelude::*, px,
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
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Bold,
    Italic,
    Code,
    Strike,
    Link,
}

/// Parse Markdown into blocks.
pub fn parse(text: &str) -> Vec<Node> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_TABLES);
    let lines = LineIndex::new(text);
    let mut builder = Builder::default();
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
        if let Some((line, inline)) = self.inline.take()
            && !inline.text.is_empty()
        {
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
        let cell = self.inline.take().map(|(_, i)| i).unwrap_or_default();
        self.marks.clear();
        if let Some(t) = &mut self.table {
            t.row.push(cell);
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
                TagEnd::Heading(_) => {
                    self.flush_inline();
                    self.heading = None;
                }
                TagEnd::BlockQuote(_) => {
                    self.flush_inline();
                    if let Some((Frame::Quote(line), blocks)) = self.stack.pop() {
                        self.push(line, Block::Quote(blocks));
                    }
                }
                TagEnd::Item => {
                    self.flush_inline();
                    if let Some((Frame::Item(line, task), blocks)) = self.stack.pop()
                        && let Some((Frame::List(_, _, items), _)) = self.stack.last_mut()
                    {
                        items.push(ListItem { line, task, blocks });
                    }
                }
                TagEnd::List(_) => {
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
            Event::Html(t) | Event::InlineHtml(t) => self.push_text(&t),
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
        self.flush_inline();
        // Close whatever a stream cut off mid-way.
        while self.stack.len() > 1 {
            let (frame, blocks) = self.stack.pop().unwrap();
            match frame {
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
        self.stack.pop().map(|(_, b)| b).unwrap_or_default()
    }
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
    /// nothing scrolls to one.
    pub anchors: Option<Anchors>,
}

/// The blocks drawn this frame: their source lines and bounds, in document
/// order.
pub type Anchors = Rc<RefCell<Vec<(u32, Bounds<Pixels>)>>>;

/// A Markdown element's scrolling to a line.
#[derive(Default)]
pub struct ScrollState {
    /// The line, text version and width last scrolled for: a new width
    /// reflows the text, so it scrolls again.
    pub applied: Option<(u64, u64, i32)>,
    pub anchors: Anchors,
}

/// What a Markdown element scrolls to, and with what.
pub struct ScrollTo {
    pub line: u64,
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
                    let target = anchor_for(&anchors.borrow(), to.line);
                    {
                        let mut state = to.state.borrow_mut();
                        let s = state.md_scroll.entry(to.key.clone()).or_default();
                        let key = (to.line, to.version, f32::from(bounds.size.width) as i32);
                        if s.applied == Some(key) {
                            return;
                        }
                        s.applied = Some(key);
                    }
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
    }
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
    div()
        .id(SharedString::from(format!("md-table-{id}")))
        .flex()
        .flex_row()
        .w_full()
        .min_w_0()
        .overflow_x_scroll()
        .child(
            div()
                .flex_none()
                .grid()
                .grid_cols_max_content(cols as u16)
                .border_1()
                .border_color(border)
                .rounded(px(6.))
                .children(cells),
        )
        .into_any_element()
}

/// An image's modification time and size (`None` if it can't be read).
type SizeEntry = (Option<std::time::SystemTime>, Option<(u32, u32)>);

thread_local! {
    /// Image sizes, by path and modification time, so a redraw doesn't
    /// read the file again.
    static SIZES: RefCell<HashMap<PathBuf, SizeEntry>> = RefCell::new(HashMap::new());
}

/// An image's size in pixels, read from its header.
fn image_size(path: &Path) -> Option<(u32, u32)> {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    SIZES.with(|sizes| {
        if let Some((t, size)) = sizes.borrow().get(path)
            && *t == mtime
        {
            return *size;
        }
        let size = image::image_dimensions(path).ok();
        sizes.borrow_mut().insert(path.to_path_buf(), (mtime, size));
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
                    color: Some(st.chrome.tab_active_fg),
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
    highlights = flatten(highlights);
    let text = StyledText::new(SharedString::from(inline.text.clone())).with_highlights(highlights);
    if inline.links.is_empty() {
        return text.into_any_element();
    }
    let ranges: Vec<Range<usize>> = inline.links.iter().map(|(r, _)| r.clone()).collect();
    let urls: Vec<String> = inline.links.iter().map(|(_, u)| u.clone()).collect();
    InteractiveText::new(SharedString::from(format!("md-{id}")), text)
        .on_click(ranges, move |i, _, cx| {
            if let Some(url) = urls.get(i) {
                cx.open_url(url);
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
