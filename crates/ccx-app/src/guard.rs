//! Conflict guard (docs/design/sessions.md#conflict-guard): tell a session about another session's uncommitted work
//! before it collides with it. `ccx hook guard` runs as three hooks, all in the inline `--settings`:
//!
//! * **PostToolUse on `Edit|Write|MultiEdit|NotebookEdit`:** append `(session, file)` to the edit ledger
//!   (`%APPDATA%\ccx\guard\edits.jsonl`), with the file's content before and after (`guard_snap.rs`) for
//!   `ccx commit-mine` (`commit_mine.rs`).
//! * **PreToolUse on the same tools:** if other sessions edited the file, it still has uncommitted changes, and they
//!   came after its last commit, add one line of context (who, how long ago, the name to message). Once per file per
//!   session. The edit goes ahead; nothing is refused.
//! * **PreToolUse on `Bash`, only for `git add` and `git commit`** (the hook's `if` filter, so no process starts for
//!   other commands): work out which files the command would stage or commit. Files only another session changed that
//!   the command sweeps in unasked (`-a`, `.`, a folder, a glob, what is already staged) are refused once with their
//!   names; any retry that takes the same files goes through, however it is worded (the user may want them). A file the
//!   command names itself, one both sessions changed, and one rewritten since the other session's last recorded edit
//!   (a generator or build: the edit's stored result no longer matches the disk) get a warning, never a refusal.
//! * **PostToolUseFailure on `Bash` or `PowerShell`, only for builds and tests** (the hook picks them out): name the other
//!   sessions with uncommitted edits in the checkout, and their files, so the failure is not debugged as this
//!   session's own. Said again only when that set changes.
//!
//! Edits made through Bash or PowerShell reach the ledger through `guard_bash.rs` when they can be told apart; sessions
//! started outside ccx are not in it, and the guard then says nothing. Any
//! failure prints nothing, so the call goes ahead as without ccx. Every run appends its in-process time and outcome to
//! `guard\log.jsonl`, for the cost side of the measurement in docs/findings/measurements.md.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub const MARKER: &str = "[ccx guard]";
/// Tools whose file edits the ledger records.
pub const EDIT_TOOLS: &str = "Edit|Write|MultiEdit|NotebookEdit";
/// Outside a git repository "uncommitted" means nothing, so only this recent an edit counts.
const NO_REPO_WINDOW: u64 = 3600;
/// The ledger is rewritten with only this much history once it grows past `PRUNE_BYTES`.
const KEEP_SECS: u64 = 7 * 24 * 3600;
const PRUNE_BYTES: u64 = 1 << 20;
/// More candidate files than this in one commit and the guard stays silent rather than run git per file.
const MAX_FILES: usize = 200;

pub fn now() -> u64 {
    ccx_usage::now()
}

// ---------------------------------------------------------------------------------------------------------------
// Paths

/// A comparable key for a file path: absolute, forward slashes, `.`/`..` resolved, lower case (Windows paths are
/// case-insensitive). Git Bash's `/c/x` becomes `c:/x`.
pub fn key(p: &str) -> String {
    clean(p).to_lowercase()
}

/// [`key`] without the lower-casing: the path as git should see it.
fn clean(p: &str) -> String {
    let mut s = p.trim().replace('\\', "/");
    if let Some(r) = s.strip_prefix("//?/") {
        s = r.to_owned();
    }
    let b = s.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
        s = format!("{}:{}", &s[1..2], &s[2..]);
    } else if b.len() == 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() {
        s = format!("{}:/", &s[1..2]);
    }
    let mut out: Vec<&str> = Vec::new();
    let (prefix, rest) = match s.find(':') {
        Some(1) => (s[..2].to_owned(), &s[2..]),
        _ => (String::new(), s.as_str()),
    };
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    format!("{prefix}/{}", out.join("/"))
}

/// `p` made absolute against `cwd`, Git Bash style `/c/...` accepted.
pub(crate) fn absolute(cwd: &Path, p: &str) -> PathBuf {
    let k = key(p);
    let looks_abs = k.as_bytes().get(1) == Some(&b':') || p.starts_with("\\\\") || p.starts_with("//");
    if looks_abs {
        // Keep the original spelling (git wants the real case), only the Git Bash drive form is rewritten.
        let s = p.replace('\\', "/");
        let b = s.as_bytes();
        if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b'/' {
            return PathBuf::from(format!("{}:{}", &s[1..2], &s[2..]));
        }
        PathBuf::from(p)
    } else {
        cwd.join(p)
    }
}

/// The folder holding `.git` (a directory, or a file in a worktree) at or above `p`.
pub(crate) fn repo_root(p: &Path) -> Option<PathBuf> {
    p.ancestors().find(|a| !a.as_os_str().is_empty() && a.join(".git").exists()).map(Path::to_path_buf)
}

/// `path` relative to `root`, with forward slashes, in `path`'s own spelling. `None` if it is not under `root`.
fn rel(root: &Path, path: &Path) -> Option<String> {
    let (kr, kp) = (key(&root.to_string_lossy()), key(&path.to_string_lossy()));
    let tail = kp.strip_prefix(kr.trim_end_matches('/'))?;
    if !(tail.is_empty() || tail.starts_with('/')) {
        return None;
    }
    let full = clean(&path.to_string_lossy());
    // Same length unless lower-casing changed it (non-ASCII); then fall back to the lower-case key.
    let r = if full.len() == kp.len() && full.is_char_boundary(full.len() - tail.len()) { full[full.len() - tail.len()..].to_owned() } else { tail.to_owned() };
    Some(r.trim_start_matches('/').to_owned())
}

// ---------------------------------------------------------------------------------------------------------------
// Store

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The session edited the file.
    Edit,
    /// The session was warned about the file.
    Warned,
    /// A command was refused once; `path` holds its key.
    Denied,
    /// `ccx commit-mine` committed this session's part of the file and left others' changes: its earlier edits are in,
    /// and the commit is not one that settles theirs.
    Committed,
    /// Git showed the file matching its last commit while other sessions had edits of it on record: those were
    /// committed or undone, and every edit before this record is settled. Without it, an edit that dirties the file
    /// again revived them, and the guard named a session whose changes were long gone (seen 2026-12-11).
    Clean,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rec {
    pub ts: u64,
    pub sid: String,
    pub kind: Kind,
    pub path: String,
    /// An edit's stored content before and after (`guard_snap`), when it was kept.
    pub snap: Option<(String, String)>,
    /// The commit a `Committed` record made.
    pub commit: Option<String>,
}

impl Rec {
    pub fn new(ts: u64, sid: &str, kind: Kind, path: String) -> Rec {
        Rec { ts, sid: sid.to_owned(), kind, path, snap: None, commit: None }
    }
    fn line(&self) -> String {
        let k = match self.kind {
            Kind::Edit => "e",
            Kind::Warned => "w",
            Kind::Denied => "d",
            Kind::Committed => "c",
            Kind::Clean => "n",
        };
        let mut v = json!({ "t": self.ts, "s": self.sid, "k": k, "p": self.path });
        if let Some((b, a)) = &self.snap {
            v["b"] = b.as_str().into();
            v["a"] = a.as_str().into();
        }
        if let Some(c) = &self.commit {
            v["h"] = c.as_str().into();
        }
        v.to_string()
    }
    fn parse(l: &str) -> Option<Rec> {
        let v: Value = serde_json::from_str(l.trim()).ok()?;
        let kind = match v["k"].as_str()? {
            "e" => Kind::Edit,
            "w" => Kind::Warned,
            "d" => Kind::Denied,
            "c" => Kind::Committed,
            "n" => Kind::Clean,
            _ => return None,
        };
        let snap = v["b"].as_str().zip(v["a"].as_str()).map(|(b, a)| (b.to_owned(), a.to_owned()));
        Some(Rec { ts: v["t"].as_u64()?, sid: v["s"].as_str()?.to_owned(), kind, path: v["p"].as_str()?.to_owned(), snap, commit: v["h"].as_str().map(str::to_owned) })
    }
}

/// What other sessions know about this one: written by the app (`publish_peers`), read by hooks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Peer {
    /// The name other sessions message it by, once it has a title.
    pub name: Option<String>,
    /// A ChatGPT (Codex) session: it has no `SendMessage` and is reached through ccx's `send_message` tool.
    pub codex: bool,
}

