//! Conflict guard ledger for edits made through Bash and PowerShell (sed, redirections, scripts, formatters): a file
//! a command changed goes into the guard's ledger like an `Edit` does (docs/design/sessions.md#conflict-guard).
//! `ccx hook guard-bash` runs as two **async** hooks, so the call never waits for it and it adds no tokens:
//!
//! * **PreToolUse** writes the call's window (session, start time, latest end) to `guard\bash\<call>.json`. No git.
//! * **PostToolUse / PostToolUseFailure** closes the window and asks git which files are changed or untracked in the
//!   checkouts the command touches (its folder, `cd` targets and absolute paths). A file whose modification time
//!   falls inside the window is recorded for the session.
//!
//! Nothing orders two async hooks: on a busy machine the Post hook of a short command can run before the Pre hook has
//! written the window, so it waits for it.
//!
//! It never guesses between sessions: a file changed while another session's command window was also open, or that
//! another session's `Edit` recorded in the window, is left out. Build and test commands (the build lock's tools) are
//! not tracked: they run long, rarely write tracked files, and their windows would hide other sessions' edits.
//! Deletions and background commands (`run_in_background`, whose Post comes at once) are not seen.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::guard::{self, Kind, Rec, Store};

/// The hook's matcher: the shell tools whose writes the ledger otherwise misses.
pub const TOOLS: &str = "Bash|PowerShell";
/// The async PreToolUse hook may start a little after the command does.
const BEFORE_MS: u64 = 2000;
/// Modification times can land a moment after the Post hook reads the clock.
const AFTER_MS: u64 = 1000;
/// Closed windows are kept this long so a later Post of another session sees them.
const KEEP_MS: u64 = 10 * 60 * 1000;
/// A window whose Post never came (crash) is dropped after the call's own timeout plus this.
const EXPIRY_MS: u64 = 60 * 1000;
const BASH_DEFAULT_MS: u64 = 120_000;
const BASH_MAX_MS: u64 = 600_000;
/// More changed files than this in one window (a generator, a checkout) and nothing is recorded.
const MAX_FILES: usize = 200;
/// Checkouts looked at per command.
const MAX_ROOTS: usize = 4;
/// How long a Post hook that overtook its Pre hook waits for the window.
const LATE_PRE: Duration = Duration::from_secs(5);
const LATE_PRE_POLL: Duration = Duration::from_millis(20);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn windows_dir(store_dir: &Path) -> PathBuf {
    store_dir.join("bash")
}

/// One Bash call's time span and the checkouts (keys) it can write to. `end` is `None` while it runs.
#[derive(Debug, Clone, PartialEq)]
struct Window {
    sid: String,
    start: u64,
    end: Option<u64>,
    until: u64,
    roots: Vec<String>,
}

impl Window {
    fn to_json(&self) -> String {
        json!({ "s": self.sid, "a": self.start, "b": self.end, "u": self.until, "r": self.roots }).to_string()
    }
    fn parse(t: &str) -> Option<Window> {
        let v: Value = serde_json::from_str(t).ok()?;
        let roots = v["r"].as_array().map(|a| a.iter().filter_map(|r| r.as_str().map(str::to_owned)).collect()).unwrap_or_default();
        Some(Window { sid: v["s"].as_str()?.to_owned(), start: v["a"].as_u64()?, end: v["b"].as_u64(), until: v["u"].as_u64()?, roots })
    }
    /// Could a change at `t` in checkout `root` have come from this call?
    fn covers(&self, root: &str, t: u64, now: u64) -> bool {
        let end = self.end.unwrap_or(now.max(self.until));
        self.roots.iter().any(|r| r == root) && t + BEFORE_MS >= self.start && t <= end + AFTER_MS
    }
    fn gone(&self, now: u64) -> bool {
        match self.end {
            Some(e) => e + KEEP_MS < now,
            None => self.until < now,
        }
    }
}

fn window_file(store_dir: &Path, payload: &Value) -> Option<PathBuf> {
    let id = payload["tool_use_id"].as_str().filter(|s| !s.is_empty())?;
    Some(windows_dir(store_dir).join(format!("{}.json", guard::fingerprint(id))))
}

