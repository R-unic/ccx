use super::*;
use std::io::Write;
use std::sync::atomic::AtomicBool;

fn line(v: serde_json::Value) -> String {
    format!("{v}\n")
}

fn user(uuid: &str, ts: &str, cwd: &str, text: &str) -> String {
    line(serde_json::json!({"type":"user","uuid":uuid,"timestamp":ts,"cwd":cwd,"message":{"role":"user","content":[{"type":"text","text":text}]}}))
}

fn assistant_text(uuid: &str, ts: &str, id: &str, text: &str, out: i64) -> String {
    line(serde_json::json!({"type":"assistant","uuid":uuid,"timestamp":ts,"message":{"id":id,"model":"claude-haiku-5-5","role":"assistant","content":[{"type":"text","text":text}],"usage":{"input_tokens":2,"output_tokens":out,"cache_read_input_tokens":100,"cache_creation_input_tokens":10}}}))
}

fn tool_use(uuid: &str, ts: &str, id: &str, tid: &str, name: &str, input: serde_json::Value) -> String {
    line(serde_json::json!({"type":"assistant","uuid":uuid,"timestamp":ts,"message":{"id":id,"model":"claude-haiku-5-5","role":"assistant","content":[{"type":"tool_use","id":tid,"name":name,"input":input}],"usage":{"input_tokens":2,"output_tokens":5,"cache_read_input_tokens":100,"cache_creation_input_tokens":10}}}))
}

