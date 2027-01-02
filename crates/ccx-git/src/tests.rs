use super::*;

#[test]
fn parses_branch_header_and_entries() {
    let t = "# branch.oid 1a2b3c4d5e6f\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/a.rs\0\
1 M. N... 100644 100644 100644 aaa bbb b.txt\0\
2 R. N... 100644 100644 100644 aaa bbb R100 new.rs\0old.rs\0\
u UU N... 100644 100644 100644 100644 a b c conflict.rs\0\
? new file.txt\0";
    let s = parse_status(t);
    assert_eq!((s.branch.as_deref(), s.oid.as_deref(), s.ahead, s.behind), (Some("main"), Some("1a2b3c4"), 2, 1));
    assert_eq!(s.label(), "main ↑2 ↓1");
    assert_eq!(s.entries.len(), 5);
    assert_eq!((s.entries[0].staged, s.entries[0].unstaged), (Change::None, Change::Modified));
    assert_eq!(s.entries[1].staged, Change::Modified);
    assert_eq!((s.entries[2].path.as_str(), s.entries[2].orig_path.as_deref(), s.entries[2].staged), ("new.rs", Some("old.rs"), Change::Renamed));
    assert_eq!(s.entries[3].staged, Change::Conflict);
    assert!(s.entries[4].is_untracked() && s.entries[4].path == "new file.txt");
}

#[test]
fn detached_and_unborn() {
    let s = parse_status("# branch.oid abcdef0123\0# branch.head (detached)\0");
    assert!(s.detached() && s.label() == "detached abcdef0" && !s.dirty());
    let s = parse_status("# branch.oid (initial)\0# branch.head main\0");
    assert_eq!((s.branch.as_deref(), s.oid), (Some("main"), None));
}

#[test]
fn commit_command_quotes_and_summary() {
    let c = commit_command(&["src/a.rs".into(), "my file.txt".into()], "Fix it\n\nbody");
    assert!(c.contains("git commit -m \"Fix it\" -- src/a.rs \"my file.txt\"") && c.contains("more lines"), "{c}");
    assert_eq!(summarize_files(&["a/b.rs".into()]), "Update b.rs");
    assert_eq!(summarize_files(&["a.rs".into(), "b.rs".into(), "c.rs".into()]), "Update a.rs and 2 other files");
}

fn git(d: &std::path::Path, a: &[&str]) {
    let o = run(d, a).unwrap();
    assert!(o.ok, "git {a:?}: {}", o.stderr);
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    git(d.path(), &["config", "user.email", "t@example.com"]);
    git(d.path(), &["config", "user.name", "T"]);
    git(d.path(), &["config", "commit.gpgsign", "false"]);
    std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "init"]);
    d
}

#[test]
fn status_commit_only_selected_files() {
    let d = repo();
    assert!(!status(d.path()).unwrap().unwrap().dirty());
    std::fs::write(d.path().join("a.txt"), "two\n").unwrap();
    std::fs::write(d.path().join("b.txt"), "new\n").unwrap();
    std::fs::write(d.path().join("c.txt"), "other\n").unwrap();
    let s = status(d.path()).unwrap().unwrap();
    assert_eq!(s.entries.len(), 3);
    commit(d.path(), &["a.txt".into(), "b.txt".into()], "Update a, add b", Some("Co-Authored-By: X <x@example.com>")).unwrap();
    let s = status(d.path()).unwrap().unwrap();
    assert_eq!(s.entries.len(), 1, "c.txt stays out of the commit");
    assert_eq!(s.entries[0].path, "c.txt");
    let log = run(d.path(), &["log", "-1", "--format=%B"]).unwrap().stdout;
    assert!(log.contains("Update a, add b") && log.contains("Co-Authored-By"));
    assert!(commit(d.path(), &[], "x", None).is_err() && commit(d.path(), &["c.txt".into()], "  ", None).is_err());
}

