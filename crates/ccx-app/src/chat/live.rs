//! Several live sessions: switching, parking, closing, the process cap and idle exit.

use super::*;

impl ChatView {
    /// Start over with an empty conversation in `cwd` (the next message spawns claude there). The session being left is
    /// parked, not killed, when it has a process or conversation of its own. One exception: moving to another folder
    /// closes a new session with nothing sent, whose only process is the idle one started ahead of time.
    pub(super) fn new_session(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        let cwd = ccx_history::canonical(&cwd);
        self.stash_draft(cx);
        let mut fresh = self.blank_live(cwd.clone());
        fresh.outbox.new_slot = self.free_new_slot(&cwd);
        swap_live!(self, fresh);
        let old = fresh;
        // The folder ccx was launched in may be stored as typed, so compare canonical paths.
        if old.unsent() && ccx_history::canonical(&old.cwd) != self.cwd {
            drop(old); // kills its process before the next pump prewarms one in the new folder
        } else {
            self.park(old);
        }
        self.after_switch(cx);
        cx.notify();
    }

    /// A new session with no project folder: just a conversation (`no_folder`).
    pub(super) fn new_chat(&mut self, cx: &mut Context<Self>) {
        match crate::no_folder::dir() {
            Some(dir) => self.new_session(dir.to_path_buf(), cx),
            None => ccx_log::error!("could not create the folder for sessions without a project"),
        }
    }

    pub(super) fn blank_live(&mut self, cwd: PathBuf) -> LiveSession {
        let uid = self.next_uid;
        self.next_uid += 1;
        let transcript = Transcript::new(Some(self.waker.highlighter(uid)));
        let w = self.waker.clone();
        let list = ListState::new(0, ListAlignment::Top, px(800.));
        list.set_scroll_handler(|_, window, _| window.refresh());
        LiveSession {
            uid,
            transcript,
            list,
            session: None,
            queue: EventQueue::new(move || w.wake_for(uid)),
            agent: ccx_session::agent::active(),
            model: self.default_model(),
            effort: defaults::effort_id(self.settings.effort.as_deref()),
            codex_model: self.settings.codex_model.clone(),
            codex_effort: self.settings.codex_effort.clone(),
            codex_login: Some(self.state.codex_login_default).filter(|n| self.state.codex_login(*n).is_some()).unwrap_or(0),
            ultracode: self.settings.ultracode,
            fast: self.fast,
            mode: self.default_mode(),
            worktree: self.settings.worktree_default(),
            copy_picked: false,
            copy_for_busy: false,
            turn_started: None,
            resume: None,
            snap: Vec::new(),
            starts: vec![0],
            checkpoints: None,
            turns: 0,
            open_edits: Vec::new(),
            tracked: HashSet::new(),
            scan_from: 0,
            turn_active: false,
            preparing: false,
            edited: HashMap::new(),
            user_anchors: HashMap::new(),
            user_images: HashMap::new(),
            rewind: None,
            turn_end: HashMap::new(),
            resume_at: None,
            pending_fork: None,
            editing: None,
            thinking_open: HashSet::new(),
            runs_open: HashSet::new(),
            task_lists: Vec::new(),
            tasks_collapsed: HashSet::new(),
            tasks_unfolded: HashSet::new(),
            keep_list_pinned: false,
            live_from: 0,
            copied: None,
            previews: HashMap::new(),
            attachments: Vec::new(),
            deny_open: false,
            cwd,
            last_active: Instant::now(),
            unread: false,
            limit: None,
            outbox: Default::default(),
            offer: Default::default(),
            check: Default::default(),
            term: None,
            mcp_off: Default::default(),
            mcp_off_sent: Default::default(),
        }
    }

    /// Keep a session the user just left, or drop it (killing its process) when it has nothing of its own.
    pub(super) fn park(&mut self, old: LiveSession) {
        if old.worth_keeping() {
            self.parked.push(old);
        }
    }

