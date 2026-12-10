//! The throwaway repository one run works in: the base commit and nothing after it, so the answer cannot be read.

use std::fs;
use std::path::{Path, PathBuf};

use crate::proc::{git, git_bytes};

/// Written into `.git/` so only folders the benchmark made are ever deleted.
const MARKER: &str = "ccx-bench-sandbox";

pub fn remove(dir: &Path) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    if !dir.join(".git").join(MARKER).exists() {
        return Err(format!("{} exists and is not a benchmark sandbox; remove it yourself", dir.display()));
    }
    fs::remove_dir_all(dir).map_err(|e| format!("removing {}: {e}", dir.display()))
}

/// A fresh repository at `dir` holding only commit `rev` of `source` (a shallow fetch, not a worktree: a worktree
/// shares every object, including the commit that solves the task).
pub fn create(source: &Path, rev: &str, dir: &Path) -> Result<(), String> {
    remove(dir)?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    git(dir, &["init", "-q"])?;
    fs::write(dir.join(".git").join(MARKER), "").map_err(|e| e.to_string())?;
    for (k, v) in [("user.name", "bench"), ("user.email", "bench@localhost"), ("core.autocrlf", "false")] {
        git(dir, &["config", k, v])?;
    }
    let full = git(source, &["rev-parse", &format!("{rev}^{{commit}}")])?;
    git(dir, &["fetch", "-q", "--depth", "1", &source.to_string_lossy(), full.trim()])?;
    git(dir, &["checkout", "-q", "-B", "master", "FETCH_HEAD"])?;
    // Names the source repository.
    let _ = fs::remove_file(dir.join(".git").join("FETCH_HEAD"));
    Ok(())
}

/// Files that decide whether a task passed; the model never sees the commit's versions.
pub fn is_hidden_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.starts_with("fixtures/") || path.contains("/tests/") || name == "tests.rs" || name.ends_with("_test.rs") || name.ends_with("_tests.rs")
}

pub fn changed_files(source: &Path, commit: &str) -> Result<Vec<String>, String> {
    let out = git(source, &["show", "--no-renames", "--name-only", "--format=", commit])?;
    Ok(out.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect())
}

/// Put the test files the `commits` touched into `dir`, as they are at the last of them.
pub fn overlay_tests(source: &Path, commits: &[String], dir: &Path) -> Result<(), String> {
    let last = commits.last().ok_or("a task needs a commit")?;
    let mut paths = Vec::new();
    for c in commits {
        paths.extend(changed_files(source, c)?.into_iter().filter(|p| is_hidden_test(p)));
    }
    paths.sort();
    paths.dedup();
    for p in paths {
        let to: PathBuf = dir.join(&p);
        match git_bytes(source, &["show", &format!("{last}:{p}")], &[]) {
            Ok(bytes) => {
                fs::create_dir_all(to.parent().ok_or("no parent")?).map_err(|e| e.to_string())?;
                fs::write(&to, bytes).map_err(|e| format!("writing {p}: {e}"))?;
            }
            // Deleted by the commit.
            Err(_) => {
                let _ = fs::remove_file(to);
            }
        }
    }
    Ok(())
}

/// The tree of everything in `dir` now, committed or not, through a spare index so the model's staging is untouched.
pub fn snapshot(dir: &Path) -> Result<String, String> {
    let index = dir.join(".git").join("ccx-bench-index");
    let _ = fs::remove_file(&index);
    git_bytes(dir, &["add", "-A"], &[("GIT_INDEX_FILE", &index)])?;
    let tree = git_bytes(dir, &["write-tree"], &[("GIT_INDEX_FILE", &index)])?;
    Ok(String::from_utf8_lossy(&tree).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_test_files_from_source() {
        for p in ["crates/a/tests/hostile.rs", "crates/a/src/chat/tests.rs", "crates/a/src/x_tests.rs", "fixtures/claude/a.jsonl"] {
            assert!(is_hidden_test(p), "{p}");
        }
        for p in ["crates/a/src/lib.rs", "crates/a/src/tests_run.rs", "docs/testing.md"] {
            assert!(!is_hidden_test(p), "{p}");
        }
    }

    #[test]
    fn a_sandbox_holds_the_base_commit_only_and_other_folders_are_not_removed() {
        let root = std::env::temp_dir().join(format!("ccx-bench-test-{}", std::process::id()));
        let (src, dir) = (root.join("src"), root.join("box"));
        fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q"]).unwrap();
        let commit = |name: &str| {
            fs::write(src.join(name), name).unwrap();
            git(&src, &["add", name]).unwrap();
            git(&src, &["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", name]).unwrap();
            git(&src, &["rev-parse", "HEAD"]).unwrap().trim().to_owned()
        };
        let base = commit("one");
        let answer = commit("two");
        create(&src, &base, &dir).unwrap();
        assert!(dir.join("one").exists() && !dir.join("two").exists());
        assert!(git(&dir, &["cat-file", "-e", &answer]).is_err(), "the later commit must not be in the sandbox");
        let clean = snapshot(&dir).unwrap();
        fs::write(dir.join("new"), "x").unwrap();
        assert_ne!(snapshot(&dir).unwrap(), clean);
        assert!(git(&dir, &["status", "--short"]).unwrap().starts_with("??"), "the snapshot must not stage");
        assert!(remove(&src).is_err());
        remove(&dir).unwrap();
        assert!(!dir.exists());
        let _ = fs::remove_dir_all(root);
    }
}
