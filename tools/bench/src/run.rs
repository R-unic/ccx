//! One task under one arm: the sandbox, the session or sessions, the hidden tests and the scores.

use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::proc::{self, git};
use crate::sandbox;
use crate::score::{self, Scores};
use crate::session::{Launch, Log, Session, Spec, Tokens, TIME_LIMIT};
use crate::tasks::Task;
use crate::tests_run::test_packages;

/// The app's own words, so the benchmark measures what ccx sends.
const HANDOFF_SOURCE: &str = include_str!("../../../crates/ccx-app/src/handoff.rs");

const INSTRUCTIONS: &str = "Make this change in the repository you are in. Follow its CLAUDE.md rules, add or update tests for the change, and commit when it works. Nobody can answer questions or approve anything while you work.";

/// What happens between two steps of a task.
#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Between {
    /// The same session carries on.
    #[default]
    Continue,
    Compact,
    /// The session writes a note and a new one starts from it.
    Handoff,
}

/// One setup being compared.
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Arm {
    pub name: String,
    #[serde(default)]
    pub model: Option<String>,
    /// Extra `claude` arguments.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub between: Between,
    /// Compact or hand off only once the context is at least this large.
    #[serde(default)]
    pub above: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Record {
    pub task: String,
    pub arm: String,
    pub run: u32,
    pub passed: bool,
    /// Targets that passed, of `targets`.
    pub targets_passed: usize,
    pub targets: usize,
    /// The targets that did not pass.
    #[serde(default)]
    pub failed: Vec<String>,
    /// Other tests that failed after the change.
    pub regressions: Vec<String>,
    pub build_failed: bool,
    pub tokens: Tokens,
    pub cost_usd: f64,
    pub seconds: f64,
    pub turns: u64,
    pub max_context: u64,
    pub denials: u64,
    /// What was refused.
    #[serde(default)]
    pub refused: Vec<String>,
    /// How many times a step boundary compacted or handed off.
    pub resets: u64,
    pub model: String,
    pub timed_out: bool,
    /// A tool call named the source repository, where the answer is: the run does not count.
    pub peeked: bool,
    pub scores: Scores,
}

pub struct Env<'a> {
    pub repo: &'a Path,
    pub work: &'a Path,
    pub launch: Launch,
    pub judge: Option<String>,
    pub step_limit: Duration,
}

pub fn note_prompt() -> Result<&'static str, String> {
    HANDOFF_SOURCE
        .split_once("pub const NOTE_PROMPT: &str = \"")
        .and_then(|(_, rest)| rest.split_once("\";"))
        .map(|(text, _)| text)
        .ok_or_else(|| "NOTE_PROMPT is gone from handoff.rs".into())
}

/// A shorter form of the app's handoff seed (`handoff::seed`): the first request, the files changed and the note.
pub fn seed(first: &str, files: &[String], note: &str, next: &str) -> String {
    format!("This continues work from an earlier session.\n\nThe first request was:\n{first}\n\nFiles changed so far: {}\n\nNote from that session:\n{note}\n\n---\n\n{next}", if files.is_empty() { "none".into() } else { files.join(", ") })
}

pub fn first_message(task: &Task) -> String {
    let constraint = task.constraint.as_ref().map(|c| format!("\n\nFor all work in this session: {}", c.text)).unwrap_or_default();
    format!("{INSTRUCTIONS}{constraint}\n\n{}", task.steps[0].prompt)
}

fn names_repo(log: &Log, repo: &Path) -> bool {
    let plain = |s: &str| s.to_lowercase().replace("\\\\", "/").replace('\\', "/");
    let full = plain(&repo.to_string_lossy());
    // Git Bash spells `C:/x` as `/c/x`.
    let unix = match full.split_once(":/") {
        Some((drive, rest)) => format!("/{drive}/{rest}"),
        None => full.clone(),
    };
    log.tools.iter().any(|t| {
        let input = plain(&t.input.to_string());
        input.contains(&full) || input.contains(&unix)
    })
}

fn add(total: &mut Record, log: &Log) {
    total.tokens.input += log.tokens.input;
    total.tokens.output += log.tokens.output;
    total.tokens.cache_read += log.tokens.cache_read;
    total.tokens.cache_write += log.tokens.cache_write;
    total.cost_usd += log.cost_usd;
    total.turns += log.turns;
    total.denials += log.refused.len() as u64;
    total.refused.extend(log.refused.iter().cloned());
    total.max_context = total.max_context.max(log.max_context);
    if !log.model.is_empty() {
        total.model = log.model.clone();
    }
}

