//! Line diffs with word-level highlights for the Edit/Write/MultiEdit tool cards. Pure: strings in, rows out.
//!
//! Inputs are capped (see [`MAX_DIFF_BYTES`]) so a huge Write cannot stall a frame; past the cap the diff is replaced by
//! a one-line "too large" marker and the caller shows only the counts. Within the cap, two texts with little in common
//! can still take very long to align, so the search has a deadline and then reports the rest as replaced.

use serde_json::Value;
use similar::{ChangeTag, TextDiff};
use std::borrow::Cow;
use std::time::Duration;

/// Combined old+new size above which we do not diff.
pub const MAX_DIFF_BYTES: usize = 512 * 1024;
/// Word-level highlighting is only computed for changed lines at most this long.
const MAX_WORD_LINE: usize = 400;
/// Changed line pairs that get word highlights; no card shows more.
const MAX_WORD_PAIRS: usize = 2000;
const DEADLINE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

/// A run of text inside a line; `changed` marks the part that differs from its counterpart line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
    pub spans: Vec<Span>,
}

impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hunk {
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileDiff {
    pub hunks: Vec<Hunk>,
    pub added: usize,
    pub removed: usize,
    /// Set when the input was too large to diff.
    pub too_large: bool,
}

/// Diff two texts into hunks with `context` unchanged lines around each change.
pub fn diff_text(old: &str, new: &str, context: usize) -> FileDiff {
    if old.len() + new.len() > MAX_DIFF_BYTES {
        return FileDiff {
            added: new.lines().count(),
            removed: old.lines().count(),
            too_large: true,
            hunks: Vec::new(),
        };
    }
    // A last line without its newline would not match the same line followed by more text, so give both sides one,
    // unless the final newline is the only difference.
    let eol = if old.contains("\r\n") || new.contains("\r\n") { "\r\n" } else { "\n" };
    let (mut a, mut b) = (terminated(old, eol), terminated(new, eol));
    if a == b && old != new {
        (a, b) = (old.into(), new.into());
    }
    let diff = TextDiff::configure().timeout(DEADLINE).diff_lines(&*a, &*b);
    let mut words = 0;
    let mut out = FileDiff::default();
    for group in diff.grouped_ops(context) {
        let mut hunk = Hunk::default();
        for op in &group {
            // Pair up a replace's deletions and insertions so changed words can be highlighted.
            let changes: Vec<_> = diff.iter_changes(op).collect();
            let mut i = 0;
            while i < changes.len() {
                let c = &changes[i];
                match c.tag() {
                    ChangeTag::Equal => {
                        hunk.lines.push(Line {
                            kind: Kind::Context,
                            old_no: c.old_index().map(|n| n + 1),
                            new_no: c.new_index().map(|n| n + 1),
                            spans: vec![Span { text: trim_eol(c.value()), changed: false }],
                        });
                        i += 1;
                    }
                    _ => {
                        let start = i;
                        while i < changes.len() && changes[i].tag() == ChangeTag::Delete {
                            i += 1;
                        }
                        let del_end = i;
                        while i < changes.len() && changes[i].tag() == ChangeTag::Insert {
                            i += 1;
                        }
                        let dels = &changes[start..del_end];
                        let ins = &changes[del_end..i];
                        out.removed += dels.len();
                        out.added += ins.len();
                        let pairs = dels.len().min(ins.len());
                        let mut del_lines: Vec<Line> = dels.iter().map(|c| plain(Kind::Removed, c)).collect();
                        let mut ins_lines: Vec<Line> = ins.iter().map(|c| plain(Kind::Added, c)).collect();
                        for k in 0..pairs.min(MAX_WORD_PAIRS - words) {
                            words += 1;
                            let (a, b) = (trim_eol(dels[k].value()), trim_eol(ins[k].value()));
                            if a.len() <= MAX_WORD_LINE && b.len() <= MAX_WORD_LINE {
                                let (sa, sb) = word_spans(&a, &b);
                                del_lines[k].spans = sa;
                                ins_lines[k].spans = sb;
                            }
                        }
                        hunk.lines.extend(del_lines);
                        hunk.lines.extend(ins_lines);
                    }
                }
            }
        }
        out.hunks.push(hunk);
    }
    out
}

fn terminated<'a>(s: &'a str, eol: &str) -> Cow<'a, str> {
    if s.is_empty() || s.ends_with(['\n', '\r']) {
        s.into()
    } else {
        format!("{s}{eol}").into()
    }
}

