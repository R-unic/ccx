//! M15 step 6: messages between sessions of any agent. The `send_message` and `list_sessions` calls that `peers_mcp.rs`
//! carries land here; `ccx_session::broker` decides what is delivered now, queued, held or refused, and this file does it:
//! a delivery is a turn in the target session, shown as a "message from another session" row and never as the user's
//! own words. The broker's registry is rebuilt from the live sessions every frame, so a turn that ends delivers what
//! queued behind it and fires the idle subscriptions. Design: `docs/roadmap/agent-accounts-and-messaging.md`, part B.

use super::*;
use crate::peers_mcp::{Call, Incoming};
use ccx_proto::peer::{peer_name, HoldState, PeerHold};
use ccx_session::broker::{Action, Message, Outcome, Peer, State};
use ccx_session::Agent;

/// Held messages the broker made carry this prefix in their hold id, so the CLI's own holds are told apart.
pub(super) const HOLD_PREFIX: &str = "ccx:";

fn state_word(s: State) -> &'static str {
    match s {
        State::Idle => "idle",
        State::Busy => "busy",
        State::WaitingPermission => "busy (waiting for the user's permission)",
        State::Parked => "not running",
    }
}

impl ChatView {
    /// Whether session `uid` of `agent` gets the peers tools at spawn: messaging is on, and either it is a Codex session
    /// (which has no messaging of its own) or a Codex session is, or is about to be, in play (Claude's own `SendMessage`
    /// cannot reach it). Tools cost tokens on every request, so a Claude-only user pays nothing.
    fn peers_offered(&self, agent: Agent) -> bool {
        self.settings.session_messaging && (agent == Agent::Codex || self.settings.agent == Agent::Codex || self.parked.iter().any(|p| p.agent == Agent::Codex) || self.agent == Agent::Codex)
    }

    /// The inline MCP config for a new process: the terminal tools (Claude only) and the peers tools, in one object.
    pub(super) fn mcp_config_for(&mut self, uid: u64, agent: Agent) -> Option<String> {
        let mut servers = serde_json::Map::new();
        if agent != Agent::Codex {
            if let Some(c) = self.term_mcp_config(uid).and_then(|c| serde_json::from_str::<serde_json::Value>(&c).ok()) {
                if let Some(m) = c["mcpServers"].as_object() {
                    servers.extend(m.clone());
                }
            }
        }
        if self.peers_offered(agent) {
            if self.peers_mcp.is_none() {
                let w = self.waker.clone();
                match crate::peers_mcp::serve(move || w.wake()) {
                    Ok(s) => self.peers_mcp = Some(s),
                    Err(e) => ccx_log::warn!("peers tools listener: {e}"),
                }
            }
            if let (Some(s), Some(exe)) = (self.peers_mcp.as_ref(), crate::hot::exe_path()) {
                servers.insert(crate::peers_mcp::SERVER.into(), s.entry(&exe.to_string_lossy(), uid));
            }
        }
        (!servers.is_empty()).then(|| serde_json::json!({ "mcpServers": servers }).to_string())
    }

    /// Every live session as the broker sees it.
    fn peer_snapshot(&self) -> Vec<Peer> {
        let mut out = Vec::new();
        for (uid, status, title, cwd) in self.live_rows() {
            let (agent, mode, running) = if uid == self.uid {
                (self.agent, self.mode, self.session.is_some())
            } else if let Some(p) = self.parked.iter().find(|p| p.uid == uid) {
                (p.agent, p.mode, p.session.is_some())
            } else {
                continue;
            };
            let state = match (running, status) {
                (false, _) | (_, LiveStatus::Stopped) => State::Parked,
                (_, LiveStatus::NeedsPermission) => State::WaitingPermission,
                (_, LiveStatus::Working) => State::Busy,
                (_, LiveStatus::Idle | LiveStatus::Background) => State::Idle,
            };
            out.push(Peer {
                id: uid.to_string(),
                name: peer_name(&title).unwrap_or_else(|| format!("session {uid}")),
                agent,
                folder: cwd.to_string_lossy().replace('\\', "/"),
                state,
                context: mode.as_str().to_owned(),
                accepts: self.settings.session_messaging,
            });
        }
        out
    }

