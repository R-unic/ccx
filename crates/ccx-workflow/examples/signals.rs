//! Print friction signals for the newest sessions of a history folder (no tokens):
//! `cargo run -p ccx-workflow --example signals -- <~/.claude/projects/<dir>> [n]`
use ccx_workflow::signals::{from_file, Kind};

fn main() {
    let mut a = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(a.next().expect("history folder"));
    let n: usize = a.next().and_then(|s| s.parse().ok()).unwrap_or(10);
    let probe = dir.join("x.jsonl");
    for p in ccx_workflow::improve::sibling_sessions(&probe, n) {
        let s = from_file(&p);
        println!(
            "{}  turns {:>3}  tools {:>4}  corr {} int {} deny {} err {} rep {}  big {} reread {} other {} recov {}  retro: {}",
            &s.session_id[..8.min(s.session_id.len())],
            s.user_turns, s.tool_calls,
            s.count(Kind::Correction), s.count(Kind::Interrupt), s.count(Kind::Denial),
            s.count(Kind::ToolError), s.count(Kind::RepeatedFailure),
            s.count(Kind::BigOutput), s.count(Kind::RepeatedRead), s.count(Kind::OtherSession), s.count(Kind::FilterRecovery),
            s.worth_a_retro()
        );
        for e in s.evidence.iter().filter(|e| matches!(e.kind, Kind::Correction | Kind::RepeatedFailure)).take(3) {
            println!("    {:?}: {}", e.kind, e.excerpt.chars().take(110).collect::<String>());
        }
    }
}
