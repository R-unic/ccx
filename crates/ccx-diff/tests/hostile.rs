//! Hostile input for the diff cards: whatever the texts, the hunks must describe them exactly and arrive within a frame.

use ccx_diff::*;
use serde_json::json;
use std::time::{Duration, Instant};

/// xorshift: repeatable without a dependency.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Every line shown is the line at that number, spans rebuild it, and the counts match the rows.
fn check(old: &str, new: &str, context: usize) -> FileDiff {
    let d = diff_text(old, new, context);
    // `\n`, `\r\n` and a lone `\r` each end a line.
    let split = |s: &str| -> Vec<String> {
        let mut lines: Vec<String> = s.replace("\r\n", "\n").split(['\n', '\r']).map(str::to_owned).collect();
        if lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    };
    let (o, n) = (split(old), split(new));
    let (mut added, mut removed) = (0, 0);
    for l in d.hunks.iter().flat_map(|h| &h.lines) {
        match l.kind {
            Kind::Added => {
                added += 1;
                assert_eq!(l.text(), n[l.new_no.unwrap() - 1], "old={old:?} new={new:?}");
            }
            Kind::Removed => {
                removed += 1;
                assert_eq!(l.text(), o[l.old_no.unwrap() - 1], "old={old:?} new={new:?}");
            }
            // An unchanged line is shown once, from either side.
            Kind::Context => assert!(l.text() == o[l.old_no.unwrap() - 1] && l.text() == n[l.new_no.unwrap() - 1], "old={old:?} new={new:?}"),
        }
    }
    assert_eq!((added, removed), (d.added, d.removed), "old={old:?} new={new:?}");
    assert_eq!(d.hunks.is_empty(), old == new, "old={old:?} new={new:?}");
    d
}

#[test]
fn random_texts_are_described_exactly() {
    const ATOMS: &[&str] = &["a", "b", "c", " ", "(", ")", "_", "é", "🎉", "\n", "\n", "\n", "\r\n", "\r", "\t", "\0"];
    let mut r = Rng(7);
    for _ in 0..4000 {
        let text = |r: &mut Rng| -> String { (0..r.below(24)).map(|_| ATOMS[r.below(ATOMS.len())]).collect() };
        let (a, b) = (text(&mut r), text(&mut r));
        check(&a, &b, r.below(4));
        check(&a, &a, 3);
    }
}

#[test]
fn adding_after_an_unterminated_last_line_leaves_that_line_alone() {
    // Edit inputs rarely end in a newline.
    let d = check("fn a() {\n}", "fn a() {\n}\nfn b() {}", 2);
    assert_eq!((d.added, d.removed), (1, 0), "{d:?}");
    let d = check("x\ny\nz", "x\ny", 2);
    assert_eq!((d.added, d.removed), (0, 1), "{d:?}");
}

#[test]
fn a_change_of_only_the_final_newline_is_still_a_change() {
    let d = diff_text("a", "a\n", 2);
    assert_eq!((d.added, d.removed, d.hunks.len()), (1, 1, 1));
}

#[test]
fn completely_different_large_texts_do_not_stall() {
    let old: String = (0..30_000).map(|i| format!("a{i}\n")).collect();
    let new: String = (0..30_000).map(|i| format!("b{i}\n")).collect();
    assert!(old.len() + new.len() < MAX_DIFF_BYTES);
    let t = Instant::now();
    let d = diff_text(&old, &new, 3);
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert_eq!((d.added, d.removed), (30_000, 30_000));
}

#[test]
fn many_large_edits_in_one_call_are_capped_together() {
    let piece = "line\n".repeat(20_000);
    let edits: Vec<_> = (0..40).map(|_| json!({"old_string": piece, "new_string": format!("{piece}x\n")})).collect();
    let p = preview_for_tool("MultiEdit", &json!({"file_path": "a", "edits": edits})).unwrap();
    assert!(p.diff.too_large && p.diff.hunks.is_empty(), "{} hunks", p.diff.hunks.len());
    assert!(p.diff.added > 0 && p.diff.removed > 0);
}

#[test]
fn wrong_shapes_never_panic() {
    for name in ["Edit", "MultiEdit", "Write", "", "edit"] {
        for input in [
            json!(null),
            json!([]),
            json!(1),
            json!({}),
            json!({"file_path": 1}),
            json!({"file_path": "a", "old_string": 1, "new_string": 2, "content": {}, "edits": "no"}),
            json!({"file_path": "a", "edits": [null, 1, [], {}, {"old_string": "a"}]}),
        ] {
            let _ = preview_for_tool(name, &input);
        }
    }
}
