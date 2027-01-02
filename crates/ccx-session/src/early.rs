//! A process started ahead of its message, while the user still writes it, and what has to be undone when the message
//! never comes: the separate copy the CLI made, or the new time on a saved session's file.

use ccx_git::{free_worktree_name, head_sha, remove_unused_worktree, Unused};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What an early start leaves behind (checked with CLI 2.1.358). `Session` undoes it if it is dropped unused.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Early {
    /// `claude --worktree <name>` makes the copy at once.
    Copy(EarlyCopy),
    /// `claude --resume` writes the session's title to its file again while starting, and nothing more until a message
    /// comes. That gives the file a new time, so the session would look just used: first in every list, and what
    /// `claude --continue` picks. `bytes` is its size before.
    Reopened { file: PathBuf, modified: SystemTime, bytes: u64 },
}

/// A copy made for a message that has not come yet. ccx names it, so it knows what to take away.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EarlyCopy {
    /// The main checkout.
    root: PathBuf,
    pub name: String,
    /// The commit it starts from.
    commit: String,
    /// The commit the main checkout was at then. The same one, unless a setting has the CLI start its copies elsewhere.
    main: String,
    /// The process that makes it and would work in it.
    pid: u32,
    /// The folder of notes, one per unused copy, for clearing up after a crash ([`clear_leftovers`]).
    notes: PathBuf,
}

impl Early {
    /// For a new session in a separate copy of the checkout `cwd` is in. `None` where the copy could not be taken back
    /// by name: in a worktree, a submodule, a repository without a commit, or no repository.
    pub fn copy(cwd: &Path, notes: &Path) -> Option<Early> {
        let root = cwd.ancestors().find(|d| d.join(".git").exists()).filter(|d| d.join(".git").is_dir())?;
        let commit = head_sha(root)?;
        let name = free_worktree_name(root)?;
        Some(Early::Copy(EarlyCopy { root: root.to_path_buf(), name, main: commit.clone(), commit, pid: 0, notes: notes.to_path_buf() }))
    }

    /// For a saved session, whose history is `file`.
    pub fn reopened(file: PathBuf) -> Option<Early> {
        let m = std::fs::metadata(&file).ok()?;
        Some(Early::Reopened { modified: m.modified().ok()?, bytes: m.len(), file })
    }

    /// The process runs: note the copy it is about to make.
    pub(crate) fn started(&mut self, pid: u32) {
        if let Early::Copy(c) = self {
            c.pid = pid;
            c.write_note();
        }
    }

    /// The CLI is ready. A copy is complete, and its own commit counts from now on: the main checkout may have moved
    /// between the start and the copy. A saved session's file has been written to and is not touched again before a
    /// message, so nobody gets to see the new time.
    pub(crate) fn ready(&mut self) {
        match self {
            Early::Copy(c) => {
                if let Some(commit) = head_sha(&c.path()).filter(|h| *h != c.commit && c.path().join(".git").is_file()) {
                    (c.commit, c.main) = (commit, head_sha(&c.root).unwrap_or_default());
                    c.write_note();
                }
            }
            Early::Reopened { file, modified, bytes } => set_time_back(file, *modified, *bytes),
        }
    }

    /// A message came: what was made stays.
    pub(crate) fn used(&self) {
        if let Early::Copy(c) = self {
            c.drop_note();
        }
    }

    /// A process started now would begin from something else: the main checkout has moved on from the commit the copy was
    /// made from, or another app has gone on with the saved session.
    pub(crate) fn outdated(&self) -> bool {
        match self {
            Early::Copy(c) => head_sha(&c.root).is_some_and(|h| h != c.main),
            Early::Reopened { file, bytes, .. } => went_on(file, *bytes),
        }
    }

    /// The process has ended and no message came. Slow (git runs), so never on the UI thread.
    pub(crate) fn undo(&self) {
        match self {
            Early::Copy(c) => c.take_away(),
            Early::Reopened { file, modified, bytes } => set_time_back(file, *modified, *bytes),
        }
    }
}

/// Give the saved session `file` its old time, unless somebody has used it since: then the new one is right.
fn set_time_back(file: &Path, modified: SystemTime, bytes: u64) {
    if went_on(file, bytes) {
        return;
    }
    if let Err(e) = std::fs::OpenOptions::new().append(true).open(file).and_then(|f| f.set_modified(modified)) {
        ccx_log::warn!("could not set the time of {} back: {e}", file.display());
    }
}

