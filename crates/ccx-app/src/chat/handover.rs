//! Live sessions across a rebuild: this build detaches each running `claude`, the new one adopts it. Nothing is
//! killed or `--resume`d, so background tasks keep running. The process side and the transport are in
//! `ccx_session` and [`crate::hot`].

use super::*;
use ccx_session::Detached;

/// A session whose process is on its way to the new build.
pub(super) struct Moving {
    uid: u64,
    pub(super) state: hot::LiveState,
    pub(super) process: Detached,
}

impl ChatView {
    /// Something the hand-over cannot carry is in flight, so the restart waits: a permission request (only this build
    /// can answer it), attachments being prepared, or queued messages due to go out when a turn ends. Running turns and
    /// background tasks do not hold it up: the new build takes over their processes mid-turn.
    pub(super) fn restart_blocked(&self) -> bool {
        let queue_due = |turn_active: bool, o: &outbox::Outbox| turn_active && !o.items.is_empty() && o.paused.is_none() && o.hold_until.is_none();
        // A parked session left while attachments were being prepared keeps `preparing` for good (the message is
        // dropped), so only the visible session's counts.
        self.preparing
            || !self.transcript.permissions.is_empty()
            || queue_due(self.turn_active, &self.outbox)
            || self.parked.iter().any(|p| !p.transcript.permissions.is_empty() || queue_due(p.turn_active, &p.outbox))
    }

    /// Start the new exe, hand it the running processes (mid-turn ones included) and the other sessions' ids, and
    /// quit. Only called when nothing [blocks the restart](Self::restart_blocked). If the new exe does not take over,
    /// this one carries on with every session.
    pub(super) fn relaunch_now(&mut self, took: Duration, cx: &mut Context<Self>) {
        let secs = took.as_secs();
        self.pump_session();
        self.pump_parked();
        let moving = self.detach_sessions();
        if self.restart_blocked() {
            // Something arrived while the readers were stopping (a permission request): wait for it.
            self.readopt(moving);
            self.hot.built = Some(took);
            return;
        }
        let moved: HashSet<u64> = moving.iter().map(|m| m.uid).collect();
        let parked = self.parked.iter().filter(|p| !moved.contains(&p.uid)).filter_map(|p| p.session_id().map(|id| (id, p.cwd.clone()))).collect();
        let session = self.current_session_id().filter(|_| !moved.contains(&self.uid));
        let h = hot::Handoff { cwd: self.cwd.clone(), session, bounds: self.hot.bounds, parked };
        match hot::relaunch(&h, moving.iter().map(|m| (m.state.clone(), &m.process)).collect()) {
            Ok(()) => {
                for m in moving {
                    m.process.release();
                }
                cx.quit()
            }
            Err(e) => {
                ccx_log::error!("relaunch failed: {e}");
                self.readopt(moving);
                self.toast_rebuild(Notice::Error(format!("Built in {secs}s, but {e}. This window is still the old build and its sessions keep running; quit ccx and start it again to use the new build.")));
                cx.notify();
            }
        }
    }

    /// Stop reading every running process, in the order the sidebar lists the sessions.
    pub(super) fn detach_sessions(&mut self) -> Vec<Moving> {
        let mut out: Vec<Moving> = self.detach_visible(true).into_iter().collect();
        let mut parked = std::mem::take(&mut self.parked);
        for p in parked.iter_mut() {
            swap_live!(self, p);
            out.extend(self.detach_visible(false));
            swap_live!(self, p);
        }
        self.parked = parked;
        out.sort_by_key(|m| m.uid);
        out
    }

