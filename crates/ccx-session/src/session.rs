//! `Session`: owns one `claude` child, a reader thread that parses its stdout, and the stdin writer.
//!
//! No async runtime: three small threads per live session (stdout, stderr, exit watch) and a queue the UI drains once
//! per frame. The UI never blocks on I/O.

use ccx_proc::{spawn_hidden, ChildProcess, SpawnSpec};
use ccx_proto::{out, parse_line, Event, Parsed};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Modes the picker offers. `bypassPermissions` is deliberately not here (hard rule 5).
/// `Auto` is the CLI's classifier-checked mode: it is not a bypass, actions it judges risky still come back as
/// `can_use_tool` prompts. Verified live in CLI 2.1.336 (`fixtures/claude/set_auto.jsonl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
    Auto,
}

impl PermissionMode {
    pub const ALL: [PermissionMode; 4] = [PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Plan, PermissionMode::Auto];
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Default => "default",
            PermissionMode::AcceptEdits => "acceptEdits",
            PermissionMode::Plan => "plan",
            PermissionMode::Auto => "auto",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PermissionMode::Default => "Ask before edits",
            PermissionMode::AcceptEdits => "Accept edits",
            PermissionMode::Plan => "Plan mode",
            PermissionMode::Auto => "Auto mode",
        }
    }
    /// One line for the picker.
    pub fn hint(self) -> &'static str {
        match self {
            PermissionMode::Default => "Asks before every edit and command",
            PermissionMode::AcceptEdits => "File edits run without asking",
            PermissionMode::Plan => "Read-only: plans, never edits",
            PermissionMode::Auto => "A safety check approves routine actions; risky ones still ask",
        }
    }
    pub fn from_str(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub permission_mode: PermissionMode,
    pub resume: Option<String>,
    /// With `resume`: continue from this assistant message uuid, in a new forked session (the original is untouched).
    pub resume_at: Option<String>,
    pub env: Vec<(OsString, OsString)>,
    /// Start in a new git worktree (`claude --worktree`, the CLI's own mechanism, under `<cwd>\.claude\worktrees`).
    /// Ignored when resuming: a resumed session already knows its folder.
    pub worktree: bool,
    /// `--effort` level (`low`, `medium`, `high`, `xhigh`, `max`); `None` = the CLI's own default.
    pub effort: Option<String>,
    /// Ultracode on: passed as inline settings (`{"ultracode":true}`), the same switch `/effort ultracode` flips.
    pub ultracode: bool,
    /// Fast mode requested for this process (inline settings `fastMode`); `None` leaves the user's own setting.
    pub fast: Option<bool>,
    /// `--thinking-display` (`summarized`, `omitted`, `highlights`; hidden flag, verified on CLI 2.1.336). Without
    /// it newer models send thinking blocks with no text, so the transcript only ever showed "Thought, 0 words".
    pub thinking_display: Option<String>,
    /// `--append-system-prompt`: ccx's efficiency guidance (see `ccx-app` `efficiency.rs`). `None` = nothing added.
    pub append_system_prompt: Option<String>,
    /// A PreToolUse hook command for Bash (ccx's output filter, `ccx-app` `filter_cmd.rs`), passed in the inline
    /// `--settings` together with `ultracode`. `None` = no hook of ours.
    pub bash_hook: Option<String>,
    /// A PreToolUse hook command for Read (ccx's read-dedup, X9.1), in the same inline `--settings`. `None` = none.
    pub read_hook: Option<String>,
    /// A `UserPromptSubmit` hook command (ccx's "new session from Remote Control" hook, M7). It runs locally before a
    /// prompt reaches the model and can block it; same inline `--settings` object as `bash_hook`. `None` = none.
    pub prompt_hook: Option<String>,
    /// Append each turn's usage to this token ledger (`ccx-usage`, `%APPDATA%\ccx\ledger.jsonl`). `None` = no file.
    pub ledger: Option<PathBuf>,
    /// `--allowedTools`: tools (and patterns such as `Bash(cargo test:*)`) pre-approved for this process. Workflows
    /// (W5) pass theirs here; nothing else is pre-approved and no skip-permissions flag exists.
    pub allowed_tools: Vec<String>,
}

