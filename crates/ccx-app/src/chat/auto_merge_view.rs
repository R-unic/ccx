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
        let Some(dir) = self.merge_dir() else { return };
        let uid = self.uid;
        // With confirmation on, the checks run first and the merge waits for the user's answer.
        let ask = self.settings.confirm_auto_merge;
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { if ask { ccx_git::auto_merge_preview(&dir) } else { ccx_git::auto_merge(&dir) } }).await;
            let _ = this.update(cx, |t, cx| match r {
                AutoMerge::Merged { branch, base, commits } if ask => t.auto_merge_ask(uid, (branch, base, commits), cx),
                r => t.auto_merge_done(uid, r, cx),
            });
        })
        .detach();
    }

    /// Where Claude really is. With `claude --worktree` the session's folder is the main checkout; `init` says so.
    fn merge_dir(&self) -> Option<PathBuf> {
        let dir = self.transcript.init.as_ref().map(|i| PathBuf::from(&i.cwd)).filter(|d| d.is_dir()).unwrap_or_else(|| self.cwd.clone());
        in_git_repo(&dir).then_some(dir)
    }

    /// Hold the merge until the user answers on the card above the composer.
    fn auto_merge_ask(&mut self, uid: u64, ask: (String, String, usize), cx: &mut Context<Self>) {
        if uid == self.uid {
            self.outbox.merge_ask = Some(ask);
        } else if let Some(p) = self.parked.iter_mut().find(|p| p.uid == uid) {
            p.outbox.merge_ask = Some(ask);
        }
        cx.notify();
    }

    /// "Merge" on the card: run the merge now (it repeats every check, so a change since the question is caught).
    fn auto_merge_accept(&mut self, cx: &mut Context<Self>) {
        self.outbox.merge_ask = None;
        let Some(dir) = self.merge_dir() else { return };
        let uid = self.uid;
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { ccx_git::auto_merge(&dir) }).await;
            let _ = this.update(cx, |t, cx| t.auto_merge_done(uid, r, cx));
        })
        .detach();
        cx.notify();
    }

    /// The card above the composer while a merge waits for an answer. "Not now" asks again after the next turn.
    pub(super) fn merge_ask_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (branch, base, commits) = self.outbox.merge_ask.clone()?;
        let color = theme::accent();
        let text = format!("Merge {commits} commit{} from {branch} into {base}?", if commits == 1 { "" } else { "s" });
        Some(
            div().w_full().flex().justify_center().px_6().pb_2().child(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded(ui::radius(12.))
                    .bg(theme::panel())
                    .border_1()
                    .border_color(color.opacity(0.45))
                    .shadow(theme::elevation(1))
                    .child(div().flex_none().child(ui::glyph("⎇", 14., color)))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(ui::ellipsis(text)))
                    .child(ui::button("merge-ask-no", "Not now", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                        this.outbox.merge_ask = None;
                        cx.notify();
                    })))
                    .child(ui::button("merge-ask-yes", "Merge", Kind::Primary).on_click(cx.listener(|this, _, _, cx| this.auto_merge_accept(cx)))),
            ),
        )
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
                self.transcript.push_notice(Notice::Warn(format!("{branch} conflicts with {base}. Asking {} to resolve it.", self.agent.name())));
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
            v.settings.confirm_auto_merge = false;
            v.submit("again".into(), cx);
        });
        wait_for(&view, cx, "the merge", |v| said(v, "Merged 1 commit from w1 into main"));
        assert!(d.path().join("b.txt").exists());
    }

    #[gpui::test]
    fn the_merge_waits_for_an_answer_by_default(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt)));
        view.update(cx, |v, cx| {
            assert!(v.settings.confirm_auto_merge, "asks by default");
            v.settings.auto_merge_worktree = true;
            v.submit("hi".into(), cx);
        });
        wait_for(&view, cx, "the question", |v| v.outbox.merge_ask.is_some());
        assert!(!d.path().join("b.txt").exists(), "nothing merged before the answer");
        view.update(cx, |v, cx| v.auto_merge_accept(cx));
        wait_for(&view, cx, "the merge", |v| said(v, "Merged 1 commit from w1 into main"));
        assert!(d.path().join("b.txt").exists());
        view.read_with(cx, |v, _| assert!(v.outbox.merge_ask.is_none()));
    }

    fn ask_merge_remove(v: &mut ChatView, main: PathBuf, branch: &str, cx: &mut Context<ChatView>) {
        v.git.pending = Some(super::git_view::GitAction::MergeRemove { main, branch: branch.into() });
        v.git_confirm(cx);
    }

    #[gpui::test]
    fn merge_and_remove_ends_the_copy_and_says_so(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt.clone())));
        let main = d.path().to_path_buf();
        view.update(cx, |v, cx| ask_merge_remove(v, main, "w1", cx));
        wait_for(&view, cx, "the removal", |v| said(v, "removed the worktree"));
        assert!(d.path().join("b.txt").exists() && !wt.exists());
        view.read_with(cx, |v, _| assert!(v.git.pending.is_none() && matches!(v.git.result, Some(Ok(_)))));
    }

    #[gpui::test]
    fn the_conversation_goes_on_in_the_main_checkout_after_merge_and_remove(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt.clone())));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait_for(&view, cx, "the first turn", |v| !v.turn_active && v.turns == 1);
        let id = view.read_with(cx, |v, _| v.current_session_id().expect("the first turn opened a session"));
        let main = d.path().to_path_buf();
        view.update(cx, |v, cx| ask_merge_remove(v, main.clone(), "w1", cx));
        wait_for(&view, cx, "the removal", |v| said(v, "goes on in"));
        assert!(!wt.exists());
        view.read_with(cx, |v, _| {
            assert_eq!(v.cwd, main, "the view moved out of the removed folder");
            assert!(v.session.is_none(), "the process that held the folder is gone");
        });
        view.update(cx, |v, cx| v.submit("again".into(), cx));
        wait_for(&view, cx, "the second turn", |v| !v.turn_active && v.turns == 2);
        view.read_with(cx, |v, _| {
            assert_eq!(v.current_session_id().as_deref(), Some(id.as_str()), "the same conversation, not a new one");
            assert!(!v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(_)))));
        });
    }

    #[gpui::test]
    fn merge_and_remove_keeps_the_copy_on_a_conflict(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        commit_file(d.path(), "b.txt", "from main\n");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt.clone())));
        let main = d.path().to_path_buf();
        view.update(cx, |v, cx| ask_merge_remove(v, main, "w1", cx));
        wait_for(&view, cx, "the refusal", |v| matches!(&v.git.result, Some(Err(e)) if e.contains("conflicts with main in b.txt")));
        assert!(wt.exists());
        assert_eq!(std::fs::read_to_string(d.path().join("b.txt")).unwrap(), "from main\n");
        view.read_with(cx, |v, _| assert!(v.git.pending.is_some(), "the card stays up with the reason"));
    }

    #[gpui::test]
    fn a_conflict_is_sent_to_claude_once(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        commit_file(d.path(), "b.txt", "from main\n");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt)));
        view.update(cx, |v, cx| {
            v.settings.auto_merge_worktree = true;
            v.settings.confirm_auto_merge = false;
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
