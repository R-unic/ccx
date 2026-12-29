//! Routines that work and still take several turns (W6, S7; no tokens): the same run of shell commands, one call after
//! another, in several sessions of a folder. A retro is given them, so it can propose one script or workflow instead.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use ccx_history::HistoryEntry;

use crate::signals::{Kind, Recurring, Source};

/// What starts the context of a routine kept as evidence, where other evidence has the tool; and its signature.
pub const MARK: &str = "routine";
const ARROW: &str = " → ";
/// Fewest and most calls in a routine.
const SHORTEST: usize = 3;
const LONGEST: usize = 6;
/// Sessions a routine must show up in.
pub const MIN_SESSIONS: usize = 3;
/// Programs that only look. They differ each time and a script would still have to be read, so they are not steps.
const LOOKING: [&str; 16] = ["cat", "ls", "grep", "rg", "head", "tail", "find", "wc", "echo", "cd", "pwd", "sed", "git status", "git diff", "git log", "git show"];

/// A run of commands met in several sessions.
#[derive(Debug, Clone, PartialEq)]
pub struct Routine {
    /// Each call's program, with the subcommand where it has one.
    pub steps: Vec<String>,
    pub sessions: usize,
    /// Times it was run, in all sessions.
    pub runs: usize,
    /// The commands of one run, as they were given.
    pub example: Vec<String>,
}

impl Routine {
    /// Calls that would not have been made had each run been one.
    pub fn calls_over(&self) -> usize {
        self.runs * (self.steps.len() - 1)
    }

    /// As a retro's evidence.
    pub fn as_recurring(&self) -> Recurring {
        let example = self.example.iter().map(|c| c.split_whitespace().collect::<Vec<_>>().join(" ")).map(|c| c.chars().take(120).collect::<String>()).collect::<Vec<_>>().join("  then  ");
        Recurring { kind: Kind::Correction, source: Source::Routine, excerpt: format!("{} ({} separate calls, run {} times)", self.steps.join(ARROW), self.steps.len(), self.runs), context: example, sessions: self.sessions }
    }
}

/// One shell call that worked: its program and what it was given.
type Step = (String, String);

/// Whether a command runs a script typed into the call itself, which is written anew every time.
fn inline_script(program: &str, command: &str) -> bool {
    matches!(program, "python" | "python3" | "py" | "node" | "bash" | "sh" | "powershell" | "pwsh") && (command.contains("<<") || command.split_whitespace().any(|w| matches!(w, "-" | "-c" | "-e" | "-Command")))
}

/// The runs of shell calls in one session: ones that succeeded and did something, in order, broken by any other tool,
/// a failure, an inline script or a message from the person. Calls that only look are passed over.
fn runs_of(entries: &[HistoryEntry]) -> Vec<Vec<Step>> {
    let mut runs = vec![Vec::new()];
    for e in entries {
        match e {
            HistoryEntry::Tool { name, input, is_error, .. } if matches!(name.as_str(), "Bash" | "PowerShell") && !is_error => {
                let command = input.get("command").and_then(|c| c.as_str()).unwrap_or_default();
                let program = crate::targets::program(name, command);
                if LOOKING.contains(&program.as_str()) {
                    continue;
                }
                if inline_script(&program, command) {
                    runs.push(Vec::new());
                    continue;
                }
                let run = runs.last_mut().expect("never empty");
                // The same program again is a retry or a second look, not a next step.
                if run.last().is_none_or(|(p, _): &Step| *p != program) {
                    run.push((program, command.to_owned()));
                }
            }
            HistoryEntry::Tool { .. } | HistoryEntry::Message(ccx_history::Role::User, _) => runs.push(Vec::new()),
            _ => {}
        }
    }
    runs.retain(|r| r.len() >= SHORTEST);
    runs
}

/// The signature of every run of [`SHORTEST`] to [`LONGEST`] calls a session made, so that a change meant to replace a
/// routine is measured by whether sessions still go through it.
pub(crate) fn signatures(entries: &[HistoryEntry]) -> impl Iterator<Item = String> {
    let mut out = BTreeSet::new();
    for run in runs_of(entries) {
        for window in (SHORTEST..=LONGEST).flat_map(|len| run.windows(len)) {
            let steps: Vec<&str> = window.iter().map(|(p, _)| p.as_str()).collect();
            out.insert(format!("{MARK}|{}", steps.join(ARROW)));
        }
    }
    out.into_iter()
}

