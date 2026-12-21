//! `Session`: owns one `claude` child, a reader thread that parses its stdout, and the stdin writer.
//!
//! No async runtime: two small threads per live session (stdout, which also watches for the exit, and stderr) and a
//! queue the UI drains once per frame. The UI never blocks on I/O.
//!
//! A live process can be handed to another ccx process without restarting it (a rebuild): [`Session::detach`] stops
//! the readers, [`Detached::export`] duplicates the handles into the new process, which imports and adopts them.

use ccx_proc::{spawn_hidden, ChildHandles, ChildProcess, SpawnSpec};
use ccx_proto::{out, parse_line, Event, Parsed};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Modes the picker offers. `bypassPermissions` is deliberately not here (hard rule 5).
/// `Auto` is the CLI's classifier-checked mode: it is not a bypass, actions it judges risky still come back as
/// `can_use_tool` prompts. Verified live in CLI 2.1.336 (`fixtures/claude/set_auto.jsonl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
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

    /// The modes worth offering for an agent. Codex has no classifier mode: `Auto` maps to the same policy as
    /// `AcceptEdits` (`SessionConfig::codex_policy`), so it is left out rather than shown as a duplicate.
    pub fn modes_for(agent: crate::agent::Agent) -> &'static [PermissionMode] {
        match agent {
            crate::agent::Agent::Codex => &[PermissionMode::Default, PermissionMode::AcceptEdits, PermissionMode::Plan],
            _ => &Self::ALL,
        }
    }
    /// The mode as the agent will really apply it (Codex has no `Auto`).
    pub fn effective_for(self, agent: crate::agent::Agent) -> Self {
        if agent == crate::agent::Agent::Codex && self == PermissionMode::Auto { PermissionMode::AcceptEdits } else { self }
    }
    /// Picker label in the agent's own terms: Codex's are its approval policy and sandbox.
    pub fn label_for(self, agent: crate::agent::Agent) -> &'static str {
        if agent != crate::agent::Agent::Codex {
            return self.label();
        }
        match self.effective_for(agent) {
            PermissionMode::Default => "Ask before running",
            PermissionMode::Plan => "Read-only",
            _ => "Workspace write",
        }
    }
    /// Picker line in the agent's own terms; says what the sandbox and approval policy do.
    pub fn hint_for(self, agent: crate::agent::Agent) -> &'static str {
        if agent != crate::agent::Agent::Codex {
            return self.hint();
        }
        match self.effective_for(agent) {
            PermissionMode::Default => "Sandboxed to the project; asks before any command not known to be safe",
            PermissionMode::Plan => "Reads only: no edits, and commands cannot write",
            _ => "Edits and commands in the project run freely; asks when it needs more access",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    /// Which coding agent `program` is. Only `Agent::Claude` has a driver so far; `Session::start` refuses the others.
    pub agent: crate::agent::Agent,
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
    /// More hook groups for the same inline `--settings`, as `(event, group)` with the group in the CLI's own shape
    /// (`{"matcher": ..., "hooks": [...]}`): ccx's conflict guard and build lock. Appended after the hooks above.
    pub hooks: Vec<(String, serde_json::Value)>,
    /// Skills to list by name only (`skillOverrides`; `ccx-app` `lean.rs`), each with the description bytes that
    /// leaves out, for the ledger. The CLI still offers them; the list every request carries is shorter.
    pub short_skills: Vec<(String, u64)>,
    /// `append_system_prompt` asks for terse replies: each turn's reply text size goes to the ledger, for the savings
    /// estimate.
    pub terse: bool,
    /// Start without the claude.ai connectors (`disableClaudeAiConnectors`): their tools and instructions are not sent.
    pub no_connectors: bool,
    /// Append each turn's usage to this token ledger (`ccx-usage`, `%APPDATA%\ccx\ledger.jsonl`). `None` = no file.
    pub ledger: Option<PathBuf>,
    /// `--allowedTools`: tools (and patterns such as `Bash(cargo test:*)`) pre-approved for this process. Workflows
    /// (W5) pass theirs here; nothing else is pre-approved and no skip-permissions flag exists.
    pub allowed_tools: Vec<String>,
    /// Messages between local sessions. `Some(true)`: the host shows them (incoming ones are replayed on stdout, held
    /// ones wait for an answer). `Some(false)`: the session refuses them. `None`: the CLI's own behaviour.
    pub messaging: Option<bool>,
    /// `--name`: what other sessions call this one. Only with `messaging` on; the CLI also saves it as the title, so
    /// give it only a title the session already has.
    pub name: Option<String>,
    /// X8: run on a stored account other than the active one, through `cswap run` (its own profile; the default
    /// login is untouched). `None` = plain `claude` on the active account. Ignored for WSL folders.
    pub pin: Option<Pin>,
    /// `--mcp-config` with this inline JSON: ccx's terminal tools (M8.3, `ccx-app` `term_mcp.rs`). The CLI adds the
    /// server to the user's own. Not for WSL folders, where a Windows `ccx.exe` path means nothing. `None` = none.
    pub mcp_config: Option<String>,
    /// Hook groups for a Codex process, `(event, group)` in Codex's own shape (no `if`, see `codex_hooks`). They go on
    /// the command line as `-c hooks.<Event>=...`; `Session::start` adds the trust override they need (`codex_trust`).
    pub codex_hooks: Vec<(String, serde_json::Value)>,
    /// The `hooks.state=...` override that trusts `codex_hooks`, found by `Session::start`. `None` = not looked up.
    pub codex_trust: Option<String>,
}

/// `cswap run <account> --require-session --share-history -- <claude args>`: `claude` is then whatever cswap finds on
/// PATH, not `SessionConfig::program`. Verified with stream-json, permission prompts, interrupt and resume (2026-12-08).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Pin {
    pub cswap: PathBuf,
    pub account: u32,
}

impl Default for SessionConfig {
    /// Only for reading a config handed over by another build, which may not have every field.
    fn default() -> Self {
        SessionConfig::new(PathBuf::new(), PathBuf::new())
    }
}

impl SessionConfig {
    pub fn new(program: impl Into<PathBuf>, cwd: impl Into<PathBuf>) -> Self {
        Self { agent: crate::agent::Agent::Claude, program: program.into(), cwd: cwd.into(), model: None, permission_mode: PermissionMode::Default, resume: None, resume_at: None, env: vec![], worktree: false, effort: None, ultracode: false, fast: None, thinking_display: None, append_system_prompt: None, bash_hook: None, read_hook: None, prompt_hook: None, hooks: Vec::new(), ledger: None, allowed_tools: Vec::new(), messaging: None, name: None, short_skills: Vec::new(), no_connectors: false, pin: None, mcp_config: None, codex_hooks: Vec::new(), codex_trust: None, terse: false }
    }

    /// Codex's `(approvalPolicy, sandbox)` for a mode. Never `never` or `danger-full-access` (hard rule 5): every mode
    /// keeps the sandbox, and only `Plan` is read-only.
    pub fn codex_policy(&self) -> (&'static str, &'static str) {
        match self.permission_mode {
            PermissionMode::Default => ("untrusted", "workspace-write"),
            PermissionMode::AcceptEdits | PermissionMode::Auto => ("on-request", "workspace-write"),
            PermissionMode::Plan => ("untrusted", "read-only"),
        }
    }

