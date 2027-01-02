//! Tests of the process that starts while its first message is still being written (`session_ctl::start_while_writing`).

use super::*;
use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
use std::path::Path;

fn git(d: &Path, args: &[&str]) -> String {
    let o = ccx_git::run(d, args).unwrap();
    assert!(o.ok, "git {args:?}: {}", o.stderr);
    o.stdout.trim().to_owned()
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(".gitignore"), ".claude/\n").unwrap();
    for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "T"], &["config", "commit.gpgsign", "false"], &["add", "."], &["commit", "-qm", "start"]] {
        git(d.path(), a);
    }
    d
}

fn open<'a>(cx: &'a mut TestAppContext, cwd: &Path) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let opts = Arc::new(Options { claude: crate::test_mock::exe("mock-claude"), cwd: cwd.to_path_buf(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
    let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
    view.update(cx, |v, _| (v.settings.prewarm, v.settings.auto_separate_copy, v.max_live) = (true, false, 8));
    (view, cx)
}

/// A new chat in `repo`, set to work in a separate copy.
fn open_copy<'a>(cx: &'a mut TestAppContext, repo: &Path) -> (Entity<ChatView>, &'a mut VisualTestContext) {
    let (view, cx) = open(cx, repo);
    view.update(cx, |v, cx| {
        if !v.worktree {
            v.toggle_worktree(cx);
        }
    });
    (view, cx)
}

fn write(view: &Entity<ChatView>, cx: &mut VisualTestContext, text: &str) {
    let composer = view.read_with(cx, |v, _| v.composer.clone());
    composer.update(cx, |c, cx| c.apply_edit(text, text.len(), cx));
    frame(view, cx);
}

fn frame(view: &Entity<ChatView>, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    view.update(cx, |v, cx| v.pump(cx));
}

/// Several runs of git may pass until then, and all tests share the machine: a run was held up for 30 s on 2027-01-02.
fn wait_for(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
    let end = Instant::now() + Duration::from_secs(90);
    while !view.read_with(cx, |v, _| done(v)) {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(20));
        frame(view, cx);
    }
}

fn waiting(v: &ChatView) -> bool {
    v.session.as_ref().is_some_and(|s| s.is_alive() && s.is_waiting_for_first_use())
}

fn pid(view: &Entity<ChatView>, cx: &mut VisualTestContext) -> u32 {
    view.read_with(cx, |v, _| v.session.as_ref().expect("a process").pid())
}

fn turn_over(v: &ChatView) -> bool {
    v.turns == 1 && !v.busy() && !v.turn_active
}

fn copies(repo: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(repo.join(".claude").join("worktrees")).into_iter().flatten().flatten().map(|e| e.path()).collect()
}

/// Notes of copies nobody has used yet.
fn notes(repo: &Path) -> usize {
    std::fs::read_dir(repo.join(".git").join("early-copies")).map_or(0, |d| d.count())
}

#[gpui::test]
fn writing_starts_a_separate_copy_and_leaving_takes_it_away(cx: &mut TestAppContext) {
    let (d, other) = (repo(), tempfile::tempdir().unwrap());
    let (view, cx) = open_copy(cx, d.path());
    frame(&view, cx);
    assert!(view.read_with(cx, |v, _| v.session.is_none()), "an empty chat makes no copy");
    write(&view, cx, "/cle");
    assert!(view.read_with(cx, |v, _| v.session.is_none()), "this may be a command of ccx's");
    write(&view, cx, "fix the bug");
    assert!(view.read_with(cx, |v, _| waiting(v) && v.worktree_choosable()));
    wait_for(&view, cx, "the copy", |_| copies(d.path()).len() == 1);
    view.update(cx, |v, cx| v.new_session(other.path().to_path_buf(), cx));
    wait_for(&view, cx, "the copy to go", |_| copies(d.path()).is_empty() && notes(d.path()) == 0);
    assert_eq!(git(d.path(), &["branch", "--list", "worktree-*"]), "");

    // What was written is there again. Only going on with it starts the process.
    view.update(cx, |v, cx| {
        v.new_session(d.path().to_path_buf(), cx);
        if !v.worktree {
            v.toggle_worktree(cx);
        }
    });
    frame(&view, cx);
    let text = view.read_with(cx, |v, cx| v.composer.read(cx).text().to_owned());
    assert!(text == "fix the bug" && view.read_with(cx, |v, _| v.session.is_none()));
    write(&view, cx, "fix the bug now");
    assert!(view.read_with(cx, |v, _| waiting(v)));
}