/// The routines of `sessions` (each one session's [`runs_of`]), those that save the most calls first. One that is part
/// of a longer one met as often is left to the longer.
fn find(sessions: &[Vec<Vec<Step>>]) -> Vec<Routine> {
    let mut seen: BTreeMap<Vec<&str>, (BTreeSet<usize>, usize, Vec<String>)> = BTreeMap::new();
    for (i, runs) in sessions.iter().enumerate() {
        for run in runs {
            for len in SHORTEST..=LONGEST.min(run.len()) {
                // Runs of one routine do not overlap each other.
                let mut taken: BTreeMap<Vec<&str>, usize> = BTreeMap::new();
                for at in 0..=run.len() - len {
                    let window = &run[at..at + len];
                    let steps: Vec<&str> = window.iter().map(|(p, _)| p.as_str()).collect();
                    if taken.get(&steps).is_some_and(|end| *end > at) {
                        continue;
                    }
                    taken.insert(steps.clone(), at + len);
                    let entry = seen.entry(steps).or_insert_with(|| (BTreeSet::new(), 0, window.iter().map(|(_, c)| c.clone()).collect()));
                    entry.0.insert(i);
                    entry.1 += 1;
                }
            }
        }
    }
    let mut out: Vec<Routine> = seen
        .into_iter()
        .filter(|(_, (s, _, _))| s.len() >= MIN_SESSIONS)
        .map(|(steps, (s, runs, example))| Routine { steps: steps.into_iter().map(str::to_owned).collect(), sessions: s.len(), runs, example })
        .collect();
    out.sort_by(|a, b| b.calls_over().cmp(&a.calls_over()).then_with(|| b.steps.len().cmp(&a.steps.len())).then_with(|| a.steps.cmp(&b.steps)));
    let mut kept: Vec<Routine> = Vec::new();
    for r in out {
        let part_of = |long: &[String], short: &[String]| long.windows(short.len()).any(|w| w == short);
        // Shifted by a call is the same routine seen from another place.
        let overlaps = |a: &[String], b: &[String]| a.len() >= 3 && b.len() >= 3 && (part_of(a, &b[..b.len() - 1]) || part_of(a, &b[1..]));
        if !kept.iter().any(|k| part_of(&k.steps, &r.steps) || part_of(&r.steps, &k.steps) || overlaps(&k.steps, &r.steps)) {
            kept.push(r);
        }
    }
    kept
}

/// The routines of the session files.
pub fn in_files(files: &[PathBuf]) -> Vec<Routine> {
    let sessions: Vec<Vec<Vec<Step>>> = files.iter().map(|p| runs_of(&ccx_history::load_history(p, usize::MAX))).collect();
    find(&sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_history::Role;

    fn call(command: &str, is_error: bool) -> HistoryEntry {
        HistoryEntry::Tool { id: "t".into(), name: "Bash".into(), input: serde_json::json!({ "command": command }), result: Some("ok".into()), is_error }
    }

    fn release(tag: &str) -> Vec<HistoryEntry> {
        vec![call("cargo test", false), call(&format!("git tag {tag}"), false), call("git push --tags", false), call("gh release create", false)]
    }

    #[test]
    fn a_run_of_commands_in_three_sessions_is_one_routine() {
        let sessions: Vec<_> = ["v1", "v2", "v3"].iter().map(|t| runs_of(&release(t))).collect();
        let found = find(&sessions);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].steps, ["cargo test", "git tag", "git push", "gh release"]);
        assert_eq!((found[0].sessions, found[0].runs, found[0].calls_over()), (3, 3, 9));
        assert!(found[0].as_recurring().context.starts_with("cargo test  then  git tag v1"));
        assert!(find(&sessions[..2]).is_empty(), "two sessions are too few");
    }

    #[test]
    fn looking_failures_and_interruptions_are_not_routines() {
        let looking = vec![call("cat a", false), call("ls", false), call("grep x", false), call("git status", false)];
        assert!(find(&vec![runs_of(&looking); 3]).is_empty());
        let mut scripted = release("v1");
        scripted.insert(1, call("git status", false));
        assert_eq!(runs_of(&scripted)[0].len(), 4, "a look in between is passed over");
        scripted[1] = call("python - <<'EOF'\nprint(1)\nEOF", false);
        assert_eq!(runs_of(&scripted)[0].len(), 3, "an inline script ends the run before it");
        let mut broken = release("v1");
        broken.insert(2, HistoryEntry::Message(Role::User, "wait".into()));
        assert!(runs_of(&broken).is_empty(), "the person stepped in");
        broken[2] = call("git tag v1", true);
        assert!(runs_of(&broken).is_empty(), "a failure ends the run: what came after it was a reaction");
    }
}