/// The shell tool, the command and its folder, or `None` when it is not tracked (no command, a build or test, or run
/// in the background).
fn tracked_command(payload: &Value) -> Option<(&str, &str, PathBuf)> {
    let i = &payload["tool_input"];
    let tool = payload["tool_name"].as_str().unwrap_or("Bash");
    let cmd = i["command"].as_str()?;
    let cwd = PathBuf::from(payload["cwd"].as_str()?);
    if i["run_in_background"].as_bool() == Some(true) || crate::build_lock::build_dir(tool, cmd, &cwd).is_some() {
        return None;
    }
    Some((tool, cmd, cwd))
}

/// PreToolUse: open the window.
pub fn start(store_dir: &Path, payload: &Value, now: u64) -> &'static str {
    let Some(sid) = payload["session_id"].as_str().filter(|s| !s.is_empty()) else { return "pass" };
    let (Some(file), Some((tool, cmd, cwd))) = (window_file(store_dir, payload), tracked_command(payload)) else { return "pass" };
    let roots: Vec<String> = roots(tool, cmd, &cwd).iter().map(|r| guard::key(&r.to_string_lossy())).collect();
    if roots.is_empty() {
        return "pass";
    }
    let timeout = payload["tool_input"]["timeout"].as_u64().unwrap_or(BASH_DEFAULT_MS).min(BASH_MAX_MS);
    let w = Window { sid: sid.to_owned(), start: now, end: None, until: now + timeout + EXPIRY_MS, roots };
    let _ = std::fs::create_dir_all(windows_dir(store_dir));
    match std::fs::write(file, w.to_json()) {
        Ok(()) => "opened",
        Err(_) => "pass",
    }
}

/// The checkouts a command can have written to: its folder, `cd`/`pushd`/`Set-Location` targets and absolute paths
/// that exist. `tool` is the shell tool that runs it.
fn roots(tool: &str, cmd: &str, cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![cwd.to_path_buf()];
    let mut dir = cwd.to_path_buf();
    for w in crate::shell::simple_commands(tool, cmd) {
        if let (Some(c), Some(d)) = (w.first(), w.get(1)) {
            if matches!(c.to_ascii_lowercase().as_str(), "cd" | "pushd" | "set-location" | "sl") {
                dir = guard::absolute(&dir, d);
                dirs.push(dir.clone());
                continue;
            }
        }
        for a in &w {
            let a = a.trim_matches(['\'', '"']);
            let b = a.as_bytes();
            let abs = (b.len() > 2 && b[1] == b':') || (b.len() > 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/');
            if abs {
                dirs.push(guard::absolute(&dir, a));
            }
        }
    }
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen = BTreeSet::new();
    for d in dirs {
        // A file path's own folder may not exist as a directory; its ancestors are searched.
        let Some(r) = guard::repo_root(&d) else { continue };
        if seen.insert(guard::key(&r.to_string_lossy())) {
            out.push(r);
        }
        if out.len() == MAX_ROOTS {
            break;
        }
    }
    out
}

/// Changed and untracked files under `root` (relative, forward slashes). A git failure gives none.
fn changed(root: &Path) -> Vec<String> {
    let Ok(o) = ccx_git::run(root, &["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"]) else { return Vec::new() };
    if !o.ok {
        return Vec::new();
    }
    o.stdout.split('\0').filter(|e| e.len() > 3).map(|e| e[3..].to_owned()).collect()
}

fn mtime_ms(p: &Path) -> Option<u64> {
    let m = std::fs::metadata(p).ok()?;
    if !m.is_file() {
        return None;
    }
    m.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64)
}

/// All windows on disk; ones long finished, or abandoned, are deleted.
fn windows(store_dir: &Path, now: u64) -> Vec<Window> {
    let Ok(rd) = std::fs::read_dir(windows_dir(store_dir)) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        match std::fs::read_to_string(&p).ok().and_then(|t| Window::parse(&t)) {
            Some(w) if !w.gone(now) => out.push(w),
            Some(_) => {
                let _ = std::fs::remove_file(&p);
            }
            None => {}
        }
    }
    out
}

/// PostToolUse or PostToolUseFailure: close the window and record what changed inside it. Returns the outcome and
/// the number of files recorded.
pub fn finish(store: &Store, store_dir: &Path, payload: &Value, now: u64) -> (&'static str, usize) {
    let Some(sid) = payload["session_id"].as_str().filter(|s| !s.is_empty()) else { return ("pass", 0) };
    let Some(file) = window_file(store_dir, payload) else { return ("pass", 0) };
    let Some(mut mine) = std::fs::read_to_string(&file).ok().and_then(|t| Window::parse(&t)) else { return ("pass", 0) };
    mine.end = Some(now);
    let _ = std::fs::write(&file, mine.to_json());
    let Some((tool, cmd, cwd)) = tracked_command(payload) else { return ("pass", 0) };
    let others: Vec<Window> = windows(store_dir, now).into_iter().filter(|w| w.sid != sid).collect();
    let Some(found) = claims(store, &mine, &others, &roots(tool, cmd, &cwd), now) else { return ("too_many", 0) };
    record(store, sid, &found, now)
}

