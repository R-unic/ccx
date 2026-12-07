//! Pure text-editing helpers on `&str` + byte offsets (no UI types), so they can be unit tested.

use unicode_segmentation::UnicodeSegmentation;

pub fn prev_boundary(s: &str, ix: usize) -> usize {
    s.grapheme_indices(true).rev().find_map(|(i, _)| (i < ix).then_some(i)).unwrap_or(0)
}

pub fn next_boundary(s: &str, ix: usize) -> usize {
    s.grapheme_indices(true).find_map(|(i, _)| (i > ix).then_some(i)).unwrap_or(s.len())
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Start of the word to the left (skips whitespace first), Ctrl+Left semantics.
pub fn word_left(s: &str, ix: usize) -> usize {
    let head = &s[..ix];
    let mut it = head.char_indices().rev().peekable();
    while let Some(&(_, c)) = it.peek() {
        if c.is_whitespace() {
            it.next();
        } else {
            break;
        }
    }
    let Some(&(_, first)) = it.peek() else { return 0 };
    let word = is_word(first);
    let mut pos = ix.min(head.len());
    while let Some(&(i, c)) = it.peek() {
        if c.is_whitespace() || is_word(c) != word {
            break;
        }
        pos = i;
        it.next();
    }
    pos
}

/// End of the word to the right (skips whitespace first), Ctrl+Right semantics.
pub fn word_right(s: &str, ix: usize) -> usize {
    let mut it = s[ix..].char_indices().peekable();
    while let Some(&(_, c)) = it.peek() {
        if c.is_whitespace() {
            it.next();
        } else {
            break;
        }
    }
    let Some(&(_, first)) = it.peek() else { return s.len() };
    let word = is_word(first);
    while let Some(&(_, c)) = it.peek() {
        if c.is_whitespace() || is_word(c) != word {
            break;
        }
        it.next();
    }
    match it.peek() {
        Some(&(i, _)) => ix + i,
        None => s.len(),
    }
}

pub fn line_start(s: &str, ix: usize) -> usize {
    s[..ix].rfind('\n').map_or(0, |i| i + 1)
}

pub fn line_end(s: &str, ix: usize) -> usize {
    s[ix..].find('\n').map_or(s.len(), |i| ix + i)
}

/// What a click at `ix` selects: nothing (a caret), the word on a double click, the line on a triple.
pub fn click_range(s: &str, ix: usize, clicks: usize) -> std::ops::Range<usize> {
    match clicks {
        0 | 1 => ix..ix,
        2 => {
            // Hit-testing rounds to the nearest boundary, so the right half of a word's last letter (or the space past
            // the end of a line) lands just after the word: take the word before.
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let at = match (s[..ix].chars().next_back(), s[ix..].chars().next()) {
                (Some(p), n) if p != '\n' && n.is_none_or(|n| n == '\n' || (is_word(p) && !is_word(n))) => ix - p.len_utf8(),
                (_, Some('\n')) => return ix..ix,
                _ => ix,
            };
            let (a, b) = crate::select::word_at(s, at);
            a..b
        }
        _ => line_start(s, ix)..line_end(s, ix),
    }
}

pub fn offset_to_utf16(s: &str, offset: usize) -> usize {
    s[..offset.min(s.len())].chars().map(char::len_utf16).sum()
}

pub fn offset_from_utf16(s: &str, offset: usize) -> usize {
    let (mut u8o, mut u16o) = (0, 0);
    for c in s.chars() {
        if u16o >= offset {
            break;
        }
        u16o += c.len_utf16();
        u8o += c.len_utf8();
    }
    u8o
}

/// Normalise pasted text: CRLF/CR to LF.
pub fn normalize_newlines(t: &str) -> String {
    t.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod text_tests {
    use super::*;

    #[test]
    fn grapheme_navigation_does_not_split_clusters() {
        let s = "a👨‍👩‍👧b\u{301}c"; // family emoji (ZWJ sequence) and b + combining accent
        let fam = "a".len();
        let after_fam = fam + "👨‍👩‍👧".len();
        assert_eq!(next_boundary(s, 0), fam);
        assert_eq!(next_boundary(s, fam), after_fam);
        assert_eq!(prev_boundary(s, after_fam), fam);
        let after_b = after_fam + "b\u{301}".len();
        assert_eq!(next_boundary(s, after_fam), after_b);
        assert_eq!(prev_boundary(s, after_b), after_fam);
        assert_eq!(prev_boundary(s, 0), 0);
        assert_eq!(next_boundary(s, s.len()), s.len());
    }

    #[test]
    fn word_motion() {
        let s = "foo  bar_baz, qux";
        assert_eq!(word_right(s, 0), 3);
        assert_eq!(word_right(s, 3), 12); // skips spaces, runs through bar_baz
        assert_eq!(word_right(s, 12), 13); // punctuation is its own word
        assert_eq!(word_right(s, 13), s.len());
        assert_eq!(word_left(s, s.len()), 14);
        assert_eq!(word_left(s, 14), 12);
        assert_eq!(word_left(s, 12), 5);
        assert_eq!(word_left(s, 5), 0);
        assert_eq!(word_left(s, 0), 0);
        assert_eq!(word_right("", 0), 0);
    }

    #[test]
    fn double_click_takes_the_word_and_triple_the_line() {
        let s = "foo bar, baz\n\nqux";
        assert_eq!(click_range(s, 5, 1), 5..5);
        assert_eq!(click_range(s, 4, 2), 4..7);
        assert_eq!(click_range(s, 7, 2), 4..7); // right half of the last letter
        assert_eq!(click_range(s, 8, 2), 8..9); // the space itself
        assert_eq!(click_range(s, 12, 2), 9..12); // past the end of a line
        assert_eq!(click_range(s, 13, 2), 13..13); // empty line
        assert_eq!(click_range(s, s.len(), 2), 14..17);
        assert_eq!(click_range("", 0, 2), 0..0);
        assert_eq!(click_range(s, 5, 3), 0..12);
        assert_eq!(click_range(s, 15, 4), 14..17);
    }

    #[test]
    fn lines_and_utf16() {
        let s = "one\ntwo\n\nfour";
        assert_eq!(line_start(s, 5), 4);
        assert_eq!(line_end(s, 5), 7);
        assert_eq!(line_start(s, 8), 8);
        assert_eq!(line_end(s, 8), 8);
        assert_eq!(line_end(s, 9), s.len());
        let e = "a😀b"; // 😀 is 4 bytes, 2 UTF-16 units
        assert_eq!(offset_to_utf16(e, 5), 3);
        assert_eq!(offset_from_utf16(e, 3), 5);
        assert_eq!(offset_from_utf16(e, 99), e.len());
        assert_eq!(normalize_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
    }
}

/// Text + selection, for undo/redo.
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub text: String,
    pub sel: std::ops::Range<usize>,
}

/// Undo/redo stack. Consecutive "typing" edits coalesce into one step (so Ctrl+Z removes a word, not a letter).
#[derive(Default)]
pub struct History {
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    typing: bool,
}

const HISTORY_CAP: usize = 200;

impl History {
    /// Call with the state *before* an edit is applied.
    pub fn record(&mut self, before: Snap, typing: bool) {
        if !(typing && self.typing && !self.undo.is_empty()) {
            self.undo.push(before);
            if self.undo.len() > HISTORY_CAP {
                self.undo.remove(0);
            }
        }
        self.typing = typing;
        self.redo.clear();
    }
    /// A cursor move or selection change ends the current typing run.
    pub fn break_run(&mut self) {
        self.typing = false;
    }
    pub fn undo(&mut self, current: Snap) -> Option<Snap> {
        let s = self.undo.pop()?;
        self.redo.push(current);
        self.typing = false;
        Some(s)
    }
    pub fn redo(&mut self, current: Snap) -> Option<Snap> {
        let s = self.redo.pop()?;
        self.undo.push(current);
        self.typing = false;
        Some(s)
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Is this edit part of a typing run (a short, whitespace-free insertion at the cursor)?
pub fn is_typing(replaced_empty: bool, inserted: &str) -> bool {
    replaced_empty && !inserted.is_empty() && inserted.len() <= 8 && !inserted.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(t: &str) -> Snap {
        Snap { text: t.into(), sel: t.len()..t.len() }
    }

    #[test]
    fn typing_coalesces_and_undo_redo_round_trips() {
        let mut h = History::default();
        let mut text = String::new();
        for ch in ["h", "e", "l", "l", "o"] {
            h.record(snap(&text), is_typing(true, ch));
            text.push_str(ch);
        }
        h.break_run();
        h.record(snap(&text), is_typing(true, " ")); // whitespace starts a new step
        text.push(' ');
        assert_eq!(h.undo(snap(&text)).unwrap().text, "hello");
        assert_eq!(h.undo(snap("hello")).unwrap().text, "");
        assert!(h.undo(snap("")).is_none());
        assert_eq!(h.redo(snap("")).unwrap().text, "hello");
        assert_eq!(h.redo(snap("hello")).unwrap().text, "hello ");
        assert!(h.redo(snap("hello ")).is_none());
    }

    #[test]
    fn new_edit_clears_redo_and_cap_holds() {
        let mut h = History::default();
        h.record(snap("a"), false);
        h.undo(snap("ab"));
        h.record(snap("a"), false);
        assert!(h.redo(snap("x")).is_none());
        for i in 0..500 {
            h.record(snap(&i.to_string()), false);
        }
        let mut n = 0;
        while h.undo(snap("")).is_some() {
            n += 1;
        }
        assert_eq!(n, HISTORY_CAP);
    }
}
