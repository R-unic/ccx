//! Keeps the `claude` CLI, `cswap`, `rtk` and (when installed) ccx itself up to date in the background.
//!
//! The first two update themselves: `claude update` (the native installer; package-manager installs go through the package
//! manager) and `cswap upgrade` (a uv / pipx tool; it upgrades through whichever installed it, except on Windows, where
//! it prints that command and ccx runs it). ccx runs them on a schedule, hidden, and compares `--version` before and
//! after to say what changed. A running `claude` process keeps
//! the version it started with; sessions started after an update use the new one. ccx updates itself from its GitHub
//! releases through [`crate::selfupdate`] on the same schedule; the new version runs after a restart. rtk comes from its
//! own releases ([`crate::rtk_update`]).
//!
//! One updater per ccx process ([`start`] from `main`, never with `--mock` and never in tests), at most one check
//! every [`INTERVAL`] across restarts (the last check is kept in `%APPDATA%\ccx\updates.json`). Settings > About turns
//! it off (`auto_update`) or asks for a check now ([`check_now`]).

use ccx_proc::{spawn_hidden, SpawnSpec};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Time between checks.
pub const INTERVAL: Duration = Duration::from_secs(12 * 3600);
/// Wait after start before the first check, so it never competes with startup.
const FIRST_DELAY: Duration = Duration::from_secs(60);
/// How often the thread wakes to see whether a check is due (also picks up the setting being turned back on).
const POLL: Duration = Duration::from_secs(30 * 60);
/// An update that takes longer is killed (and reported as failed).
const TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Cswap,
    /// From its GitHub releases (`rtk_update.rs`).
    Rtk,
    /// ccx itself, from its GitHub releases (`selfupdate.rs`).
    Ccx,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Cswap => "cswap",
            Tool::Rtk => "rtk",
            Tool::Ccx => "ccx",
        }
    }
    fn update_args(self) -> &'static [&'static str] {
        match self {
            Tool::Claude => &["update"],
            Tool::Cswap => &["upgrade"],
            Tool::Rtk | Tool::Ccx => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    UpToDate(String),
    Updated { from: String, to: String },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub tool: Tool,
    pub outcome: Outcome,
}

impl Report {
    /// One line for the settings page and notifications.
    pub fn line(&self) -> String {
        let n = self.tool.name();
        match &self.outcome {
            Outcome::UpToDate(v) => format!("{n} {v} is up to date"),
            Outcome::Updated { from, to } if self.tool == Tool::Ccx => format!("{n} updated {from} → {to}, restart to use it"),
            Outcome::Updated { from, to } => format!("{n} updated {from} → {to}"),
            Outcome::Failed(e) => format!("{n}: update failed ({e})"),
        }
    }
}

/// What the settings page shows.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub running: bool,
    pub last_check: Option<SystemTime>,
    pub reports: Vec<Report>,
}