#[test]
fn one_tracked_file_is_committed_alone() {
    let d = repo();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    commit_file(d.path(), "sub/b.txt", "b\n");
    let (a, b) = (d.path().join("a.txt"), d.path().join("sub").join("b.txt"));
    assert_eq!(tracked_clean(&b), Some(true));
    assert_eq!(tracked_clean(&d.path().join("new.txt")), None, "not tracked");
    std::fs::write(&a, "staged\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    std::fs::write(&b, "two\n").unwrap();
    assert_eq!(tracked_clean(&b), Some(false));
    commit_one(&b, "docs: b\n\nthe body").unwrap();
    let s = status(d.path()).unwrap().unwrap();
    assert_eq!(s.entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["a.txt"], "what was staged is left staged");
    assert!(commit_one(&b, "docs: again").is_err(), "nothing to commit");
    git(d.path(), &["checkout", "-q", "--detach"]);
    assert_eq!(tracked_clean(&b), None, "a detached HEAD has nowhere to put it");
}

#[test]
fn patches_cover_changed_new_renamed_and_folder_files() {
    let d = repo();
    let all = || status(d.path()).unwrap().unwrap().entries;
    let of = |path: &str| patches(d.path(), all().iter().find(|e| e.path == path).unwrap()).unwrap();
    let text = |p: &Patches| p.files[0].patch.clone().unwrap();
    commit_file(d.path(), "old.txt", "same\n");
    std::fs::write(d.path().join("a.txt"), "two\n").unwrap();
    git(d.path(), &["mv", "old.txt", "moved.txt"]);
    std::fs::create_dir(d.path().join("sub")).unwrap();
    std::fs::write(d.path().join("sub").join("[n].txt"), "fresh\n").unwrap();
    std::fs::write(d.path().join("big.txt"), "x".repeat(600 * 1024)).unwrap();
    assert!(text(&of("a.txt")).contains("-one\n+two\n"));
    assert!(text(&of("moved.txt")).contains("rename from old.txt"));
    let sub = of("sub/");
    assert_eq!((sub.files.len(), sub.files[0].path.as_str(), sub.more), (1, "sub/[n].txt", 0));
    assert!(text(&sub).contains("+fresh"));
    assert_eq!(of("big.txt").files[0].patch, None);
    std::fs::remove_file(d.path().join("a.txt")).unwrap();
    assert!(text(&of("a.txt")).contains("-one"));
}

#[test]
fn patches_before_the_first_commit_show_the_file_as_new() {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    let e = status(d.path()).unwrap().unwrap().entries.remove(0);
    assert!(patches(d.path(), &e).unwrap().files[0].patch.as_deref().unwrap().contains("+one"));
}

#[test]
fn outside_a_repo_is_none() {
    let d = tempfile::tempdir().unwrap();
    assert!(status(d.path()).unwrap().is_none());
}

#[test]
fn worktree_delete_refuses_dirty_and_unmerged() {
    let d = repo();
    let wt = d.path().join(".claude").join("worktrees").join("w1");
    git(d.path(), &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "worktree-w1"]);
    assert_eq!(list_worktrees(d.path()).unwrap().len(), 2);
    std::fs::write(wt.join("new.txt"), "x").unwrap();
    let e = remove_worktree(d.path(), &wt, "main", false, false).unwrap_err();
    assert!(e.contains("uncommitted"), "{e}");
    git(&wt, &["add", "."]);
    git(&wt, &["-c", "commit.gpgsign=false", "-c", "user.email=t@e.com", "-c", "user.name=T", "commit", "-q", "-m", "wt"]);
    let e = remove_worktree(d.path(), &wt, "main", false, false).unwrap_err();
    assert!(e.contains("not merged"), "{e}");
    remove_worktree(d.path(), &wt, "main", false, true).unwrap();
    assert!(!wt.exists());
}

fn commit_file(d: &std::path::Path, name: &str, text: &str) {
    std::fs::write(d.join(name), text).unwrap();
    git(d, &["add", "."]);
    git(d, &["commit", "-q", "-m", name]);
}

#[test]
fn a_session_worktree_gets_a_name_and_stays_out_of_git_status() {
    let d = repo();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    commit_file(d.path(), "sub/b.txt", "b\n");
    let one = add_session_worktree(d.path(), "chatgpt").unwrap();
    let two = add_session_worktree(&d.path().join("sub"), "chatgpt").unwrap();
    assert!(one.join("a.txt").exists() && one.file_name().unwrap().to_string_lossy().starts_with("chatgpt-"), "{}", one.display());
    assert!(two.ends_with("sub") && two.join("b.txt").exists() && !two.starts_with(&one), "the same subfolder of a copy of its own: {}", two.display());
    assert!(!one.to_string_lossy().contains('/'), "{}", one.display());
    assert_eq!(status(d.path()).unwrap().unwrap().entries.len(), 0, "the copies are not untracked files of the main checkout");
    let exclude = std::fs::read_to_string(d.path().join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.matches(".claude/worktrees/").count(), 1, "said once: {exclude}");
    // Its work merges back like a Claude session's.
    commit_file(&one, "c.txt", "c\n");
    assert!(matches!(auto_merge(&one), AutoMerge::Merged { commits: 1, .. }));
    let empty = tempfile::tempdir().unwrap();
    git(empty.path(), &["init", "-q"]);
    assert!(add_session_worktree(empty.path(), "chatgpt").unwrap_err().contains("no commit"));
}

