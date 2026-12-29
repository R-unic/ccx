//! Auto-merge (X2, `auto_merge_worktree`): after a turn ends in a session worktree, merge its commits into the main
//! checkout. Claude cannot do this itself (the CLI keeps a worktree session's git inside its worktree), so ccx does. A
//! merge that something stands in the way of is tried again when another session's turn ends or the user commits.

use super::*;
use ccx_git::AutoMerge;
use outbox::Queued;

/// What Claude is asked to do about a conflict; it can do all of it inside its own worktree.
fn conflict_prompt(branch: &str, base: &str, files: &[String]) -> String {
    format!("ccx could not merge `{branch}` into `{base}` because of conflicts in: {}. In this worktree, run `git merge {base}`, resolve the conflicts, run the tests and commit. ccx will merge the branch when your turn ends.", files.join(", "))
}

fn merged_text(branch: &str, base: &str, commits: usize) -> String {
    format!("Merged {commits} commit{} from {branch} into {base}.", if commits == 1 { "" } else { "s" })
}

/// Stands for a session that was closed while its merge waited; real uids count up from 0.
const CLOSED: u64 = u64::MAX;

/// Where Claude really is. With `claude --worktree` the session's folder is the main checkout; `init` says so.
fn merge_dir_of(transcript: &Transcript, cwd: &std::path::Path) -> Option<PathBuf> {
    let dir = transcript.init.as_ref().map(|i| PathBuf::from(&i.cwd)).filter(|d| d.is_dir()).unwrap_or_else(|| cwd.to_path_buf());
    in_git_repo(&dir).then_some(dir)
}

impl ChatView {
    /// Called when a turn of the swapped-in session ends successfully.
    pub(super) fn auto_merge_after_turn(&mut self, cx: &mut Context<Self>) {
        if !self.settings.auto_merge_worktree {
            return;
        }
        let Some(dir) = self.merge_dir() else { return };
        self.merge_all(vec![(self.uid, dir)], false, cx);
    }

    /// Merge these worktrees one after another, each for the session with that uid.
    fn merge_all(&mut self, jobs: Vec<(u64, PathBuf)>, again: bool, cx: &mut Context<Self>) {
        // With confirmation on, the checks run first and the merge waits for the user's answer.
        let ask = self.settings.confirm_auto_merge;
        cx.spawn(async move |this, cx| {
            for (uid, dir) in jobs {
                let d = dir.clone();
                let r = cx.background_executor().spawn(async move { if ask { ccx_git::auto_merge_preview(&d) } else { ccx_git::auto_merge(&d) } }).await;
                let _ = this.update(cx, |t, cx| match r {
                    AutoMerge::Merged { branch, base, commits } if ask => t.auto_merge_ask(uid, (branch, base, commits), cx),
                    r => t.auto_merge_done(uid, dir, r, again, cx),
                });
            }
        })
        .detach();
    }

    /// Try the skipped merges again. One whose session is working waits for the end of that turn, which merges by
    /// itself; one whose session was closed goes ahead, unless merges are asked about first (there is nowhere to ask).
    pub(super) fn retry_waiting_merges(&mut self, cx: &mut Context<Self>) {
        if !self.settings.auto_merge_worktree {
            self.merge_waiting.clear();
            self.keep_waiting_merges();
        }
        // A copy that was removed has nothing left to merge.
        self.merge_waiting.retain(|d| d.is_dir());
        if self.merge_waiting.is_empty() {
            return;
        }
        let live: Vec<(u64, PathBuf, bool)> = std::iter::once((self.uid, self.merge_dir(), self.turn_active || self.busy()))
            .chain(self.parked.iter().map(|p| (p.uid, merge_dir_of(&p.transcript, &p.cwd), p.turn_active || p.session.as_ref().is_some_and(|s| s.is_busy()))))
            .filter_map(|(uid, dir, working)| Some((uid, dir?, working)))
            .collect();
        let ask = self.settings.confirm_auto_merge;
        let mut jobs = Vec::new();
        self.merge_waiting.retain(|dir| {
            let job = match live.iter().find(|(_, d, _)| d == dir) {
                Some((_, _, true)) => None,
                Some((uid, ..)) => Some(*uid),
                None => (!ask).then_some(CLOSED),
            };
            jobs.extend(job.map(|uid| (uid, dir.clone())));
            job.is_none()
        });
        if !jobs.is_empty() {
            self.merge_all(jobs, true, cx);
        }
    }

    /// The swapped-in session's turn ended: whether its commits may be merged is decided anew.
    pub(super) fn forget_waiting_merge(&mut self) {
        if self.merge_waiting.is_empty() {
            return;
        }
        if let Some(dir) = self.merge_dir() {
            self.merge_waiting.retain(|d| *d != dir);
            self.keep_waiting_merges();
        }
    }

    /// Copies still waiting outlive ccx: a restart or hot reload must not forget them.
    fn keep_waiting_merges(&mut self) {
        if self.merges_kept && self.state.merge_waiting != self.merge_waiting {
            self.state.merge_waiting = self.merge_waiting.clone();
            self.save_state();
        }
    }

