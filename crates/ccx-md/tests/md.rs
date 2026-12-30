use ccx_md::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DOC: &str = "# Title\n\nSome **bold**, *italic*, `code` and a [link](https://x.y).\n\n- one\n- two with `c`\n\n1. first\n2. second\n\n> quoted text\n\n```rust\nfn main() {\n\n    let x = 1; // blank line above is inside the fence\n}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\nLast paragraph.\n";

fn text(i: &Inline) -> &str {
    &i.text
}

#[test]
fn parses_the_basic_blocks() {
    let b = parse_blocks(DOC);
    assert!(matches!(&b[0], Block::Heading { level: 1, text } if text.text == "Title"));
    let Block::Paragraph(p) = &b[1] else { panic!("{:?}", b[1]) };
    assert_eq!(text(p), "Some bold, italic, code and a link.");
    assert!(p.runs.iter().any(|(r, s)| s.bold && &p.text[r.clone()] == "bold"));
    assert!(p.runs.iter().any(|(r, s)| s.italic && &p.text[r.clone()] == "italic"));
    assert!(p.runs.iter().any(|(r, s)| s.code && &p.text[r.clone()] == "code"));
    assert!(p.runs.iter().any(|(r, s)| s.link.as_deref() == Some("https://x.y") && &p.text[r.clone()] == "link"));
    let Block::List { start: None, items } = &b[2] else { panic!() };
    assert_eq!(items.len(), 2);
    assert!(matches!(&items[1][0], Block::Paragraph(p) if p.text == "two with c"));
    assert!(matches!(&b[3], Block::List { start: Some(1), items } if items.len() == 2));
    assert!(matches!(&b[4], Block::Quote(q) if matches!(&q[0], Block::Paragraph(p) if p.text == "quoted text")));
    let Block::Code(c) = &b[5] else { panic!() };
    assert_eq!(c.lang.as_deref(), Some("rust"));
    assert!(c.text.starts_with("fn main()") && c.text.ends_with('}') && c.text.contains("\n\n"));
    assert!(matches!(&b[6], Block::Table { head, rows, .. } if head.len() == 2 && rows.len() == 1 && rows[0][1].text == "2"));
    assert!(matches!(b[7], Block::Rule));
    assert!(matches!(&b[8], Block::Paragraph(p) if p.text == "Last paragraph."));
}

#[test]
fn link_to_a_path_with_spaces_is_still_a_link() {
    let b = parse_blocks("In [rows.rs](C:\\Users\\A B\\dev\\rows.rs:893). Next.\n\n```\n[x](a b)\n```\n");
    let Block::Paragraph(p) = &b[0] else { panic!("{:?}", b[0]) };
    assert_eq!(p.text, "In rows.rs. Next.");
    assert!(p.runs.iter().any(|(_, s)| s.link.as_deref() == Some("C:\\Users\\A B\\dev\\rows.rs:893")));
    let Block::Code(c) = &b[1] else { panic!() };
    assert_eq!(c.text.trim(), "[x](a b)");
}

#[test]
fn nested_lists_and_code_in_items() {
    let b = parse_blocks("- a\n  - b\n  - c\n- d\n\n  ```py\n  x = 1\n  ```\n");
    let Block::List { items, .. } = &b[0] else { panic!("{b:?}") };
    assert_eq!(items.len(), 2);
    assert!(items[0].iter().any(|x| matches!(x, Block::List { items, .. } if items.len() == 2)));
    assert!(items[1].iter().any(|x| matches!(x, Block::Code(c) if c.lang.as_deref() == Some("py"))));
}

fn blocks_of(m: &IncrementalMd) -> Vec<Block> {
    m.committed().iter().map(|b| (**b).clone()).chain(m.tail().iter().cloned()).collect()
}

#[test]
fn incremental_matches_one_shot_for_any_chunking() {
    // Lists with blank lines inside are a documented difference, so this document has none.
    let want = parse_blocks(DOC);
    for chunk in [1usize, 2, 3, 7, 16, 64, 1000] {
        let mut m = IncrementalMd::new(None);
        let bytes = DOC.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let mut j = (i + chunk).min(bytes.len());
            while !DOC.is_char_boundary(j) {
                j += 1;
            }
            m.push(&DOC[i..j]);
            m.refresh();
            i = j;
        }
        let mid = blocks_of(&m);
        assert!(!mid.is_empty());
        m.finish();
        assert_eq!(blocks_of(&m), want, "chunk={chunk}");
    }
}

#[test]
fn finished_blocks_are_never_reparsed() {
    let mut m = IncrementalMd::new(None);
    let mut seen: Vec<Arc<Block>> = Vec::new();
    for i in 0..50 {
        for piece in [format!("Paragraph number {i} with "), "some words".to_owned(), " in it.\n\n".to_owned()] {
            m.push(&piece);
            m.refresh();
            // everything committed before stays pointer-identical
            for (a, b) in seen.iter().zip(m.committed()) {
                assert!(Arc::ptr_eq(a, b), "committed block was rebuilt");
            }
            seen = m.committed().to_vec();
        }
    }
    assert_eq!(m.committed().len(), 50);
    // Work done is linear in the document, not quadratic: each byte is parsed at most twice (once as tail, once committed)
    // plus per-refresh tail re-parses, which are bounded by one paragraph each.
    let total: usize = (0..50).map(|i| format!("Paragraph number {i} with some words in it.\n\n").len()).sum();
    assert!(m.parsed_bytes < total * 6, "parsed {} bytes for a {} byte document", m.parsed_bytes, total);
}

