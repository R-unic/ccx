//! Print the routines of a folder's sessions: runs of shell commands met in several of them (no tokens, nothing is
//! written). `cargo run -p ccx-workflow --example routines -- [folder] [sessions]`
use ccx_workflow::{escaped, routines};

fn main() {
    let mut a = std::env::args().skip(1);
    let folder = ccx_history::project_of(&std::path::PathBuf::from(a.next().unwrap_or_else(|| ".".into())));
    let folder = std::fs::canonicalize(&folder).map(|p| std::path::PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or(folder);
    let newest: usize = a.next().and_then(|n| n.parse().ok()).unwrap_or(100);
    let history = ccx_history::LocalBackend::default_dir().expect("no history folder");
    let mut files = escaped::project_sessions(&history, &folder);
    files.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
    let files: Vec<_> = files.into_iter().take(newest).map(|(p, _)| p).collect();
    let started = std::time::Instant::now();
    let found = routines::in_files(&files);
    println!("{}: {} sessions, {} routines in {} or more of them, in {:.1} s", folder.display(), files.len(), found.len(), routines::MIN_SESSIONS, started.elapsed().as_secs_f32());
    for r in found.iter().take(8) {
        println!("  {} sessions, {} runs, {} calls over: {}", r.sessions, r.runs, r.calls_over(), r.steps.join(" → "));
        for c in &r.example {
            println!("      {}", c.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(110).collect::<String>());
        }
    }
}
