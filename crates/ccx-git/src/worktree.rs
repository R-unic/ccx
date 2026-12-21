//! Worktree lifecycle: add, list (`git worktree list --porcelain`), remove (never silent about losing work).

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

/// Make a worktree of the repository holding `dir`, on a new branch `name` from the commit checked out there, under
/// `<repo>\.claude\worktrees\<name>` (where `claude --worktree` puts its own, so history and the sidebar treat both
/// alike). Unlike that flag, the caller knows the path before any process starts, and several sessions can share it.
/// Uncommitted work in the main checkout is not carried over. Refuses a name or branch that is already taken.
pub fn add_worktree(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let plain = !name.is_empty() && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !plain {
        return Err(format!("\"{name}\" is not a worktree name (letters, digits, '-' and '_')"));
    }
    let top = run(dir, &["rev-parse", "--show-toplevel"])?;
    if !top.ok {
        return Err(top.stderr.trim().to_owned());
    }
    let repo = PathBuf::from(top.stdout.trim());
    let path = repo.join(".claude").join("worktrees").join(name);
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    let o = run(&repo, &["worktree", "add", "-q", "-b", name, &path.to_string_lossy(), "HEAD"])?;
    if o.ok { Ok(path) } else { Err(o.stderr.trim().to_owned()) }
}

/// Names for [`add_session_worktree`]: two words, easier to tell apart in a branch list than a number.
const FIRST: [&str; 16] = ["amber", "brisk", "calm", "clever", "coral", "eager", "gentle", "golden", "jolly", "lucid", "mellow", "nimble", "quiet", "rapid", "silver", "vivid"];
const SECOND: [&str; 16] = ["badger", "brook", "cedar", "comet", "falcon", "fern", "harbor", "heron", "lantern", "maple", "meadow", "otter", "pebble", "sparrow", "willow", "zephyr"];

/// [`add_worktree`] for a session whose CLI has no `--worktree` of its own, named `<prefix>-<word>-<word>`. Returns the
/// folder in it that `dir` is in the main checkout.
pub fn add_session_worktree(dir: &Path, prefix: &str) -> Result<PathBuf, String> {
    let inside = run(dir, &["rev-parse", "--show-prefix"])?;
    if !inside.ok {
        return Err(inside.stderr.trim().to_owned());
    }
    if !run(dir, &["rev-parse", "--verify", "-q", "HEAD"])?.ok {
        return Err("the repository has no commit to copy yet".into());
    }
    hide_worktrees(dir);
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as usize);
    let named = (0..8).map(|i| seed + i * 17).map(|n| format!("{prefix}-{}-{}", FIRST[n % 16], SECOND[n / 16 % 16])).chain([format!("{prefix}-{seed}")]);
    let mut taken = String::new();
    for name in named {
        match add_worktree(dir, &name) {
            Ok(root) => {
                let same = root.join(inside.stdout.trim());
                // Rebuilt from its parts: git answers with forward slashes.
                return Ok(if same.is_dir() { same } else { root }.components().collect());
            }
            Err(e) if e.contains("already exists") => taken = e,
            Err(e) => return Err(e),
        }
    }
    Err(taken)
}

/// Keep `.claude/worktrees` out of the main checkout's `git status`, with the line Claude Code adds to
/// `.git/info/exclude` itself. Best effort: without it the copies only show up as untracked.
fn hide_worktrees(dir: &Path) {
    let ignored = run(&super::root_of(dir), &["check-ignore", "-q", ".claude/worktrees/x"]).is_ok_and(|o| o.ok);
    let Some(file) = run(dir, &["rev-parse", "--git-path", "info/exclude"]).ok().filter(|o| o.ok && !ignored).map(|o| dir.join(o.stdout.trim())) else { return };
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("**/.claude/worktrees/\n");
    let _ = file.parent().map(std::fs::create_dir_all);
    let _ = std::fs::write(&file, text);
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