/// The changed files in `roots` that `mine` wrote, as ledger keys: modified inside its window, in no other session's
/// window, and named by no `Edit` record in it. `None` past [`MAX_FILES`].
fn claims(store: &Store, mine: &Window, others: &[Window], roots: &[PathBuf], now: u64) -> Option<Vec<String>> {
    let recs = store.records();
    let (lo, hi) = ((mine.start.saturating_sub(BEFORE_MS)) / 1000, (now + AFTER_MS) / 1000 + 1);
    let mut found: Vec<String> = Vec::new();
    for root in roots {
        let prefix = guard::key(&root.to_string_lossy());
        for rel in changed(root) {
            let Some(t) = mtime_ms(&root.join(&rel)) else { continue };
            if !mine.covers(&prefix, t, now) || others.iter().any(|w| w.covers(&prefix, t, now)) {
                continue;
            }
            let k = format!("{}/{}", prefix.trim_end_matches('/'), rel.to_lowercase());
            // An `Edit` in the window, by anyone, already says who wrote it.
            if recs.iter().any(|r| r.kind == Kind::Edit && r.path == k && r.ts >= lo && r.ts <= hi) || found.contains(&k) {
                continue;
            }
            found.push(k);
            if found.len() > MAX_FILES {
                return None;
            }
        }
    }
    Some(found)
}

fn record(store: &Store, sid: &str, found: &[String], now: u64) -> (&'static str, usize) {
    let ts = now / 1000;
    for k in found {
        store.add(&Rec::new(ts, sid, Kind::Edit, k.clone()));
    }
    if found.is_empty() {
        ("pass", 0)
    } else {
        store.prune(ts);
        ("recorded", found.len())
    }
}

/// Record now what `sid`'s shell calls that are still running have changed in the checkout `root`, as their Post
/// hooks would later. For `ccx commit-mine` run in the same call as the edit (`sed -i ... && ccx commit-mine ...`),
/// whose Post hook only comes after it: seen with a real `claude` on 2026-12-11. The Post hook then leaves these
/// files out, as edits already on record in its window. `wait` is how long to wait for a Pre hook that has not
/// written its window yet (async hooks are not ordered). Returns how many files were recorded.
pub fn record_open(store: &Store, sid: &str, root: &Path, wait: Duration) -> usize {
    let prefix = guard::key(&root.to_string_lossy());
    let t = Instant::now();
    let (now, all) = loop {
        let now = now_ms();
        let all = windows(store.dir(), now);
        if all.iter().any(|w| w.sid == sid && w.end.is_none() && w.roots.contains(&prefix)) || t.elapsed() >= wait {
            break (now, all);
        }
        std::thread::sleep(LATE_PRE_POLL);
    };
    let (mine, others): (Vec<Window>, Vec<Window>) = all.into_iter().partition(|w| w.sid == sid);
    let mut found: Vec<String> = Vec::new();
    for w in mine.iter().filter(|w| w.end.is_none() && w.roots.contains(&prefix)) {
        let Some(ks) = claims(store, w, &others, &[root.to_path_buf()], now) else { return 0 };
        found.extend(ks.into_iter().filter(|k| !found.contains(k)).collect::<Vec<_>>());
    }
    record(store, sid, &found, now).1
}

/// [`finish`], first waiting up to `wait` for a window the Pre hook has not written yet. `now` is when the Post hook
/// started, so the wait does not stretch the window. Without a window the call would be missed, and the one written
/// later would stay open and make other sessions' changes ambiguous until it expired.
fn finish_when_open(store: &Store, store_dir: &Path, payload: &Value, now: u64, wait: Duration) -> (&'static str, usize) {
    // Only a call the Pre hook opens a window for is worth waiting on.
    if let (Some(file), Some((tool, cmd, cwd))) = (window_file(store_dir, payload), tracked_command(payload)) {
        if !roots(tool, cmd, &cwd).is_empty() {
            let t = Instant::now();
            // A half-written file does not parse yet either.
            while std::fs::read_to_string(&file).ok().and_then(|s| Window::parse(&s)).is_none() {
                if t.elapsed() >= wait {
                    return ("no_window", 0);
                }
                std::thread::sleep(LATE_PRE_POLL);
            }
        }
    }
    finish(store, store_dir, payload, now)
}