    /// `-c mcp_servers.<name>={...}` overrides for Codex from the same inline JSON Claude gets as `--mcp-config`, so the
    /// user's own `config.toml` is never written. Each server is a stdio command with its arguments and environment.
    fn codex_mcp_overrides(&self) -> Vec<OsString> {
        let Some(v) = self.mcp_config.as_ref().and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok()) else { return Vec::new() };
        let Some(servers) = v["mcpServers"].as_object() else { return Vec::new() };
        let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
        let mut out = Vec::new();
        for (name, srv) in servers {
            let (Some(cmd), true) = (srv["command"].as_str(), name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')) else { continue };
            let args: Vec<String> = srv["args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).map(q).collect()).unwrap_or_default();
            let env: Vec<String> = srv["env"].as_object().map(|e| e.iter().filter_map(|(k, v)| v.as_str().map(|v| format!("{} = {}", q(k), q(v)))).collect()).unwrap_or_default();
            out.push("-c".into());
            out.push(format!("mcp_servers.{name}={{ command = {}, args = [{}], env = {{ {} }} }}", q(cmd), args.join(", "), env.join(", ")).into());
        }
        out
    }

    /// The exact argument list. There is no code path that adds `--dangerously-skip-permissions`.
    pub fn args(&self) -> Vec<OsString> {
        if self.agent == crate::agent::Agent::Codex {
            let mut a: Vec<OsString> = vec!["app-server".into()];
            a.extend(self.codex_mcp_overrides());
            let hooks = crate::codex_hooks::overrides(&self.codex_hooks);
            if !hooks.is_empty() {
                a.extend(hooks);
                // Untrusted session hooks do not run, so the override rides along with them.
                if let Some(t) = &self.codex_trust {
                    a.extend(["-c".into(), t.into()]);
                }
            }
            return a;
        }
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
        if let Some(m) = self.mcp_config.as_ref().filter(|_| self.wsl_distro().is_none()) {
            a.push("--mcp-config".into());
            a.push(m.into());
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
        if self.messaging == Some(true) {
            // Without it an incoming message reaches the model but never stdout.
            a.push("--replay-user-messages".into());
            if let Some(n) = &self.name {
                a.push("--name".into());
                a.push(n.into());
            }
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
        if self.messaging == Some(false) {
            s.insert("crossSessionInbound".into(), "refuse".into());
        }
        // Not in WSL: the distro's own settings, which these would override, are not looked at.
        if !self.short_skills.is_empty() && !wsl {
            let o: serde_json::Map<String, serde_json::Value> = self.short_skills.iter().map(|(n, _)| (n.clone(), "name-only".into())).collect();
            s.insert("skillOverrides".into(), o.into());
        }
        if self.no_connectors {
            s.insert("disableClaudeAiConnectors".into(), true.into());
        }
        // The CLI's default starts a worktree at the remote's default branch, which lacks commits not pushed yet.
        if self.worktree && self.resume.is_none() {
            s.insert("worktree".into(), serde_json::json!({ "baseRef": "head" }));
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
        for (event, group) in self.hooks.iter().filter(|_| !wsl) {
            if let Some(a) = hooks.entry(event.clone()).or_insert_with(|| serde_json::Value::Array(Vec::new())).as_array_mut() {
                a.push(group.clone());
            }
        }
        if !hooks.is_empty() {
            s.insert("hooks".into(), hooks.into());
        }
        (!s.is_empty()).then(|| serde_json::Value::Object(s).to_string())
    }

    /// The account pin that applies: none for a WSL folder, where cswap's profiles do not reach.
    pub fn effective_pin(&self) -> Option<&Pin> {
        // `cswap run` wraps `claude` only.
        self.pin.as_ref().filter(|_| self.wsl_distro().is_none() && self.agent == crate::agent::Agent::Claude)
    }

    /// A Codex start would have to look up its hook trust first (a hidden process run, about 3 s). Nothing to wait for
    /// when no hooks are set, trust is given, or the answer is cached.
    pub fn needs_codex_trust_lookup(&self) -> bool {
        self.agent == crate::agent::Agent::Codex && !self.codex_hooks.is_empty() && self.codex_trust.is_none() && !crate::codex_hooks::is_cached(&self.spec())
    }

    /// Start that lookup on a worker and run `done` when it ends, so a caller on the UI thread does not wait for it.
    pub fn lookup_codex_trust_in_background(&self, done: impl FnOnce() + Send + 'static) {
        crate::codex_hooks::trust_in_background(self.spec(), self.cwd.clone(), done);
    }

    fn spec(&self) -> SpawnSpec {
        let mut s = match self.effective_pin() {
            Some(p) => {
                let n = p.account.to_string();
                let head = ["run", n.as_str(), "--require-session", "--share-history", "--"].map(OsString::from);
                SpawnSpec::new(&p.cswap).args(head.into_iter().chain(self.args()))
            }
            None => SpawnSpec::new(&self.program).args(self.args()),
        }
        .cwd(&self.cwd);
        s.env = self.env.clone();
        match self.wsl_distro() {
            // `claude` is found on the distro's own PATH; a mock (tests) keeps its program name.
            Some(d) => {
                let cli = self.agent.cli();
                let name = self.program.file_stem().and_then(|n| n.to_str()).filter(|n| *n != cli).unwrap_or(cli).to_owned();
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
    inner: Mutex<(Vec<(Instant, SessionEvent)>, bool)>,
    waker: Box<dyn Fn() + Send + Sync>,
}

impl EventQueue {
    pub fn new(waker: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { inner: Mutex::new((Vec::new(), false)), waker: Box::new(waker) })
    }
    pub fn push(&self, ev: SessionEvent) {
        let wake = {
            let mut g = self.inner.lock().unwrap();
            g.0.push((Instant::now(), ev));
            !std::mem::replace(&mut g.1, true)
        };
        if wake {
            (self.waker)();
        }
    }
    pub fn drain(&self) -> Vec<SessionEvent> {
        self.drain_timed().into_iter().map(|(_, ev)| ev).collect()
    }
    /// `drain`, with the time each event was read. A drain can be much later than that, so timings use these.
    pub fn drain_timed(&self) -> Vec<(Instant, SessionEvent)> {
        let mut g = self.inner.lock().unwrap();
        g.1 = false;
        std::mem::take(&mut g.0)
    }
}

struct Shared {
    queue: Arc<EventQueue>,
    stdin: Mutex<Option<ChildStdin>>,
    /// `None` once the session was detached: the process lives on and is no longer ours to kill.
    child: Mutex<Option<ChildProcess>>,
    busy: AtomicBool,
    alive: AtomicBool,
    next_id: AtomicU64,
    stderr_tail: Mutex<Vec<String>>,
    /// Session id and model from the latest `init` (the ledger records them).
    identity: Mutex<(String, String)>,
    /// Tells the readers to stop without treating it as the process ending.
    stop: AtomicBool,
    /// The name other sessions know this one by, once ccx has given it one.
    name: Mutex<Option<String>>,
    /// Remote Control was last asked on; tagged in the ledger once the session id is known.
    rc_on: AtomicBool,
    /// Set for a Codex session: the JSON-RPC state that the Claude stream does not need.
    codex: Option<Mutex<CodexState>>,
}

/// What a request we sent to `codex app-server` is waiting for.
enum Wait {
    Initialize,
    Thread,
    Turn,
    /// `account/rateLimits/read`, asked once the thread is ready so the meter shows before the first turn.
    Limits,
    /// `model/list`, asked before `thread/start` when no model was chosen: without one Codex takes the model named in
    /// the user's own `config.toml`, which the login may not be allowed to use.
    Models,
}

/// A Codex session's connection state. Lock order: this, then `Shared::stdin`.
struct CodexState {
    tr: ccx_proto::codex::Translator,
    /// `thread/start` or `thread/resume` was answered: turns can start.
    ready: bool,
    /// Texts sent before the thread was ready, in order.
    queued: Vec<(String, Vec<(String, String)>)>,
    /// The permission mode changed after `thread/start`: the next turn carries the new policy.
    policy_dirty: bool,
    waiting: std::collections::HashMap<u64, Wait>,
    /// `availableDecisions` of each open approval request, by request id.
    decisions: std::collections::HashMap<String, Vec<serde_json::Value>>,
    /// Open requests that are MCP tool approvals (`mcpServer/elicitation/request`), answered with `action`.
    elicitations: std::collections::HashSet<String>,
    cwd: String,
    model: Option<String>,
    /// Reasoning effort sent with every turn; `None` = the model's own default.
    effort: Option<String>,
    policy: (&'static str, &'static str),
    resume: Option<String>,
    /// ccx's own guidance (`SessionConfig::append_system_prompt`), sent as the thread's `developerInstructions`.
    instructions: Option<String>,
}

impl CodexState {
    fn new(c: &SessionConfig) -> Self {
        CodexState { tr: Default::default(), ready: false, queued: Vec::new(), policy_dirty: false, waiting: Default::default(), decisions: Default::default(), elicitations: Default::default(), cwd: c.cwd.display().to_string(), model: c.model.clone(), effort: c.effort.clone(), policy: c.codex_policy(), resume: c.resume.clone(), instructions: c.append_system_prompt.clone().filter(|p| !p.trim().is_empty()) }
    }

    /// Write one line and remember what its answer is for.
    fn send(&mut self, sh: &Shared, pid: u32, id: u64, wait: Option<Wait>, line: &str) -> std::io::Result<()> {
        if let Some(w) = wait {
            self.waiting.insert(id, w);
        }
        sh.write_raw(pid, line).inspect_err(|_| {
            self.waiting.remove(&id);
        })
    }

    /// `thread/start` (or `thread/resume`) with request id `id`.
    fn start_thread(&mut self, sh: &Shared, pid: u32, id: u64) -> std::io::Result<()> {
        use ccx_proto::codex::out;
        let start = match &self.resume {
            Some(t) => out::thread_resume(id, t, self.instructions.as_deref()),
            None => out::thread_start(id, &self.cwd, self.model.as_deref(), self.policy.0, self.policy.1, self.instructions.as_deref()),
        };
        self.send(sh, pid, id, Some(Wait::Thread), &start)
    }

    fn start_turn(&mut self, sh: &Shared, pid: u32, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        let Some(thread) = self.tr.thread_id.clone() else { return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "no Codex thread yet")) };
        let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
        let policy = self.policy_dirty.then_some(self.policy);
        let line = ccx_proto::codex::out::turn_start_with(id, &thread, text, images, policy, self.effort.as_deref());
        self.send(sh, pid, id, Some(Wait::Turn), &line)?;
        self.policy_dirty = false;
        Ok(())
    }

    /// The answer to one of our requests.
    fn on_response(&mut self, sh: &Shared, pid: u32, r: ccx_proto::codex::Response) {
        use ccx_proto::codex::out;
        let wait = self.waiting.remove(&r.id);
        let result = match r.result {
            Ok(v) => v,
            Err(message) => {
                ccx_log::warn!("pid={pid} codex request {} failed: {message}", r.id);
                if matches!(wait, Some(Wait::Limits)) {
                    // Only the meter is missing: the session goes on without a notice.
                    return;
                }
                if matches!(wait, Some(Wait::Models)) {
                    // No list: start the thread and let Codex choose.
                    let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                    if let Err(e) = self.start_thread(sh, pid, id) {
                        ccx_log::warn!("pid={pid} codex thread start failed: {e}");
                    }
                    return;
                }
                if wait.is_some() {
                    // The turn (or the whole start) cannot go on: free the composer.
                    self.queued.clear();
                    sh.busy.store(false, Ordering::SeqCst);
                }
                sh.queue.push(SessionEvent::Proto(Parsed { parent_tool_use_id: None, uuid: None, event: Event::Status(format!("error: {message}")) }));
                return;
            }
        };
        match wait {
            Some(Wait::Initialize) => {
                let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                let sent = sh.write_raw(pid, &out::initialized()).and_then(|_| {
                    if self.resume.is_none() && self.model.is_none() {
                        return self.send(sh, pid, id, Some(Wait::Models), &out::model_list(id));
                    }
                    self.start_thread(sh, pid, id)
                });
                if let Err(e) = sent {
                    ccx_log::warn!("pid={pid} codex handshake write failed: {e}");
                }
            }
            Some(Wait::Models) => {
                // The login's own default; none listed leaves the choice to Codex.
                let models = ccx_proto::codex::parse_model_list(&result);
                self.model = models.iter().find(|m| m.is_default).or(models.first()).map(|m| m.id.clone());
                let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = self.start_thread(sh, pid, id) {
                    ccx_log::warn!("pid={pid} codex thread start failed: {e}");
                }
            }
            Some(Wait::Thread) => {
                // The `thread/started` notification normally sets this first; the response is the fallback.
                if self.tr.thread_id.is_none() {
                    self.tr.thread_id = result["thread"]["id"].as_str().map(str::to_owned);
                }
                self.ready = true;
                let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = self.send(sh, pid, id, Some(Wait::Limits), &out::rate_limits(id)) {
                    ccx_log::warn!("pid={pid} codex rate-limit read failed: {e}");
                }
                for (text, images) in std::mem::take(&mut self.queued) {
                    if let Err(e) = self.start_turn(sh, pid, &text, &images) {
                        ccx_log::warn!("pid={pid} queued codex turn failed: {e}");
                        sh.busy.store(false, Ordering::SeqCst);
                    }
                }
            }
            Some(Wait::Limits) => {
                if let Some(limit) = ccx_proto::codex::rate_limits_result(&result) {
                    sh.queue.push(SessionEvent::Proto(Parsed { parent_tool_use_id: None, uuid: None, event: Event::RateLimit(limit) }));
                }
            }
            Some(Wait::Turn) | None => {}
        }
    }
}

/// One stdout line of `codex app-server`: translated into the same events the Claude stream makes.
fn on_codex_line(sh: &Shared, cx: &Mutex<CodexState>, pid: u32, ledger: Option<&PathBuf>, buf: &[u8]) {
    let line = String::from_utf8_lossy(buf);
    ccx_log::trace!("pid={pid} <- {}", ccx_log::clip(line.trim_end(), 300));
    let mut g = cx.lock().unwrap();
    let inbound = match g.tr.feed(&line) {
        Ok(None) => return,
        Ok(Some(i)) => i,
        Err(e) => {
            ccx_log::warn!("pid={pid} bad stdout line: {e}; head={}", ccx_log::clip(line.trim_end(), 200));
            sh.queue.push(SessionEvent::BadLine { head: line.chars().take(200).collect(), error: e.to_string() });
            return;
        }
    };
    if let Some(r) = inbound.response {
        g.on_response(sh, pid, r);
    }
    for p in inbound.events {
        match &p.event {
            Event::Init(i) => *sh.identity.lock().unwrap() = (i.session_id.clone(), i.model.clone()),
            Event::ControlRequest(ccx_proto::ControlRequest { request_id, kind: ccx_proto::ControlKind::CanUseTool(t) }) => {
                g.decisions.insert(request_id.clone(), t.permission_suggestions.clone());
                // An MCP tool approval is an elicitation: it is answered with `action`, not `decision`.
                if t.tool_name.starts_with("mcp__") {
                    g.elicitations.insert(request_id.clone());
                }
            }
            Event::ControlRequest(ccx_proto::ControlRequest { request_id, kind: ccx_proto::ControlKind::Other(m) }) if m == "mcpServer/elicitation/request" => {
                // A form we have no card for: cancel it so the turn is not left waiting.
                let line = serde_json::json!({"id": request_id.parse::<u64>().map_or_else(|_| serde_json::json!(request_id), |n| serde_json::json!(n)), "result": {"action": "cancel"}}).to_string();
                if let Err(e) = sh.write_raw(pid, &line) {
                    ccx_log::warn!("pid={pid} codex elicitation cancel failed: {e}");
                }
            }
            Event::Result(r) => {
                if let Some(path) = ledger {
                    let (session, model) = sh.identity.lock().unwrap().clone();
                    let turn = ccx_usage::Entry::Turn { ts: ccx_usage::now(), session, model, usage: crate::turn_usage(r) };
                    if let Err(err) = ccx_usage::append(path, &turn) {
                        ccx_log::warn!("ledger append failed path={} err={err}", path.display());
                    }
                }
            }
            _ => {}
        }
        let ended = matches!(p.event, Event::Result(_));
        sh.queue.push(SessionEvent::Proto(p));
        if ended {
            sh.busy.store(false, Ordering::SeqCst);
            // The windows moved during the turn: read them again so the meter is right while the session idles.
            let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
            if let Err(e) = g.send(sh, pid, id, Some(Wait::Limits), &ccx_proto::codex::out::rate_limits(id)) {
                ccx_log::warn!("pid={pid} codex rate-limit read failed: {e}");
            }
        }
    }
}

impl Shared {
    fn write_raw(&self, pid: u32, line: &str) -> std::io::Result<()> {
        ccx_log::trace!("pid={pid} -> {}", ccx_log::clip(line, 200));
        let mut g = self.stdin.lock().unwrap();
        let w = g.as_mut().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdin closed"))?;
        w.write_all(line.as_bytes())?;
        w.write_all(b"\n")?;
        w.flush()
    }
}

/// A reader thread. It hands its stream back, with the bytes of any unfinished line, so a detach can pass both on.
struct Reader<S> {
    thread: JoinHandle<(S, Vec<u8>)>,
    /// The stream's handle, for cancelling the read. The thread returns the stream, so it stays open until joined.
    handle: usize,
}

impl<S> Reader<S> {
    /// Cancel until the thread returns: a cancel only reaches a read already in progress.
    fn stop_both<T>(a: &Reader<S>, b: &Reader<T>) {
        while !(a.thread.is_finished() && b.thread.is_finished()) {
            for (done, handle) in [(a.thread.is_finished(), a.handle), (b.thread.is_finished(), b.handle)] {
                if !done {
                    ccx_proc::cancel_io(handle as RawHandle);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

pub struct Session {
    shared: Arc<Shared>,
    pid: u32,
    pub config: SessionConfig,
    stdout: Option<Reader<ChildStdout>>,
    stderr: Option<Reader<ChildStderr>>,
}

/// What travels with a process to the build that takes it over.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Carried {
    config: SessionConfig,
    busy: bool,
    next_id: u64,
    identity: (String, String),
    stderr_tail: Vec<String>,
    stdout_pending: Vec<u8>,
    stderr_pending: Vec<u8>,
    /// Absent from a build that did not name sessions.
    #[serde(default)]
    name: Option<String>,
}

/// A running `claude` that no thread is reading. Dropping it kills the process tree.
pub struct Detached {
    child: ChildProcess,
    carried: Carried,
}

/// A [`Detached`] as data for another process: its handle values are valid only there.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Exported {
    handles: ChildHandles,
    carried: Carried,
}

impl Detached {
    /// Duplicate the process, job and pipe handles into the process with handle `target`.
    pub fn export(&self, target: RawHandle) -> std::io::Result<Exported> {
        Ok(Exported { handles: self.child.duplicate_into(target)?, carried: self.carried.clone() })
    }

    /// # Safety
    /// `e` must have been exported to this process, and be imported once.
    pub unsafe fn import(e: Exported) -> Detached {
        Detached { child: unsafe { ChildProcess::adopt(e.handles) }, carried: e.carried }
    }

    /// The other process has taken over: close our handles and leave the tree running.
    pub fn release(self) {
        ccx_log::info!("pid={} released to another process", self.child.id());
        self.child.release();
    }
}

/// Split `r` into lines for `on_line` until end of file, or until `stop` is set and the read is cancelled; returns the
/// bytes of the unfinished line in the latter case.
fn read_lines(r: &mut impl Read, mut buf: Vec<u8>, stop: &AtomicBool, mut on_line: impl FnMut(&[u8])) -> Vec<u8> {
    let mut chunk = vec![0u8; 64 * 1024];
    let mut scanned = 0;
    loop {
        let mut start = 0;
        while let Some(nl) = buf[scanned..].iter().position(|b| *b == b'\n') {
            let end = scanned + nl + 1;
            on_line(&buf[start..end]);
            (start, scanned) = (end, end);
        }
        buf.drain(..start);
        scanned = buf.len();
        if stop.load(Ordering::SeqCst) {
            return buf;
        }
        match r.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) if stop.load(Ordering::SeqCst) => return buf,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    if !buf.is_empty() {
        on_line(&buf);
    }
    Vec::new()
}

/// A new session's shortened skill list, written to the ledger once, with its first result: a process that never
/// answers (a pre-warmed one left unused) saved nothing, and a resumed session already carries its list.
#[derive(Default)]
struct ShortList {
    skills: Vec<(String, u64)>,
    /// Bytes left out of this session's list: only skills the CLI says it has.
    bytes: u64,
}

impl ShortList {
    fn of(config: &SessionConfig, started: bool) -> Self {
        let record = !started && config.resume.is_none() && config.wsl_distro().is_none();
        ShortList { skills: if record { config.short_skills.clone() } else { Vec::new() }, bytes: 0 }
    }

    fn seen(&mut self, available: &[String]) {
        self.bytes = self.skills.iter().filter(|(n, _)| available.contains(n)).map(|(_, b)| b).sum();
    }

    /// The bytes to record, the first time only.
    fn take(&mut self) -> Option<u64> {
        let bytes = std::mem::take(&mut self.bytes);
        (bytes > 0).then(|| {
            self.skills.clear();
            bytes
        })
    }
}

/// Bytes of reply text one stdout line adds to a terse session's turn. A subagent's text does not count: it never
/// gets the appended prompt.
fn reply_bytes(p: &ccx_proto::Parsed) -> u64 {
    match &p.event {
        Event::Assistant(m) if p.parent_tool_use_id.is_none() => m.content.iter().map(|b| if let ccx_proto::ContentBlock::Text(t) = b { t.len() as u64 } else { 0 }).sum(),
        _ => 0,
    }
}

/// Record a tag change in the ledger (see `ccx_usage::tag_spans`).
fn append_tag(path: &std::path::Path, session: &str, tag: &str, on: bool) {
    let e = ccx_usage::Entry::Tag { ts: ccx_usage::now(), session: session.to_owned(), tag: tag.to_owned(), on };
    if let Err(err) = ccx_usage::append(path, &e) {
        ccx_log::warn!("ledger append failed path={} err={err}", path.display());
    }
}

fn on_stdout_line(sh: &Shared, pid: u32, ledger: Option<&PathBuf>, short: &mut ShortList, reply: Option<&mut u64>, buf: &[u8]) {
    let line = String::from_utf8_lossy(buf);
    match parse_line(&line) {
        Ok(None) => {}
        Ok(Some(p)) => {
            let mut terse = None;
            let terse_on = reply.is_some();
            if let Some(reply) = reply {
                *reply += reply_bytes(&p);
                if matches!(p.event, Event::Result(_)) {
                    terse = Some(std::mem::take(reply)).filter(|b| *b > 0);
                }
            }
            match &p.event {
                Event::Init(i) => {
                    let first = std::mem::replace(&mut *sh.identity.lock().unwrap(), (i.session_id.clone(), i.model.clone())).0 != i.session_id;
                    if let (true, Some(path)) = (first, ledger) {
                        if terse_on {
                            append_tag(path, &i.session_id, ccx_usage::TAG_TERSE, true);
                        }
                        if sh.rc_on.load(Ordering::SeqCst) {
                            append_tag(path, &i.session_id, ccx_usage::TAG_REMOTE, true);
                        }
                    }
                    short.seen(&i.skills);
                    // The CLI sends this at the start of every turn and at no other time. It is all that announces a
                    // turn started by an idle notice or a finished background task.
                    sh.busy.store(true, Ordering::SeqCst);
                }
                // A turn this host did not start: another session's message, or a Remote Control prompt.
                Event::CommandStarted => sh.busy.store(true, Ordering::SeqCst),
                Event::Result(r) => {
                    if let Some(path) = ledger {
                        let (session, model) = sh.identity.lock().unwrap().clone();
                        let list = short.take().map(|bytes| ccx_usage::Entry::SkillList { ts: ccx_usage::now(), session: session.clone(), bytes });
                        let terse = terse.map(|bytes| ccx_usage::Entry::Terse { ts: ccx_usage::now(), session: session.clone(), bytes });
                        let turn = ccx_usage::Entry::Turn { ts: ccx_usage::now(), session, model, usage: crate::turn_usage(r) };
                        for e in list.into_iter().chain(terse).chain([turn]) {
                            if let Err(err) = ccx_usage::append(path, &e) {
                                ccx_log::warn!("ledger append failed path={} err={err}", path.display());
                            }
                        }
                    }
                }
                _ => {}
            }
            // Not busy only once the result is queued: a host that reads "not busy" and then drains the queue gets it.
            let ended = matches!(p.event, Event::Result(_));
            sh.queue.push(SessionEvent::Proto(p));
            if ended {
                sh.busy.store(false, Ordering::SeqCst);
            }
        }
        Err(e) => {
            ccx_log::warn!("pid={pid} bad stdout line: {e}; head={}", ccx_log::clip(line.trim_end(), 200));
            sh.queue.push(SessionEvent::BadLine { head: line.chars().take(200).collect(), error: e.to_string() })
        }
    }
}

fn on_stderr_line(sh: &Shared, pid: u32, buf: &[u8]) {
    let line: String = String::from_utf8_lossy(buf).trim_end_matches(['\r', '\n']).chars().take(2000).collect();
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

impl Session {
    pub fn start(mut config: SessionConfig, queue: Arc<EventQueue>) -> std::io::Result<Session> {
        if let Some(why) = config.agent.unavailable() {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, why));
        }
        if config.agent == crate::agent::Agent::Codex && !config.codex_hooks.is_empty() && config.codex_trust.is_none() {
            // A hook Codex has not been told to trust never runs: look its hash up (one hidden no-turn process, cached),
            // and leave the hooks off if that fails.
            let probe = config.spec();
            config.codex_trust = crate::codex_hooks::trust_state(&probe, &config.cwd);
            if config.codex_trust.is_none() {
                ccx_log::warn!("codex hooks not trusted; starting without them");
                config.codex_hooks.clear();
            }
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            for p in crate::instructions::ensure_counterparts(Path::new(&home), &config.cwd, config.agent) {
                ccx_log::info!("made {} from the other agent's instructions", p.display());
            }
        }
        let child = match spawn_hidden(&config.spec()) {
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
        let shows_held = config.messaging == Some(true) && config.agent == crate::agent::Agent::Claude;
        let name = config.name.clone().filter(|_| shows_held);
        let carried = Carried { config, busy: false, next_id: 1, identity: Default::default(), stderr_tail: Vec::new(), stdout_pending: Vec::new(), stderr_pending: Vec::new(), name };
        let session = Session::adopt(Detached { child, carried }, queue)?;
        if let Some(cx) = &session.shared.codex {
            // The rest of the handshake (`initialized`, `thread/start`) follows the answer, on the reader thread.
            let mut g = cx.lock().unwrap();
            let id = session.shared.next_id.fetch_add(1, Ordering::SeqCst);
            let line = ccx_proto::codex::out::initialize(id, "ccx", env!("CARGO_PKG_VERSION"));
            g.send(&session.shared, session.pid, id, Some(Wait::Initialize), &line)?;
        }
        if shows_held {
            // Before any message can arrive, so a held one carries its preview and waits for an answer.
            let id = session.next_request_id("peer");
            if let Err(e) = session.write_line(&out::show_held_messages(&id)) {
                ccx_log::warn!("pid={} could not ask for held messages: {e}", session.pid);
            }
        }
        Ok(session)
    }

    /// Start reading a process that has no readers: a new one, or one taken over from a [`detach`](Session::detach).
    pub fn adopt(d: Detached, queue: Arc<EventQueue>) -> std::io::Result<Session> {
        let Detached { mut child, carried } = d;
        let Carried { config, busy, next_id, identity, stderr_tail, stdout_pending, stderr_pending, name } = carried;
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let pid = child.id();
        let shared = Arc::new(Shared {
            queue,
            stdin: Mutex::new(stdin),
            child: Mutex::new(Some(child)),
            busy: AtomicBool::new(busy),
            alive: AtomicBool::new(true),
            next_id: AtomicU64::new(next_id),
            stderr_tail: Mutex::new(stderr_tail),
            identity: Mutex::new(identity),
            stop: AtomicBool::new(false),
            name: Mutex::new(name),
            rc_on: AtomicBool::new(false),
            codex: (config.agent == crate::agent::Agent::Codex).then(|| Mutex::new(CodexState::new(&config))),
        });

        let (out_handle, err_handle) = (stdout.as_raw_handle() as usize, stderr.as_raw_handle() as usize);
        let sh = shared.clone();
        let ledger = config.ledger.clone();
        // An adopted process with a session id has had its first turn already.
        let mut short = ShortList::of(&config, !shared.identity.lock().unwrap().0.is_empty());
        let (terse, mut reply) = (config.terse, 0u64);
        let stdout = std::thread::Builder::new().name("ccx-stdout".into()).spawn(move || {
            let pending = read_lines(&mut stdout, stdout_pending, &sh.stop, |l| match &sh.codex {
                Some(cx) => on_codex_line(&sh, cx, pid, ledger.as_ref(), l),
                None => on_stdout_line(&sh, pid, ledger.as_ref(), &mut short, terse.then_some(&mut reply), l),
            });
            if sh.stop.load(Ordering::SeqCst) {
                return (stdout, pending);
            }
            // stdout closed: the process is exiting. Wait briefly for the code without holding the lock.
            let mut code = None;
            for _ in 0..100 {
                if let Some(st) = sh.child.lock().unwrap().as_mut().and_then(|c| c.try_wait().ok().flatten()) {
                    code = st.code();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            ccx_log::info!("pid={pid} exited code={code:?}");
            sh.alive.store(false, Ordering::SeqCst);
            sh.busy.store(false, Ordering::SeqCst);
            sh.queue.push(SessionEvent::Exited { code });
            (stdout, pending)
        })?;

        let sh = shared.clone();
        let stderr = std::thread::Builder::new().name("ccx-stderr".into()).spawn(move || {
            let pending = read_lines(&mut stderr, stderr_pending, &sh.stop, |l| on_stderr_line(&sh, pid, l));
            (stderr, pending)
        })?;

        let stdout = Some(Reader { thread: stdout, handle: out_handle });
        let stderr = Some(Reader { thread: stderr, handle: err_handle });
        Ok(Session { shared, pid, config, stdout, stderr })
    }

    /// Stop reading without touching the process, so it can be [`adopt`](Session::adopt)ed again (here or, through
    /// [`Detached::export`], in another process). Everything read so far is in the queue. `None` when the process has
    /// already ended; the session is closed as usual then.
    pub fn detach(mut self) -> Option<Detached> {
        // A Codex session's connection state (thread, turn, queued texts) is not carried over yet.
        if !self.is_alive() || self.shared.codex.is_some() {
            return None;
        }
        let (out, err) = (self.stdout.take()?, self.stderr.take()?);
        self.shared.stop.store(true, Ordering::SeqCst);
        Reader::stop_both(&out, &err);
        let ((stdout, stdout_pending), (stderr, stderr_pending)) = (out.thread.join().ok()?, err.thread.join().ok()?);
        if !self.is_alive() {
            return None;
        }
        let mut child = self.shared.child.lock().unwrap().take()?;
        child.stdin = self.shared.stdin.lock().unwrap().take();
        child.stdout = Some(stdout);
        child.stderr = Some(stderr);
        let carried = Carried {
            config: self.config.clone(),
            busy: self.is_busy(),
            next_id: self.shared.next_id.load(Ordering::SeqCst),
            identity: self.shared.identity.lock().unwrap().clone(),
            stderr_tail: self.stderr_tail(),
            stdout_pending,
            stderr_pending,
            name: self.shared.name.lock().unwrap().clone(),
        };
        Some(Detached { child, carried })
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

    /// One Claude stream-json line. A Codex session ignores these (it has its own methods above the protocol layer):
    /// the control requests below are Claude's and `codex app-server` would answer them with errors.
    fn write_line(&self, line: &str) -> std::io::Result<()> {
        if self.shared.codex.is_some() {
            ccx_log::trace!("pid={} dropped a Claude-only line: {}", self.pid, ccx_log::clip(line, 80));
            return Ok(());
        }
        self.shared.write_raw(self.pid, line)
    }

    pub fn send_user_text(&self, text: &str) -> std::io::Result<()> {
        self.shared.busy.store(true, Ordering::SeqCst);
        let sent = match &self.shared.codex {
            Some(cx) => self.codex_turn(cx, text, &[]),
            None => self.write_line(&out::user_message(text)),
        };
        sent.inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
    }

    /// A Codex turn now, or queued until the thread is ready.
    fn codex_turn(&self, cx: &Mutex<CodexState>, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        let mut g = cx.lock().unwrap();
        if g.ready {
            g.start_turn(&self.shared, self.pid, text, images)
        } else {
            g.queued.push((text.to_owned(), images.to_vec()));
            Ok(())
        }
    }

    /// A user turn with images (`(media_type, base64)` pairs) in front of the text. Codex gets them as data URLs.
    pub fn send_user_with_images(&self, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        if let Some(cx) = &self.shared.codex {
            self.shared.busy.store(true, Ordering::SeqCst);
            return self.codex_turn(cx, text, images).inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst));
        }
        self.shared.busy.store(true, Ordering::SeqCst);
        self.write_line(&out::user_message_with_images(text, images)).inspect_err(|_| self.shared.busy.store(false, Ordering::SeqCst))
    }

    /// Add `text` to the turn in progress without ending it (`turn/steer`). Returns `false` when there is nothing to
    /// steer (Claude, or no Codex turn running): the caller sends a normal turn instead. A refused steer only adds a
    /// status line; the turn goes on.
    pub fn steer_text(&self, text: &str) -> std::io::Result<bool> {
        let Some(cx) = &self.shared.codex else { return Ok(false) };
        let mut g = cx.lock().unwrap();
        let (Some(thread), Some(turn)) = (g.tr.thread_id.clone(), g.tr.turn_id.clone()) else { return Ok(false) };
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        g.send(&self.shared, self.pid, id, None, &ccx_proto::codex::out::turn_steer(id, &thread, &turn, text))?;
        Ok(true)
    }

    pub fn interrupt(&self) -> std::io::Result<()> {
        ccx_log::info!("pid={} interrupt", self.pid);
        if let Some(cx) = &self.shared.codex {
            let mut g = cx.lock().unwrap();
            // No turn in progress (or its start not announced yet): nothing to interrupt.
            let (Some(thread), Some(turn)) = (g.tr.thread_id.clone(), g.tr.turn_id.clone()) else { return Ok(()) };
            let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
            return g.send(&self.shared, self.pid, id, None, &ccx_proto::codex::out::interrupt(id, &thread, &turn));
        }
        self.write_line(&out::interrupt(&self.next_request_id("int")))
    }

    /// Answer a Codex approval request. `false`: decline, so the turn goes on and the model sees the refusal.
    fn codex_decide(&self, cx: &Mutex<CodexState>, request_id: &str, allow: bool, for_session: bool) -> std::io::Result<()> {
        use ccx_proto::codex::out as cout;
        let (available, elicitation) = {
            let mut g = cx.lock().unwrap();
            (g.decisions.remove(request_id).unwrap_or_default(), g.elicitations.remove(request_id))
        };
        if elicitation {
            return self.shared.write_raw(self.pid, &cout::elicitation_response(request_id, allow, for_session && available.iter().any(|d| d == "acceptForSession")));
        }
        self.shared.write_raw(self.pid, &cout::approval_response(request_id, cout::decision(allow, for_session, &available)))
    }

    /// Move one running Bash call to the background (V4.2). The call returns its tool result immediately.
    pub fn background_tool(&self, tool_use_id: &str) -> std::io::Result<()> {
        ccx_log::info!("pid={} background tool {tool_use_id}", self.pid);
        self.write_line(&out::background_tasks(&self.next_request_id("bg"), Some(tool_use_id)))
    }

    /// Stop one running background task. The CLI then lists the tasks that are left (`Event::BackgroundTasks`); a
    /// refusal shows in the transcript.
    pub fn stop_task(&self, task_id: &str) -> std::io::Result<()> {
        ccx_log::info!("pid={} stop task {task_id}", self.pid);
        self.write_line(&out::stop_task(&self.next_request_id("stop"), task_id))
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

    /// Ask for the MCP servers' status. The transcript keeps the answer (`Transcript::mcp_servers`).
    pub fn request_mcp_status(&self) -> std::io::Result<()> {
        self.write_line(&out::mcp_status(&self.next_request_id("mcp")))
    }

    /// Disconnect or reconnect one MCP server, then ask for the new status and `/context` breakdown (the CLI answers in
    /// order, so both already reflect the change). A refusal shows in the transcript.
    pub fn set_mcp_server(&self, server: &str, enabled: bool) -> std::io::Result<()> {
        ccx_log::info!("pid={} mcp server {server} -> {enabled}", self.pid);
        self.write_line(&out::mcp_toggle(&self.next_request_id("mcp"), server, enabled))?;
        self.request_mcp_status()?;
        self.request_context_usage()
    }

    /// Ask the CLI to generate (and save) the session's name from `description`, normally the first prompt. The answer
    /// arrives as an `Event::ControlResponse` carrying `title`.
    pub fn generate_title(&self, description: &str) -> std::io::Result<()> {
        if let Some(cx) = &self.shared.codex {
            // Codex names no thread itself: take a short title from the prompt, show it and save it as the thread's name.
            let title = ccx_proto::codex::tidy_title(description);
            let mut g = cx.lock().unwrap();
            let Some(thread) = g.tr.thread_id.clone() else { return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "no Codex thread yet")) };
            if title.is_empty() {
                return Ok(());
            }
            let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
            g.send(&self.shared, self.pid, id, None, &ccx_proto::codex::out::thread_name_set(id, &thread, &title))?;
            self.shared.queue.push(SessionEvent::Proto(Parsed { parent_tool_use_id: None, uuid: None, event: Event::ControlResponse { request_id: "thread-name".into(), success: true, response: serde_json::json!({"title": title}) } }));
            return Ok(());
        }
        let description: String = description.chars().take(1000).collect();
        self.write_line(&out::generate_session_title(&self.next_request_id("title"), &description, true))
    }

    /// Deliver or drop a held message from another session. Only for the person's own press.
    pub fn decide_held(&self, hold_id: &str, deliver: bool) -> std::io::Result<()> {
        ccx_log::info!("pid={} held message -> {}", self.pid, if deliver { "deliver" } else { "drop" });
        self.write_line(&out::decide_held_peer_message(&self.next_request_id("peer"), hold_id, deliver))
    }

    /// Give other sessions a name to call this one by. Does nothing unless messaging is on and the name changed.
    pub fn set_peer_name(&self, name: &str) {
        if self.config.messaging != Some(true) {
            return;
        }
        let mut current = self.shared.name.lock().unwrap();
        if current.as_deref() != Some(name) && self.write_line(&out::rename_session(&self.next_request_id("name"), name)).is_ok() {
            *current = Some(name.to_owned());
        }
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
        self.shared.rc_on.store(enabled, Ordering::SeqCst);
        let session = self.shared.identity.lock().unwrap().0.clone();
        // Before the first `init` there is no id yet: that event writes the tag.
        if let (Some(path), false) = (&self.config.ledger, session.is_empty()) {
            append_tag(path, &session, ccx_usage::TAG_REMOTE, enabled);
        }
        Ok(id)
    }

    /// Turn fast mode on or off live. The answer arrives as an `Event::ControlResponse`.
    pub fn set_fast_mode(&self, on: bool) -> std::io::Result<()> {
        self.write_line(&out::set_fast_mode(&self.next_request_id("fast"), on))
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) -> std::io::Result<()> {
        if let Some(cx) = &self.shared.codex {
            // Codex takes the policy with the next `turn/start`, so a change is remembered until then.
            let mut g = cx.lock().unwrap();
            let policy = SessionConfig { permission_mode: mode, ..SessionConfig::new("", "") }.codex_policy();
            if policy != g.policy {
                g.policy = policy;
                g.policy_dirty = true;
            }
            return Ok(());
        }
        self.write_line(&out::set_permission_mode(&self.next_request_id("mode"), mode.as_str()))
    }

    pub fn allow_tool(&self, request_id: &str, original_input: &serde_json::Value) -> std::io::Result<()> {
        if let Some(cx) = &self.shared.codex {
            return self.codex_decide(cx, request_id, true, false);
        }
        self.write_line(&out::permission_allow(request_id, original_input))
    }

    /// Allow and apply the CLI's own permission suggestions ("allow for this session"). The suggestions are forwarded
    /// untouched; callers pass them through [`crate::transcript::usable_suggestions`] first.
    pub fn allow_tool_for_session(&self, request_id: &str, original_input: &serde_json::Value, suggestions: &[serde_json::Value]) -> std::io::Result<()> {
        if let Some(cx) = &self.shared.codex {
            return self.codex_decide(cx, request_id, true, true);
        }
        self.write_line(&out::permission_allow_with(request_id, original_input, suggestions))
    }

    pub fn deny_tool(&self, request_id: &str, message: &str) -> std::io::Result<()> {
        if let Some(cx) = &self.shared.codex {
            return self.codex_decide(cx, request_id, false, false);
        }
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
        if let Some(c) = shared.child.lock().unwrap().as_mut() {
            c.kill_tree();
        }
        shared.stdin.lock().unwrap().take();
    }
}

impl Drop for Session {
    /// Runs on the UI thread when a session is closed, so the kill and the wait for the process happen off it.
    fn drop(&mut self) {
        if self.shared.child.lock().unwrap().is_none() {
            return; // detached: nothing of ours to stop
        }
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
    use crate::agent::Agent;

    #[test]
    fn codex_offers_three_distinct_policies_and_folds_auto_into_workspace_write() {
        let modes = PermissionMode::modes_for(Agent::Codex);
        let policies: Vec<_> = modes.iter().map(|m| SessionConfig { permission_mode: *m, ..SessionConfig::new("", "") }.codex_policy()).collect();
        assert_eq!(policies.len(), 3);
        assert!(policies.iter().enumerate().all(|(i, p)| policies.iter().skip(i + 1).all(|q| p != q)));
        assert_eq!(PermissionMode::Auto.effective_for(Agent::Codex), PermissionMode::AcceptEdits);
        assert_eq!(PermissionMode::Auto.label_for(Agent::Codex), "Workspace write");
        assert_eq!(PermissionMode::Plan.label_for(Agent::Codex), "Read-only");
        assert_eq!(PermissionMode::modes_for(Agent::Claude), &PermissionMode::ALL);
        assert_eq!(PermissionMode::Auto.label_for(Agent::Claude), "Auto mode");
    }

    #[test]
    fn a_short_skill_list_and_no_connectors_go_into_the_one_settings_object() {
        let mut c = SessionConfig::new("claude", "C:/p");
        c.short_skills = vec![("schedule".into(), 451), ("anthropic-skills:xlsx".into(), 948)];
        c.no_connectors = true;
        let a: Vec<String> = c.args().iter().map(|x| x.to_string_lossy().into_owned()).collect();
        assert_eq!(a.iter().filter(|x| *x == "--settings").count(), 1);
        let v: serde_json::Value = serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1]).unwrap();
        assert_eq!(v["skillOverrides"], serde_json::json!({ "schedule": "name-only", "anthropic-skills:xlsx": "name-only" }));
        assert_eq!(v["disableClaudeAiConnectors"], true);
    }

    #[test]
    fn the_short_list_is_recorded_once_and_only_for_a_new_session() {
        let mut c = SessionConfig::new("claude", "C:/p");
        c.short_skills = vec![("schedule".into(), 451), ("simplify".into(), 176)];
        let mut s = ShortList::of(&c, false);
        assert_eq!(s.take(), None, "nothing before the CLI says which skills it has");
        s.seen(&["schedule".to_owned(), "other".to_owned()]);
        assert_eq!(s.take(), Some(451), "only skills the session has");
        s.seen(&["schedule".to_owned()]);
        assert_eq!(s.take(), None, "the second turn records nothing");
        for mut s in [ShortList::of(&c, true), ShortList::of(&{ let mut r = c.clone(); r.resume = Some("id".into()); r }, false)] {
            s.seen(&["schedule".to_owned()]);
            assert_eq!(s.take(), None);
        }
    }

    #[test]
    fn reply_text_counts_and_subagent_text_and_tool_calls_do_not() {
        let line = |parent: &str| parse_line(&format!(r#"{{"type":"assistant","message":{{"id":"m","model":"x","content":[{{"type":"text","text":"done"}},{{"type":"tool_use","id":"t","name":"Read","input":{{}}}}]}},"parent_tool_use_id":{parent}}}"#)).unwrap().unwrap();
        assert_eq!(reply_bytes(&line("null")), 4);
        assert_eq!(reply_bytes(&line("\"tu\"")), 0);
    }

    #[test]
    fn messaging_on_replays_and_names_the_session_and_off_refuses_messages() {
        let mut c = SessionConfig::new("claude", ".");
        c.name = Some("Fix the queue".into());
        let plain = c.args();
        assert!(!plain.iter().any(|a| a == "--name" || a == "--replay-user-messages" || a == "--settings"));
        c.messaging = Some(true);
        let on = c.args();
        assert!(on.iter().any(|a| a == "--replay-user-messages"));
        assert_eq!(on[on.iter().position(|a| a == "--name").unwrap() + 1], "Fix the queue");
        c.messaging = Some(false);
        let off = c.args();
        assert!(!off.iter().any(|a| a == "--name" || a == "--replay-user-messages"));
        assert_eq!(off[off.iter().position(|a| a == "--settings").unwrap() + 1], r#"{"crossSessionInbound":"refuse"}"#);
    }

    #[test]
    fn codex_gets_the_mcp_servers_as_config_overrides_and_nothing_else_changes() {
        let mut c = SessionConfig::new("codex", "C:/x");
        c.agent = crate::agent::Agent::Codex;
        assert_eq!(c.args(), ["app-server"]);
        c.mcp_config = Some(r#"{"mcpServers":{"ccx-peers":{"type":"stdio","command":"C:\\a b\\ccx.exe","args":["mcp","peers"],"env":{"CCX_MCP_PORT":"4242","CCX_MCP_SECRET":"t.1"}},"bad name":{"command":"x"}}}"#.into());
        let a = c.args();
        assert_eq!(a.len(), 3);
        assert_eq!((a[0].to_str(), a[1].to_str()), (Some("app-server"), Some("-c")));
        assert_eq!(a[2].to_str().unwrap(), r#"mcp_servers.ccx-peers={ command = "C:\\a b\\ccx.exe", args = ["mcp", "peers"], env = { "CCX_MCP_PORT" = "4242", "CCX_MCP_SECRET" = "t.1" } }"#);
    }

    #[test]
    fn codex_hooks_ride_with_their_trust_override_or_not_at_all() {
        let mut c = SessionConfig::new("codex", "C:/x");
        c.agent = crate::agent::Agent::Codex;
        c.codex_trust = Some("hooks.state={ }".into());
        assert_eq!(c.args(), ["app-server"], "trust alone adds nothing");
        c.codex_hooks = vec![("PreToolUse".into(), serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "x" }] }))];
        let a = c.args();
        assert_eq!((a.len(), a[1].to_str(), a[3].to_str(), a[4].to_str(), a.get(5).and_then(|x| x.to_str())), (5, Some("-c"), Some("-c"), Some("hooks.state={ }"), None));
        assert!(a[2].to_str().unwrap().starts_with("hooks.PreToolUse=[{"));
    }

    #[test]
    fn mcp_config_is_passed_once_and_never_into_a_wsl_distro() {
        let mut c = SessionConfig::new("claude", ".");
        assert!(!c.args().iter().any(|a| a == "--mcp-config"));
        c.mcp_config = Some(r#"{"mcpServers":{}}"#.into());
        let a = c.args();
        assert_eq!(a.iter().filter(|x| *x == "--mcp-config").count(), 1);
        assert_eq!(a[a.iter().position(|x| x == "--mcp-config").unwrap() + 1], r#"{"mcpServers":{}}"#);
        assert!(!a.iter().any(|x| x == "--strict-mcp-config"), "the user's own servers stay");
        let mut w = SessionConfig::new("claude", r"\\wsl.localhost\Ubuntu\home\a");
        w.mcp_config = c.mcp_config.clone();
        assert!(!w.args().iter().any(|a| a == "--mcp-config"));
    }

    #[test]
    fn worktree_flag_only_on_fresh_sessions() {
        let mut c = SessionConfig::new("claude", ".");
        let has = |c: &SessionConfig| c.args().iter().any(|a| a == "--worktree");
        assert!(!has(&c));
        c.worktree = true;
        assert!(has(&c));
        let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let v: serde_json::Value = serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1]).unwrap();
        assert_eq!(v["worktree"]["baseRef"], "head", "the copy has the commits not pushed yet");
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
    fn extra_hook_groups_append_to_their_events() {
        let mut c = SessionConfig::new("claude", ".");
        c.bash_hook = Some("pre".into());
        let g = |m: &str, cmd: &str| serde_json::json!({ "matcher": m, "hooks": [{ "type": "command", "command": cmd, "if": "Bash(cargo *)" }] });
        c.hooks = vec![("PreToolUse".into(), g("Bash", "lock")), ("PostToolUse".into(), g("Bash", "unlock")), ("PostToolUse".into(), g("Edit", "rec"))];
        let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let v: serde_json::Value = serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1]).unwrap();
        let pre = v["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!((pre.len(), pre[0]["hooks"][0]["command"].as_str(), pre[1]["hooks"][0]["command"].as_str()), (2, Some("pre"), Some("lock")));
        assert_eq!(pre[1]["hooks"][0]["if"], "Bash(cargo *)");
        assert_eq!(v["hooks"]["PostToolUse"].as_array().unwrap().len(), 2);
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
        c.hooks = vec![("PostToolUse".into(), serde_json::json!({ "matcher": "Edit", "hooks": [] }))];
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

    fn strings(s: &SpawnSpec) -> Vec<String> {
        s.args.iter().map(|x| x.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_pinned_session_runs_through_cswap_with_the_same_claude_args() {
        let mut c = SessionConfig::new(r"C:\tools\claude.exe", r"C:\proj");
        c.ultracode = true;
        let plain = c.spec();
        c.pin = Some(Pin { cswap: r"C:\bin\cswap.exe".into(), account: 2 });
        let s = c.spec();
        assert_eq!(s.program, std::path::PathBuf::from(r"C:\bin\cswap.exe"));
        let a = strings(&s);
        assert_eq!(&a[..5], ["run", "2", "--require-session", "--share-history", "--"]);
        assert_eq!(a[5..], strings(&plain)[..], "claude's arguments pass through unchanged");
        assert_eq!(s.cwd, plain.cwd);
        assert!(!a.contains(&"--dangerously-skip-permissions".to_owned()));
    }

    #[test]
    fn an_unpinned_spec_is_unchanged_and_wsl_ignores_the_pin() {
        let c = SessionConfig::new(r"C:\tools\claude.exe", r"C:\proj");
        assert!(c.pin.is_none() && c.effective_pin().is_none());
        let mut w = SessionConfig::new(r"C:\tools\claude.exe", r"\\wsl.localhost\Ubuntu\home\me\proj");
        w.pin = Some(Pin { cswap: "cswap".into(), account: 2 });
        assert!(w.effective_pin().is_none());
        let s = w.spec();
        assert_eq!(s.program, std::path::PathBuf::from("wsl.exe"));
        assert!(!strings(&s).iter().any(|x| x == "--require-session"));
    }
}
