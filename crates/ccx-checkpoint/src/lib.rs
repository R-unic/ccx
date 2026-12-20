//! ccx-owned file checkpoints (design: `docs/design/interface.md`).
//!
//! Before a file-touching tool runs, the caller [`Checkpoints::track`]s the target path: its current bytes go into a
//! content-addressed blob store (deduplicated, size-capped) and the checkpoint remembers "this file looked like X". When
//! the tool finishes, [`Checkpoints::finish`] records what the file looks like now. A checkpoint is anchored to a user
//! message id, so the UI never depends on list positions.
//!
//! Restoring never overwrites silently: [`Checkpoints::plan_rewind`] / [`Checkpoints::plan_undo`] compare each file with
//! what we last wrote, and a file changed since is reported as [`Status::ModifiedSince`]. [`Checkpoints::apply`] only
//! overwrites those when the caller lists them in `overwrite` (after the user saw a warning).
//!
//! Limits (same caveat as the CLI): changes made by Bash (`sed -i`, builds, `git`) are not tracked unless the file was
//! tracked first.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Files larger than this are not snapshotted; the UI says so instead of pretending they can be restored.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Tools whose input names files we snapshot first.
pub fn edit_paths(tool: &str, input: &serde_json::Value, cwd: &Path) -> Vec<PathBuf> {
    if !matches!(tool, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
        return Vec::new();
    }
    ["file_path", "notebook_path"]
        .iter()
        .find_map(|k| input.get(*k).and_then(|v| v.as_str()))
        .map(|p| vec![cwd.join(p)]) // `join` keeps an absolute path as is
        .unwrap_or_default()
}

/// Content hash (hex SHA-256) naming a blob.
pub type Hash = String;

fn hash_of(bytes: &[u8]) -> Hash {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Do two spellings name one file? Windows ignores case, and the model's tool calls do not keep it consistently.
fn same_path(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| p.components().collect::<PathBuf>().to_string_lossy().to_lowercase();
    a == b || (cfg!(windows) && key(a) == key(b))
}

/// What a file looked like at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileState {
    Absent,
    Blob(Hash),
    /// Too large (or unreadable) to snapshot: restore is not possible.
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: PathBuf,
    pub before: FileState,
    /// Filled by [`Checkpoints::finish`]; `None` while the tool is running or if the turn was interrupted.
    pub after: Option<FileState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Stable id of the user message this checkpoint belongs to.
    pub anchor: String,
    pub files: Vec<FileRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Safe: the file is as we left it (or already at the target).
    Clean,
    /// Changed since our last write (by the user or another program): needs an explicit overwrite.
    ModifiedSince,
    /// No snapshot exists, so it cannot be restored.
    CannotRestore,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub path: PathBuf,
    /// State to restore: `Absent` means delete the file.
    pub target: FileState,
    pub status: Status,
    /// Already equal to the target, nothing to do.
    pub noop: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub actions: Vec<Action>,
}

impl Plan {
    /// Files that would really change on disk (for "3 files will be restored").
    pub fn changing(&self) -> usize {
        self.actions.iter().filter(|a| !a.noop && a.status != Status::CannotRestore).count()
    }
    pub fn conflicts(&self) -> Vec<&Action> {
        self.actions.iter().filter(|a| a.status == Status::ModifiedSince && !a.noop).collect()
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub restored: Vec<PathBuf>,
    pub skipped_conflict: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
}

#[derive(Serialize, Deserialize, Default)]
struct Index {
    checkpoints: Vec<Checkpoint>,
}

/// All checkpoints of one session, backed by a directory: `blobs/<hash>` plus `index.json`.
pub struct Checkpoints {
    dir: PathBuf,
    index: Index,
}

impl Checkpoints {
    /// Open (or create) the store at `dir`, loading `index.json` if present.
    pub fn open(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(dir.join("blobs"))?;
        let index = match fs::read(dir.join("index.json")) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Index::default(),
            Err(e) => return Err(e),
        };
        Ok(Self { dir, index })
    }