pub struct Store {
    dir: PathBuf,
    /// Sessions can message each other, so a line about another session's work may also say to wait for it.
    wait_advice: bool,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Store {
        Store { dir: dir.into(), wait_advice: false }
    }
    /// `%APPDATA%\ccx\guard`.
    pub fn default_dir() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("guard"))
    }
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }
    fn edits(&self) -> PathBuf {
        self.dir.join("edits.jsonl")
    }
    fn peers_file(&self) -> PathBuf {
        self.dir.join("peers.json")
    }
    pub fn log_file(&self) -> PathBuf {
        self.dir.join("log.jsonl")
    }

    /// One short append; concurrent hooks each write whole lines.
    pub fn add(&self, r: &Rec) {
        let _ = std::fs::create_dir_all(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.edits()) {
            let _ = f.write_all(format!("{}\n", r.line()).as_bytes());
        }
    }

    pub fn records(&self) -> Vec<Rec> {
        std::fs::read_to_string(self.edits()).map(|t| t.lines().filter_map(Rec::parse).collect()).unwrap_or_default()
    }

    /// Drop week-old lines once the file passes 1 MB. A line another hook appends during the rewrite can be lost,
    /// which at worst means one missed warning.
    pub fn prune(&self, now: u64) {
        let p = self.edits();
        if std::fs::metadata(&p).map_or(true, |m| m.len() < PRUNE_BYTES) {
            return;
        }
        let keep: String = self.records().into_iter().filter(|r| r.ts + KEEP_SECS >= now).map(|r| r.line() + "\n").collect();
        let tmp = self.dir.join(format!("edits.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, keep).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }

    /// Live sessions of the running ccx (session id to peer). Empty when the ccx that wrote the file has exited.
    pub fn peers(&self) -> HashMap<String, Peer> {
        let Some(v) = std::fs::read_to_string(self.peers_file()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return HashMap::new() };
        if !v["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).is_some_and(ccx_proc::is_alive) {
            return HashMap::new();
        }
        v["sessions"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), Peer { name: v["name"].as_str().map(str::to_owned), codex: v["agent"] == "codex" })).collect()).unwrap_or_default()
    }

    /// Written by the app whenever the set of live sessions or their names change. Atomic (temp file and rename).
    pub fn publish_peers(&self, peers: &BTreeMap<String, Peer>) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let m: serde_json::Map<String, Value> = peers.iter().map(|(k, p)| (k.clone(), json!({ "name": p.name, "agent": if p.codex { "codex" } else { "claude" } }))).collect();
        let tmp = self.dir.join(format!("peers.{}.tmp", std::process::id()));
        std::fs::write(&tmp, json!({ "pid": std::process::id(), "sessions": m }).to_string())?;
        std::fs::rename(&tmp, self.peers_file())
    }

    /// The cost log: one line per hook run.
    pub fn log(&self, sid: &str, hook: &str, outcome: &str, started: Instant, chars: usize) {
        self.log_tool(sid, hook, outcome, started, chars, None);
    }

    /// [`Store::log`], naming the tool the hook ran for (`"tool"`).
    pub fn log_tool(&self, sid: &str, hook: &str, outcome: &str, started: Instant, chars: usize, tool: Option<&str>) {
        self.log_tool_agent(sid, hook, outcome, started, chars, tool, None);
    }

    /// [`Store::log_tool`], with an agent tag for per-agent measurement.
    pub fn log_tool_agent(&self, sid: &str, hook: &str, outcome: &str, started: Instant, chars: usize, tool: Option<&str>, agent: Option<&str>) {
        let _ = std::fs::create_dir_all(&self.dir);
        let mut line = json!({ "t": now(), "s": sid, "h": hook, "o": outcome, "us": started.elapsed().as_micros() as u64, "c": chars });
        if let Some(t) = tool {
            line["tool"] = t.into();
        }
        if let Some(a) = agent {
            line["agent"] = a.into();
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.log_file()) {
            let _ = f.write_all(format!("{line}\n").as_bytes());
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Git

/// `true` if git reports changes (staged, unstaged or untracked) for `rel`. A git failure counts as clean.
fn dirty(root: &Path, rel: &str) -> bool {
    ccx_git::run(root, &["status", "--porcelain", "-z", "--untracked-files=normal", "--", rel]).is_ok_and(|o| o.ok && !o.stdout.trim_matches('\0').trim().is_empty())
}

/// Commit time (seconds) of the last commit that settled `rel`: the last one touching it that was not a
/// `commit-mine` of one session's part. 0 if there is none or git fails.
pub(crate) fn settled(root: &Path, rel: &str, path_key: &str, recs: &[Rec]) -> u64 {
    let partial: BTreeSet<&str> = recs.iter().filter(|r| r.kind == Kind::Committed && r.path == path_key).filter_map(|r| r.commit.as_deref()).collect();
    let n = format!("-{}", partial.len() + 1);
    let Ok(o) = ccx_git::run(root, &["log", &n, "--format=%H %ct", "--", rel]) else { return 0 };
    if !o.ok {
        return 0;
    }
    o.stdout.lines().filter_map(|l| l.split_once(' ')).find(|(h, _)| !partial.contains(h)).and_then(|(_, t)| t.trim().parse().ok()).unwrap_or(0)
}

/// The edits of `path_key` that no `commit-mine` of their session has taken, in ledger order.
pub(crate) fn pending<'a>(recs: &'a [Rec], path_key: &str) -> Vec<&'a Rec> {
    let mut out: Vec<&Rec> = Vec::new();
    for r in recs.iter().filter(|r| r.path == path_key) {
        match r.kind {
            Kind::Edit => out.push(r),
            Kind::Committed => out.retain(|e| e.sid != r.sid),
            // Only earlier seconds: an edit in the same second may have come after git looked.
            Kind::Clean => out.retain(|e| e.ts >= r.ts),
            Kind::Warned | Kind::Denied => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// Who else

/// Another session's claim on a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Other {
    pub sid: String,
    /// Its last edit of the file.
    pub ts: u64,
}

/// The latest edit per other session for `path_key`, newest first.
fn others(recs: &[Rec], sid: &str, path_key: &str) -> Vec<Other> {
    let mut last: HashMap<&str, u64> = HashMap::new();
    for r in pending(recs, path_key).into_iter().filter(|r| r.sid != sid) {
        let e = last.entry(r.sid.as_str()).or_insert(0);
        *e = (*e).max(r.ts);
    }
    let mut v: Vec<Other> = last.into_iter().map(|(s, ts)| Other { sid: s.to_owned(), ts }).collect();
    v.sort_by(|a, b| b.ts.cmp(&a.ts).then(a.sid.cmp(&b.sid)));
    v
}

fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=172_799 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

/// The tool session `me` reaches `them` with: Claude's own `SendMessage` between two Claude sessions, else ccx's
/// `send_message` (a ChatGPT session has no `SendMessage`, and Claude's cannot reach one).
fn message_tool(peers: &HashMap<String, Peer>, me: &str, them: &Peer) -> &'static str {
    if them.codex || peers.get(me).is_some_and(|p| p.codex) {
        "send_message"
    } else {
        "SendMessage"
    }
}

/// `"name" (running, edited 4 min ago)`, as session `me` reads it; a session ccx does not know is named by its id's start.
fn describe(o: &Other, peers: &HashMap<String, Peer>, me: &str, now: u64) -> String {
    let when = ago(now.saturating_sub(o.ts));
    match peers.get(&o.sid) {
        Some(p @ Peer { name: Some(n), .. }) => format!("\"{n}\" (running, edited {when}; message it with {} to \"{n}\")", message_tool(peers, me, p)),
        Some(Peer { name: None, .. }) => format!("a running session that cannot be messaged by name (edited {when})"),
        None => format!("session {} (no longer running in ccx, edited {when})", o.sid.chars().take(8).collect::<String>()),
    }
}

/// Sessions named once each, in the order given.
pub(crate) fn describe_all(os: &[Other], peers: &HashMap<String, Peer>, me: &str, now: u64) -> String {
    let mut seen = BTreeSet::new();
    os.iter().filter(|o| seen.insert(o.sid.clone())).map(|o| describe(o, peers, me, now)).collect::<Vec<_>>().join("; ")
}

/// How to wait for another session instead of working around it, or nothing: when messaging is off, or none of those
/// sessions has a name to subscribe to.
fn wait_advice(store: &Store, os: &[Other], peers: &HashMap<String, Peer>, me: &str) -> String {
    let Some(them) = os.iter().find_map(|o| peers.get(&o.sid).filter(|p| p.name.is_some())).filter(|_| store.wait_advice) else { return String::new() };
    let how = match message_tool(peers, me, them) {
        "SendMessage" => "SendMessage to that name with `notify_when_idle: true` and no message",
        _ => "send_message to that name with `notify_when_idle: true` and no `text`",
    };
    format!(" If you are blocked on this, subscribe ({how}) and end your turn: the notice starts your next one. Do not poll or fix their files.")
}

/// The command that commits only session `me`'s changes, as typed in its shell: Bash for Claude, PowerShell for ChatGPT.
/// There a quoted path runs only after `&`, and only a pipe makes PowerShell wait for `ccx.exe` (a GUI program) and show
/// what it says.
fn commit_mine_hint(peers: &HashMap<String, Peer>, me: &str) -> String {
    let exe = std::env::current_exe().ok().and_then(|p| crate::filter_cmd::sh_quote(&p));
    let (call, wait, shell) = if peers.get(me).is_some_and(|p| p.codex) { ("& ", " | Out-String", "PowerShell, with escalated permissions") } else { ("", "", "Bash") };
    let exe = exe.map_or_else(|| "ccx".to_owned(), |e| format!("{call}{e}"));
    format!("`{exe} commit-mine -m <message> -- <paths>{wait}` ({shell})")
}

fn context(text: String) -> Value {
    context_for("PreToolUse", text)
}

fn context_for(event: &str, text: String) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text } })
}

fn deny(text: String) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": text } })
}

/// Edits by `others` that git still shows as uncommitted: the file is dirty, and they came after its last commit, or
/// in the same second (commit times are whole seconds, and the file being dirty already rules out most of those).
/// Outside a repository, edits from the last hour count.
fn live_claims(path: &Path, mut os: Vec<Other>, now: u64, recs: &[Rec]) -> Claims {
    if os.is_empty() {
        return Claims::Live(os);
    }
    match repo_root(path).and_then(|root| rel(&root, path).map(|r| (root, r))) {
        Some((root, r)) => {
            if !dirty(&root, &r) {
                return Claims::Clean;
            }
            let since = settled(&root, &r, &key(&path.to_string_lossy()), recs);
            os.retain(|o| o.ts >= since);
        }
        None => os.retain(|o| o.ts + NO_REPO_WINDOW >= now),
    }
    Claims::Live(os)
}

/// What [`live_claims`] found.
enum Claims {
    /// Other sessions' edits git still shows (possibly none).
    Live(Vec<Other>),
    /// Others have edits on record, but git shows the file matching its last commit.
    Clean,
}

// ---------------------------------------------------------------------------------------------------------------
// Edits

fn edit_target(payload: &Value) -> Option<PathBuf> {
    let i = &payload["tool_input"];
    let p = i["file_path"].as_str().or_else(|| i["notebook_path"].as_str())?;
    let cwd = payload["cwd"].as_str().map(PathBuf::from).unwrap_or_default();
    Some(absolute(&cwd, p))
}

/// PostToolUse: record the edit.
pub fn record_edit(store: &Store, payload: &Value, now: u64) -> Option<()> {
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let path = edit_target(payload)?;
    let mut rec = Rec::new(now, sid, Kind::Edit, key(&path.to_string_lossy()));
    if repo_root(&path).is_some() {
        rec.snap = crate::guard_snap::after_edit(&store.dir, payload, &path);
    }
    store.add(&rec);
    store.prune(now);
    if rec.snap.is_some() && crate::guard_snap::sweep_due(&store.dir) {
        let recs = store.records();
        let named = recs.iter().filter_map(|r| r.snap.as_ref()).flat_map(|(b, a)| [b.as_str(), a.as_str()]).collect();
        crate::guard_snap::sweep(&store.dir, &named, std::time::SystemTime::now());
    }
    Some(())
}

/// PreToolUse: the context line, or `None` to stay silent.
pub fn check_edit(store: &Store, payload: &Value, now: u64) -> Option<Value> {
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let path = edit_target(payload)?;
    if repo_root(&path).is_some() {
        crate::guard_snap::before_edit(&store.dir, payload, &path);
    }
    let k = key(&path.to_string_lossy());
    let recs = store.records();
    if recs.iter().any(|r| r.kind == Kind::Warned && r.sid == sid && r.path == k) {
        return None;
    }
    let os = match live_claims(&path, others(&recs, sid, &k), now, &recs) {
        Claims::Live(os) if !os.is_empty() => os,
        Claims::Clean => {
            // Said once: after this edit the file is dirty again, and those edits must not count then.
            store.add(&Rec::new(now, sid, Kind::Clean, k));
            return None;
        }
        Claims::Live(_) => return None,
    };
    store.add(&Rec::new(now, sid, Kind::Warned, k));
    let shown = repo_root(&path).and_then(|r| rel(&r, &path)).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let peers = store.peers();
    let who = describe_all(&os, &peers, sid, now);
    let wait = wait_advice(store, &os, &peers, sid);
    Some(context(format!(
        "{MARKER} {shown} has uncommitted changes from another session: {who}. It may be partway through them: keep your change apart from theirs, and commit with {cmd}, which takes only your own hunks.{wait}",
        cmd = commit_mine_hint(&peers, sid)
    )))
}

