//! Markdown from a text model, drawn with GPUI: headings, paragraphs,
//! emphasis, inline code, code blocks, lists, quotes, rules and links.
//!
//! Agents stream their answers into a text model a few words at a time, so
//! the parse is cached per model version and only redone when text arrives.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, FontStyle, FontWeight, HighlightStyle, InteractiveText, SharedString,
    StrikethroughStyle, StyledText, UnderlineStyle, div, prelude::*, px,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::theme::Chrome;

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
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Rule,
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
pub fn parse(text: &str) -> Vec<Block> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    let mut builder = Builder::default();
    for event in Parser::new_ext(text, options) {
        builder.event(event);
    }
    builder.finish()
}

/// What's open while parsing: each level collects the blocks inside it.
enum Frame {
    Root,
    Quote,
    List(Option<u64>, Vec<Vec<Block>>),
    Item,
}

#[derive(Default)]
struct Builder {
    stack: Vec<(Frame, Vec<Block>)>,
    /// The paragraph or heading being filled.
    inline: Option<Inline>,
    heading: Option<u8>,
    /// Open marks and where they started.
    marks: Vec<(Mark, usize)>,
    link: Option<(usize, String)>,
    code: Option<(Option<String>, String)>,
}

impl Builder {
    fn blocks(&mut self) -> &mut Vec<Block> {
        if self.stack.is_empty() {
            self.stack.push((Frame::Root, Vec::new()));
        }
        &mut self.stack.last_mut().unwrap().1
    }

    fn inline(&mut self) -> &mut Inline {
        self.inline.get_or_insert_with(Inline::default)
    }

