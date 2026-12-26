//! `ccx commit-mine -m <message> -- <paths>`: commit only this session's changes in a checkout that other sessions are
//! editing too (docs/design/sessions.md#commit-only-my-changes).
//!
//! A file no other session has a pending edit in is taken whole from the working tree. A shared file is rebuilt from
//! `HEAD` by merging in each of this session's edits (the before and after the guard's hooks stored). The commit is made
//! from a private index, so nothing another session staged goes in, and the shared index is then brought up to the new
//! `HEAD` for the committed paths. The working tree is never written. A named file that cannot be split safely is left
//! out and listed; the rest is committed.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::guard::{self, Kind, Other, Rec, Store};
use crate::guard_snap;

const USAGE: &str = "usage: ccx commit-mine -m <message> [-m <paragraph>] [-F <file>|-] [--session <id>] -- <paths>...";
/// Attempts when `HEAD` moves under a commit being built.
const ATTEMPTS: usize = 3;
/// How long to wait for the guard to open the window of the shell call this runs in.
const OPEN_CALL_WAIT: Duration = Duration::from_secs(2);
/// Heads the files a commit left out; also tells the log a `partial` run from a full one.
const LEFT_OUT: &str = "left out of the commit (none of their changes went in):";

#[derive(Debug, PartialEq)]
struct Args {
    session: Option<String>,
    message: Vec<String>,
    file: Option<String>,
    paths: Vec<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args { session: None, message: Vec::new(), file: None, paths: Vec::new() };
    let mut it = args.iter();
    let mut literal = false;
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| format!("{a} needs a value\n{USAGE}"));
        match a.as_str() {
            _ if literal => out.paths.push(a.clone()),
            "--" => literal = true,
            "-m" | "--message" => out.message.push(value()?),
            "-F" | "--file" => out.file = Some(value()?),
            "--session" => out.session = Some(value()?),
            _ if a.starts_with("--message=") => out.message.push(a["--message=".len()..].to_owned()),
            _ if a.starts_with('-') => return Err(format!("unknown option {a}\n{USAGE}")),
            _ => out.paths.push(a.clone()),
        }
    }
    if out.paths.is_empty() || (out.message.is_empty() && out.file.is_none()) {
        return Err(USAGE.into());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Git

struct Out {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Out {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }
    /// Both streams: hooks print to either.
    fn said(&self) -> String {
        let (a, b) = (String::from_utf8_lossy(&self.stdout), String::from_utf8_lossy(&self.stderr));
        [a.trim(), b.trim()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")
    }
}

/// Git in `root`, with paths taken literally and optionally on a private index.
struct Git {
    root: PathBuf,
    index: Option<PathBuf>,
}

impl Git {
    fn run(&self, args: &[&str]) -> Result<Out, String> {
        let git = ccx_proc::resolve_program("git").unwrap_or_else(|| PathBuf::from("git"));
        let mut spec = ccx_proc::SpawnSpec::new(git).cwd(&self.root).arg("--literal-pathspecs").args(args.iter().copied()).env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
        if let Some(i) = &self.index {
            spec = spec.env("GIT_INDEX_FILE", i);
        }
        let mut cmd = spec.command();
        cmd.stdin(std::process::Stdio::null());
        let o = cmd.output().map_err(|e| format!("could not run git: {e}"))?;
        Ok(Out { code: o.status.code().unwrap_or(-1), stdout: o.stdout, stderr: o.stderr })
    }

    /// [`Git::run`], failing on a non-zero exit.
    fn ok(&self, args: &[&str]) -> Result<Out, String> {
        let o = self.run(args)?;
        if o.code != 0 {
            return Err(format!("git {} failed: {}", args.first().unwrap_or(&""), o.said()));
        }
        Ok(o)
    }

    /// [`Git::ok`], trying again while another git holds the index lock.
    fn ok_when_unlocked(&self, args: &[&str]) -> Result<Out, String> {
        for _ in 0..50 {
            let o = self.run(args)?;
            if o.code == 0 || !String::from_utf8_lossy(&o.stderr).contains("index.lock") {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        self.ok(args)
    }

    fn head(&self) -> Result<Option<String>, String> {
        let o = self.run(&["rev-parse", "-q", "--verify", "HEAD"])?;
        Ok((o.code == 0).then(|| o.text()))
    }

    /// `(mode, object id)` of `rel` in a commit.
    fn in_tree(&self, commit: &str, rel: &str) -> Result<Option<(String, String)>, String> {
        let o = self.ok(&["ls-tree", "-z", commit, "--", rel])?;
        let t = String::from_utf8_lossy(&o.stdout);
        let mut w = t.split_whitespace();
        Ok(w.next().zip(w.nth(1)).map(|(m, id)| (m.to_owned(), id.to_owned())))
    }

    /// `(mode, object id)` of `rel` in the index (stage 0).
    fn in_index(&self, rel: &str) -> Result<Option<(String, String)>, String> {
        let o = self.ok(&["ls-files", "-s", "-z", "--", rel])?;
        let t = String::from_utf8_lossy(&o.stdout);
        let mut w = t.split_whitespace();
        Ok(w.next().zip(w.next()).map(|(m, id)| (m.to_owned(), id.to_owned())))
    }

    fn blob(&self, id: &str) -> Result<Vec<u8>, String> {
        Ok(self.ok(&["cat-file", "blob", id])?.stdout)
    }

    /// The content of `file` as git would store it at `rel` (line endings and filters applied).
    fn stored(&self, file: &Path, rel: &str) -> Result<Vec<u8>, String> {
        let id = self.ok(&["hash-object", "-w", &format!("--path={rel}"), "--", &file.to_string_lossy()])?.text();
        self.blob(&id)
    }

    fn entry(&self, mode: &str, id: &str, rel: &str) -> Result<(), String> {
        self.ok_when_unlocked(&["update-index", "--add", "--cacheinfo", mode, id, rel]).map(drop)
    }

    fn drop_entry(&self, rel: &str) -> Result<(), String> {
        self.ok_when_unlocked(&["update-index", "--force-remove", "--", rel]).map(drop)
    }
}

/// A folder for temporary files inside the git directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(git_dir: &Path) -> Result<Scratch, String> {
        let p = git_dir.join(format!("ccx-commit-{}", std::process::id()));
        std::fs::create_dir_all(&p).map_err(|e| {
            let sandbox = if e.kind() == std::io::ErrorKind::PermissionDenied && std::env::var_os("CODEX_THREAD_ID").is_some() { ". The sandbox keeps `.git` read-only: run the same command with escalated permissions" } else { "" };
            format!("could not create {}: {e}{sandbox}", p.display())
        })?;
        Ok(Scratch(p))
    }
    fn file(&self, name: &str, content: &[u8]) -> Result<PathBuf, String> {
        let p = self.0.join(name);
        std::fs::write(&p, content).map_err(|e| format!("could not write {}: {e}", p.display()))?;
        Ok(p)
    }
    /// Three-way merge: the change from `base` to `theirs` applied to `ours`. `None` on a conflict (or binary content).
    fn merge(&self, git: &Git, ours: &[u8], base: &[u8], theirs: &[u8]) -> Result<Option<Vec<u8>>, String> {
        if ours == base {
            return Ok(Some(theirs.to_vec()));
        }
        if base == theirs {
            return Ok(Some(ours.to_vec()));
        }
        let (o, b, t) = (self.file("ours", ours)?, self.file("base", base)?, self.file("theirs", theirs)?);
        let r = git.run(&["merge-file", "-p", "-q", &o.to_string_lossy(), &b.to_string_lossy(), &t.to_string_lossy()])?;
        Ok((r.code == 0).then_some(r.stdout))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Stored form

/// How git stores what is written at a path. Worked out once per file: asking git for every stored version costs two
/// processes each.
enum Form {
    AsIs,
    CrlfToLf,
    /// A filter or encoding is set for the path, so git is asked each time.
    Git(String),
}

impl Form {
    /// `committed` is the file as `HEAD` has it: git leaves a file committed with CRLF as it is.
    fn of(git: &Git, scratch: &Scratch, rel: &str, committed: &[u8]) -> Result<Form, String> {
        let o = git.ok(&["check-attr", "-z", "filter", "ident", "working-tree-encoding", "--", rel])?;
        // Triples of path, attribute and value.
        if String::from_utf8_lossy(&o.stdout).split('\0').skip(2).step_by(3).any(|v| v != "unspecified" && v != "unset") {
            return Ok(Form::Git(rel.to_owned()));
        }
        if committed.windows(2).any(|w| w == b"\r\n") {
            return Ok(Form::AsIs);
        }
        let probe = scratch.file("probe", b"a\r\nb\r\n")?;
        Ok(match git.stored(&probe, rel)?.as_slice() {
            b"a\nb\n" => Form::CrlfToLf,
            b"a\r\nb\r\n" => Form::AsIs,
            _ => Form::Git(rel.to_owned()),
        })
    }

    /// The content of `file` as it would be committed.
    fn read(&self, git: &Git, file: &Path) -> Result<Vec<u8>, String> {
        if let Form::Git(rel) = self {
            return git.stored(file, rel);
        }
        let b = std::fs::read(file).map_err(|e| format!("could not read {}: {e}", file.display()))?;
        if matches!(self, Form::AsIs) {
            return Ok(b);
        }
        let mut out = Vec::with_capacity(b.len());
        let mut it = b.iter().peekable();
        while let Some(&c) = it.next() {
            if !(c == b'\r' && it.peek() == Some(&&b'\n')) {
                out.push(c);
            }
        }
        Ok(out)
    }
}

/// The stored before and after of `edits`, those that continue one another joined into one change, and how many edits
/// have no stored content.
fn changes(store: &Store, edits: &[&Rec]) -> (Vec<(PathBuf, PathBuf)>, usize) {
    let mut runs: Vec<(&str, &str)> = Vec::new();
    let mut missing = 0;
    for r in edits {
        let kept = r.snap.as_ref().filter(|(b, a)| guard_snap::path_of(store.dir(), b).is_some() && guard_snap::path_of(store.dir(), a).is_some());
        match (kept, runs.last_mut()) {
            (None, _) => missing += 1,
            (Some((b, a)), Some(last)) if last.1 == b => last.1 = a,
            (Some((b, a)), _) => runs.push((b, a)),
        }
    }
    let paths = runs.into_iter().filter_map(|(b, a)| guard_snap::path_of(store.dir(), b).zip(guard_snap::path_of(store.dir(), a))).collect();
    (paths, missing)
}

// ---------------------------------------------------------------------------------------------------------------
// Plan

enum Take {
    /// The working tree's version (or its deletion).
    Whole,
    /// `HEAD` plus this session's edits. `partial` when the working tree holds more than that.
    Rebuilt { content: Vec<u8>, partial: bool },
}

struct File {
    rel: String,
    key: String,
    take: Take,
    /// Ledger edits of the file not yet committed, for working out whose the rest is.
    pending: Vec<Rec>,
}

#[derive(Default)]
struct Plan {
    files: Vec<File>,
    notes: Vec<String>,
    /// Named files that cannot be committed as this session's, with why. The rest is committed without them: before
    /// 2026-12-11 one such file stopped the whole commit, and Claude's next call was the same command without it.
    left: Vec<String>,
    /// A named path had no changes (said in `notes`).
    skipped: bool,
}

/// Uncommitted paths of the checkout, forward slashes, renames as a deletion and an addition.
fn changed(git: &Git) -> Result<Vec<String>, String> {
    let o = git.ok(&["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"])?;
    Ok(String::from_utf8_lossy(&o.stdout).split('\0').filter(|e| e.len() > 3).map(|e| e[3..].to_owned()).collect())
}

/// The changed files the arguments name, each with whether it was named itself (not through a folder), and a line for
/// each argument with nothing to commit (already committed, or no such path).
fn selected(root: &Path, cwd: &Path, paths: &[String], changed: &[String]) -> Result<(BTreeMap<String, bool>, Vec<String>), String> {
    let root_key = guard::key(&root.to_string_lossy());
    let root_key = root_key.trim_end_matches('/');
    let mut out: BTreeMap<String, bool> = BTreeMap::new();
    let mut skipped = Vec::new();
    for p in paths {
        let k = guard::key(&guard::absolute(cwd, p).to_string_lossy());
        let spec = match k.strip_prefix(root_key) {
            Some("") => String::new(),
            Some(t) if t.starts_with('/') => t.trim_matches('/').to_owned(),
            _ => return Err(format!("{p} is outside the repository at {}", root.display())),
        };
        let mut found = false;
        for c in changed {
            let l = c.to_lowercase();
            let named = l == spec;
            if named || spec.is_empty() || l.strip_prefix(&spec).is_some_and(|r| r.starts_with('/')) {
                *out.entry(c.clone()).or_default() |= named;
                found = true;
            }
        }
        if !found {
            let what = if guard::absolute(cwd, p).exists() { "has no uncommitted changes" } else { "does not exist" };
            skipped.push(format!("{p}: {what}; skipped."));
        }
    }
    Ok((out, skipped))
}

/// The file at `on_disk` (in its stored form) with each of `theirs` taken back out, newest first: what is left is this
/// session's part plus whatever no session has on record. `None` when one of their edits has no stored content or does
/// not come out cleanly (a later change touched its lines).
fn without(store: &Store, git: &Git, scratch: &Scratch, form: &Form, on_disk: &Path, theirs: &[&Rec]) -> Result<Option<Vec<u8>>, String> {
    let (runs, missing) = changes(store, theirs);
    if missing > 0 || runs.is_empty() {
        return Ok(None);
    }
    let mut content = form.read(git, on_disk)?;
    for (before, after) in runs.iter().rev() {
        match scratch.merge(git, &content, &form.read(git, after)?, &form.read(git, before)?)? {
            Some(m) => content = m,
            None => return Ok(None),
        }
    }
    Ok(Some(content))
}

/// The sessions behind `edits`, as session `me` reads them.
fn who(store: &Store, edits: &[&Rec], me: &str, now: u64) -> String {
    let mut os: Vec<Other> = edits.iter().map(|r| Other { sid: r.sid.clone(), ts: r.ts }).collect();
    os.sort_by_key(|o| std::cmp::Reverse(o.ts));
    guard::describe_all(&os, &store.peers(), me, now)
}

#[allow(clippy::too_many_arguments)]
fn plan(store: &Store, git: &Git, scratch: &Scratch, head: Option<&str>, sid: &str, cwd: &Path, paths: &[String], now: u64) -> Result<Plan, String> {
    let recs = store.records();
    let root_key = guard::key(&git.root.to_string_lossy());
    let (chosen, skipped) = selected(&git.root, cwd, paths, &changed(git)?)?;
    let mut out = Plan { skipped: !skipped.is_empty(), notes: skipped, ..Plan::default() };
    let refused = &mut out.left;
    for (rel, named) in chosen {
        let key = format!("{}/{}", root_key.trim_end_matches('/'), rel.to_lowercase());
        let since = guard::settled(&git.root, &rel, &key, &recs);
        let pending: Vec<&Rec> = guard::pending(&recs, &key).into_iter().filter(|r| r.ts >= since).collect();
        let (mine, theirs): (Vec<&Rec>, Vec<&Rec>) = pending.iter().copied().partition(|r| r.sid == sid);
        let owned: Vec<Rec> = pending.iter().map(|r| (*r).clone()).collect();
        if theirs.is_empty() {
            if mine.is_empty() {
                out.notes.push(format!("{rel}: taken whole; no session has an edit of it on record, so check it is yours."));
            }
            out.files.push(File { rel, key, take: Take::Whole, pending: owned });
            continue;
        }
        let others = who(store, &theirs, sid, now);
        if mine.is_empty() {
            let line = format!("{rel}: only another session changed it: {others}.");
            if named {
                refused.push(line);
            } else {
                out.notes.push(format!("{line} Left out."));
            }
            continue;
        }
        let on_disk = git.root.join(&rel);
        if !on_disk.is_file() {
            refused.push(format!("{rel}: deleted or renamed, but it also holds changes from {others}."));
            continue;
        }
        let head_bytes = match head.map(|h| git.in_tree(h, &rel)).transpose()?.flatten() {
            Some((_, id)) => git.blob(&id)?,
            None => Vec::new(),
        };
        let form = Form::of(git, scratch, &rel, &head_bytes)?;
        let (runs, unsplit) = changes(store, &mine);
        // Some of this session's part has no stored content (a shell edit): take the others' recorded edits out of the
        // working tree instead of adding this session's to `HEAD`.
        if unsplit > 0 {
            if let Some(content) = without(store, git, scratch, &form, &on_disk, &theirs)? {
                if content == head_bytes {
                    out.notes.push(format!("{rel}: nothing of yours left to commit."));
                    continue;
                }
                out.notes.push(format!("{rel}: some of your changes were made through a shell command, so the commit takes the file as it is on disk minus the recorded edits of {others}. Changes that no session made (a formatter or generator run by hand) would have gone in with yours."));
                let partial = content != form.read(git, &on_disk)?;
                out.files.push(File { rel, key, take: Take::Rebuilt { content, partial }, pending: owned });
                continue;
            }
        }
        let mut content = head_bytes.clone();
        let mut conflict = false;
        for (before, after) in &runs {
            match scratch.merge(git, &content, &form.read(git, before)?, &form.read(git, after)?)? {
                Some(m) => content = m,
                None => {
                    conflict = true;
                    break;
                }
            }
        }
        if conflict {
            refused.push(format!("{rel}: your changes touch lines that {others} wrote, so they cannot be separated. Message that session, or commit the file together with its changes."));
        } else if runs.is_empty() {
            refused.push(format!("{rel}: your changes to it were made through a shell command (or were not kept), so they cannot be separated from those of {others}, whose own edits are not all on record or overlap yours."));
        } else {
            if unsplit > 0 {
                out.notes.push(format!("{rel}: {unsplit} of your changes came from a shell command or were not kept, and are not in the commit."));
            }
            if content == head_bytes {
                out.notes.push(format!("{rel}: nothing of yours left to commit."));
                continue;
            }
            let partial = content != form.read(git, &on_disk)?;
            out.files.push(File { rel, key, take: Take::Rebuilt { content, partial }, pending: owned });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Commit

/// A merge, rebase and the like in progress would be finished by a commit here.
fn busy(git_dir: &Path) -> Option<&'static str> {
    [("MERGE_HEAD", "merge"), ("CHERRY_PICK_HEAD", "cherry-pick"), ("REVERT_HEAD", "revert"), ("rebase-merge", "rebase"), ("rebase-apply", "rebase")].iter().find(|(f, _)| git_dir.join(f).exists()).map(|(_, n)| *n)
}

/// The commit of `plan` on a private index. `None` when `HEAD` moved and it has to be planned again.
fn commit(git: &Git, private: &Git, scratch: &Scratch, head: Option<&str>, plan: &Plan, message: &Path) -> Result<Option<(String, String)>, String> {
    match head {
        Some(h) => private.ok(&["read-tree", h])?,
        None => private.ok(&["read-tree", "--empty"])?,
    };
    for f in &plan.files {
        match &f.take {
            Take::Whole => {
                private.ok(&["add", "-A", "--", &f.rel])?;
            }
            Take::Rebuilt { content, .. } => {
                let tmp = scratch.file("rebuilt", content)?;
                let id = git.ok(&["hash-object", "-w", "--no-filters", "--", &tmp.to_string_lossy()])?.text();
                let mode = match head.map(|h| git.in_tree(h, &f.rel)).transpose()?.flatten() {
                    Some((m, _)) => m,
                    None => "100644".into(),
                };
                private.entry(&mode, &id, &f.rel)?;
            }
        }
    }
    if git.head()?.as_deref() != head {
        return Ok(None);
    }
    let o = private.run(&["commit", "-q", "-F", &message.to_string_lossy()])?;
    if o.code != 0 {
        return Err(format!("git commit failed:\n{}", o.said()));
    }
    let new = git.head()?.ok_or("no HEAD after the commit")?;
    let parent = git.run(&["rev-parse", "-q", "--verify", &format!("{new}^")])?;
    let parent = (parent.code == 0).then(|| parent.text());
    if parent.as_deref() != head {
        // Another commit landed between the check and ours, whose tree lacks it. Take ours back (only if `HEAD` is
        // still ours) and build it again.
        if let Some(p) = &parent {
            git.ok(&["update-ref", "HEAD", p, &new])?;
        }
        return Ok(None);
    }
    Ok(Some((new, o.said())))
}

/// Bring the shared index up to `new` for the committed paths, keeping what someone else had staged there.
fn update_index(git: &Git, scratch: &Scratch, head: Option<&str>, new: &str, notes: &mut Vec<String>) -> Result<(), String> {
    let o = git.ok(&["diff-tree", "--root", "--no-commit-id", "--name-only", "--no-renames", "-r", "-z", new])?;
    for rel in String::from_utf8_lossy(&o.stdout).split('\0').filter(|p| !p.is_empty()) {
        let old = head.map(|h| git.in_tree(h, rel)).transpose()?.flatten();
        let now = git.in_tree(new, rel)?;
        let staged = git.in_index(rel)?;
        if staged == now {
            continue;
        }
        let mut next = now.clone();
        if staged != old {
            let merged = match (&old, &staged, &now) {
                (Some(o), Some(s), Some(n)) => scratch.merge(git, &git.blob(&s.1)?, &git.blob(&o.1)?, &git.blob(&n.1)?)?.map(|m| (n.0.clone(), m)),
                _ => None,
            };
            match merged {
                Some((mode, content)) => {
                    let tmp = scratch.file("staged", &content)?;
                    next = Some((mode, git.ok(&["hash-object", "-w", "--no-filters", "--", &tmp.to_string_lossy()])?.text()));
                }
                None => notes.push(format!("{rel}: what was staged for it clashed with this commit and is no longer staged (the file itself is unchanged).")),
            }
        }
        match next {
            Some((mode, id)) => git.entry(&mode, &id, rel)?,
            None => git.drop_entry(rel)?,
        }
    }
    Ok(())
}

/// What a partly committed file still holds, and whose it is.
fn leftover(store: &Store, git: &Git, scratch: &Scratch, new: &str, sid: &str, f: &File, now: u64) -> Result<String, String> {
    let committed = match git.in_tree(new, &f.rel)? {
        Some((_, id)) => git.blob(&id)?,
        None => Vec::new(),
    };
    let form = Form::of(git, scratch, &f.rel, &committed)?;
    let numstat = git.ok(&["diff", "--no-color", "--numstat", new, "--", &f.rel])?.text();
    let mut n = numstat.split_whitespace();
    let size = match (n.next(), n.next()) {
        (Some(a), Some(d)) => format!("+{a} -{d} lines"),
        _ => "changes".into(),
    };
    let theirs: Vec<&Rec> = f.pending.iter().filter(|r| r.sid != sid).collect();
    // Add every other session's edits to what was committed: whatever the working tree has beyond that is unclaimed.
    let (runs, missing) = changes(store, &theirs);
    let mut all = (missing == 0).then_some(committed);
    for (before, after) in &runs {
        let Some(content) = all.take() else { break };
        all = scratch.merge(git, &content, &form.read(git, before)?, &form.read(git, after)?)?;
    }
    let unclaimed = match all {
        Some(all) if all == form.read(git, &git.root.join(&f.rel))? => "",
        _ => " Some of it may be on no session's record: check it is not your own shell edits or formatting.",
    };
    Ok(format!("{}: left uncommitted {size}, changed by {}.{unclaimed}", f.rel, who(store, &theirs, sid, now)))
}

/// Do the commit. `Ok` is the report; `Err` says why nothing was committed. `partial` (setting `partial_commits`)
/// commits the rest when named files are left out or have no changes; otherwise any of those commits nothing.
pub fn commit_mine(store: &Store, cwd: &Path, sid: &str, message: &str, paths: &[String], partial: bool, now: u64) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("the commit message is empty".into());
    }
    let root = guard::repo_root(cwd).ok_or("not in a git repository")?;
    let git = Git { root, index: None };
    let git_dir = PathBuf::from(git.ok(&["rev-parse", "--absolute-git-dir"])?.text());
    if let Some(op) = busy(&git_dir) {
        return Err(format!("a {op} is in progress in this checkout"));
    }
    let scratch = Scratch::new(&git_dir)?;
    let private = Git { root: git.root.clone(), index: Some(scratch.0.join("index")) };
    let msg = scratch.file("message", message.as_bytes())?;
    for _ in 0..ATTEMPTS {
        let head = git.head()?;
        let mut plan = plan(store, &git, &scratch, head.as_deref(), sid, cwd, paths, now)?;
        if plan.files.is_empty() || (!partial && (!plan.left.is_empty() || plan.skipped)) {
            let why: Vec<String> = plan.left.iter().chain(&plan.notes).cloned().collect();
            return Err(if why.is_empty() { "nothing to commit".into() } else { why.join("\n") });
        }
        let Some((new, said)) = commit(&git, &private, &scratch, head.as_deref(), &plan, &msg)? else { continue };
        // From here on the commit exists: a failure is reported, never returned as "nothing committed".
        let mut notes = std::mem::take(&mut plan.notes);
        if let Err(e) = update_index(&git, &scratch, head.as_deref(), &new, &mut notes) {
            notes.push(format!("The commit is made, but the shared index could not be updated ({e}). Run `git reset -q -- <the committed paths>` before committing again."));
        }
        let subject = message.trim().lines().next().unwrap_or("");
        let mut report = vec![format!("committed {} {subject}", &new[..new.len().min(9)])];
        if !said.is_empty() {
            report.push(said);
        }
        for f in &plan.files {
            let partial = matches!(f.take, Take::Rebuilt { partial: true, .. });
            let how = match f.take {
                Take::Whole => "whole file",
                Take::Rebuilt { .. } if partial => "your hunks only",
                Take::Rebuilt { .. } => "all its changes are yours",
            };
            report.push(format!("  {} ({how})", f.rel));
            if partial {
                let mut rec = Rec::new(now, sid, Kind::Committed, f.key.clone());
                rec.commit = Some(new.clone());
                store.add(&rec);
                match leftover(store, &git, &scratch, &new, sid, f, now) {
                    Ok(l) => notes.push(l),
                    Err(e) => notes.push(format!("{}: still has uncommitted changes ({e}).", f.rel)),
                }
            }
        }
        if !plan.left.is_empty() {
            report.push(LEFT_OUT.into());
            report.extend(plan.left.iter().map(|l| format!("  {l}")));
            report.push("  If one of them belongs in this commit anyway, take it whole with the other session's changes: `git commit -m \"...\" -- <file>`.".into());
        }
        report.extend(notes);
        return Ok(report.join("\n"));
    }
    Err("HEAD kept moving while the commit was being built; try again".into())
}

/// The session whose shell this is: Codex sets `CODEX_THREAD_ID` for the commands it runs (codex-cli 0.179.0), Claude Code
/// `CLAUDE_CODE_SESSION_ID`. Codex's wins, since a ccx started from a Claude shell passes Claude's on to every child.
pub(crate) fn shell_session(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["CODEX_THREAD_ID", "CLAUDE_CODE_SESSION_ID"].into_iter().filter_map(var).find(|s| !s.is_empty())
}

/// `ccx commit-mine`: exit 0 when committed, 1 when not, 2 for a usage error.
pub fn run(args: Vec<String>) -> i32 {
    let t = Instant::now();
    let fail = |code: i32, text: &str| {
        let _ = writeln!(std::io::stderr(), "ccx commit-mine: {text}");
        code
    };
    let a = match parse(&args) {
        Ok(a) => a,
        Err(e) => return fail(2, &e),
    };
    // Without --session this runs inside one of the session's own shell calls, which name it.
    let in_call = a.session.is_none();
    let Some(sid) = a.session.filter(|s| !s.is_empty()).or_else(|| shell_session(|k| std::env::var(k).ok())) else {
        return fail(2, "no session id: run it from the agent's own shell, or pass --session <id>");
    };
    let mut message = a.message.join("\n\n");
    if let Some(f) = &a.file {
        let read = if f == "-" {
            let mut s = String::new();
            std::io::stdin().read_to_string(&mut s).map(|_| s)
        } else {
            std::fs::read_to_string(f)
        };
        match read {
            Ok(s) => message = if message.is_empty() { s } else { format!("{message}\n\n{s}") },
            Err(e) => return fail(2, &format!("cannot read the message from {f}: {e}")),
        }
    }
    let (Some(dir), Ok(cwd)) = (Store::default_dir(), std::env::current_dir()) else { return fail(1, "no APPDATA folder or working directory") };
    let store = Store::new(dir);
    let settings = crate::settings::Settings::load();
    // Shell edits made earlier in this same call (`sed -i ... && ccx commit-mine ...`) reach the ledger only when the
    // call ends: take them now. The guard's Pre hook opens the call's window asynchronously, so it is waited for a
    // moment, but only when the guard is on to write one.
    if settings.conflict_guard && std::env::var_os("CCX_NO_GUARD").is_none() {
        if let Some(root) = guard::repo_root(&cwd) {
            crate::guard_bash::record_open(&store, &sid, &root, if in_call { OPEN_CALL_WAIT } else { Duration::ZERO });
        }
    }
    let partial = settings.partial_commits;
    let (code, outcome, chars) = match commit_mine(&store, &cwd, &sid, &message, &a.paths, partial, guard::now()) {
        Ok(report) => {
            let _ = writeln!(std::io::stdout(), "{report}");
            (0, if report.contains(LEFT_OUT) { "partial" } else { "committed" }, report.len())
        }
        Err(e) => (fail(1, &format!("nothing committed.\n{e}")), "refused", e.len()),
    };
    store.log(&sid, "commit_mine", outcome, t, chars);
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    struct Fixture {
        repo: tempfile::TempDir,
        data: tempfile::TempDir,
        store: Store,
        calls: std::cell::Cell<u32>,
    }

    const BASE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";

    impl Fixture {
        fn new(autocrlf: &str) -> Fixture {
            let repo = tempfile::tempdir().unwrap();
            let data = tempfile::tempdir().unwrap();
            let store = Store::new(data.path());
            let f = Fixture { repo, data, store, calls: Default::default() };
            f.git(&["init", "-q"]);
            for (k, v) in [("user.email", "t@example.com"), ("user.name", "t"), ("commit.gpgsign", "false"), ("core.hooksPath", ".git/hooks"), ("core.autocrlf", autocrlf)] {
                f.git(&["config", k, v]);
            }
            let text = if autocrlf == "true" { BASE.replace('\n', "\r\n") } else { BASE.to_owned() };
            f.write("a.txt", &text);
            f.write("b.txt", &text);
            f.git(&["add", "-A"]);
            f.git(&["commit", "-q", "-m", "init"]);
            f
        }
        fn root(&self) -> &Path {
            self.repo.path()
        }
        fn git(&self, args: &[&str]) -> String {
            let o = ccx_git::run(self.root(), args).unwrap();
            assert!(o.ok, "git {args:?}: {}", o.stderr);
            o.stdout
        }
        fn write(&self, rel: &str, text: &str) {
            std::fs::write(self.root().join(rel), text).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.root().join(rel)).unwrap()
        }
        fn committed(&self, rel: &str) -> String {
            self.git(&["show", &format!("HEAD:{rel}")])
        }
        /// Session `sid` replaces `old` with `new` through the edit tool, both hooks included.
        fn edit(&self, sid: &str, rel: &str, old: &str, new: &str) {
            self.calls.set(self.calls.get() + 1);
            let path = self.root().join(rel);
            let p = |event: &str| json!({ "session_id": sid, "tool_use_id": format!("t{}", self.calls.get()), "cwd": self.root().to_string_lossy(), "hook_event_name": event, "tool_name": "Edit", "tool_input": { "file_path": path.to_string_lossy(), "old_string": old, "new_string": new }, "tool_response": Value::Null });
            guard::check_edit(&self.store, &p("PreToolUse"), guard::now());
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let (text, old, new) = if text.contains("\r\n") { (text, old.replace('\n', "\r\n"), new.replace('\n', "\r\n")) } else { (text, old.to_owned(), new.to_owned()) };
            let next = if old.is_empty() { new } else { text.replacen(&old, &new, 1) };
            std::fs::write(&path, next).unwrap();
            guard::record_edit(&self.store, &p("PostToolUse"), guard::now()).unwrap();
        }
        /// Session `sid` replaces `old` with `new` through a shell command: the ledger names it, with no content kept.
        fn shell(&self, sid: &str, rel: &str, old: &str, new: &str) {
            self.write(rel, &self.read(rel).replacen(old, new, 1));
            self.store.add(&Rec::new(guard::now(), sid, Kind::Edit, guard::key(&self.root().join(rel).to_string_lossy())));
        }
        fn commit(&self, sid: &str, paths: &[&str]) -> Result<String, String> {
            self.commit_with(sid, paths, true)
        }
        fn commit_with(&self, sid: &str, paths: &[&str], partial: bool) -> Result<String, String> {
            let paths: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
            commit_mine(&self.store, self.root(), sid, &format!("work of {sid}"), &paths, partial, guard::now())
        }
    }

    #[test]
    fn separate_hunks_are_committed_one_session_at_a_time() {
        let f = Fixture::new("false");
        f.edit("A", "a.txt", "two", "TWO");
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.edit("A", "a.txt", "TWO", "TWO!");
        let tree = f.read("a.txt");
        let r = f.commit("A", &["a.txt"]).unwrap();
        assert!(r.contains("your hunks only") && r.contains("left uncommitted +1 -1") && r.contains("session B") && !r.contains("no session's record"), "{r}");
        assert_eq!(f.committed("a.txt"), BASE.replace("two", "TWO!"));
        assert_eq!(f.read("a.txt"), tree, "the working tree is never written");
        assert_eq!(f.git(&["diff", "--cached", "--name-only"]), "", "the shared index follows HEAD");
        assert!(f.git(&["log", "-1", "--format=%s"]).contains("work of A"));
        // B's claim survives A's commit, and B takes the rest as a whole file.
        let r = f.commit("B", &["a.txt"]).unwrap();
        assert!(r.contains("whole file"), "{r}");
        assert_eq!(f.committed("a.txt"), tree);
        assert_eq!(f.git(&["status", "--porcelain"]), "");
        assert!(std::fs::read_dir(f.root().join(".git")).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with("ccx-")), "scratch files are removed");
    }

    #[test]
    fn a_second_commit_of_a_still_shared_file_takes_only_the_new_edit() {
        let f = Fixture::new("false");
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.edit("A", "a.txt", "two", "TWO");
        f.commit("A", &["a.txt"]).unwrap();
        f.edit("A", "a.txt", "four", "FOUR");
        f.commit("A", &["a.txt"]).unwrap();
        assert_eq!(f.committed("a.txt"), BASE.replace("two", "TWO").replace("four", "FOUR"));
        // A has nothing left in it: naming it again commits nothing.
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("only another session"), "{e}");
    }

    #[test]
    fn overlapping_hunks_leave_the_file_out_and_commit_the_rest() {
        let f = Fixture::new("false");
        f.edit("B", "a.txt", "two", "bee");
        f.edit("A", "a.txt", "bee", "ay");
        f.edit("A", "b.txt", "two", "TWO");
        // With partial commits off, the file that cannot be split stops the whole commit.
        let head = f.git(&["rev-parse", "HEAD"]);
        let e = f.commit_with("A", &["a.txt", "b.txt"], false).unwrap_err();
        assert!(e.contains("a.txt: your changes touch lines") && !e.contains(LEFT_OUT), "{e}");
        assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
        let r = f.commit("A", &["a.txt", "b.txt"]).unwrap();
        let (kept, left) = r.split_once(LEFT_OUT).expect(&r);
        assert!(kept.contains("b.txt (whole file)") && !kept.contains("a.txt"), "{r}");
        assert!(left.contains("a.txt: your changes touch lines") && left.contains("session B") && left.contains("git commit -m"), "{r}");
        assert_eq!(f.committed("b.txt"), BASE.replace("two", "TWO"));
        assert_eq!(f.committed("a.txt"), BASE);
        assert_eq!(f.git(&["diff", "--cached", "--name-only"]), "");
        // With nothing else named, nothing is committed.
        let head = f.git(&["rev-parse", "HEAD"]);
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("a.txt") && e.contains("session B"), "{e}");
        assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn clean_and_missing_paths_are_skipped() {
        let f = Fixture::new("false");
        f.edit("A", "b.txt", "two", "TWO");
        let e = f.commit_with("A", &["a.txt", "b.txt"], false).unwrap_err();
        assert!(e.contains("a.txt: has no uncommitted changes"), "{e}");
        let r = f.commit("A", &["a.txt", "nope.txt", "b.txt"]).unwrap();
        assert!(r.contains("a.txt: has no uncommitted changes; skipped.") && r.contains("nope.txt: does not exist; skipped.") && r.contains("b.txt (whole file)"), "{r}");
        assert!(!r.contains(LEFT_OUT), "{r}");
        assert_eq!(f.committed("b.txt"), BASE.replace("two", "TWO"));
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("has no uncommitted changes"), "{e}");
    }

    #[test]
    fn shell_edits_unclaimed_files_and_deletions() {
        let f = Fixture::new("false");
        // A shell edit of A's on record that left nothing behind: with B's edits taken out, the file is as committed.
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.shell("A", "a.txt", "", "");
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("nothing of yours left"), "{e}");
        // Deleting a shared file is refused.
        std::fs::remove_file(f.root().join("a.txt")).unwrap();
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("deleted"), "{e}");
        // A folder takes what is not another session's and says what has no record. a.txt is put back as committed:
        // B's next edit finds it clean, which settles A's earlier shell edit, so a.txt is B's alone now.
        f.write("new.txt", "n\n");
        std::fs::remove_file(f.root().join("b.txt")).unwrap();
        f.write("a.txt", BASE);
        f.edit("B", "a.txt", "one", "ONE");
        let r = f.commit("A", &["."]).unwrap();
        assert!(r.contains("new.txt: taken whole") && r.contains("a.txt: only another session changed it") && r.contains("Left out."), "{r}");
        assert_eq!(f.git(&["status", "--porcelain"]), " M a.txt\n");
        // A folder with only another session's file in it commits nothing.
        let e = f.commit("C", &["."]).unwrap_err();
        assert!(e.contains("a.txt: only another session"), "{e}");
    }

    #[test]
    fn a_shell_edit_in_a_shared_file_is_split_by_taking_the_others_edits_out() {
        let f = Fixture::new("false");
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.shell("A", "a.txt", "two", "TWO");
        f.edit("A", "a.txt", "four", "FOUR");
        let tree = f.read("a.txt");
        let r = f.commit("A", &["a.txt"]).unwrap();
        assert!(r.contains("your hunks only") && r.contains("shell command") && r.contains("left uncommitted +1 -1") && !r.contains("Some of it may be"), "{r}");
        assert_eq!(f.committed("a.txt"), BASE.replace("two", "TWO").replace("four", "FOUR"));
        assert_eq!(f.read("a.txt"), tree);
        // B takes the rest.
        f.commit("B", &["a.txt"]).unwrap();
        assert_eq!(f.committed("a.txt"), tree);
        // When the other session's edits are not all on record either, the file is left out.
        f.edit("B", "b.txt", "seven", "SEVEN");
        f.shell("B", "b.txt", "eight", "EIGHT");
        f.shell("A", "b.txt", "two", "TWO");
        let e = f.commit("A", &["b.txt"]).unwrap_err();
        assert!(e.contains("b.txt: your changes to it were made through a shell command"), "{e}");
        // So is it when taking theirs out clashes with a later change of the same lines.
        f.git(&["commit", "-qam", "both"]);
        f.edit("B", "a.txt", "one", "ONE");
        f.shell("A", "a.txt", "ONE", "UNO");
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("shell command"), "{e}");
    }

    #[test]
    fn a_shell_edit_in_the_same_call_as_the_commit_is_taken() {
        // `sed -i ... && ccx commit-mine ...`: the call's Post hook, which records the sed, comes after the commit.
        let f = Fixture::new("false");
        f.edit("B", "a.txt", "seven", "SEVEN");
        // B's edit comes before the call's window (which reaches 2 s back): an edit by anyone inside it would make the
        // file ambiguous.
        std::thread::sleep(Duration::from_millis(3100));
        let cmd = "sed -i s/two/TWO/ a.txt && ccx commit-mine -m x -- a.txt";
        let pre = json!({ "session_id": "A", "tool_use_id": "call1", "hook_event_name": "PreToolUse", "cwd": f.root().to_string_lossy(), "tool_name": "Bash", "tool_input": { "command": cmd } });
        assert_eq!(crate::guard_bash::start(f.data.path(), &pre, guard::now() * 1000), "opened");
        f.write("a.txt", &f.read("a.txt").replace("two", "TWO"));
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("only another session"), "without the open call: {e}");
        assert_eq!(crate::guard_bash::record_open(&f.store, "A", f.root(), Duration::ZERO), 1);
        let r = f.commit("A", &["a.txt"]).unwrap();
        assert!(r.contains("your hunks only") && r.contains("shell command"), "{r}");
        assert_eq!(f.committed("a.txt"), BASE.replace("two", "TWO"));
    }

    #[test]
    fn a_new_file_two_sessions_wrote() {
        let f = Fixture::new("false");
        f.write("n.txt", "");
        f.edit("A", "n.txt", "", "alpha\nbeta\ngamma\n");
        f.edit("B", "n.txt", "gamma", "GAMMA");
        f.commit("A", &["n.txt"]).unwrap();
        assert_eq!(f.committed("n.txt"), "alpha\nbeta\ngamma\n");
        f.commit("B", &["n.txt"]).unwrap();
        assert_eq!(f.committed("n.txt"), "alpha\nbeta\nGAMMA\n");
    }

    #[test]
    fn crlf_files_are_merged_in_the_stored_form() {
        let f = Fixture::new("true");
        f.edit("A", "a.txt", "two", "TWO");
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.commit("A", &["a.txt"]).unwrap();
        assert_eq!(f.committed("a.txt"), BASE.replace("two", "TWO"));
        assert!(f.read("a.txt").contains("SEVEN\r\n"));
    }

    #[test]
    fn a_path_with_a_filter_is_merged_as_git_stores_it() {
        let f = Fixture::new("false");
        f.write(".gitattributes", "a.txt filter=up\n");
        f.git(&["config", "filter.up.clean", "tr a-z A-Z"]);
        f.git(&["add", "--renormalize", ".gitattributes", "a.txt"]);
        f.git(&["commit", "-q", "-m", "filter"]);
        f.edit("A", "a.txt", "two", "alpha");
        f.edit("B", "a.txt", "seven", "beta");
        f.commit("A", &["a.txt"]).unwrap();
        assert_eq!(f.committed("a.txt"), BASE.to_uppercase().replace("TWO", "ALPHA"));
    }

    #[test]
    fn another_sessions_staged_changes_stay_staged() {
        let f = Fixture::new("false");
        f.edit("B", "b.txt", "two", "bee");
        f.git(&["add", "b.txt"]);
        // B also staged its hunk of the file A is about to commit from.
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.git(&["add", "a.txt"]);
        f.edit("A", "a.txt", "two", "TWO");
        f.commit("A", &["a.txt"]).unwrap();
        assert_eq!(f.committed("a.txt"), BASE.replace("two", "TWO"));
        assert_eq!(f.committed("b.txt"), BASE);
        assert_eq!(f.git(&["diff", "--cached", "--name-only"]), "a.txt\nb.txt\n");
        assert_eq!(f.git(&["show", ":a.txt"]), BASE.replace("two", "TWO").replace("seven", "SEVEN"));
    }

    #[test]
    fn a_rejecting_commit_hook_leaves_everything_as_it_was() {
        let f = Fixture::new("false");
        std::fs::create_dir_all(f.root().join(".git/hooks")).unwrap();
        std::fs::write(f.root().join(".git/hooks/commit-msg"), "#!/bin/sh\necho bad subject >&2\nexit 1\n").unwrap();
        f.edit("A", "a.txt", "two", "TWO");
        f.edit("B", "a.txt", "seven", "SEVEN");
        f.edit("B", "b.txt", "two", "bee");
        f.git(&["add", "b.txt"]);
        let (head, status, tree) = (f.git(&["rev-parse", "HEAD"]), f.git(&["status", "--porcelain"]), f.read("a.txt"));
        let records = f.store.records().len();
        let e = f.commit("A", &["a.txt"]).unwrap_err();
        assert!(e.contains("bad subject"), "{e}");
        assert_eq!((f.git(&["rev-parse", "HEAD"]), f.git(&["status", "--porcelain"]), f.read("a.txt")), (head, status, tree));
        assert_eq!(f.store.records().len(), records);
        assert!(f.data.path().join("blobs").is_dir());
    }

    #[test]
    fn the_shell_names_its_session() {
        let with = |vars: &[(&str, &str)]| shell_session(|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()));
        assert_eq!(with(&[("CLAUDE_CODE_SESSION_ID", "c")]).as_deref(), Some("c"));
        assert_eq!(with(&[("CLAUDE_CODE_SESSION_ID", "c"), ("CODEX_THREAD_ID", "t")]).as_deref(), Some("t"), "ChatGPT's shell under a ccx started from Claude's");
        assert_eq!(with(&[("CODEX_THREAD_ID", ""), ("CLAUDE_CODE_SESSION_ID", "")]), None);
    }

    #[test]
    fn parses_arguments() {
        let v = |a: &[&str]| parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let a = v(&["-m", "fix: x", "-m", "why", "--", "-odd.rs", "b.rs"]).unwrap();
        assert_eq!((a.message.len(), a.paths), (2, vec!["-odd.rs".to_owned(), "b.rs".to_owned()]));
        assert_eq!(v(&["--message=m", "a.rs", "--session", "s"]).unwrap().session.as_deref(), Some("s"));
        assert!(v(&["-m", "x"]).is_err() && v(&["a.rs"]).is_err() && v(&["-a", "-m", "x", "a"]).is_err());
    }
}