    /// Bring the broker's registry up to date; what a state change released comes back as actions.
    fn sync_broker(&mut self) -> Vec<Action> {
        self.broker.set_enabled(self.settings.session_messaging);
        let snap = self.peer_snapshot();
        let mut actions = Vec::new();
        let gone: Vec<String> = self.broker.peers().iter().filter(|p| !snap.iter().any(|s| s.id == p.id)).map(|p| p.id.clone()).collect();
        for id in gone {
            actions.extend(self.broker.remove(&id));
        }
        for p in snap {
            let known = self.broker.peers().iter().find(|q| q.id == p.id).map(|q| q.state);
            let (id, state) = (p.id.clone(), p.state);
            self.broker.upsert(p);
            if known.is_some_and(|k| k != state) {
                actions.extend(self.broker.set_state(&id, state));
            }
        }
        actions
    }

    /// Once per frame: carry out what a state change released, then answer the calls that arrived.
    pub(super) fn pump_peer_calls(&mut self, cx: &mut Context<Self>) {
        if self.peers_mcp.is_none() && self.broker.peers().is_empty() && self.parked.is_empty() {
            return;
        }
        let acts = self.sync_broker();
        self.run_peer_actions(acts, cx);
        while let Some(inc) = self.peers_mcp.as_ref().and_then(|s| s.rx.try_recv().ok()) {
            self.peer_call(inc, cx);
        }
    }

    fn peer_call(&mut self, inc: Incoming, cx: &mut Context<Self>) {
        let Incoming { uid, call, reply } = inc;
        let acts = self.sync_broker();
        self.run_peer_actions(acts, cx);
        let from = uid.to_string();
        let answer = match call {
            Call::List => {
                let rows: Vec<String> = self.broker.list_for(&from).iter().map(|p| format!("id={} name=\"{}\" agent={} folder={} state={}", p.id, p.name, p.agent.name(), p.folder, state_word(p.state))).collect();
                Ok(if rows.is_empty() { "No other session is open.".to_owned() } else { rows.join("\n") })
            }
            Call::Send { to, text, notify_when_idle } => match self.refuse_other_project(&from, &to, &text) {
                Some(why) => Err(why),
                None => {
                    let target = self.broker.resolve(&to).map(|p| (p.id.clone(), p.name.clone())).unwrap_or_default();
                    let (outcome, acts) = self.broker.send(&from, &to, &text, notify_when_idle);
                    // Shown as "Waiting for ..." on the sender, whose process idle exit then leaves alone.
                    if matches!(outcome, Outcome::Delivered | Outcome::Queued | Outcome::Held(_) | Outcome::Subscribed) {
                        let _ = self.with_session(uid, |v| v.transcript.wait_for(&target.1, notify_when_idle));
                    }
                    // The answer to a message is not a stray one.
                    if !text.is_empty() && matches!(outcome, Outcome::Delivered | Outcome::Queued | Outcome::Held(_)) {
                        self.cross_project.insert((target.0, from.clone()));
                    }
                    if let Outcome::Held(id) = &outcome {
                        self.show_broker_hold(*id);
                    }
                    self.run_peer_actions(acts, cx);
                    match outcome {
                        Outcome::Refused(_) => Err(outcome.text()),
                        o => Ok(o.text()),
                    }
                }
            },
        };
        let _ = reply.send(answer);
        cx.notify();
    }