/// `ccx hook guard-bash`: always exits 0 and prints nothing.
pub fn run_hook() -> i32 {
    // The clock is read before anything else: this is the window's start or end.
    let (t, now) = (Instant::now(), now_ms());
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_GUARD").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let Some(dir) = Store::default_dir() else { return 0 };
    let store = Store::new(&dir);
    let (hook, outcome, n) = std::panic::catch_unwind(|| match v["hook_event_name"].as_str() {
        Some("PreToolUse") => ("bash_pre", start(&dir, &v, now), 0),
        Some("PostToolUse" | "PostToolUseFailure") => {
            let (o, n) = finish_when_open(&store, &dir, &v, now, LATE_PRE);
            ("bash_post", o, n)
        }
        _ => ("bash_other", "pass", 0),
    })
    .unwrap_or(("bash_panic", "pass", 0));
    let _ = std::io::stdout().flush();
    // The cost log's character count holds the number of files recorded here (nothing reaches the model).
    store.log(v["session_id"].as_str().unwrap_or(""), hook, outcome, t, n);
    0
}

/// The inline `--settings` hook groups (async: the call never waits for them).
pub fn hook_groups(cmd: &str) -> Vec<(String, Value)> {
    let h = json!({ "type": "command", "command": cmd, "async": true });
    ["PreToolUse", "PostToolUse", "PostToolUseFailure"].iter().map(|e| ((*e).to_owned(), json!({ "matcher": TOOLS, "hooks": [h.clone()] }))).collect()
}