struct Updater {
    status: Mutex<Status>,
    /// Updates the UI has not announced yet (taken by [`take_updated`]).
    fresh: Mutex<Vec<Report>>,
    now: Sender<()>,
    /// Redraws the window (set by the window once it exists, [`set_waker`]).
    wake: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Updater {
    fn wake(&self) {
        if let Some(w) = self.wake.lock().unwrap().as_ref() {
            w();
        }
    }
}

static UPDATER: OnceLock<Arc<Updater>> = OnceLock::new();

/// Start the background updater for the real tools (`claude`, and `cswap` and `rtk` when installed). Only the first call
/// does anything. `enabled` is read before each check, so the setting applies without a restart.
pub fn start(claude: PathBuf, cswap: Option<PathBuf>, rtk: Option<PathBuf>, enabled: impl Fn() -> bool + Send + 'static) {
    if UPDATER.get().is_some() {
        return;
    }
    // ccx updates itself only when installed (an exe with its source beside it), never a checkout or dev build.
    let self_update = crate::selfupdate::install_dir().is_some();
    let tools: Vec<(Tool, PathBuf)> = [(Tool::Claude, Some(claude)), (Tool::Cswap, cswap), (Tool::Rtk, rtk)]
        .into_iter()
        .filter_map(|(t, p)| p.filter(|p| is_real(p, t)).map(|p| (t, p)))
        .collect();
    let (tx, rx) = mpsc::channel::<()>();
    let (last_check, reports) = load_state();
    let u = Arc::new(Updater { status: Mutex::new(Status { last_check, reports, running: false }), fresh: Mutex::new(Vec::new()), now: tx, wake: Mutex::new(None) });
    if UPDATER.set(u.clone()).is_err() {
        return;
    }
    if tools.is_empty() && !self_update {
        ccx_log::info!("updates: nothing to keep updated (no claude / cswap / rtk, not an installed ccx)");
        return;
    }
    let spawned = std::thread::Builder::new().name("ccx-updates".into()).spawn(move || {
        let mut wait = FIRST_DELAY;
        loop {
            let forced = match rx.recv_timeout(wait) {
                Ok(()) => true,
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            wait = POLL;
            let last = u.status.lock().unwrap().last_check;
            if !forced && !(enabled() && due(last, SystemTime::now())) {
                continue;
            }
            u.status.lock().unwrap().running = true;
            u.wake();
            let mut reports: Vec<Report> = tools.iter().map(|(t, p)| update_one(*t, p)).collect();
            if self_update {
                let outcome = crate::selfupdate::check();
                ccx_log::info!("updates: {}", Report { tool: Tool::Ccx, outcome: outcome.clone() }.line());
                reports.push(Report { tool: Tool::Ccx, outcome });
            }
            let now = SystemTime::now();
            save_state(now, &reports);
            u.fresh.lock().unwrap().extend(reports.iter().filter(|r| matches!(r.outcome, Outcome::Updated { .. })).cloned());
            *u.status.lock().unwrap() = Status { running: false, last_check: Some(now), reports };
            u.wake();
        }
    });
    if let Err(e) = spawned {
        ccx_log::warn!("updates: could not start the updater thread: {e}");
    }
}

/// How the updater redraws the window when a check starts or ends.
pub fn set_waker(w: impl Fn() + Send + 'static) {
    if let Some(u) = UPDATER.get() {
        *u.wake.lock().unwrap() = Some(Box::new(w));
    }
}

/// Run a check now (Settings > About). No-op when the updater is not running (`--mock`, tests).
pub fn check_now() {
    if let Some(u) = UPDATER.get() {
        let _ = u.now.send(());
    }
}

pub fn status() -> Option<Status> {
    UPDATER.get().map(|u| u.status.lock().unwrap().clone())
}

/// Updates installed since the last call (for a notification).
pub fn take_updated() -> Vec<Report> {
    UPDATER.get().map(|u| std::mem::take(&mut *u.fresh.lock().unwrap())).unwrap_or_default()
}

/// Only the real tools, never a mock or some other program passed with `--claude`.
fn is_real(p: &Path, t: Tool) -> bool {
    p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(t.name()))
}

fn due(last: Option<SystemTime>, now: SystemTime) -> bool {
    last.is_none_or(|l| now.duration_since(l).map_or(true, |d| d >= INTERVAL))
}

fn update_one(t: Tool, program: &Path) -> Report {
    let started = Instant::now();
    let outcome = if t == Tool::Rtk { crate::rtk_update::check(program) } else { update_itself(t, program) };
    let r = Report { tool: t, outcome };
    ccx_log::info!("updates: {} in {:?}", r.line(), started.elapsed());
    r
}

/// Runs the tool's own update command.
fn update_itself(t: Tool, program: &Path) -> Outcome {
    let before = version(program);
    ccx_log::info!("updates: {} {} (now {})", t.name(), t.update_args().join(" "), before.as_deref().unwrap_or("unknown"));
    let result = run(program, t.update_args(), TIMEOUT).and_then(|(code, out)| match handed_back(t, &out) {
        Some((manager, args)) => {
            let path = ccx_proc::resolve_program(manager).ok_or_else(|| format!("{manager} not found on PATH"))?;
            ccx_log::info!("updates: {manager} {}", args.join(" "));
            run(&path, args, TIMEOUT)
        }
        None => Ok((code, out)),
    });
    match result {
        Err(e) => Outcome::Failed(e),
        Ok((code, out)) => {
            let after = version(program);
            outcome_of(code, &out, before, after)
        }
    }
}

/// On Windows `cswap upgrade` cannot replace its own running `.exe`, so it only prints the package manager command and
/// exits. That command, for ccx to run now that cswap has exited. Only these two known commands are ever run.
fn handed_back(t: Tool, out: &str) -> Option<(&'static str, &'static [&'static str])> {
    if t != Tool::Cswap || !out.contains("To upgrade claude-swap on Windows") {
        return None;
    }
    out.lines().find_map(|l| match l.trim() {
        "uv tool upgrade claude-swap" => Some(("uv", &["tool", "upgrade", "claude-swap"][..])),
        "pipx upgrade claude-swap" => Some(("pipx", &["upgrade", "claude-swap"][..])),
        _ => None,
    })
}

/// The result of one update run from its exit code, output and the versions before and after.
fn outcome_of(code: Option<i32>, out: &str, before: Option<String>, after: Option<String>) -> Outcome {
    match (before, after) {
        (Some(b), Some(a)) if a != b => Outcome::Updated { from: b, to: a },
        (_, Some(a)) if code == Some(0) => Outcome::UpToDate(a),
        _ => {
            let last = out.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("");
            let why = if last.is_empty() { format!("exit code {}", code.map_or("none".into(), |c| c.to_string())) } else { last.chars().take(160).collect() };
            Outcome::Failed(why)
        }
    }
}

/// `<program> --version` -> the first dotted version number in it (`2.1.336 (Claude Code)`, `cswap 1.4.0`).
pub(crate) fn version(program: &Path) -> Option<String> {
    run(program, &["--version"], Duration::from_secs(30)).ok().and_then(|(_, out)| parse_version(&out))
}

fn parse_version(s: &str) -> Option<String> {
    s.split(|c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',')
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.contains('.') && w.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '+')) && w.starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_owned)
}

