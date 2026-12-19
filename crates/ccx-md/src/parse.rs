//! pulldown-cmark events -> [`Block`]s.

use crate::block::*;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::sync::Arc;

enum Frame {
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Vec<Block>> },
    Item(Vec<Block>),
}

struct Builder {
    root: Vec<Block>,
    stack: Vec<Frame>,
    cur: Option<Inline>,
    style: Style,
    bold: u32,
    italic: u32,
    strike: u32,
    links: Vec<Arc<str>>,
    code: Option<(Option<String>, String)>,
    heading: Option<u8>,
    table: Option<TableState>,
    /// Containers open past [`MAX_DEPTH`]: their content joins the deepest kept one.
    too_deep: u32,
}

/// Open quotes, lists and items kept as a tree. The tree is walked recursively (drop, clone, layout), so unbounded
/// nesting would overflow the stack.
const MAX_DEPTH: usize = 48;

#[derive(Default)]
struct TableState {
    head: Vec<Inline>,
    rows: Vec<Vec<Inline>>,
    row: Vec<Inline>,
    in_head: bool,
    aligns: Vec<Align>,
}

pub fn parse_blocks(src: &str) -> Vec<Block> {
    let mut b = Builder {
        root: Vec::new(),
        stack: Vec::new(),
        cur: None,
        style: Style::default(),
        bold: 0,
        italic: 0,
        strike: 0,
        links: Vec::new(),
        code: None,
        heading: None,
        table: None,
        too_deep: 0,
    };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_SMART_PUNCTUATION;
    for ev in Parser::new_ext(src, opts) {
        b.event(ev);
    }
    b.flush_inline();
    // Unclosed containers cannot happen with a well-formed event stream; fold defensively.
    while let Some(f) = b.stack.pop() {
        let blk = match f {
            Frame::Quote(v) => Block::Quote(v),
            Frame::List { start, items } => Block::List { start, items },
            Frame::Item(v) => {
                b.push_block(Block::Quote(v));
                continue;
            }
        };
        b.push_block(blk);
    }
    b.root
}

impl Builder {
    fn sync_style(&mut self) {
        self.style.bold = self.bold > 0;
        self.style.italic = self.italic > 0;
        self.style.strike = self.strike > 0;
        self.style.link = self.links.last().cloned();
    }

    fn push_block(&mut self, blk: Block) {
        match self.stack.last_mut() {
            Some(Frame::Quote(v)) | Some(Frame::Item(v)) => v.push(blk),
            Some(Frame::List { items, .. }) => items.push(vec![blk]),
            None => self.root.push(blk),
        }
    }

    /// Close an implicit paragraph (tight list items have text without a Paragraph tag).
    fn flush_inline(&mut self) {
        if self.table.is_some() || self.heading.is_some() {
            return;
        }
        if let Some(i) = self.cur.take() {
            if !i.is_empty() {
                self.push_block(Block::Paragraph(i));
            }
        }
    }

    fn inline(&mut self) -> &mut Inline {
        self.cur.get_or_insert_with(Inline::default)
    }

    fn text(&mut self, s: &str) {
        if let Some((_, buf)) = self.code.as_mut() {
            buf.push_str(s);
            return;
        }
        let style = self.style.clone();
        self.inline().push(s, &style);
    }

    fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.text(&t),
            Event::Code(c) => {
                let mut st = self.style.clone();
                st.code = true;
                self.inline().push(&c, &st);
            }
            // Comments are invisible in rendered markdown; other raw HTML shows as text.
            Event::InlineHtml(h) | Event::Html(h) => {
                if !h.trim_start().starts_with("<!--") {
                    self.text(&h)
                }
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Rule => {
                self.flush_inline();
                self.push_block(Block::Rule);
            }
            Event::TaskListMarker(done) => self.text(if done { "☑ " } else { "☐ " }),
            _ => {}
        }
    }

    fn open(&mut self, frame: Frame) {
        self.flush_inline();
        if self.too_deep > 0 || self.stack.len() >= MAX_DEPTH {
            self.too_deep += 1;
        } else {
            self.stack.push(frame);
        }
    }

    /// The frame a container's end closes; `None` for one that was never kept.
    fn close(&mut self) -> Option<Frame> {
        self.flush_inline();
        if self.too_deep > 0 {
            self.too_deep -= 1;
            return None;
        }
        self.stack.pop()
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.flush_inline(),
            Tag::Heading { level, .. } => {
                self.flush_inline();
                self.heading = Some(match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                });
                self.cur = Some(Inline::default());
            }
            Tag::BlockQuote(_) => self.open(Frame::Quote(Vec::new())),
            Tag::CodeBlock(kind) => {
                self.flush_inline();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.split_whitespace().next().filter(|s| !s.is_empty()).map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => self.open(Frame::List { start, items: Vec::new() }),
            Tag::Item => self.open(Frame::Item(Vec::new())),
            Tag::Emphasis => {
                self.italic += 1;
                self.sync_style();
            }
            Tag::Strong => {
                self.bold += 1;
                self.sync_style();
            }
            Tag::Strikethrough => {
                self.strike += 1;
                self.sync_style();
            }
            Tag::Link { dest_url, .. } => {
                self.links.push(Arc::from(&*dest_url));
                self.sync_style();
            }
            Tag::Image { dest_url, .. } => {
                // No inline images: show the alt text as a link to the source, behind a picture mark.
                self.links.push(Arc::from(&*dest_url));
                self.sync_style();
                self.text("🖼 ");
            }
            Tag::Table(aligns) => {
                self.flush_inline();
                let aligns = aligns
                    .iter()
                    .map(|a| match a {
                        Alignment::Center => Align::Center,
                        Alignment::Right => Align::Right,
                        _ => Align::Left,
                    })
                    .collect();
                self.table = Some(TableState { aligns, ..Default::default() });
            }
            Tag::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.in_head = true;
                }
            }
            Tag::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    t.row.clear();
                }
            }
            Tag::TableCell => self.cur = Some(Inline::default()),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_inline(),
            TagEnd::Heading(_) => {
                let level = self.heading.take().unwrap_or(1);
                let text = self.cur.take().unwrap_or_default();
                self.push_block(Block::Heading { level, text });
            }
            TagEnd::BlockQuote(_) => {
                if let Some(Frame::Quote(v)) = self.close() {
                    self.push_block(Block::Quote(v));
                }
            }
            TagEnd::HtmlBlock => {
                // Raw HTML shows as text: its closing newline is not part of it, and the next block starts afresh.
                if let Some(i) = self.cur.as_mut() {
                    i.text.truncate(i.text.trim_end_matches(['\r', '\n']).len());
                }
                self.flush_inline();
            }
            TagEnd::CodeBlock => {
                if let Some((lang, mut text)) = self.code.take() {
                    while text.ends_with('\n') {
                        text.pop();
                    }
                    self.push_block(Block::Code(CodeBlock { lang, text, hl: Arc::new(HlCell::default()) }));
                }
            }
            TagEnd::List(_) => {
                if let Some(Frame::List { start, items }) = self.close() {
                    self.push_block(Block::List { start, items });
                }
            }
            TagEnd::Item => {
                if let Some(Frame::Item(v)) = self.close() {
                    if let Some(Frame::List { items, .. }) = self.stack.last_mut() {
                        items.push(v);
                    }
                }
            }
            TagEnd::Emphasis => {
                self.italic = self.italic.saturating_sub(1);
                self.sync_style();
            }
            TagEnd::Strong => {
                self.bold = self.bold.saturating_sub(1);
                self.sync_style();
            }
            TagEnd::Strikethrough => {
                self.strike = self.strike.saturating_sub(1);
                self.sync_style();
            }
            TagEnd::Link | TagEnd::Image => {
                self.links.pop();
                self.sync_style();
            }
            TagEnd::TableCell => {
                let cell = self.cur.take().unwrap_or_default();
                if let Some(t) = self.table.as_mut() {
                    t.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = self.table.as_mut() {
                    t.head = std::mem::take(&mut t.row);
                    t.in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = self.table.as_mut() {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.push_block(Block::Table { head: t.head, rows: t.rows, aligns: t.aligns });
                }
            }
            _ => {}
        }
    }
}