    /// Window-level follow-up after the visible session changed.
    pub(super) fn after_switch(&mut self, cx: &mut Context<Self>) {
        self.waker.visible.store(self.uid, Ordering::Relaxed);
        self.unread = false;
        if let Some(id) = self.current_session_id() {
            self.improve.clear_suggested(&id);
        }
        select::clear();
        self.clear_dictation_message(cx);
        self.state.last_env = Some(self.cwd.clone());
        self.save_state();
        self.all_sessions = None;
        self.env_menu = false;
        self.menu = None;
        self.pop = None;
        self.renaming = None;
        self.rename_live = false;
        self.session_menu = None;
        self.confirm_close = None;
        self.splice_list();
        self.load_draft(cx);
        let placeholder = greeting::placeholder(self.uid, crate::no_folder::is(&self.cwd));
        self.composer.update(cx, |c, cx| c.set_placeholder(placeholder, cx));
        self.refresh_saved(cx);
        self.load_recent_folders(cx);
        // Don't wait for the file tick: drop the previous session's branch and read this one's now.
        if self.git.cwd != self.cwd {
            // Show the last known branch for this folder straight away; the refresh below corrects it.
            let (status, worktree, root) = self.git.cache.get(&self.cwd).cloned().unwrap_or_default();
            self.git.status = status;
            self.git.worktree = worktree;
            self.git.root = root;
            self.git.selected.clear();
            self.git.diffs.clear();
            self.git.pending = None;
            self.git.stamp = None;
            // A refresh for the previous folder may be in flight: its result is dropped on landing, so don't queue behind it.
            self.git.loading = false;
            self.git.stale = false;
        }
        if !cfg!(test) {
            self.git_refresh(cx);
        }
        if self.workflows.loaded_for().is_none_or(|f| *f != self.cwd) {
            self.workflows_reload(cx);
        }
    }