    fn merge_dir(&self) -> Option<PathBuf> {
        merge_dir_of(&self.transcript, &self.cwd)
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
            let d = dir.clone();
            let r = cx.background_executor().spawn(async move { ccx_git::auto_merge(&d) }).await;
            let _ = this.update(cx, |t, cx| t.auto_merge_done(uid, dir, r, false, cx));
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

    /// Report to the session that asked, which may have been left or closed since. `again`: this was a retry, so a merge
    /// that still has to wait says nothing new.
    fn auto_merge_done(&mut self, uid: u64, dir: PathBuf, r: AutoMerge, again: bool, cx: &mut Context<Self>) {
        self.merge_waiting.retain(|d| *d != dir);
        // The weekly check of the log follows a copy by its folder's name, across restarts.
        let copy = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // A retry with nothing left to do was merged some other way, which clears the earlier failure.
        if r != AutoMerge::Nothing || again {
            ccx_log::info!("auto-merge uid={uid} again={again} copy={copy}: {r:?}");
        }
        if matches!(r, AutoMerge::Skipped(_)) {
            self.merge_waiting.push(dir);
        }
        self.keep_waiting_merges();
        if r == AutoMerge::Nothing || (again && matches!(r, AutoMerge::Skipped(_))) {
            return;
        }
        if uid == self.uid {
            self.auto_merge_report(r, cx);
            self.splice_list();
        } else if let Some(i) = self.parked.iter().position(|p| p.uid == uid) {
            let mut p = self.parked.remove(i);
            swap_live!(self, p);
            self.auto_merge_report(r, cx);
            swap_live!(self, p);
            self.parked.insert(i.min(self.parked.len()), p);
        } else {
            // The session is gone, so the window says it.
            match r {
                AutoMerge::Merged { branch, base, commits } => self.toast(Notice::Info(merged_text(&branch, &base, commits))),
                AutoMerge::Conflict { branch, base, files } => self.toast(Notice::Error(format!("Not merged: {branch} conflicts with {base} in {}. Its session was closed; open it again to resolve them.", files.join(", ")))),
                AutoMerge::Nothing | AutoMerge::Skipped(_) => {}
            }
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
                self.transcript.push_notice(Notice::Info(merged_text(&branch, &base, commits)));
            }
            AutoMerge::Skipped(why) => {
                // The same reason after every turn would only be noise.
                if self.outbox.merge_skip.as_ref() != Some(&why) {
                    self.transcript.push_notice(Notice::Warn(format!("Not merged yet: {why}. ccx tries again when a session finishes a turn or you commit from the Git card.")));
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

    /// A session on a worktree whose finished work the main checkout's uncommitted `a.txt` keeps out.
    fn blocked(cx: &mut TestAppContext) -> (tempfile::TempDir, Entity<ChatView>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let (d, wt) = repo();
        commit_file(&wt, "a.txt", "from the worktree\n");
        std::fs::write(d.path().join("a.txt"), "someone's draft\n").unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(wt)));
        view.update(cx, |v, cx| {
            v.settings.auto_merge_worktree = true;
            v.settings.confirm_auto_merge = false;
            v.submit("hi".into(), cx);
        });
        wait_for(&view, cx, "the refusal", |v| said(v, "uncommitted changes in the main checkout to a.txt"));
        view.read_with(cx, |v, _| assert_eq!(v.merge_waiting.len(), 1));
        (d, view, cx)
    }

    #[gpui::test]
    fn a_merge_that_was_in_the_way_is_done_once_the_way_is_clear(cx: &mut TestAppContext) {
        let (d, view, cx) = blocked(cx);
        // Still blocked: it goes on waiting, without another notice.
        view.update(cx, |v, cx| v.retry_waiting_merges(cx));
        wait_for(&view, cx, "the second try", |v| v.merge_waiting.len() == 1);
        view.read_with(cx, |v, _| {
            let notices = v.transcript.items.iter().filter(|i| matches!(i, Item::Notice(Notice::Warn(t)) if t.contains("Not merged yet"))).count();
            assert_eq!(notices, 1);
        });
        std::fs::remove_file(d.path().join("a.txt")).unwrap();
        // While a turn runs here the merge is left to the end of that turn.
        view.update(cx, |v, cx| {
            v.turn_active = true;
            v.retry_waiting_merges(cx);
            assert_eq!(v.merge_waiting.len(), 1);
            v.turn_active = false;
            // Another session's turn ended.
            v.merge_retry = true;
            v.drain_outboxes(cx);
        });
        wait_for(&view, cx, "the merge", |v| said(v, "Merged 2 commits from w1 into main"));
        assert_eq!(std::fs::read_to_string(d.path().join("a.txt")).unwrap().trim_end(), "from the worktree");
        view.read_with(cx, |v, _| assert!(v.merge_waiting.is_empty()));
    }

    #[gpui::test]
    fn a_waiting_merge_is_recorded_until_it_is_done(cx: &mut TestAppContext) {
        let (d, view, cx) = blocked(cx);
        view.update(cx, |v, cx| {
            v.merges_kept = true; // `save_state` writes nothing in tests
            v.retry_waiting_merges(cx);
        });
        wait_for(&view, cx, "the record", |v| v.state.merge_waiting.len() == 1);
        std::fs::remove_file(d.path().join("a.txt")).unwrap();
        view.update(cx, |v, cx| v.retry_waiting_merges(cx));
        wait_for(&view, cx, "the record to clear", |v| v.state.merge_waiting.is_empty());
    }

    #[gpui::test]
    fn a_waiting_merge_outlives_its_session(cx: &mut TestAppContext) {
        let (d, view, cx) = blocked(cx);
        std::fs::remove_file(d.path().join("a.txt")).unwrap();
        view.update(cx, |v, cx| {
            v.new_session(d.path().to_path_buf(), cx);
            v.parked.clear();
            v.settings.auto_merge_worktree = true;
            v.settings.confirm_auto_merge = true;
            v.retry_waiting_merges(cx);
            assert_eq!(v.merge_waiting.len(), 1, "no session left to ask");
            v.settings.confirm_auto_merge = false;
            v.retry_waiting_merges(cx);
        });
        wait_for(&view, cx, "the merge", |v| v.toasts.list.iter().any(|t| matches!(&t.notice, Notice::Info(s) if s.contains("Merged 2 commits from w1 into main"))));
        assert!(d.path().join("a.txt").exists());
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