    /// End loose text (in a tight list item there's no paragraph around it).
    fn flush_inline(&mut self) {
        if let Some(inline) = self.inline.take()
            && !inline.text.is_empty()
        {
            let block = match self.heading.take() {
                Some(level) => Block::Heading(level, inline),
                None => Block::Paragraph(inline),
            };
            self.blocks().push(block);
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

    fn event(&mut self, event: Event) {
        if let Some((_, code)) = &mut self.code {
            match event {
                Event::Text(t) => {
                    code.push_str(&t);
                    return;
                }
                Event::End(TagEnd::CodeBlock) => {
                    let (lang, mut text) = self.code.take().unwrap();
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    self.blocks().push(Block::Code { lang, text });
                    return;
                }
                _ => return,
            }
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
                    self.stack.push((Frame::Quote, Vec::new()));
                }
                Tag::CodeBlock(kind) => {
                    self.flush_inline();
                    let lang = match kind {
                        CodeBlockKind::Fenced(lang) if !lang.is_empty() => Some(lang.to_string()),
                        _ => None,
                    };
                    self.code = Some((lang, String::new()));
                }
                Tag::List(start) => {
                    self.flush_inline();
                    self.stack
                        .push((Frame::List(start, Vec::new()), Vec::new()));
                }
                Tag::Item => {
                    self.flush_inline();
                    self.stack.push((Frame::Item, Vec::new()));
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
                    self.push_text("[image: ");
                    self.link = Some((self.inline().text.len(), dest_url.to_string()));
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph | TagEnd::Heading(_) => self.flush_inline(),
                TagEnd::BlockQuote(_) => {
                    self.flush_inline();
                    if let Some((Frame::Quote, blocks)) = self.stack.pop() {
                        self.blocks().push(Block::Quote(blocks));
                    }
                }
                TagEnd::Item => {
                    self.flush_inline();
                    if let Some((Frame::Item, blocks)) = self.stack.pop()
                        && let Some((Frame::List(_, items), _)) = self.stack.last_mut()
                    {
                        items.push(blocks);
                    }
                }
                TagEnd::List(_) => {
                    self.flush_inline();
                    if let Some((Frame::List(start, items), _)) = self.stack.pop() {
                        self.blocks().push(Block::List { start, items });
                    }
                }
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
                    if let Some((start, url)) = self.link.take() {
                        let end = self.inline().text.len();
                        if end == start {
                            self.push_text(&url.clone());
                        }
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
                self.blocks().push(Block::Rule);
            }
            Event::TaskListMarker(done) => self.push_text(if done { "☑ " } else { "☐ " }),
            Event::Html(t) | Event::InlineHtml(t) => self.push_text(&t),
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush_inline();
        // Close whatever a stream cut off mid-way.
        while self.stack.len() > 1 {
            let (frame, blocks) = self.stack.pop().unwrap();
            match frame {
                Frame::Quote => self.blocks().push(Block::Quote(blocks)),
                Frame::Item => {
                    if let Some((Frame::List(_, items), _)) = self.stack.last_mut() {
                        items.push(blocks);
                    }
                }
                Frame::List(start, items) => self.blocks().push(Block::List { start, items }),
                Frame::Root => {}
            }
        }
        self.stack.pop().map(|(_, b)| b).unwrap_or_default()
    }
}

/// Draw parsed blocks. `id` makes element ids unique.
/// What Markdown is drawn with: prose in the UI font, code in the
/// editor's.
#[derive(Clone)]
pub struct MdStyle {
    pub chrome: Chrome,
    pub mono: Option<gpui::Font>,
    pub text: gpui::Pixels,
    pub small: gpui::Pixels,
}

pub fn render(blocks: &Rc<Vec<Block>>, id: &str, st: &MdStyle) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0()
        .children(
            blocks
                .iter()
                .enumerate()
                .map(|(i, b)| block(b, &format!("{id}.{i}"), st)),
        )
        .into_any_element()
}

fn blocks_col(blocks: &[Block], id: &str, st: &MdStyle) -> gpui::Div {
    div().flex().flex_col().gap_1().min_w_0().children(
        blocks
            .iter()
            .enumerate()
            .map(|(i, b)| block(b, &format!("{id}.{i}"), st)),
    )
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
                let marker = match start {
                    Some(n) => format!("{}.", n + i as u64),
                    None => "•".to_string(),
                };
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .min_w_0()
                    .child(div().flex_none().text_color(st.chrome.muted).child(marker))
                    .child(blocks_col(item, &format!("{id}.{i}"), st).flex_1())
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
    }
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

    #[test]
    fn paragraphs_headings_and_marks() {
        let blocks = parse("# Title\n\nSome **bold** and `code`.\n\n---\n");
        assert_eq!(blocks.len(), 3);
        assert_eq!(
            blocks[0],
            Block::Heading(
                1,
                Inline {
                    text: "Title".into(),
                    ..Default::default()
                }
            )
        );
        let Block::Paragraph(p) = &blocks[1] else {
            panic!("{blocks:?}")
        };
        assert_eq!(p.text, "Some bold and code.");
        assert_eq!(p.runs, vec![(5..9, Mark::Bold), (14..18, Mark::Code)]);
        assert_eq!(blocks[2], Block::Rule);
    }

    #[test]
    fn lists_quotes_and_code() {
        let blocks = parse("1. one\n2. two\n   - nested\n\n> quoted\n\n```rust\nfn x() {}\n```\n");
        let Block::List { start, items } = &blocks[0] else {
            panic!("{blocks:?}")
        };
        assert_eq!(*start, Some(1));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], vec![para("one")]);
        assert!(matches!(items[1][1], Block::List { start: None, .. }));
        assert_eq!(blocks[1], Block::Quote(vec![para("quoted")]));
        assert_eq!(
            blocks[2],
            Block::Code {
                lang: Some("rust".into()),
                text: "fn x() {}".into()
            }
        );
    }

    #[test]
    fn a_stream_cut_off_mid_block_still_parses() {
        let blocks = parse("- a\n- b\n\n```\nunfinished");
        assert!(matches!(blocks[0], Block::List { .. }));
        assert_eq!(
            blocks[1],
            Block::Code {
                lang: None,
                text: "unfinished".into()
            }
        );
    }

    #[test]
    fn links_are_found() {
        let blocks = parse("see [docs](https://example.com) now");
        let Block::Paragraph(p) = &blocks[0] else {
            panic!()
        };
        assert_eq!(p.links, vec![(4..8, "https://example.com".to_string())]);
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