impl SessionConfig {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), cwd: cwd.into(), model: None, permission_mode: PermissionMode::Default, resume: None, resume_at: None, env: vec![], worktree: false, effort: None, ultracode: false, fast: None, thinking_display: None, append_system_prompt: None, bash_hook: None, read_hook: None, prompt_hook: None, ledger: None, allowed_tools: Vec::new() }
    }

    /// The exact argument list. There is no code path that adds `--dangerously-skip-permissions`.
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            self.permission_mode.as_str(),
        ]
        .iter()
        .map(OsString::from)
        .collect();
        if let Some(m) = &self.model {
            a.push("--model".into());
            a.push(m.into());
        }
        if !self.allowed_tools.is_empty() {
            a.push("--allowedTools".into());
            a.push(self.allowed_tools.join(",").into());
        }
        if let Some(e) = &self.effort {
            a.push("--effort".into());
            a.push(e.into());
        }
        if let Some(s) = self.inline_settings() {
            a.push("--settings".into());
            a.push(s.into());
        }
        if let Some(d) = &self.thinking_display {
            a.push("--thinking-display".into());
            a.push(d.into());
        }
        if let Some(p) = self.append_system_prompt.as_ref().filter(|p| !p.trim().is_empty()) {
            a.push("--append-system-prompt".into());
            a.push(p.into());
        }
        if self.worktree && self.resume.is_none() {
            a.push("--worktree".into());
        }
        if let Some(id) = &self.resume {
            a.push("--resume".into());
            a.push(id.into());
            if let Some(at) = &self.resume_at {
                // Verified with a real run: the fork knows nothing after `at`, and the original history is unchanged.
                a.extend(["--resume-session-at".into(), at.into(), "--fork-session".into()]);
            }
        }
        a
    }

    /// The `--settings` JSON: one object, since the flag is given once.
    /// The WSL distro this session runs in: its folder is under `\\wsl$\<distro>` or `\\wsl.localhost\<distro>`.
    pub fn wsl_distro(&self) -> Option<String> {
        ccx_proc::wsl::distro_of(&self.cwd)
    }

    fn inline_settings(&self) -> Option<String> {
        let mut s = serde_json::Map::new();
        // ccx's hooks are Windows commands and `ccx.exe` paths mean nothing inside a distro, so a WSL session runs without them.
        let wsl = self.wsl_distro().is_some();
        let (bash_hook, read_hook, prompt_hook) = if wsl { (None, None, None) } else { (self.bash_hook.as_ref(), self.read_hook.as_ref(), self.prompt_hook.as_ref()) };
        if self.ultracode {
            s.insert("ultracode".into(), true.into());
        }
        if let Some(f) = self.fast {
            s.insert("fastMode".into(), f.into());
        }
        let mut hooks = serde_json::Map::new();
        let mut pre = Vec::new();
        if let Some(cmd) = bash_hook {
            pre.push(serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": cmd }] }));
        }
        if let Some(cmd) = read_hook {
            pre.push(serde_json::json!({ "matcher": "Read", "hooks": [{ "type": "command", "command": cmd }] }));
        }
        if !pre.is_empty() {
            hooks.insert("PreToolUse".into(), pre.into());
        }
        if let Some(cmd) = prompt_hook {
            // The hook may wait for the new session's Remote Control URL, so it gets more than the default time.
            hooks.insert("UserPromptSubmit".into(), serde_json::json!([{ "hooks": [{ "type": "command", "command": cmd, "timeout": 60 }] }]));
        }
        if !hooks.is_empty() {
            s.insert("hooks".into(), hooks.into());
        }
        (!s.is_empty()).then(|| serde_json::Value::Object(s).to_string())
    }

    fn spec(&self) -> SpawnSpec {
        let mut s = SpawnSpec::new(&self.program).args(self.args()).cwd(&self.cwd);
        s.env = self.env.clone();
        match self.wsl_distro() {
            // `claude` is found on the distro's own PATH; a mock (tests) keeps its program name.
            Some(d) => {
                let name = self.program.file_stem().and_then(|n| n.to_str()).filter(|n| *n != "claude").unwrap_or("claude").to_owned();
                ccx_proc::wsl::wrap(&s, &d, &name)
            }
            None => s,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    Proto(Parsed),
    /// A stdout line that was not valid protocol JSON (first 200 chars, error).
    BadLine { head: String, error: String },
    Stderr(String),
    Exited { code: Option<i32> },
}

/// Events from the reader threads. The UI calls [`EventQueue::drain`] once per frame; the `waker` fires only for the
/// first push after a drain, so a burst of deltas costs one wake-up.
pub struct EventQueue {
    inner: Mutex<(Vec<SessionEvent>, bool)>,
    waker: Box<dyn Fn() + Send + Sync>,
}

impl EventQueue {
    pub fn new(waker: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { inner: Mutex::new((Vec::new(), false)), waker: Box::new(waker) })
    }
    pub fn push(&self, ev: SessionEvent) {
        let wake = {
            let mut g = self.inner.lock().unwrap();
            g.0.push(ev);
            !std::mem::replace(&mut g.1, true)
        };
        if wake {
            (self.waker)();
        }
    }
    pub fn drain(&self) -> Vec<SessionEvent> {
        let mut g = self.inner.lock().unwrap();
        g.1 = false;
        std::mem::take(&mut g.0)
    }
}

struct Shared {
    queue: Arc<EventQueue>,
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<ChildProcess>,
    busy: AtomicBool,
    alive: AtomicBool,
    next_id: AtomicU64,
    stderr_tail: Mutex<Vec<String>>,
}

pub struct Session {
    shared: Arc<Shared>,
    pid: u32,
    pub config: SessionConfig,
}

impl Session {
    pub fn start(config: SessionConfig, queue: Arc<EventQueue>) -> std::io::Result<Session> {
        let mut child = match spawn_hidden(&config.spec()) {
            Ok(c) => c,
            Err(e) => {
                ccx_log::error!("spawn failed program={} cwd={} err={e}", config.program.display(), config.cwd.display());
                return Err(e);
            }
        };
        ccx_log::info!(
            "spawn pid={} program={} cwd={} resume={} worktree={} model={:?} mode={}",
            child.id(),
            config.program.display(),
            config.cwd.display(),
            config.resume.as_deref().unwrap_or("-"),
            config.worktree && config.resume.is_none(),
            config.model,
            config.permission_mode.as_str()
        );
        ccx_log::debug!("spawn args={:?}", config.args());
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let pid = child.id();
        let shared = Arc::new(Shared {
            queue,
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            busy: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            next_id: AtomicU64::new(1),
            stderr_tail: Mutex::new(Vec::new()),
        });

        let sh = shared.clone();
        let ledger = config.ledger.clone();
        std::thread::Builder::new().name("ccx-stdout".into()).spawn(move || {
            let (mut session_id, mut model) = (String::new(), String::new());
            let mut r = BufReader::with_capacity(64 * 1024, stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match r.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let line = String::from_utf8_lossy(&buf);
                match parse_line(&line) {
                    Ok(None) => {}
                    Ok(Some(p)) => {
                        match &p.event {
                            Event::Init(i) => (session_id, model) = (i.session_id.clone(), i.model.clone()),
                            Event::Result(r) => {
                                sh.busy.store(false, Ordering::SeqCst);
                                if let Some(path) = &ledger {
                                    let e = ccx_usage::Entry::Turn { ts: ccx_usage::now(), session: session_id.clone(), model: model.clone(), usage: crate::turn_usage(r) };
                                    if let Err(err) = ccx_usage::append(path, &e) {
                                        ccx_log::warn!("ledger append failed path={} err={err}", path.display());
                                    }
                                }
                            }
                            _ => {}
                        }
                        sh.queue.push(SessionEvent::Proto(p));
                    }
                    Err(e) => {
                        ccx_log::warn!("pid={pid} bad stdout line: {e}; head={}", ccx_log::clip(line.trim_end(), 200));
                        sh.queue.push(SessionEvent::BadLine { head: line.chars().take(200).collect(), error: e.to_string() })
                    }
                }
            }
            // stdout closed: the process is exiting. Wait briefly for the code without holding the lock.
            let mut code = None;
            for _ in 0..100 {
                if let Some(st) = sh.child.lock().unwrap().try_wait().ok().flatten() {
                    code = st.code();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            ccx_log::info!("pid={pid} exited code={code:?}");
            sh.alive.store(false, Ordering::SeqCst);
            sh.busy.store(false, Ordering::SeqCst);
            sh.queue.push(SessionEvent::Exited { code });
        })?;

        let sh = shared.clone();
        std::thread::Builder::new().name("ccx-stderr".into()).spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let line: String = line.chars().take(2000).collect();
                ccx_log::debug!("pid={pid} stderr: {}", ccx_log::clip(&line, 300));
                {
                    let mut t = sh.stderr_tail.lock().unwrap();
                    t.push(line.clone());
                    if t.len() > 50 {
                        t.remove(0);
                    }
                }
                sh.queue.push(SessionEvent::Stderr(line));
            }
        })?;

        Ok(Session { shared, pid, config })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }
    /// True from `send_user_text` until the turn's `result` (or process exit).
    pub fn is_busy(&self) -> bool {
        self.shared.busy.load(Ordering::SeqCst)
    }
    pub fn stderr_tail(&self) -> Vec<String> {
        self.shared.stderr_tail.lock().unwrap().clone()
    }

    fn next_request_id(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.shared.next_id.fetch_add(1, Ordering::SeqCst))
    }

    fn write_line(&self, line: &str) -> std::io::Result<()> {
        ccx_log::trace!("pid={} -> {}", self.pid, ccx_log::clip(line, 200));
        let mut g = self.shared.stdin.lock().unwrap();
        let w = g.as_mut().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdin closed"))?;
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")?;
        w.flush()
    }

    pub fn send_user_text(&self, text: &str) -> std::io::Result<()> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.write_line(&out::user_message(text)).inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
    }

    /// A user turn with images (`(media_type, base64)` pairs) in front of the text.
    pub fn send_user_with_images(&self, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        self.shared.busy.store(true, Ordering::SeqCst);
        self.write_line(&out::user_message_with_images(text, images)).inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
    }

    pub fn interrupt(&self) -> std::io::Result<()> {
        ccx_log::info!("pid={} interrupt", self.pid);
        self.write_line(&out::interrupt(&self.next_request_id("int")))
    }

    /// Move one running Bash call to the background (V4.2). The call returns its tool result immediately.
    pub fn background_tool(&self, tool_use_id: &str) -> std::io::Result<()> {
        ccx_log::info!("pid={} background tool {tool_use_id}", self.pid);
        self.write_line(&out::background_tasks(&self.next_request_id("bg"), Some(tool_use_id)))
    }

    /// Ask for the slash-command list etc. The answer arrives as `Event::ControlResponse`.
    pub fn initialize(&self) -> std::io::Result<String> {
        let id = self.next_request_id("init");
        self.write_line(&out::initialize(&id))?;
        Ok(id)
    }

    /// Ask for the `/context` breakdown. The answer arrives as an `Event::ControlResponse` with `categories`, which
    /// the transcript keeps as `context_usage`.
    pub fn request_context_usage(&self) -> std::io::Result<()> {
        self.write_line(&out::get_context_usage(&self.next_request_id("ctx")))
    }

    /// Ask the CLI to generate (and save) the session's name from `description`, normally the first prompt. The answer
    /// arrives as an `Event::ControlResponse` carrying `title`.
    pub fn generate_title(&self, description: &str) -> std::io::Result<()> {
        let description: String = description.chars().take(1000).collect();
        self.write_line(&out::generate_session_title(&self.next_request_id("title"), &description, true))
    }

    /// Change model / permission mode on the live process (no restart). `None` model = no-op.
    pub fn set_model(&self, model: &str) -> std::io::Result<()> {
        self.write_line(&out::set_model(&self.next_request_id("model"), model))
    }

    /// Turn Remote Control on or off. Returns the request id; the answer arrives as `Event::ControlResponse`.
    pub fn set_remote_control(&self, enabled: bool) -> std::io::Result<String> {
        let id = self.next_request_id("rc");
        ccx_log::info!("pid={} remote control -> {enabled}", self.pid);
        self.write_line(&out::remote_control(&id, enabled))?;
        Ok(id)
    }

    /// Turn fast mode on or off live. The answer arrives as an `Event::ControlResponse`.
    pub fn set_fast_mode(&self, on: bool) -> std::io::Result<()> {
        self.write_line(&out::set_fast_mode(&self.next_request_id("fast"), on))
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) -> std::io::Result<()> {
        self.write_line(&out::set_permission_mode(&self.next_request_id("mode"), mode.as_str()))
    }

    pub fn allow_tool(&self, request_id: &str, original_input: &serde_json::Value) -> std::io::Result<()> {
        self.write_line(&out::permission_allow(request_id, original_input))
    }

    /// Allow and apply the CLI's own permission suggestions ("allow for this session"). The suggestions are forwarded
    /// untouched; callers pass them through [`crate::transcript::usable_suggestions`] first.
    pub fn allow_tool_for_session(&self, request_id: &str, original_input: &serde_json::Value, suggestions: &[serde_json::Value]) -> std::io::Result<()> {
        self.write_line(&out::permission_allow_with(request_id, original_input, suggestions))
    }

    pub fn deny_tool(&self, request_id: &str, message: &str) -> std::io::Result<()> {
        self.write_line(&out::permission_deny(request_id, message))
    }

    /// Close stdin (clean EOF), then kill the whole tree. Idempotent.
    pub fn shutdown(&self) {
        ccx_log::info!("pid={} shutdown", self.pid);
        Self::shutdown_shared(&self.shared);
    }

    /// Kill first: a writer blocked on a full pipe holds the stdin lock, and only the kill unblocks it.
    fn shutdown_shared(shared: &Shared) {
        shared.alive.store(false, Ordering::SeqCst);
        shared.child.lock().unwrap().kill_tree();
        shared.stdin.lock().unwrap().take();
    }
}

