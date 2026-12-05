//! Streaming markdown: finished blocks are parsed once and never touched again; only the open tail is re-parsed.
//!
//! Block boundary = a blank line that is not inside a fenced code block. Everything before the last such boundary is
//! "committed" (parsed, frozen behind `Arc`). The text after it is the tail, re-parsed (cheaply: it is one block)
//! whenever new text arrived and the UI asks for a refresh.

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
    fence: Option<(u8, usize)>,
    boundary: Option<usize>,
    highlighter: Option<Highlighter>,
    /// Diagnostics: how many bytes were handed to the markdown parser in total.
    pub parsed_bytes: usize,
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
        self.fence = None;
        self.boundary = None;
        self.scan();
        if let Some(b) = self.boundary.take() {
            self.commit(b);
        }
    }

    /// Advance over complete lines of `tail_src`, tracking fences; remember the last blank line outside a fence.
    fn scan(&mut self) {
        while let Some(rel) = self.tail_src[self.scanned..].find('\n') {
            let end = self.scanned + rel + 1;
            let line = &self.tail_src[self.scanned..end - 1];
            let t = line.trim_end_matches('\r');
            let trimmed = t.trim_start_matches(' ');
            let indent_ok = t.len() - trimmed.len() <= 3;
            match self.fence {
                None => {
                    if indent_ok {
                        if let Some(f) = fence_open(trimmed) {
                            self.fence = Some(f);
                        }
                    }
                    if self.fence.is_none() && t.trim().is_empty() && self.scanned > 0 {
                        // blank line after some content: boundary is just after it
                        self.boundary = Some(end);
                    }
                }
                Some((ch, len)) => {
                    if indent_ok && fence_close(trimmed, ch, len) {
                        self.fence = None;
                    }
                }
            }
            self.scanned = end;
        }
    }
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