// ---------------------------------------------------------------------------------------------------------------
// git add / git commit

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// `git add`: `all` for `-A`/`-u`/`--all` with no paths.
    Add { all: bool, specs: Vec<String> },
    /// `git commit`: `all` for `-a`; `specs` for a path commit; neither means what is staged.
    Commit { all: bool, specs: Vec<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct GitOp {
    pub dir: PathBuf,
    pub op: Op,
}

/// A heredoc opener whose `<<` ends just before `i`: its delimiter, whether it is the tab-stripping `<<-` form, and
/// where the opener ends.
fn heredoc_start(c: &[char], mut i: usize) -> Option<(String, bool, usize)> {
    let tabs = c.get(i) == Some(&'-');
    i += usize::from(tabs);
    while matches!(c.get(i), Some(' ' | '\t')) {
        i += 1;
    }
    let first = *c.get(i)?;
    let quote = matches!(first, '\'' | '"').then_some(first);
    i += usize::from(quote.is_some() || first == '\\');
    let word = |x: char| x.is_alphanumeric() || matches!(x, '_' | '-' | '.');
    let delim: String = c.get(i..)?.iter().take_while(|&&x| quote.map_or_else(|| word(x), |q| x != q && x != '\n')).collect();
    // Unquoted, it starts like a name: `1 << 2` is a shift.
    if delim.is_empty() || (quote.is_none() && !delim.starts_with(|x: char| x.is_alphabetic() || x == '_')) {
        return None;
    }
    i += delim.chars().count();
    i += usize::from(quote.is_some() && c.get(i).copied() == quote);
    Some((delim, tabs, i))
}

/// Where the body starting at `from` ends: just before the newline after its delimiter line. `None` when no line is the
/// delimiter, so that a `<<` that was no heredoc hides nothing.
fn heredoc_end(c: &[char], from: usize, delim: &str, tabs: bool) -> Option<usize> {
    let mut start = from;
    while start <= c.len() {
        let end = c[start..].iter().position(|&x| x == '\n').map_or(c.len(), |n| start + n);
        let line: String = c[start..end].iter().collect();
        let line = line.trim_end_matches('\r');
        if (if tabs { line.trim_start_matches('\t') } else { line }) == delim {
            return Some(end);
        }
        start = end + 1;
    }
    None
}

/// Split a shell command into simple commands at `&&`, `||`, `;`, `|`, `&` and newlines, outside quotes. Comments and
/// heredoc bodies are not commands and are left out, also from a quoted `"$(cat <<EOF ...)"`: the quotes in a body are
/// its own and must not unbalance the command's.
pub(crate) fn segments(cmd: &str) -> Vec<String> {
    let (mut out, mut cur) = (Vec::new(), String::new());
    let mut quote: Option<char> = None;
    let mut heredocs: Vec<(String, bool)> = Vec::new();
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        let next = chars.get(i).copied();
        if c == '<' && next == Some('<') && chars.get(i + 1) != Some(&'<') && (i < 2 || chars[i - 2] != '<') && (quote.is_none() || (quote == Some('"') && cur.contains("$("))) {
            if let Some((delim, tabs, end)) = heredoc_start(&chars, i + 1) {
                // The delimiter's own quotes are not the command's: the whole opener is taken at once.
                cur.extend(&chars[i - 1..end]);
                heredocs.push((delim, tabs));
                i = end;
                continue;
            }
        }
        if c == '\n' && !heredocs.is_empty() {
            let mut at = i;
            for (delim, tabs) in std::mem::take(&mut heredocs) {
                if let Some(end) = heredoc_end(&chars, at.min(chars.len()), &delim, tabs) {
                    at = end + 1;
                }
            }
            if at > i {
                // The body is dropped; the newline after the last delimiter is left to end the command.
                i = (at - 1).min(chars.len());
                continue;
            }
        }
        match (quote, c) {
            (Some(q), _) if c == q => {
                quote = None;
                cur.push(c);
            }
            (Some('"') | None, '\\') => {
                cur.push(c);
                if let Some(n) = next {
                    cur.push(n);
                    i += 1;
                }
            }
            (Some(_), _) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                cur.push(c);
            }
            // A comment: `#` where a word would start.
            (None, '#') if cur.chars().last().is_none_or(char::is_whitespace) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            // `2>&1`, `&>file`: a redirection, not a separator.
            (None, '&') if cur.ends_with(['>', '<']) || next == Some('>') => cur.push(c),
            (None, ';' | '|' | '&' | '\n') => {
                if matches!(next, Some('&' | '|')) && c != ';' && c != '\n' {
                    i += 1;
                }
                out.push(std::mem::take(&mut cur));
            }
            (None, _) => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
}

/// A command's words without its redirections. The words of an option's value are told apart by the caller, so this
/// only looks at the word itself: `>`/`<` cannot be part of a Windows file name.
fn without_redirection(word: &str) -> (&str, bool) {
    let Some(at) = word.find(['>', '<']) else { return (word, false) };
    let before = &word[..at];
    let arg = if before.chars().all(|c| c.is_ascii_digit() || c == '&') { "" } else { before };
    // A bare operator (`>`, `2>>`, `<`) names its file in the next word.
    (arg, word[at..].trim_start_matches(['>', '<', '&', '|']).is_empty())
}

/// Short options of `git commit` that take a value (the rest of the cluster or the next word).
const COMMIT_SHORT_VALUE: &str = "mFCct";
const COMMIT_LONG_VALUE: [&str; 11] = ["--message", "--file", "--author", "--date", "--template", "--cleanup", "--fixup", "--squash", "--reuse-message", "--reedit-message", "--trailer"];

/// The `git add` and `git commit` calls in `cmd`, with the folder each runs in (`cd` and `-C` followed).
pub fn git_ops(cmd: &str, cwd: &Path) -> Vec<GitOp> {
    let mut dir = cwd.to_path_buf();
    // The folders to go back to when each open subshell ends.
    let mut subshells: Vec<PathBuf> = Vec::new();
    let mut ops = Vec::new();
    // Subshells the previous command closed.
    let mut closed = 0;
    for seg in segments(cmd) {
        for _ in 0..std::mem::take(&mut closed) {
            if let Some(d) = subshells.pop() {
                dir = d;
            }
        }
        let mut text = seg.as_str();
        while let Some(rest) = text.strip_prefix('(') {
            subshells.push(dir.clone());
            text = rest.trim_start();
        }
        // A `)` that closes more than this command opened ends a subshell, after the command has run.
        while closed < subshells.len() && text.ends_with(')') && text.matches(')').count() > text.matches('(').count() {
            text = text[..text.len() - 1].trim_end();
            closed += 1;
        }
        let Some(mut w) = ccx_filter::split_words(text) else { continue };
        while w.first().is_some_and(|x| matches!(x.as_str(), "{" | "!" | "if" | "then" | "else" | "elif" | "while" | "do" | "time" | "command") || (x.contains('=') && !x.starts_with('-'))) {
            w.remove(0);
        }
        crate::build_lock::unwrap(&mut w);
        let Some(first) = w.first() else { continue };
        if first == "cd" || first == "pushd" {
            if let Some(d) = w[1..].iter().find(|a| !a.starts_with('-')) {
                dir = absolute(&dir, d);
            }
            continue;
        }
        let base = first.rsplit(['/', '\\']).next().unwrap_or(first).to_ascii_lowercase();
        if base != "git" && base != "git.exe" {
            continue;
        }
        let mut here = dir.clone();
        let mut i = 1;
        while i < w.len() && w[i].starts_with('-') {
            match w[i].as_str() {
                "-C" => {
                    if let Some(d) = w.get(i + 1) {
                        here = absolute(&here, d);
                    }
                    i += 2;
                }
                "-c" | "--git-dir" | "--work-tree" | "--namespace" => i += 2,
                _ => i += 1,
            }
        }
        let Some(sub) = w.get(i) else { continue };
        let args = &w[i + 1..];
        let op = match sub.as_str() {
            "add" | "stage" => {
                let (mut all, mut specs, mut lit) = (false, Vec::new(), false);
                let (mut skip, mut dry) = (false, false);
                for a in args {
                    if std::mem::take(&mut skip) {
                        continue;
                    }
                    if lit || !a.starts_with('-') {
                        let (spec, takes_next) = without_redirection(a);
                        skip = takes_next;
                        if !spec.is_empty() {
                            specs.push(spec.to_owned());
                        }
                    } else if a == "--" {
                        lit = true;
                    } else if a == "-n" || a == "--dry-run" {
                        dry = true;
                    } else if matches!(a.as_str(), "-A" | "--all" | "-u" | "--update" | "--no-ignore-removal") {
                        all = true;
                    }
                }
                if dry {
                    continue;
                }
                Op::Add { all: all && specs.is_empty(), specs }
            }
            "commit" => {
                let (mut all, mut specs, mut lit) = (false, Vec::new(), false);
                let (mut j, mut dry) = (0, false);
                while j < args.len() {
                    let a = &args[j];
                    j += 1;
                    if lit || !a.starts_with('-') || a == "-" {
                        let (spec, takes_next) = without_redirection(a);
                        j += usize::from(takes_next);
                        if !spec.is_empty() {
                            specs.push(spec.to_owned());
                        }
                    } else if a == "--" {
                        lit = true;
                    } else if a == "--dry-run" {
                        dry = true;
                    } else if a == "--all" {
                        all = true;
                    } else if a.starts_with("--") {
                        if COMMIT_LONG_VALUE.contains(&a.as_str()) {
                            j += 1;
                        }
                    } else {
                        // A cluster such as `-am`: flags up to the first one that takes a value.
                        for (n, ch) in a[1..].char_indices() {
                            // `-S<key>` and `-u<mode>` take only what is stuck to them.
                            if matches!(ch, 'S' | 'u') {
                                break;
                            }
                            if ch == 'a' {
                                all = true;
                            }
                            if COMMIT_SHORT_VALUE.contains(ch) {
                                if n + ch.len_utf8() == a.len() - 1 {
                                    j += 1;
                                }
                                break;
                            }
                        }
                    }
                }
                if dry {
                    continue;
                }
                Op::Commit { all, specs }
            }
            _ => continue,
        };
        ops.push(GitOp { dir: here, op });
    }
    ops
}

/// Does a pathspec (relative to the repository root, forward slashes) take `path`?
/// A glob is taken as the plain prefix before its first `*`, `?` or `[`, which can only widen the match.
fn spec_takes(spec: &str, path: &str) -> bool {
    let (s, p) = (spec.trim_end_matches('/').to_lowercase(), path.to_lowercase());
    if let Some(i) = s.find(['*', '?', '[']) {
        return p.starts_with(&s[..i]);
    }
    s.is_empty() || p == s || p.starts_with(&format!("{s}/"))
}

/// What a chain of git calls would stage or commit.
#[derive(Debug, Default)]
struct Candidates {
    /// The files, relative to the repository root.
    files: BTreeSet<String>,
    /// Whether a commit is among the calls (else it only stages).
    commits: bool,
    /// The files a pathspec names one by one (no folder, `.` or glob): the command's author chose them.
    named: BTreeSet<String>,
}

/// The files a chain of git calls would stage or commit, relative to `root`, from `git status` entries.
fn candidates(ops: &[GitOp], root: &Path, entries: &[ccx_git::Entry]) -> Candidates {
    let rel_spec = |dir: &Path, s: &str| -> Option<String> {
        // `:/path` counts from the repository root wherever the command runs.
        if let Some(from_root) = s.strip_prefix(":/") {
            return Some(from_root.to_owned());
        }
        let p = absolute(dir, s);
        rel(root, &p)
    };
    let matching = |dir: &Path, specs: &[String], tracked_only: bool| -> BTreeSet<String> {
        let specs: Vec<String> = specs.iter().filter_map(|s| rel_spec(dir, s)).collect();
        entries.iter().filter(|e| !(tracked_only && e.is_untracked())).filter(|e| specs.iter().any(|s| spec_takes(s, &e.path))).map(|e| e.path.clone()).collect()
    };
    // A spec that is the file's own path, with no glob characters.
    let naming = |dir: &Path, specs: &[String], tracked_only: bool| -> BTreeSet<String> {
        let specs: Vec<String> = specs.iter().filter_map(|s| rel_spec(dir, s)).filter(|s| !s.contains(['*', '?', '['])).map(|s| s.to_lowercase()).collect();
        entries.iter().filter(|e| !(tracked_only && e.is_untracked())).filter(|e| specs.iter().any(|s| *s == e.path.to_lowercase())).map(|e| e.path.clone()).collect()
    };
    let mut staged: BTreeSet<String> = entries.iter().filter(|e| !e.is_untracked() && e.staged != ccx_git::Change::None).map(|e| e.path.clone()).collect();
    let (mut out, mut commits, mut named) = (BTreeSet::new(), false, BTreeSet::new());
    for op in ops {
        if rel(root, &op.dir).is_none() {
            continue;
        }
        match &op.op {
            Op::Add { all: true, .. } => {
                let all: BTreeSet<String> = entries.iter().map(|e| e.path.clone()).collect();
                out.extend(all.iter().cloned());
                staged.extend(all);
            }
            Op::Add { specs, .. } => {
                let m = matching(&op.dir, specs, false);
                out.extend(m.iter().cloned());
                staged.extend(m);
                named.extend(naming(&op.dir, specs, false));
            }
            Op::Commit { all, specs } => {
                commits = true;
                if !specs.is_empty() {
                    out.extend(matching(&op.dir, specs, true));
                    named.extend(naming(&op.dir, specs, true));
                } else {
                    if *all {
                        out.extend(entries.iter().filter(|e| !e.is_untracked()).map(|e| e.path.clone()));
                    }
                    out.extend(staged.iter().cloned());
                }
            }
        }
    }
    Candidates { files: out, commits, named }
}

/// PreToolUse on Bash: refuse once (deny) or warn (context) about other sessions' files in a `git add`/`git commit`.
pub fn check_commit(store: &Store, payload: &Value, now: u64) -> Option<Value> {
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let cmd = payload["tool_input"]["command"].as_str()?;
    let cwd = PathBuf::from(payload["cwd"].as_str()?);
    let ops = git_ops(cmd, &cwd);
    let first = ops.first()?;
    let root = repo_root(&first.dir)?;
    let recs = store.records();
    // Nothing from another session in the ledger: no git call at all.
    if !recs.iter().any(|r| r.kind == Kind::Edit && r.sid != sid) {
        return None;
    }
    // Every untracked file by name: the ledger knows files, not the new folder git would show for them.
    let st = ccx_git::status_all(&root).ok().flatten()?;
    let Candidates { mut files, commits, named } = candidates(&ops, &root, &st.entries);
    let root_key = key(&root.to_string_lossy());
    // The limit is on the files git has to be asked about, which are the ones another session edited.
    let theirs: std::collections::HashSet<&str> = recs.iter().filter(|r| r.kind == Kind::Edit && r.sid != sid).map(|r| r.path.as_str()).collect();
    files.retain(|f| theirs.contains(format!("{}/{}", root_key.trim_end_matches('/'), f.to_lowercase()).as_str()));
    if files.is_empty() || files.len() > MAX_FILES {
        return None;
    }
    let (mut foreign, mut shared, mut rewritten): (Vec<(String, Vec<Other>)>, Vec<(String, Vec<Other>)>, Vec<(String, Vec<Other>)>) = (Vec::new(), Vec::new(), Vec::new());
    for f in &files {
        let k = format!("{}/{}", root_key.trim_end_matches('/'), f.to_lowercase());
        let os = others(&recs, sid, &k);
        if os.is_empty() {
            continue;
        }
        let since = settled(&root, f, &k, &recs);
        let os: Vec<Other> = os.into_iter().filter(|o| o.ts >= since).collect();
        if os.is_empty() {
            continue;
        }
        let mine = pending(&recs, &k).iter().any(|r| r.sid == sid && r.ts >= since);
        if mine {
            shared.push((f.clone(), os));
        } else if rewritten_since_edit(&recs, &k, &root.join(f)) {
            rewritten.push((f.clone(), os));
        } else {
            foreign.push((f.clone(), os));
        }
    }
    let peers = store.peers();
    let verb = if commits { "commit" } else { "stage" };
    let names = |v: &[(String, Vec<Other>)]| v.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>().join(", ");
    let whos = |v: &[(String, Vec<Other>)]| describe_all(&v.iter().flat_map(|(_, o)| o.clone()).collect::<Vec<_>>(), &peers, sid, now);
    // A file the command names itself was chosen on purpose: it gets a warning, never a refusal. Only what a folder,
    // `.`, a glob, `-a` or the index would sweep in unasked is refused.
    let (chosen, swept): (Vec<_>, Vec<_>) = foreign.into_iter().partition(|(f, _)| named.contains(f));
    let foreign = swept;
    if !foreign.is_empty() {
        let deny_key = refusal_key(&root_key, &foreign);
        let refused_before = recs.iter().any(|r| r.kind == Kind::Denied && r.sid == sid && r.path == deny_key);
        if !refused_before {
            store.add(&Rec::new(now, sid, Kind::Denied, deny_key));
            return Some(deny(format!(
                "{MARKER} Not run: this would {verb} files that only another session changed: {}. Changed by {}. {verb_cap} only your own paths: `git commit -m \"...\" -- <your paths>`. Do not `git restore --staged` or retry the plain command; the other session's files stay as they are. If these files should go in too, for example because the user asked, run it again (in any form that takes the same files) and it will go through.",
                names(&foreign),
                whos(&foreign),
                verb_cap = if commits { "Commit" } else { "Stage" }
            )));
        }
    }
    let mut warn = shared;
    warn.extend(foreign);
    let mut say = Vec::new();
    if !warn.is_empty() {
        say.push(format!(
            "This {verb} takes all hunks of {}, which also hold uncommitted changes from {}. If only your part should go in, use {} instead.",
            names(&warn),
            whos(&warn),
            commit_mine_hint(&peers, sid)
        ));
    }
    if !chosen.is_empty() {
        say.push(format!("You named {}, which only {} changed; it goes in as asked. If that was not meant, undo with `git reset -- <path>` (staged) or `git revert` (committed) before anyone builds on it.", names(&chosen), whos(&chosen)));
    }
    if !rewritten.is_empty() {
        say.push(format!(
            "{} changed on disk after {}'s last edit, by something the guard did not see (a generator or a build?), so it may no longer hold their changes; `git diff` shows what this {verb} takes.",
            names(&rewritten),
            whos(&rewritten)
        ));
    }
    if say.is_empty() {
        return None;
    }
    Some(context(format!("{MARKER} {}", say.join(" "))))
}

/// The refusal's memory key: this checkout and the files with the time of their other sessions' last edit. A retry that
/// takes the same files (with another `| tail`, a changed message, a split into two commands) is the same refusal; a
/// new edit by the other session makes it a new situation.
fn refusal_key(root_key: &str, foreign: &[(String, Vec<Other>)]) -> String {
    let mut parts: Vec<String> = foreign.iter().map(|(f, os)| format!("{}@{}", f.to_lowercase(), os.iter().map(|o| o.ts).max().unwrap_or(0))).collect();
    parts.sort();
    format!("files:{}", fingerprint(&format!("{root_key}|{}", parts.join("|"))))
}

/// Did something change `file` after the last edit the ledger holds for it, so that edit no longer describes what is on
/// disk? Only known when that edit stored its result (`guard_snap`) and the file is still there. A build or generator
/// that rewrote the file is the usual cause: the owner on record then has no claim on what it now holds.
fn rewritten_since_edit(recs: &[Rec], path_key: &str, file: &Path) -> bool {
    let Some(after) = pending(recs, path_key).last().and_then(|r| r.snap.as_ref()).map(|(_, a)| a) else { return false };
    crate::guard_snap::disk_name(file).is_some_and(|now| now != *after)
}

// ---------------------------------------------------------------------------------------------------------------
// Failed builds

/// Files named per session after a failed build; the rest are counted.
const FAILED_BUILD_FILES: usize = 6;

/// PostToolUseFailure on a shell call: after a build or test, name the other sessions with uncommitted edits in the
/// checkout, so a failure in their half-finished files is not debugged as this session's own. Said again only when
/// the set of sessions and files changes. An interrupt (Esc) is not a failed build.
pub fn check_failed_build(store: &Store, payload: &Value, now: u64) -> Option<Value> {
    if payload["is_interrupt"].as_bool() == Some(true) {
        return None;
    }
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let cmd = payload["tool_input"]["command"].as_str()?;
    let cwd = PathBuf::from(payload["cwd"].as_str()?);
    let tool = payload["tool_name"].as_str().unwrap_or("Bash");
    let root = repo_root(&crate::build_lock::build_dir(tool, cmd, &cwd)?)?;
    let prefix = format!("{}/", key(&root.to_string_lossy()).trim_end_matches('/'));
    let recs = store.records();
    // Latest edit per (other session, file under this checkout); nothing there means no git call at all.
    let mut last: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    for r in &recs {
        let Some(f) = r.path.strip_prefix(&prefix) else { continue };
        match r.kind {
            // Whoever saw it clean, everyone's earlier edits of it are settled.
            Kind::Clean => last.retain(|(_, g), ts| *g != f || *ts >= r.ts),
            _ if r.sid == sid => {}
            Kind::Edit => {
                let e = last.entry((r.sid.as_str(), f)).or_insert(0);
                *e = (*e).max(r.ts);
            }
            Kind::Committed => {
                last.remove(&(r.sid.as_str(), f));
            }
            Kind::Warned | Kind::Denied => {}
        }
    }
    if last.is_empty() {
        return None;
    }
    let st = ccx_git::status_all(&root).ok().flatten()?;
    let dirty: HashMap<String, &str> = st.entries.iter().map(|e| (e.path.to_lowercase(), e.path.as_str())).collect();
    let files: BTreeSet<&str> = last.keys().filter_map(|(_, f)| dirty.get(*f).copied()).collect();
    if files.is_empty() || files.len() > MAX_FILES {
        return None;
    }
    let since: HashMap<String, u64> = files.iter().map(|f| (f.to_lowercase(), settled(&root, f, &format!("{prefix}{}", f.to_lowercase()), &recs))).collect();
    // Session to (its files, newest edit among them).
    let mut by: BTreeMap<&str, (Vec<&str>, u64)> = BTreeMap::new();
    for ((s, f), ts) in &last {
        let (Some(shown), Some(c)) = (dirty.get(*f), since.get(*f)) else { continue };
        if ts >= c {
            let e = by.entry(*s).or_default();
            e.0.push(shown);
            e.1 = e.1.max(*ts);
        }
    }
    if by.is_empty() {
        return None;
    }
    let set: Vec<(&str, &Vec<&str>)> = by.iter().map(|(s, (fs, _))| (*s, fs)).collect();
    let seen_key = format!("build:{}", fingerprint(&format!("{prefix}{set:?}")));
    if recs.iter().any(|r| r.kind == Kind::Warned && r.sid == sid && r.path == seen_key) {
        return None;
    }
    store.add(&Rec::new(now, sid, Kind::Warned, seen_key));
    let mut order: Vec<_> = by.into_iter().collect();
    order.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(b.0)));
    let peers = store.peers();
    let named: Vec<Other> = order.iter().map(|(s, (_, ts))| Other { sid: (*s).to_owned(), ts: *ts }).collect();
    let wait = wait_advice(store, &named, &peers, sid);
    let parts: Vec<String> = order
        .iter()
        .map(|(s, (fs, ts))| {
            let mut list = fs.iter().take(FAILED_BUILD_FILES).copied().collect::<Vec<_>>().join(", ");
            if fs.len() > FAILED_BUILD_FILES {
                list += &format!(" and {} more", fs.len() - FAILED_BUILD_FILES);
            }
            format!("{} in {list}", describe(&Other { sid: (*s).to_owned(), ts: *ts }, &peers, sid, now))
        })
        .collect();
    Some(context_for(
        "PostToolUseFailure",
        format!(
            "{MARKER} Other sessions have uncommitted edits in this checkout: {}. If the errors are in or caused by those files, they may be partway through a change: leave them to that session (or ask it) instead of fixing them as your own.{wait}",
            parts.join("; ")
        ),
    ))
}

