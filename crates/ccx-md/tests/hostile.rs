//! Hostile input: streaming must agree with a one-shot parse however the text is cut, and no input may panic or
//! build a tree deep enough to overflow the stack.

use ccx_md::*;

fn blocks_of(m: &IncrementalMd) -> Vec<Block> {
    m.committed().iter().map(|b| (**b).clone()).chain(m.tail().iter().cloned()).collect()
}

fn stream(src: &str, mut next_len: impl FnMut() -> usize) -> Vec<Block> {
    let mut m = IncrementalMd::new(None);
    let mut i = 0;
    while i < src.len() {
        let mut j = (i + next_len().max(1)).min(src.len());
        while !src.is_char_boundary(j) {
            j += 1;
        }
        m.push(&src[i..j]);
        m.refresh();
        i = j;
    }
    m.finish();
    blocks_of(&m)
}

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

fn assert_streams_like_one_shot(src: &str) {
    let want = parse_blocks(src);
    for chunk in [1usize, 2, 3, 5, 11, 4096] {
        assert_eq!(stream(src, || chunk), want, "chunk={chunk} src={src:?}");
    }
}

#[test]
fn indented_code_keeps_its_blank_lines() {
    assert_streams_like_one_shot("Intro:\n\n    first\n\n    second\n\ndone\n");
}

#[test]
fn a_fence_nested_deep_in_a_list_keeps_its_blank_lines() {
    assert_streams_like_one_shot("1. step\n   - detail\n\n     ```rust\n     fn a() {}\n\n     fn b() {}\n     ```\n\nafter\n");
}

#[test]
fn a_list_item_keeps_its_second_paragraph() {
    assert_streams_like_one_shot("- item\n\n  more about the item\n\n  and more\n\nafter\n");
    assert_streams_like_one_shot("10. item\n\n    more about the item\n\nafter\n");
}

#[test]
fn a_fence_opened_on_the_list_marker_line() {
    assert_streams_like_one_shot("- ```sh\n  echo a\n\n  echo b\n  ```\n\nafter\n\nmore\n");
    assert_streams_like_one_shot("1. ```\n   a\n\n   b\n   ```\n\nafter\n");
}

#[test]
fn text_after_a_fence_on_a_marker_line_still_commits() {
    let mut m = IncrementalMd::new(None);
    m.push("- ```\n  x\n  ```\n\nfirst\n\nsecond\n\n");
    assert!(m.committed().len() >= 2, "the closing fence was taken for an opening one: {}", m.committed().len());
}

#[test]
fn an_unclosed_fence_in_a_list_ends_with_the_list() {
    let mut m = IncrementalMd::new(None);
    m.push("- a\n  ```\n  x\nback at the margin\n\nnext\n\n");
    assert!(m.committed().len() >= 2, "{}", m.committed().len());
    assert_streams_like_one_shot("- a\n  ```\n  x\nback at the margin\n\nnext\n");
}

#[test]
fn html_blocks_do_not_run_into_each_other() {
    let b = parse_blocks("<div>one</div>\n\n<div>two</div>\n");
    assert_eq!(b.len(), 2, "{b:?}");
    for x in &b {
        let Block::Paragraph(p) = x else { panic!("{x:?}") };
        assert!(!p.text.ends_with('\n'), "{:?}", p.text);
    }
    assert_streams_like_one_shot("<div>one</div>\n\n<!-- note -->\n\ntext\n");
}

const PIECES: &[&str] = &[
    "plain words here",
    "# heading",
    "**bold** and `co de` and [a link](http://x.y/z)",
    "two lines\nof one paragraph",
    "- a\n- b\n  - c",
    "- parent\n\n  child paragraph",
    "1. one\n2. two\n\n       indented under two",
    "> quote\n> still quote",
    "> ```\n> in a quote\n>\n> after a gap\n> ```",
    "```rust\nfn a() {}\n\n\nfn b() {}\n```",
    "~~~\n```\n\nnot closed by backticks\n```\n~~~",
    "````\n```\n\ninner\n```\n````",
    "    indented\n\n    code",
    "- ```\n  x\n\n  y\n  ```",
    "* x\n\n      code in item\n\n      more",
    "| a | b |\n|---|---|\n| 1 | 2 |",
    "---",
    "<div>\nhtml\n</div>",
    "Ünïcödé 日本語 🎉 *émph*",
    "line with hard break  \nnext",
    "setext\n===",
];

