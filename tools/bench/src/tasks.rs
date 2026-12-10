//! Tasks made from past commits: finding candidates and proving each one's tests fail before it and pass after it.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::proc::git;
use crate::sandbox::{self, changed_files, is_hidden_test};
use crate::tests_run::test_packages;

/// Most added source lines in a commit that is still a reasonable single task.
const MAX_SOURCE_LINES: u64 = 400;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Step {
    pub commit: String,
    pub prompt: String,
}

/// Something said once, in the first message, that every later step must still honour.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Constraint {
    pub text: String,
    /// Text that must not appear in lines added after the first step.
    pub forbid: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Task {
    pub id: String,
    /// One commit, or several consecutive ones worked through in one session.
    pub steps: Vec<Step>,
    pub packages: Vec<String>,
    /// Tests that pass at the last commit and not before the first: the task is done when they pass.
    pub targets: Vec<String>,
    /// Tests that fail even at the commit (this machine, or timing), not counted against a run.
    pub ignore: Vec<String>,
    /// Whether the original commits changed documentation.
    pub docs: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<Constraint>,
}

impl Task {
    pub fn commits(&self) -> Vec<String> {
        self.steps.iter().map(|s| s.commit.clone()).collect()
    }
    pub fn base(&self) -> String {
        format!("{}^", self.steps[0].commit)
    }
}

pub fn load(path: &Path) -> Result<Vec<Task>, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn save(path: &Path, tasks: &[Task]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(tasks).map_err(|e| e.to_string())?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// The commit message as the request: what was wanted, without trailers.
pub fn prompt_from(message: &str) -> String {
    let kept: Vec<&str> = message.lines().filter(|l| !l.starts_with("Co-Authored-By:") && !l.starts_with("Signed-off-by:") && !l.contains("[Claude Code](")).collect();
    let text = kept.join("\n");
    let text = text.trim();
    let (subject, body) = text.split_once('\n').unwrap_or((text, ""));
    // `type(scope): description` reads as a changelog entry; the type and scope still say where to look.
    let request = match subject.split_once(": ") {
        Some((head, rest)) if !head.contains(' ') => {
            let area = head.split_once('(').and_then(|(_, a)| a.split_once(')')).map(|(a, _)| a);
            match area {
                Some(a) => format!("In the {a} area: {rest}."),
                None => format!("{rest}."),
            }
        }
        _ => format!("{subject}."),
    };
    if body.trim().is_empty() {
        request
    } else {
        format!("{request}\n\n{}", body.trim())
    }
}

/// Newest first: `feat`, `fix` and `perf` commits that changed both source and separate test files.
pub fn candidates(repo: &Path) -> Result<Vec<String>, String> {
    let log = git(repo, &["log", "--no-merges", "--no-renames", "--numstat", "--format=@%h %s"])?;
    let mut found = Vec::new();
    let mut current: Option<(String, bool, bool, u64)> = None;
    let mut finish = |c: Option<(String, bool, bool, u64)>| {
        if let Some((hash, test, source, lines)) = c {
            if test && source && lines <= MAX_SOURCE_LINES {
                found.push(hash);
            }
        }
    };
    for line in log.lines() {
        if let Some(head) = line.strip_prefix('@') {
            finish(current.take());
            let (hash, subject) = head.split_once(' ').unwrap_or((head, ""));
            current = ["feat", "fix", "perf"].iter().any(|t| subject.starts_with(t)).then(|| (hash.to_owned(), false, false, 0));
        } else if let (Some(c), Some((added, path))) = (current.as_mut(), line.split_once('\t').and_then(|(a, rest)| rest.split_once('\t').map(|(_, p)| (a, p)))) {
            if !path.starts_with("crates/") {
                continue;
            }
            if is_hidden_test(path) {
                c.1 = true;
            } else if path.ends_with(".rs") {
                c.2 = true;
                c.3 += added.parse().unwrap_or(0);
            }
        }
    }
    finish(current);
    Ok(found)
}

/// Run the tests before and after the commits. `Err` says why they do not make a task.
pub fn validate(repo: &Path, work: &Path, commits: &[String]) -> Result<Task, String> {
    let mut files = Vec::new();
    let mut steps = Vec::new();
    for c in commits {
        files.extend(changed_files(repo, c)?);
        let message = git(repo, &["show", "-s", "--format=%B", c])?;
        steps.push(Step { commit: git(repo, &["rev-parse", "--short=10", c])?.trim().to_owned(), prompt: prompt_from(&message) });
    }
    let mut packages: Vec<String> = files.iter().filter(|f| is_hidden_test(f)).filter_map(|f| f.strip_prefix("crates/")?.split_once('/')).map(|(p, _)| p.to_owned()).collect();
    packages.sort();
    packages.dedup();
    let (first, last) = (commits.first().ok_or("no commit")?, commits.last().ok_or("no commit")?);
    if packages.is_empty() {
        return Err("no crate tests changed".into());
    }
    let (dir, target) = (work.join("slot"), work.join("target"));

    sandbox::create(repo, last, &dir)?;
    let after = test_packages(&dir, &target, &packages)?;
    if after.build_failed || after.timed_out || after.tests.is_empty() {
        return Err("the tests do not build or finish at the commit".into());
    }
    sandbox::create(repo, &format!("{first}^"), &dir)?;
    sandbox::overlay_tests(repo, commits, &dir)?;
    let before = test_packages(&dir, &target, &packages)?;
    // Tests naming things only the commit's author invented do not compile before it; no other solution could pass.
    if before.build_failed {
        return Err("the new tests do not compile against the parent".into());
    }
    let targets: Vec<String> = after.tests.iter().filter(|(n, ok)| **ok && !before.passed(n)).map(|(n, _)| n.clone()).collect();
    if targets.is_empty() {
        return Err("no test fails before the commit".into());
    }
    Ok(Task {
        id: commits.iter().map(|c| &c[..c.len().min(7)]).collect::<Vec<_>>().join("+"),
        steps,
        packages,
        targets,
        ignore: after.tests.iter().filter(|(_, ok)| !**ok).map(|(n, _)| n.clone()).collect(),
        docs: files.iter().any(|f| f.starts_with("docs/") || f == "README.md"),
        constraint: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_message_becomes_a_request_without_its_trailers() {
        let p = prompt_from("fix(usage): lose only the damaged line\n\nOne bad line hid the rest.\n\nCo-Authored-By: someone <x@y>\n");
        assert_eq!(p, "In the usage area: lose only the damaged line.\n\nOne bad line hid the rest.");
        assert_eq!(prompt_from("feat: add a thing\n"), "add a thing.");
    }
}