/// Drop the line ending; a lone `\r` ends a line too.
fn trim_eol(s: &str) -> String {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.strip_suffix('\r').unwrap_or(s).to_owned()
}

fn plain(kind: Kind, c: &similar::Change<&str>) -> Line {
    Line {
        kind,
        old_no: c.old_index().map(|n| n + 1),
        new_no: c.new_index().map(|n| n + 1),
        spans: vec![Span { text: trim_eol(c.value()), changed: false }],
    }
}

/// Word-level spans for a changed pair. A pair that shares almost nothing is left unhighlighted (the whole line is
/// already marked, and per-word noise would make it harder to read).
fn word_spans(a: &str, b: &str) -> (Vec<Span>, Vec<Span>) {
    let (ta, tb) = (tokens(a), tokens(b));
    let wd = TextDiff::configure().diff_slices(&ta, &tb);
    if wd.ratio() < 0.35 {
        return (vec![Span { text: a.to_owned(), changed: false }], vec![Span { text: b.to_owned(), changed: false }]);
    }
    let (mut sa, mut sb) = (Vec::new(), Vec::new());
    for c in wd.iter_all_changes() {
        match c.tag() {
            ChangeTag::Equal => {
                push_span(&mut sa, c.value(), false);
                push_span(&mut sb, c.value(), false);
            }
            ChangeTag::Delete => push_span(&mut sa, c.value(), true),
            ChangeTag::Insert => push_span(&mut sb, c.value(), true),
        }
    }
    (sa, sb)
}

