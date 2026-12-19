//! UI-agnostic markdown block model. No GPUI types here, so it is cheap to test.

use std::ops::Range;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strike: bool,
    pub link: Option<Arc<str>>,
}

impl Style {
    pub fn is_plain(&self) -> bool {
        !self.bold && !self.italic && !self.code && !self.strike && self.link.is_none()
    }
}

/// Text plus non-overlapping styled byte ranges (sorted, only non-plain runs).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub runs: Vec<(Range<usize>, Style)>,
}

impl Inline {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub(crate) fn push(&mut self, s: &str, style: &Style) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        if style.is_plain() {
            return;
        }
        if let Some((r, last)) = self.runs.last_mut() {
            if r.end == start && last == style {
                r.end = self.text.len();
                return;
            }
        }
        self.runs.push((start..self.text.len(), style.clone()));
    }
}

/// Token classes are theme independent; the UI maps them to colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Keyword,
    Function,
    Type,
    String,
    Comment,
    Number,
    Constant,
    Property,
    Operator,
    Punctuation,
    Variable,
    Tag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlRun {
    pub start: u32,
    pub end: u32,
    pub token: Token,
}

/// Filled in later by the highlight worker. Plain text renders until it is `Some`.
#[derive(Debug, Default)]
pub struct HlCell(Mutex<Option<Arc<[HlRun]>>>);

impl HlCell {
    pub fn get(&self) -> Option<Arc<[HlRun]>> {
        self.0.lock().unwrap().clone()
    }
    pub fn set(&self, runs: Arc<[HlRun]>) {
        *self.0.lock().unwrap() = Some(runs);
    }
}

#[derive(Debug, Clone)]
pub struct CodeBlock {
    pub lang: Option<String>,
    pub text: String,
    pub hl: Arc<HlCell>,
}

impl PartialEq for CodeBlock {
    fn eq(&self, o: &Self) -> bool {
        self.lang == o.lang && self.text == o.text
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, text: Inline },
    Paragraph(Inline),
    Code(CodeBlock),
    List { start: Option<u64>, items: Vec<Vec<Block>> },
    Quote(Vec<Block>),
    Rule,
    Table { head: Vec<Inline>, rows: Vec<Vec<Inline>>, aligns: Vec<Align> },
}

/// A table column's alignment, from the `:---:` row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

impl Block {
    /// Visit every code block, including those nested in lists and quotes.
    pub fn for_each_code(&self, f: &mut impl FnMut(&CodeBlock)) {
        match self {
            Block::Code(c) => f(c),
            Block::List { items, .. } => items.iter().flatten().for_each(|b| b.for_each_code(f)),
            Block::Quote(bs) => bs.iter().for_each(|b| b.for_each_code(f)),
            _ => {}
        }
    }
}