    pub fn checkpoints(&self) -> &[Checkpoint] {
        &self.index.checkpoints
    }

    /// Start the checkpoint for a user message (idempotent for the same anchor as the latest one).
    pub fn begin(&mut self, anchor: &str) -> io::Result<()> {
        if self.index.checkpoints.last().is_some_and(|c| c.anchor == anchor) {
            return Ok(());
        }
        self.index.checkpoints.push(Checkpoint { anchor: anchor.to_owned(), files: Vec::new() });
        self.save()
    }

    /// Snapshot `path` before a tool changes it. Only the first call per file per checkpoint counts (the "before" of
    /// the turn). No-op when no checkpoint has begun.
    pub fn track(&mut self, path: &Path) -> io::Result<()> {
        let Some(last) = self.index.checkpoints.last() else { return Ok(()) };
        if last.files.iter().any(|f| same_path(&f.path, path)) {
            return Ok(());
        }
        let before = self.capture(path)?;
        self.index.checkpoints.last_mut().unwrap().files.push(FileRecord { path: path.to_owned(), before, after: None });
        self.save()
    }

    /// Add a file that changed without being tracked first (a shell command wrote it), when its earlier content is
    /// known from elsewhere: `before` is the bytes it had (`None`: it did not exist). Its "after" is the file now.
    /// Ignored when the file is already in the checkpoint or no checkpoint has begun.
    pub fn record_external(&mut self, path: &Path, before: Option<&[u8]>) -> io::Result<()> {
        let Some(last) = self.index.checkpoints.last() else { return Ok(()) };
        if last.files.iter().any(|f| same_path(&f.path, path)) {
            return Ok(());
        }
        let before = match before {
            None => FileState::Absent,
            Some(b) if b.len() as u64 > MAX_FILE_BYTES => FileState::Untracked,
            Some(b) => self.store(b)?,
        };
        let after = self.capture(path)?;
        self.index.checkpoints.last_mut().unwrap().files.push(FileRecord { path: path.to_owned(), before, after: Some(after) });
        self.save()
    }

    /// Record what `path` looks like after the tool ran.
    pub fn finish(&mut self, path: &Path) -> io::Result<()> {
        let after = self.capture(path)?;
        if let Some(rec) = self.index.checkpoints.last_mut().and_then(|c| c.files.iter_mut().find(|f| same_path(&f.path, path))) {
            rec.after = Some(after);
            self.save()?;
        }
        Ok(())
    }

    /// Files a checkpoint changed, in first-touch order (the "Edited N files" card rows).
    pub fn files_of(&self, anchor: &str) -> Vec<&FileRecord> {
        self.index.checkpoints.iter().filter(|c| c.anchor == anchor).flat_map(|c| &c.files).collect()
    }

    /// Plan "restore files to how they were just before `anchor`'s message": every file touched by that checkpoint or
    /// any later one goes back to its earliest recorded `before`.
    pub fn plan_rewind(&self, anchor: &str) -> Plan {
        let Some(start) = self.index.checkpoints.iter().position(|c| c.anchor == anchor) else { return Plan::default() };
        self.plan(&self.index.checkpoints[start..])
    }

    /// Plan the Edited-files card Undo for one checkpoint (optionally a single file).
    pub fn plan_undo(&self, anchor: &str, only: Option<&Path>) -> Plan {
        let cps: Vec<Checkpoint> = self
            .index
            .checkpoints
            .iter()
            .filter(|c| c.anchor == anchor)
            .map(|c| Checkpoint { anchor: c.anchor.clone(), files: c.files.iter().filter(|f| only.is_none_or(|p| same_path(p, &f.path))).cloned().collect() })
            .collect();
        self.plan(&cps)
    }

