//! The self-audit's rules over what ccx measured about itself (`health.jsonl`, written by `ccx_log::health`): freezes,
//! processes started for nothing, messages ccx does not read, errors it keeps showing and slow starts. No tokens.
//!
//! Unlike the log rules, which look for a change from the week before, these are budgets: a fault that has always been
//! there is found too. The numbers are guesses, not tuned on records.

use std::collections::BTreeMap;
use std::path::Path;

use ccx_log::health as rec;
use serde::Deserialize;

use crate::self_audit::{not_ours, shape, Finding, EVERY_MS};

/// Freezes in one step within a week before it is worth a look.
const STALLS: usize = 5;
/// This many processes ending unused within [`BURST_MS`], each short-lived, is a restart loop or close to one.
const BURST: usize = 10;
const BURST_MS: u64 = 60_000;
const SHORT_LIVED_MS: u64 = 10_000;
/// The same error shown this often in a week.
const ERRORS: usize = 3;
/// The cold-start target (`docs/handoff.md`), and the starts in a week before their median says anything.
const SLOW_START_MS: u64 = 1_000;
const STARTS: usize = 5;
/// Quotes given with a finding.
const EXAMPLES: usize = 3;

#[derive(Debug, Deserialize)]
struct Row {
    t: u64,
    k: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    v: u64,
}

/// `health.jsonl.1` and `health.jsonl` in `dir`, oldest first. Missing ones count as empty.
pub fn read(dir: &Path) -> String {
    let of = |name: String| std::fs::read(dir.join(name)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    of(format!("{}.1", rec::FILE)) + &of(rec::FILE.to_owned())
}

/// The rows of the week before `now`.
fn week(records: &str, now: u64) -> Vec<Row> {
    records.lines().filter_map(|l| serde_json::from_str::<Row>(l).ok()).filter(|r| r.t <= now && now - r.t < EVERY_MS).collect()
}

fn when(t: u64) -> String {
    ccx_log::timestamp(std::time::UNIX_EPOCH + std::time::Duration::from_millis(t))
}

/// Median and largest of the rows' numbers.
fn spread(rows: &[&Row]) -> (u64, u64) {
    let mut v: Vec<u64> = rows.iter().map(|r| r.v).collect();
    v.sort_unstable();
    (v.get(v.len() / 2).copied().unwrap_or(0), v.last().copied().unwrap_or(0))
}

/// What a row counts towards. Rows of one key are one fault.
fn key(r: &Row) -> Option<String> {
    match r.k.as_str() {
        rec::STALL => Some(format!("health:stall:{}", r.n)),
        rec::UNUSED_PROCESS => Some("health:churn".into()),
        rec::UNKNOWN_MESSAGE => Some(format!("health:unread:{}", r.n)),
        rec::ERROR_SHOWN if !not_ours(&r.n) => Some(format!("health:error:{}", shape(&r.n))),
        rec::STARTUP => Some("health:startup".into()),
        _ => None,
    }
}

/// The short-lived unused processes that came in a burst.
fn bursts<'a>(rows: &[&'a Row]) -> Vec<&'a Row> {
    let mut short: Vec<&Row> = rows.iter().copied().filter(|r| r.v < SHORT_LIVED_MS).collect();
    short.sort_by_key(|r| r.t);
    let mut hit = vec![false; short.len()];
    let mut first = 0;
    for last in 0..short.len() {
        while short[last].t - short[first].t > BURST_MS {
            first += 1;
        }
        if last + 1 - first >= BURST {
            hit[first..=last].fill(true);
        }
    }
    short.into_iter().zip(hit).filter_map(|(r, h)| h.then_some(r)).collect()
}

