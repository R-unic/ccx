//! Git awareness for ccx (X2): parse `git status --porcelain=v2 -z --branch`, run a few git commands through the
//! `git` CLI (hidden window, the user's own config and credentials), and manage worktrees.
//!
//! Rules: ccx never passes `--no-verify`, `--force` or `-f`; [`push`] is a plain push the caller confirms first; a worktree is only removed
//! when it is clean and fully merged, or the caller says exactly which of those it is overriding.

use ccx_proc::SpawnSpec;
use std::path::{Path, PathBuf};

pub mod draft;
mod head;
mod parse;
mod worktree;

pub use head::head_sha;
pub use parse::{parse_status, Change, Entry, Status};
pub use worktree::{add_worktree, list_worktrees, remove_worktree, Worktree};

/// Output of one git invocation.
#[derive(Debug, Clone)]
pub struct Out {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run `git <args>` in `dir`. A missing git is an `Err`; a failing git is `Ok` with `ok == false`.
pub fn run(dir: &Path, args: &[&str]) -> Result<Out, String> {
    let git = ccx_proc::resolve_program("git").unwrap_or_else(|| PathBuf::from("git"));
    let spec = SpawnSpec::new(git).cwd(dir).args(args.iter().copied()).env("GIT_TERMINAL_PROMPT", "0").env("GIT_OPTIONAL_LOCKS", "0");
    let mut cmd = spec.command();
    cmd.stdin(std::process::Stdio::null());
    let o = cmd.output().map_err(|e| format!("could not run git: {e}"))?;
    Ok(Out { ok: o.status.success(), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() })
}

/// `Ok(Some(status))` in a repo, `Ok(None)` outside one.
pub fn status(dir: &Path) -> Result<Option<Status>, String> {
    let o = run(dir, &["status", "--porcelain=v2", "-z", "--branch", "--untracked-files=normal"])?;
    if !o.ok {
        return Ok(None);
    }
    Ok(Some(parse_status(&o.stdout)))
}

/// `git diff --stat` style summary for one file (staged and unstaged together), for the dirty list.
pub fn diff_for(dir: &Path, path: &str) -> Result<String, String> {
    let o = run(dir, &["diff", "HEAD", "--", path])?;
    Ok(o.stdout)
}

/// The exact command a commit will run, shown in the confirmation dialog.
pub fn commit_command(files: &[String], message: &str) -> String {
    let q = |s: &str| if s.chars().all(|c| c.is_alphanumeric() || "._-/\\".contains(c)) { s.to_owned() } else { format!("\"{}\"", s.replace('"', "\\\"")) };
    let mut s = format!("git add -- {}\ngit commit -m {} -- {}", files.iter().map(|f| q(f)).collect::<Vec<_>>().join(" "), q(message.lines().next().unwrap_or("")), files.iter().map(|f| q(f)).collect::<Vec<_>>().join(" "));
    if message.lines().count() > 1 {
        s.push_str("   (message has more lines)");
    }
    s
}

/// Commit exactly `files` (paths relative to the repo as `status` reports them) with `message`. Hooks run. Nothing
/// else in the index is committed (`--only` semantics through the path list). Returns git's summary line.
pub fn commit(dir: &Path, files: &[String], message: &str, trailer: Option<&str>) -> Result<String, String> {
    if files.is_empty() {
        return Err("no files selected".into());
    }
    if message.trim().is_empty() {
        return Err("the commit message is empty".into());
    }
    let mut msg = message.trim().to_owned();
    if let Some(t) = trailer.filter(|t| !t.trim().is_empty()) {
        msg.push_str("\n\n");
        msg.push_str(t.trim());
    }
    let mut add: Vec<&str> = vec!["add", "--"];
    add.extend(files.iter().map(String::as_str));
    let a = run(dir, &add)?;
    if !a.ok {
        return Err(first_line(&a.stderr, "git add failed"));
    }
    let mut c: Vec<&str> = vec!["commit", "-m", &msg, "--"];
    c.extend(files.iter().map(String::as_str));
    let o = run(dir, &c)?;
    if !o.ok {
        // Hook output arrives on either stream.
        let text = if o.stderr.trim().is_empty() { &o.stdout } else { &o.stderr };
        return Err(first_line(text, "git commit failed"));
    }
    Ok(first_line(&o.stdout, "committed"))
}

/// The exact command a push will run, shown in its own confirmation. A branch with no upstream is published with
/// `-u origin <branch>`; otherwise it is a plain `git push`. Never forced.
pub fn push_command(branch: &str, has_upstream: bool) -> String {
    if has_upstream { "git push".to_owned() } else { format!("git push -u origin {branch}") }
}

/// Push the current branch (see [`push_command`]). Hooks run; there is no force. Returns git's last line.
pub fn push(dir: &Path, branch: &str, has_upstream: bool) -> Result<String, String> {
    if branch.trim().is_empty() || branch.starts_with('-') {
        return Err("no branch to push (detached HEAD?)".into());
    }
    let o = if has_upstream { run(dir, &["push"])? } else { run(dir, &["push", "-u", "origin", branch])? };
    if !o.ok {
        let text = if o.stderr.trim().is_empty() { &o.stdout } else { &o.stderr };
        return Err(text.lines().map(str::trim).filter(|l| !l.is_empty()).rev().find(|l| l.starts_with("fatal") || l.starts_with("error") || l.starts_with("remote:")).map(str::to_owned).unwrap_or_else(|| first_line(text, "git push failed")));
    }
    let text = if o.stderr.trim().is_empty() { &o.stdout } else { &o.stderr };
    Ok(text.lines().map(str::trim).rev().find(|l| !l.is_empty()).unwrap_or("pushed").to_owned())
}

/// What a drafted commit message is based on: `git diff HEAD` for `files` (new files are listed by name), cut to
/// `max` bytes at a line boundary so a huge diff cannot become a huge prompt.
pub fn diff_for_draft(dir: &Path, files: &[String], max: usize) -> String {
    let mut args: Vec<&str> = vec!["diff", "HEAD", "--stat", "-p", "--"];
    args.extend(files.iter().map(String::as_str));
    let mut text = run(dir, &args).map(|o| o.stdout).unwrap_or_default();
    // Untracked files have no diff against HEAD: name them.
    let untracked: Vec<&String> = files.iter().filter(|f| !text.contains(f.as_str())).collect();
    for f in untracked {
        text.push_str(&format!("\nnew file: {f}\n"));
    }
    if text.len() > max {
        let mut cut = max;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let cut = text[..cut].rfind('\n').unwrap_or(cut);
        text.truncate(cut);
        text.push_str("\n[diff cut]\n");
    }
    text
}

/// A free local summary line for a commit of these files (the "no tokens" fallback to drafting with Claude).
pub fn summarize_files(files: &[String]) -> String {
    let name = |f: &String| f.rsplit(['/', '\\']).next().unwrap_or(f).to_owned();
    match files {
        [] => String::new(),
        [one] => format!("Update {}", name(one)),
        [a, b] => format!("Update {} and {}", name(a), name(b)),
        [a, rest @ ..] => format!("Update {} and {} other files", name(a), rest.len()),
    }
}

fn first_line(s: &str, fallback: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(fallback).to_owned()
}

#[cfg(test)]
mod tests;
