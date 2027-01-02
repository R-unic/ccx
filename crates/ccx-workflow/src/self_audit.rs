//! The self-audit: ccx's own log and guard records of the last 7 days against the 7 before, for faults a retro cannot
//! see because it reads one session's tool calls. No tokens and nothing sent; findings become tasks
//! ([`crate::ccx_tasks`]).
//!
//! It knows no particular fault. It looks for a warning or error that is new, much more frequent or simply frequent,
//! separate copies whose work never reached the main checkout, a guard that refuses much more than before, a guard
//! that got slow, and what is over budget in ccx's own measurements ([`crate::health`]). A quiet week finds nothing.
//! The thresholds are guesses checked against one user's records
//! (`docs/findings/self-audit-2026-12-27.md`).

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::health;

const DAY_MS: u64 = 24 * 3600 * 1000;
/// How often the audit runs, and the length of each of the two windows it compares.
pub const EVERY_MS: u64 = 7 * DAY_MS;
/// This many times as often as the week before counts as more.
const GROWN: f64 = 3.0;
/// Warnings of one shape in a week before it is worth a look (an error needs one).
const MIN_WARNINGS: usize = 3;
/// This many of one shape in a week are worth a look even when the week before had as many.
const STEADY: usize = 10;
/// Its freezes are also measured, by step: the log's own lines would file them twice.
const STALL_TARGET: &str = "ccx::stall";
/// Separate copies left unmerged before it is worth a look, and how long one may still be on its way.
const MIN_UNMERGED: usize = 3;
const MERGE_SETTLES_MS: u64 = 6 * 3600 * 1000;
/// Refusals by one guard in a week before a rise counts.
const MIN_REFUSALS: usize = 10;
/// A guard is slow when its slowest twentieth takes this long and twice what it did, over this many calls a week.
const SLOW_US: u64 = 100_000;
const MIN_TIMED: usize = 100;
/// Quotes given with a finding.
const EXAMPLES: usize = 3;
/// Characters of a message that name its shape, at least: enough to tell two warnings of one module apart.
const SHAPE_CHARS: usize = 12;

/// Something in ccx's records worth a look.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    /// Names the same thing in every week's audit.
    pub key: String,
    pub title: String,
    pub detail: String,
    pub examples: Vec<String>,
    /// When it happened this week (unix ms), and how many of those make it worth a look.
    pub times: Vec<u64>,
    pub min: usize,
}

/// One line of ccx's log.
struct Line<'a> {
    at: u64,
    level: &'a str,
    target: &'a str,
    text: &'a str,
}

/// `2026-12-26T17:23:15.170Z INFO  ccx::chat [main]: text`; `None` for a continuation line.
fn parse(l: &str) -> Option<Line<'_>> {
    let (at, rest) = l.split_once(' ')?;
    let at = ccx_history::speed::parse_ts(at)?;
    let (level, rest) = rest.split_once(' ')?;
    let (target, rest) = rest.trim_start().split_once(" [")?;
    let (_, text) = rest.split_once("]: ")?;
    Some(Line { at, level, target, text })
}

/// Trouble of the service, the account or the network, or something the user stopped: not ccx's.
pub(crate) fn not_ours(text: &str) -> bool {
    ["api_error", "aborted_", "hit your", "usage limit", "authenticat", "interrupted", "model is not supported"].iter().any(|s| text.contains(s))
}

/// What stays the same between two warnings about one thing: the text up to its first colon (the next one when that is
/// very short), with numbers, quoted text, paths and ids replaced.
pub(crate) fn shape(text: &str) -> String {
    // Each place that panics is its own fault: dismissing one must not hide the next.
    if let Some((_, at)) = text.starts_with("PANIC ").then(|| text.split_once("panicked at ")).flatten() {
        let mut place = at.trim_end_matches(':').rsplitn(2, ':');
        let (column, file_line) = (place.next().unwrap_or_default(), place.next());
        return format!("PANIC at {}", file_line.unwrap_or(column));
    }
    let end = text.match_indices(": ").map(|(i, _)| i).find(|i| *i >= SHAPE_CHARS).unwrap_or(text.len());
    let mut out: Vec<&str> = Vec::new();
    let mut quoted = false;
    for w in text[..end].split_whitespace() {
        let marks = w.matches(['"', '`']).count();
        let variable = quoted || marks > 0 || w.contains(['\\', '/']) || w.chars().any(|c| c.is_ascii_digit());
        quoted ^= marks % 2 == 1;
        let w = if variable { "#" } else { w };
        if !(w == "#" && out.last() == Some(&"#")) {
            out.push(w);
        }
    }
    out.join(" ")
}