fn finding(key: &str, rows: &[&Row], min: usize) -> Option<Finding> {
    let n = rows.len();
    let name = rows.first()?.n.as_str();
    let (median, longest) = spread(rows);
    let recent = || rows.iter().rev().take(EXAMPLES);
    let (title, detail, examples, used): (String, String, Vec<String>, Vec<u64>) = match rows[0].k.as_str() {
        rec::STALL => (
            format!("The window keeps freezing in: {name}"),
            format!("{n} times in the last 7 days, {median} ms at the median and {longest} ms at worst."),
            recent().map(|r| format!("{} ms at {}", r.v, when(r.t))).collect(),
            rows.iter().map(|r| r.t).collect(),
        ),
        rec::UNUSED_PROCESS => {
            let looped = bursts(rows);
            if looped.is_empty() {
                return None;
            }
            (
                "ccx starts agent processes and throws them away in bursts".into(),
                format!("{} processes in the last 7 days ended within {} s, before any message reached them, {BURST} or more of them within a minute. Something restarts sessions in a loop, or starts them before it knows how.", looped.len(), SHORT_LIVED_MS / 1000),
                looped.iter().rev().take(EXAMPLES).map(|r| format!("{} process lived {} ms, ended {}", r.n, r.v, when(r.t))).collect(),
                looped.iter().map(|r| r.t).collect(),
            )
        }
        rec::UNKNOWN_MESSAGE => {
            let (agent, kind) = name.split_once(':').unwrap_or(("The agent", name));
            (
                format!("ccx does not read a message {agent} sends: {kind}"),
                format!("Seen in {n} run{} of ccx in the last 7 days. Check what it says: show it if a user would want it, else add it to the ignored kinds in ccx-proto.", if n == 1 { "" } else { "s" }),
                Vec::new(),
                rows.iter().map(|r| r.t).collect(),
            )
        }
        rec::ERROR_SHOWN if n >= ERRORS => (
            format!("ccx keeps showing one error: {}", shape(name)),
            format!("Shown {n} times in the last 7 days. Fix what causes it, or say something the user can act on."),
            recent().map(|r| r.n.clone()).collect(),
            rows.iter().map(|r| r.t).collect(),
        ),
        rec::STARTUP if n >= STARTS && median > SLOW_START_MS => (
            "ccx starts slower than its target".into(),
            format!("The median of {n} starts in the last 7 days drew its first frame after {median} ms (target {SLOW_START_MS} ms), the slowest after {longest} ms."),
            recent().map(|r| format!("{} ms at {}", r.v, when(r.t))).collect(),
            rows.iter().filter(|r| r.v > SLOW_START_MS).map(|r| r.t).collect(),
        ),
        _ => return None,
    };
    // A freeze, burst or slow start that has stopped is not worth a task.
    (used.len() >= min).then(|| Finding { key: key.to_owned(), title, detail, examples, times: used, min })
}

fn min_for(key: &str) -> usize {
    match key.split(':').nth(1) {
        Some("stall") => STALLS,
        Some("churn") => BURST,
        Some("error") => ERRORS,
        Some("startup") => STARTS.div_ceil(2),
        _ => 1,
    }
}

/// What the week before `now` holds that is over budget.
pub fn findings(records: &str, now: u64) -> Vec<Finding> {
    let rows = week(records, now);
    let mut by_key: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
    for r in &rows {
        if let Some(k) = key(r) {
            by_key.entry(k).or_default().push(r);
        }
    }
    by_key.iter().filter_map(|(k, rows)| finding(k, rows, min_for(k))).collect()
}

