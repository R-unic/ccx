//! Print what a retro of one session would be given (no tokens, nothing is written): its evidence, what recurs in the
//! folder, and the size of the prompt.
//! `cargo run -p ccx-workflow --example retro_prompt -- <session.jsonl> [--full]`
use ccx_workflow::inbox::Inbox;
use ccx_workflow::{improve, retro, signals, skills};

fn main() {
    let mut a = std::env::args().skip(1);
    let file = std::path::PathBuf::from(a.next().expect("session file"));
    let full = a.next().is_some_and(|f| f == "--full");
    let folder = ccx_history::project_of(&improve::session_cwd(&file).expect("the session names no folder"));
    let sig = signals::from_file(&file);
    let repeated = improve::recurring_in_folder(&file);
    let inbox = Inbox::default_path().map(|p| Inbox::load(&p)).unwrap_or_default();
    let tasks = ccx_workflow::ccx_tasks::Tasks::default_path().map(|p| ccx_workflow::ccx_tasks::Tasks::load(&p).known()).unwrap_or_default();
    let md = std::fs::read_to_string(folder.join("CLAUDE.md")).ok();
    let p = retro::prompt(&retro::RetroInput {
        folder: &folder,
        signals: &sig,
        repeated: &repeated,
        claude_md: md.as_deref(),
        rejected: &inbox.rejected_for(&folder),
        accepted: &inbox.accepted_for(&folder),
        skills: &skills::project_skills(&folder),
        product: None,
        ccx_tasks: Some(&tasks),
    });
    if full {
        return println!("{p}");
    }
    println!("{} | {} | prompt {} chars, {} evidence, {} recurring", sig.session_id, sig.summary(), p.chars().count(), sig.evidence.len(), repeated.len());
    for e in &sig.evidence {
        println!("  [{:?}] {}\n      < {}", e.kind, e.excerpt, e.context);
    }
    for r in &repeated {
        println!("  RECURRING x{} typed={} [{:?}] {}\n      < {}", r.sessions, r.typed, r.kind, r.excerpt, r.context);
    }
}
