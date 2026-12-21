//! Messages between sessions on this PC: naming a session for its peers, turns another session starts, and the card
//! for a held message. The CLI carries the messages; ccx only shows them and passes on the person's answer.

use super::*;
use ccx_proto::peer::{peer_name, PeerHold};

impl ChatView {
    /// What peers should call a session: its title once it has a real one (never the first prompt, which the CLI would
    /// then keep as the title for good).
    pub(super) fn peer_name_for(&self, t: &Transcript, id: Option<String>) -> Option<String> {
        id.and_then(|id| self.state.names.get(&id).or_else(|| self.cli_names.get(&id)).cloned()).or_else(|| t.ai_title.clone()).and_then(|n| peer_name(&n))
    }

    /// Keep every live session's name in step with its title. Cheap: nothing is written unless a name changed.
    pub(super) fn sync_peer_names(&self) {
        let shown = (&self.session, &self.transcript, self.current_session_id());
        for (session, transcript, id) in std::iter::once(shown).chain(self.parked.iter().map(|p| (&p.session, &p.transcript, p.session_id()))) {
            let Some(s) = session.as_ref().filter(|s| s.is_alive()) else { continue };
            if let Some(name) = self.peer_name_for(transcript, id) {
                s.set_peer_name(&name);
            }
        }
        self.publish_peers();
    }