/// Another app has added a message to the saved session `file` since it was `bytes` long. Without one the CLI adds only
/// lines of other kinds (the title, what a start hook said). Reads no further than the first message.
pub fn went_on(file: &Path, bytes: u64) -> bool {
    let Ok(mut f) = std::fs::File::open(file) else { return false };
    match f.metadata().map(|m| m.len()) {
        Ok(len) if len < bytes => return true, // written anew
        Ok(len) if len > bytes => {}
        _ => return false,
    }
    let message = |line: &[u8]| serde_json::from_slice::<serde_json::Value>(line).is_ok_and(|v| matches!(v["type"].as_str(), Some("user" | "assistant")));
    f.seek(SeekFrom::Start(bytes)).is_ok() && BufReader::new(f).split(b'\n').map_while(Result::ok).any(|l| message(&l))
}

impl EarlyCopy {
    pub fn path(&self) -> PathBuf {
        self.root.join(".claude").join("worktrees").join(&self.name)
    }

    fn note(&self) -> PathBuf {
        self.notes.join(format!("{}.json", self.name))
    }

    fn write_note(&self) {
        let text = serde_json::to_string(self).unwrap_or_default();
        if let Err(e) = std::fs::create_dir_all(&self.notes).and_then(|()| std::fs::write(self.note(), text)) {
            ccx_log::warn!("could not note the early copy {}: {e}", self.name);
        }
    }

    fn drop_note(&self) {
        let _ = std::fs::remove_file(self.note());
    }

    fn take_away(&self) {
        match remove_unused_worktree(&self.root, &self.path(), &self.commit) {
            Ok(Unused::Removed) => ccx_log::info!("early copy {} removed: no message came", self.name),
            Ok(Unused::InUse) => ccx_log::info!("early copy {} stays: there is work in it", self.name),
            Err(e) => {
                // The note stays, so the next start of ccx tries again.
                ccx_log::warn!("early copy {} could not be removed: {e}", self.name);
                return;
            }
        }
        self.drop_note();
    }
}