/// Run hidden with stdin closed; stdout and stderr together. Killed with its tree after `timeout`.
pub(crate) fn run(program: &Path, args: &[&str], timeout: Duration) -> Result<(Option<i32>, String), String> {
    let mut child = spawn_hidden(&SpawnSpec::new(program).args(args.iter().copied())).map_err(|e| e.to_string())?;
    drop(child.stdin.take());
    let readers: Vec<_> = [child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>), child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
        .map(|mut r| {
            std::thread::spawn(move || {
                let mut b = Vec::new();
                let _ = r.read_to_end(&mut b);
                b
            })
        })
        .collect();
    let started = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) if started.elapsed() > timeout => {
                child.kill_tree();
                return Err(format!("timed out after {} min", timeout.as_secs() / 60));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let out = readers.into_iter().map(|t| String::from_utf8_lossy(&t.join().unwrap_or_default()).into_owned()).collect::<Vec<_>>().join("\n");
    Ok((code, out))
}

// ---- state file -------------------------------------------------------------------------------------------------

fn state_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("updates.json"))
}

fn load_state() -> (Option<SystemTime>, Vec<Report>) {
    let Some(v) = state_path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return (None, vec![]) };
    let last = v["last_check"].as_u64().map(|s| UNIX_EPOCH + Duration::from_secs(s));
    let reports = v["results"].as_array().map(|a| a.iter().filter_map(report_from_json).collect()).unwrap_or_default();
    (last, reports)
}

fn save_state(at: SystemTime, reports: &[Report]) {
    let Some(p) = state_path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let secs = at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let v = json!({ "version": 1, "last_check": secs, "results": reports.iter().map(report_json).collect::<Vec<_>>() });
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}

fn report_json(r: &Report) -> Value {
    match &r.outcome {
        Outcome::UpToDate(v) => json!({ "tool": r.tool.name(), "result": "up_to_date", "version": v }),
        Outcome::Updated { from, to } => json!({ "tool": r.tool.name(), "result": "updated", "from": from, "version": to }),
        Outcome::Failed(e) => json!({ "tool": r.tool.name(), "result": "failed", "error": e }),
    }
}

