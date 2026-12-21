//! Rebuild and relaunch: let Claude edit ccx's own source from inside ccx, then swap in the new build.
//!
//! GPUI is native code, so there is no true hot-swap. The loop is: build in the background (the old window keeps
//! running), and only if the build succeeded start the new exe and quit. A failed build leaves the running app
//! untouched and hands the compiler errors back to the caller.
//!
//! Live `claude` processes are not restarted: their handles are duplicated into the new exe, which receives them with
//! their state on stdin and writes an acknowledgement file. Only then does the old process let go of them. Sessions
//! without a process are passed as arguments and `--resume`d on their next message.
//!
//! Windows will not let the linker overwrite a running exe, but it does let a running exe be renamed. So before a build
//! the running exe (and its hard-linked twin in `deps/`) is renamed aside, and renamed back if the build fails.

use ccx_session::{Carried, Detached, Exported, PermissionMode};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// Consecutive failed builds Claude is asked to fix before the loop stops and waits for the user.
pub const MAX_AUTO_FIXES: u8 = 3;

static EXE: OnceLock<PathBuf> = OnceLock::new();
static STARTED: OnceLock<SystemTime> = OnceLock::new();

/// A `reload` file counts as a request only if it was written after this process started. One left over from an
/// earlier run (or a crashed build) must not rebuild and relaunch the app by itself.
pub fn request_is_fresh(written: SystemTime) -> bool {
    STARTED.get().is_none_or(|s| written >= *s)
}

/// Call first thing in `main`. Remembers the exe path (it changes name while a build runs) and deletes leftovers.
pub fn init() {
    let _ = STARTED.set(SystemTime::now());
    let Ok(exe) = std::env::current_exe() else { return };
    if let Some(dir) = exe.parent() {
        sweep_old(dir);
        sweep_old(&dir.join("deps"));
    }
    let _ = EXE.set(exe);
}

fn exe() -> Option<&'static PathBuf> {
    EXE.get()
}

/// This binary's path as it was at start (a running build renames the file, see [`init`]).
pub fn exe_path() -> Option<PathBuf> {
    exe().cloned().or_else(|| std::env::current_exe().ok())
}

/// The file Claude creates to ask for a rebuild ("add X, then hot reload ccx"): `reload` next to settings.json.
pub fn reload_request_path() -> Option<PathBuf> {
    crate::settings::Settings::path().and_then(|p| p.parent().map(|d| d.join("reload")))
}

/// The source tree the installer put next to the exe (`<install dir>\src`), if there is one.
pub fn installed_root() -> Option<PathBuf> {
    let src = exe_path()?.parent()?.join("src");
    src.join("Cargo.toml").is_file().then_some(src)
}

/// The workspace to edit and rebuild: the installed copy next to the exe, else the checkout this binary was built from.
pub fn workspace_root() -> Option<PathBuf> {
    if let Some(r) = installed_root() {
        return Some(r);
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?.to_path_buf();
    root.join("Cargo.toml").is_file().then_some(root)
}

/// Newest modification time among the workspace's Rust sources and manifests. Cheap (a few dozen files).
pub fn source_stamp(root: &Path) -> SystemTime {
    fn walk(dir: &Path, newest: &mut SystemTime) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name();
            let name = name.to_string_lossy();
            if p.is_dir() {
                if !matches!(&*name, "target" | ".git" | "ref" | "fixtures" | "docs") {
                    walk(&p, newest);
                }
            } else if name.ends_with(".rs") || name == "Cargo.toml" {
                if let Some(m) = e.metadata().ok().and_then(|m| m.modified().ok()) {
                    *newest = (*newest).max(m);
                }
            }
        }
    }
    let mut newest = SystemTime::UNIX_EPOCH;
    walk(&root.join("crates"), &mut newest);
    walk(&root.join("tools"), &mut newest);
    if let Ok(m) = std::fs::metadata(root.join("Cargo.toml")).and_then(|m| m.modified()) {
        newest = newest.max(m);
    }
    newest
}

