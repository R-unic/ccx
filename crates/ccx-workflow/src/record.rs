//! Run records: one JSON file per run, `%APPDATA%\ccx\runs\<workflow>\<started ms>.json`. They are the evidence the
//! self-improvement loop (W6) reads: turns, cost, how many rounds a goal loop needed, and why a run paused or stopped.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::check::CheckResult;
use crate::runner::{Outcome, PauseReason};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub version: u32,
    pub workflow: String,
    pub env: PathBuf,
    pub started_unix_ms: u64,
    pub finished_unix_ms: Option<u64>,
    /// The job's `claude` session, once known (from `system/init`).
    pub session_id: Option<String>,
    pub turns: u32,
    /// Summed from each turn's `result.total_cost_usd`.
    pub cost_usd: f64,
    pub steps: Vec<StepRecord>,
    pub pauses: Vec<PauseReason>,
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRecord {
    pub index: usize,
    pub turns: u32,
    pub checks: Vec<CheckRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckRecord {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub output_tail: String,
}

impl From<&CheckResult> for CheckRecord {
    fn from(r: &CheckResult) -> Self {
        CheckRecord {
            exit_code: r.exit_code,
            timed_out: r.timed_out,
            duration_ms: r.duration.as_millis() as u64,
            output_tail: r.output_tail.clone(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl RunRecord {
    pub fn new(workflow: &str, env: PathBuf) -> RunRecord {
        RunRecord {
            version: 1,
            workflow: workflow.into(),
            env,
            started_unix_ms: now_ms(),
            finished_unix_ms: None,
            session_id: None,
            turns: 0,
            cost_usd: 0.0,
            steps: Vec::new(),
            pauses: Vec::new(),
            outcome: None,
        }
    }

    pub fn finish(&mut self, o: Outcome) {
        self.outcome = Some(o);
        self.finished_unix_ms = Some(now_ms());
    }

    pub fn add_cost(&mut self, usd: f64) {
        if usd.is_finite() && usd > 0.0 {
            self.cost_usd += usd;
        }
    }

    /// `%APPDATA%\ccx\runs`.
    pub fn default_root() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("runs"))
    }

    /// `<root>\<workflow>\<started ms>.json`.
    pub fn path_in(&self, root: &Path) -> PathBuf {
        root.join(&self.workflow).join(format!("{}.json", self.started_unix_ms))
    }

    /// Atomic write (temp file + rename). Safe to call after every change; the last write wins.
    pub fn save(&self, root: &Path) -> io::Result<PathBuf> {
        let path = self.path_in(root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(io::Error::other)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Runs of one workflow, newest first. Unreadable files are skipped.
    pub fn list(root: &Path, workflow: &str) -> Vec<RunRecord> {
        let Ok(rd) = std::fs::read_dir(root.join(workflow)) else { return Vec::new() };
        let mut v: Vec<RunRecord> = rd
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok())
            .collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.started_unix_ms));
        v
    }
}

/// Totals over a workflow's recent runs (newest first), for the Improve view and for `{{past_runs}}`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunStats {
    pub runs: usize,
    pub completed: usize,
    pub check_failed: usize,
    pub cost_usd: f64,
    /// Mean turns per finished run.
    pub mean_turns: f32,
}

impl RunStats {
    pub fn of(records: &[RunRecord]) -> RunStats {
        let done: Vec<&RunRecord> = records.iter().filter(|r| r.outcome.is_some()).collect();
        RunStats {
            runs: done.len(),
            completed: done.iter().filter(|r| r.outcome == Some(Outcome::Completed)).count(),
            check_failed: done.iter().filter(|r| matches!(r.outcome, Some(Outcome::CheckFailed { .. }))).count(),
            cost_usd: done.iter().map(|r| r.cost_usd).sum(),
            mean_turns: if done.is_empty() { 0.0 } else { done.iter().map(|r| r.turns).sum::<u32>() as f32 / done.len() as f32 },
        }
    }
}

fn outcome_word(o: &Option<Outcome>) -> String {
    match o {
        Some(Outcome::Completed) => "completed".into(),
        Some(Outcome::CheckFailed { step }) => format!("check still failing at step {}", step + 1),
        Some(Outcome::OutOfTurns) => "ran out of turns".into(),
        Some(Outcome::OutOfTime) => "ran out of time".into(),
        Some(Outcome::Stopped) => "stopped by the user".into(),
        None => "did not finish".into(),
    }
}

/// A short plain-text summary of the last few runs (newest first), for a prompt: what happened, how many turns, and
/// the last failing check's output, so a new run does not repeat a dead end. Empty for no runs.
pub fn summarize(records: &[RunRecord]) -> String {
    const SHOWN: usize = 5;
    const TAIL_CHARS: usize = 400;
    let mut out = String::new();
    for r in records.iter().take(SHOWN) {
        out.push_str(&format!("- {} turns, {}", r.turns, outcome_word(&r.outcome)));
        let last_fail = r.steps.iter().rev().flat_map(|s| s.checks.iter().rev()).find(|c| c.exit_code != Some(0));
        if let (Some(c), Some(Outcome::CheckFailed { .. })) = (last_fail, &r.outcome) {
            let t: String = c.output_tail.trim().chars().rev().take(TAIL_CHARS).collect::<Vec<_>>().into_iter().rev().collect();
            out.push_str(&format!("; last failing output:\n```\n{t}\n```"));
        }
        out.push_str("\n");
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_stats_cover_failures() {
        let mut a = RunRecord::new("w", "C:/x".into());
        a.turns = 4;
        a.steps.push(StepRecord { index: 0, turns: 4, checks: vec![CheckRecord { exit_code: Some(1), timed_out: false, duration_ms: 1, output_tail: "error[E0308]".into() }] });
        a.finish(Outcome::CheckFailed { step: 0 });
        let mut b = RunRecord::new("w", "C:/x".into());
        b.turns = 2;
        b.add_cost(0.5);
        b.finish(Outcome::Completed);
        let unfinished = RunRecord::new("w", "C:/x".into());
        let all = [a, b, unfinished];
        let s = summarize(&all);
        assert!(s.contains("4 turns, check still failing at step 1") && s.contains("error[E0308]"), "{s}");
        assert!(s.contains("2 turns, completed") && s.contains("did not finish"));
        assert_eq!(summarize(&[]), "");
        let st = RunStats::of(&all);
        assert_eq!((st.runs, st.completed, st.check_failed), (2, 1, 1));
        assert_eq!(st.mean_turns, 3.0);
        assert_eq!(st.cost_usd, 0.5);
    }

    #[test]
    fn round_trip_and_list_newest_first() {
        let d = tempfile::tempdir().unwrap();
        let mut a = RunRecord::new("w", "C:/x".into());
        a.started_unix_ms = 10;
        a.add_cost(0.25);
        a.add_cost(f64::NAN);
        a.pauses.push(PauseReason::UsageLimit);
        a.finish(Outcome::CheckFailed { step: 1 });
        let p = a.save(d.path()).unwrap();
        assert!(p.ends_with("w/10.json") || p.ends_with(r"w\10.json"));
        let mut b = RunRecord::new("w", "C:/x".into());
        b.started_unix_ms = 20;
        b.save(d.path()).unwrap();
        std::fs::write(d.path().join("w").join("junk.json"), "{").unwrap();
        let l = RunRecord::list(d.path(), "w");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].started_unix_ms, 20);
        assert_eq!(l[1], a);
        assert_eq!(l[1].cost_usd, 0.25);
    }
}
