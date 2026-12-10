//! Streaming markdown: finished blocks are parsed once and never touched again; only the open tail is re-parsed.
//!
//! Block boundary = a blank line that is not inside a fenced code block. Everything before the last such boundary is
//! "committed" (parsed, frozen behind `Arc`). The text after it is the tail, re-parsed (cheaply: it is one block)
//! whenever new text arrived and the UI asks for a refresh.
//!
//! After a list or indented code a blank line may be inside the block, so the boundary waits for the next line: an
//! indented one continues the block. List items separated by blank lines are still committed one by one (a one-shot
//! parse would join them into one loose list).

use crate::block::Block;
use crate::hl::Highlighter;
use crate::parse::parse_blocks;
use std::sync::Arc;

#[derive(Default)]
pub struct IncrementalMd {
    committed: Vec<Arc<Block>>,
    tail_src: String,
    tail: Vec<Block>,
    tail_dirty: bool,
    /// Scan state for boundary detection over `tail_src`.
    scanned: usize,
    open: Open,
    boundary: Option<usize>,
    highlighter: Option<Highlighter>,
    /// Diagnostics: how many bytes were handed to the markdown parser in total.
    pub parsed_bytes: usize,
}

/// What the lines scanned since the last boundary have left open.
#[derive(Default)]
struct Open {
    fence: Option<Fence>,
    /// Content column of the outermost list item, once a list marker was seen.
    list_col: Option<usize>,
    indented: bool,
    /// A blank line that is a boundary unless the next line continues the list or indented code.
    pending: Option<usize>,
}

#[derive(Clone, Copy)]
struct Fence {
    ch: u8,
    len: usize,
    /// Column of the opening characters.
    col: usize,
}

impl IncrementalMd {
    pub fn new(highlighter: Option<Highlighter>) -> Self {
        Self { highlighter, ..Default::default() }
    }

    /// Build a finished document in one go (history load).
    pub fn from_text(text: &str, highlighter: Option<Highlighter>) -> Self {
        let mut m = Self::new(highlighter);
        m.push(text);
        m.finish();
        m
    }

    pub fn push(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.tail_src.push_str(delta);
        self.tail_dirty = true;
        self.scan();
        if let Some(b) = self.boundary.take() {
            self.commit(b);
        }
    }

    /// Stream ended: everything becomes committed (and gets highlighted).
    pub fn finish(&mut self) {
        let n = self.tail_src.len();
        if n > 0 {
            self.commit(n);
        }
        self.tail.clear();
        self.tail_dirty = false;
    }

    /// Re-parse the tail if text arrived since the last refresh. Call once per frame, not per delta.
    pub fn refresh(&mut self) {
        if !self.tail_dirty {
            return;
        }
        self.tail_dirty = false;
        self.parsed_bytes += self.tail_src.len();
        self.tail = parse_blocks(&self.tail_src);
    }

    pub fn committed(&self) -> &[Arc<Block>] {
        &self.committed
    }

    pub fn tail(&self) -> &[Block] {
        &self.tail
    }

    pub fn is_empty(&self) -> bool {
        self.committed.is_empty() && self.tail_src.trim().is_empty()
    }

    fn commit(&mut self, upto: usize) {
        let chunk: String = self.tail_src.drain(..upto).collect();
        self.scanned = self.scanned.saturating_sub(upto);
        self.parsed_bytes += chunk.len();
        for b in parse_blocks(&chunk) {
            if let Some(h) = &self.highlighter {
                b.for_each_code(&mut |c| h.request(c));
            }
            self.committed.push(Arc::new(b));
        }
        self.tail_dirty = !self.tail_src.is_empty();
        if self.tail_src.is_empty() {
            self.tail.clear();
        }
        // The boundary scan state referred to the drained prefix; rescan what is left.
        self.scanned = 0;
        self.open = Open::default();
        self.boundary = None;
        self.scan();
        if let Some(b) = self.boundary.take() {
            self.commit(b);
        }
    }

    /// Advance over complete lines of `tail_src`, tracking fences; remember the last block boundary.
    fn scan(&mut self) {
        while let Some(rel) = self.tail_src[self.scanned..].find('\n') {
            let end = self.scanned + rel + 1;
            let line = &self.tail_src[self.scanned..end - 1];
            if let Some(b) = self.open.line(line, self.scanned, end) {
                self.boundary = Some(b);
            }
            self.scanned = end;
        }
    }
}

impl Open {
    /// Take one complete line spanning `start..end`; returns a boundary it settles.
    fn line(&mut self, line: &str, start: usize, end: usize) -> Option<usize> {
        let t = line.trim_end_matches('\r');
        let blank = t.trim().is_empty();
        let (col, rest) = indent(t);
        if let Some(f) = self.fence {
            // A fence inside a list item ends with the item, closed or not.
            let item_ended = !blank && self.list_col.is_some_and(|c| col < c && f.col >= c);
            if !item_ended {
                let max = if self.list_col.is_some() { f.col + 3 } else { 3 };
                if col <= max && fence_close(rest, f.ch, f.len) {
                    self.fence = None;
                }
                return None;
            }
            self.fence = None;
        }
        if blank {
            // A blank line after some content: the boundary is just after it.
            if start == 0 {
                return None;
            }
            if self.list_col.is_none() && !self.indented {
                return Some(end);
            }
            self.pending = Some(end);
            return None;
        }
        let mut settled = None;
        if let Some(p) = self.pending.take() {
            let continues = col >= if self.list_col.is_some() { 2 } else { 4 };
            if !continues {
                *self = Open::default();
                settled = Some(p);
            }
        }
        let (mut at, mut body) = (col, rest);
        if col <= 3 || self.list_col.is_some() {
            while let Some((width, after)) = list_marker(body) {
                at += width;
                body = after;
                self.list_col = Some(self.list_col.map_or(at, |c| c.min(at)));
            }
        }
        if col >= 4 && self.list_col.is_none() {
            self.indented = true;
        } else if let Some((ch, len)) = fence_open(body) {
            self.fence = Some(Fence { ch, len, col: at });
        }
        settled
    }
}

/// Leading whitespace as a column count (tabs stop every four), and what follows it.
fn indent(t: &str) -> (usize, &str) {
    let mut col = 0;
    for (i, c) in t.bytes().enumerate() {
        match c {
            b' ' => col += 1,
            b'\t' => col += 4 - col % 4,
            _ => return (col, &t[i..]),
        }
    }
    (col, "")
}

/// A bullet or ordered list marker at the start of `t`: its width up to the item's content, and the content.
fn list_marker(t: &str) -> Option<(usize, &str)> {
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let mark = match t.as_bytes().get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => 1,
        b'.' | b')' if (1..=9).contains(&digits) => digits + 1,
        _ => return None,
    };
    let after = &t[mark..];
    let body = after.trim_start_matches([' ', '\t']);
    let gap = after.len() - body.len();
    (after.is_empty() || gap > 0).then(|| (mark + gap.max(1), body))
}

fn fence_open(t: &str) -> Option<(u8, usize)> {
    let b = t.as_bytes();
    let ch = *b.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let n = b.iter().take_while(|&&c| c == ch).count();
    if n < 3 {
        return None;
    }
    // a backtick fence's info string may not contain backticks (otherwise it is inline code)
    if ch == b'`' && t[n..].contains('`') {
        return None;
    }
    Some((ch, n))
}

fn fence_close(t: &str, ch: u8, len: usize) -> bool {
    let b = t.as_bytes();
    let n = b.iter().take_while(|&&c| c == ch).count();
    n >= len && t[n..].trim().is_empty()
}