    /// Show the live session `uid`; the one on screen is parked.
    pub(super) fn switch_to(&mut self, uid: u64, cx: &mut Context<Self>) {
        if uid == self.uid {
            return;
        }
        let Some(ix) = self.parked.iter().position(|p| p.uid == uid) else { return };
        self.stash_draft(cx);
        let mut other = self.parked.remove(ix);
        swap_live!(self, other);
        self.park(other);
        self.after_switch(cx);
        cx.notify();
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab: show the next or previous live session in sidebar order, wrapping around.
    pub(super) fn step_session(&mut self, dir: isize, cx: &mut Context<Self>) {
        let rows = self.live_rows();
        let Some(at) = rows.iter().position(|r| r.0 == self.uid) else { return };
        let n = rows.len() as isize;
        if n < 2 {
            return;
        }
        let uid = rows[(at as isize + dir).rem_euclid(n) as usize].0;
        self.switch_to(uid, cx);
    }

    /// Ctrl+J: jump to the session that most needs the user: a permission request first, then a finished turn they
    /// have not seen. Does nothing when every other session is quiet.
    pub(super) fn jump_to_attention(&mut self, cx: &mut Context<Self>) {
        let pick = self.parked.iter().filter(|p| p.status() == LiveStatus::NeedsPermission).map(|p| p.uid).next().or_else(|| self.parked.iter().find(|p| p.unread).map(|p| p.uid));
        if let Some(uid) = pick {
            self.switch_to(uid, cx);
        }
    }

    /// Ctrl+W: close the session on screen. An open image or dialog is what has the focus, so that closes instead. A
    /// lone session with no conversation stays: closing it would only put another one like it in its place.
    pub(super) fn close_focused(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.lightbox.take().is_some() {
            cx.notify();
            return;
        }
        if self.close_dialog(w, cx) || (self.parked.is_empty() && self.blank_session()) {
            return;
        }
        let uid = self.uid;
        self.close_live(uid, cx);
        // The sidebar's "Close?" is not seen with the sidebar hidden.
        if self.confirm_close == Some(uid) {
            self.toast(Notice::Info("This session is still busy. Press Ctrl+W again to close it, or Esc to keep it.".into()));
        }
    }

    /// Close a live session (its process tree is killed). Busy or permission-waiting ones need a second press.
    pub(super) fn close_live(&mut self, uid: u64, cx: &mut Context<Self>) {
        let status = if uid == self.uid { Some(LiveStatus::of(&self.transcript, &self.session, self.turn_active)) } else { self.parked.iter().find(|p| p.uid == uid).map(|p| p.status()) };
        let Some(status) = status else { return };
        if matches!(status, LiveStatus::Working | LiveStatus::NeedsPermission | LiveStatus::Background) && self.confirm_close != Some(uid) {
            self.confirm_close = Some(uid);
            cx.notify();
            return;
        }
        self.confirm_close = None;
        let started = Instant::now();
        Self::watch_for_stalls(cx);
        crate::stall::step("close: read the session");
        let ended_id = self.live_session_id(uid);
        let ended_in = if uid == self.uid { Some((self.cwd.clone(), self.is_job())) } else { self.parked.iter().find(|p| p.uid == uid).map(|p| (p.cwd.clone(), self.workflows.cfgs.contains_key(&p.uid))) };
        if uid == self.uid {
            crate::stall::step("close: save the draft");
            self.stash_draft(cx);
            let mut next = match self.parked.pop() {
                Some(p) => p,
                None => {
                    let cwd = self.cwd.clone();
                    self.blank_live(cwd)
                }
            };
            swap_live!(self, next); // `next` now holds the closed session and is dropped here
            crate::stall::step("close: show the next session");
            self.after_switch(cx);
            crate::stall::step("close: drop the session");
        } else {
            crate::stall::step("close: drop the session");
            self.parked.retain(|p| p.uid != uid);
        }
        if let (Some((folder, false)), Some(id)) = (&ended_in, ended_id) {
            crate::stall::step("close: automatic retro");
            self.auto_retro_on_end(id, folder.clone(), cx);
        }
        if let Some((folder, false)) = ended_in {
            crate::stall::step("close: session-end workflows");
            self.workflows.fire_event(ccx_workflow::spec::Event::SessionEnd, &folder);
        }
        ccx_log::info!("close uid={uid} handled in {} ms", started.elapsed().as_millis());
        crate::stall::step("close: handled");
        cx.notify();
    }

    fn watch_for_stalls(cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        crate::stall::arm(|beat| {
            cx.spawn(async move |_, cx| {
                while let Some(wait) = beat() {
                    cx.background_executor().timer(wait).await;
                }
            })
            .detach();
        });
    }

    /// Dot for a session in the sidebar, like Claude Code's: needs you, working, or finished but unread.
    /// None for a quiet session the user has seen.
    pub(super) fn session_dot(status: LiveStatus, unread: bool) -> Option<(Hsla, bool, &'static str)> {
        match status {
            LiveStatus::NeedsPermission => Some((theme::warn(), true, "Needs you")),
            LiveStatus::Working => Some((theme::accent(), true, "Working")),
            _ if unread => Some((theme::link(), false, "Finished, not viewed yet")),
            LiveStatus::Background => Some((theme::accent(), false, "Background tasks running")),
            _ => None,
        }
    }

    /// Status and unread flag of the live session that has saved-session id `id`, if any.
    pub(super) fn live_by_session_id(&self, id: &str) -> Option<(LiveStatus, bool)> {
        if self.current_session_id().as_deref() == Some(id) {
            return Some((LiveStatus::of(&self.transcript, &self.session, self.turn_active), false));
        }
        self.parked.iter().find(|p| p.session_id().as_deref() == Some(id)).map(|p| (p.status(), p.unread))
    }

    /// Every live session as (uid, status, title, folder), oldest first; the visible one is `self.uid`.
    pub(super) fn live_rows(&self) -> Vec<(u64, LiveStatus, String, PathBuf)> {
        let title_of = |t: &Transcript, id: Option<String>| self.title_for(t, id);
        let mut rows: Vec<_> = self.parked.iter().map(|p| (p.uid, p.status(), title_of(&p.transcript, p.session_id()), p.cwd.clone())).collect();
        rows.push((self.uid, LiveStatus::of(&self.transcript, &self.session, self.turn_active), title_of(&self.transcript, self.current_session_id()), self.cwd.clone()));
        rows.sort_by_key(|r| (self.live_order.iter().position(|u| *u == r.0).unwrap_or(usize::MAX), r.0));
        rows
    }

    /// Drag-drop in the live list: put row `from` at row `to`'s place and remember the order.
    pub(super) fn move_live(&mut self, from: u64, to: u64, cx: &mut Context<Self>) {
        let mut order: Vec<u64> = self.live_rows().iter().map(|r| r.0).collect();
        let (Some(a), Some(b)) = (order.iter().position(|u| *u == from), order.iter().position(|u| *u == to)) else { return };
        if ccx_history::move_item(&mut order, a, b) {
            self.live_order = order;
            cx.notify();
        }
    }

    /// Saved sessions in the user's dragged order (see `State::session_order`); unlisted ones first, newest first.
    pub(super) fn ordered_saved(&self) -> Vec<ccx_history::SessionInfo> {
        let pos = |id: &str| self.state.session_order.iter().position(|o| o == id);
        let mut v = self.saved.clone();
        v.sort_by_key(|s| pos(&s.id).map_or(0, |p| p + 1)); // stable: unlisted (0) keep recency order
        v
    }

    /// Drag-drop in the recent list: put session `from` at `to`'s place and save the order.
    pub(super) fn move_saved(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        let mut order: Vec<String> = self.ordered_saved().into_iter().map(|s| s.id).collect();
        let (Some(a), Some(b)) = (order.iter().position(|u| u == from), order.iter().position(|u| u == to)) else { return };
        if ccx_history::move_item(&mut order, a, b) {
            self.state.session_order = order;
            self.save_state();
            cx.notify();
        }
    }

    /// True when saved session `id` has no process of ours but its file was written a moment ago, i.e. another app
    /// (the Claude Code desktop app, a terminal) is running it. Costs one `stat`.
    pub(super) fn elsewhere_active(id: &str) -> bool {
        let Some(dir) = ccx_history::LocalBackend::default_dir() else { return false };
        let Some(path) = ccx_history::session_path(&dir, id) else { return false };
        std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| written_recently(t, std::time::SystemTime::now(), ELSEWHERE_WINDOW))
    }

