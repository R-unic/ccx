//! What retros, skill evals and commit checks have cost: a small ledger (`%APPDATA%\ccx\retro_spend.json`) so a weekly cap can stop
//! the self-improvement loop from running up a bill. Costs are the `total_cost_usd` the CLI reports for each run;
//! before a run, the most it may cost (its `--max-budget-usd`) is counted as if spent.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// The window the cap applies to.
pub const WEEK_MS: u64 = 7 * 24 * 3600 * 1000;
/// Entries older than this are dropped when one is added.
const KEEP_MS: u64 = 5 * WEEK_MS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub at_unix_ms: u64,
    pub usd: f64,
    /// "retro" or "skill_eval".
    pub what: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpendLog {
    #[serde(default)]
    pub entries: Vec<Entry>,
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl SpendLog {
    /// `%APPDATA%\ccx\retro_spend.json`.
    pub fn default_path() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("retro_spend.json"))
    }

    /// Missing or unreadable = empty (a lost ledger only makes the cap more lenient, never blocks work).
    pub fn load(path: &Path) -> SpendLog {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        ccx_config::writer::atomic_write(path, &serde_json::to_vec_pretty(self).map_err(io::Error::other)?)
    }

    /// Add what a run cost (nothing for a free one).
    pub fn record(&mut self, at_unix_ms: u64, usd: f64, what: &str) {
        if usd > 0.0 && usd.is_finite() {
            self.entries.push(Entry { at_unix_ms, usd, what: what.to_owned() });
        }
        self.entries.retain(|e| at_unix_ms.saturating_sub(e.at_unix_ms) <= KEEP_MS);
    }

    /// Dollars spent in the week up to `now_ms`.
    pub fn week_spent(&self, now_ms: u64) -> f64 {
        // From 0.0: an empty `sum` of floats is -0.0, which shows as "$-0.00".
        self.entries.iter().filter(|e| now_ms.saturating_sub(e.at_unix_ms) < WEEK_MS).fold(0.0, |total, e| total + e.usd)
    }

    /// May a run that could cost up to `next` dollars start? A `cap` of 0 (or less) means no cap.
    pub fn allows(&self, now_ms: u64, cap: f64, next: f64) -> Result<(), String> {
        if cap <= 0.0 {
            return Ok(());
        }
        let spent = self.week_spent(now_ms);
        if spent + next > cap + 1e-9 {
            return Err(format!(
                "weekly spend cap reached: ${spent:.2} of ${cap:.2} used on retros, skill evals and commit checks in the last 7 days, and this run could cost up to ${next:.2}. Change the cap in the Self-improvement view (or `retro_weekly_cap_usd` in settings.json while ccx is closed; 0 = no cap), or wait."
            ));
        }
        Ok(())
    }
}

/// Add a cost to the ledger on disk (load, add, save). One at a time: a skill evaluation has two runs going at once.
pub fn record_to(path: &Path, usd: f64, what: &str) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut log = SpendLog::load(path);
    log.record(now_ms(), usd, what);
    let _ = log.save(path);
}

/// Check the on-disk ledger against `cap` for a run that may cost up to `next`.
pub fn check_path(path: Option<&Path>, cap: f64, next: f64) -> Result<(), String> {
    match path {
        Some(p) => SpendLog::load(p).allows(now_ms(), cap, next),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600 * 1000;

    #[test]
    fn costs_recorded_at_the_same_time_are_all_kept() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("retro_spend.json");
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| record_to(&p, 0.25, "skill_eval"));
            }
        });
        assert_eq!(SpendLog::load(&p).entries.len(), 8);
    }

    #[test]
    fn only_the_last_week_counts() {
        let mut l = SpendLog::default();
        let now = 100 * DAY;
        l.record(now - 8 * DAY, 5.0, "retro");
        l.record(now - 2 * DAY, 0.25, "retro");
        l.record(now - DAY, 0.50, "skill_eval");
        assert!((l.week_spent(now) - 0.75).abs() < 1e-9);
        assert_eq!(format!("${:.2}", SpendLog::default().week_spent(now)), "$0.00");
    }

    #[test]
    fn the_cap_counts_the_next_runs_worst_case_and_zero_means_none() {
        let mut l = SpendLog::default();
        let now = 100 * DAY;
        l.record(now - DAY, 1.80, "retro");
        assert!(l.allows(now, 2.0, 0.20).is_ok(), "exactly at the cap is fine");
        let e = l.allows(now, 2.0, 0.25).unwrap_err();
        assert!(e.contains("$1.80 of $2.00") && e.contains("$0.25"), "{e}");
        assert!(l.allows(now, 0.0, 99.0).is_ok());
        assert!(l.allows(now + 7 * DAY, 2.0, 0.25).is_ok(), "the week rolls over");
    }

    #[test]
    fn free_runs_are_not_recorded_and_old_entries_are_pruned() {
        let mut l = SpendLog::default();
        l.record(10 * DAY, 0.0, "retro");
        l.record(10 * DAY, f64::NAN, "retro");
        assert!(l.entries.is_empty());
        l.record(10 * DAY, 1.0, "retro");
        l.record(100 * DAY, 1.0, "retro");
        assert_eq!(l.entries.len(), 1, "the 90-day-old entry is gone");
    }

    #[test]
    fn round_trips_through_a_file_and_a_missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        assert_eq!(SpendLog::load(&p), SpendLog::default());
        record_to(&p, 0.40, "retro");
        record_to(&p, 0.10, "skill_eval");
        assert!((SpendLog::load(&p).week_spent(now_ms()) - 0.5).abs() < 1e-9);
        assert!(check_path(Some(&p), 0.5, 0.1).is_err());
        assert!(check_path(None, 0.5, 0.1).is_ok());
    }
}
