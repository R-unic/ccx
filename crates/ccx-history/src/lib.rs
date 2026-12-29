//! Read-only index of the CLI's session history (`~/.claude/projects/<dir>/<session-id>.jsonl`), the `Backend` trait the
//! app talks to, and ccx's own small state file (pins, last environment, session names).
//!
//! Hard rule: nothing here ever writes to the CLI's history. Listing reads only the head and tail of each file, so
//! opening a folder with hundreds of large sessions stays cheap; full-text search is a separate, cancellable scan.
//!
//! Format facts (checked against real files, CLI 2.1.x): every line is a JSON object with a `type`. `user` lines carry
//! `cwd`, `sessionId`, `timestamp` and `message.content` (string or block array); `custom-title` lines
//! (`customTitle`) are appended when a session is renamed, the last one wins, and beats the CLI's generated `ai-title` (`aiTitle`); `last-prompt` carries `lastPrompt`.

mod branches;
mod index;
mod drafts;
pub mod quality;
pub mod speed;
mod state;

pub use index::{display_text, last_reply, lines_lossy, load_history, load_history_timed, load_history_with_images, load_messages, peer_entry, idle_notices_after, pending_tasks, task_running, HistoryEntry, PendingTask, SavedRow, recent_dirs, recent_sessions, scan_dir, search, session_name, session_path, Role, SearchHit, SessionInfo};
pub use drafts::{new_session_key, Draft, Drafts, QueuedDraft};
pub use branches::{assistant_text, read_lines, Divergence, Fork, Line, Node, Row, Tree};
pub use state::{move_item, AccountTag, State, StateError};

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// A project folder. The id is the canonical absolute path, so `C:\x`, `c:/x` and a short 8.3 path are one environment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Environment {
    pub id: PathBuf,
}

impl Environment {
    /// Canonicalise (falls back to the path as given when it does not exist) and strip the Windows `\\?\` prefix.
    pub fn from_path(p: impl AsRef<Path>) -> Self {
        Environment { id: canonical(p.as_ref()) }
    }

    pub fn name(&self) -> String {
        self.id.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.id.display().to_string())
    }
}

/// Folders not worth offering as environments: temp folders (probes, scratchpads, test runs), probe folders under a
/// `ccx-probe` directory, the Claude desktop app's own folders under `AppData\Roaming\Claude`, and git worktrees
/// (`claude --worktree` sessions under `.claude\worktrees`, or any folder whose `.git` is a file pointing elsewhere).
pub fn is_ephemeral(p: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let s = norm(p);
    let temp = [std::env::temp_dir(), canonical(&std::env::temp_dir())].map(|t| norm(&t));
    if temp.iter().any(|t| !t.is_empty() && (s == *t || s.starts_with(&format!("{t}\\")))) {
        return true;
    }
    let parts: Vec<&str> = s.split('\\').collect();
    let has = |a: &str, b: &str| parts.windows(2).any(|w| w[0] == a && w[1] == b);
    let generated = |c: &&str| *c == "ccx-probe" || *c == "scratchpad" || c.starts_with("scratchpad-");
    let desktop_app = parts.windows(3).any(|w| w == ["appdata", "roaming", "claude"]);
    if has("local", "temp") || has(".claude", "worktrees") || desktop_app || parts.iter().any(generated) {
        return true;
    }
    // A linked git worktree has a `.git` file ("gitdir: ...") instead of a folder.
    p.join(".git").is_file()
}

pub fn canonical(p: &Path) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = c.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => c,
    }
}

/// The project a folder belongs to: a git worktree maps to its main checkout (same subfolder), anything else to
/// itself. A `.claude\worktrees` folder maps by its path alone, so it still does after the worktree is removed.
pub fn project_of(p: &Path) -> PathBuf {
    let parts: Vec<_> = p.components().collect();
    let is = |i: usize, name: &str| parts[i].as_os_str().eq_ignore_ascii_case(name);
    if let Some(i) = (0..parts.len().saturating_sub(2)).find(|&i| is(i, ".claude") && is(i + 1, "worktrees")) {
        let mut out = canonical(&parts[..i].iter().collect::<PathBuf>());
        out.extend(&parts[i + 3..]);
        return out;
    }
    // Any other linked worktree: its `.git` file reads `gitdir: <main>/.git/worktrees/<name>`.
    let main = std::fs::read_to_string(p.join(".git")).ok().and_then(|s| {
        let gitdir = p.join(s.trim().strip_prefix("gitdir:")?.trim());
        let worktrees = gitdir.parent().filter(|d| d.file_name().is_some_and(|n| n == "worktrees"))?;
        let dot_git = worktrees.parent().filter(|d| d.file_name().is_some_and(|n| n == ".git"))?;
        dot_git.parent().map(Path::to_path_buf)
    });
    canonical(main.as_deref().unwrap_or(p))
}

/// Where sessions live. Only [`LocalBackend`] exists now; the trait is the seam for remote hosts later.
pub trait Backend: Send + Sync {
    /// Every environment that has at least one session, most recently used first.
    fn environments(&self) -> Vec<Environment>;
    /// Sessions of one environment (`None` = all), newest first.
    fn sessions(&self, env: Option<&Environment>) -> Vec<SessionInfo>;
    /// Full-text search over user and assistant text. Checks `cancel` between files.
    fn search(&self, query: &str, env: Option<&Environment>, cancel: &AtomicBool) -> Vec<SearchHit>;
}

pub struct LocalBackend {
    projects_dir: PathBuf,
}

impl LocalBackend {
    pub fn new(projects_dir: impl Into<PathBuf>) -> Self {
        Self { projects_dir: projects_dir.into() }
    }

    /// `~/.claude/projects` (read-only).
    pub fn default_dir() -> Option<PathBuf> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        Some(PathBuf::from(home).join(".claude").join("projects"))
    }

    fn all(&self) -> Vec<SessionInfo> {
        scan_dir(&self.projects_dir)
    }
}

impl Backend for LocalBackend {
    fn environments(&self) -> Vec<Environment> {
        let mut seen: Vec<Environment> = Vec::new();
        for s in self.all() {
            if !seen.contains(&s.env) {
                seen.push(s.env);
            }
        }
        seen
    }

    fn sessions(&self, env: Option<&Environment>) -> Vec<SessionInfo> {
        self.all().into_iter().filter(|s| env.map_or(true, |e| &s.env == e)).collect()
    }

    fn search(&self, query: &str, env: Option<&Environment>, cancel: &AtomicBool) -> Vec<SearchHit> {
        search(&self.sessions(env), query, cancel)
    }
}