    /// Detach the process of the session currently swapped in, if it has one.
    fn detach_visible(&mut self, front: bool) -> Option<Moving> {
        if !self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return None;
        }
        let session = self.session.take()?;
        let busy = session.is_busy();
        let process = session.detach()?;
        // What the readers queued before they stopped belongs to the state that travels. With no session `busy()`
        // reads false, so a running turn would look finished: `preparing` holds it open while the queue drains (a
        // result already queued has cleared `busy`, so that turn still ends).
        let preparing = self.preparing;
        self.preparing |= busy;
        self.pump_apply();
        self.preparing = preparing;
        self.sync_task_lists();
        let state = hot::LiveState {
            front,
            cwd: self.cwd.clone(),
            agent: self.agent,
            codex_model: self.codex_model.clone(),
            codex_effort: self.codex_effort.clone(),
            codex_login: self.codex_login,
            model: self.model.map(str::to_owned),
            effort: self.effort.map(str::to_owned),
            ultracode: self.ultracode,
            fast: self.fast,
            mode: self.mode,
            resume: self.resume.clone(),
            turns: self.turns,
            turn_active: self.turn_active,
            turn_age: self.turn_started.map(|t| t.elapsed().as_millis() as u64),
            new_slot: self.outbox.new_slot,
            unread: self.unread,
            old_account: None,
            run: self.accounts.running(self.uid).map(|r| (r.account, r.isolated)),
            pin: self.accounts.has_pin_entry(self.uid).then(|| self.accounts.pin(self.uid)),
            list_pinned: self.pinned_list().is_some(),
            transcript: self.transcript.carry(),
        };
        Some(Moving { uid: self.uid, state, process })
    }

    /// The hand-over did not happen: read the processes again here.
    pub(super) fn readopt(&mut self, moving: Vec<Moving>) {
        for m in moving {
            let slot = if m.uid == self.uid { Some((&mut self.session, self.queue.clone())) } else { self.parked.iter_mut().find(|p| p.uid == m.uid).map(|p| (&mut p.session, p.queue.clone())) };
            let Some((session, queue)) = slot else { continue };
            match Session::adopt(m.process, queue) {
                Ok(s) => *session = Some(s),
                Err(e) => ccx_log::error!("could not resume reading a session: {e}"),
            }
        }
    }

    /// In the new build: rebuild a session around each process taken over. True when one of them is now on screen.
    pub(super) fn adopt_sessions(&mut self, sessions: Vec<(hot::LiveState, Detached)>, cx: &mut Context<Self>) -> bool {
        if sessions.is_empty() {
            return false;
        }
        let root = ccx_history::LocalBackend::default_dir();
        let mut front = None;
        for (state, process) in sessions {
            let mut live = self.blank_live(state.cwd);
            let id = state.resume.clone().or_else(|| state.transcript.session_id().map(str::to_owned));
            live.agent = state.agent;
            live.codex_login = state.codex_login;
            let last = match (id, state.agent) {
                // Asked here and now (about a second, only after a rebuild): what the process says next follows these rows.
                (Some(id), ccx_session::Agent::Codex) => self.codex_for(state.codex_login).and_then(|c| {
                    let turns = ccx_session::codex_history::read_turns(&c, &id).inspect_err(|e| ccx_log::warn!("could not read a running ChatGPT session's history: {e}")).ok()?;
                    chatgpt_history::push_turns(&mut live.transcript, &mut live.user_images, turns)
                }),
                (id, _) => id.zip(root.as_deref()).and_then(|(id, root)| ccx_history::session_path(root, &id)).and_then(|path| load_history_into(&mut live.transcript, &mut live.user_images, &path)),
            };
            live.turn_end.extend(last.map(|u| (0, u)));
            live.transcript.restore(state.transcript);
            live.live_from = live.transcript.items.len();
            live.model = defaults::model_id(state.model.as_deref());
            live.effort = defaults::effort_id(state.effort.as_deref());
            (live.codex_model, live.codex_effort) = (state.codex_model, state.codex_effort);
            live.ultracode = state.ultracode;
            live.fast = state.fast;
            live.mode = state.mode;
            live.resume = state.resume;
            live.worktree = false;
            live.turns = state.turns;
            // A turn still running carries on here: it ends (and its queue moves on) when the process reports its result.
            live.turn_active = state.turn_active;
            live.turn_started = state.turn_age.and_then(|ms| Instant::now().checked_sub(Duration::from_millis(ms)));
            live.unread = state.unread;
            live.keep_list_pinned = state.list_pinned;
            live.outbox.new_slot = state.new_slot;
            live.outbox.prewarm_seen = true;
            match Session::adopt(process, live.queue.clone()) {
                Ok(s) => live.session = Some(s),
                Err(e) => self.toast(Notice::Error(format!("A running session could not be taken over ({e}); your next message resumes it."))),
            }
            // An older build only said which account a process waiting to restart still ran on.
            let run = state.run.map(|(account, isolated)| accounts::Run { account, isolated }).or(state.old_account.map(|account| accounts::Run { account, isolated: false }));
            if live.session.is_some() {
                self.accounts.set_running(live.uid, run);
            }
            if let Some(pin) = state.pin {
                self.accounts.set_pin(live.uid, pin);
            }
            if state.front {
                front = Some(live);
            } else {
                self.parked.push(live);
            }
        }
        let Some(mut front) = front else { return false };
        swap_live!(self, front);
        self.after_switch(cx);
        self.toast(Notice::Info("Relaunched with the new build; running sessions were kept.".into()));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts() -> Arc<Options> {
        opts_env(vec![])
    }

    fn opts_env(mut env: Vec<(std::ffi::OsString, std::ffi::OsString)>) -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        env.push(("MOCK_CLAUDE_SCENARIO".into(), "simple".into()));
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env, model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn wait(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
            if view.read_with(cx, |v, _| done(v)) {
                return;
            }
            assert!(Instant::now() < end, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn idle_after(v: &ChatView, turns: u64) -> bool {
        v.turns == turns && !v.busy() && !v.turn_active
    }

    /// A failed hand-over leaves every session, shown or parked, on the same process and usable.
    #[gpui::test]
    fn readopted_sessions_keep_their_processes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| {
            v.submit("one".into(), cx);
        });
        wait(&view, cx, "first turn", |v| idle_after(v, 1));
        view.update(cx, |v, cx| {
            v.new_session(std::env::temp_dir(), cx);
            v.submit("two".into(), cx);
        });
        wait(&view, cx, "second session's turn", |v| idle_after(v, 1));
        view.update(cx, |v, cx| {
            let pids = |v: &ChatView| (v.session.as_ref().map(|s| s.pid()), v.parked.iter().map(|p| p.session.as_ref().map(|s| s.pid())).collect::<Vec<_>>());
            let before = pids(v);
            let moving = v.detach_sessions();
            assert_eq!(moving.len(), 2);
            assert!(v.session.is_none() && v.parked.iter().all(|p| p.session.is_none()));
            v.readopt(moving);
            assert_eq!(pids(v), before);
            v.submit("three".into(), cx);
        });
        wait(&view, cx, "turn after readopt", |v| idle_after(v, 2));
    }

    /// What the new build does: a session built around a taken-over process is on screen and answers.
    #[gpui::test]
    fn adopted_session_continues_on_the_same_process(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (old, cx1) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        old.update(cx1, |v, cx| {
            v.submit("one".into(), cx);
        });
        wait(&old, cx1, "turn in the old view", |v| idle_after(v, 1));
        let (pid, moving) = old.update(cx1, |v, _| (v.session.as_ref().unwrap().pid(), v.detach_sessions()));
        let sessions: Vec<_> = moving.into_iter().map(|m| (m.state, m.process)).collect();

        let (new, cx2) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        new.update(cx2, |v, cx| {
            assert!(v.adopt_sessions(sessions, cx), "the front session is shown");
            assert_eq!(v.session.as_ref().unwrap().pid(), pid);
            assert!(v.parked.is_empty());
            assert_eq!(v.turns, 1);
            assert!(v.transcript.last_result.is_some() && v.transcript.init.is_some());
            v.submit("two".into(), cx);
        });
        wait(&new, cx2, "turn in the new view", |v| idle_after(v, 2));
        new.read_with(cx2, |v, _| assert_eq!(v.session.as_ref().unwrap().pid(), pid));
    }

    /// A list held above the composer by rows history does not keep (the edit card, a notice) stays there in the new
    /// build until the next turn.
    #[gpui::test]
    fn a_pinned_task_list_stays_pinned_in_the_new_build(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (old, cx1) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        old.update(cx1, |v, cx| {
            v.submit("one".into(), cx);
        });
        wait(&old, cx1, "turn in the old view", |v| idle_after(v, 1));
        let tasks = |v: &mut ChatView| {
            v.transcript.push_history_tool("t1", "TaskCreate", serde_json::json!({ "subject": "a" }), Some("Task #1 created successfully: a".into()), false);
            v.transcript.push_history_text("done");
        };
        let moving = old.update(cx1, |v, _| {
            tasks(v);
            v.transcript.push_notice(Notice::Info("held".into()));
            v.splice_list();
            assert!(v.pinned_list().is_some());
            v.detach_sessions()
        });
        let sessions: Vec<_> = moving.into_iter().map(|m| (m.state, m.process)).collect();
        assert!(sessions[0].0.list_pinned);

        let (new, cx2) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        new.update(cx2, |v, cx| {
            assert!(v.adopt_sessions(sessions, cx));
            // Stands in for the history file, which the mock does not write: it ends with the reply.
            tasks(v);
            v.splice_list();
            assert!(v.pinned_list().is_some(), "still above the composer");
            v.submit("two".into(), cx);
        });
        wait(&new, cx2, "turn in the new view", |v| idle_after(v, 2));
        new.read_with(cx2, |v, _| assert!(!v.keep_list_pinned));
    }

    /// A rebuild no longer waits for a running turn: it is handed over mid-turn and ends in the new build.
    #[gpui::test]
    fn running_turn_is_handed_over_and_ends_in_the_new_build(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let slow = || opts_env(vec![("MOCK_CLAUDE_DELAY_MS".into(), "150".into())]);
        let (old, cx1) = cx.add_window_view(|window, cx| ChatView::new(window, cx, slow()));
        old.update(cx1, |v, cx| {
            v.submit("one".into(), cx);
        });
        // A first turn, so the session id is known: the CLI reports it only when a turn starts.
        wait(&old, cx1, "first turn", |v| idle_after(v, 1));
        old.update(cx1, |v, cx| {
            v.submit("two".into(), cx);
        });
        wait(&old, cx1, "turn under way", |v| v.busy() && v.transcript.init.is_some());
        let (pid, moving) = old.update(cx1, |v, _| {
            assert!(!v.restart_blocked(), "a running turn alone does not hold the restart");
            (v.session.as_ref().unwrap().pid(), v.detach_sessions())
        });
        assert!(moving[0].state.turn_active && moving[0].state.turn_age.is_some(), "the turn travels as running");
        let sessions: Vec<_> = moving.into_iter().map(|m| (m.state, m.process)).collect();

        let (new, cx2) = cx.add_window_view(|window, cx| ChatView::new(window, cx, slow()));
        new.update(cx2, |v, cx| {
            assert!(v.adopt_sessions(sessions, cx));
            assert!(v.turn_active && v.turn_started.is_some());
        });
        wait(&new, cx2, "the turn ends in the new view", |v| idle_after(v, 2) && v.transcript.last_result.is_some());
        new.read_with(cx2, |v, _| assert_eq!(v.session.as_ref().unwrap().pid(), pid));
    }
}