fn sweep_old(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().contains(".exe.old-") {
            let _ = std::fs::remove_file(e.path()); // still locked = the previous process is exiting; next start gets it
        }
    }
}

/// Files renamed out of the linker's way.
struct Moved(Vec<(PathBuf, PathBuf)>);

impl Moved {
    fn aside(exe: &Path) -> Moved {
        let tag = std::process::id();
        let mut m = Vec::new();
        let mut candidates = vec![exe.to_path_buf()];
        if let (Some(dir), Some(stem)) = (exe.parent(), exe.file_stem().and_then(|s| s.to_str())) {
            if let Ok(rd) = std::fs::read_dir(dir.join("deps")) {
                let prefix = format!("{}-", stem.replace('-', "_"));
                let prefix_dash = format!("{stem}-");
                candidates.extend(rd.flatten().map(|e| e.path()).filter(|p| {
                    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    n.ends_with(".exe") && (n.starts_with(&prefix) || n.starts_with(&prefix_dash))
                }));
            }
        }
        for from in candidates {
            let mut to = from.clone().into_os_string();
            to.push(format!(".old-{tag}"));
            let to = PathBuf::from(to);
            if std::fs::rename(&from, &to).is_ok() {
                m.push((from, to));
            }
        }
        Moved(m)
    }

    /// Build failed: put the originals back where nothing new was written.
    fn restore(self) {
        for (from, to) in self.0 {
            if from.exists() {
                let _ = std::fs::remove_file(&to);
            } else {
                let _ = std::fs::rename(&to, &from);
            }
        }
    }
}

/// The `Err` a build returns when it was cancelled; not a failure, so nothing is handed back to Claude.
pub const CANCELLED: &str = "build cancelled";

/// Run a command to the end like `Command::output`, but kill cargo and everything it started once `cancel` is set.
fn run_cancellable(cmd: &mut Command, cancel: &AtomicBool) -> std::io::Result<Option<std::process::Output>> {
    use std::io::Read;
    let mut child = cmd.stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let mut err = child.stderr.take().expect("stderr piped");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err.read_to_end(&mut buf);
        buf
    });
    let status = loop {
        if cancel.load(Ordering::SeqCst) {
            // `taskkill /T` takes rustc and the linker with cargo; `kill` alone would leave them running.
            let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &child.id().to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Ok(None);
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let stderr = reader.join().unwrap_or_default();
    Ok(Some(std::process::Output { status, stdout: Vec::new(), stderr }))
}

/// Run `cargo build` for the app. `Err` carries the compiler errors, trimmed to what a person (or Claude) needs, or
/// [`CANCELLED`] when `cancel` was set (the running exe is put back).
pub fn build(root: &Path, cancel: &AtomicBool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = exe().ok_or("exe path unknown")?.clone();
    if installed_root().as_deref() == Some(root) {
        return build_installed(root, &exe, cancel);
    }
    let release = !exe.components().any(|c| c.as_os_str() == "debug");
    let moved = Moved::aside(&exe);
    let mut cmd = cargo_cmd();
    // Human format, not `short`: short drops the span labels and help lines, and a vaguer error costs another fix round.
    cmd.current_dir(root).args(["build", "-p", "ccx-app", "--color", "never"]);
    if release {
        cmd.arg("--release");
    }
    let out = run_cancellable(cmd.stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW), cancel);
    match out {
        Ok(None) => {
            moved.restore();
            Err(CANCELLED.into())
        }
        Ok(Some(o)) if o.status.success() && exe.is_file() => Ok(()),
        Ok(Some(o)) => {
            moved.restore();
            if o.status.success() {
                return Err(format!("cargo finished without errors but did not produce {}. The build may have written a different binary name or target folder.", exe.display()));
            }
            Err(failure_text(&o.stderr, o.status.code()))
        }
        Err(e) => {
            moved.restore();
            Err(cargo_start_error(&e))
        }
    }
}