    /// At the end of this session's turn, let go of any build lock it still holds (`build_lock::release_session`): an
    /// interrupted build gets no Post hook to release it. Never from tests or mock runs.
    pub(super) fn release_build_locks(&self) {
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        if cfg!(test) || mock || !self.settings.build_lock {
            return;
        }
        // The id the hooks were given is the running process's own, from its `init`.
        if let Some(id) = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()) {
            crate::build_lock::release_at_turn_end(id);
        }
    }

    /// When a build's `tool_result` arrives, let go of the lock that call holds (`build_lock::release_call`): a call
    /// refused by another hook or by the person at the permission prompt, or interrupted, gets no Post hook, and would
    /// otherwise hold the lock until its turn ends. Call before the event is applied. Never from tests or mock runs.
    pub(super) fn release_finished_builds(&self, ev: &SessionEvent) {
        let SessionEvent::Proto(p) = ev else { return };
        let Event::User(u) = &p.event else { return };
        if u.tool_results.is_empty() || cfg!(test) || !self.settings.build_lock || self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude") {
            return;
        }
        let Some(sid) = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()) else { return };
        let ids: Vec<String> = u.tool_results.iter().map(|r| r.tool_use_id.clone()).filter(|id| self.holds_build_lock(id)).collect();
        if !ids.is_empty() {
            crate::build_lock::release_at_call_end(sid, ids);
        }
    }

    /// Could tool call `id` hold a build lock: a shell build run in the foreground. Results come soon after their call,
    /// so only the latest rows are looked at.
    pub(super) fn holds_build_lock(&self, id: &str) -> bool {
        let tool = self.transcript.items.iter().rev().take(500).find_map(|i| match i {
            Item::Tool(t) if t.id == id => Some(t),
            _ => None,
        });
        tool.is_some_and(|t| {
            let input = t.input.as_ref();
            crate::build_lock::TOOLS.contains(&t.name.as_str())
                && input.is_some_and(|v| v["run_in_background"].as_bool() != Some(true) && v["command"].as_str().is_some_and(|c| crate::build_lock::runs_build(&t.name, c)))
        })
    }

    /// Tell the conflict guard's hooks which sessions are running and what to message them by (`guard.rs`). Written
    /// only when that changes; never from tests or mock runs, which must not touch the user's files.
    fn publish_peers(&self) {
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        if cfg!(test) || mock || !(self.settings.conflict_guard || self.settings.build_lock) {
            return;
        }
        let shown = (&self.session, &self.transcript, self.current_session_id(), self.agent);
        let mut peers = std::collections::BTreeMap::new();
        for (session, transcript, id, agent) in std::iter::once(shown).chain(self.parked.iter().map(|p| (&p.session, &p.transcript, p.session_id(), p.agent))) {
            let (Some(_), Some(id)) = (session.as_ref().filter(|s| s.is_alive()), id) else { continue };
            // A name is only worth giving where the session can receive messages.
            let name = self.settings.session_messaging.then(|| self.peer_name_for(transcript, Some(id.clone()))).flatten();
            peers.insert(id, crate::guard::Peer { name, codex: agent == ccx_session::Agent::Codex });
        }
        let sig = format!("{peers:?}");
        if *self.peers_published.borrow() == sig {
            return;
        }
        let Some(dir) = crate::guard::Store::default_dir() else { return };
        match crate::guard::Store::new(dir).publish_peers(&peers) {
            Ok(()) => *self.peers_published.borrow_mut() = sig,
            Err(e) => ccx_log::warn!("could not publish sessions for the conflict guard: {e}"),
        }
    }

    /// An idle notice reaches the session's file but not stdout: look there while a subscription is outstanding.
    pub(super) fn read_idle_notices(&mut self) {
        let calls = self.transcript.waiting_calls();
        if calls.is_empty() {
            return;
        }
        let Some(path) = self.projects_dir.as_ref().zip(self.current_session_id()).and_then(|(dir, id)| ccx_history::session_path(dir, &id)) else { return };
        for call in calls {
            for (uuid, notice) in ccx_history::idle_notices_after(&path, &call) {
                self.transcript.saved_notice(&call, &uuid, &notice);
            }
        }
    }

    /// The CLI began a turn nobody typed here. It is a turn like any other: busy until its result, with its own
    /// checkpoint so its edits can be undone.
    pub(super) fn begin_outside_turn(&mut self) {
        self.turns += 1;
        self.turn_active = true;
        self.turn_started = Some(Instant::now());
        self.outbox.result_ok = None;
        self.transcript.limit_hit = None;
        // Its prompt, if the CLI replays it, is the next user message: a row for what was typed in Remote Control.
        self.transcript.outside_prompt = true;
        ccx_log::info!("turn started by the CLI uid={} turn={}", self.uid, self.turns);
        let anchor = format!("u{}", self.turns);
        if let Some(cp) = self.checkpoints_mut() {
            if let Err(e) = cp.begin(&anchor) {
                ccx_log::warn!("checkpoint begin failed: {e}");
            }
        }
        self.user_anchors.insert(self.transcript.items.len(), anchor);
    }

    /// Whether a session waits only for an answer about a held message (for the notification's wording).
    pub(super) fn only_held(&self, uid: u64) -> bool {
        let t = if uid == self.uid { Some(&self.transcript) } else { self.parked.iter().find(|p| p.uid == uid).map(|p| &p.transcript) };
        t.is_some_and(|t| t.permissions.is_empty() && !t.held.is_empty())
    }

    /// The person's answer. The card stays until the CLI confirms, which it does at once.
    pub(super) fn answer_held(&mut self, hold_id: &str, deliver: bool, cx: &mut Context<Self>) {
        if hold_id.starts_with(super::peers_broker::HOLD_PREFIX) {
            self.answer_broker_hold(hold_id, deliver, cx);
            return;
        }
        if let Some(s) = &self.session {
            if let Err(e) = s.decide_held(hold_id, deliver) {
                self.transcript.push_notice(Notice::Error(format!("Could not send the decision: {e}")));
            }
        }
        cx.notify();
    }

    /// The first held message: who sent it, what it says, and Deliver or Drop. Nothing is delivered without a click.
    pub(super) fn held_card(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let h = self.transcript.held.first()?.clone();
        let more = self.transcript.held.len() - 1;
        let id = h.hold_id.clone();
        let drop_id = h.hold_id.clone();
        let mut buttons = div().flex().flex_wrap().items_center().gap_2();
        if h.can_deliver {
            buttons = buttons.child(ui::button("held-deliver", format!("Deliver to {}", self.agent.name()), ui::Kind::Primary).on_click(cx.listener(move |this, _, w, cx| {
                this.answer_held(&id, true, cx);
                w.focus(&this.composer.focus_handle(cx));
            })));
        }
        buttons = buttons.child(ui::button("held-drop", "Drop", ui::Kind::Danger).on_click(cx.listener(move |this, _, w, cx| {
            this.answer_held(&drop_id, false, cx);
            w.focus(&this.composer.focus_handle(cx));
        })));
        let mut text = h.preview.clone();
        if !h.whole {
            text.push_str("\n(shortened: not the whole message)");
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().items_center().gap_2().child(ui::glyph("✉", 14., theme::warn())).child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(format!("Held message from “{}”", h.from_name)))).children((more > 0).then(|| div().text_xs().text_color(theme::dim()).child(format!("{more} more waiting")))))
            .child(div().text_xs().text_color(theme::dim()).child(why_held(&h, self.agent)))
            .child(div().id("held-text").max_h(px(160.)).overflow_y_scroll().px_2().py_1().rounded(ui::radius(8.)).bg(theme::code_bg()).text_sm().child(text))
            .child(buttons);
        Some(bottom_card(self.settings.width.px(), ElementId::Name(format!("held-in-{}", h.hold_id).into()), theme::warn(), body))
    }
}

