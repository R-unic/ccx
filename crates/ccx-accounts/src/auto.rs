//! `cswap auto --json`: run it as a child and parse its one-event-per-line stdout. We do not reimplement its logic.
//!
//! Verified event names (fixtures/cswap/auto_once_dry_run.jsonl): `poll`, `no-switch`. The name of a real switch event
//! is not verified (hard rule 4: never run a real switch to find out), so [`AutoKind::Other`] keeps the raw JSON and
//! the app detects a switch by the active account number changing between `poll` events and by re-listing.

use crate::run::Cswap;
use ccx_proc::{spawn_hidden, ChildProcess};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq)]
pub enum AutoKind {
    Poll,
    NoSwitch,
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutoEvent {
    pub kind: AutoKind,
    pub ts: Option<String>,
    pub raw: Value,
}

impl AutoEvent {
    pub fn parse(line: &str) -> Result<AutoEvent, String> {
        let raw: Value = serde_json::from_str(line.trim()).map_err(|e| e.to_string())?;
        let name = raw.get("event").and_then(Value::as_str).ok_or("no `event` field")?;
        let kind = match name {
            "poll" => AutoKind::Poll,
            "no-switch" => AutoKind::NoSwitch,
            other => AutoKind::Other(other.to_string()),
        };
        Ok(AutoEvent { kind, ts: raw.get("ts").and_then(Value::as_str).map(str::to_string), raw })
    }
    pub fn name(&self) -> &str {
        match &self.kind {
            AutoKind::Poll => "poll",
            AutoKind::NoSwitch => "no-switch",
            AutoKind::Other(n) => n,
        }
    }
    /// Active account number carried by `poll` events.
    pub fn active_number(&self) -> Option<u32> {
        self.raw.pointer("/active/number").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
    }
    pub fn reason(&self) -> Option<&str> {
        self.raw.get("reason").and_then(Value::as_str)
    }
    pub fn detail(&self) -> Option<&str> {
        self.raw.get("detail").and_then(Value::as_str)
    }
    /// Events that are not routine polling: worth showing as "last event" and re-listing after.
    pub fn is_noteworthy(&self) -> bool {
        !matches!(self.kind, AutoKind::Poll)
    }
}

/// `cswap auto --strategy` values (verified from `cswap auto --help`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    Best,
    WeeklyFirst,
    ConsumeFirst,
    PriorityConsumeFirst,
}