fn cargo_start_error(e: &std::io::Error) -> String {
    format!("could not run cargo ({e}). Is the Rust toolchain installed (https://rustup.rs) and `cargo` on PATH or in %USERPROFILE%\\.cargo\\bin?")
}

/// The errors of a failed build, or, when cargo said nothing useful, the exit code so the failure is not blank.
fn failure_text(stderr: &[u8], code: Option<i32>) -> String {
    let t = trim_errors(&String::from_utf8_lossy(stderr));
    if t.trim().is_empty() {
        format!("cargo exited with {} and printed nothing on stderr.", code.map_or("no exit code (killed?)".to_owned(), |c| format!("code {c}")))
    } else {
        t
    }
}

/// One line for the top of a failure notice: how many errors and where the first one is, e.g.
/// `3 errors, first at crates/ccx-app/src/a.rs:3:18`.
pub fn error_headline(errors: &str) -> Option<String> {
    let n = errors.lines().filter(|l| l.starts_with("error") && !l.starts_with("error: could not compile")).count();
    let first = errors.lines().find_map(|l| l.trim_start().strip_prefix("--> ").map(str::trim));
    match (n, first) {
        (0, None) => None,
        (0, Some(f)) => Some(format!("first location: {f}")),
        (n, None) => Some(format!("{n} error{}", if n == 1 { "" } else { "s" })),
        (n, Some(f)) => Some(format!("{n} error{}, first at {f}", if n == 1 { "" } else { "s" })),
    }
}

/// `cargo`, falling back to rustup's default location when a Start-menu launch has no cargo on PATH.
fn cargo_cmd() -> Command {
    let on_path = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("cargo.exe").is_file()));
    let fallback = std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join(".cargo").join("bin").join("cargo.exe")).filter(|p| p.is_file());
    match fallback {
        Some(p) if !on_path => Command::new(p),
        _ => Command::new("cargo"),
    }
}

/// Installed copy: build into `<src>/target`, then swap the result over the running exe (a running exe can be
/// renamed but not overwritten). The old exe is put back if the copy fails.
fn build_installed(root: &Path, exe: &Path, cancel: &AtomicBool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let target = root.join("target");
    let out = run_cancellable(
        cargo_cmd().current_dir(root).env("CARGO_TARGET_DIR", &target).args(["build", "--release", "-p", "ccx-app", "--color", "never"]).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW),
        cancel,
    )
    .map_err(|e| cargo_start_error(&e))?
    .ok_or(CANCELLED)?;
    let built = target.join("release").join("ccx.exe");
    if !out.status.success() {
        return Err(failure_text(&out.stderr, out.status.code()));
    }
    if !built.is_file() {
        return Err(format!("cargo finished without errors but {} does not exist.", built.display()));
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(CANCELLED.into());
    }
    let moved = Moved::aside(exe);
    if let Err(e) = std::fs::copy(&built, exe) {
        let _ = std::fs::remove_file(exe); // a partial copy must not count as "already there" in restore
        moved.restore();
        return Err(format!("built, but could not replace {}: {e}", exe.display()));
    }
    Ok(())
}

/// Most error diagnostics and characters sent back to Claude.
const MAX_ERRORS: usize = 12;
const MAX_CHARS: usize = 12_000;