    /// Which of `ids` are running elsewhere, from the last worker pass (refreshed every few seconds; empty until the first).
    pub(super) fn elsewhere_among(&self, ids: Vec<String>) -> Vec<String> {
        if ids.is_empty() {
            return ids;
        }
        let w = self.waker.clone();
        let key = ids.clone();
        self.elsewhere.get(&key, Duration::from_secs(3), move || w.wake(), move || ids.into_iter().filter(|id| Self::elsewhere_active(id)).collect()).unwrap_or_default()
    }

    /// Most urgent status among the live sessions of `folder` that have a process (for the folder picker badge).
    pub(super) fn folder_status(&self, folder: &PathBuf) -> Option<LiveStatus> {
        let cur = (self.cwd == *folder).then(|| LiveStatus::of(&self.transcript, &self.session, self.turn_active));
        cur.into_iter().chain(self.parked.iter().filter(|p| p.cwd == *folder).map(|p| p.status())).filter(|s| *s != LiveStatus::Stopped).min()
    }

    /// Make room for one more process under the cap. Stopping another session is never silent: the first attempt only
    /// names the session that would be stopped (`Asked`) and the user sends again to confirm. `Full` when the cap is
    /// reached and every other process is working or waiting for a permission.
    pub(super) fn make_room(&mut self) -> Room {
        loop {
            let alive = self.parked.iter().filter(|p| p.alive()).count();
            if alive < self.max_live {
                self.evict_warned = None;
                return Room::Ready;
            }
            // One waiting for another session goes last: stopping it ends the wait, and it never carries on.
            let Some(i) = self.parked.iter().enumerate().filter(|(_, p)| p.stoppable()).min_by_key(|(_, p)| (p.transcript.waiting_for().next().is_some(), p.transcript.remote.wanted, p.last_active)).map(|(i, _)| i) else {
                return Room::Full;
            };
            let uid = self.parked[i].uid;
            if self.evict_warned != Some(uid) {
                self.evict_warned = Some(uid);
                let name = self.title_for(&self.parked[i].transcript, self.parked[i].session_id());
                let waiting = waiting_label(&self.parked[i].transcript).map(|w| format!(" It is {}, and will not carry on by itself.", w.replacen('W', "w", 1))).unwrap_or_default();
                self.toast(Notice::Info(format!("{} sessions are running. Sending stops the idle session \"{name}\" to make room (its history is kept and resumes when you open it).{waiting} Send again to continue.", self.max_live)));
                return Room::Asked;
            }
            self.parked[i].session = None; // Drop kills the process; the transcript stays and resumes later
        }
    }