    /// The refusal of a first message to a session on another project (`guard_msg.rs` does the same for Claude's own
    /// `SendMessage`). A subscription alone starts no turn there, and the broker's own refusals come first.
    fn refuse_other_project(&mut self, from: &str, to: &str, text: &str) -> Option<String> {
        if text.is_empty() || !self.settings.session_messaging {
            return None;
        }
        let sender = self.broker.peers().iter().find(|p| p.id == from)?;
        let them = self.broker.resolve(to).ok().filter(|p| p.id != from && p.accepts && p.state != State::Parked)?;
        if crate::guard_msg::same_project(std::path::Path::new(&sender.folder), std::path::Path::new(&them.folder)) {
            return None;
        }
        let why = format!(
            "refused: \"{}\" works in {}, another project than yours ({}). A message starts a turn there. If your task does not touch that project, do not send it. If it does, send it again and it will go.",
            them.name, them.folder, sender.folder
        );
        let pair = (from.to_owned(), them.id.clone());
        self.cross_project.insert(pair).then_some(why)
    }

    fn run_peer_actions(&mut self, actions: Vec<Action>, cx: &mut Context<Self>) {
        for a in actions {
            let Action::Deliver { to, messages } = a;
            let Ok(uid) = to.parse::<u64>() else { continue };
            if self.with_session(uid, |v| v.deliver_peer_messages(messages, cx)).is_none() {
                ccx_log::warn!("peer message for a session that is gone: uid={uid}");
            }
        }
    }

    /// `self` is the target session: show each message as a row from the sender and start one turn carrying them all.
    pub(super) fn deliver_peer_messages(&mut self, messages: Vec<Message>, cx: &mut Context<Self>) {
        if !self.ensure_session() {
            self.transcript.push_notice(Notice::Error("A message from another session could not be delivered: this session could not start.".into()));
            return;
        }
        for m in &messages {
            self.transcript.push_peer(&m.row());
        }
        self.last_active = Instant::now();
        self.turns += 1;
        self.turn_active = true;
        self.turn_started = Some(Instant::now());
        self.outbox.result_ok = None;
        self.transcript.limit_hit = None;
        ccx_log::info!("peer message turn uid={} messages={} turn={}", self.uid, messages.len(), self.turns);
        let anchor = format!("u{}", self.turns);
        if let Some(cp) = self.checkpoints_mut() {
            if let Err(e) = cp.begin(&anchor) {
                ccx_log::warn!("checkpoint begin failed: {e}");
            }
        }
        self.user_anchors.insert(self.transcript.items.len(), anchor);
        if self.settings.turn_timing {
            self.transcript.clock.start(Instant::now());
        }
        let text = messages.iter().map(Message::framed).collect::<Vec<_>>().join("\n\n");
        if let Some(s) = &self.session {
            if let Err(e) = s.send_user_text(&text) {
                self.transcript.push_notice(Notice::Error(format!("Send failed: {e}")));
                self.turn_active = false;
            }
        }
        cx.notify();
    }

    /// A message held for the person: the same card as the CLI's own holds, in the target session.
    fn show_broker_hold(&mut self, id: u64) {
        let Some(h) = self.broker.held().iter().find(|h| h.id == id).cloned() else { return };
        let Ok(uid) = h.to.parse::<u64>() else { return };
        let hold = PeerHold {
            state: HoldState::Held,
            hold_id: format!("{HOLD_PREFIX}{id}"),
            from_name: h.message.from_name.clone(),
            preview: h.message.text.clone(),
            whole: true,
            cause: "mode-mismatch".into(),
            can_deliver: true,
            outcome: String::new(),
        };
        let _ = self.with_session(uid, |v| v.transcript.held.push(hold));
    }