/// Keep every *error* diagnostic in full (rustc's human format: the message plus its source snippet, span labels such
/// as "expected `u32`, found `&str`", and `note:`/`help:` lines, which are what a fix needs) and drop warnings and
/// cargo's progress lines. Capped at [`MAX_ERRORS`] diagnostics / [`MAX_CHARS`]; the rest is counted, not silently lost.
pub fn trim_errors(stderr: &str) -> String {
    // A diagnostic starts at an unindented `error`/`warning` line and runs until the next one.
    let mut blocks: Vec<(bool, Vec<&str>)> = Vec::new();
    for l in stderr.lines() {
        if l.starts_with("error") || l.starts_with("warning") {
            blocks.push((l.starts_with("error"), vec![l]));
        } else if let Some(b) = blocks.last_mut() {
            b.1.push(l);
        }
    }
    let errors: Vec<String> = blocks.into_iter().filter(|(e, _)| *e).map(|(_, b)| b.join("\n").trim_end().to_owned()).collect();
    if errors.is_empty() {
        // Not a compiler error (cargo itself failed, a linker error, ...): the tail says why.
        return stderr.lines().rev().take(30).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    }
    // cargo's closing "could not compile" line is short and always kept, last.
    let (summary, diags): (Vec<String>, Vec<String>) = errors.into_iter().partition(|e| e.starts_with("error: could not compile"));
    let mut out = String::new();
    let mut kept = 0;
    for d in &diags {
        if kept == MAX_ERRORS || (kept > 0 && out.len() + d.len() > MAX_CHARS) {
            break;
        }
        out.push_str(d);
        out.push_str("\n\n");
        kept += 1;
    }
    if kept < diags.len() {
        out.push_str(&format!("… and {} more errors (not shown)\n\n", diags.len() - kept));
    }
    out.push_str(&summary.join("\n"));
    out.trim_end().to_owned()
}

/// Where the next process should open: the folder, the session to resume and the window rectangle.
pub struct Handoff {
    pub cwd: PathBuf,
    pub session: Option<String>,
    /// x, y, width, height in logical pixels.
    pub bounds: Option<[f32; 4]>,
    /// The other live sessions (id, folder), reopened parked and idle in the new process.
    pub parked: Vec<(String, PathBuf)>,
}

/// The `--park-session ID@FOLDER` arguments this process was started with (see [`Handoff::parked`]).
pub fn parked_from_args() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--park-session" {
            if let Some((id, cwd)) = args.next().as_deref().and_then(|v| v.split_once('@')).filter(|(i, c)| !i.is_empty() && !c.is_empty()) {
                out.push((id.to_owned(), PathBuf::from(cwd)));
            }
        }
    }
    out
}

/// Arguments for the new process: this process's own, minus the ones the hand-off replaces.
pub fn relaunch_args(own: impl Iterator<Item = String>, h: &Handoff) -> Vec<String> {
    const REPLACED: [&str; 5] = ["--cwd", "--resume-session", "--bounds", "--auto-prompt", "--park-session"];
    let mut out = Vec::new();
    let mut own = own;
    while let Some(a) = own.next() {
        if REPLACED.contains(&a.as_str()) {
            own.next();
        } else if a != ADOPT_FLAG {
            out.push(a);
        }
    }
    out.push("--cwd".into());
    out.push(h.cwd.display().to_string());
    if let Some(s) = &h.session {
        out.push("--resume-session".into());
        out.push(s.clone());
    }
    if let Some([x, y, w, ht]) = h.bounds {
        out.push("--bounds".into());
        out.push(format!("{x},{y},{w},{ht}"));
    }
    for (id, cwd) in &h.parked {
        out.push("--park-session".into());
        out.push(format!("{id}@{}", cwd.display()));
    }
    out
}

/// Tells the new exe to read live sessions from stdin.
pub const ADOPT_FLAG: &str = "--adopt";

/// How long the new exe gets to take over the sessions before the old one gives up and keeps them.
const ADOPT_TIMEOUT: Duration = Duration::from_secs(30);

