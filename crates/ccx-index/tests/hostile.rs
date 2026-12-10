//! Hostile tests: search text no one would type on purpose, quoted filter values, and impossible dates.

use ccx_index::{day_string, parse_query, parse_ts, Index, Options};
use std::sync::atomic::AtomicBool;

fn indexed(lines: &[String]) -> (tempfile::TempDir, Index) {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("p")).unwrap();
    std::fs::write(d.path().join("p").join("s1.jsonl"), lines.join("\n") + "\n").unwrap();
    let mut ix = Index::open_in_memory().unwrap();
    ix.update(d.path(), Options::default(), &AtomicBool::new(false)).unwrap();
    (d, ix)
}

fn edit(file: &str, cwd: &str) -> String {
    serde_json::json!({
        "type": "assistant", "uuid": "u1", "timestamp": "2026-12-05T06:00:00Z", "cwd": cwd,
        "message": { "content": [{ "type": "tool_use", "id": "t1", "name": "Edit", "input": { "file_path": file, "new_string": "hello world" } }] }
    })
    .to_string()
}

#[test]
fn a_filter_value_may_be_quoted() {
    let q = parse_query(r#"file:"my docs/a b.rs" env:"My App" "file:not a filter""#);
    assert_eq!((q.file.as_deref(), q.env.as_deref()), (Some("my docs/a b.rs"), Some("my app")));
    assert_eq!(q.terms, [("file:not a filter".to_owned(), true)]);
    let (_d, ix) = indexed(&[edit(r"C:\w\my docs\a b.rs", r"C:\w\My App")]);
    assert_eq!(ix.search(r#"file:"my docs/a b.rs""#, 10).unwrap().len(), 1);
    assert_eq!(ix.search(r#"env:"my app""#, 10).unwrap().len(), 1);
}

#[test]
fn an_environment_with_accents_is_found() {
    let (_d, ix) = indexed(&[edit("a.rs", r"C:\w\Über")]);
    assert_eq!(ix.search("env:Über", 10).unwrap().len(), 1);
    assert_eq!(ix.search("env:Über hello", 10).unwrap().len(), 1);
}

#[test]
fn no_search_text_is_an_error_or_a_panic() {
    let (_d, ix) = indexed(&[edit("a.rs", r"C:\w\ccx")]);
    let parts = ["\"", "'", " ", "*", ":", "-", "+", "^", "(", ")", "{", "}", "\\", "%", "_", "\0", "AND", "OR", "NOT", "NEAR", "tool", "file", "env", "role", "kind", "session", "after", "before", "T", "2026", "é", "😀", "a", "99999999999999999999", "."];
    let mut s = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..4_000 {
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let q: String = (0..next() % 12).map(|_| parts[(next() % parts.len() as u64) as usize]).collect();
        if let Err(e) = ix.search(&q, 5) {
            panic!("{q:?}: {e}");
        }
        ix.sessions_editing(&q).unwrap_or_else(|e| panic!("{q:?}: {e}"));
    }
}

#[test]
fn impossible_dates_are_refused_not_overflowed() {
    for bad in ["999999999999999999-01-01", "-9999999999999999-1-1", "2026-13-01", "2026-01-32", "2026-01-01T99999999999999999:00:00", "2026-01-01T00:99999999999999999:00", "2026-01-01T00:00:1e300", "2026-01-01T-5:00", "x", "2026", ""] {
        assert_eq!(parse_ts(bad), None, "{bad}");
    }
    // An offset, east or west, is ignored rather than refused.
    let utc = parse_ts("2026-12-05T06:00:00Z").unwrap();
    for t in ["2026-12-05T06:00:00+02:00", "2026-12-05T06:00:00-05:00", "2026-12-05T06:00:00.123456789Z"] {
        assert_eq!(parse_ts(t), Some(utc), "{t}");
    }
    assert_eq!(day_string(utc), "2026-12-05");
}