#[test]
fn auto_merge_takes_committed_work_and_nothing_else() {
    let d = repo();
    std::fs::write(d.path().join(".gitignore"), ".claude/\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "ignore"]);
    let wt = add_worktree(d.path(), "w1").unwrap();
    assert_eq!(auto_merge(d.path()), AutoMerge::Nothing, "the main checkout is not a worktree to merge");
    assert_eq!(auto_merge(&wt), AutoMerge::Nothing, "no commits yet");
    commit_file(&wt, "b.txt", "b\n");
    std::fs::write(wt.join("c.txt"), "unfinished").unwrap();
    assert!(matches!(auto_merge(&wt), AutoMerge::Skipped(why) if why.contains("uncommitted")));
    assert!(!d.path().join("b.txt").exists());
    std::fs::remove_file(wt.join("c.txt")).unwrap();
    // Uncommitted work in the main checkout that the merge does not touch stays as it is.
    std::fs::write(d.path().join("a.txt"), "mine\n").unwrap();
    assert_eq!(auto_merge(&wt), AutoMerge::Merged { branch: "w1".into(), base: "main".into(), commits: 1 });
    assert!(d.path().join("b.txt").exists());
    assert_eq!(std::fs::read_to_string(d.path().join("a.txt")).unwrap(), "mine\n");
    assert_eq!(auto_merge(&wt), AutoMerge::Nothing);
    // Work that it would overwrite makes git refuse.
    commit_file(&wt, "a.txt", "theirs\n");
    let blocked = AutoMerge::Skipped("it would overwrite uncommitted changes in the main checkout to a.txt".into());
    assert_eq!(auto_merge_preview(&wt), blocked, "asking first would offer a merge that cannot work");
    assert_eq!(auto_merge(&wt), blocked);
    assert_eq!(std::fs::read_to_string(d.path().join("a.txt")).unwrap(), "mine\n");
}

#[test]
fn auto_merge_leaves_the_main_checkout_alone_on_a_conflict() {
    let d = repo();
    std::fs::write(d.path().join(".gitignore"), ".claude/\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "ignore"]);
    let wt = add_worktree(d.path(), "w1").unwrap();
    commit_file(&wt, "a.txt", "from the worktree\n");
    commit_file(d.path(), "a.txt", "from main\n");
    let head = run(d.path(), &["rev-parse", "HEAD"]).unwrap().stdout;
    assert_eq!(auto_merge(&wt), AutoMerge::Conflict { branch: "w1".into(), base: "main".into(), files: vec!["a.txt".into()] });
    assert_eq!(run(d.path(), &["rev-parse", "HEAD"]).unwrap().stdout, head);
    assert!(!status(d.path()).unwrap().unwrap().dirty());
}

#[test]
fn merge_and_remove_takes_the_work_home_and_clears_the_copy() {
    let d = repo();
    commit_file(d.path(), ".gitignore", ".claude/\n");
    let wt = add_worktree(d.path(), "w1").unwrap();
    commit_file(&wt, "b.txt", "b\n");
    let said = merge_and_remove(&wt).unwrap();
    assert_eq!(said, "Merged 1 commit from w1 into main and removed the worktree and its branch.");
    assert!(d.path().join("b.txt").exists() && !wt.exists());
    assert_eq!(list_worktrees(d.path()).unwrap().len(), 1);
    assert!(!run(d.path(), &["rev-parse", "-q", "--verify", "refs/heads/w1"]).unwrap().ok, "the branch went with it");
    // A copy with nothing new is only removed.
    let empty = add_worktree(d.path(), "w2").unwrap();
    assert_eq!(merge_and_remove(&empty).unwrap(), "Nothing to merge and removed the worktree and its branch.");
    assert!(!empty.exists());
}

#[test]
fn merge_and_remove_stops_before_removing_anything_it_could_lose() {
    let d = repo();
    commit_file(d.path(), ".gitignore", ".claude/\n");
    let wt = add_worktree(d.path(), "w1").unwrap();
    commit_file(&wt, "a.txt", "from the worktree\n");
    commit_file(d.path(), "a.txt", "from main\n");
    let head = run(d.path(), &["rev-parse", "HEAD"]).unwrap().stdout;
    let e = merge_and_remove(&wt).unwrap_err();
    assert!(e.contains("conflicts with main in a.txt") && e.contains("nothing was changed"), "{e}");
    assert!(wt.exists() && run(d.path(), &["rev-parse", "HEAD"]).unwrap().stdout == head);
    // Uncommitted work in the copy is never merged or thrown away.
    git(&wt, &["reset", "-q", "--hard", "main"]);
    commit_file(&wt, "e.txt", "e\n");
    std::fs::write(wt.join("c.txt"), "unfinished").unwrap();
    let e = merge_and_remove(&wt).unwrap_err();
    assert!(e.contains("uncommitted") && wt.exists() && !d.path().join("e.txt").exists(), "{e}");
    // The main checkout is not a worktree, and a copy made by hand is not merged: its commits stop the removal.
    assert!(merge_and_remove(d.path()).unwrap_err().contains("main checkout"));
    let other = tempfile::tempdir().unwrap();
    let hand = other.path().join("hand");
    git(d.path(), &["worktree", "add", "-q", hand.to_str().unwrap(), "-b", "hand"]);
    commit_file(&hand, "h.txt", "h\n");
    let e = merge_and_remove(&hand).unwrap_err();
    assert!(e.contains("not merged into main") && hand.exists(), "{e}");
}

#[test]
fn auto_merge_ignores_a_worktree_made_by_hand() {
    let d = repo();
    let other = tempfile::tempdir().unwrap();
    let wt = other.path().join("hand");
    git(d.path(), &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "hand"]);
    commit_file(&wt, "b.txt", "b\n");
    assert_eq!(auto_merge(&wt), AutoMerge::Nothing);
}

#[test]
fn add_worktree_branches_from_head_and_leaves_uncommitted_work_behind() {
    let d = repo();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    std::fs::write(d.path().join("a.txt"), "edited, not committed\n").unwrap();
    // Asked from a subfolder: the worktree still belongs to the repository root.
    let wt = add_worktree(&d.path().join("sub"), "task-1").unwrap();
    assert!(wt.ends_with(std::path::Path::new(".claude/worktrees/task-1")), "{}", wt.display());
    assert_eq!(std::fs::read_to_string(wt.join("a.txt")).unwrap().trim_end(), "one", "the committed content, not the edit");
    let listed = list_worktrees(d.path()).unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].branch.as_deref(), Some("task-1"));
    assert!(add_worktree(d.path(), "task-1").is_err(), "taken");
    for bad in ["", "../x", "a b", "-q", "a/b"] {
        assert!(add_worktree(d.path(), bad).is_err(), "{bad:?}");
    }
    // A branch of that name without a folder is refused too, and nothing is left behind.
    git(d.path(), &["branch", "held"]);
    assert!(add_worktree(d.path(), "held").is_err());
    assert!(!d.path().join(".claude").join("worktrees").join("held").exists());
    assert!(add_worktree(tempfile::tempdir().unwrap().path(), "x").is_err(), "not a repository");
}