/// The app's side of a handed-over session (the process side is `ccx_session::Detached`).
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LiveState {
    /// The session on screen.
    pub front: bool,
    pub cwd: PathBuf,
    pub agent: ccx_session::Agent,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub codex_model: Option<String>,
    pub codex_effort: Option<String>,
    pub codex_login: u32,
    pub ultracode: bool,
    pub fast: Option<bool>,
    pub mode: PermissionMode,
    pub resume: Option<String>,
    pub turns: u64,
    /// A turn was running when the process was handed over.
    pub turn_active: bool,
    /// Milliseconds since that turn started (an `Instant` means nothing in another process).
    pub turn_age: Option<u64>,
    pub new_slot: u32,
    pub unread: bool,
    /// The account it still runs under, when ccx has switched since it started. Read from older builds only; newer
    /// ones carry `run`.
    pub old_account: Option<u32>,
    /// X8: what the process runs on, `(account, through cswap run)`.
    pub run: Option<(u32, bool)>,
    /// X8: the session's pin as chosen (`Some(None)` = follows the active account; `None` = never chosen).
    pub pin: Option<Option<u32>>,
    /// Its task list was pinned above the composer.
    pub list_pinned: bool,
    pub transcript: Carried,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Packet {
    /// The new exe creates this file once it holds the processes.
    ack: PathBuf,
    sessions: Vec<(LiveState, Exported)>,
}

static ADOPTED: Mutex<Vec<(LiveState, Detached)>> = Mutex::new(Vec::new());

/// Call in the new exe before anything waits on the old one. Reads the sessions from stdin, takes them over and
/// acknowledges. Exits if that fails, so the old process keeps them.
pub fn receive() {
    let taken = (|| -> Result<usize, String> {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
        let packet: Packet = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        // SAFETY: the parent exported these into this process and sends them once.
        let sessions: Vec<_> = packet.sessions.into_iter().map(|(state, e)| (state, unsafe { Detached::import(e) })).collect();
        let n = sessions.len();
        *ADOPTED.lock().unwrap() = sessions;
        std::fs::write(&packet.ack, b"ok").map_err(|e| e.to_string())?;
        Ok(n)
    })();
    match taken {
        Ok(n) => ccx_log::info!("took over {n} live session(s) from the previous build"),
        Err(e) => {
            ccx_log::error!("could not take over the live sessions: {e}");
            std::process::exit(1);
        }
    }
}

/// The sessions [`receive`] took over, once.
pub fn take_adopted() -> Vec<(LiveState, Detached)> {
    std::mem::take(&mut *ADOPTED.lock().unwrap())
}

/// Start the freshly built exe, detached, so it outlives this process, and hand it the live processes. On success the
/// caller must `release` them and quit; on failure they are still the caller's.
pub fn relaunch(h: &Handoff, sessions: Vec<(LiveState, &Detached)>) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = exe().ok_or("exe path unknown")?;
    let mut args = relaunch_args(std::env::args().skip(1), h);
    if !sessions.is_empty() {
        args.push(ADOPT_FLAG.into());
    }
    let mut cmd = Command::new(exe);
    cmd.args(args).creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    if sessions.is_empty() {
        cmd.stdin(Stdio::null());
    } else {
        // Nothing reads the new process's output once we are gone, so it must not be a pipe to us.
        cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", exe.display()))?;
    if sessions.is_empty() {
        return Ok(());
    }
    let ack = std::env::temp_dir().join(format!("ccx-adopt-{}.ack", std::process::id()));
    let _ = std::fs::remove_file(&ack);
    let sent = send_sessions(&mut child, &ack, sessions);
    let _ = std::fs::remove_file(&ack);
    if sent.is_err() {
        // It must not keep copies of the handles, or the processes would outlive a later quit.
        let _ = child.kill();
        let _ = child.wait();
    }
    sent.map_err(|e| format!("the new build could not take over the running sessions: {e}"))
}

fn send_sessions(child: &mut Child, ack: &Path, sessions: Vec<(LiveState, &Detached)>) -> Result<(), String> {
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    let target = child.as_raw_handle();
    let sessions = sessions.into_iter().map(|(state, d)| d.export(target).map(|e| (state, e))).collect::<std::io::Result<Vec<_>>>().map_err(|e| e.to_string())?;
    let mut line = serde_json::to_vec(&Packet { ack: ack.to_path_buf(), sessions }).map_err(|e| e.to_string())?;
    line.push(b'\n');
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    // On a thread: a new exe that never reads must not block us past the timeout.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&line);
    });
    let end = Instant::now() + ADOPT_TIMEOUT;
    while !ack.is_file() {
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!("it exited ({st})"));
        }
        if Instant::now() > end {
            return Err("it did not answer".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The message that sends a failed build back to Claude.
pub fn fix_prompt(errors: &str) -> String {
    format!("The ccx rebuild failed. Fix these compiler errors in the source (change nothing else), then stop; ccx rebuilds on its own when you finish.\n\n```\n{errors}\n```")
}

pub fn parse_bounds(s: &str) -> Option<[f32; 4]> {
    let v: Vec<f32> = s.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    (v.len() == 4 && v[2] >= 200.0 && v[3] >= 200.0).then(|| [v[0], v[1], v[2], v[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_args_replace_handoff_flags_and_keep_the_rest() {
        let own = ["--mock", "--cwd", "C:/old", "--resume-session", "x", "--park-session", "p@C:/p", "--scenario", "a,b", "--auto-prompt", "hi", "--adopt", "--hot"].map(String::from);
        let h = Handoff { cwd: "C:/new".into(), session: Some("abc".into()), bounds: Some([1.0, 2.0, 800.0, 600.0]), parked: vec![("q1".into(), "C:/q".into()), ("q2".into(), "D:/r".into())] };
        assert_eq!(
            relaunch_args(own.into_iter(), &h),
            ["--mock", "--scenario", "a,b", "--hot", "--cwd", "C:/new", "--resume-session", "abc", "--bounds", "1,2,800,600", "--park-session", "q1@C:/q", "--park-session", "q2@D:/r"]
        );
    }

    #[test]
    fn keeps_full_error_diagnostics_and_drops_warnings() {
        let s = "   Compiling ccx-app v0.2.0\n\
warning: unused variable: `x`\n --> src/b.rs:2:9\n  |\n2 |     let x = 1;\n  |         ^ help: prefix it with an underscore: `_x`\n\n\
error[E0308]: mismatched types\n --> src/a.rs:3:18\n  |\n3 |     let n: u32 = \"x\";\n  |            ---   ^^^ expected `u32`, found `&str`\n  |            |\n  |            expected due to this\n\n\
warning: `ccx-app` (bin \"ccx\") generated 1 warning\n\
error: could not compile `ccx-app` (bin \"ccx\") due to 1 previous error; 1 warning emitted\n";
        let t = trim_errors(s);
        assert!(t.starts_with("error[E0308]: mismatched types"), "{t}");
        assert!(t.contains("expected `u32`, found `&str`"), "span labels are kept: {t}");
        assert!(t.ends_with("due to 1 previous error; 1 warning emitted"), "{t}");
        assert!(!t.contains("unused variable") && !t.contains("Compiling"), "{t}");
    }

    #[test]
    fn caps_long_error_lists_and_says_so() {
        let one = |i: usize| format!("error[E0425]: cannot find value `v{i}`\n --> src/a.rs:{i}:1\n  |\n");
        let s: String = (0..30).map(one).collect::<String>() + "error: could not compile `ccx-app`\n";
        let t = trim_errors(&s);
        assert_eq!(t.matches("error[E0425]").count(), MAX_ERRORS);
        assert!(t.contains("… and 18 more errors"), "{t}");
        assert!(t.ends_with("error: could not compile `ccx-app`"));
        // Not compiler output at all: the tail is passed through.
        assert_eq!(trim_errors("linker `link.exe` not found\n"), "linker `link.exe` not found");
    }

    #[test]
    fn headline_counts_errors_and_names_the_first_location() {
        let t = "error[E0308]: mismatched types\n --> src/a.rs:3:18\n  |\n\nerror[E0425]: nope\n --> src/b.rs:1:1\n\nerror: could not compile `x`";
        assert_eq!(error_headline(t).as_deref(), Some("2 errors, first at src/a.rs:3:18"));
        assert_eq!(error_headline("linker failed"), None);
        assert!(failure_text(b"", Some(101)).contains("code 101"));
    }

    #[test]
    fn bounds_parse() {
        assert_eq!(parse_bounds("1,2,800,600"), Some([1.0, 2.0, 800.0, 600.0]));
        assert_eq!(parse_bounds("1,2,8,6"), None);
        assert_eq!(parse_bounds("a"), None);
    }
}