fn report_from_json(v: &Value) -> Option<Report> {
    let tool = match v["tool"].as_str()? {
        "claude" => Tool::Claude,
        "cswap" => Tool::Cswap,
        "rtk" => Tool::Rtk,
        "ccx" => Tool::Ccx,
        _ => return None,
    };
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let outcome = match v["result"].as_str()? {
        "up_to_date" => Outcome::UpToDate(s("version")),
        "updated" => Outcome::Updated { from: s("from"), to: s("version") },
        "failed" => Outcome::Failed(s("error")),
        _ => return None,
    };
    Some(Report { tool, outcome })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_from_real_output() {
        assert_eq!(parse_version("2.1.336 (Claude Code)\n").as_deref(), Some("2.1.336"));
        assert_eq!(parse_version("cswap 1.4.0\n").as_deref(), Some("1.4.0"));
        assert_eq!(parse_version("claude-swap v1.5.0rc1").as_deref(), Some("1.5.0rc1"));
        assert!(parse_version("no version here.").is_none());
    }

    #[test]
    fn outcomes() {
        let v = |s: &str| Some(s.to_owned());
        assert_eq!(outcome_of(Some(0), "", v("2.1.336"), v("2.1.340")), Outcome::Updated { from: "2.1.336".into(), to: "2.1.340".into() });
        assert_eq!(outcome_of(Some(0), "Claude Code is up to date", v("2.1.336"), v("2.1.336")), Outcome::UpToDate("2.1.336".into()));
        assert_eq!(outcome_of(Some(1), "Checking...\nError: access denied\n\n", v("1.4.0"), v("1.4.0")), Outcome::Failed("Error: access denied".into()));
        assert_eq!(outcome_of(None, "", None, None), Outcome::Failed("exit code none".into()));
    }

    #[test]
    fn cswap_on_windows_hands_the_upgrade_back() {
        let out = "To upgrade claude-swap on Windows, run:\r\n  uv tool upgrade claude-swap\r\n";
        assert_eq!(handed_back(Tool::Cswap, out), Some(("uv", &["tool", "upgrade", "claude-swap"][..])));
        let out = "To upgrade claude-swap on Windows, run:\n  pipx upgrade claude-swap\n";
        assert_eq!(handed_back(Tool::Cswap, out), Some(("pipx", &["upgrade", "claude-swap"][..])));
        assert_eq!(handed_back(Tool::Claude, out), None);
        // The "could not detect install method" error lists both commands but is a real failure.
        assert_eq!(handed_back(Tool::Cswap, "To upgrade manually, run one of:\n  uv tool upgrade claude-swap\n"), None);
    }

    #[test]
    fn only_real_tools_and_only_when_due() {
        assert!(is_real(Path::new(r"C:\u\.local\bin\claude.exe"), Tool::Claude));
        assert!(is_real(Path::new(r"C:\u\.local\bin\CSWAP.EXE"), Tool::Cswap));
        assert!(!is_real(Path::new(r"D:\t\mock-claude.exe"), Tool::Claude));
        assert!(!is_real(Path::new(r"D:\t\mock-cswap.exe"), Tool::Cswap));
        let now = SystemTime::now();
        assert!(due(None, now));
        assert!(!due(Some(now - Duration::from_secs(3600)), now));
        assert!(due(Some(now - INTERVAL), now));
    }

    /// The installed tools, read-only (`--version`); skipped where they are not installed.
    #[test]
    fn installed_versions_read_hidden() {
        for t in [Tool::Claude, Tool::Cswap, Tool::Rtk] {
            if let Some(p) = ccx_proc::resolve_program(t.name()) {
                let v = version(&p);
                assert!(v.is_some(), "{} --version gave no version", t.name());
            }
        }
    }

    #[test]
    fn reports_round_trip() {
        let rs = [
            Report { tool: Tool::Claude, outcome: Outcome::Updated { from: "1".into(), to: "2".into() } },
            Report { tool: Tool::Cswap, outcome: Outcome::UpToDate("1.4.0".into()) },
            Report { tool: Tool::Cswap, outcome: Outcome::Failed("x".into()) },
            Report { tool: Tool::Rtk, outcome: Outcome::Updated { from: "1.4.0".into(), to: "1.5.0".into() } },
            Report { tool: Tool::Ccx, outcome: Outcome::Updated { from: "0.2.0".into(), to: "0.3.0".into() } },
        ];
        for r in &rs {
            assert_eq!(report_from_json(&report_json(r)).as_ref(), Some(r));
        }
    }
}
