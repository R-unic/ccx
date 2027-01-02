//! Print what the self-audit finds in ccx's log, measurements and guard records, and what each saver did in the saved
//! sessions (no tokens, nothing is written).
//! `cargo run -p ccx-workflow --example self_audit [-- <now, e.g. 2026-12-26T12:00:00Z>]`
use ccx_workflow::self_audit;

fn main() {
    let dir = std::path::PathBuf::from(std::env::var_os("APPDATA").expect("APPDATA")).join("ccx");
    let now = std::env::args().nth(1).map_or_else(ccx_workflow::spend::now_ms, |t| ccx_history::speed::parse_ts(&t).expect("a UTC time"));
    let started = std::time::Instant::now();
    let mut found = self_audit::audit_files(&dir.join("logs"), &dir.join("guard"), now);
    if let Some(sessions) = ccx_history::LocalBackend::default_dir() {
        let tallies = ccx_workflow::earned::tally_files(&sessions, now);
        for t in tallies.all() {
            println!("{}: fired {}, undone {}, held {} characters, {} then fetched; in input tokens its extra steps cost {} and it saved {}", t.name, t.fired, t.undone, t.held, t.fetched, t.cost, t.saved);
        }
        found.extend(tallies.findings());
    }
    println!("{} found in {} ms", found.len(), started.elapsed().as_millis());
    for f in found {
        println!("\n[{}] {}\n  {}", f.key, f.title, f.detail);
        for e in f.examples {
            println!("  - {e}");
        }
    }
}
