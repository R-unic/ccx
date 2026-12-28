//! Print the escaped bugs of a repository (no tokens, nothing is written): each traced fix and the weekly share of
//! changes that needed one. With a fix's hash, print what its retro would be given.
//! `cargo run -p ccx-workflow --example escaped -- [repo] [fix]`
use ccx_workflow::escaped::{self, DAYS};
use ccx_workflow::inbox::Inbox;

fn main() {
    let mut a = std::env::args().skip(1);
    let repo = ccx_history::project_of(&std::path::PathBuf::from(a.next().unwrap_or_else(|| ".".into())));
    let repo = std::fs::canonicalize(&repo).map(|p| std::path::PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or(repo);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let started = std::time::Instant::now();
    let report = escaped::scan(&repo, now, None).expect("not a git repository");
    let took = started.elapsed();
    let sessions = ccx_history::LocalBackend::default_dir().map(|d| escaped::project_sessions(&d, &repo)).unwrap_or_default();
    if let Some(fix) = a.next() {
        let e = report.escapes.iter().find(|e| e.fix.hash.starts_with(&fix)).expect("no traced fix with that hash");
        let inbox = Inbox::default_path().map(|p| Inbox::load(&p)).unwrap_or_default();
        let case = escaped::case(&repo, e, &sessions, &inbox, None);
        return println!("{}\n\n[session: {:?}, prompt {} chars, {} evidence]", case.prompt, case.session_id, case.prompt.chars().count(), case.evidence.len());
    }
    println!("{} fix commits, {} traced, in {:.1} s", report.fixes, report.escapes.len(), took.as_secs_f32());
    for (i, w) in report.weeks.iter().enumerate() {
        println!("week {}: {} of {} changes fixed within {DAYS} days", i + 1, w.fixed, w.work);
    }
    let mut ages: Vec<u64> = report.escapes.iter().map(|e| e.age_s()).collect();
    ages.sort_unstable();
    let within = |days: u64| ages.iter().filter(|a| **a <= days * 86_400).count();
    println!("fixed lines at most 1 day old: {}, 3: {}, 7: {}, median {} h", within(1), within(3), within(7), ages.get(ages.len() / 2).copied().unwrap_or(0) / 3600);
    let started = std::time::Instant::now();
    let newest: Vec<_> = report.escapes.iter().take(20).collect();
    let found = newest.iter().filter(|e| escaped::session_of(&sessions, &e.origin).is_some()).count();
    println!("session found for {found} of the newest {} ({} saved sessions, {:.1} s)", newest.len(), sessions.len(), started.elapsed().as_secs_f32());
    for e in report.escapes.iter().take(8) {
        println!("  {} {} later: {}\n      broke in {} {} ({} lines)", e.fix.short(), e.age(), e.fix.subject, e.origin.short(), e.origin.subject, e.lines);
    }
}