impl Strategy {
    pub fn parse(s: &str) -> Option<Strategy> {
        Self::ALL.into_iter().find(|v| v.flag() == s)
    }
    pub const ALL: [Strategy; 4] = [Strategy::Best, Strategy::WeeklyFirst, Strategy::ConsumeFirst, Strategy::PriorityConsumeFirst];
    pub fn flag(self) -> &'static str {
        match self {
            Strategy::Best => "best",
            Strategy::WeeklyFirst => "weekly-first",
            Strategy::ConsumeFirst => "consume-first",
            Strategy::PriorityConsumeFirst => "priority-consume-first",
        }
    }
    /// Short name for a menu.
    pub fn label(self) -> &'static str {
        match self {
            Strategy::Best => "Most quota left",
            Strategy::WeeklyFirst => "Soonest weekly reset",
            Strategy::ConsumeFirst => "Use up expiring quota first",
            Strategy::PriorityConsumeFirst => "Priority, then soonest reset",
        }
    }
    /// What the strategy does, in plain words (from `cswap auto --help`).
    pub fn describe(self) -> &'static str {
        match self {
            Strategy::Best => "Switch at the threshold, onto the account with the most quota left. The default.",
            Strategy::WeeklyFirst => "Switch at the threshold too, but onto the account whose weekly window resets soonest.",
            Strategy::ConsumeFirst => "Don't wait for the threshold: keep moving onto the account whose weekly window resets soonest, so quota that is about to renew gets used.",
            Strategy::PriorityConsumeFirst => "Like use-up-first, but the account with the highest priority wins, then the soonest weekly reset. Only picks accounts below every switch line.",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoOptions {
    /// Seconds between polls (cswap minimum 15). `None` = cswap's own setting.
    pub interval: Option<u32>,
    /// 5h usage percent that triggers a switch. `None` = cswap's own setting.
    pub threshold: Option<f64>,
    /// 7d usage percent that triggers a switch.
    pub weekly_threshold: Option<f64>,
    /// Minimum seconds between proactive switches. `None` = cswap's default (300).
    pub cooldown: Option<u32>,
    pub strategy: Option<Strategy>,
    /// Evaluate and report, never switch.
    pub dry_run: bool,
}

impl AutoOptions {
    pub fn args(&self) -> Vec<String> {
        let mut a = vec!["auto".to_string(), "--json".into()];
        if let Some(i) = self.interval {
            a.extend(["--interval".into(), i.to_string()]);
        }
        if let Some(t) = self.threshold {
            a.extend(["--threshold".into(), t.to_string()]);
        }
        if let Some(t) = self.weekly_threshold {
            a.extend(["--weekly-threshold".into(), t.to_string()]);
        }
        if let Some(c) = self.cooldown {
            a.extend(["--cooldown".into(), c.to_string()]);
        }
        if let Some(st) = self.strategy {
            a.extend(["--strategy".into(), st.flag().into()]);
        }
        if self.dry_run {
            a.push("--dry-run".into());
        }
        a
    }
}

#[derive(Debug)]
pub enum AutoMsg {
    Event(AutoEvent),
    /// A stdout line that was not an event (first 200 chars).
    BadLine(String),
    Exited(Option<i32>),
}

/// A running `cswap auto --json`. Dropping it (or [`AutoRun::stop`]) kills the child.
pub struct AutoRun {
    child: Arc<Mutex<ChildProcess>>,
    rx: Receiver<AutoMsg>,
}

impl AutoRun {
    /// `wake` is called from the reader thread whenever something was queued (the UI then calls [`AutoRun::drain`]).
    pub fn start(cswap: &Cswap, opts: &AutoOptions, wake: impl Fn() + Send + 'static) -> std::io::Result<AutoRun> {
        let args = opts.args();
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut child = spawn_hidden(&cswap.spec(&refs))?;
        ccx_log::info!("cswap auto started pid={} args={}", child.id(), args.join(" "));
        drop(child.stdin.take());
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let child = Arc::new(Mutex::new(child));
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("ccx-cswap-err".into()).spawn(move || {
            for l in BufReader::new(stderr).lines().map_while(Result::ok) {
                ccx_log::debug!("cswap auto stderr: {}", ccx_log::clip(&l, 300));
            }
        })?;
        let c = child.clone();
        std::thread::Builder::new().name("ccx-cswap-auto".into()).spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                let msg = match AutoEvent::parse(&line) {
                    Ok(ev) => {
                        ccx_log::debug!("cswap auto event: {}", ccx_log::clip(&line, 400));
                        AutoMsg::Event(ev)
                    }
                    Err(e) => {
                        ccx_log::warn!("cswap auto bad line ({e}): {}", ccx_log::clip(&line, 200));
                        AutoMsg::BadLine(line.chars().take(200).collect())
                    }
                };
                if tx.send(msg).is_err() {
                    return;
                }
                wake();
            }
            let mut code = None;
            for _ in 0..100 {
                if let Some(st) = c.lock().unwrap().try_wait().ok().flatten() {
                    code = st.code();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            ccx_log::info!("cswap auto exited code={code:?}");
            let _ = tx.send(AutoMsg::Exited(code));
            wake();
        })?;
        Ok(AutoRun { child, rx })
    }

    pub fn drain(&self) -> Vec<AutoMsg> {
        self.rx.try_iter().collect()
    }

    pub fn stop(&self) {
        ccx_log::info!("cswap auto stop requested");
        self.child.lock().unwrap().kill_tree();
    }
}

impl Drop for AutoRun {
    fn drop(&mut self) {
        self.child.lock().unwrap().kill_tree();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_recorded_events() {
        let lines = include_str!("../../../fixtures/cswap/auto_once_dry_run.jsonl");
        let evs: Vec<_> = lines.lines().filter(|l| !l.trim().is_empty()).map(|l| AutoEvent::parse(l).unwrap()).collect();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].kind, AutoKind::Poll);
        assert_eq!(evs[0].active_number(), Some(1));
        assert!(!evs[0].is_noteworthy());
        assert_eq!(evs[1].kind, AutoKind::NoSwitch);
        assert_eq!(evs[1].reason(), Some("active-usage-stale"));
        assert!(evs[1].detail().unwrap().contains("rate-limited"));
    }

    #[test]
    fn unknown_events_are_kept_not_dropped() {
        let e = AutoEvent::parse(r#"{"schemaVersion":1,"event":"switched","ts":"t","to":2}"#).unwrap();
        assert_eq!(e.kind, AutoKind::Other("switched".into()));
        assert!(e.is_noteworthy());
        assert_eq!(e.raw["to"], 2);
        assert!(AutoEvent::parse("hello").is_err());
        assert!(AutoEvent::parse(r#"{"x":1}"#).is_err());
    }

    #[test]
    fn option_args() {
        assert_eq!(AutoOptions::default().args(), ["auto", "--json"]);
        let o = AutoOptions { interval: Some(120), threshold: Some(95.0), dry_run: true, ..Default::default() };
        assert_eq!(o.args(), ["auto", "--json", "--interval", "120", "--threshold", "95", "--dry-run"]);
        let o = AutoOptions { weekly_threshold: Some(90.0), strategy: Some(Strategy::WeeklyFirst), cooldown: Some(600), ..Default::default() };
        assert_eq!(o.args(), ["auto", "--json", "--weekly-threshold", "90", "--cooldown", "600", "--strategy", "weekly-first"]);
        assert!(Strategy::ALL.iter().all(|s| !s.label().is_empty() && !s.describe().is_empty()));
    }
}