/// Identifier runs, whitespace runs, and single punctuation characters.
fn tokens(s: &str) -> Vec<&str> {
    let class = |c: char| if c.is_alphanumeric() || c == '_' { 1 } else if c.is_whitespace() { 2 } else { 0 };
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<i32> = None;
    for (i, ch) in s.char_indices() {
        let k = class(ch);
        if i > start && (k == 0 || prev != Some(k)) {
            out.push(&s[start..i]);
            start = i;
        }
        prev = Some(k);
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn push_span(v: &mut Vec<Span>, text: &str, changed: bool) {
    match v.last_mut() {
        Some(l) if l.changed == changed => l.text.push_str(text),
        _ => v.push(Span { text: text.to_owned(), changed }),
    }
}

/// What a tool call changes, derived from its input alone (no file I/O).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditPreview {
    pub path: String,
    pub diff: FileDiff,
    /// `Write` creates or replaces; we cannot tell which without reading the file, so the card says "Write".
    pub is_write: bool,
}

/// Build previews for `Edit`, `MultiEdit` and `Write` inputs. Other tools return `None`.
///
/// `Edit`: one old/new pair. `MultiEdit`: the pairs are shown as consecutive hunks of one diff, each against its own
/// `old_string` (they apply in order, so a later edit may target text an earlier one produced; that is still shown
/// faithfully as a pair). `Write`: the whole content as additions (the previous content is not in the input).
pub fn preview_for_tool(name: &str, input: &Value) -> Option<EditPreview> {
    let path = input.get("file_path").and_then(Value::as_str)?.to_owned();
    let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    match name {
        "Edit" => {
            let (o, n) = (str_of(input, "old_string")?, str_of(input, "new_string")?);
            Some(EditPreview { path, diff: diff_text(&o, &n, 2), is_write: false })
        }
        "MultiEdit" => {
            let edits = input.get("edits")?.as_array()?;
            let text = |e, k| Value::get(e, k).and_then(Value::as_str);
            let pairs: Vec<(&str, &str)> = edits.iter().filter_map(|e| Some((text(e, "old_string")?, text(e, "new_string")?))).collect();
            // The size cap covers the call, not each edit.
            let too_large = pairs.iter().map(|(o, n)| o.len() + n.len()).sum::<usize>() > MAX_DIFF_BYTES;
            let mut all = FileDiff { too_large, ..FileDiff::default() };
            for (o, n) in pairs {
                if too_large {
                    all.added += n.lines().count();
                    all.removed += o.lines().count();
                    continue;
                }
                let d = diff_text(o, n, 2);
                all.added += d.added;
                all.removed += d.removed;
                all.hunks.extend(d.hunks);
            }
            Some(EditPreview { path, diff: all, is_write: false })
        }
        "Write" => {
            let c = str_of(input, "content")?;
            Some(EditPreview { path, diff: diff_text("", &c, 0), is_write: true })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(d: &FileDiff) -> Vec<Kind> {
        d.hunks.iter().flat_map(|h| h.lines.iter().map(|l| l.kind)).collect()
    }

    #[test]
    fn identical_has_no_hunks() {
        let d = diff_text("a\nb\n", "a\nb\n", 3);
        assert!(d.hunks.is_empty());
        assert_eq!((d.added, d.removed), (0, 0));
    }

    #[test]
    fn single_line_change_has_context_and_counts() {
        let d = diff_text("a\nb\nc\n", "a\nB\nc\n", 1);
        assert_eq!((d.added, d.removed), (1, 1));
        assert_eq!(kinds(&d), vec![Kind::Context, Kind::Removed, Kind::Added, Kind::Context]);
        let h = &d.hunks[0];
        assert_eq!(h.lines[1].old_no, Some(2));
        assert_eq!(h.lines[2].new_no, Some(2));
        assert_eq!(h.lines[1].text(), "b");
    }

    #[test]
    fn word_level_highlight_marks_only_the_changed_word() {
        let d = diff_text("let value = compute(a, b);\n", "let value = compute(a, c);\n", 0);
        let h = &d.hunks[0];
        let removed: Vec<_> = h.lines[0].spans.iter().filter(|s| s.changed).map(|s| s.text.as_str()).collect();
        let added: Vec<_> = h.lines[1].spans.iter().filter(|s| s.changed).map(|s| s.text.as_str()).collect();
        assert_eq!(removed, vec!["b"]);
        assert_eq!(added, vec!["c"]);
        assert_eq!(h.lines[0].text(), "let value = compute(a, b);");
    }

    #[test]
    fn unrelated_lines_are_not_word_highlighted() {
        let d = diff_text("alpha beta gamma\n", "zzz\n", 0);
        assert!(d.hunks[0].lines.iter().all(|l| l.spans.iter().all(|s| !s.changed)));
    }

    #[test]
    fn crlf_is_trimmed_from_display_text() {
        let d = diff_text("a\r\n", "b\r\n", 0);
        assert_eq!(d.hunks[0].lines[0].text(), "a");
    }

    #[test]
    fn distant_changes_make_separate_hunks() {
        let old: String = (0..40).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l2\n", "X\n").replace("l35\n", "Y\n");
        let d = diff_text(&old, &new, 2);
        assert_eq!(d.hunks.len(), 2);
        assert_eq!((d.added, d.removed), (2, 2));
    }

    #[test]
    fn oversized_input_is_not_diffed() {
        let big = "x\n".repeat(MAX_DIFF_BYTES);
        let d = diff_text("", &big, 3);
        assert!(d.too_large && d.hunks.is_empty());
        assert_eq!(d.added, MAX_DIFF_BYTES);
    }

    #[test]
    fn edit_write_and_multiedit_previews() {
        let e = preview_for_tool("Edit", &json!({"file_path":"a.rs","old_string":"x\n","new_string":"y\n"})).unwrap();
        assert_eq!((e.diff.added, e.diff.removed, e.is_write), (1, 1, false));

        let w = preview_for_tool("Write", &json!({"file_path":"a.rs","content":"1\n2\n3\n"})).unwrap();
        assert_eq!((w.diff.added, w.diff.removed, w.is_write), (3, 0, true));

        let m = preview_for_tool("MultiEdit", &json!({"file_path":"a.rs","edits":[
            {"old_string":"a\n","new_string":"b\n"},{"old_string":"c\n","new_string":"d\n"},{"bad":1}]}))
        .unwrap();
        assert_eq!((m.diff.added, m.diff.removed, m.diff.hunks.len()), (2, 2, 2));
    }

    #[test]
    fn non_edit_tools_and_bad_input_give_none() {
        assert!(preview_for_tool("Bash", &json!({"command":"ls"})).is_none());
        assert!(preview_for_tool("Edit", &json!({"file_path":"a"})).is_none());
        assert!(preview_for_tool("Edit", &json!("nope")).is_none());
    }
}
