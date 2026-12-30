//! Checks (W6, S4): a rule that was written down and still broken, enforced by ccx. A check is a tool name and a pattern
//! over what the call was given; a matching call is refused (or only warned about) once a session, with the rule's text.
//! It is data, never a command: it lives on an accepted proposal in the inbox, so Revert switches it off.

use std::io::Write;
use std::path::{Path, PathBuf};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::inbox::Inbox;
use crate::signals::{Evidence, Kind};

/// The tools a check may watch.
pub const TOOLS: [&str; 6] = ["Bash", "PowerShell", "Read", "Edit", "Write", "Grep"];
/// Longest pattern and message a check may have.
const MAX_PATTERN: usize = 200;
const MAX_MESSAGE: usize = 300;
/// Ordinary calls: a pattern that matches half of them is not a pattern of a mistake.
const HARMLESS: [&str; 6] = ["ls -la", "git status", "cargo build", "npm test", "README.md", "src/main.rs"];
/// What starts every refusal and warning of a check, so it is not counted as a failed call.
pub const MARKER: &str = "[ccx check]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub tool: String,
    /// A regular expression over the command, or the file path.
    pub pattern: String,
    /// Say the rule and let the call run, instead of refusing it.
    #[serde(default)]
    pub warn: bool,
    /// Only a `Read` of a whole file: one given `offset`, `limit` or `pages` is what such a rule asks for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}

impl Check {
    fn regex(&self) -> Option<Regex> {
        RegexBuilder::new(&self.pattern).size_limit(1 << 18).build().ok()
    }

    /// Whether a call of `tool` given `input` is one this check is about.
    pub fn matches(&self, tool: &str, input: &Value) -> bool {
        tool == self.tool && !self.spares(input) && self.regex().is_some_and(|r| r.is_match(&crate::signals::one_line_input(input)))
    }

    /// A ranged read, which a check of whole reads lets through.
    fn spares(&self, input: &Value) -> bool {
        self.whole && ["offset", "limit", "pages"].iter().any(|k| !input[*k].is_null())
    }

    /// Narrow a `Read` check to whole reads when every read it cites was one for its huge output: a path pattern alone
    /// would refuse the ranged read that is the fix.
    pub fn narrow_to(&mut self, cited: &[Evidence]) {
        let mut reads = cited.iter().filter(|e| call_of(e).0 == "Read").peekable();
        self.whole = self.tool == "Read" && reads.peek().is_some() && reads.all(|e| e.kind == Kind::BigOutput);
    }
}

/// The call an item of evidence happened in: its tool and what it was given.
fn call_of(e: &Evidence) -> (&str, &str) {
    let context = e.context.split_once("; before: ").filter(|_| e.context.starts_with("in ")).map_or(e.context.as_str(), |x| x.1);
    context.split_once(char::is_whitespace).unwrap_or((context, ""))
}

/// Whether a proposed check may be filed: a pattern that is neither broken nor about everything, a short message, and at
/// least one call among the evidence it cites that it would have caught.
pub fn valid(check: &Check, message: &str, cited: &[Evidence]) -> Result<(), &'static str> {
    if !TOOLS.contains(&check.tool.as_str()) {
        return Err("not a tool a check can watch");
    }
    if check.pattern.is_empty() || check.pattern.len() > MAX_PATTERN || message.trim().is_empty() || message.len() > MAX_MESSAGE {
        return Err("the pattern or the message is empty or too long");
    }
    let r = check.regex().ok_or("the pattern is not a regular expression")?;
    // Escapes such as `\s` and `\b` say nothing about what is looked for.
    let (mut literal, mut chars) = (0, check.pattern.chars());
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c.is_alphanumeric() {
            literal += 1;
        }
    }
    if r.is_match("") || literal < 3 || HARMLESS.iter().filter(|h| r.is_match(h)).count() >= 3 {
        return Err("the pattern would match ordinary calls");
    }
    if !cited.iter().map(call_of).any(|(tool, given)| tool == check.tool && r.is_match(given)) {
        return Err("the pattern matches none of the calls it cites");
    }
    Ok(())
}

/// A check in force.
#[derive(Debug, Clone, PartialEq)]
pub struct Active {
    pub id: u64,
    pub check: Check,
    pub message: String,
}

/// The checks in force in `folder`'s project.
pub fn active(inbox: &Inbox, folder: &Path) -> Vec<Active> {
    let folder = ccx_history::project_of(folder);
    inbox
        .items
        .iter()
        .filter(|p| p.folder == folder && p.in_use())
        .filter_map(|p| Some(Active { id: p.id, check: p.check.clone()?, message: p.text.clone() }))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Refused,
    /// A call that matched after the session had been refused once: it ran.
    Again,
    Warned,
}