/// This week and the one before, with how much of the earlier one the records cover.
struct Weeks {
    now: u64,
    /// Share of the week before that is on record (0 to 1).
    covered: f64,
}

impl Weeks {
    fn new(now: u64, first: Option<u64>) -> Weeks {
        let start = now.saturating_sub(2 * EVERY_MS);
        let mid = now.saturating_sub(EVERY_MS);
        let covered = first.map_or(0.0, |f| mid.saturating_sub(f.max(start)) as f64 / EVERY_MS as f64);
        Weeks { now, covered }
    }
    /// `Some(true)` = this week, `Some(false)` = the week before.
    fn of(&self, at: u64) -> Option<bool> {
        let age = self.now.checked_sub(at)?;
        (age < 2 * EVERY_MS).then_some(age < EVERY_MS)
    }
    /// Enough of the week before is on record to say what is new.
    fn comparable(&self) -> bool {
        self.covered >= 1.0 / 7.0
    }
}

fn clip(s: &str) -> String {
    s.chars().take(300).collect()
}

fn times_word(n: usize) -> String {
    if n == 1 { "once".into() } else { format!("{n} times") }
}

fn log_key(target: &str, shape: &str) -> String {
    format!("log:{target}:{shape}")
}

const MERGE_KEY: &str = "merge:left-out";

/// Whether an auto-merge outcome left the copy's work behind.
fn left_out(outcome: &str) -> bool {
    outcome.starts_with("Skipped") || outcome.starts_with("Conflict")
}

/// Warnings and errors that are new this week or at least [`GROWN`] times as frequent as the week before.
fn warnings(lines: &[Line], w: &Weeks) -> Vec<Finding> {
    #[derive(Default)]
    struct Seen<'a> {
        error: bool,
        now: Vec<&'a Line<'a>>,
        before: usize,
    }
    let mut seen: BTreeMap<(&str, String), Seen> = BTreeMap::new();
    for l in lines.iter().filter(|l| matches!(l.level, "WARN" | "ERROR") && !not_ours(l.text)) {
        let Some(this) = w.of(l.at) else { continue };
        let s = seen.entry((l.target, shape(l.text))).or_default();
        s.error |= l.level == "ERROR";
        if this { s.now.push(l) } else { s.before += 1 }
    }
    let grown = |s: &Seen| s.now.len() as f64 >= GROWN * s.before as f64 / w.covered;
    seen.into_iter()
        .filter_map(|((target, shape), s)| {
            let min = if s.error { 1 } else { MIN_WARNINGS };
            let more = s.now.len() >= min && w.comparable() && grown(&s);
            let steady = s.now.len() >= STEADY && target != STALL_TARGET;
            (more || steady).then_some((target, shape, s, more))
        })
        .map(|(target, shape, s, more)| Finding {
            key: log_key(target, &shape),
            title: format!("{} in ccx's log: {shape}", match (more, s.before, s.error) {
                (false, ..) => "Recurring warning",
                (true, 0, true) => "New error",
                (true, 0, false) => "New warning",
                _ => "More frequent warning",
            }),
            detail: format!("Logged by `{target}` {} in the last 7 days, {} in the 7 before.", times_word(s.now.len()), if s.before == 0 { "never".into() } else { times_word(s.before) }),
            examples: s.now.iter().rev().take(EXAMPLES).map(|l| clip(l.text)).collect(),
            times: s.now.iter().map(|l| l.at).collect(),
            min: if s.error { 1 } else { MIN_WARNINGS },
        })
        .collect()
}

