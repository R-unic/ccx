//! Hostile tests: a ledger torn by a crash and figures no run could produce.

use ccx_usage::{append, filter_summary, read, read_dedup_summary, skill_list_summary, terse_saved_tokens, terse_summary, Entry, FilterRun, SessionLedger, TurnUsage};

fn run(ts: u64, bytes: u64) -> Entry {
    Entry::Filter(FilterRun { ts, filter: "generic".into(), raw_bytes: bytes, filtered_bytes: 0, exit: 0, agent: None, session: None })
}

#[test]
fn a_torn_line_loses_only_itself() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("ledger.jsonl");
    append(&p, &run(1, 10)).unwrap();
    let mut bytes = std::fs::read(&p).unwrap();
    bytes.extend_from_slice(b"{\"kind\":\"read_dedup\",\"path\":\"caf\xc3"); // cut mid-character, no newline
    std::fs::write(&p, bytes).unwrap();
    assert_eq!(read(&p), [run(1, 10)]);
    append(&p, &run(2, 20)).unwrap();
    assert_eq!(read(&p), [run(1, 10), run(2, 20)]);
}

#[test]
fn absurd_figures_saturate_instead_of_overflowing() {
    let huge = u64::MAX;
    let entries = [
        run(1, huge),
        run(2, huge),
        Entry::ReadDedup { ts: 1, session: "s".into(), path: "p".into(), bytes: huge },
        Entry::ReadDedup { ts: 1, session: "s".into(), path: "p".into(), bytes: huge },
        Entry::SkillList { ts: 1, session: "s".into(), bytes: huge },
        Entry::SkillList { ts: 1, session: "s".into(), bytes: huge },
        Entry::Terse { ts: 1, session: "s".into(), bytes: huge },
        Entry::Terse { ts: 1, session: "s".into(), bytes: huge },
    ];
    let f = filter_summary(&entries, 0);
    assert_eq!((f.raw_bytes, f.saved_bytes()), (huge, huge));
    assert!(f.est_tokens_saved() > 0);
    assert_eq!(read_dedup_summary(&entries, 0, 0).1, huge);
    assert_eq!(skill_list_summary(&entries, 0).1, huge);
    assert!(terse_saved_tokens(terse_summary(&entries, 0).1) > 0);
    let turn = TurnUsage { input: huge, output: huge, cache_write: huge, cache_read: huge, cost_usd: 0.0, duration_ms: huge };
    let mut l = SessionLedger::default();
    l.push(turn);
    l.push(turn);
    assert_eq!(l.totals().prompt_tokens(), huge);
    assert!(l.cache_hit_rate().is_some_and(|r| (0.0..=1.0).contains(&r)));
}