/// The hook command, or `None` when the conflict guard is off or `ccx.exe` cannot be named.
pub fn hook_command(s: &crate::settings::Settings) -> Option<String> {
    if !s.conflict_guard {
        return None;
    }
    Some(format!("{} hook guard-bash", crate::filter_cmd::sh_quote(&crate::hot::exe_path()?)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let o = ccx_git::run(dir, args).unwrap();
        assert!(o.ok, "git {args:?}: {}", o.stderr);
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q"]);
        git(d.path(), &["config", "user.email", "t@example.com"]);
        git(d.path(), &["config", "user.name", "t"]);
        git(d.path(), &["config", "commit.gpgsign", "false"]);
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        for f in ["a.rs", "b.rs", "sub/c.rs"] {
            std::fs::write(d.path().join(f), "one\n").unwrap();
        }
        git(d.path(), &["add", "-A"]);
        git(d.path(), &["commit", "-q", "-m", "init"]);
        d
    }

    fn call(sid: &str, id: &str, event: &str, cwd: &Path, cmd: &str) -> Value {
        json!({ "session_id": sid, "tool_use_id": id, "hook_event_name": event, "cwd": cwd.to_string_lossy(), "tool_name": "Bash", "tool_input": { "command": cmd } })
    }

    fn edits_of(store: &Store, sid: &str) -> Vec<String> {
        let mut v: Vec<String> = store.records().into_iter().filter(|r| r.kind == Kind::Edit && r.sid == sid).map(|r| r.path).collect();
        v.sort();
        v
    }

    /// A Bash call by `sid` that writes `files` (relative to `root`) between its Pre and Post.
    fn run(store: &Store, dir: &Path, sid: &str, id: &str, root: &Path, cmd: &str, files: &[&str]) -> (&'static str, usize) {
        let t0 = now_ms();
        assert_eq!(start(dir, &call(sid, id, "PreToolUse", root, cmd), t0), "opened");
        for f in files {
            std::fs::write(root.join(f), format!("{sid}\n")).unwrap();
        }
        finish(store, dir, &call(sid, id, "PostToolUse", root, cmd), now_ms())
    }

    #[test]
    fn records_files_a_command_changed_inside_its_window() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        // Changed before the call: not this call's.
        std::fs::write(root.join("b.rs"), "earlier\n").unwrap();
        let old = std::fs::File::options().write(true).open(root.join("b.rs")).unwrap();
        old.set_modified(SystemTime::now() - std::time::Duration::from_secs(60)).unwrap();
        drop(old);
        let out = run(&store, s.path(), "A", "t1", root, "sed -i s/one/two/ a.rs sub/c.rs && echo > new.txt", &["a.rs", "sub/c.rs", "new.txt"]);
        assert_eq!(out, ("recorded", 3));
        let got: Vec<String> = edits_of(&store, "A").iter().map(|p| p.strip_prefix(&format!("{}/", guard::key(&root.to_string_lossy()))).unwrap().to_owned()).collect();
        assert_eq!(got, ["a.rs", "new.txt", "sub/c.rs"]);
        // A read-only command records nothing; no window (no tool_use_id) records nothing.
        assert_eq!(run(&store, s.path(), "A", "t2", root, "git status", &[]), ("pass", 0));
        assert_eq!(finish(&store, s.path(), &call("A", "never-opened", "PostToolUse", root, "x"), now_ms()), ("pass", 0));
    }

    #[test]
    fn the_guard_then_warns_another_session_about_a_bash_edit() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        run(&store, s.path(), "B", "t1", root, "python fix.py", &["a.rs"]);
        let edit = json!({ "session_id": "A", "cwd": root.to_string_lossy(), "hook_event_name": "PreToolUse", "tool_name": "Edit", "tool_input": { "file_path": root.join("a.rs").to_string_lossy() } });
        let w = guard::check_edit(&store, &edit, now_ms() / 1000).expect("warned about B's sed edit");
        assert!(w.to_string().contains("session B"), "{w}");
    }

    #[test]
    fn a_call_still_running_is_recorded_on_request_and_not_again_by_its_post_hook() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        let cmd = "sed -i s/one/two/ a.rs && ccx commit-mine -m x -- a.rs";
        assert_eq!(start(s.path(), &call("A", "a1", "PreToolUse", root, cmd), now_ms()), "opened");
        std::fs::write(root.join("a.rs"), "two\n").unwrap();
        assert_eq!(record_open(&store, "A", root, Duration::ZERO), 1);
        assert_eq!(edits_of(&store, "A").len(), 1);
        // Another session takes nothing from A's call, and waits no longer than it was told for a window of its own.
        let t = Instant::now();
        assert_eq!(record_open(&store, "B", root, Duration::from_millis(100)), 0);
        assert!(t.elapsed() >= Duration::from_millis(100) && t.elapsed() < LATE_PRE);
        // The call's own Post hook finds the file on record in its window.
        assert_eq!(finish(&store, s.path(), &call("A", "a1", "PostToolUse", root, cmd), now_ms()), ("pass", 0));
        assert_eq!(edits_of(&store, "A").len(), 1);
        // A closed call is left to its Post hook.
        std::fs::write(root.join("b.rs"), "two\n").unwrap();
        assert_eq!(record_open(&store, "A", root, Duration::ZERO), 0);
    }

    #[test]
    fn never_guesses_between_sessions() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        let t0 = now_ms();
        // B's command is still running when A's writes a.rs: whose change it is cannot be told.
        assert_eq!(start(s.path(), &call("B", "b1", "PreToolUse", root, "sleep 5"), t0), "opened");
        assert_eq!(run(&store, s.path(), "A", "a1", root, "sed -i x a.rs", &["a.rs"]), ("pass", 0));
        // B's Post sees A's (now closed) window over the same moment, so B does not claim it either.
        assert_eq!(finish(&store, s.path(), &call("B", "b1", "PostToolUse", root, "sleep 5"), now_ms()), ("pass", 0));
        assert!(store.records().is_empty());
        // A command running in another checkout does not make this one's changes ambiguous.
        // A fresh checkout: the windows closed above would still cover a write made in the first one right now.
        let (mine, other) = (repo(), repo());
        start(s.path(), &call("C", "c1", "PreToolUse", other.path(), "sleep 5"), now_ms());
        assert_eq!(run(&store, s.path(), "A", "a2", mine.path(), "sed -i x b.rs", &["b.rs"]), ("recorded", 1));
    }

    #[test]
    fn an_edit_tool_write_in_the_window_is_not_claimed() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        start(s.path(), &call("A", "a1", "PreToolUse", root, "sed -i x a.rs"), now_ms());
        std::fs::write(root.join("a.rs"), "A\n").unwrap();
        // C's `Edit` of b.rs lands while A's command runs: the ledger already names its writer.
        std::fs::write(root.join("b.rs"), "C\n").unwrap();
        let edit = json!({ "session_id": "C", "cwd": root.to_string_lossy(), "hook_event_name": "PostToolUse", "tool_name": "Edit", "tool_input": { "file_path": root.join("b.rs").to_string_lossy() } });
        guard::record_edit(&store, &edit, now_ms() / 1000).unwrap();
        assert_eq!(finish(&store, s.path(), &call("A", "a1", "PostToolUse", root, "sed -i x a.rs"), now_ms()), ("recorded", 1));
        assert!(edits_of(&store, "A")[0].ends_with("/a.rs"));
    }

    #[test]
    fn a_post_hook_that_overtakes_its_pre_hook_waits_for_the_window() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        let (cmd, t0) = ("sed -i x a.rs", now_ms());
        std::fs::write(root.join("a.rs"), "A\n").unwrap();
        let post = call("A", "a1", "PostToolUse", root, cmd);
        let out = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                start(s.path(), &call("A", "a1", "PreToolUse", root, cmd), t0);
            });
            finish_when_open(&store, s.path(), &post, now_ms(), Duration::from_secs(30))
        });
        assert_eq!(out, ("recorded", 1));
        assert!(windows(s.path(), now_ms()).iter().all(|w| w.end.is_some()));
        // A Pre hook that never comes is given up on; a call that gets no window is not waited for.
        let lost = call("A", "a2", "PostToolUse", root, cmd);
        assert_eq!(finish_when_open(&store, s.path(), &lost, now_ms(), Duration::ZERO), ("no_window", 0));
        let build = call("A", "a3", "PostToolUse", root, "cargo test");
        assert_eq!(finish_when_open(&store, s.path(), &build, now_ms(), Duration::ZERO), ("pass", 0));
    }

    #[test]
    fn builds_and_background_commands_are_not_tracked() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let root = r.path();
        assert_eq!(start(s.path(), &call("A", "c1", "PreToolUse", root, "cargo test"), now_ms()), "pass");
        let mut bg = call("A", "c2", "PreToolUse", root, "python gen.py");
        bg["tool_input"]["run_in_background"] = true.into();
        assert_eq!(start(s.path(), &bg, now_ms()), "pass");
    }

    #[test]
    fn finds_checkouts_through_cd_and_absolute_paths() {
        let (a, b) = (repo(), repo());
        let cmd = format!("cd sub && sed -i x c.rs; perl -pi -e s/a/b/ '{}'", b.path().join("a.rs").to_string_lossy());
        let rs: Vec<String> = roots("Bash", &cmd, a.path()).iter().map(|p| guard::key(&p.to_string_lossy())).collect();
        assert_eq!(rs, [guard::key(&a.path().to_string_lossy()), guard::key(&b.path().to_string_lossy())]);
        // PowerShell keeps a backslashed path whole (the Bash reading would eat the backslashes).
        let ps = format!(r#"Set-Location sub; (Get-Content '{0}') -replace 'a','b' | Set-Content "{0}""#, b.path().join("a.rs").display());
        let rs: Vec<String> = roots("PowerShell", &ps, a.path()).iter().map(|p| guard::key(&p.to_string_lossy())).collect();
        assert_eq!(rs, [guard::key(&a.path().to_string_lossy()), guard::key(&b.path().to_string_lossy())]);
    }

    #[test]
    fn stale_windows_are_dropped() {
        let s = tempfile::tempdir().unwrap();
        let d = windows_dir(s.path());
        std::fs::create_dir_all(&d).unwrap();
        let w = |sid: &str, end: Option<u64>, until: u64| Window { sid: sid.into(), start: 0, end, until, roots: vec!["c:/r".into()] }.to_json();
        std::fs::write(d.join("old.json"), w("X", Some(1), 2)).unwrap();
        std::fs::write(d.join("lost.json"), w("Y", None, 5)).unwrap();
        std::fs::write(d.join("live.json"), w("Z", None, KEEP_MS * 9)).unwrap();
        let ws = windows(s.path(), KEEP_MS * 2);
        assert_eq!(ws.iter().map(|w| w.sid.as_str()).collect::<Vec<_>>(), ["Z"]);
        assert!(!d.join("old.json").exists() && !d.join("lost.json").exists());
    }

    #[test]
    fn hook_groups_are_async_on_both_shell_tools() {
        let g = hook_groups("cmd");
        assert_eq!(g.iter().map(|(e, _)| e.as_str()).collect::<Vec<_>>(), ["PreToolUse", "PostToolUse", "PostToolUseFailure"]);
        assert!(g.iter().all(|(_, v)| v["matcher"] == TOOLS && v["hooks"][0]["async"] == true && v["hooks"][0].get("if").is_none()));
    }
}