/// Why the CLI (or ccx's broker, for a ChatGPT session) parked a message, in words for the person deciding.
fn why_held(h: &PeerHold, agent: ccx_session::Agent) -> String {
    let who = agent.name();
    match (h.cause.as_str(), h.can_deliver) {
        ("mode-mismatch" | "no-mode-asserted" | "bypass-default" | "mode-unknown", _) => format!("The sender runs with different permissions from this session. {who} has not seen the message."),
        // The rest are Claude Code's own holds.
        (_, false) => format!("A setting (crossSessionInbound) holds messages here. {who} has not seen it, and it can only be dropped."),
        _ => format!("Claude Code is holding this message. {who} has not seen it."),
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts(scenario: &str, log: &std::path::Path) -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        let env = vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into()), ("MOCK_CLAUDE_RESPONSES_LOG".into(), log.as_os_str().to_owned())];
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

    fn peers(v: &ChatView) -> usize {
        v.transcript.items.iter().filter(|i| matches!(i, Item::Peer { .. })).count()
    }

    /// A message that arrives after a turn starts a turn of its own, which ends like any other.
    #[gpui::test]
    fn an_incoming_message_is_a_turn_of_its_own(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.jsonl");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("peer", &log)));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait(&view, cx, "the message and its reply", |v| peers(v) == 1 && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| {
            assert!(v.turns >= 1);
            assert_eq!(v.transcript.items.iter().filter(|i| matches!(i, Item::User { .. })).count(), 1);
        });
        let sent = std::fs::read_to_string(&log).unwrap();
        assert!(sent.contains(r#""shows_held_messages":true"#), "{sent}");
    }

    /// Opts for a `wait` session whose notice arrives once `notice` exists, saved under `dir`.
    fn wait_opts(dir: &std::path::Path, notice: &std::path::Path) -> Arc<Options> {
        let mut o = Arc::try_unwrap(opts("wait", &dir.join("log.jsonl"))).ok().unwrap();
        o.env.push(("MOCK_CLAUDE_NOTICE_FILE".into(), notice.as_os_str().to_owned()));
        o.env.push(("MOCK_CLAUDE_PROJECTS".into(), dir.as_os_str().to_owned()));
        Arc::new(o)
    }

    fn idle_for_an_hour(view: &Entity<ChatView>, cx: &mut VisualTestContext) {
        view.update(cx, |v, cx| {
            v.idle_exit = Some(Duration::from_secs(60));
            v.last_active = Instant::now().checked_sub(Duration::from_secs(3600)).expect("up for an hour");
            v.idle_tick(cx);
        });
    }

    /// A session waiting for another one survives idle exit, carries on when the notice arrives, and exits after.
    #[gpui::test]
    fn a_waiting_session_outlives_idle_exit_and_resumes_on_the_notice(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let notice = dir.path().join("idle");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, wait_opts(dir.path(), &notice)));
        view.update(cx, |v, _| v.projects_dir = Some(dir.path().to_path_buf()));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait(&view, cx, "subscribed", |v| v.waiting_label_of(v.uid).is_some() && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| assert_eq!(v.waiting_label_of(v.uid).as_deref(), Some("Waiting for Parser fix")));
        idle_for_an_hour(&view, cx);
        assert!(view.read_with(cx, |v, _| v.session.is_some()), "kept for the notice");
        let turns = view.read_with(cx, |v, _| v.turns);
        std::fs::write(&notice, "").unwrap();
        wait(&view, cx, "the turn the notice starts", |v| v.turns > turns && v.waiting_label_of(v.uid).is_none() && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| {
            assert_eq!(v.turns, turns + 1, "the woken turn is a turn of its own");
            let at = |f: fn(&Item) -> bool| v.transcript.items.iter().rposition(f).unwrap();
            let notice = at(|i| matches!(i, Item::Notice(Notice::Info(s)) if s.contains("is idle now")));
            assert!(notice < at(|i| matches!(i, Item::Text { .. })), "it stands above the reply it caused");
        });
        idle_for_an_hour(&view, cx);
        assert!(view.read_with(cx, |v, _| v.session.is_none()), "nothing left to wait for");
    }

    /// Stop waiting on a quiet session stops its process, so no notice can start a turn. Also for a parked one.
    #[gpui::test]
    fn stop_waiting_ends_the_wait_and_the_quiet_process(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, wait_opts(dir.path(), &dir.path().join("never"))));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait(&view, cx, "subscribed", |v| v.waiting_label_of(v.uid).is_some() && !v.busy() && !v.turn_active);
        let waiting = view.update(cx, |v, cx| {
            let uid = v.uid;
            v.new_session(v.cwd.clone(), cx);
            uid
        });
        view.update(cx, |v, cx| v.stop_waiting(waiting, cx));
        view.read_with(cx, |v, _| {
            assert!(v.waiting_label_of(waiting).is_none());
            let p = v.parked.iter().find(|p| p.uid == waiting).expect("still listed");
            assert!(p.session.is_none());
        });
    }

    /// A held message waits for the person; Drop sends exactly that decision and the card goes away.
    #[gpui::test]
    fn a_held_message_waits_for_a_click(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("log.jsonl");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("held", &log)));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait(&view, cx, "held", |v| !v.transcript.held.is_empty() && !v.turn_active);
        view.read_with(cx, |v, _| {
            assert_eq!(LiveStatus::of(&v.transcript, &v.session, v.turn_active), LiveStatus::NeedsPermission);
            assert!(v.only_held(v.uid));
            assert_eq!(peers(v), 0);
        });
        assert!(!std::fs::read_to_string(&log).unwrap().contains("decide_held_peer_message"), "nothing is answered by itself");
        view.update(cx, |v, cx| v.answer_held("hold-1", false, cx));
        wait(&view, cx, "dropped", |v| v.transcript.held.is_empty());
        assert!(std::fs::read_to_string(&log).unwrap().contains(r#""decision":"drop""#));
    }

    /// A message the broker holds for a ChatGPT session says ChatGPT has not seen it.
    #[test]
    fn a_held_message_names_the_sessions_agent() {
        let h = ccx_proto::peer::PeerHold { state: ccx_proto::peer::HoldState::Held, hold_id: "ccx:1".into(), from_name: "a".into(), preview: String::new(), whole: true, cause: "mode-mismatch".into(), can_deliver: true, outcome: String::new() };
        assert!(super::why_held(&h, ccx_session::Agent::Codex).ends_with("ChatGPT has not seen the message."));
        assert!(super::why_held(&h, ccx_session::Agent::Claude).ends_with("Claude has not seen the message."));
    }
}