/// One line of `checks.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub ts: u64,
    pub id: u64,
    pub sid: String,
    pub what: What,
}

/// `%APPDATA%\ccx\checks.jsonl`.
pub fn default_log() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("checks.jsonl"))
}

pub fn load_log(path: &Path) -> Vec<Event> {
    std::fs::read_to_string(path).map(|s| s.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

pub fn append_log(path: &Path, events: &[Event]) -> std::io::Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: String = events.iter().filter_map(|e| serde_json::to_string(e).ok()).map(|l| l + "\n").collect();
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(text.as_bytes())
}

/// How often one check acted: sessions refused, later matching calls that ran all the same, sessions warned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub refused: usize,
    pub again: usize,
    pub warned: usize,
}

pub fn tally(log: &[Event], id: u64) -> Tally {
    let count = |w| log.iter().filter(|e| e.id == id && e.what == w).count();
    Tally { refused: count(What::Refused), again: count(What::Again), warned: count(What::Warned) }
}

/// What the `PreToolUse` hook does with one call: what to record, and what to answer (`None` = let it run, say nothing).
pub fn decide(checks: &[Active], payload: &Value, log: &[Event], now_ms: u64) -> (Vec<Event>, Option<Value>) {
    let (Some(tool), Some(sid)) = (payload["tool_name"].as_str(), payload["session_id"].as_str().filter(|s| !s.is_empty())) else { return (Vec::new(), None) };
    let had = |id, what| log.iter().any(|e| e.id == id && e.what == what && e.sid == sid);
    let mut events = Vec::new();
    let (mut refusal, mut warning) = (None, None);
    for a in checks.iter().filter(|a| a.check.matches(tool, &payload["tool_input"])) {
        let what = match (a.check.warn, had(a.id, What::Refused), had(a.id, What::Warned)) {
            (false, false, _) => What::Refused,
            (false, true, _) => What::Again,
            (true, _, false) => What::Warned,
            (true, _, true) => continue,
        };
        // One refusal per call: a second check waits for the call to be made again.
        match what {
            What::Refused if refusal.is_some() => continue,
            What::Refused => refusal = Some(format!("{MARKER} {} Refused once: if this call is right after all, make it again.", a.message)),
            What::Warned => warning = Some(format!("{MARKER} {}", a.message)),
            What::Again => {}
        }
        events.push(Event { ts: now_ms, id: a.id, sid: sid.to_owned(), what });
    }
    let answer = match (refusal, warning) {
        (Some(r), _) => Some(json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": r } })),
        (None, Some(w)) => Some(json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "additionalContext": w } })),
        (None, None) => None,
    };
    (events, answer)
}

/// What a check would have done to past calls: how many it matches in `sessions`, how many of those failed anyway, and
/// how many calls of its tool there were.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Replay {
    pub matched: usize,
    pub failed: usize,
    pub calls: usize,
}

