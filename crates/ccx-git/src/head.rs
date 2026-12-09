//! The commit a folder's checkout is at, read straight from `.git` (no process is spawned), so the app can notice a
//! new commit cheaply after each turn. Handles plain repos, linked worktrees (`.git` is a file) and packed refs.

use std::path::{Path, PathBuf};

/// The sha `HEAD` points at in the repository containing `dir`, or `None` outside a repository or on an unborn branch.
pub fn head_sha(dir: &Path) -> Option<String> {
    let (git_dir, common) = locate(dir)?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(refname) = head.strip_prefix("ref:") else {
        return is_sha(head).then(|| head.to_owned());
    };
    let refname = refname.trim();
    for base in [&git_dir, &common] {
        if let Ok(s) = std::fs::read_to_string(base.join(refname)) {
            let s = s.trim();
            if is_sha(s) {
                return Some(s.to_owned());
            }
        }
    }
    let packed = std::fs::read_to_string(common.join("packed-refs")).ok()?;
    packed.lines().filter(|l| !l.starts_with('#') && !l.starts_with('^')).find_map(|l| {
        let (sha, name) = l.split_once(' ')?;
        (name.trim() == refname && is_sha(sha)).then(|| sha.to_owned())
    })
}

fn is_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// (this checkout's git dir, the common git dir holding shared refs).
fn locate(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    for d in dir.ancestors() {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some((dot.clone(), dot));
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
            let git_dir = if Path::new(target).is_absolute() { PathBuf::from(target) } else { d.join(target) };
            let common = std::fs::read_to_string(git_dir.join("commondir"))
                .ok()
                .map(|c| {
                    let c = c.trim();
                    if Path::new(c).is_absolute() { PathBuf::from(c) } else { git_dir.join(c) }
                })
                .unwrap_or_else(|| git_dir.clone());
            return Some((git_dir, common));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0123456789abcdef0123456789abcdef01234567";
    const B: &str = "fedcba9876543210fedcba9876543210fedcba98";

    #[test]
    fn follows_a_branch_ref_and_notices_a_new_commit() {
        let d = tempfile::tempdir().unwrap();
        let g = d.path().join(".git");
        std::fs::create_dir_all(g.join("refs/heads")).unwrap();
        std::fs::write(g.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(head_sha(d.path()), None, "unborn branch");
        std::fs::write(g.join("refs/heads/main"), format!("{A}\n")).unwrap();
        assert_eq!(head_sha(d.path()).as_deref(), Some(A));
        std::fs::write(g.join("refs/heads/main"), format!("{B}\n")).unwrap();
        let sub = d.path().join("a/b");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(head_sha(&sub).as_deref(), Some(B), "found from a subfolder");
    }

    #[test]
    fn reads_packed_refs_and_detached_heads() {
        let d = tempfile::tempdir().unwrap();
        let g = d.path().join(".git");
        std::fs::create_dir_all(&g).unwrap();
        std::fs::write(g.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(g.join("packed-refs"), format!("# pack-refs\n{B} refs/heads/other\n{A} refs/heads/main\n^{B}\n")).unwrap();
        assert_eq!(head_sha(d.path()).as_deref(), Some(A));
        std::fs::write(g.join("HEAD"), format!("{B}\n")).unwrap();
        assert_eq!(head_sha(d.path()).as_deref(), Some(B));
    }

    #[test]
    fn linked_worktrees_read_shared_refs() {
        let d = tempfile::tempdir().unwrap();
        let main = d.path().join("main/.git");
        let wt_git = main.join("worktrees/w");
        std::fs::create_dir_all(main.join("refs/heads")).unwrap();
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::write(main.join("refs/heads/feat"), format!("{A}\n")).unwrap();
        std::fs::write(wt_git.join("HEAD"), "ref: refs/heads/feat\n").unwrap();
        std::fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        let w = d.path().join("w");
        std::fs::create_dir_all(&w).unwrap();
        std::fs::write(w.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
        assert_eq!(head_sha(&w).as_deref(), Some(A));
    }

    #[test]
    fn no_repository_is_none() {
        let d = tempfile::tempdir().unwrap();
        // A temp dir is not inside a repository on any normal machine; guard anyway.
        if d.path().ancestors().all(|a| !a.join(".git").exists()) {
            assert_eq!(head_sha(d.path()), None);
        }
    }
}