#[test]
fn push_publishes_a_new_branch_then_plain_pushes() {
    let d = repo();
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(d.path(), &["remote", "add", "origin", remote.path().to_str().unwrap()]);
    assert_eq!(push_command("main", false), "git push -u origin main");
    assert_eq!(push_command("main", true), "git push");
    push(d.path(), "main", false).unwrap();
    let s = status(d.path()).unwrap().unwrap();
    assert_eq!(s.upstream.as_deref(), Some("origin/main"));
    std::fs::write(d.path().join("a.txt"), "two
").unwrap();
    commit(d.path(), &["a.txt".into()], "more", None).unwrap();
    assert_eq!(status(d.path()).unwrap().unwrap().ahead, 1);
    push(d.path(), "main", true).unwrap();
    assert_eq!(status(d.path()).unwrap().unwrap().ahead, 0);
    assert!(push(d.path(), "", true).is_err() && push(d.path(), "--force", false).is_err());
}

/// The pid of a process that has ended.
fn ended_pid() -> u32 {
    let mut p = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
    p.wait().unwrap();
    p.id()
}

/// A copy the way `claude --worktree w1` leaves it when it is killed: on its own branch, locked by its process.
fn cli_copy(d: &std::path::Path, lock: &str) -> PathBuf {
    let wt = d.join(".claude").join("worktrees").join("w1");
    git(d, &["worktree", "add", "-q", "--lock", "--reason", lock, "-b", "worktree-w1", wt.to_str().unwrap(), "HEAD"]);
    wt
}

#[test]
fn a_lock_left_by_an_ended_session_does_not_keep_the_copy() {
    let d = repo();
    commit_file(d.path(), ".gitignore", ".claude/\n");
    let wt = cli_copy(d.path(), &format!("claude session w1 (pid {})", std::process::id()));
    let e = merge_and_remove(&wt).unwrap_err();
    assert!(e.contains("the worktree stays") && e.contains("still running in it") && wt.exists(), "{e}");
    let relock = |reason: &str| {
        git(d.path(), &["worktree", "unlock", wt.to_str().unwrap()]);
        git(d.path(), &["worktree", "lock", "--reason", reason, wt.to_str().unwrap()]);
    };
    relock("on a USB stick");
    assert!(merge_and_remove(&wt).unwrap_err().contains("on a USB stick") && wt.exists(), "somebody's own lock stays");
    relock(&format!("claude session w1 (pid {})", ended_pid()));
    assert_eq!(merge_and_remove(&wt).unwrap(), "Nothing to merge and removed the worktree and its branch.");
    assert!(!wt.exists());
}

#[test]
fn removing_a_copy_leaves_what_a_folder_link_in_it_points_to() {
    let d = repo();
    commit_file(d.path(), ".gitignore", ".claude/\nnode_modules/\n");
    let wt = add_worktree(d.path(), "w1").unwrap();
    let shared = tempfile::tempdir().unwrap();
    std::fs::write(shared.path().join("keep.txt"), "keep").unwrap();
    std::fs::create_dir_all(wt.join("pkg")).unwrap();
    for link in [wt.join("node_modules"), wt.join("pkg").join("node_modules")] {
        // Rebuilt from its parts: git answers with forward slashes, which `mklink` takes for switches.
        let link: PathBuf = link.components().collect();
        let o = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(shared.path()).output().unwrap();
        assert!(o.status.success() && link.join("keep.txt").exists());
    }
    remove_worktree(d.path(), &wt, "main", false, false).unwrap();
    assert!(!wt.exists());
    assert!(shared.path().join("keep.txt").exists(), "git deleted the files behind the link");
}

#[test]
fn an_unused_copy_goes_with_its_branch_and_a_used_one_stays() {
    let d = repo();
    commit_file(d.path(), ".gitignore", ".claude/\n");
    let head = head_sha(d.path()).unwrap();
    let branch = || run(d.path(), &["rev-parse", "-q", "--verify", "refs/heads/worktree-w1"]).unwrap().ok;
    let over = format!("claude session w1 (pid {})", ended_pid());
    let wt = cli_copy(d.path(), &over);
    std::fs::write(wt.join("new.txt"), "work").unwrap();
    assert_eq!(remove_unused_worktree(d.path(), &wt, &head).unwrap(), Unused::InUse);
    std::fs::remove_file(wt.join("new.txt")).unwrap();
    commit_file(&wt, "b.txt", "b\n");
    assert_eq!(remove_unused_worktree(d.path(), &wt, &head).unwrap(), Unused::InUse, "it has a commit");
    git(&wt, &["reset", "-q", "--hard", &head]);
    assert!(wt.exists() && branch());
    // The main checkout has moved on meanwhile.
    commit_file(d.path(), "c.txt", "c\n");
    assert_eq!(remove_unused_worktree(d.path(), &wt, &head).unwrap(), Unused::Removed);
    assert!(!wt.exists() && !branch());
    // Asked again (ccx was closed in between), there is nothing left to do.
    assert_eq!(remove_unused_worktree(d.path(), &wt, &head).unwrap(), Unused::Removed);

    // Stopped while the files were still being written.
    let wt = cli_copy(d.path(), "initializing");
    std::fs::remove_file(wt.join("a.txt")).unwrap();
    let head = head_sha(d.path()).unwrap();
    assert_eq!(remove_unused_worktree(d.path(), &wt, &head).unwrap(), Unused::Removed);
    assert!(!wt.exists() && !branch());
}

#[test]
fn push_failure_names_the_reason() {
    let d = repo();
    let e = push(d.path(), "main", false).unwrap_err();
    assert!(!e.is_empty() && !e.contains("pushed"), "{e}");
}

#[test]
fn draft_input_has_the_diff_names_new_files_and_is_capped() {
    let d = repo();
    std::fs::write(d.path().join("a.txt"), "two
").unwrap();
    std::fs::write(d.path().join("n.txt"), "x
").unwrap();
    let t = diff_for_draft(d.path(), &["a.txt".into(), "n.txt".into()], 10_000);
    assert!(t.contains("+two") && t.contains("new file: n.txt"), "{t}");
    std::fs::write(d.path().join("a.txt"), "line
".repeat(5000)).unwrap();
    let t = diff_for_draft(d.path(), &["a.txt".into()], 500);
    assert!(t.len() < 600 && t.contains("[diff cut]"), "{}", t.len());
}