/// A stable short hash of a command (FNV-1a), so a repeated command is recognised.
pub(crate) fn fingerprint(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.trim().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

// ---------------------------------------------------------------------------------------------------------------
// Hook entry

/// What one hook run decides; the hook name and outcome go to the cost log.
pub fn decide(store: &Store, payload: &Value, now: u64) -> (&'static str, Option<Value>) {
    let event = payload["hook_event_name"].as_str().unwrap_or("");
    let tool = payload["tool_name"].as_str().unwrap_or("");
    let edit = EDIT_TOOLS.split('|').any(|t| t == tool);
    match (event, edit, tool) {
        ("PostToolUse", true, _) => {
            record_edit(store, payload, now);
            ("edit_post", None)
        }
        ("PreToolUse", true, _) => ("edit_pre", check_edit(store, payload, now)),
        ("PreToolUse", false, "Bash") => ("commit", check_commit(store, payload, now)),
        ("PostToolUseFailure", false, "Bash" | "PowerShell") =>("build_fail", check_failed_build(store, payload, now)),
        ("PreToolUse", false, "SendMessage") => ("msg_pre", crate::lean::config_dir(&[]).and_then(|d| crate::guard_msg::check_send(store, &d, payload, now))),
        ("PostToolUse", false, "ListAgents") => ("list_post", crate::lean::config_dir(&[]).and_then(|d| crate::guard_msg::list_folders(store, &d, payload))),
        _ => ("other", None),
    }
}

/// The files a Codex `apply_patch` text touches (`*** Add File:`, `*** Update File:`, `*** Delete File:`, `*** Move to:`),
/// with whether each is a new file.
pub fn patch_paths(patch: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    for line in patch.lines() {
        let line = line.trim_end_matches('\r');
        let hit = [("*** Add File: ", true), ("*** Update File: ", false), ("*** Delete File: ", false), ("*** Move to: ", false)].into_iter().find_map(|(p, new)| line.strip_prefix(p).map(|r| (r.trim().to_owned(), new)));
        if let Some((p, new)) = hit.filter(|(p, _)| !p.is_empty()) {
            if !out.iter().any(|(q, _)| *q == p) {
                out.push((p, new));
            }
        }
    }
    out
}

/// Codex names its edit tool `apply_patch` and puts the patch text in `tool_input.command` (live 2026-12-18): one call
/// can touch several files, so it becomes one Claude-shaped `Edit` payload per file. Any other payload stays as it is.
/// Each file gets its own `tool_use_id` so the before-copies of one call do not overwrite each other.
pub fn codex_payloads(payload: &Value) -> Vec<Value> {
    if payload["tool_name"].as_str() != Some("apply_patch") {
        return vec![payload.clone()];
    }
    let files = patch_paths(payload["tool_input"]["command"].as_str().unwrap_or(""));
    let id = payload["tool_use_id"].as_str().unwrap_or("");
    files
        .into_iter()
        .enumerate()
        .map(|(i, (path, new))| {
            let mut p = payload.clone();
            p["tool_name"] = json!("Edit");
            p["tool_input"] = json!({ "file_path": path });
            if new {
                p["tool_response"] = json!({ "type": "create" });
            }
            if !id.is_empty() {
                p["tool_use_id"] = json!(format!("{id}#{i}"));
            }
            p
        })
        .collect()
}

/// [`decide`] over [`codex_payloads`]: the notes of every file's check, joined into one reply.
fn decide_all(store: &Store, payload: &Value, now: u64) -> (&'static str, Option<Value>) {
    let mut name = "other";
    let mut notes: Vec<Value> = Vec::new();
    for p in codex_payloads(payload) {
        let (n, out) = decide(store, &p, now);
        name = n;
        notes.extend(out);
    }
    match notes.len() {
        0 => (name, None),
        1 => (name, notes.pop()),
        _ => {
            let mut first = notes.remove(0);
            let more: Vec<String> = notes.iter().filter_map(|n| n["hookSpecificOutput"]["additionalContext"].as_str().map(str::to_owned)).collect();
            if let Some(c) = first["hookSpecificOutput"]["additionalContext"].as_str().map(str::to_owned) {
                first["hookSpecificOutput"]["additionalContext"] = json!(format!("{c}\n{}", more.join("\n")));
            }
            (name, Some(first))
        }
    }
}

fn outcome(v: &Option<Value>) -> (&'static str, usize) {
    match v {
        None => ("pass", 0),
        Some(v) => {
            let h = &v["hookSpecificOutput"];
            match h["permissionDecision"].as_str() {
                Some("deny") => ("deny", h["permissionDecisionReason"].as_str().map_or(0, str::len)),
                _ => ("warn", h["additionalContext"].as_str().map_or(0, str::len)),
            }
        }
    }
}

/// The commit guard's `if` rules. Wide on purpose: `rtk git commit`, `git -C x commit` and `git.exe add` must start it
/// too, and [`git_ops`] drops whatever else matches.
const COMMIT_RULES: [&str; 3] = ["Bash(*git*add*)", "Bash(*git*commit*)", "Bash(*git*stage*)"];

/// Appended to the hook command when `session_messaging` is on.
const WAIT_ARG: &str = "--wait-advice";

/// `ccx hook guard [--codex]`: always exits 0; any failure prints nothing.
pub fn run_hook(codex: bool) -> i32 {
    let t = Instant::now();
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_GUARD").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let Some(dir) = Store::default_dir() else { return 0 };
    let mut store = Store::new(dir);
    store.wait_advice = std::env::args().any(|a| a == WAIT_ARG);
    let (hook, out) = std::panic::catch_unwind(|| decide_all(&store, &v, now())).unwrap_or(("panic", None));
    let said = out.is_some();
    let out = out.filter(|_| first_to_say(&store, &v));
    if let Some(o) = &out {
        let mut so = std::io::stdout();
        let _ = so.write_all(o.to_string().as_bytes());
        let _ = so.flush();
    }
    let (o, chars) = if said && out.is_none() { ("dup", 0) } else { outcome(&out) };
    store.log_tool_agent(v["session_id"].as_str().unwrap_or(""), hook, o, t, chars, v["tool_name"].as_str(), Some(if codex { "codex" } else { "claude" }));
    0
}

/// Markers older than this are swept from `said\`.
const SAID_KEEP: Duration = Duration::from_secs(3600);

/// Whether this hook run is the first for its tool call and event to say something. One command can match several of
/// the guard's `if` rules (`git add` and `git commit` in one chain, or "commit" in a file name), and the CLI then runs
/// one hook process per rule, each printing the same line: before 2026-12-11, 46 of 118 lines the commit guard added
/// were such repeats. The first process to create the call's marker file speaks; one refusal still refuses the call.
fn first_to_say(store: &Store, payload: &Value) -> bool {
    let Some(id) = payload["tool_use_id"].as_str().filter(|s| !s.is_empty()) else { return true };
    let dir = store.dir.join("said");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(fingerprint(&format!("{id}|{}", payload["hook_event_name"].as_str().unwrap_or(""))));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
        Ok(_) => {
            sweep_said(&dir);
            true
        }
        Err(e) => e.kind() != std::io::ErrorKind::AlreadyExists,
    }
}

