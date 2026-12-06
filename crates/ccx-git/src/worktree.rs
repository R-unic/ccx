//! Worktree lifecycle: list (`git worktree list --porcelain`), remove (never silent about losing work).

use super::{run, status};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub bare: bool,
}

/// Parse `git worktree list --porcelain` (blank-line separated records).
pub fn parse_worktrees(text: &str) -> Vec<Worktree> {
    let mut out = Vec::new();
    for rec in text.split("\n\n") {
        let mut w = Worktree { path: PathBuf::new(), head: None, branch: None, bare: false };
        for l in rec.lines() {
            let l = l.trim_end_matches('\r');
            if let Some(p) = l.strip_prefix("worktree ") {
                w.path = PathBuf::from(p);
            } else if let Some(h) = l.strip_prefix("HEAD ") {
                w.head = Some(h.chars().take(7).collect());
            } else if let Some(b) = l.strip_prefix("branch ") {
                w.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_owned());
            } else if l == "bare" {
                w.bare = true;
            }
        }
        if !w.path.as_os_str().is_empty() {
            out.push(w);
        }
    }
    out
}

pub fn list_worktrees(dir: &Path) -> Result<Vec<Worktree>, String> {
    let o = run(dir, &["worktree", "list", "--porcelain"])?;
    if !o.ok {
        return Err(o.stderr.trim().to_owned());
    }
    Ok(parse_worktrees(&o.stdout))
}

/// What deleting a worktree would lose.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Risk {
    pub uncommitted: usize,
    /// Commits on the worktree's branch that are not reachable from `base`.
    pub unmerged: usize,
}

/// Count what is at risk in `worktree` relative to `base` (a branch name, usually the main checkout's).
pub fn risk(worktree: &Path, base: &str) -> Result<Risk, String> {
    let uncommitted = status(worktree)?.map_or(0, |s| s.entries.len());
    let o = run(worktree, &["rev-list", "--count", &format!("{base}..HEAD")])?;
    let unmerged = if o.ok { o.stdout.trim().parse().unwrap_or(0) } else { 0 };
    Ok(Risk { uncommitted, unmerged })
}

/// Remove a worktree. Refuses when there are uncommitted changes (`allow_dirty` says the user accepted losing them) or
/// unmerged commits (`allow_unmerged`). Never uses `--force` for anything but the dirty case the caller allowed.
pub fn remove_worktree(main: &Path, worktree: &Path, base: &str, allow_dirty: bool, allow_unmerged: bool) -> Result<(), String> {
    let r = risk(worktree, base)?;
    if r.uncommitted > 0 && !allow_dirty {
        return Err(format!("{} uncommitted change(s) would be lost", r.uncommitted));
    }
    if r.unmerged > 0 && !allow_unmerged {
        return Err(format!("{} commit(s) are not merged into {base}", r.unmerged));
    }
    let p = worktree.to_string_lossy();
    let mut args = vec!["worktree", "remove"];
    if r.uncommitted > 0 {
        args.push("--force");
    }
    args.push(&p);
    let o = run(main, &args)?;
    if o.ok { Ok(()) } else { Err(o.stderr.trim().to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_worktree_records() {
        let t = "worktree C:/a\nHEAD 1234567890\nbranch refs/heads/main\n\nworktree C:/a/.claude/worktrees/x\nHEAD abcdef0123\nbranch refs/heads/worktree-x\n\nworktree C:/b\nbare\n";
        let w = parse_worktrees(t);
        assert_eq!(w.len(), 3);
        assert_eq!(w[1].branch.as_deref(), Some("worktree-x"));
        assert_eq!(w[1].head.as_deref(), Some("abcdef0"));
        assert!(w[2].bare);
    }
}
