//! Print the failures that keep coming back in a folder's sessions (no tokens, nothing is written). With a number,
//! print what that one's retro would be given.
//! `cargo run -p ccx-workflow --example failures -- [folder] [number]`
use ccx_workflow::failures;
use ccx_workflow::inbox::Inbox;

fn main() {
    let mut a = std::env::args().skip(1);
    let folder = ccx_history::project_of(&std::path::PathBuf::from(a.next().unwrap_or_else(|| ".".into())));
    let folder = std::fs::canonicalize(&folder).map(|p| std::path::PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or(folder);
    let history = ccx_history::LocalBackend::default_dir().expect("no history folder");
    let started = std::time::Instant::now();
    let found = failures::in_folder(&history, &folder);
    let took = started.elapsed();
    let inbox = Inbox::default_path().map(|p| Inbox::load(&p)).unwrap_or_default();
    if let Some(n) = a.next().and_then(|n| n.parse::<usize>().ok()) {
        let f = &found[n.saturating_sub(1)];
        let md = std::fs::read_to_string(folder.join("CLAUDE.md")).ok();
        let p = failures::prompt(&folder, f, md.as_deref(), &inbox.accepted_for(&folder), &inbox.rejected_for(&folder), None);
        return println!("{p}\n\n[prompt {} chars, {} examples]", p.chars().count(), f.examples.len());
    }
    let open = failures::open(found.clone(), &inbox, &folder);
    println!("{} failures in {} or more sessions, {} not yet looked at, in {:.1} s", found.len(), failures::RIPE, open.len(), took.as_secs_f32());
    for (i, f) in found.iter().enumerate() {
        let e = &f.examples[0];
        let state = match open.iter().find(|o| o.key == f.key) {
            Some(o) if o.broken_rule.is_some() => "open, its rule is broken",
            Some(_) => "open",
            None => "covered",
        };
        println!("{:2}. {} of {} sessions, {} examples, {state}: {}\n      {}\n      before: {}", i + 1, f.sessions, f.scanned, f.examples.len(), f.key, e.excerpt.chars().take(140).collect::<String>(), e.context.chars().take(100).collect::<String>());
    }
}