impl Drop for Session {
    /// Runs on the UI thread when a session is closed, so the kill and the wait for the process happen off it.
    fn drop(&mut self) {
        ccx_log::info!("pid={} shutdown (drop)", self.pid);
        let shared = self.shared.clone();
        shared.alive.store(false, Ordering::SeqCst);
        if std::thread::Builder::new().name("ccx-reap".into()).spawn({
            let shared = shared.clone();
            move || Self::shutdown_shared(&shared)
        }).is_err() {
            Self::shutdown_shared(&shared);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_flag_only_on_fresh_sessions() {
        let mut c = SessionConfig::new("claude", ".");
        let has = |c: &SessionConfig| c.args().iter().any(|a| a == "--worktree");
        assert!(!has(&c));
        c.worktree = true;
        assert!(has(&c));
        c.resume = Some("sid".into());
        assert!(!has(&c), "a resumed session must not create another worktree");
    }

    #[test]
    fn resume_at_forks_and_needs_a_resume_id() {
        let mut c = SessionConfig::new("claude", ".");
        c.resume_at = Some("uuid-1".into());
        assert!(!c.args().iter().any(|a| a == "--resume-session-at"), "resume_at alone must not leak into the args");
        c.resume = Some("sid".into());
        let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let i = a.iter().position(|x| x == "--resume").unwrap();
        assert_eq!(&a[i..], ["--resume", "sid", "--resume-session-at", "uuid-1", "--fork-session"]);
        assert!(!a.iter().any(|x| x.contains("dangerously")));
    }

    #[test]
    fn ultracode_and_bash_hook_share_one_settings_flag() {
        let settings = |c: &SessionConfig| -> Vec<serde_json::Value> {
            let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
            a.windows(2).filter(|w| w[0] == "--settings").map(|w| serde_json::from_str(&w[1]).unwrap()).collect()
        };
        let mut c = SessionConfig::new("claude", ".");
        assert!(settings(&c).is_empty());
        c.ultracode = true;
        assert_eq!(settings(&c), [serde_json::json!({ "ultracode": true })]);
        c.bash_hook = Some("'C:/x/ccx.exe' hook pre-tool".into());
        let s = settings(&c);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["ultracode"], true);
        assert_eq!(s[0]["hooks"]["PreToolUse"][0]["matcher"], "Bash");
        assert_eq!(s[0]["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "'C:/x/ccx.exe' hook pre-tool");
    }

    #[test]
    fn prompt_hook_joins_the_one_settings_flag() {
        let mut c = SessionConfig::new("claude", ".");
        c.bash_hook = Some("pre".into());
        c.prompt_hook = Some("'C:/x/ccx.exe' hook new-session".into());
        let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(a.iter().filter(|x| *x == "--settings").count(), 1);
        let v: serde_json::Value = serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1]).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "pre");
        assert_eq!(v["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"], "'C:/x/ccx.exe' hook new-session");
        assert!(v["hooks"]["UserPromptSubmit"][0].get("matcher").is_none());
        c.bash_hook = None;
        c.prompt_hook = None;
        assert!(!c.args().iter().any(|x| x == "--settings"));
    }

