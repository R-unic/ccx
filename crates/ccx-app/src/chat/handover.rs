//! Live sessions across a rebuild: this build detaches each running `claude`, the new one adopts it. Nothing is
//! killed or `--resume`d, so background tasks keep running. The process side and the transport are in
//! `ccx_session` and [`crate::hot`].

use super::*;
use ccx_session::Detached;

/// A session whose process is on its way to the new build.
pub(super) struct Moving {
    uid: u64,
    state: hot::LiveState,
    process: Detached,
}

impl ChatView {
    /// A turn is running somewhere, so the restart waits. Background tasks do not hold it up: they live through it.
    pub(super) fn turn_running(&self) -> bool {
        // A parked session left while attachments were being prepared keeps `preparing` for good (the message is
        // dropped), so it must not count.
        self.busy()
            || self.turn_active
            || self.preparing
            || !self.transcript.permissions.is_empty()
            || self.parked.iter().any(|p| p.session.as_ref().is_some_and(|s| s.is_busy()) || (p.turn_active && !p.preparing) || !p.transcript.permissions.is_empty())
    }

    /// Start the new exe, hand it the running processes and the other sessions' ids, and quit. Only called when no turn
    /// is running. If the new exe does not take over, this one carries on with every session.
    pub(super) fn relaunch_now(&mut self, took: Duration, cx: &mut Context<Self>) {
        let secs = took.as_secs();
        self.pump_session();
        self.pump_parked();
        let moving = self.detach_sessions();
        if self.turn_running() {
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
        let process = self.session.take()?.detach()?;
        // What the readers queued before they stopped belongs to the state that travels.
        self.pump_apply();
        let state = hot::LiveState {
            front,
            cwd: self.cwd.clone(),
            model: self.model.map(str::to_owned),
            effort: self.effort.map(str::to_owned),
            ultracode: self.ultracode,
            fast: self.fast,
            mode: self.mode,
            resume: self.resume.clone(),
            turns: self.turns,
            new_slot: self.outbox.new_slot,
            unread: self.unread,
            old_account: self.accounts.old_account(self.uid),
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
            if let Some(path) = id.zip(root.as_deref()).and_then(|(id, root)| ccx_history::session_path(root, &id)) {
                load_history_into(&mut live.transcript, &path);
            }
            live.transcript.restore(state.transcript);
            live.live_from = live.transcript.items.len();
            live.model = defaults::model_id(state.model.as_deref());
            live.effort = defaults::effort_id(state.effort.as_deref());
            live.ultracode = state.ultracode;
            live.fast = state.fast;
            live.mode = state.mode;
            live.resume = state.resume;
            live.turns = state.turns;
            live.unread = state.unread;
            live.outbox.new_slot = state.new_slot;
            live.outbox.prewarm_seen = true;
            match Session::adopt(process, live.queue.clone()) {
                Ok(s) => live.session = Some(s),
                Err(e) => self.toast(Notice::Error(format!("A running session could not be taken over ({e}); your next message resumes it."))),
            }
            if let Some(account) = state.old_account {
                self.accounts.set_old_account(live.uid, account);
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
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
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
}