/// Separate copies whose last merge attempt this week did not work. A copy is told apart by its folder's name; lines
/// that name none, from an older ccx, by the session's uid within one run (uids start over with each).
fn unmerged(lines: &[Line], w: &Weeks) -> Option<Finding> {
    let mut run = 0;
    let mut last: BTreeMap<(usize, &str), (u64, &str)> = BTreeMap::new();
    for l in lines {
        if l.target == "ccx" && l.text.starts_with("ccx ") && l.text.contains(" start pid=") && !l.text.contains("\"--mock\"") {
            run += 1;
        }
        let Some(rest) = l.text.strip_prefix("auto-merge uid=") else { continue };
        let (Some(uid), Some((head, outcome))) = (rest.split([' ', ':']).next(), rest.split_once(": ")) else { continue };
        if w.of(l.at) == Some(true) {
            let id = head.split_once(" copy=").map_or((run, uid), |(_, copy)| (0, copy));
            last.insert(id, (l.at, outcome));
        }
    }
    let total = last.len();
    let left: Vec<(u64, &str)> = last.into_values().filter(|(at, o)| left_out(o) && w.now - at > MERGE_SETTLES_MS).collect();
    (left.len() >= MIN_UNMERGED).then(|| Finding {
        key: MERGE_KEY.into(),
        title: "Finished work in separate copies did not reach the main checkout".into(),
        detail: format!("The last merge attempt failed for {} of the {total} separate copies ccx tried to merge in the last 7 days.", left.len()),
        examples: left.iter().rev().take(EXAMPLES).map(|(_, o)| clip(o)).collect(),
        times: left.iter().map(|(at, _)| *at).collect(),
        min: MIN_UNMERGED,
    })
}

/// One line of `guard\log.jsonl`: time (s), hook, outcome, time taken (µs).
#[derive(Deserialize)]
struct Hook<'a> {
    t: u64,
    #[serde(borrow)]
    h: std::borrow::Cow<'a, str>,
    #[serde(borrow)]
    o: std::borrow::Cow<'a, str>,
    #[serde(default)]
    us: u64,
}

fn p95(v: &mut [u64]) -> u64 {
    v.sort_unstable();
    v.get(v.len() * 95 / 100).copied().unwrap_or(0)
}

/// Guards that refuse far more of their calls than the week before, or got slow.
fn guards(log: &str, now: u64) -> Vec<Finding> {
    #[derive(Default)]
    struct Week {
        calls: usize,
        refused: Vec<u64>,
        passed_us: Vec<u64>,
    }
    let mut first = None;
    let mut hooks: BTreeMap<String, [Week; 2]> = BTreeMap::new();
    let two_weeks = Weeks { now, covered: 1.0 };
    for h in log.lines().filter_map(|l| serde_json::from_str::<Hook>(l).ok()) {
        let at = h.t * 1000;
        first = first.or(Some(at));
        let Some(this) = two_weeks.of(at) else { continue };
        if !hooks.contains_key(&*h.h) {
            hooks.insert(h.h.to_string(), Default::default());
        }
        let Some(week) = hooks.get_mut(&*h.h).map(|w| &mut w[usize::from(this)]) else { continue };
        week.calls += 1;
        match &*h.o {
            "deny" | "refused" => week.refused.push(at),
            "pass" => week.passed_us.push(h.us),
            _ => {}
        }
    }
    if !Weeks::new(now, first).comparable() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (name, [mut before, mut this]) in hooks {
        let share = |w: &Week| w.refused.len() as f64 / w.calls.max(1) as f64;
        if this.refused.len() >= MIN_REFUSALS && share(&this) >= GROWN * share(&before) {
            out.push(Finding {
                key: format!("guard:{name}:refusals"),
                title: format!("The `{name}` guard refuses more than before"),
                detail: format!(
                    "It refused {} of {} calls in the last 7 days ({:.1} %), {} of {} in the 7 before ({:.1} %). Each refusal costs a turn: check that they are right and worth it.",
                    this.refused.len(), this.calls, share(&this) * 100.0, before.refused.len(), before.calls, share(&before) * 100.0
                ),
                examples: Vec::new(),
                times: std::mem::take(&mut this.refused),
                min: MIN_REFUSALS,
            });
        }
        if this.passed_us.len() >= MIN_TIMED && before.passed_us.len() >= MIN_TIMED {
            let (a, b) = (p95(&mut before.passed_us), p95(&mut this.passed_us));
            if b >= SLOW_US && b >= 2 * a {
                out.push(Finding {
                    key: format!("guard:{name}:slow"),
                    title: format!("The `{name}` guard got slower"),
                    detail: format!("One call in 20 waits {} ms or more for it, {} ms the week before.", b / 1000, a / 1000),
                    examples: Vec::new(),
                    times: vec![now],
                    min: 1,
                });
            }
        }
    }
    out
}

