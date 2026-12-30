//! Print how every accepted proposal of every project has done against the failure it targets (no tokens, nothing is
//! written): the figures behind each row of the Self-improvement view, all at once.
//! `cargo run --release -p ccx-workflow --example verdicts`
use ccx_workflow::inbox::{Inbox, Status};
use ccx_workflow::targets::{self, Seen, Verdict};
use std::collections::BTreeMap;

fn main() {
    let inbox = Inbox::default_path().map(|p| Inbox::load(&p)).expect("no inbox");
    let history = ccx_history::LocalBackend::default_dir().expect("no history folder");
    let sessions = ccx_history::scan_dir(&history);
    let mut projects: BTreeMap<std::path::PathBuf, Vec<&ccx_workflow::inbox::Proposal>> = BTreeMap::new();
    for p in inbox.items.iter().filter(|p| matches!(p.status, Status::Accepted { .. })) {
        projects.entry(ccx_history::project_of(&p.folder)).or_default().push(p);
    }
    let mut totals: BTreeMap<String, u32> = BTreeMap::new();
    for (project, proposals) in projects {
        let all: Vec<_> = sessions.iter().filter(|s| ccx_history::project_of(&s.env.id) == project).collect();
        let times: Vec<u64> = all.iter().map(|s| s.modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)).collect();
        let at: Vec<u64> = proposals.iter().flat_map(|p| match p.status {
            Status::Accepted { at_unix_ms, .. } => [Some(at_unix_ms), p.trial_since],
            _ => [None, None],
        }).flatten().collect();
        let wanted = targets::wanted(&times, &at);
        let seen: Vec<Seen> = all
            .iter()
            .enumerate()
            .filter(|(i, _)| wanted.contains(i))
            .map(|(i, s)| {
                let g = ccx_workflow::signals::from_file(&s.path);
                Seen { id: g.session_id, modified_ms: times[i], signatures: g.signatures }
            })
            .collect();
        println!("== {} ({} sessions, {} read)", project.display(), all.len(), seen.len());
        for p in proposals {
            let hits = targets::measure(p, &seen);
            let verdict = match hits.and_then(|h| h.verdict()) {
                Some(Verdict::Helped) => "helped",
                Some(Verdict::Flat) => "flat",
                Some(Verdict::Hurt) => "worse",
                None if hits.is_none() => "no signature",
                None => "no verdict",
            };
            *totals.entry(format!("{:?} {verdict}", p.kind)).or_default() += 1;
            let retire = match hits.and_then(|h| h.retire_reason()) {
                _ if p.retired_by.is_some() => " [removed]",
                Some(_) => " [retire]",
                None => "",
            };
            let figures = hits.map_or_else(String::new, |h| format!("{} (same {}/{})", h.summary(), h.same_before, h.same_after));
            println!("  {verdict:<12} {figures}{retire} | {}", p.text.chars().take(90).collect::<String>().replace('\n', " "));
        }
    }
    println!("== totals");
    for (k, n) in totals {
        println!("  {n:3} {k}");
    }
}
