//! Hostile tests: file names git would read as patterns, sessions in subfolders, staged deletions and renames, and
//! broken porcelain text.

use ccx_git::{commit, diff_for_draft, parse_status, run, status, status_all};
use std::path::Path;

fn git(d: &Path, a: &[&str]) -> String {
    let o = run(d, a).unwrap();
    assert!(o.ok, "git {a:?}: {}", o.stderr);
    o.stdout
}

fn write(d: &Path, f: &str, text: &str) {
    if let Some(p) = d.join(f).parent() {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(d.join(f), text).unwrap();
}

fn repo(files: &[&str]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    git(d.path(), &["config", "user.email", "t@example.com"]);
    git(d.path(), &["config", "user.name", "T"]);
    git(d.path(), &["config", "commit.gpgsign", "false"]);
    git(d.path(), &["config", "core.autocrlf", "false"]);
    for f in files {
        write(d.path(), f, &format!("{f}\none\ntwo\nthree\nfour\n"));
    }
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-q", "-m", "init"]);
    d
}

/// What the last commit changed, sorted.
fn committed(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = git(d, &["show", "--name-status", "--no-renames", "--format=", "HEAD"]).lines().filter(|l| !l.is_empty()).map(|l| l.replace('\t', " ")).collect();
    v.sort();
    v
}

#[test]
fn a_name_that_looks_like_a_pattern_commits_only_itself() {
    let d = repo(&["app/[id].tsx", "app/i.tsx", "app/d.tsx"]);
    for f in ["app/[id].tsx", "app/i.tsx", "app/d.tsx"] {
        write(d.path(), f, "changed\n");
    }
    let drafted = diff_for_draft(d.path(), &["app/[id].tsx".into()], 10_000);
    assert!(!drafted.contains("a/app/i.tsx"), "{drafted}");
    commit(d.path(), &["app/[id].tsx".into()], "one", None).unwrap();
    assert_eq!(committed(d.path()), ["M app/[id].tsx"]);
    assert_eq!(status(d.path()).unwrap().unwrap().entries.len(), 2);
}

#[test]
fn a_session_in_a_subfolder_commits_the_paths_status_reports() {
    let d = repo(&["sub/c.txt", "a.txt"]);
    write(d.path(), "sub/c.txt", "changed\n");
    write(d.path(), "a.txt", "changed\n");
    write(d.path(), "sub/new.txt", "new\n");
    let sub = d.path().join("sub");
    let drafted = diff_for_draft(&sub, &["sub/c.txt".into()], 10_000);
    assert!(drafted.contains("+changed"), "{drafted}");
    commit(&sub, &["sub/c.txt".into(), "sub/new.txt".into(), "a.txt".into()], "all", None).unwrap();
    assert_eq!(committed(d.path()), ["A sub/new.txt", "M a.txt", "M sub/c.txt"]);
}

#[test]
fn staged_deletions_and_renames_are_committed_whole() {
    let d = repo(&["gone.txt", "old.txt", "keep.txt"]);
    git(d.path(), &["rm", "-q", "gone.txt"]);
    git(d.path(), &["mv", "old.txt", "new.txt"]);
    write(d.path(), "keep.txt", "changed\n");
    // The panel offers the new name of a rename only.
    let names: Vec<String> = status(d.path()).unwrap().unwrap().entries.into_iter().map(|e| e.path).filter(|p| p != "keep.txt").collect();
    commit(d.path(), &names, "move", None).unwrap();
    assert_eq!(committed(d.path()), ["A new.txt", "D gone.txt", "D old.txt"]);
    assert_eq!(git(d.path(), &["status", "--porcelain"]), " M keep.txt\n");
}

#[test]
fn every_file_of_a_new_folder_can_be_listed() {
    let d = repo(&["a.txt"]);
    write(d.path(), "new/deep/x.txt", "x\n");
    write(d.path(), "new/y.txt", "y\n");
    assert_eq!(status(d.path()).unwrap().unwrap().entries.len(), 1);
    let mut all: Vec<String> = status_all(d.path()).unwrap().unwrap().entries.into_iter().map(|e| e.path).collect();
    all.sort();
    assert_eq!(all, ["new/deep/x.txt", "new/y.txt"]);
}

#[test]
fn broken_porcelain_never_panics() {
    let parts = ["# ", "branch.ab", "branch.oid", "1 ", "2 ", "u ", "?", "! ", " ", "\0", ".M", "é", "😀", "+", "-", "99999999999", "a"];
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..50_000 {
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let text: String = (0..next() % 20).map(|_| parts[(next() % parts.len() as u64) as usize]).collect();
        let _ = parse_status(&text).label();
    }
    for t in ["?", "?\0", "1", "2 ", "u", "# ", "?é"] {
        let _ = parse_status(t);
    }
}