#[gpui::test]
fn the_first_message_goes_to_the_process_started_while_it_was_written(cx: &mut TestAppContext) {
    let d = repo();
    let (view, cx) = open_copy(cx, d.path());
    write(&view, cx, "fix it");
    let early = pid(&view, cx);
    view.update(cx, |v, cx| assert!(v.submit("fix it".into(), cx)));
    wait_for(&view, cx, "the turn to end", turn_over);
    assert_eq!(pid(&view, cx), early);
    let made = copies(d.path());
    assert!(made.len() == 1 && notes(d.path()) == 0, "the copy is in use, so it stays");
    view.read_with(cx, |v, _| {
        assert!(!waiting(v));
        let at = v.transcript.init.as_ref().map(|i| PathBuf::from(&i.cwd)).expect("init");
        assert_eq!(at.file_name(), made[0].file_name(), "the session works in the copy");
    });
}

#[gpui::test]
fn a_commit_made_while_writing_is_in_the_copy_the_message_gets(cx: &mut TestAppContext) {
    let d = repo();
    let (view, cx) = open_copy(cx, d.path());
    write(&view, cx, "fix it");
    let first = pid(&view, cx);
    git(d.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    view.update(cx, |v, _| v.outbox.early_checked = None); // the next look is due
    frame(&view, cx);
    let second = pid(&view, cx);
    assert!(second != first && view.read_with(cx, |v, _| waiting(v)), "started over while it is being written");

    wait_for(&view, cx, "one copy left", |_| copies(d.path()).len() == 1 && notes(d.path()) == 1);
    git(d.path(), &["commit", "-q", "--allow-empty", "-m", "three"]);
    view.update(cx, |v, cx| assert!(v.submit("fix it".into(), cx)));
    assert_ne!(pid(&view, cx), second, "and when it is sent");
    wait_for(&view, cx, "the turn to end", turn_over);
    wait_for(&view, cx, "the older copies to go", |_| copies(d.path()).iter().filter(|c| c.join(".git").exists()).count() <= 1 && notes(d.path()) == 0);
    assert!(view.read_with(cx, |v, _| v.transcript.items.iter().all(|i| !matches!(i, Item::Notice(_)))), "none of this is worth a word");
}

#[gpui::test]
fn a_process_that_ends_before_its_message_says_nothing_and_is_not_started_again(cx: &mut TestAppContext) {
    let d = repo();
    std::fs::create_dir(d.path().join(".claude")).unwrap();
    std::fs::write(d.path().join(".claude").join("worktrees"), "in the way").unwrap();
    let (view, cx) = open_copy(cx, d.path());
    write(&view, cx, "fix it");
    wait_for(&view, cx, "it to end", |v| v.session.is_none());
    write(&view, cx, "fix it now");
    view.update(cx, |v, cx| {
        assert!(v.session.is_none() && v.outbox.writing && v.transcript.items.is_empty());
        assert!(v.submit("fix it now".into(), cx) && v.session.is_some(), "sending tries again");
    });
    wait_for(&view, cx, "nothing left to clear up", |_| notes(d.path()) == 0);
}

#[gpui::test]
fn a_message_left_half_written_does_not_keep_its_process(cx: &mut TestAppContext) {
    let d = repo();
    let (view, cx) = open_copy(cx, d.path());
    write(&view, cx, "fix it");
    assert!(view.read_with(cx, |v, _| waiting(v)));
    std::thread::sleep(Duration::from_millis(5));
    view.update(cx, |v, cx| {
        v.idle_exit = Some(Duration::from_millis(1));
        v.idle_tick(cx);
        v.idle_exit = None;
    });
    frame(&view, cx);
    assert!(view.read_with(cx, |v, _| v.session.is_none()));
    // "Merge and remove" wants the folder free: nothing starts in it meanwhile.
    view.update(cx, |v, _| {
        let removal = git_view::GitAction::Remove { main: v.cwd.clone(), base: "main".into(), force: false };
        v.git.running.insert(v.cwd.clone(), removal)
    });
    write(&view, cx, "fix it now");
    assert!(view.read_with(cx, |v, _| v.session.is_none()));
    view.update(cx, |v, _| v.git.running.clear());
    frame(&view, cx);
    assert!(view.read_with(cx, |v, _| waiting(v)), "going on with it starts it again");
}

#[gpui::test]
fn a_saved_session_starts_while_writing_and_closes_when_left(cx: &mut TestAppContext) {
    let (d, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = d.path().join("old.jsonl");
    std::fs::write(&file, "{\"type\":\"user\",\"uuid\":\"u1\",\"sessionId\":\"old\",\"message\":{\"role\":\"user\",\"content\":\"hello\"}}\n").unwrap();
    let old = SystemTime::now() - Duration::from_secs(86_400);
    let touch = |t| std::fs::OpenOptions::new().append(true).open(&file).unwrap().set_modified(t).unwrap();
    touch(old);
    let time = || std::fs::metadata(&file).unwrap().modified().unwrap();
    let info = ccx_history::SessionInfo { id: "old".into(), path: file.clone(), env: ccx_history::Environment::from_path(d.path()), title: "t".into(), renamed: false, last_prompt: None, modified: old, bytes: 0 };
    let reopen = |cx: &mut VisualTestContext, view: &Entity<ChatView>, text: &str| {
        view.update(cx, |v, cx| v.open_saved(info.clone(), cx));
        frame(view, cx);
        assert!(view.read_with(cx, |v, _| v.session.is_none()), "reading it starts nothing");
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        composer.update(cx, |c, cx| c.apply_edit(text, text.len(), cx));
        cx.run_until_parked();
        // A test's list of saved sessions is the real one, which does not have it.
        view.update(cx, |v, cx| {
            v.saved = vec![info.clone()];
            v.outbox.early_tried = false;
            v.pump(cx);
            assert!(waiting(v));
            assert!(v.current_session_id().as_deref() == Some("old") && v.resume.is_some(), "it is still known by its id");
        });
    };
    let (view, cx) = open(cx, other.path());
    // The folder has an unsent message for a new session.
    view.update(cx, |v, cx| v.new_session(d.path().to_path_buf(), cx));
    write(&view, cx, "for a new session");

    reopen(cx, &view, "go on");
    touch(SystemTime::now());
    let uid = view.read_with(cx, |v, _| v.uid);
    view.update(cx, |v, cx| {
        v.new_session(other.path().to_path_buf(), cx);
        assert!(v.parked.iter().all(|p| p.uid != uid), "nothing was sent, so it is not kept running");
    });
    wait_for(&view, cx, "its old time", |_| time() == old);

    reopen(cx, &view, "go on, please");
    let early = pid(&view, cx);
    view.update(cx, |v, cx| {
        assert!(v.submit("go on, please".into(), cx));
        assert!(v.resume.is_none() && v.session.as_ref().is_some_and(|s| s.pid() == early && s.config.resume.as_deref() == Some("old")));
    });
    wait_for(&view, cx, "the turn to end", turn_over);
    let key = ccx_history::new_session_key(&ccx_history::canonical(d.path()));
    assert_eq!(view.read_with(cx, |v, _| v.drafts.get(&key).map(|d| d.text.clone())).as_deref(), Some("for a new session"), "another session's message is not used up");
}