    /// Where each file ended up when this session's last turn finished: the last recorded `after` per path, in
    /// first-touch order. A path whose last record has no `after` (interrupted turn) is left out.
    pub fn final_states(&self) -> Vec<(PathBuf, FileState)> {
        let mut out: Vec<(PathBuf, FileState)> = Vec::new();
        for f in self.index.checkpoints.iter().flat_map(|c| &c.files) {
            let slot = out.iter().position(|(p, _)| same_path(p, &f.path));
            match (&f.after, slot) {
                (Some(a), Some(i)) => out[i].1 = a.clone(),
                (Some(a), None) => out.push((f.path.clone(), a.clone())),
                (None, Some(i)) => {
                    out.remove(i);
                }
                (None, None) => {}
            }
        }
        out
    }

    /// Plan "put the files back the way this session left them" (a branch's last file state). Files already there are
    /// no-ops; a file changed since by anything other than this session's own recorded states is a conflict.
    pub fn plan_final(&self) -> Plan {
        let mut plan = Plan::default();
        for (p, target) in self.final_states() {
            let known: Vec<FileState> = self.index.checkpoints.iter().flat_map(|c| &c.files).filter(|f| same_path(&f.path, &p)).flat_map(|f| [Some(f.before.clone()), f.after.clone()]).flatten().collect();
            let current = self.capture(&p).unwrap_or(FileState::Untracked);
            let noop = current == target && target != FileState::Untracked;
            let status = if target == FileState::Untracked {
                Status::CannotRestore
            } else if noop || (current != FileState::Untracked && known.contains(&current)) {
                Status::Clean
            } else {
                Status::ModifiedSince
            };
            plan.actions.push(Action { path: p, target, status, noop });
        }
        plan
    }

    fn plan(&self, cps: &[Checkpoint]) -> Plan {
        let mut paths: Vec<&Path> = Vec::new();
        for f in cps.iter().flat_map(|c| &c.files) {
            if !paths.iter().any(|p| same_path(p, &f.path)) {
                paths.push(&f.path);
            }
        }
        let mut plan = Plan::default();
        for p in paths {
            let recs = cps.iter().flat_map(|c| c.files.iter().filter(move |f| same_path(&f.path, p)));
            let first = recs.clone().next().unwrap();
            // Clean = the file is in a state we recorded for it (a snapshot or a write of ours), e.g. after an earlier
            // partial rewind. If the latest record has no `after` (interrupted turn), what the tool wrote is unknown
            // and accepted; an older gap is not, since a later turn has recorded the file since.
            let known: Vec<FileState> = recs.clone().flat_map(|f| [Some(f.before.clone()), f.after.clone()]).flatten().collect();
            let unknown_after = recs.clone().last().is_some_and(|f| f.after.is_none());
            let current = self.capture(p).unwrap_or(FileState::Untracked);
            let target = first.before.clone();
            let noop = current == target && target != FileState::Untracked;
            let status = if target == FileState::Untracked {
                Status::CannotRestore
            } else if noop || unknown_after || (current != FileState::Untracked && known.contains(&current)) {
                Status::Clean
            } else {
                Status::ModifiedSince
            };
            plan.actions.push(Action { path: p.to_owned(), target, status, noop });
        }
        plan
    }