/// Drop markers older than [`SAID_KEEP`], once the folder holds more than a few.
fn sweep_said(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let entries: Vec<_> = rd.flatten().collect();
    if entries.len() < 64 {
        return;
    }
    let now = std::time::SystemTime::now();
    for e in entries {
        if e.metadata().and_then(|m| m.modified()).is_ok_and(|m| now.duration_since(m).unwrap_or_default() > SAID_KEEP) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The conflict guard's hooks for a Codex process: before and after `apply_patch`, and the commit guard before `Bash`,
/// with no `if` (Codex refuses the field and would not start) and the matcher doing the selection. `command` is the
/// PowerShell form (`& "<exe>" hook guard`). For `Bash` the selection happens inside the hook: `check_commit` reads the
/// command, returns at once unless it holds `git add`/`commit`, and prints nothing (about 4 ms warm, measured
/// 2026-12-19, debug build). The failed-build note and the build lock are not covered: Codex has no failed-tool event
/// (its list has `postToolUse` only), so they stay Claude-only.
pub fn codex_hook_groups(command: &str) -> Vec<(String, Value)> {
    let h = |is_async: bool| json!({ "type": "command", "command": command, "async": is_async, "timeout": 10 });
    vec![
        ("PreToolUse".into(), json!({ "matcher": "apply_patch", "hooks": [h(false)] })),
        ("PostToolUse".into(), json!({ "matcher": "apply_patch", "hooks": [h(true)] })),
        ("PreToolUse".into(), json!({ "matcher": "Bash", "hooks": [h(false)] })),
    ]
}

/// The inline `--settings` hook groups for the guard and the build lock (`None` = that one is off). The commit guard's
/// entries carry `if` rules, so the CLI starts no process for other commands; it reads Bash only. The build hooks have
/// one entry per shell tool and no rule, as a rule per build tool started a process each (12) for a command the CLI
/// cannot parse. The lock's releases print nothing and are `async`, so no call waits for them.
pub fn hook_groups(guard: Option<&str>, lock: Option<&str>) -> Vec<(String, Value)> {
    let h = |cmd: &str, rule: Option<&str>, timeout: Option<u64>| {
        let mut v = json!({ "type": "command", "command": cmd });
        if let Some(r) = rule {
            v["if"] = r.into();
        }
        if let Some(t) = timeout {
            v["timeout"] = t.into();
        }
        v
    };
    let mut out: Vec<(String, Value)> = Vec::new();
    if let Some(g) = guard {
        out.push(("PreToolUse".into(), json!({ "matcher": EDIT_TOOLS, "hooks": [h(g, None, None)] })));
        // The ledger record prints nothing, so the edit's result need not wait for it (a hook costs ~80 ms to start).
        let mut record = h(g, None, None);
        record["async"] = true.into();
        out.push(("PostToolUse".into(), json!({ "matcher": EDIT_TOOLS, "hooks": [record] })));
        let commits: Vec<Value> = COMMIT_RULES.iter().map(|r| h(g, Some(r), None)).collect();
        out.push(("PreToolUse".into(), json!({ "matcher": "Bash", "hooks": commits })));
        for tool in crate::build_lock::TOOLS {
            out.push(("PostToolUseFailure".into(), json!({ "matcher": tool, "hooks": [h(g, None, None)] })));
        }
    }
    if let Some(l) = lock {
        for (event, timeout) in [("PreToolUse", Some(crate::build_lock::HOOK_TIMEOUT_SECS)), ("PostToolUse", None), ("PostToolUseFailure", None), ("PermissionDenied", None)] {
            for tool in crate::build_lock::TOOLS {
                let mut hook = h(l, None, timeout);
                if event != "PreToolUse" {
                    hook["async"] = true.into();
                }
                out.push((event.into(), json!({ "matcher": tool, "hooks": [hook] })));
            }
        }
    }
    out
}

/// The hook command for `--settings`, or `None` when the guard is off or `ccx.exe` cannot be named.
pub fn hook_command(s: &crate::settings::Settings) -> Option<String> {
    if !s.conflict_guard {
        return None;
    }
    let wait = if s.session_messaging { format!(" {WAIT_ARG}") } else { String::new() };
    Some(format!("{} hook guard{wait}", crate::filter_cmd::sh_quote(&crate::hot::exe_path()?)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let o = ccx_git::run(dir, args).unwrap();
        assert!(o.ok, "git {args:?}: {}", o.stderr);
    }

    /// A repository with `a.rs`, `b.rs` and `sub/c.rs` committed.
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

    fn edit(sid: &str, cwd: &Path, file: &str, event: &str) -> Value {
        json!({ "session_id": sid, "cwd": cwd.to_string_lossy(), "hook_event_name": event, "tool_name": "Edit", "tool_input": { "file_path": cwd.join(file).to_string_lossy(), "old_string": "a", "new_string": "b" } })
    }

    fn bash(sid: &str, cwd: &Path, cmd: &str) -> Value {
        json!({ "session_id": sid, "cwd": cwd.to_string_lossy(), "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": cmd } })
    }

    /// Session `sid` edits `file` (on disk and in the ledger) at `ts`.
    fn edits(store: &Store, sid: &str, root: &Path, file: &str, ts: u64) {
        std::fs::write(root.join(file), format!("{sid} {ts}\n")).unwrap();
        record_edit(store, &edit(sid, root, file, "PostToolUse"), ts).unwrap();
    }

    fn text(v: &Value) -> String {
        let h = &v["hookSpecificOutput"];
        h["additionalContext"].as_str().or(h["permissionDecisionReason"].as_str()).unwrap().to_owned()
    }

    #[test]
    fn apply_patch_text_names_its_files() {
        let patch = "*** Begin Patch\n*** Add File: new.txt\n+hi\n*** Update File: a.rs\n*** Move to: b.rs\n@@\n-one\n+two\n*** Delete File: sub/c.rs\n*** Update File: a.rs\n*** End Patch";
        assert_eq!(patch_paths(patch), vec![("new.txt".to_owned(), true), ("a.rs".to_owned(), false), ("b.rs".to_owned(), false), ("sub/c.rs".to_owned(), false)]);
        assert!(patch_paths("echo hi").is_empty());
    }

    #[test]
    fn a_codex_patch_is_recorded_per_file_and_warns_a_claude_edit() {
        let repo = repo();
        let state = tempfile::tempdir().unwrap();
        let store = Store::new(state.path());
        std::fs::write(repo.path().join("a.rs"), "two\n").unwrap();
        std::fs::write(repo.path().join("sub/c.rs"), "two\n").unwrap();
        let patch = json!({ "session_id": "codex1", "cwd": repo.path().to_string_lossy(), "hook_event_name": "PostToolUse", "tool_name": "apply_patch", "tool_use_id": "call1",
            "tool_input": { "command": "*** Begin Patch\n*** Update File: a.rs\n@@\n-one\n+two\n*** Update File: sub/c.rs\n@@\n-one\n+two\n*** End Patch" } });
        let ps = codex_payloads(&patch);
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[1]["tool_use_id"], "call1#1");
        assert_eq!(ps[0]["tool_name"], "Edit");
        let t0 = 1_000_000_000_000;
        decide_all(&store, &patch, t0);
        for f in ["a.rs", "sub/c.rs"] {
            let warn = check_edit(&store, &edit("claude1", repo.path(), f, "PreToolUse"), t0 + 240);
            assert!(warn.is_some(), "no warning for {f}");
        }
        assert!(check_edit(&store, &edit("claude1", repo.path(), "b.rs", "PreToolUse"), t0 + 240).is_none());
        // Claude's own tools pass through unchanged.
        assert_eq!(codex_payloads(&edit("s", repo.path(), "a.rs", "PreToolUse")).len(), 1);
    }

    #[test]
    fn codex_gets_the_guard_on_apply_patch_without_an_if_field() {
        let g = codex_hook_groups("& \"x\" hook guard --codex");
        assert_eq!(g.len(), 3);
        assert!(g.iter().all(|(_, v)| v["hooks"][0].get("if").is_none()));
        assert_eq!(g.iter().map(|(_, v)| v["matcher"].as_str().unwrap()).collect::<Vec<_>>(), ["apply_patch", "apply_patch", "Bash"]);
        assert_eq!(g[1].1["hooks"][0]["async"], true);
        assert_eq!(g[2].0, "PreToolUse");
        assert_eq!(g[2].1["hooks"][0]["async"], false, "the commit guard may refuse, so it cannot be async");
        assert_eq!(g[2].1["hooks"][0]["command"], "& \"x\" hook guard --codex");
    }

    #[test]
    fn guard_cost_log_tags_the_agent_without_storing_call_text() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        store.log_tool_agent("thread-1", "commit", "warn", Instant::now(), 12, Some("Bash"), Some("codex"));
        let line = std::fs::read_to_string(store.log_file()).unwrap();
        let value: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["agent"], "codex");
        assert_eq!(value["s"], "thread-1");
        assert_eq!(value["tool"], "Bash");
        assert!(value.get("command").is_none());
    }

    #[test]
    fn keys_compare_paths_the_windows_way() {
        assert_eq!(key(r"C:\Users\A\x.rs"), "c:/users/a/x.rs");
        assert_eq!(key("/c/Users/A/./y/../x.rs"), "c:/users/a/x.rs");
        assert_eq!(key(r"\\?\C:\a\b"), "c:/a/b");
        assert_eq!(rel(Path::new(r"C:\Repo"), Path::new(r"c:\repo\Sub\X.rs")).as_deref(), Some("Sub/X.rs"));
        assert_eq!(rel(Path::new(r"C:\Repo"), Path::new(r"C:\Repo2\x.rs")), None);
        assert_eq!(absolute(Path::new(r"C:\r"), "/d/x").to_string_lossy(), "d:/x");
        assert_eq!(absolute(Path::new(r"C:\r"), "sub"), PathBuf::from(r"C:\r").join("sub"));
    }

    #[test]
    fn splits_chains_and_parses_git_calls() {
        assert_eq!(segments("cd a && git add x; git commit -m 'a && b' | cat"), vec!["cd a", "git add x", "git commit -m 'a && b'", "cat"]);
        assert_eq!(segments("git add x 2>&1 || true"), vec!["git add x 2>&1", "true"]);
        let cwd = Path::new(r"C:\r");
        let ops = git_ops("cd sub && git add a.rs b.rs && git -C .. commit -am \"msg\"", cwd);
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0], GitOp { dir: cwd.join("sub"), op: Op::Add { all: false, specs: vec!["a.rs".into(), "b.rs".into()] } });
        assert_eq!(ops[1].op, Op::Commit { all: true, specs: vec![] });
        assert_eq!(key(&ops[1].dir.to_string_lossy()), "c:/r");
        assert_eq!(git_ops("git commit -m x -- a.rs", cwd)[0].op, Op::Commit { all: false, specs: vec!["a.rs".into()] });
        assert_eq!(git_ops("git commit --message x a.rs", cwd)[0].op, Op::Commit { all: false, specs: vec!["a.rs".into()] });
        assert_eq!(git_ops("git commit -mx", cwd)[0].op, Op::Commit { all: false, specs: vec![] });
        assert_eq!(git_ops("git add -A", cwd)[0].op, Op::Add { all: true, specs: vec![] });
        assert_eq!(git_ops("GIT_X=1 git add .", cwd)[0].op, Op::Add { all: false, specs: vec![".".into()] });
        assert!(git_ops("git status && cargo test", cwd).is_empty());
    }

    fn ops(cmd: &str) -> Vec<Op> {
        git_ops(cmd, Path::new(r"C:\r")).into_iter().map(|o| o.op).collect()
    }

    fn add(specs: &[&str]) -> Op {
        Op::Add { all: false, specs: specs.iter().map(|s| (*s).to_owned()).collect() }
    }

    fn commit(all: bool, specs: &[&str]) -> Op {
        Op::Commit { all, specs: specs.iter().map(|s| (*s).to_owned()).collect() }
    }

    #[test]
    fn redirections_and_comments_are_not_pathspecs() {
        for tail in ["2>&1", "> log.txt", ">log.txt", ">> log.txt", "2> /dev/null", "&> out", "< /dev/null", "2>&1 >x", "# done", "# don't stop"] {
            assert_eq!(ops(&format!("git commit -am x {tail}")), vec![commit(true, &[])], "{tail}");
            assert_eq!(ops(&format!("git add a.rs {tail}")), vec![add(&["a.rs"])], "{tail}");
        }
        assert_eq!(ops("git add a.rs>log"), vec![add(&["a.rs"])]);
        // A message is not a redirection or a comment, whatever it holds.
        assert_eq!(ops("git commit -m '> quoted' a.rs"), vec![commit(false, &["a.rs"])]);
        assert_eq!(ops("git commit -m '#12' a.rs"), vec![commit(false, &["a.rs"])]);
        assert_eq!(ops("git add file#1.txt"), vec![add(&["file#1.txt"])]);
        // An apostrophe in a comment does not swallow the next line.
        assert_eq!(ops("# don't forget\ngit add -A"), vec![Op::Add { all: true, specs: vec![] }]);
    }

    #[test]
    fn wrapped_grouped_and_aliased_calls_are_still_seen() {
        for cmd in ["rtk git commit -am x", "rtk proxy git commit -am x", "(cd sub && git commit -am x)", "{ git commit -am x; }", "if true; then git commit -am x; fi", "! git commit -am x", "/mingw64/bin/git.exe commit -am x"] {
            assert_eq!(ops(cmd), vec![commit(true, &[])], "{cmd}");
        }
        assert_eq!(ops("git stage a.rs"), vec![add(&["a.rs"])]);
        assert_eq!(ops("(git add 'file (1).rs')"), vec![add(&["file (1).rs"])]);
        assert_eq!(ops("(git add a.rs)"), vec![add(&["a.rs"])]);
        // A subshell's `cd` ends with it.
        let found = git_ops("(cd sub && cargo test) && git add .", Path::new(r"C:\r"));
        assert_eq!(key(&found[0].dir.to_string_lossy()), "c:/r");
        let found = git_ops("cd -- sub && git add .", Path::new(r"C:\r"));
        assert_eq!(key(&found[0].dir.to_string_lossy()), "c:/r/sub");
    }

    #[test]
    fn dry_runs_and_attached_values_change_nothing() {
        assert!(ops("git add -n . && git add --dry-run . && git commit --dry-run -a").is_empty());
        assert_eq!(ops("git commit -uall -m x"), vec![commit(false, &[])]);
        assert_eq!(ops("git commit -Sabcd -m x"), vec![commit(false, &[])]);
        // `-n` on a commit is `--no-verify`.
        assert_eq!(ops("git commit -n -m x"), vec![commit(false, &[])]);
    }

    #[test]
    fn heredoc_bodies_are_text_not_commands() {
        assert!(ops("cat > run.sh <<'EOF'\ngit add -A\ngit commit -m x\nEOF").is_empty());
        assert_eq!(ops("git commit -F - <<EOF\ndon't run git add -A\nEOF\ngit add a.rs"), vec![commit(false, &[]), add(&["a.rs"])]);
        assert_eq!(ops("cat <<-END\n\tit's\n\tEND\ngit add a.rs"), vec![add(&["a.rs"])]);
        // The usual message form, with an unmatched quote inside.
        assert_eq!(ops("git commit -am \"$(cat <<'EOF'\nfit a 5\" screen\nEOF\n)\""), vec![commit(true, &[])]);
        // A shift is not a heredoc: nothing after it may be lost.
        assert_eq!(ops("echo $((1 << n))\ngit add a.rs"), vec![add(&["a.rs"])]);
    }

    #[test]
    fn hostile_text_never_panics() {
        let parts = ["git", " ", "add", "commit", "-am", "\"", "'", "\\", "<<", "<<<", "EOF", "\n", "#", "(", ")", ";", "&", "|", ">", "<", "$(", "é", "😀", "-", "--", "-C", "cd", ":/", "*"];
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..20_000 {
            let mut cmd = String::new();
            for _ in 0..(s % 24) {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                cmd.push_str(parts[(s % parts.len() as u64) as usize]);
            }
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            let _ = git_ops(&cmd, Path::new(r"C:\r"));
        }
    }

    #[test]
    fn another_sessions_file_in_a_new_folder_is_still_noticed() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let (store, root, t0) = (Store::new(s.path().to_path_buf()), r.path(), now());
        std::fs::create_dir_all(root.join("fresh/deep")).unwrap();
        edits(&store, "B", root, "fresh/deep/new.rs", t0);
        // So many other untracked files that a plain count would give up.
        for i in 0..MAX_FILES + 20 {
            std::fs::write(root.join(format!("junk{i}.txt")), "x").unwrap();
        }
        let d = check_commit(&store, &bash("A", root, "git add -A && git commit -m x"), t0).expect("refused");
        assert!(text(&d).contains("fresh/deep/new.rs"), "{}", text(&d));
    }

    #[test]
    fn pathspec_magic_and_character_globs_still_take_files() {
        assert!(spec_takes("src/[ab].rs", "src/a.rs"));
        assert!(spec_takes("src/?.rs", "src/a.rs"));
        let entries = [ccx_git::Entry { path: "a.rs".into(), orig_path: None,staged: ccx_git::Change::None, unstaged: ccx_git::Change::Modified }];
        let root = Path::new(r"C:\r");
        let c = candidates(&git_ops("cd sub && git add :/", root), root, &entries);
        assert_eq!(c.files.into_iter().collect::<Vec<_>>(), vec!["a.rs".to_owned()]);
        assert!(c.named.is_empty(), "a whole-tree spec names no file");
    }

    #[test]
    fn warns_once_about_another_sessions_uncommitted_edit() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        // Nothing from anyone else: silent.
        assert!(check_edit(&store, &edit("A", root, "a.rs", "PreToolUse"), 100).is_none());
        edits(&store, "B", root, "a.rs", 1_000_000_000_000);
        store.publish_peers(&BTreeMap::from([("B".to_owned(), Peer { name: Some("parser-fix".into()), codex: false })])).unwrap();
        let now = 1_000_000_000_000 + 240;
        let w = check_edit(&store, &edit("A", root, "a.rs", "PreToolUse"), now).expect("warned");
        let t = text(&w);
        assert!(t.starts_with(MARKER) && t.contains("a.rs") && t.contains("\"parser-fix\"") && t.contains("4 min ago"), "{t}");
        assert!(w["hookSpecificOutput"].get("permissionDecision").is_none(), "the edit is never refused");
        // Once per file per session; B itself is never warned about its own edit.
        assert!(check_edit(&store, &edit("A", root, "a.rs", "PreToolUse"), now).is_none());
        assert!(check_edit(&store, &edit("B", root, "a.rs", "PreToolUse"), now).is_none());
        // A third session that B is not known to (B no longer published) still hears of it, by id.
        store.publish_peers(&BTreeMap::new()).unwrap();
        let t = text(&check_edit(&store, &edit("C", root, "a.rs", "PreToolUse"), now).unwrap());
        assert!(t.contains("session B") && t.contains("no longer running"), "{t}");
    }

    #[test]
    fn one_call_says_its_line_once_however_many_rules_start_the_hook() {
        let s = tempfile::tempdir().unwrap();
        let store = Store::new(s.path());
        let call = |id: &str, event: &str| json!({ "tool_use_id": id, "hook_event_name": event });
        assert!(first_to_say(&store, &call("toolu_1", "PreToolUse")));
        assert!(!first_to_say(&store, &call("toolu_1", "PreToolUse")));
        // Another event of the same call, or another call, speaks for itself; with no call id every run speaks.
        assert!(first_to_say(&store, &call("toolu_1", "PostToolUseFailure")));
        assert!(first_to_say(&store, &call("toolu_2", "PreToolUse")));
        let bare = json!({ "hook_event_name": "PreToolUse" });
        assert!(first_to_say(&store, &bare) && first_to_say(&store, &bare));
        // Processes racing for one call: exactly one wins.
        let won: usize = std::thread::scope(|sc| {
            let runs: Vec<_> = (0..8).map(|_| sc.spawn(|| first_to_say(&store, &call("toolu_3", "PreToolUse")))).collect();
            runs.into_iter().map(|h| usize::from(h.join().unwrap())).sum()
        });
        assert_eq!(won, 1);
    }

    #[test]
    fn committed_or_reverted_edits_are_not_claims() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        // Reverted: the file is clean again.
        edits(&store, "B", root, "a.rs", 10);
        git(root, &["checkout", "--", "a.rs"]);
        assert!(check_edit(&store, &edit("A", root, "a.rs", "PreToolUse"), 20).is_none());
        // Seen clean once, B's edit stays settled after A's edit makes the file dirty again: for A's next edit, for
        // another session, and for commit-mine.
        std::fs::write(root.join("a.rs"), "A\n").unwrap();
        assert!(check_edit(&store, &edit("A", root, "a.rs", "PreToolUse"), 30).is_none());
        assert!(check_edit(&store, &edit("C", root, "a.rs", "PreToolUse"), 30).is_none());
        let k = key(&root.join("a.rs").to_string_lossy());
        assert!(pending(&store.records(), &k).is_empty());
        // An edit B makes after that is a claim again.
        edits(&store, "B", root, "a.rs", now());
        assert!(check_edit(&store, &edit("C", root, "a.rs", "PreToolUse"), now()).is_some());
        // Committed after B's edit, then changed by someone else (A, through Bash): B's edit is history.
        edits(&store, "B", root, "b.rs", 10);
        git(root, &["commit", "-q", "-am", "b"]);
        std::fs::write(root.join("b.rs"), "later\n").unwrap();
        assert!(check_edit(&store, &edit("A", root, "b.rs", "PreToolUse"), now()).is_none());
        // An edit in the same second as the last commit still counts (found by tools/guard_bench.py).
        let ct: u64 = ccx_git::run(root, &["log", "-1", "--format=%ct"]).unwrap().stdout.trim().parse().unwrap();
        edits(&store, "B", root, "b.rs", ct);
        assert!(check_edit(&store, &edit("C", root, "b.rs", "PreToolUse"), ct).is_some());
    }

    #[test]
    fn refuses_once_to_commit_only_anothers_files_and_warns_on_shared_ones() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        let t0 = now() + 10;
        edits(&store, "B", root, "b.rs", t0);
        edits(&store, "A", root, "a.rs", t0);
        // A path commit of A's own file: silent.
        assert!(check_commit(&store, &bash("A", root, "git commit -m x -- a.rs"), t0).is_none());
        // `git commit -am` would take B's file too: refused, then let through on the second try (with a warning).
        let cmd = "git add a.rs && git commit -am \"mine\"";
        let d = check_commit(&store, &bash("A", root, cmd), t0).expect("refused");
        assert_eq!(d["hookSpecificOutput"]["permissionDecision"], "deny");
        let t = text(&d);
        assert!(t.contains("b.rs") && !t.contains("a.rs") && t.contains("session B"), "{t}");
        let again = check_commit(&store, &bash("A", root, cmd), t0).expect("warned");
        assert!(again["hookSpecificOutput"].get("permissionDecision").is_none());
        // Staging B's file from a subfolder, by directory.
        edits(&store, "B", root, "sub/c.rs", t0);
        let d = check_commit(&store, &bash("A", &root.join("sub"), "git add ."), t0).expect("refused");
        assert!(text(&d).contains("sub/c.rs") && text(&d).contains("stage"), "{}", text(&d));
        // Both edited it: a warning, never a refusal.
        edits(&store, "A", root, "b.rs", t0 + 1);
        let w = check_commit(&store, &bash("A", root, "git commit -m x -- b.rs"), t0).expect("warned");
        assert!(w["hookSpecificOutput"].get("permissionDecision").is_none());
        assert!(text(&w).contains("b.rs") && text(&w).contains("all hunks") && text(&w).contains("commit-mine -m"));
        // Only what is staged: B's unstaged files do not count.
        git(root, &["add", "a.rs"]);
        assert!(check_commit(&store, &bash("A", root, "git commit -m only-staged"), t0).is_none());
    }

    /// [`edits`] where the ledger also holds the edit's result, as `after_edit` stores it.
    fn edits_kept(store: &Store, sid: &str, root: &Path, file: &str, ts: u64) {
        edits(store, sid, root, file, ts);
        let name = crate::guard_snap::disk_name(&root.join(file)).unwrap();
        let mut r = Rec::new(ts, sid, Kind::Edit, key(&root.join(file).to_string_lossy()));
        r.snap = Some((name.clone(), name));
        store.add(&r);
    }

    fn denied(v: &Value) -> bool {
        v["hookSpecificOutput"]["permissionDecision"] == "deny"
    }

    #[test]
    fn a_codex_shell_call_gets_the_commit_guard_and_other_commands_pass_silently() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let (store, root, t0) = (Store::new(s.path()), r.path(), now() + 10);
        edits(&store, "B", root, "b.rs", t0);
        // Codex's payload carries the same fields plus its own; the shell tool is `Bash`.
        let mut call = bash("codexA", root, "git add . && git commit -m x");
        call["turn_id"] = json!("t1");
        call["permission_mode"] = json!("default");
        let (name, out) = decide_all(&store, &call, t0);
        assert_eq!(name, "commit");
        assert!(denied(&out.expect("refused")));
        for cmd in ["dir", "cargo build", "git status"] {
            assert!(decide_all(&store, &bash("codexA", root, cmd), t0).1.is_none(), "{cmd}");
        }
    }

    #[test]
    fn a_retry_taking_the_same_files_goes_through_whatever_the_command_says() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let (store, root, t0) = (Store::new(s.path()), r.path(), now() + 10);
        edits(&store, "B", root, "b.rs", t0);
        edits(&store, "B", root, "sub/c.rs", t0);
        let d = check_commit(&store, &bash("A", root, "git add . && git commit -m x 2>&1 | tail -4"), t0).expect("refused");
        assert!(denied(&d));
        // The retry the retro saw refused three times: another tail, another message, another way to take the files.
        for cmd in ["git add . && git commit -m x 2>&1 | tail -3", "git commit -am \"other message\" | head -5", "git add -A; git commit -m z"] {
            let again = check_commit(&store, &bash("A", root, cmd), t0).expect("warned");
            assert!(!denied(&again), "{cmd}: {}", text(&again));
        }
        // The other session edits again: a new situation, told once more.
        edits(&store, "B", root, "b.rs", t0 + 5);
        assert!(denied(&check_commit(&store, &bash("A", root, "git add . && git commit -m x"), t0 + 5).expect("refused")));
        // A different file is not covered by the earlier refusal.
        edits(&store, "B", root, "a.rs", t0 + 6);
        assert!(denied(&check_commit(&store, &bash("A", root, "git add -A"), t0 + 6).expect("refused")));
    }

    #[test]
    fn a_file_the_command_names_is_warned_about_not_refused() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let (store, root, t0) = (Store::new(s.path()), r.path(), now() + 10);
        edits(&store, "B", root, "b.rs", t0);
        edits(&store, "B", root, "sub/c.rs", t0);
        for cmd in ["git commit -m x -- b.rs", "git add b.rs", "git add ./b.rs && git commit -m x"] {
            let w = check_commit(&store, &bash("A", root, cmd), t0).expect("warned");
            assert!(!denied(&w), "{cmd}: {}", text(&w));
            assert!(text(&w).contains("You named b.rs") && text(&w).contains("session B"), "{cmd}: {}", text(&w));
        }
        // A folder, a glob and `.` still sweep files in unasked: refused.
        for (i, cmd) in ["git add sub", "git add sub/*.rs", "git commit -m x -- sub"].into_iter().enumerate() {
            // A refusal is remembered per file set, so each command gets a session of its own.
            let sid = format!("A{i}");
            assert!(denied(&check_commit(&store, &bash(&sid, root, cmd), t0).expect("refused")), "{cmd}");
        }
        // Named and swept together: only the swept one is refused, the named one is mentioned.
        let d = check_commit(&store, &bash("A", root, "git add b.rs sub"), t0 + 1).expect("refused");
        assert!(denied(&d) && text(&d).contains("sub/c.rs") && !text(&d).contains("b.rs,"), "{}", text(&d));
    }

    #[test]
    fn a_file_rewritten_since_the_last_recorded_edit_is_warned_about_not_refused() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let (store, root, t0) = (Store::new(s.path()), r.path(), now() + 10);
        edits_kept(&store, "B", root, "b.rs", t0);
        edits_kept(&store, "B", root, "sub/c.rs", t0);
        // Untouched since B's edit: B's claim is exact, so the sweep is refused.
        assert!(denied(&check_commit(&store, &bash("A", root, "git add -A"), t0).expect("refused")));
        // A generator rewrites one file outside any edit tool: B has no claim on what it holds now.
        let (r2, s2) = (repo(), tempfile::tempdir().unwrap());
        let (store2, root2) = (Store::new(s2.path()), r2.path());
        edits_kept(&store2, "B", root2, "b.rs", t0);
        std::fs::write(root2.join("b.rs"), "generated\n").unwrap();
        let w = check_commit(&store2, &bash("A", root2, "git add -A"), t0).expect("warned");
        assert!(!denied(&w), "{}", text(&w));
        assert!(text(&w).contains("b.rs changed on disk after") && text(&w).contains("session B"), "{}", text(&w));
        // An edit with no stored result (a Bash edit, a big file) cannot be compared, so it keeps its claim.
        edits(&store2, "B", root2, "sub/c.rs", t0);
        let d = check_commit(&store2, &bash("A", root2, "git add -A"), t0).expect("refused");
        assert!(denied(&d) && text(&d).contains("sub/c.rs") && !text(&d).contains("b.rs"), "{}", text(&d));
    }

    #[test]
    fn a_failed_build_names_other_sessions_uncommitted_files() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let root = r.path();
        let fail = |sid: &str, cwd: &Path, cmd: &str| json!({ "session_id": sid, "cwd": cwd.to_string_lossy(), "hook_event_name": "PostToolUseFailure", "tool_name": "Bash", "tool_input": { "command": cmd }, "error": "Exit code 101\nerror[E0425]", "is_interrupt": false });
        let t0 = now() + 10;
        // Nobody else edited anything: silent, without a git call.
        assert_eq!(decide(&store, &fail("A", root, "cargo test"), t0), ("build_fail", None));
        edits(&store, "B", root, "b.rs", t0);
        edits(&store, "B", root, "sub/c.rs", t0 + 5);
        edits(&store, "A", root, "a.rs", t0);
        // B's edit of a.rs was committed since: not a claim. A's own edits are never named.
        edits(&store, "C", root, "a.rs", 1);
        store.publish_peers(&BTreeMap::from([("B".to_owned(), Peer { name: Some("parser-fix".into()), codex: false })])).unwrap();
        let v = check_failed_build(&store, &fail("A", &root.join("sub"), "cd .. && rtk cargo test 2>&1 | tail"), t0 + 60).expect("named");
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUseFailure");
        let t = text(&v);
        assert!(t.starts_with(MARKER) && t.contains("\"parser-fix\"") && t.contains("b.rs, sub/c.rs") && !t.contains("a.rs") && !t.contains("session C"), "{t}");
        // The same set again: silent. A new file from B: said again.
        assert!(check_failed_build(&store, &fail("A", root, "cargo build"), t0 + 70).is_none());
        edits(&store, "B", root, "a.rs", t0 + 80);
        assert!(text(&check_failed_build(&store, &fail("A", root, "cargo build"), t0 + 90).unwrap()).contains("a.rs"));
        // An interrupt is not a failed build, and non-builds are not checked.
        let mut esc = fail("D", root, "cargo test");
        esc["is_interrupt"] = true.into();
        assert!(check_failed_build(&store, &esc, t0 + 90).is_none());
        assert!(check_failed_build(&store, &fail("D", root, "git status"), t0 + 90).is_none());
        assert!(check_failed_build(&store, &fail("D", root, "cargo test"), t0 + 90).is_some());
        // A PowerShell build is read as PowerShell: `\` in a path and `Set-Location` are understood.
        let mut ps = fail("E", root, &format!(r#"Set-Location '{}'; & "C:\x\cargo.exe" test 2>&1 | Select-Object -Last 5"#, root.join("sub").display()));
        ps["tool_name"] = "PowerShell".into();
        let (hook, out) = decide(&store, &ps, t0 + 90);
        assert_eq!(hook, "build_fail");
        assert!(text(&out.expect("named")).contains("sub/c.rs"));
        ps["tool_input"]["command"] = "Get-ChildItem; git status".into();
        assert!(check_failed_build(&store, &ps, t0 + 95).is_none());
    }

    #[test]
    fn says_to_wait_only_for_a_session_it_can_subscribe_to() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let mut store = Store::new(s.path());
        let root = r.path();
        let t0 = now() + 10;
        edits(&store, "B", root, "b.rs", t0);
        let named = BTreeMap::from([("B".to_owned(), Peer { name: Some("parser-fix".into()), codex: false })]);
        store.publish_peers(&named).unwrap();
        let fail = |sid: &str| json!({ "session_id": sid, "cwd": root.to_string_lossy(), "hook_event_name": "PostToolUseFailure", "tool_name": "Bash", "tool_input": { "command": "cargo test" } });
        let edit_warning = |store: &Store, sid: &str| text(&check_edit(store, &edit(sid, root, "b.rs", "PreToolUse"), t0).unwrap());
        // Messaging off: the lines are as without it.
        assert!(!edit_warning(&store, "A").contains("notify_when_idle"));
        assert!(!text(&check_failed_build(&store, &fail("A"), t0).unwrap()).contains("notify_when_idle"));
        store.wait_advice = true;
        assert!(edit_warning(&store, "C").contains("notify_when_idle"));
        assert!(text(&check_failed_build(&store, &fail("C"), t0).unwrap()).contains("notify_when_idle"));
        // A session with no name, or one no longer running, cannot be subscribed to.
        store.publish_peers(&BTreeMap::from([("B".to_owned(), Peer { name: None, codex: false })])).unwrap();
        assert!(!edit_warning(&store, "D").contains("notify_when_idle"));
        store.publish_peers(&BTreeMap::new()).unwrap();
        assert!(!text(&check_failed_build(&store, &fail("E"), t0).unwrap()).contains("notify_when_idle"));
    }

    /// ChatGPT has no `SendMessage`, and Claude's cannot reach a ChatGPT session: with one on either side the line names
    /// ccx's `send_message`, and how to subscribe with it.
    #[test]
    fn a_chatgpt_session_on_either_side_is_messaged_with_send_message() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let mut store = Store::new(s.path());
        store.wait_advice = true;
        let root = r.path();
        let t0 = now() + 10;
        edits(&store, "B", root, "b.rs", t0);
        let warning = |store: &Store, sid: &str| text(&check_edit(store, &edit(sid, root, "b.rs", "PreToolUse"), t0).unwrap());
        let peer = |name: &str, codex: bool| Peer { name: Some(name.into()), codex };
        store.publish_peers(&BTreeMap::from([("B".to_owned(), peer("parser-fix", false)), ("A".to_owned(), peer("me", false))])).unwrap();
        let claude = warning(&store, "A");
        assert!(claude.contains("with SendMessage to \"parser-fix\"") && claude.contains("and no message)"), "{claude}");
        store.publish_peers(&BTreeMap::from([("B".to_owned(), peer("parser-fix", true)), ("C".to_owned(), peer("me", false))])).unwrap();
        let to_chatgpt = warning(&store, "C");
        assert!(to_chatgpt.contains("with send_message to \"parser-fix\"") && to_chatgpt.contains("no `text`") && !to_chatgpt.contains("SendMessage"), "{to_chatgpt}");
        store.publish_peers(&BTreeMap::from([("B".to_owned(), peer("parser-fix", false)), ("D".to_owned(), peer("me", true))])).unwrap();
        let to_me = warning(&store, "D");
        assert!(to_me.contains("with send_message to \"parser-fix\""), "a ChatGPT reader has only send_message");
        assert!(claude.contains("(Bash)") && !claude.contains("`& "), "{claude}");
        assert!(to_me.contains("`& '") && to_me.contains("<paths> | Out-String` (PowerShell, with escalated permissions)"), "its shell is PowerShell: {to_me}");
    }

    #[test]
    fn hook_logs_cost_and_records_through_decide() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let (hook, out) = decide(&store, &edit("A", r.path(), "a.rs", "PostToolUse"), 5);
        assert_eq!((hook, out), ("edit_post", None));
        assert_eq!(store.records().len(), 1);
        assert_eq!(decide(&store, &bash("A", r.path(), "git status"), 5), ("commit", None));
        assert_eq!(outcome(&Some(context("abc".into()))), ("warn", 3));
        assert_eq!(outcome(&Some(deny("abcd".into()))), ("deny", 4));
        store.log("A", "edit_pre", "pass", Instant::now(), 0);
        let l: Value = serde_json::from_str(std::fs::read_to_string(store.log_file()).unwrap().lines().next().unwrap()).unwrap();
        assert_eq!((l["h"].as_str(), l["o"].as_str()), (Some("edit_pre"), Some("pass")));
    }

    #[test]
    fn hook_groups_filter_bash_by_rule() {
        assert!(hook_groups(None, None).is_empty());
        let g = hook_groups(Some("guard"), None);
        assert_eq!(g.len(), 5);
        let post = &g.iter().find(|(e, _)| e == "PostToolUse").unwrap().1;
        assert_eq!(post["hooks"][0]["async"], true);
        let pre = &g.iter().find(|(e, v)| e == "PreToolUse" && v["matcher"] == EDIT_TOOLS).unwrap().1;
        assert!(pre["hooks"][0].get("async").is_none());
        let bash = &g.iter().find(|(e, v)| e == "PreToolUse" && v["matcher"] == "Bash").unwrap().1;
        assert_eq!(bash["hooks"][0]["if"], "Bash(*git*add*)");
        assert_eq!(bash["hooks"][1]["if"], "Bash(*git*commit*)");
        // Every spelling `git_ops` reads must also start the hook.
        for cmd in ["git add x", "git commit", "rtk git commit -am x", "rtk proxy git add .", "git -C sub commit", "git.exe -c a=b stage x"] {
            assert!(bash["hooks"].as_array().unwrap().iter().any(|h| ccx_config::rules::glob(h["if"].as_str().unwrap().trim_start_matches("Bash(").trim_end_matches(')'), cmd)), "{cmd}");
        }
        // The commit guard reads Bash only; a failed build is looked at in both shells, by one hook each.
        assert!(!g.iter().any(|(e, v)| e == "PreToolUse" && v["matcher"] == "PowerShell"));
        let fails: Vec<&Value> = g.iter().filter(|(e, _)| e == "PostToolUseFailure").map(|(_, v)| v).collect();
        assert_eq!(fails.iter().map(|v| v["matcher"].as_str().unwrap()).collect::<Vec<_>>(), ["Bash", "PowerShell"]);
        let l = hook_groups(None, Some("lock"));
        let events = ["PreToolUse", "PostToolUse", "PostToolUseFailure", "PermissionDenied"];
        assert_eq!(l.iter().map(|(e, _)| e.as_str()).collect::<Vec<_>>(), events.iter().flat_map(|e| [*e, *e]).collect::<Vec<_>>());
        for (event, v) in &l {
            assert!(crate::build_lock::TOOLS.contains(&v["matcher"].as_str().unwrap()));
            assert_eq!(v["hooks"][0]["async"].as_bool().unwrap_or(false), event != "PreToolUse", "only taking the lock is waited for: {v}");
        }
        for v in fails.into_iter().chain(l.iter().map(|(_, v)| v)) {
            let hooks = v["hooks"].as_array().unwrap();
            assert!(hooks.len() == 1 && hooks[0].get("if").is_none(), "one process a call, whatever the command: {v}");
        }
        assert_eq!(l[0].1["hooks"][0]["timeout"], crate::build_lock::HOOK_TIMEOUT_SECS);
        assert_eq!(l[1].1["hooks"][0]["timeout"], crate::build_lock::HOOK_TIMEOUT_SECS);
    }

    #[test]
    fn peers_of_an_exited_ccx_are_ignored() {
        let s = tempfile::tempdir().unwrap();
        let store = Store::new(s.path());
        store.publish_peers(&BTreeMap::from([("B".to_owned(), Peer { name: Some("x".into()), codex: false })])).unwrap();
        assert_eq!(store.peers().len(), 1);
        std::fs::write(store.peers_file(), json!({ "pid": u32::MAX - 1, "sessions": { "B": { "name": "x" } } }).to_string()).unwrap();
        assert!(store.peers().is_empty());
    }

    #[test]
    fn prunes_old_lines_past_the_size_limit() {
        let s = tempfile::tempdir().unwrap();
        let store = Store::new(s.path());
        let pad = "x".repeat(2000);
        for i in 0..600 {
            store.add(&Rec::new(if i < 590 { 1 } else { KEEP_SECS * 3 }, "S", Kind::Edit, format!("{pad}{i}")));
        }
        store.prune(KEEP_SECS * 3);
        assert_eq!(store.records().len(), 10);
    }
}