/// Lists next to each other join into one loose list when parsed at once, which streaming deliberately does not do.
fn is_list(p: &str) -> bool {
    p.starts_with(['-', '*']) && !p.starts_with("---") || p.starts_with("1.")
}

#[test]
fn random_documents_stream_like_one_shot() {
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..600 {
        let mut doc = String::new();
        let mut prev_list = false;
        for _ in 0..1 + r.below(6) {
            let mut p = PIECES[r.below(PIECES.len())];
            // After a list, an indented block belongs to the list and a second list joins it.
            while prev_list && (is_list(p) || p.starts_with(' ')) {
                p = PIECES[r.below(PIECES.len())];
            }
            prev_list = is_list(p);
            doc.push_str(p);
            doc.push_str("\n\n");
        }
        let crlf = round % 3 == 0;
        let doc = if crlf { doc.replace('\n', "\r\n") } else { doc };
        let want = parse_blocks(&doc);
        let seed = r.below(1 << 30) as u64 + 1;
        let mut cut = Rng(seed);
        assert_eq!(stream(&doc, || 1 + cut.below(9)), want, "round={round} seed={seed} doc={doc:?}");
    }
}

#[test]
fn garbage_never_panics_and_runs_stay_on_char_boundaries() {
    const ATOMS: &[&str] = &[
        "`", "```", "~~~", "*", "**", "_", "~~", "[", "]", "(", ")", "<", ">", "|", "-", "+", "#", "1.", "!", "\\", "&amp;",
        " ", "  ", "    ", "\t", "\n", "\n\n", "\r\n", "\r", "\0", "é", "🎉", "\u{200b}", "\u{feff}", "a", "[x]", "---", "===",
    ];
    fn check(b: &Block) {
        let inline = |i: &Inline| {
            let mut end = 0;
            for (r, _) in &i.runs {
                assert!(r.start >= end && r.start < r.end && r.end <= i.text.len(), "{:?} in {:?}", r, i.text);
                assert!(i.text.is_char_boundary(r.start) && i.text.is_char_boundary(r.end));
                end = r.end;
            }
        };
        match b {
            Block::Heading { text, .. } | Block::Paragraph(text) => inline(text),
            Block::List { items, .. } => items.iter().flatten().for_each(check),
            Block::Quote(v) => v.iter().for_each(check),
            Block::Table { head, rows, .. } => head.iter().chain(rows.iter().flatten()).for_each(inline),
            Block::Code(_) | Block::Rule => {}
        }
    }
    let mut r = Rng(42);
    for _ in 0..4000 {
        let doc: String = (0..r.below(40)).map(|_| ATOMS[r.below(ATOMS.len())]).collect();
        parse_blocks(&doc).iter().for_each(check);
        let mut cut = Rng(r.below(1 << 30) as u64 + 1);
        stream(&doc, || 1 + cut.below(5)).iter().for_each(check);
    }
}

#[test]
fn absurd_nesting_does_not_overflow_the_stack() {
    for src in [
        ">".repeat(50_000) + " deep",
        "- ".repeat(20_000) + "deep",
        "> - ".repeat(10_000) + "deep",
        "*".repeat(100_000),
        "[".repeat(100_000),
    ] {
        let b = parse_blocks(&src);
        let copy = b.clone();
        assert!(copy == b);
        let mut m = IncrementalMd::from_text(&src, None);
        m.refresh();
    }
}

#[test]
fn text_inside_too_deep_nesting_is_not_lost() {
    let src = ">".repeat(500) + " needle\n";
    fn find(b: &Block) -> bool {
        match b {
            Block::Paragraph(p) => p.text.contains("needle"),
            Block::Quote(v) => v.iter().any(find),
            _ => false,
        }
    }
    assert!(parse_blocks(&src).iter().any(find));
}