fn tool_result(uuid: &str, ts: &str, tid: &str, text: &str) -> String {
    line(serde_json::json!({"type":"user","uuid":uuid,"timestamp":ts,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":tid,"content":text}]}}))
}

fn write_session(dir: &std::path::Path, proj: &str, id: &str, body: &str) -> std::path::PathBuf {
    let d = dir.join(proj);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(format!("{id}.jsonl"));
    std::fs::write(&p, body).unwrap();
    p
}

fn sample(dir: &std::path::Path) {
    let cwd = "C:\\dev\\ccx";
    let mut body = user("u1", "2026-12-05T06:00:00Z", cwd, "please fix the borrow checker error in chat.rs");
    body += &tool_use("a1", "2026-12-05T06:00:05Z", "m1", "t1", "Edit", serde_json::json!({"file_path":"C:\\dev\\ccx\\src\\chat.rs","old_string":"a","new_string":"let widget = 1;"}));
    body += &tool_result("u2", "2026-12-05T06:00:06Z", "t1", "The file chat.rs has been updated");
    body += &tool_use("a2", "2026-12-05T06:00:07Z", "m2", "t2", "Bash", serde_json::json!({"command":"cargo test --workspace"}));
    body += &assistant_text("a3", "2026-12-05T06:00:09Z", "m3", "All tests pass now.", 40);
    write_session(dir, "p1", "s1", &body);
    write_session(dir, "p2", "s2", &user("u9", "2026-11-01T01:00:00Z", "C:\\dev\\other", "unrelated gardening question"));
}

fn fresh(dir: &std::path::Path) -> Index {
    let mut ix = Index::open_in_memory().unwrap();
    ix.update(dir, Options::default(), &AtomicBool::new(false)).unwrap();
    ix
}

#[test]
fn query_language_parses() {
    let q = parse_query(r#"tool:Bash env:CCX after:2026-11-01 role:user file:chat.rs "exact phrase" cargo bu"#);
    assert_eq!((q.tool.as_deref(), q.env.as_deref(), q.role.as_deref(), q.file.as_deref()), (Some("Bash"), Some("ccx"), Some("user"), Some("chat.rs")));
    assert_eq!(q.after, parse_ts("2026-11-01"));
    assert_eq!(q.terms, vec![("exact phrase".to_owned(), true), ("cargo".to_owned(), false), ("bu".to_owned(), false)]);
    // A quoted "tool:x" is text, an unknown key is text, and before: includes the whole day.
    assert_eq!(parse_query(r#""tool:x" foo:bar"#).terms.len(), 2);
    assert_eq!(parse_query("before:2026-12-01").before, parse_ts("2026-12-02"));
    assert_eq!(day_string(parse_ts("2026-12-05T06:48:13.586Z").unwrap()), "2026-12-05");
    assert_eq!(parse_ts("1970-01-02"), Some(86_400));
}

#[test]
fn indexes_searches_and_filters() {
    let d = tempfile::tempdir().unwrap();
    sample(d.path());
    let ix = fresh(d.path());
    assert_eq!(ix.message_count().unwrap(), 6);
    let n = |q: &str| ix.search(q, 20).unwrap().len();
    assert_eq!(n("borrow checker"), 1);
    assert!(ix.search("borrow checker", 5).unwrap()[0].snippet.contains('«'));
    assert_eq!(n("bor"), 1, "last word is a prefix");
    assert_eq!(n("\"checker error\""), 1);
    assert_eq!(n("\"error checker\""), 0);
    assert_eq!(n("tool:Bash"), 1);
    assert_eq!(n("tool:Bash cargo"), 1);
    assert_eq!(n("tool:Edit widget"), 1);
    assert_eq!(n("file:chat.rs"), 1, "only the Edit call carries the path");
    assert_eq!(n("env:ccx"), 5);
    assert_eq!(n("env:other"), 1);
    assert_eq!(n("role:user env:ccx"), 2);
    assert_eq!(n("kind:tool_result"), 1);
    assert_eq!(ix.search("kind:tool_result", 5).unwrap()[0].tool, "Edit", "a result is attributed to its tool");
    assert_eq!(n("after:2026-12-01"), 5);
    assert_eq!(n("before:2026-11-30"), 1);
    assert_eq!(n("gardening after:2026-12-01"), 0);
    // Filters only: newest first. Odd input must not error.
    assert_eq!(ix.search("env:ccx", 2).unwrap()[0].ts, parse_ts("2026-12-05T06:00:09Z").unwrap());
    for q in ["", "\"", "*", "a:b", "\"unclosed", "tool:", "-- ;", "AND OR NOT", "( )"] {
        assert!(ix.search(q, 5).is_ok(), "query {q:?}");
    }
}

#[test]
fn sessions_that_edited_a_file() {
    let d = tempfile::tempdir().unwrap();
    sample(d.path());
    let ix = fresh(d.path());
    let s = ix.sessions_editing("chat.rs").unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].0.as_str(), s[0].1.as_str()), ("s1", "ccx"));
    assert!(ix.sessions_editing("nothing.rs").unwrap().is_empty());
    // Reading is not editing.
    let d2 = tempfile::tempdir().unwrap();
    write_session(d2.path(), "p", "r1", &(user("u", "2026-12-05T06:00:00Z", "C:\\x", "look") + &tool_use("a", "2026-12-05T06:00:01Z", "m", "t", "Read", serde_json::json!({"file_path":"C:\\x\\chat.rs"}))));
    assert!(fresh(d2.path()).sessions_editing("chat.rs").unwrap().is_empty());
}

#[test]
fn incremental_update_reads_only_the_tail_and_waits_for_whole_lines() {
    let d = tempfile::tempdir().unwrap();
    let p = write_session(d.path(), "p", "s1", &user("u1", "2026-12-05T06:00:00Z", "C:\\dev\\ccx", "first message"));
    let mut ix = Index::open_in_memory().unwrap();
    let no = AtomicBool::new(false);
    assert_eq!(ix.update(d.path(), Options::default(), &no).unwrap().rows_added, 1);
    assert_eq!(ix.update(d.path(), Options::default(), &no).unwrap().files_changed, 0, "nothing new, nothing read");
    // A half-written line is left alone, then picked up once it is complete.
    let second = user("u2", "2026-12-05T06:01:00Z", "C:\\dev\\ccx", "second message");
    let (a, b) = second.split_at(20);
    std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(a.as_bytes()).unwrap();
    assert_eq!(ix.update(d.path(), Options::default(), &no).unwrap().rows_added, 0);
    std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b.as_bytes()).unwrap();
    assert_eq!(ix.update(d.path(), Options::default(), &no).unwrap().rows_added, 1);
    assert_eq!(ix.message_count().unwrap(), 2);
    // Cancelled before the first file: nothing indexed, flagged.
    let mut ix2 = Index::open_in_memory().unwrap();
    let r = ix2.update(d.path(), Options::default(), &AtomicBool::new(true)).unwrap();
    assert!(r.cancelled && ix2.message_count().unwrap() == 0);
}

#[test]
fn rebuild_gives_identical_results_and_tool_results_can_be_left_out() {
    let d = tempfile::tempdir().unwrap();
    sample(d.path());
    let mut ix = fresh(d.path());
    let before = ix.search("env:ccx", 50).unwrap();
    ix.clear().unwrap();
    assert_eq!(ix.message_count().unwrap(), 0);
    ix.update(d.path(), Options::default(), &AtomicBool::new(false)).unwrap();
    assert_eq!(ix.search("env:ccx", 50).unwrap(), before);
    let mut lean = Index::open_in_memory().unwrap();
    lean.update(d.path(), Options { include_tool_results: false }, &AtomicBool::new(false)).unwrap();
    assert_eq!(lean.search("kind:tool_result", 5).unwrap().len(), 0);
}

#[test]
fn usage_is_deduplicated_per_api_message_and_aggregated() {
    let d = tempfile::tempdir().unwrap();
    let cwd = "C:\\dev\\ccx";
    // Two content blocks of the same API message carry the same usage: counted once (the later, final one wins).
    let mut body = user("u1", "2026-12-05T06:00:00Z", cwd, "go");
    body += &assistant_text("a1", "2026-12-05T06:00:01Z", "m1", "partial", 10);
    body += &assistant_text("a2", "2026-12-05T06:00:02Z", "m1", "partial and more", 30);
    body += &assistant_text("a3", "2026-12-06T01:00:00Z", "m2", "next day", 7);
    write_session(d.path(), "p", "s1", &body);
    let ix = fresh(d.path());
    let day0 = parse_ts("2026-12-01").unwrap();
    let t = ix.usage_total(day0).unwrap();
    assert_eq!((t.messages, t.input, t.output, t.cache_read, t.cache_write), (2, 4, 37, 200, 20));
    assert_eq!(t.all(), 261);
    assert!((t.cache_hit_rate().unwrap() - 200.0 / 224.0).abs() < 1e-9);
    let days = ix.usage_by_day(day0).unwrap();
    assert_eq!(days.iter().map(|d| (d.day.as_str(), d.totals.output)).collect::<Vec<_>>(), vec![("2026-12-05", 30), ("2026-12-06", 7)]);
    assert_eq!(ix.usage_by_day(parse_ts("2026-12-06").unwrap()).unwrap().len(), 1);
    assert_eq!(ix.usage_by(GroupBy::Model, day0, 5).unwrap()[0].0, "claude-haiku-5-5");
    assert_eq!(ix.usage_by(GroupBy::Env, day0, 5).unwrap()[0].0, "ccx");
    let top = ix.top_turns(day0, 1).unwrap();
    assert_eq!((top.len(), top[0].totals.output), (1, 30));
    assert_eq!(Totals::default().cache_hit_rate(), None);

    // Runs without history count in the totals, but are not messages that can be opened.
    let extra = Totals { input: 1, output: 1000, cache_read: 0, cache_write: 5000, messages: 0 };
    ix.add_extra_usage(&[ExtraUsage { ts: parse_ts("2026-12-06").unwrap(), model: "sonnet".into(), env_name: "own".into(), session: "Retros".into(), totals: extra }]).unwrap();
    let t = ix.usage_total(day0).unwrap();
    assert_eq!((t.messages, t.output, t.all()), (3, 1037, 6262));
    assert_eq!(ix.usage_by_day(day0).unwrap()[1].totals.output, 1007);
    assert_eq!(ix.usage_by(GroupBy::Session, day0, 5).unwrap()[0].0, "Retros");
    assert_eq!(ix.usage_by(GroupBy::Env, day0, 5).unwrap()[0].0, "own");
    assert_eq!(ix.top_turns(day0, 1).unwrap()[0].totals.output, 30);
}

#[test]
fn tool_calls_carry_the_argument_rules_match_on() {
    let d = tempfile::tempdir().unwrap();
    sample(d.path());
    let ix = fresh(d.path());
    let t0 = parse_ts("2026-12-05T06:00:05Z").unwrap();
    let calls = ix.tool_calls_since(0).unwrap();
    assert_eq!(calls, vec![("Edit".to_owned(), r"C:\dev\ccx\src\chat.rs".to_owned(), t0), ("Bash".to_owned(), "cargo test --workspace".to_owned(), t0 + 2)]);
    assert_eq!(ix.tool_calls_since(t0 + 1).unwrap().len(), 1, "since is inclusive and filters older calls");
    assert_eq!(ix.oldest_call().unwrap(), Some(t0));
    assert_eq!(Index::open_in_memory().unwrap().oldest_call().unwrap(), None);
}

#[test]
fn an_index_from_before_calls_existed_is_rebuilt() {
    let d = tempfile::tempdir().unwrap();
    sample(d.path());
    let db = d.path().join("ix.db");
    {
        let mut ix = Index::open(&db).unwrap();
        ix.update(d.path(), Options::default(), &AtomicBool::new(false)).unwrap();
    }
    // Simulate the old version: rows indexed, no calls, user_version 0.
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("DELETE FROM calls; PRAGMA user_version = 0;").unwrap();
    }
    let mut ix = Index::open(&db).unwrap();
    assert_eq!(ix.message_count().unwrap(), 0, "emptied so the next scan redoes every file");
    ix.update(d.path(), Options::default(), &AtomicBool::new(false)).unwrap();
    assert_eq!(ix.tool_calls_since(0).unwrap().len(), 2);
    drop(ix);
    assert_eq!(Index::open(&db).unwrap().tool_calls_since(0).unwrap().len(), 2, "a current index is left alone");
}