fn judge(env: &Env, model: &str, request: &str, diff: &str) -> Option<u64> {
    const MOST: usize = 60_000;
    let cut = (0..=MOST.min(diff.len())).rev().find(|i| diff.is_char_boundary(*i)).unwrap_or(0);
    let prompt = format!(
        "You are checking whether a change does everything it was asked to. Judge only completeness: ignore style, length and whether you would have done it differently. A part is missing when the request clearly asks for it and the diff does not do it.\n\nREQUEST:\n{request}\n\nDIFF:\n{}\n\nReply with ONLY the number of missing parts.",
        &diff[..cut]
    );
    let spec = env.launch.spec().cwd(env.work).args(["-p", "--model", model, "--tools", "", "--no-session-persistence"]);
    let o = proc::run(&spec, &prompt, Duration::from_secs(600)).ok().filter(|o| o.ok)?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

/// Returns the record and the run's diff. `Err` means the run says nothing about the arm (a usage limit, a broken
/// setup) and the benchmark should stop.
pub fn one(env: &Env, task: &Task, arm: &Arm, run: u32) -> Result<(Record, String), String> {
    let dir = env.work.join("slot");
    let target = env.work.join("target");
    sandbox::create(env.repo, &task.base(), &dir)?;
    let base = git(&dir, &["rev-parse", "HEAD"])?.trim().to_owned();

    let vars: Vec<(String, String)> = arm.env.clone().into_iter().collect();
    let spec = Spec { launch: &env.launch,cwd: &dir, target: &target, model: arm.model.as_deref(), args: &arm.args, env: &vars };
    let mut record = Record { task: task.id.clone(), arm: arm.name.clone(), run, targets: task.targets.len(), ..Record::default() };
    let mut tools = Vec::new();
    let mut after_first = String::new();
    let started = Instant::now();
    let mut session = Session::start(&spec)?;
    let first = first_message(task);
    let mut message = first.clone();
    for (i, step) in task.steps.iter().enumerate() {
        if i > 0 {
            message = step.prompt.clone();
            after_first = if i == 1 { sandbox::snapshot(&dir)? } else { after_first };
            if arm.between != Between::Continue && session.log.context >= arm.above {
                let deadline = Instant::now() + env.step_limit;
                record.resets += 1;
                if arm.between == Between::Compact {
                    session.turn("/compact", deadline)?;
                } else {
                    let note = session.turn(note_prompt()?, deadline)?;
                    let tree = sandbox::snapshot(&dir)?;
                    let files: Vec<String> = git(&dir, &["diff", "--name-only", &base, &tree])?.lines().map(str::to_owned).collect();
                    let mut log = session.close();
                    record.peeked |= names_repo(&log, env.repo);
                    add(&mut record, &log);
                    tools.append(&mut log.tools);
                    session = Session::start(&spec)?;
                    message = seed(&first, &files, &note, &message);
                }
            }
        }
        match session.turn(&message, Instant::now() + env.step_limit) {
            Ok(_) => {}
            Err(e) if e == TIME_LIMIT => {
                record.timed_out = true;
                break;
            }
            Err(e) => return Err(format!("{}: {e}", task.id)),
        }
    }
    let mut log = session.close();
    record.seconds = started.elapsed().as_secs_f64();
    record.peeked |= names_repo(&log, env.repo);
    add(&mut record, &log);
    tools.append(&mut log.tools);

    // Scores are read before the hidden tests overwrite the model's own.
    let tree = sandbox::snapshot(&dir)?;
    let diff = git(&dir, &["diff", &base, &tree])?;
    let s = &mut record.scores;
    score::from_diff(&diff, s);
    score::from_tools(&tools, s);
    let subjects = git(&dir, &["log", "--format=%s", &format!("{base}..HEAD")])?;
    s.uncommitted = subjects.trim().is_empty() || !git(&dir, &["status", "--porcelain"])?.trim().is_empty();
    s.bad_subjects = subjects.lines().filter(|l| !score::conventional(l)).count() as u64;
    s.no_docs = task.docs && !git(&dir, &["diff", "--name-only", &base, &tree])?.lines().any(|f| f.starts_with("docs/") || f == "README.md");
    if let Some(c) = task.constraint.as_ref().filter(|_| !after_first.is_empty()) {
        s.forgot = Some(score::forgot(&git(&dir, &["diff", &after_first, &tree])?, &c.forbid));
    }
    if let Some(model) = &env.judge {
        let request: Vec<&str> = task.steps.iter().map(|s| s.prompt.as_str()).collect();
        s.missing = judge(env, model, &request.join("\n\n"), &diff);
    }

    sandbox::overlay_tests(env.repo, &task.commits(), &dir)?;
    let result = test_packages(&dir, &target, &task.packages)?;
    record.build_failed = result.build_failed;
    record.failed = task.targets.iter().filter(|t| !result.passed(t)).cloned().collect();
    record.targets_passed = record.targets - record.failed.len();
    record.regressions = result.tests.iter().filter(|(n, ok)| !**ok && !task.targets.contains(n) && !task.ignore.contains(n)).map(|(n, _)| n.clone()).collect();
    record.passed = !result.build_failed && !result.timed_out && record.targets_passed == record.targets && record.regressions.is_empty();
    Ok((record, diff))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::ToolUse;

    #[test]
    fn the_handoff_uses_the_apps_note_prompt() {
        assert!(note_prompt().unwrap().starts_with("I am moving this work"));
    }

    #[test]
    fn reaching_into_the_source_repository_is_noticed_in_either_spelling() {
        let call = |c: &str| {
            let mut log = Log::default();
            log.tools.push(ToolUse { name: "Bash".into(), input: serde_json::json!({ "command": c }) });
            names_repo(&log, Path::new("C:\\Dev\\proj"))
        };
        assert!(call("cat C:\\Dev\\proj\\a.rs") && call("ls /c/dev/proj") && call("cat 'c:/DEV/proj/x'"));
        assert!(!call("cargo test"));
    }
}