    /// What the sidebar says about a live session that waits for another one.
    pub(super) fn waiting_label_of(&self, uid: u64) -> Option<String> {
        let t = if uid == self.uid { Some(&self.transcript) } else { self.parked.iter().find(|p| p.uid == uid).map(|p| &p.transcript) };
        t.and_then(waiting_label)
    }

    /// The person gave up the wait. The CLI cannot cancel a subscription, so a quiet process is stopped (its history
    /// resumes on the next message); one with other work to do keeps running and may still hear from the other session.
    pub(super) fn stop_waiting(&mut self, uid: u64, cx: &mut Context<Self>) {
        if uid == self.uid {
            self.drop_wait();
        } else if let Some(i) = self.parked.iter().position(|p| p.uid == uid) {
            let mut p = self.parked.remove(i);
            swap_live!(self, p);
            self.drop_wait();
            swap_live!(self, p);
            self.parked.insert(i, p);
        }
        cx.notify();
    }

    fn drop_wait(&mut self) {
        let ours = self.transcript.waits_on_broker_only();
        self.broker.unsubscribe(&self.uid.to_string());
        self.transcript.stop_waiting();
        // ccx's own subscriptions can be taken back, so the process may stay.
        if ours {
            self.last_active = Instant::now();
            self.toast(Notice::Info("Stopped waiting.".into()));
            return;
        }
        let quiet = !self.holds_work() && !self.transcript.remote.wanted;
        if quiet && self.stop_session() {
            self.toast(Notice::Info("Stopped waiting. The session's process was stopped so the other session cannot start a turn in it; your next message resumes it.".into()));
        } else {
            self.last_active = Instant::now();
            self.toast(Notice::Info("Stopped waiting. This session is still running, so the other session may yet answer and start a turn.".into()));
        }
    }