/// Look through ccx's log (`log`, oldest line first) and guard records (`guard`, JSON lines).
pub fn audit(log: &str, guard: &str, now_ms: u64) -> Vec<Finding> {
    let lines: Vec<Line> = log.lines().filter_map(parse).filter(|l| l.at <= now_ms).collect();
    let weeks = Weeks::new(now_ms, lines.first().map(|l| l.at));
    let mut out = warnings(&lines, &weeks);
    out.extend(unmerged(&lines, &weeks));
    out.extend(guards(guard, now_ms));
    out
}

/// When the thing each of `keys` names was last in ccx's log, whatever the thresholds say: a fault that stays as
/// frequent as it was is no longer a finding, yet is not gone. Only warnings and merges left out are told by the log, so
/// other keys are absent, as is every key when the log does not reach back a week. 0 = not in it.
pub fn last_logged<'a>(log: &str, keys: impl IntoIterator<Item = &'a str>, now_ms: u64) -> BTreeMap<String, u64> {
    let lines: Vec<Line> = log.lines().filter_map(parse).filter(|l| l.at <= now_ms).collect();
    if lines.first().is_none_or(|l| now_ms - l.at < EVERY_MS) {
        return BTreeMap::new();
    }
    let mut out: BTreeMap<String, u64> = keys.into_iter().filter(|k| k.starts_with("log:") || *k == MERGE_KEY).map(|k| (k.to_owned(), 0)).collect();
    for l in &lines {
        let key = if l.text.starts_with("auto-merge uid=") && l.text.split_once(": ").is_some_and(|(_, o)| left_out(o)) {
            MERGE_KEY.to_owned()
        } else if matches!(l.level, "WARN" | "ERROR") && !not_ours(l.text) {
            log_key(l.target, &shape(l.text))
        } else {
            continue;
        };
        if let Some(at) = out.get_mut(&key) {
            *at = l.at.max(*at);
        }
    }
    out
}

/// [`last_logged`] for the guard tasks among `keys`: when the guard last refused [`MIN_REFUSALS`] times within a week,
/// or `now_ms` while it is still slow. A key is absent when the records do not reach back a week, and a slow one also
/// when too few calls were timed this week to tell. 0 = not in them.
fn guards_last<'a>(log: &str, keys: impl IntoIterator<Item = &'a str>, now_ms: u64) -> BTreeMap<String, u64> {
    let hooks: Vec<Hook> = log.lines().filter_map(|l| serde_json::from_str(l).ok()).filter(|h: &Hook| h.t * 1000 <= now_ms).collect();
    if hooks.first().is_none_or(|h| now_ms - h.t * 1000 < EVERY_MS) {
        return BTreeMap::new();
    }
    let mut out = BTreeMap::new();
    for key in keys {
        let Some((name, fault)) = key.strip_prefix("guard:").and_then(|k| k.rsplit_once(':')) else { continue };
        let of = hooks.iter().filter(|h| h.h == name);
        if fault == "refusals" {
            let at: Vec<u64> = of.filter(|h| matches!(&*h.o, "deny" | "refused")).map(|h| h.t * 1000).collect();
            let last = at.windows(MIN_REFUSALS).rev().find(|w| w[MIN_REFUSALS - 1] - w[0] < EVERY_MS);
            out.insert(key.to_owned(), last.map_or(0, |w| w[MIN_REFUSALS - 1]));
        } else if fault == "slow" {
            let mut us: Vec<u64> = of.filter(|h| h.o == "pass" && now_ms - h.t * 1000 < EVERY_MS).map(|h| h.us).collect();
            if us.len() >= MIN_TIMED {
                out.insert(key.to_owned(), if p95(&mut us) >= SLOW_US { now_ms } else { 0 });
            }
        }
    }
    out
}

