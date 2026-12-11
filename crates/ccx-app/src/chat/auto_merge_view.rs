//! Auto-merge (X2, `auto_merge_worktree`): after a turn ends in a session worktree, merge its commits into the main
//! checkout. Claude cannot do this itself (the CLI keeps a worktree session's git inside its worktree), so ccx does.

use super::*;
use ccx_git::AutoMerge;
use outbox::Queued;

/// What Claude is asked to do about a conflict; it can do all of it inside its own worktree.
fn conflict_prompt(branch: &str, base: &str, files: &[String]) -> String {
    format!("ccx could not merge `{branch}` into `{base}` because of conflicts in: {}. In this worktree, run `git merge {base}`, resolve the conflicts, run the tests and commit. ccx will merge the branch when your turn ends.", files.join(", "))
}

impl ChatView {
    /// Called when a turn of the swapped-in session ends successfully.
    pub(super) fn auto_merge_after_turn(&mut self, cx: &mut Context<Self>) {
        if !self.settings.auto_merge_worktree {
            return;
        }
        // With `claude --worktree` the session's folder is the main checkout; `init` says where Claude really is.
        let dir = self.transcript.init.as_ref().map(|i| PathBuf::from(&i.cwd)).filter(|d| d.is_dir()).unwrap_or_else(|| self.cwd.clone());
        if !in_git_repo(&dir) {
            return;
        }
        let uid = self.uid;
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { ccx_git::auto_merge(&dir) }).await;
            let _ = this.update(cx, |t, cx| t.auto_merge_done(uid, r, cx));
        })
        .detach();
    }

    /// Report to the session that asked, which may have been left or closed since.
    fn auto_merge_done(&mut self, uid: u64, r: AutoMerge, cx: &mut Context<Self>) {
        if r == AutoMerge::Nothing {
            return;
        }
        ccx_log::info!("auto-merge uid={uid}: {r:?}");
        if uid == self.uid {
            self.auto_merge_report(r, cx);
            self.splice_list();
        } else if let Some(i) = self.parked.iter().position(|p| p.uid == uid) {
            let mut p = self.parked.remove(i);
            swap_live!(self, p);
            self.auto_merge_report(r, cx);
            swap_live!(self, p);
            self.parked.insert(i.min(self.parked.len()), p);
        }
        self.git_refresh(cx);
        cx.notify();
    }

    fn auto_merge_report(&mut self, r: AutoMerge, cx: &mut Context<Self>) {
        match r {
            AutoMerge::Nothing => {}
            AutoMerge::Merged { branch, base, commits } => {
                self.outbox.merge_conflict_sent = false;
                self.outbox.merge_skip = None;
                self.transcript.push_notice(Notice::Info(format!("Merged {commits} commit{} from {branch} into {base}.", if commits == 1 { "" } else { "s" })));
            }
            AutoMerge::Skipped(why) => {
                // The same reason after every turn would only be noise.
                if self.outbox.merge_skip.as_ref() != Some(&why) {
                    self.transcript.push_notice(Notice::Warn(format!("Not merged yet: {why}.")));
                    self.outbox.merge_skip = Some(why);
                }
            }
            AutoMerge::Conflict { branch, base, files } => {
                // Claude is asked once; if the conflict is still there afterwards it is the user's turn, not a loop.
                if std::mem::replace(&mut self.outbox.merge_conflict_sent, true) {
                    self.transcript.push_notice(Notice::Warn(format!("Not merged: {branch} still conflicts with {base} in {}.", files.join(", "))));
                    return;
                }
                self.transcript.push_notice(Notice::Warn(format!("{branch} conflicts with {base}. Asking Claude to resolve it.")));
                self.outbox.items.insert(0, Queued { text: conflict_prompt(&branch, &base, &files), attachments: Vec::new() });
                // A paused queue stays paused, and a running turn finishes first.
                if self.outbox.paused.is_none() {
                    self.send_next_queued(cx);
                }
                self.schedule_flush(cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn git(d: &std::path::Path, a: &[&str]) {
        let o = ccx_git::run(d, a).unwrap();
        assert!(o.ok, "git {a:?}: {}", o.stderr);
    }

    fn commit_file(d: &std::path::Path, name: &str, text: &str) {
        std::fs::write(d.join(name), text).unwrap();
        git(d, &["add", "."]);
        git(d, &["commit", "-q", "-m", name]);
    }

    /// A repository with one session worktree holding one commit.
    fn repo() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        git(d.path(), &["init", "-q", "-b", "main"]);
        git(d.path(), &["config", "user.email", "t@example.com"]);
        git(d.path(), &["config", "user.name", "T"]);
        git(d.path(), &["config", "commit.gpgsign", "false"]);
        commit_file(d.path(), ".gitignore", ".claude/\n");
        let wt = ccx_git::add_worktree(d.path(), "w1").unwrap();
        commit_file(&wt, "b.txt", "from the worktree\n");
        (d, wt)
    }

    fn wait_for(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !view.read_with(cx, |v, _| done(v)) {
            assert!(Instant::now() < end, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
        }
    }

    fn opts(cwd: PathBuf) -> Arc<Options> {
        Arc::new(Options { claude: crate::test_mock::exe("mock-claude"), cwd, env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn said(v: &ChatView, part: &str) -> bool {
        v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(t) | Notice::Warn(t)) if t.contains(part)))
    }

    #[gpui::test]
    fn a_finished_turn_merges_the_worktree_only_when_asked_to(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt)));
        view.update(cx, |v, cx| {
            assert!(!v.settings.auto_merge_worktree, "off unless turned on");
            v.submit("hi".into(), cx);
        });
        wait_for(&view, cx, "the first turn", |v| !v.turn_active);
        cx.run_until_parked();
        assert!(!d.path().join("b.txt").exists());
        view.update(cx, |v, cx| {
            v.settings.auto_merge_worktree = true;
            v.submit("again".into(), cx);
        });
        wait_for(&view, cx, "the merge", |v| said(v, "Merged 1 commit from w1 into main"));
        assert!(d.path().join("b.txt").exists());
    }

    #[gpui::test]
    fn a_conflict_is_sent_to_claude_once(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        commit_file(d.path(), "b.txt", "from main\n");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt)));
        view.update(cx, |v, cx| {
            v.settings.auto_merge_worktree = true;
            v.submit("hi".into(), cx);
        });
        // The mock does not resolve anything, so the turn answering the request finds the same conflict.
        wait_for(&view, cx, "the second report", |v| said(v, "still conflicts"));
        view.read_with(cx, |v, _| {
            let asked = v.transcript.items.iter().filter(|i| matches!(i, Item::User { text } if text.contains("git merge main"))).count();
            assert_eq!(asked, 1);
        });
        assert_eq!(std::fs::read_to_string(d.path().join("b.txt")).unwrap(), "from main\n");
    }
}