    /// The person's answer on a held message the broker made. It is removed from whichever session shows it.
    pub(super) fn answer_broker_hold(&mut self, hold_id: &str, deliver: bool, cx: &mut Context<Self>) {
        let Some(id) = hold_id.strip_prefix(HOLD_PREFIX).and_then(|n| n.parse::<u64>().ok()) else { return };
        let acts = self.sync_broker();
        self.run_peer_actions(acts, cx);
        self.transcript.held.retain(|h| h.hold_id != hold_id);
        for p in &mut self.parked {
            p.transcript.held.retain(|h| h.hold_id != hold_id);
        }
        if deliver {
            let (outcome, acts) = self.broker.release(id);
            self.run_peer_actions(acts, cx);
            if let Outcome::Refused(why) = outcome {
                self.transcript.push_notice(Notice::Warn(format!("The held message was not delivered: {why}.")));
            }
        } else {
            // The sender must not wait for an answer to words nobody will read.
            if let Some(h) = self.broker.held().iter().find(|h| h.id == id).cloned() {
                let name = self.broker.peers().iter().find(|p| p.id == h.to).map(|p| p.name.clone()).unwrap_or_default();
                if let Ok(uid) = h.message.from_id.parse::<u64>() {
                    let _ = self.with_session(uid, |v| v.transcript.stop_waiting_for(&name));
                }
            }
            self.broker.drop_held(id);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::HOLD_PREFIX;
    use ccx_session::Agent;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;
    use std::thread::JoinHandle;

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn wait(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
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

    /// Two idle mock sessions: the first parked (uid 1), the second on screen. Returns the listener's port and the secret
    /// of the first, which is the one that sends.
    fn two_sessions(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext, u16, String, u64) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait(&view, cx, "first reply", |v| !v.busy() && !v.turn_active && v.turns >= 1);
        let dir = tempfile::tempdir().unwrap().keep();
        view.update(cx, |v, cx| v.new_session(dir, cx));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        wait(&view, cx, "second reply", |v| !v.busy() && !v.turn_active && v.turns >= 1);
        let (port, secret, sender) = view.update(cx, |v, _| {
            let sender = v.parked[0].uid;
            let cfg = v.mcp_config_for(v.uid, Agent::Codex).expect("the peers tools are offered to Codex");
            let c: serde_json::Value = serde_json::from_str(&cfg).unwrap();
            let port = c["mcpServers"][crate::peers_mcp::SERVER]["env"][crate::peers_mcp::PORT_ENV].as_str().unwrap().parse::<u16>().unwrap();
            (port, v.peers_mcp.as_ref().unwrap().secret_for(sender), sender)
        });
        (view, cx, port, secret, sender)
    }

    fn call(port: u16, secret: &str, tool: &'static str, args: serde_json::Value) -> JoinHandle<Result<String, String>> {
        let secret = secret.to_owned();
        std::thread::spawn(move || crate::peers_mcp::ask(port, &secret, tool, &args))
    }

    fn answered(view: &Entity<ChatView>, cx: &mut VisualTestContext, h: JoinHandle<Result<String, String>>) -> Result<String, String> {
        let end = Instant::now() + Duration::from_secs(30);
        while !h.is_finished() {
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
            assert!(Instant::now() < end, "timed out waiting for the answer");
            std::thread::sleep(Duration::from_millis(20));
        }
        h.join().unwrap()
    }

    fn peer_rows(v: &ChatView) -> usize {
        v.transcript.items.iter().filter(|i| matches!(i, Item::Peer { .. })).count()
    }

    #[gpui::test]
    fn a_message_to_an_idle_session_is_a_turn_there_and_the_list_shows_both(cx: &mut TestAppContext) {
        let (view, cx, port, secret, sender) = two_sessions(cx);
        let listing = answered(&view, cx, call(port, &secret, "list_sessions", json!({}))).unwrap();
        assert!(listing.contains("state=idle") && listing.lines().count() == 1, "{listing}");
        let target = view.read_with(cx, |v, _| v.uid);
        let r = answered(&view, cx, call(port, &secret, "send_message", json!({ "to": target.to_string(), "text": "ping from a peer" })));
        assert_eq!(r, Ok("delivered".to_owned()), "sender {sender}");
        wait(&view, cx, "the message row and its reply", |v| peer_rows(v) == 1 && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| {
            assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Peer { text, .. } if text == "ping from a peer")));
            assert_eq!(v.transcript.items.iter().filter(|i| matches!(i, Item::User { .. })).count(), 1, "only the person's own message is a user row");
        });
    }

    #[gpui::test]
    fn unknown_targets_and_a_switched_off_setting_are_refused(cx: &mut TestAppContext) {
        let (view, cx, port, secret, _) = two_sessions(cx);
        let r = answered(&view, cx, call(port, &secret, "send_message", json!({ "to": "nobody", "text": "x" })));
        assert!(r.is_err_and(|e| e.contains("no live session")));
        view.update(cx, |v, _| v.settings.session_messaging = false);
        let target = view.read_with(cx, |v, _| v.uid.to_string());
        let r = answered(&view, cx, call(port, &secret, "send_message", json!({ "to": target, "text": "x" })));
        assert!(r.is_err_and(|e| e.contains("switched off")));
    }

    #[gpui::test]
    fn a_first_message_to_another_project_is_refused_once_and_answers_go_freely(cx: &mut TestAppContext) {
        let (view, cx, port, secret, sender) = two_sessions(cx);
        let repos = tempfile::tempdir().unwrap();
        for repo in ["a", "b"] {
            std::fs::create_dir_all(repos.path().join(repo).join(".git")).unwrap();
        }
        view.update(cx, |v, _| {
            v.parked[0].cwd = repos.path().join("a");
            v.cwd = repos.path().join("b");
        });
        let target = view.read_with(cx, |v, _| v.uid);
        let args = json!({ "to": target.to_string(), "text": "what are you changing?" });
        let r = answered(&view, cx, call(port, &secret, "send_message", args.clone()));
        assert!(r.as_ref().is_err_and(|e| e.contains("another project")), "{r:?}");
        view.read_with(cx, |v, _| assert_eq!(peer_rows(v), 0, "nothing was delivered"));
        assert_eq!(answered(&view, cx, call(port, &secret, "send_message", args)), Ok("delivered".to_owned()));
        wait(&view, cx, "the message and its reply", |v| peer_rows(v) == 1 && !v.busy() && !v.turn_active);
        let back = view.update(cx, |v, _| v.peers_mcp.as_ref().unwrap().secret_for(target));
        let r = answered(&view, cx, call(port, &back, "send_message", json!({ "to": sender.to_string(), "text": "nothing of yours" })));
        assert_eq!(r, Ok("delivered".to_owned()), "an answer is not refused");
    }

    #[gpui::test]
    fn a_message_across_permission_modes_waits_for_a_click(cx: &mut TestAppContext) {
        let (view, cx, port, secret, _) = two_sessions(cx);
        view.update(cx, |v, _| v.parked[0].mode = PermissionMode::Plan);
        let target = view.read_with(cx, |v, _| v.uid.to_string());
        let r = answered(&view, cx, call(port, &secret, "send_message", json!({ "to": target, "text": "careful" })));
        assert_eq!(r, Ok("held for the user".to_owned()));
        let id = view.read_with(cx, |v, _| {
            assert_eq!(peer_rows(v), 0, "nothing was delivered");
            v.transcript.held.first().expect("a held card").hold_id.clone()
        });
        assert!(id.starts_with(HOLD_PREFIX));
        view.update(cx, |v, cx| v.answer_held(&id, true, cx));
        wait(&view, cx, "the released message and its reply", |v| peer_rows(v) == 1 && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| assert!(v.transcript.held.is_empty()));
    }

    #[gpui::test]
    fn a_dropped_held_message_never_arrives(cx: &mut TestAppContext) {
        let (view, cx, port, secret, _) = two_sessions(cx);
        view.update(cx, |v, _| v.parked[0].mode = PermissionMode::Plan);
        let target = view.read_with(cx, |v, _| v.uid.to_string());
        answered(&view, cx, call(port, &secret, "send_message", json!({ "to": target, "text": "nope" }))).unwrap();
        let id = view.read_with(cx, |v, _| v.transcript.held[0].hold_id.clone());
        view.update(cx, |v, cx| v.answer_held(&id, false, cx));
        view.update(cx, |v, cx| v.pump(cx));
        view.read_with(cx, |v, _| assert!(v.transcript.held.is_empty() && peer_rows(v) == 0 && v.broker.held().is_empty()));
    }
}