/// Take away the unused copies a ccx that crashed or was closed left behind. A copy whose process still runs belongs to
/// another ccx (or was handed to this one) and is left alone. Slow: run it on a worker.
pub fn clear_leftovers(notes: &Path) {
    for file in std::fs::read_dir(notes).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")) {
        let noted = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str::<EarlyCopy>(&t).ok());
        // The name becomes part of a path that is deleted, so only the kind ccx gives counts.
        let Some(c) = noted.filter(|c| !c.name.is_empty() && c.name.chars().all(|ch| ch.is_ascii_lowercase() || ch == '-')) else {
            let _ = std::fs::remove_file(&file);
            continue;
        };
        if !ccx_proc::is_alive(c.pid) {
            EarlyCopy { notes: notes.to_path_buf(), ..c }.take_away();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn git(dir: &Path, args: &[&str]) -> String {
        let o = ccx_git::run(dir, args).unwrap();
        assert!(o.ok, "git {args:?}: {}", o.stderr);
        o.stdout.trim().to_owned()
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "a\n").unwrap();
        std::fs::write(d.path().join(".gitignore"), ".claude/\n").unwrap();
        for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"], &["add", "."], &["commit", "-qm", "start"]] {
            git(d.path(), a);
        }
        d
    }

    /// What the CLI does for `--worktree <name>`.
    fn make(c: &EarlyCopy, from: &str) {
        git(&c.root, &["worktree", "add", "-q", "-b", &format!("worktree-{}", c.name), c.path().to_str().unwrap(), from]);
    }

    fn planned(cwd: &Path, notes: &Path) -> EarlyCopy {
        match Early::copy(cwd, notes) {
            Some(Early::Copy(c)) => c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_copy_is_only_planned_where_it_can_be_taken_back() {
        let (d, notes) = (repo(), tempfile::tempdir().unwrap());
        std::fs::create_dir(d.path().join("sub")).unwrap();
        assert_eq!(planned(&d.path().join("sub"), notes.path()).root, d.path(), "the copy is of the whole checkout");
        let wt = ccx_git::add_worktree(d.path(), "w1").unwrap();
        assert!(Early::copy(&wt, notes.path()).is_none(), "in a worktree");
        let empty = tempfile::tempdir().unwrap();
        git(empty.path(), &["init", "-q"]);
        assert!(Early::copy(empty.path(), notes.path()).is_none(), "nothing to copy yet");
    }

    #[test]
    fn a_copy_is_outdated_once_the_main_checkout_has_moved_on() {
        let (d, notes) = (repo(), tempfile::tempdir().unwrap());
        let c = planned(d.path(), notes.path());
        let mut early = Early::Copy(c.clone());
        assert!(!early.outdated());
        git(d.path(), &["commit", "-q", "--allow-empty", "-m", "more"]);
        assert!(early.outdated());
        // It was only made after that commit, so it is not.
        make(&c, "HEAD");
        early.ready();
        assert!(!early.outdated());
    }

    /// Otherwise it would be made again and again.
    #[test]
    fn a_copy_that_starts_at_another_commit_is_not_outdated_for_that() {
        let (d, notes) = (repo(), tempfile::tempdir().unwrap());
        git(d.path(), &["commit", "-q", "--allow-empty", "-m", "more"]);
        let c = planned(d.path(), notes.path());
        let mut early = Early::Copy(c.clone());
        early.started(0);
        make(&c, "HEAD~1");
        early.ready();
        assert!(!early.outdated());
        early.undo();
        assert!(!c.path().exists() && !c.note().exists(), "and it can still be told to be unused");
        git(d.path(), &["commit", "-q", "--allow-empty", "-m", "and more"]);
        assert!(early.outdated());
    }

    #[test]
    fn copies_left_by_a_crash_are_cleared_and_running_ones_stay() {
        let (d, notes) = (repo(), tempfile::tempdir().unwrap());
        let mut made = Vec::new();
        for pid in [std::process::id(), 0] {
            let mut early = Early::copy(d.path(), notes.path()).unwrap();
            early.started(pid);
            let Early::Copy(c) = early else { unreachable!() };
            make(&c, "HEAD");
            made.push(c);
        }
        std::fs::write(notes.path().join("broken.json"), "{").unwrap();
        let out = tempfile::tempdir().unwrap();
        let bad = EarlyCopy { name: format!("../../../{}", out.path().file_name().unwrap().to_string_lossy()), ..made[1].clone() };
        std::fs::write(notes.path().join("bad.json"), serde_json::to_string(&bad).unwrap()).unwrap();
        clear_leftovers(notes.path());
        assert!(made[0].path().exists() && made[0].note().exists(), "its process still runs");
        assert!(!made[1].path().exists() && !made[1].note().exists());
        assert!(git(d.path(), &["branch", "--list", &format!("worktree-{}", made[1].name)]).is_empty());
        assert!(out.path().exists(), "a name that leads out of the folder is never followed");
        assert_eq!(std::fs::read_dir(notes.path()).unwrap().count(), 1, "notes that say nothing are dropped");
    }

    #[test]
    fn a_reopened_session_gets_its_time_back_unless_another_app_went_on_with_it() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("s.jsonl");
        let first = "{\"type\":\"user\",\"message\":{}}\n";
        std::fs::write(&file, first).unwrap();
        let old = SystemTime::now() - Duration::from_secs(86_400);
        let time = || std::fs::metadata(&file).unwrap().modified().unwrap();
        let open = || std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        open().set_modified(old).unwrap();
        let mut early = Early::reopened(file.clone()).unwrap();
        assert!(!early.outdated());
        // What the CLI adds while it starts.
        std::fs::write(&file, format!("{first}{{\"type\":\"custom-title\",\"customTitle\":\"a user\"}}\n")).unwrap();
        early.ready();
        assert_eq!(time(), old, "at once, not only when it ends");
        open().set_modified(SystemTime::now()).unwrap();
        early.undo();
        assert_eq!(time(), old);
        assert!(!early.outdated());

        std::fs::write(&file, format!("{first}{{\"type\":\"custom-title\"}}\n{{\"type\":\"user\"}}\n")).unwrap();
        early.undo();
        assert!(time() > old && early.outdated(), "another app went on with it");
        std::fs::write(&file, "").unwrap();
        assert!(early.outdated(), "written anew");
        assert!(Early::reopened(d.path().join("gone.jsonl")).is_none());
    }
}
