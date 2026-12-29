//! Promoting what several projects learn (W6, S6; no tokens). A CLAUDE.md line is offered for every project once
//! proposals for the same failure turn up in two or more of them, so a third one need not fail first. ccx keeps the
//! lines the user takes and adds them to its own prompt addition; the global CLAUDE.md is never written.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::inbox::{Inbox, Proposal, Status};
use crate::retro::ProposalKind;

/// Projects a failure must have had a line proposed in.
pub const PROJECTS: usize = 2;

/// One line to offer.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub text: String,
    /// The failures it is offered for ([`crate::targets`] signatures).
    pub signatures: Vec<String>,
    /// The projects that had a line proposed for them.
    pub folders: Vec<PathBuf>,
}

/// Which of two lines about one failure to offer: the one in force, else the newer.
fn rank(p: &Proposal) -> (bool, u64) {
    // Ids grow with time, also between two filed in the same millisecond.
    (p.in_use(), p.id)
}

/// The lines worth offering, from proposals that wait or are in use. Failures already decided on are left out.
pub fn candidates(inbox: &Inbox) -> Vec<Candidate> {
    let mut by_failure: BTreeMap<String, (BTreeSet<PathBuf>, &Proposal)> = BTreeMap::new();
    for p in inbox.items.iter().filter(|p| p.kind == ProposalKind::ClaudeMd && !p.is_merge() && (p.status == Status::Pending || p.in_use())) {
        for signature in crate::targets::of_evidence(&p.evidence) {
            if !crate::targets::names_a_cause(&signature) || inbox.promoted.contains(&signature) {
                continue;
            }
            let (folders, best) = by_failure.entry(signature).or_insert_with(|| (BTreeSet::new(), p));
            folders.insert(p.folder.clone());
            if rank(p) > rank(best) {
                *best = p;
            }
        }
    }
    let mut out: Vec<Candidate> = Vec::new();
    for (signature, (folders, p)) in by_failure.into_iter().filter(|(_, (folders, _))| folders.len() >= PROJECTS) {
        match out.iter_mut().find(|c| c.text == p.text) {
            Some(c) => {
                c.signatures.push(signature);
                c.folders.extend(folders);
                c.folders.sort();
                c.folders.dedup();
            }
            None => out.push(Candidate { text: p.text.clone(), signatures: vec![signature], folders: folders.into_iter().collect() }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retro::Draft;
    use crate::signals::{Evidence, Kind, SessionSignals};
    use std::path::Path;

    fn file(inbox: &mut Inbox, folder: &str, text: &str, call: &str, error: &str) {
        let evidence = vec![Evidence { kind: Kind::ToolError, excerpt: error.into(), context: format!("Bash {call}") }];
        let signals = SessionSignals { session_id: format!("{folder}{text}"), evidence, ..Default::default() };
        let d = Draft { kind: ProposalKind::ClaudeMd, text: text.into(), why: "w".into(), evidence: vec![1], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
        inbox.add_from_retro(Path::new(folder), &signals, &[], vec![d]);
    }

    #[test]
    fn a_line_is_offered_once_two_projects_hit_the_same_failure() {
        let mut inbox = Inbox::default();
        let error = "Exit code 1 error: unexpected argument found";
        file(&mut inbox, "/a", "Pass the flag after `--`.", "cargo test --nocapture", error);
        file(&mut inbox, "/a", "Another line.", "ls x", "Exit code 2 ls: x: No such file or directory");
        assert!(candidates(&inbox).is_empty(), "one project");
        // A shell message any command prints names no cause.
        file(&mut inbox, "/b", "Unrelated.", "cat y", "Exit code 1 cat: y: No such file or directory");
        assert!(candidates(&inbox).is_empty());
        file(&mut inbox, "/b", "Test flags go after `--`.", "cargo test -q --nocapture", error);
        let found = candidates(&inbox);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].folders, [PathBuf::from("/a"), PathBuf::from("/b")]);
        assert_eq!(found[0].text, "Test flags go after `--`.", "the newer of two waiting lines");
        let id = inbox.items[0].id;
        let d = tempfile::tempdir().unwrap();
        inbox.items[0].folder = d.path().into();
        inbox.accept(id, None, &d.path().join("bk"), None).unwrap();
        assert_eq!(candidates(&inbox)[0].text, "Pass the flag after `--`.", "the line in force comes first");
        inbox.promoted.extend(found[0].signatures.clone());
        assert!(candidates(&inbox).is_empty(), "decided");
    }
}