/// [`audit_files`], and [`last_logged`] and [`guards_last`] for `keys` from the same reading.
pub fn check_files(log_dir: &Path, guard_dir: &Path, keys: &[String], now_ms: u64) -> (Vec<Finding>, BTreeMap<String, u64>) {
    let (log, guard) = (read_log(log_dir), read(guard_dir.join("log.jsonl")));
    let mut found = audit(&log, &guard, now_ms);
    let measured = health::read(log_dir);
    found.extend(health::findings(&measured, now_ms));
    let mut logged = last_logged(&log, keys.iter().map(String::as_str), now_ms);
    logged.extend(guards_last(&guard, keys.iter().map(String::as_str), now_ms));
    logged.extend(health::last_seen(&measured, keys.iter().map(String::as_str), now_ms));
    (found, logged)
}

/// `ccx.log.1` and `ccx.log` in `log_dir`, oldest line first. Missing ones count as empty.
fn read_log(log_dir: &Path) -> String {
    read(log_dir.join("ccx.log.1")) + &read(log_dir.join("ccx.log"))
}

fn read(p: std::path::PathBuf) -> String {
    std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// [`audit`] and [`crate::health::findings`] on the files: the logs and measurements in `log_dir`, `log.jsonl` in
/// `guard_dir`. Missing ones count as empty.
pub fn audit_files(log_dir: &Path, guard_dir: &Path, now_ms: u64) -> Vec<Finding> {
    check_files(log_dir, guard_dir, &[], now_ms).0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-27T00:00:00Z.
    const NOW: u64 = 1_798_329_600_000;

    fn at(days_ago: f64) -> u64 {
        NOW - (days_ago * DAY_MS as f64) as u64
    }
    fn line(days_ago: f64, level: &str, target: &str, text: &str) -> String {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(at(days_ago));
        format!("{} {level:<5} {target} [main]: {text}\n", stamp(t))
    }
    /// The log's own time format, from the seconds of the day and a fixed set of December days.
    fn stamp(t: std::time::SystemTime) -> String {
        let ms = t.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        // 2026-12-01T00:00:00Z
        let since = ms - 1_796_083_200_000;
        let (d, r) = (since / DAY_MS, since % DAY_MS);
        format!("2026-12-{:02}T{:02}:{:02}:{:02}.{:03}Z", d + 1, r / 3_600_000, r / 60_000 % 60, r / 1000 % 60, r % 1000)
    }
    fn hook(days_ago: f64, h: &str, o: &str, us: u64) -> String {
        format!("{{\"t\":{},\"s\":\"x\",\"h\":\"{h}\",\"o\":\"{o}\",\"us\":{us},\"c\":0}}\n", at(days_ago) / 1000)
    }

    #[test]
    fn a_shape_ignores_what_varies() {
        assert_eq!(shape("turn failed (terminal_reason=completed): Built. The jar boots"), "turn failed (terminal_reason=completed)");
        assert_eq!(shape("UI thread back after 1204 ms"), "UI thread back after # ms");
        assert_eq!(shape("retro for 1a2b-3 failed: the run failed"), "retro for # failed");
        assert_eq!(shape("accounts: list failed: cswap timed out"), "accounts: list failed");
        assert_eq!(shape("could not read \"C:\\a b\\c.txt\" again"), "could not read # again");
    }

    /// The fault of 2026-12-23: good turns logged as failed, each with its own reply as the text.
    #[test]
    fn a_new_warning_is_found_whatever_its_text_and_a_steady_one_is_not() {
        let mut log = line(13.0, "INFO", "ccx", "ccx 1.0 start pid=1 args=[]");
        for i in 0..4 {
            log += &line(6.0 - i as f64, "WARN", "ccx_session::transcript", &format!("turn failed (terminal_reason=completed): Reply number {i}: done"));
            log += &line(12.0 - i as f64, "WARN", "ccx::stall", "UI thread stalled; last step: pump");
            log += &line(5.0 - i as f64, "WARN", "ccx::stall", "UI thread stalled; last step: pump");
            log += &line(5.0 - i as f64, "WARN", "ccx_session::transcript", "turn failed (terminal_reason=api_error, api_error_status=529): overloaded");
        }
        log += "  a continuation line of a panic\n";
        let f = audit(&log, "", NOW);
        assert_eq!(f.len(), 1, "{f:#?}");
        assert_eq!(f[0].title, "New warning in ccx's log: turn failed (terminal_reason=completed)");
        assert!(f[0].detail.contains("4 times in the last 7 days, never in the 7 before"), "{}", f[0].detail);
        assert_eq!((f[0].examples.len(), f[0].times.len()), (3, 4));
    }

    #[test]
    fn a_frequent_warning_is_found_even_when_it_always_was() {
        let mut log = line(13.0, "INFO", "ccx", "x");
        for i in 0..STEADY {
            let d = 0.5 + i as f64 / 10.0;
            log += &line(d + 7.0, "WARN", "ccx::chat", "title request failed: no thread");
            log += &line(d, "WARN", "ccx::chat", "title request failed: no thread");
            log += &line(d, "WARN", "ccx::stall", "UI thread stalled; last step: pump");
        }
        log += &line(12.0, "WARN", "ccx::stall", "UI thread stalled; last step: pump").repeat(STEADY);
        let f = audit(&log, "", NOW);
        assert_eq!(f.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["Recurring warning in ccx's log: title request failed"]);
    }

    #[test]
    fn each_place_that_panics_is_its_own_fault() {
        assert_eq!(shape("PANIC on thread Some(\"main\"): panicked at crates\\a\\b.rs:12:5:"), "PANIC at crates\\a\\b.rs:12");
        assert_ne!(shape("PANIC on thread None: panicked at a.rs:1:2:"), shape("PANIC on thread None: panicked at a.rs:9:2:"));
    }

    #[test]
    fn one_error_is_enough_but_not_on_a_first_week() {
        let error = line(2.0, "ERROR", "ccx", "PANIC on thread Some(\"main\"): boom");
        assert_eq!(audit(&(line(13.0, "INFO", "ccx", "x") + &error), "", NOW).len(), 1);
        assert_eq!(audit(&(line(6.0, "INFO", "ccx", "x") + &error), "", NOW), [], "nothing to compare with");
    }

    #[test]
    fn copies_that_never_merged_are_counted_by_their_last_attempt() {
        let merge = |d: f64, uid: u32, what: &str| line(d, "INFO", "ccx::chat::auto_merge_view", &format!("auto-merge uid={uid} again=false: {what}"));
        let start = |d: f64| line(d, "INFO", "ccx", "ccx 1.0 start pid=1 args=[]");
        let skipped = "Skipped(\"it would overwrite uncommitted changes in the main checkout to README.md\")";
        let merged = "Merged { branch: \"w\", base: \"master\", commits: 1 }";
        let mut log = start(6.0) + &merge(5.0, 1, skipped) + &merge(4.9, 1, merged) + &merge(4.8, 2, skipped) + &merge(4.7, 3, "Conflict { branch: \"w\" }");
        assert_eq!(audit(&log, "", NOW), [], "two left out is not a pattern");
        // The same uid in the next run of ccx is another session.
        log += &(start(3.0) + &merge(2.9, 1, skipped) + &merge(0.1, 4, skipped));
        let f = audit(&log, "", NOW);
        assert_eq!(f.len(), 1, "{f:#?}");
        assert!(f[0].detail.contains("3 of the 5 separate copies"), "one tried just now may still merge: {}", f[0].detail);
        assert!(f[0].examples[0].contains("README.md"));
        // A line that names the copy follows it across runs: merged after a restart, it is not left out.
        let named = |d: f64, uid: u32, copy: &str, what: &str| line(d, "INFO", "ccx::chat::auto_merge_view", &format!("auto-merge uid={uid} again=false copy={copy}: {what}"));
        let mut log = start(6.0) + &named(5.0, 1, "a", skipped) + &named(4.9, 2, "b", skipped) + &named(4.8, 3, "c", skipped);
        assert_eq!(audit(&log, "", NOW).len(), 1);
        log += &(start(3.0) + &named(2.9, 1, "c", merged));
        assert_eq!(audit(&log, "", NOW), [], "two copies left out is not a pattern");
    }

    #[test]
    fn a_guard_that_refuses_or_waits_far_more_is_found() {
        let mut g = String::new();
        for i in 0..200 {
            let d = 0.5 + i as f64 / 40.0;
            g += &hook(d + 7.0, "bulk-output", if i == 0 { "deny" } else { "pass" }, 400);
            g += &hook(d + 7.0, "commit", if i < 12 { "deny" } else { "pass" }, 400);
            g += &hook(d, "bulk-output", if i < 12 { "deny" } else { "pass" }, 400);
            g += &hook(d, "commit", if i < 12 { "deny" } else { "pass" }, if i < 100 { 250_000 } else { 400 });
        }
        let first = hook(13.9, "lock", "pass", 1);
        let keys: Vec<String> = audit("", &(first + &g), NOW).into_iter().map(|f| f.key).collect();
        assert_eq!(keys, ["guard:bulk-output:refusals", "guard:commit:slow"]);
    }

    #[test]
    fn a_fault_is_last_logged_when_it_last_happened_finding_or_not() {
        let log = line(13.0, "INFO", "ccx", "x")
            + &line(12.0, "WARN", "ccx::stall", "UI thread stalled; last step: pump")
            + &line(9.0, "INFO", "ccx::chat::auto_merge_view", "auto-merge uid=1 again=false: Skipped(\"busy\")")
            + &line(1.0, "INFO", "ccx::chat::auto_merge_view", "auto-merge uid=2 again=false: Merged { commits: 1 }");
        let stall = log_key("ccx::stall", &shape("UI thread stalled; last step: pump"));
        let seen = last_logged(&log, [stall.as_str(), MERGE_KEY, "log:ccx:gone", "guard:commit:slow"], NOW);
        assert_eq!(seen, BTreeMap::from([(stall.clone(), at(12.0)), (MERGE_KEY.to_owned(), at(9.0)), ("log:ccx:gone".to_owned(), 0)]));
        assert_eq!(last_logged(&line(6.0, "INFO", "ccx", "x"), [stall.as_str()], NOW), BTreeMap::new(), "too short to say");
    }

    #[test]
    fn a_guard_fault_is_last_seen_while_it_still_holds() {
        let mut g = hook(20.0, "lock", "pass", 1);
        // Ten refusals in two days, then one a week; a hook that was slow and no longer is.
        for i in 0..10 {
            g += &hook(12.0 - i as f64 / 5.0, "bulk-output", "deny", 400);
        }
        g += &hook(3.0, "bulk-output", "deny", 400);
        for i in 0..MIN_TIMED {
            g += &hook(1.0, "commit", "pass", 400);
            g += &hook(1.0, "lock", "pass", if i < 20 { 250_000 } else { 400 });
        }
        let keys = ["guard:bulk-output:refusals", "guard:commit:slow", "guard:lock:slow", "guard:other:slow", "log:ccx:x"];
        let seen = guards_last(&g, keys, NOW);
        let expected = [(keys[0], at(12.0 - 9.0 / 5.0) / 1000 * 1000), (keys[1], 0), (keys[2], NOW)];
        assert_eq!(seen, expected.into_iter().map(|(k, t)| (k.to_owned(), t)).collect());
        assert_eq!(guards_last(&hook(2.0, "lock", "pass", 1), keys, NOW), BTreeMap::new(), "too short to say");
    }

    #[test]
    fn missing_files_find_nothing() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(audit_files(d.path(), d.path(), NOW), []);
    }
}