    #[test]
    fn allowed_tools_are_one_flag_and_absent_by_default() {
        let mut c = SessionConfig::new("claude", ".");
        assert!(!c.args().iter().any(|x| x == "--allowedTools"));
        c.allowed_tools = vec!["Read".into(), "Bash(cargo test:*)".into()];
        let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(a[a.iter().position(|x| x == "--allowedTools").unwrap() + 1], "Read,Bash(cargo test:*)");
        assert!(!a.iter().any(|x| x.contains("dangerously")));
    }
}

#[cfg(test)]
mod wsl_tests {
    use super::*;

    #[test]
    fn a_wsl_folder_runs_in_the_distro_without_ccx_hooks() {
        let mut c = SessionConfig::new(r"C:\tools\claude.exe", r"\\wsl.localhost\Ubuntu\home\me\proj");
        c.bash_hook = Some("ccx.exe hook bash".into());
        c.ultracode = true;
        let spec = c.spec();
        assert_eq!(spec.program, std::path::PathBuf::from("wsl.exe"));
        let a: Vec<String> = spec.args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(&a[..4], ["-d", "Ubuntu", "--cd", "/home/me/proj"]);
        assert!(a.contains(&"claude".to_owned()) && !a.iter().any(|x| x.contains("claude.exe")));
        let settings = a.iter().find(|x| x.starts_with('{')).expect("inline settings");
        assert!(settings.contains("ultracode") && !settings.contains("hooks"), "{settings}");
        assert!(!a.contains(&"--dangerously-skip-permissions".to_owned()));
    }

    #[test]
    fn a_windows_folder_is_spawned_as_before() {
        let c = SessionConfig::new(r"C:\tools\claude.exe", r"C:\proj");
        assert!(c.wsl_distro().is_none());
        assert_eq!(c.spec().program, std::path::PathBuf::from(r"C:\tools\claude.exe"));
    }
}
