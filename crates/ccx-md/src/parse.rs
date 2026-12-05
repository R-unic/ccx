//! pulldown-cmark events -> [`Block`]s.

use crate::block::*;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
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
}

#[derive(Default)]
struct TableState {
    head: Vec<Inline>,
    rows: Vec<Vec<Inline>>,
    row: Vec<Inline>,
    in_head: bool,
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
    };
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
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
            Event::InlineHtml(h) | Event::Html(h) => self.text(&h),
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

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => self.flush_inline(),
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
            Tag::BlockQuote(_) => {
                self.flush_inline();
                self.stack.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.flush_inline();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => l.split_whitespace().next().filter(|s| !s.is_empty()).map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush_inline();
                self.stack.push(Frame::List { start, items: Vec::new() });
            }
            Tag::Item => {
                self.flush_inline();
                self.stack.push(Frame::Item(Vec::new()));
            }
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
            Tag::Table(_) => {
                self.flush_inline();
                self.table = Some(TableState::default());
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
                self.flush_inline();
                if let Some(Frame::Quote(v)) = self.stack.pop() {
                    self.push_block(Block::Quote(v));
                }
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
                if let Some(Frame::List { start, items }) = self.stack.pop() {
                    self.push_block(Block::List { start, items });
                }
            }
            TagEnd::Item => {
                self.flush_inline();
                if let Some(Frame::Item(v)) = self.stack.pop() {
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
            TagEnd::Link => {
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
                    self.push_block(Block::Table { head: t.head, rows: t.rows });
                }
            }
            _ => {}
        }
    }
}