#[test]
fn unclosed_fence_streams_as_code_and_blank_lines_inside_do_not_commit() {
    let mut m = IncrementalMd::new(None);
    m.push("Intro.\n\n```rust\nfn a() {}\n\nfn b() {}\n");
    m.refresh();
    assert_eq!(m.committed().len(), 1, "only the intro is committed");
    assert!(matches!(&m.tail()[0], Block::Code(c) if c.text.contains("fn b()")));
    m.push("```\n");
    m.finish();
    assert_eq!(m.committed().len(), 2);
    assert!(matches!(&*m.committed()[1], Block::Code(c) if c.text == "fn a() {}\n\nfn b() {}"));
}

#[test]
fn highlighting_runs_off_thread_and_fills_the_cell() {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = Highlighter::spawn(move || {
        let _ = tx.send(());
    });
    let mut m = IncrementalMd::new(Some(h));
    m.push("```rust\nfn main() { let s = \"hi\"; } // c\n```\n\ntail");
    m.refresh();
    let Block::Code(c) = &*m.committed()[0] else { panic!() };
    rx.recv_timeout(Duration::from_secs(10)).expect("highlight never finished");
    let runs = c.hl.get().expect("cell empty");
    let src = &c.text;
    let has = |tok: Token, s: &str| runs.iter().any(|r| r.token == tok && &src[r.start as usize..r.end as usize] == s);
    assert!(has(Token::Keyword, "fn"), "{runs:?}");
    assert!(has(Token::String, "\"hi\""), "{runs:?}");
    assert!(runs.iter().any(|r| r.token == Token::Comment));
    // runs are sorted and non-overlapping
    assert!(runs.windows(2).all(|w| w[0].end <= w[1].start));
}

#[test]
fn engine_supports_the_advertised_languages_and_skips_unknown() {
    let mut e = Engine::default();
    for (lang, src) in [
        ("rust", "let x = 1;"),
        ("py", "def f(): return 1"),
        ("js", "const a = () => 1;"),
        ("json", "{\"a\": [1, true]}"),
        ("bash", "echo \"hi\" | grep h"),
        ("toml", "a = 1\n[t]\nb = \"x\""),
    ] {
        let runs = e.highlight(lang, src).unwrap_or_else(|| panic!("{lang} failed"));
        assert!(!runs.is_empty(), "{lang} produced no tokens");
        assert!(runs.iter().all(|r| (r.end as usize) <= src.len() && r.start < r.end));
    }
    assert!(e.highlight("brainfuck", "+++").is_none());
    assert!(!Engine::supports("brainfuck"));
}

#[test]
fn highlight_is_fast_enough_to_not_matter() {
    let mut e = Engine::default();
    let src = "fn main() {\n    let v: Vec<u32> = (0..10).collect();\n    println!(\"{}\", v.len());\n}\n".repeat(20);
    e.highlight("rust", &src); // warm (grammar load)
    let t = Instant::now();
    for _ in 0..20 {
        e.highlight("rust", &src).unwrap();
    }
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[test]
fn prettier_typography_images_comments_and_table_alignment() {
    let b = parse_blocks("\"Quoted\" -- and... done\n\n![a cat](https://x.y/c.png) <!-- hidden -->\n\n| l | c | r |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n");
    let Block::Paragraph(p) = &b[0] else { panic!("{b:?}") };
    assert_eq!(p.text, "\u{201c}Quoted\u{201d} \u{2013} and\u{2026} done");
    let Block::Paragraph(p) = &b[1] else { panic!("{b:?}") };
    assert_eq!(p.text.trim_end(), "🖼 a cat");
    assert!(p.runs.iter().any(|(_, s)| s.link.as_deref() == Some("https://x.y/c.png")));
    assert!(matches!(&b[2], Block::Table { aligns, .. } if aligns == &[Align::Left, Align::Center, Align::Right]));
}

#[test]
fn only_closed_comments_are_hidden_and_a_linked_image_keeps_its_link() {
    let said = |src: &str| {
        parse_blocks(src).iter().map(|b| match b {
            Block::Paragraph(p) => p.text.trim().to_owned(),
            b => panic!("{b:?}"),
        }).collect::<Vec<_>>()
    };
    assert_eq!(said("<!-- a\n\nb\n-->\nafter"), ["after"]);
    assert_eq!(said("<!-- x --> kept\n"), ["kept"]);
    assert_eq!(said("<!-- never closed\nmore text"), ["<!-- never closed\nmore text"]);
    assert_eq!(said("a <!-- x --> b"), ["a  b"]);
    let b = parse_blocks("[![logo](i.png)](https://x.y)");
    let Block::Paragraph(p) = &b[0] else { panic!("{b:?}") };
    assert!(p.runs.iter().all(|(_, s)| s.link.as_deref() == Some("https://x.y")), "{p:?}");
}