/// When the thing each `health:` key of `keys` names was last recorded, whatever the budgets say; 0 = not in the week
/// before `now`. Empty while the records do not reach back a week.
pub fn last_seen<'a>(records: &str, keys: impl IntoIterator<Item = &'a str>, now: u64) -> BTreeMap<String, u64> {
    let all: Vec<Row> = records.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if all.first().is_none_or(|r| now.saturating_sub(r.t) < EVERY_MS) {
        return BTreeMap::new();
    }
    let mut out: BTreeMap<String, u64> = keys.into_iter().filter(|k| k.starts_with("health:")).map(|k| (k.to_owned(), 0)).collect();
    for r in all.iter().filter(|r| r.t <= now) {
        if let Some(at) = key(r).and_then(|k| out.get_mut(&k)) {
            *at = r.t.max(*at);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-27T00:00:00Z.
    const NOW: u64 = 1_798_329_600_000;
    const HOUR: u64 = 3_600_000;

    fn row(ago_ms: u64, k: &str, n: &str, v: u64) -> String {
        format!("{{\"t\":{},\"k\":\"{k}\",\"n\":\"{n}\",\"v\":{v}}}\n", NOW - ago_ms)
    }

    fn keys(records: &str) -> Vec<String> {
        findings(records, NOW).into_iter().map(|f| f.key).collect()
    }

    #[test]
    fn freezes_count_by_step_and_only_within_the_week() {
        let mut r = String::new();
        for i in 1..=4 {
            r += &row(i * HOUR, rec::STALL, "pump: queues", 300 * i);
            r += &row(i * HOUR, rec::STALL, "pump: workflows", 300);
            r += &row(8 * 24 * HOUR + i, rec::STALL, "pump: workflows", 300);
        }
        assert!(keys(&r).is_empty(), "four is not a habit");
        r += &row(5 * HOUR, rec::STALL, "pump: queues", 2_000);
        let f = findings(&r, NOW);
        assert_eq!(f.len(), 1, "{f:#?}");
        assert_eq!(f[0].key, "health:stall:pump: queues");
        assert!(f[0].detail.contains("5 times") && f[0].detail.contains("900 ms at the median and 2000 ms"), "{}", f[0].detail);
        assert_eq!((f[0].times.len(), f[0].examples.len()), (5, 3));
    }

    /// The loop of 2026-12-18: hundreds of processes in seconds, each stopped before a message.
    #[test]
    fn a_burst_of_unused_processes_is_found_and_the_same_number_over_a_day_is_not() {
        let spread: String = (1..=30).map(|i| row(i * HOUR / 4, rec::UNUSED_PROCESS, "Claude", 20)).collect();
        assert!(keys(&spread).is_empty());
        let lived: String = (1..=30).map(|i| row(i * 100, rec::UNUSED_PROCESS, "Claude", SHORT_LIVED_MS)).collect();
        assert!(keys(&lived).is_empty(), "processes that waited a while are a head start nobody used");
        let burst: String = (1..=12).map(|i| row(20 * HOUR + i * 15, rec::UNUSED_PROCESS, "Claude", 12)).collect();
        let f = findings(&(spread + &burst), NOW);
        assert_eq!(f.len(), 1, "{f:#?}");
        assert_eq!((f[0].key.as_str(), f[0].times.len()), ("health:churn", 12));
    }

    #[test]
    fn one_unread_kind_is_enough_and_errors_must_repeat() {
        let mut r = row(HOUR, rec::UNKNOWN_MESSAGE, "Claude:system/api_retry", 1);
        for (i, n) in [1, 2].into_iter().enumerate() {
            r += &row(HOUR + i as u64, rec::ERROR_SHOWN, &format!("Send failed: pipe {n} closed"), 1);
        }
        for i in 0..5 {
            r += &row(HOUR + i, rec::ERROR_SHOWN, "You've hit your usage limit", 1);
        }
        assert_eq!(keys(&r), ["health:unread:Claude:system/api_retry"]);
        assert_eq!(findings(&r, NOW)[0].title, "ccx does not read a message Claude sends: system/api_retry");
        r += &row(HOUR, rec::ERROR_SHOWN, "Send failed: pipe 3 closed", 1);
        assert_eq!(keys(&r), ["health:error:Send failed: pipe # closed", "health:unread:Claude:system/api_retry"]);
    }

    #[test]
    fn starts_are_slow_by_their_median() {
        let quick: String = [300, 400, 500, 600, 9_000].iter().map(|v| row(HOUR, rec::STARTUP, "", *v)).collect();
        assert!(keys(&quick).is_empty(), "one slow start after a build");
        let slow: String = [900, 1_200, 1_500, 1_800, 9_000].iter().map(|v| row(HOUR, rec::STARTUP, "", *v)).collect();
        let f = findings(&slow, NOW);
        assert_eq!((f[0].key.as_str(), f[0].times.len(), f[0].min), ("health:startup", 4, 3));
        assert!(f[0].detail.contains("1500 ms"), "{}", f[0].detail);
    }

    #[test]
    fn a_fault_is_last_seen_when_last_recorded() {
        let r = row(20 * 24 * HOUR, rec::STALL, "draw", 300) + &row(2 * HOUR, rec::STALL, "draw", 300) + "not json\n";
        let seen = last_seen(&r, ["health:stall:draw", "health:churn", "log:x:y"], NOW);
        assert_eq!(seen, BTreeMap::from([("health:stall:draw".to_owned(), NOW - 2 * HOUR), ("health:churn".to_owned(), 0)]));
        assert!(last_seen(&row(HOUR, rec::STALL, "draw", 300), ["health:stall:draw"], NOW).is_empty(), "too short to say");
    }
}