    /// Carry out a plan. Files in `overwrite` are restored even when changed since; other conflicts are skipped.
    pub fn apply(&self, plan: &Plan, overwrite: &HashSet<PathBuf>) -> Outcome {
        let mut out = Outcome::default();
        for a in plan.actions.iter().filter(|a| !a.noop) {
            match a.status {
                Status::CannotRestore => continue,
                Status::ModifiedSince if !overwrite.contains(&a.path) => {
                    out.skipped_conflict.push(a.path.clone());
                    continue;
                }
                _ => {}
            }
            let r = match &a.target {
                FileState::Absent => match fs::remove_file(&a.path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
                FileState::Blob(h) => fs::read(self.dir.join("blobs").join(h)).and_then(|b| {
                    if hash_of(&b) != *h {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "the snapshot is damaged"));
                    }
                    if let Some(parent) = a.path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&a.path, b)
                }),
                FileState::Untracked => continue,
            };
            match r {
                Ok(()) => out.restored.push(a.path.clone()),
                Err(e) => out.failed.push((a.path.clone(), e.to_string())),
            }
        }
        out
    }

    /// Drop checkpoints from `anchor` on (after a conversation rewind) so a later turn cannot restore stale state.
    pub fn truncate_from(&mut self, anchor: &str) -> io::Result<()> {
        if let Some(i) = self.index.checkpoints.iter().position(|c| c.anchor == anchor) {
            self.index.checkpoints.truncate(i);
            self.save()?;
        }
        Ok(())
    }

    /// Delete blobs no checkpoint refers to (run after truncation or pruning).
    pub fn gc(&self) -> io::Result<usize> {
        let live: HashSet<&str> = self
            .index
            .checkpoints
            .iter()
            .flat_map(|c| &c.files)
            .flat_map(|f| [Some(&f.before), f.after.as_ref()])
            .flatten()
            .filter_map(|s| if let FileState::Blob(h) = s { Some(h.as_str()) } else { None })
            .collect();
        let mut n = 0;
        for e in fs::read_dir(self.dir.join("blobs"))? {
            let e = e?;
            if !live.contains(e.file_name().to_string_lossy().as_ref()) {
                fs::remove_file(e.path())?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Text of a recorded state (`Absent` is empty). `None` for untracked or missing blobs.
    pub fn read_text(&self, st: &FileState) -> Option<String> {
        match st {
            FileState::Absent => Some(String::new()),
            FileState::Blob(h) => fs::read(self.dir.join("blobs").join(h)).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
            FileState::Untracked => None,
        }
    }

    fn capture(&self, path: &Path) -> io::Result<FileState> {
        match fs::metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FileState::Absent),
            Err(_) => return Ok(FileState::Untracked),
            Ok(m) if !m.is_file() || m.len() > MAX_FILE_BYTES => return Ok(FileState::Untracked),
            Ok(_) => {}
        }
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(_) => return Ok(FileState::Untracked),
        };
        self.store(&bytes)
    }

    /// Put `bytes` in the blob store (deduplicated).
    fn store(&self, bytes: &[u8]) -> io::Result<FileState> {
        let hash = hash_of(bytes);
        let blob = self.dir.join("blobs").join(&hash);
        // A blob of the wrong length was cut short. Writing aside and renaming leaves none half written.
        if !fs::metadata(&blob).is_ok_and(|m| m.len() == bytes.len() as u64) {
            let part = blob.with_extension("part");
            fs::write(&part, bytes)?;
            fs::rename(&part, &blob)?;
        }
        Ok(FileState::Blob(hash))
    }

    fn save(&self) -> io::Result<()> {
        let tmp = self.dir.join("index.json.tmp");
        fs::write(&tmp, serde_json::to_vec(&self.index).map_err(io::Error::other)?)?;
        fs::rename(tmp, self.dir.join("index.json"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct Env {
        _t: TempDir,
        work: PathBuf,
        cp: Checkpoints,
    }

    fn env() -> Env {
        let t = tempfile::tempdir().unwrap();
        let work = t.path().join("work");
        fs::create_dir_all(&work).unwrap();
        let cp = Checkpoints::open(t.path().join("cp")).unwrap();
        Env { _t: t, work, cp }
    }

    /// A tool edit as the app does it: track, change, finish.
    fn edit(e: &mut Env, name: &str, content: Option<&str>) -> PathBuf {
        let p = e.work.join(name);
        e.cp.track(&p).unwrap();
        match content {
            Some(c) => fs::write(&p, c).unwrap(),
            None => fs::remove_file(&p).unwrap(),
        }
        e.cp.finish(&p).unwrap();
        p
    }

    #[test]
    fn undo_restores_edit_and_deletes_created_file() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "one").unwrap();
        e.cp.begin("m1").unwrap();
        let a = edit(&mut e, "a.txt", Some("two"));
        let b = edit(&mut e, "b.txt", Some("new"));
        let plan = e.cp.plan_undo("m1", None);
        assert_eq!(plan.changing(), 2);
        assert!(plan.conflicts().is_empty());
        let out = e.cp.apply(&plan, &HashSet::new());
        assert_eq!(out.restored.len(), 2);
        assert_eq!(fs::read_to_string(&a).unwrap(), "one");
        assert!(!b.exists());
    }

    #[test]
    fn a_file_written_by_a_shell_command_can_be_added_afterwards_and_undone() {
        let mut e = env();
        e.cp.begin("m1").unwrap();
        let a = e.work.join("a.txt");
        let b = e.work.join("b.txt");
        fs::write(&a, "changed").unwrap();
        fs::write(&b, "new").unwrap();
        e.cp.record_external(&a, Some(b"original")).unwrap();
        e.cp.record_external(&b, None).unwrap();
        e.cp.record_external(&a, Some(b"ignored: already recorded")).unwrap();
        assert_eq!(e.cp.files_of("m1").len(), 2);
        let plan = e.cp.plan_undo("m1", None);
        assert!(plan.conflicts().is_empty());
        e.cp.apply(&plan, &HashSet::new());
        assert_eq!(fs::read_to_string(&a).unwrap(), "original");
        assert!(!b.exists());
    }

    #[test]
    fn only_first_snapshot_per_turn_counts() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "one").unwrap();
        e.cp.begin("m1").unwrap();
        let a = edit(&mut e, "a.txt", Some("two"));
        edit(&mut e, "a.txt", Some("three"));
        e.cp.apply(&e.cp.plan_undo("m1", None), &HashSet::new());
        assert_eq!(fs::read_to_string(a).unwrap(), "one");
    }

    #[test]
    fn rewind_goes_back_to_earliest_before_across_turns() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "v0").unwrap();
        e.cp.begin("m1").unwrap();
        edit(&mut e, "a.txt", Some("v1"));
        e.cp.begin("m2").unwrap();
        let a = edit(&mut e, "a.txt", Some("v2"));
        let c = edit(&mut e, "c.txt", Some("c"));
        // rewind to m2 keeps m1's change
        e.cp.apply(&e.cp.plan_rewind("m2"), &HashSet::new());
        assert_eq!(fs::read_to_string(&a).unwrap(), "v1");
        assert!(!c.exists());
        // rewind to m1 reaches v0 (m2's record is now stale-but-clean: current equals m1's after)
        let plan = e.cp.plan_rewind("m1");
        e.cp.apply(&plan, &HashSet::new());
        assert_eq!(fs::read_to_string(&a).unwrap(), "v0");
    }

    #[test]
    fn externally_modified_file_is_never_overwritten_silently() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "one").unwrap();
        e.cp.begin("m1").unwrap();
        let a = edit(&mut e, "a.txt", Some("two"));
        fs::write(&a, "edited by me").unwrap();
        let plan = e.cp.plan_undo("m1", None);
        assert_eq!(plan.conflicts().len(), 1);
        let out = e.cp.apply(&plan, &HashSet::new());
        assert_eq!(out.skipped_conflict, vec![a.clone()]);
        assert_eq!(fs::read_to_string(&a).unwrap(), "edited by me");
        // explicit overwrite goes through
        let out = e.cp.apply(&plan, &HashSet::from([a.clone()]));
        assert_eq!(out.restored, vec![a.clone()]);
        assert_eq!(fs::read_to_string(&a).unwrap(), "one");
    }

    #[test]
    fn final_plan_returns_files_to_the_session_s_last_state_and_respects_outside_edits() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "v0").unwrap();
        e.cp.begin("m1").unwrap();
        let a = edit(&mut e, "a.txt", Some("v1"));
        e.cp.begin("m2").unwrap();
        edit(&mut e, "a.txt", Some("v2"));
        let c = edit(&mut e, "c.txt", Some("c"));
        assert_eq!(e.cp.final_states().len(), 2);
        assert!(e.cp.plan_final().actions.iter().all(|x| x.noop), "as left: nothing to do");
        // Another branch moved the files on: a.txt is back at its start, c.txt is gone.
        fs::write(&a, "v0").unwrap();
        fs::remove_file(&c).unwrap();
        let plan = e.cp.plan_final();
        assert_eq!(plan.changing(), 2);
        assert!(plan.conflicts().is_empty(), "both are states this session recorded");
        e.cp.apply(&plan, &HashSet::new());
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&c).unwrap()), ("v2".to_owned(), "c".to_owned()));
        // A state this session never had is a conflict and is skipped without an explicit overwrite.
        fs::write(&a, "mine").unwrap();
        let plan = e.cp.plan_final();
        assert_eq!(plan.conflicts().len(), 1);
        let out = e.cp.apply(&plan, &HashSet::new());
        assert_eq!(out.skipped_conflict, vec![a.clone()]);
        assert_eq!(fs::read_to_string(&a).unwrap(), "mine");
    }

    #[test]
    fn undo_of_one_file_leaves_others() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "a0").unwrap();
        fs::write(e.work.join("b.txt"), "b0").unwrap();
        e.cp.begin("m1").unwrap();
        let a = edit(&mut e, "a.txt", Some("a1"));
        let b = edit(&mut e, "b.txt", Some("b1"));
        e.cp.apply(&e.cp.plan_undo("m1", Some(&a)), &HashSet::new());
        assert_eq!(fs::read_to_string(&a).unwrap(), "a0");
        assert_eq!(fs::read_to_string(&b).unwrap(), "b1");
    }

    #[test]
    fn deleted_file_is_recreated_and_second_undo_is_a_noop() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "keep me").unwrap();
        e.cp.begin("m1").unwrap();
        let a = edit(&mut e, "a.txt", None);
        let plan = e.cp.plan_undo("m1", None);
        e.cp.apply(&plan, &HashSet::new());
        assert_eq!(fs::read_to_string(&a).unwrap(), "keep me");
        assert_eq!(e.cp.plan_undo("m1", None).changing(), 0);
    }

    #[test]
    fn oversized_file_cannot_be_restored_and_is_reported() {
        let mut e = env();
        let big = e.work.join("big.bin");
        fs::write(&big, vec![0u8; (MAX_FILE_BYTES + 1) as usize]).unwrap();
        e.cp.begin("m1").unwrap();
        e.cp.track(&big).unwrap();
        fs::write(&big, "small").unwrap();
        let plan = e.cp.plan_undo("m1", None);
        assert_eq!(plan.actions[0].status, Status::CannotRestore);
        assert_eq!(plan.changing(), 0);
        e.cp.apply(&plan, &HashSet::new());
        assert_eq!(fs::read_to_string(&big).unwrap(), "small");
    }

    #[test]
    fn survives_reopen_and_gc_drops_truncated_blobs() {
        let mut e = env();
        fs::write(e.work.join("a.txt"), "one").unwrap();
        e.cp.begin("m1").unwrap();
        edit(&mut e, "a.txt", Some("two"));
        e.cp.begin("m2").unwrap();
        edit(&mut e, "a.txt", Some("three"));
        let dir = e.cp.dir.clone();
        let mut re = Checkpoints::open(&dir).unwrap();
        assert_eq!(re.checkpoints().len(), 2);
        assert_eq!(re.files_of("m2").len(), 1);
        re.truncate_from("m2").unwrap();
        assert_eq!(re.gc().unwrap(), 1); // "three" blob only; "two" is m1's after
        assert_eq!(re.checkpoints().len(), 1);
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;
    #[test]
    fn edit_paths_only_for_file_tools() {
        let v = serde_json::json!({"file_path":"src/a.rs"});
        assert_eq!(edit_paths("Edit", &v, Path::new("/w")), vec![Path::new("/w").join("src/a.rs")]);
        assert!(edit_paths("Bash", &serde_json::json!({"command":"ls"}), Path::new("/w")).is_empty());
    }
}