/// [`Replay`] of each of `checks` over the session files, reading each file once.
pub fn replay(checks: &[&Check], sessions: &[PathBuf]) -> Vec<Replay> {
    let patterns: Vec<Option<Regex>> = checks.iter().map(|c| c.regex()).collect();
    let mut out = vec![Replay::default(); checks.len()];
    for path in sessions {
        for e in ccx_history::load_history(path, usize::MAX) {
            let ccx_history::HistoryEntry::Tool { name, input, result, is_error, .. } = e else { continue };
            // A refusal of the check itself is not a call that was made.
            if is_error && result.as_deref().is_some_and(|r| r.contains(MARKER)) {
                continue;
            }
            let given = crate::signals::one_line_input(&input);
            for ((c, r), n) in checks.iter().zip(&patterns).zip(&mut out) {
                if name != c.tool {
                    continue;
                }
                n.calls += 1;
                if !c.spares(&input) && r.as_ref().is_some_and(|r| r.is_match(&given)) {
                    n.matched += 1;
                    n.failed += usize::from(is_error);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(tool: &str, pattern: &str, warn: bool) -> Check {
        Check { tool: tool.into(), pattern: pattern.into(), warn, whole: false }
    }

    #[test]
    fn a_check_made_from_big_reads_lets_ranged_reads_through() {
        let big = Evidence { kind: Kind::BigOutput, excerpt: "31411 characters of output".into(), context: "in 3 sessions; before: Read C:/a/inbox.rs".into() };
        let mut c = check("Read", r"inbox\.rs$", false);
        c.narrow_to(&[big.clone(), ev("Bash cat inbox.rs")]);
        assert!(c.whole);
        assert!(c.matches("Read", &json!({ "file_path": "C:/a/inbox.rs" })));
        for ranged in [json!({ "file_path": "C:/a/inbox.rs", "offset": 40 }), json!({ "file_path": "C:/a/inbox.rs", "limit": 80 })] {
            assert!(!c.matches("Read", &ranged), "{ranged}");
        }
        // A rule about reading the file at all, and one that is not about `Read`, stay as they are.
        c.narrow_to(&[big.clone(), ev("Read C:/a/inbox.rs")]);
        assert!(!c.whole);
        c.narrow_to(&[]);
        assert!(!c.whole);
        let mut bash = check("Bash", "nxtest", false);
        bash.narrow_to(&[big]);
        assert!(!bash.whole);
    }

    fn ev(context: &str) -> Evidence {
        Evidence { kind: Kind::ToolError, excerpt: "failed".into(), context: context.into() }
    }

    #[test]
    fn a_pattern_must_be_narrow_and_catch_what_it_cites() {
        let cited = [ev("in 3 sessions; before: Bash cargo nxtest run")];
        assert_eq!(valid(&check("Bash", r"cargo\s+nxtest", false), "Use nextest.", &cited), Ok(()));
        for (c, why) in [
            (check("Agent", "nxtest", false), "not a tool a check can watch"),
            (check("Bash", "nx(test", false), "the pattern is not a regular expression"),
            (check("Bash", r"\s\S*", false), "the pattern would match ordinary calls"),
            (check("Bash", "cargo|git|npm", false), "the pattern would match ordinary calls"),
            (check("Bash", "pytest", false), "the pattern matches none of the calls it cites"),
            (check("PowerShell", "nxtest", false), "the pattern matches none of the calls it cites"),
        ] {
            assert_eq!(valid(&c, "Use nextest.", &cited), Err(why), "{}", c.pattern);
        }
        assert!(valid(&check("Bash", "nxtest", false), "  ", &cited).is_err());
    }

    #[test]
    fn a_session_is_refused_once_and_warned_once() {
        let refuse = Active { id: 1, check: check("Bash", "nxtest", false), message: "Use nextest.".into() };
        let warn = Active { id: 2, check: check("Bash", "cargo", true), message: "Build on D:.".into() };
        let call = |sid: &str, cmd: &str| json!({ "tool_name": "Bash", "session_id": sid, "tool_input": { "command": cmd } });
        let mut log = Vec::new();
        let mut run = |payload: Value| {
            let (events, answer) = decide(&[refuse.clone(), warn.clone()], &payload, &log, 5);
            log.extend(events.clone());
            (events.iter().map(|e| (e.id, e.what)).collect::<Vec<_>>(), answer.map(|a| a.to_string()).unwrap_or_default())
        };
        let (did, said) = run(call("s", "cargo nxtest"));
        assert_eq!(did, [(1, What::Refused), (2, What::Warned)]);
        assert!(said.contains("deny") && said.contains("[ccx check] Use nextest."), "{said}");
        let (did, said) = run(call("s", "cargo nxtest"));
        assert_eq!((did, said.as_str()), (vec![(1, What::Again)], ""), "asked again, it runs, and the warning is not repeated");
        assert_eq!(run(call("t", "ls")).0, []);
        assert_eq!(run(call("t", "cargo build")).0, [(2, What::Warned)]);
        assert!(run(call("t", "cargo nxtest")).1.contains("deny"), "another session is refused too");
        assert_eq!(tally(&log, 1), Tally { refused: 2, again: 1, warned: 0 });
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("checks.jsonl");
        append_log(&path, &log).unwrap();
        assert_eq!(load_log(&path), log);
    }

    #[test]
    fn a_replay_counts_the_calls_it_would_have_stopped() {
        let d = tempfile::tempdir().unwrap();
        let call = |id: &str, cmd: &str, err: bool| {
            [
                json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Bash","input":{"command":cmd}}]}}),
                json!({"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":if err { "Exit code 1" } else { "ok" },"is_error":err}]}}),
            ]
        };
        let lines: Vec<Value> = [call("1", "cargo nxtest", true), call("2", "cargo nxtest -p x", false), call("3", "ls", false)].concat();
        let f = d.path().join("s.jsonl");
        std::fs::write(&f, lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
        let c = check("Bash", "nxtest", false);
        assert_eq!(replay(&[&c], &[f]), [Replay { matched: 2, failed: 1, calls: 3 }]);
    }
}