    /// Stop the CLI process when it has been idle past the limit (never while busy or awaiting a permission). The
    /// transcript and session id stay, so the next message respawns with `--resume`. Applies to every live session.
    pub(super) fn idle_tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.idle_check();
        let mut parked = std::mem::take(&mut self.parked);
        for p in parked.iter_mut() {
            swap_live!(self, p);
            changed |= self.idle_check();
            swap_live!(self, p);
        }
        self.parked = parked;
        if changed {
            cx.notify();
        }
    }

    /// Tick [`Self::idle_tick`] at a quarter of the limit (1 to 30 s), re-read each round so a change in Settings
    /// applies at once. Ends when the idle exit is turned off; [`Self::set_idle_exit`] starts it again.
    pub(super) fn spawn_idle_loop(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            let every = this.update(cx, |this, _| {
                let every = this.idle_exit.map(|l| (l / 4).clamp(Duration::from_secs(1), Duration::from_secs(30)));
                this.idle_loop = every.is_some();
                every
            });
            let Ok(Some(every)) = every else { break };
            cx.background_executor().timer(every).await;
            if this.update(cx, |this, cx| this.idle_tick(cx)).is_err() {
                break;
            }
        })
        .detach();
    }

    /// True while the session on screen has no conversation, so a different agent can still be chosen for it.
    pub(super) fn blank_session(&self) -> bool {
        self.turns == 0 && self.resume.is_none() && self.transcript.items.iter().all(|i| matches!(i, ccx_session::Item::Notice(_))) && self.outbox.items.is_empty()
    }

    /// Choosing a Claude or local model also means the Claude driver, when the default had been ChatGPT.
    pub(super) fn pick_claude(&mut self, cx: &mut Context<Self>) {
        if self.settings.agent != ccx_session::Agent::Claude || self.agent != ccx_session::Agent::Claude {
            self.use_agent_here(ccx_session::Agent::Claude, cx);
        }
    }

    /// Pick an agent from the model menu: like `set_agent`, but a session that already has a conversation cannot change
    /// agent, so the pick opens a fresh session in the same folder instead of doing nothing.
    pub(super) fn use_agent_here(&mut self, a: ccx_session::Agent, cx: &mut Context<Self>) {
        self.set_agent(a, cx);
        if self.agent != a && self.settings.agent == a {
            self.new_session(self.cwd.clone(), cx);
        }
    }

    /// Pick the agent new sessions use and save it. The session on screen follows only while it has not started: a
    /// process warmed up ahead of time is dropped (it was spawned for the other agent), and a session with a
    /// conversation keeps its agent.
    pub(super) fn set_agent(&mut self, a: ccx_session::Agent, cx: &mut Context<Self>) {
        if let Some(why) = a.unavailable() {
            self.toast(Notice::Error(why));
            return;
        }
        self.settings.agent = a;
        ccx_session::agent::set_active(a);
        self.settings.save();
        if self.blank_session() && self.agent != a {
            // On purpose: the old process's exit must not reach the transcript as "exited with code 1".
            self.stop_session();
            self.agent = a;
            // Warm a process for the new agent, or the first send spawns it on the UI thread (a visible freeze).
            self.outbox.prewarm_seen = false;
        }
        cx.notify();
    }

    /// Change the idle exit (minutes, 0 = never) and save it. Replaces a `--idle-exit` given at start.
    pub(super) fn set_idle_exit(&mut self, mins: u32, cx: &mut Context<Self>) {
        self.settings.idle_exit_mins = mins;
        self.settings.save();
        self.apply_idle_exit(cx);
    }

    /// Take the idle exit from the settings (also after settings.json changed on disk).
    pub(super) fn apply_idle_exit(&mut self, cx: &mut Context<Self>) {
        self.idle_exit = self.settings.idle_exit();
        if self.idle_exit.is_some() && !self.idle_loop {
            self.idle_loop = true;
            Self::spawn_idle_loop(cx);
        }
        cx.notify();
    }

    pub(super) fn idle_check(&mut self) -> bool {
        let (Some(limit), Some(s)) = (self.idle_exit, self.session.as_ref()) else { return false };
        // Waiting on another session is pending work too: its notice or answer can only reach a running process.
        let pending = self.holds_work();
        if idle_exit_due(s.is_alive(), s.is_busy(), !self.transcript.permissions.is_empty() || !self.transcript.held.is_empty(), pending, self.transcript.remote.wanted, self.last_active.elapsed(), limit) {
            self.stop_session();
            self.outbox.writing = false; // a message left half written does not start it again
            return true;
        }
        false
    }
}
