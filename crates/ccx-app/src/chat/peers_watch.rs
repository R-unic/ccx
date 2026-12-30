//! Ends a wait for a session of this window that went quiet without answering, which nothing else would: a message
//! needing no reply, a closed session, or an idle notice the CLI never delivered.

use super::*;
use ccx_proto::peer::peer_name;
use ccx_session::broker::{Message, Notice as Ended};
use std::collections::HashMap;

/// How long the other session must have been quiet. A message takes a moment to start its turn there, and the CLI's own
/// notice or answer a moment to arrive here.
const GRACE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Watch {
    /// By (waiting session, name waited for).
    seen: HashMap<(u64, String), Seen>,
    ticking: bool,
}

/// The session a name stood for when first seen: kept, since a new title renames it.
struct Seen {
    target: u64,
    agent: ccx_session::Agent,
    quiet_since: Option<Instant>,
}

/// A wait that is over: nothing came and nothing will.
struct Over {
    waiter: u64,
    name: String,
    target: u64,
    agent: ccx_session::Agent,
    closed: bool,
    /// A CLI subscription: its notice was to start the next turn, so ccx does.
    wake: bool,
}

impl ChatView {
    pub(super) fn watch_peer_waits(&mut self, now: Instant, cx: &mut Context<Self>) {
        let waits: Vec<(u64, String, Instant, bool, bool)> = std::iter::once((self.uid, &self.transcript))
            .chain(self.parked.iter().map(|p| (p.uid, &p.transcript)))
            .flat_map(|(uid, t)| t.waits().map(move |(name, since, sub, broker)| (uid, name.to_owned(), since, sub, broker)))
            .collect();
        if waits.is_empty() {
            self.peer_watch.seen.clear();
            return;
        }
        let rows = self.live_rows();
        let mut seen = std::mem::take(&mut self.peer_watch.seen);
        let mut over = Vec::new();
        for (waiter, name, since, subscribed, broker) in waits {
            let key = (waiter, name);
            let found = seen.remove(&key).or_else(|| {
                let mut hits = rows.iter().filter(|r| r.0 != waiter && peer_name(&r.2).is_some_and(|n| n == key.1));
                let (Some(hit), None) = (hits.next(), hits.next()) else { return None };
                Some(Seen { target: hit.0, agent: self.live_agent(hit.0), quiet_since: None })
            });
            // Not a session of this window: only it can say when it is done.
            let Some(mut s) = found else { continue };
            let closed = !rows.iter().any(|r| r.0 == s.target);
            s.quiet_since = (closed || self.gone_quiet(s.target)).then(|| s.quiet_since.unwrap_or(now));
            let due = s.quiet_since.is_some_and(|q| now.saturating_duration_since(q.max(since)) >= GRACE);
            if due && self.can_hear(waiter) {
                over.push(Over { waiter, name: key.1.clone(), target: s.target, agent: s.agent, closed, wake: subscribed && !broker });
            }
            self.peer_watch.seen.insert(key, s);
        }
        for o in over {
            self.peer_watch.seen.remove(&(o.waiter, o.name.clone()));
            self.with_session(o.waiter, |v| v.end_quiet_wait(o, cx));
        }
        self.tick_peer_waits(cx);
    }

    /// Session `uid` has nothing running or queued that could still lead to an answer.
    fn gone_quiet(&self, uid: u64) -> bool {
        if uid == self.uid {
            let status = LiveStatus::of(&self.transcript, &self.session, self.turn_active);
            matches!(status, LiveStatus::Idle | LiveStatus::Stopped) && self.limit.is_none() && self.outbox.items.is_empty()
        } else {
            self.parked.iter().find(|p| p.uid == uid).is_some_and(|p| matches!(p.status(), LiveStatus::Idle | LiveStatus::Stopped) && p.limit.is_none() && p.outbox.items.is_empty())
        }
    }

    /// A turn can start in session `uid` now.
    fn can_hear(&self, uid: u64) -> bool {
        if uid == self.uid {
            !self.turn_active && !self.busy() && self.transcript.permissions.is_empty() && self.limit.is_none()
        } else {
            self.parked.iter().find(|p| p.uid == uid).is_some_and(|p| !p.turn_active && !p.session.as_ref().is_some_and(|s| s.is_busy()) && p.transcript.permissions.is_empty() && p.limit.is_none())
        }
    }

    /// `self` is the waiting session.
    fn end_quiet_wait(&mut self, o: Over, cx: &mut Context<Self>) {
        // The notice may be saved and not yet read.
        self.read_idle_notices();
        if !self.transcript.waits().any(|w| w.0 == o.name) {
            cx.notify();
            return;
        }
        self.transcript.end_wait_for(&o.name);
        self.last_active = Instant::now();
        ccx_log::info!("wait ended by ccx: uid={} closed={} wake={}", self.uid, o.closed, o.wake);
        if o.wake {
            let notice = if o.closed { Ended::Closed } else { Ended::Idle };
            let message = Message { from_id: o.target.to_string(), from_name: o.name, from_agent: o.agent, text: String::new(), notice: Some(notice) };
            self.deliver_peer_messages(vec![message], cx);
        } else {
            let what = if o.closed { "has closed" } else { "finished without answering" };
            self.transcript.push_notice(Notice::Info(format!("\"{}\" {what}, so this session no longer waits for it.", o.name)));
        }
        cx.notify();
    }

    /// Quiet sessions send no events, so look again by the clock while a wait names one of this window's.
    fn tick_peer_waits(&mut self, cx: &mut Context<Self>) {
        if self.peer_watch.ticking || self.peer_watch.seen.is_empty() {
            return;
        }
        self.peer_watch.ticking = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(TICK).await;
            let more = this.update(cx, |this, cx| {
                this.watch_peer_waits(Instant::now(), cx);
                this.peer_watch.ticking = !this.peer_watch.seen.is_empty();
                this.peer_watch.ticking
            });
            if !matches!(more, Ok(true)) {
                break;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::GRACE;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn settle(view: &Entity<ChatView>, cx: &mut VisualTestContext, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
            if view.read_with(cx, |v, _| done(v)) {
                return;
            }
            assert!(Instant::now() < end, "timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn quiet(v: &ChatView) -> bool {
        !v.busy() && !v.turn_active && v.turns >= 1
    }

    /// A parked session named "other" (uid returned) and an idle one on screen.
    fn two_sessions(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext, u64) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        settle(&view, cx, quiet);
        view.update(cx, |v, _| v.transcript.ai_title = Some("other".into()));
        let dir = tempfile::tempdir().unwrap().keep();
        view.update(cx, |v, cx| v.new_session(dir, cx));
        view.update(cx, |v, cx| v.submit("hi".into(), cx));
        settle(&view, cx, quiet);
        let other = view.read_with(cx, |v, _| v.parked[0].uid);
        (view, cx, other)
    }

    fn waiting(v: &ChatView) -> bool {
        v.transcript.waiting_for().next().is_some()
    }

    #[gpui::test]
    fn an_unanswered_message_stops_counting_once_the_other_session_is_quiet(cx: &mut TestAppContext) {
        let (view, cx, _) = two_sessions(cx);
        view.update(cx, |v, cx| {
            v.transcript.wait_for("other", false);
            v.transcript.wait_for("elsewhere", false);
            let turns = v.turns;
            v.watch_peer_waits(Instant::now(), cx);
            assert_eq!(v.transcript.waiting_for().count(), 2, "not before the grace period");
            v.watch_peer_waits(Instant::now() + GRACE, cx);
            assert_eq!(v.transcript.waiting_for().collect::<Vec<_>>(), ["elsewhere"], "a session of another app is left alone");
            assert_eq!(v.turns, turns, "no turn is spent on it");
        });
    }

    #[gpui::test]
    fn a_working_session_is_waited_for_and_a_closed_one_is_not(cx: &mut TestAppContext) {
        let (view, cx, other) = two_sessions(cx);
        view.update(cx, |v, cx| {
            v.transcript.wait_for("other", false);
            v.parked[0].turn_active = true;
            v.watch_peer_waits(Instant::now(), cx);
            v.watch_peer_waits(Instant::now() + GRACE * 2, cx);
            assert!(waiting(v));
            v.parked.retain(|p| p.uid != other);
            v.watch_peer_waits(Instant::now(), cx);
            v.watch_peer_waits(Instant::now() + GRACE, cx);
            assert!(!waiting(v));
        });
    }

    /// The CLI's subscription with no notice: ccx starts the turn the notice would have.
    #[gpui::test]
    fn a_subscription_whose_notice_never_came_wakes_the_waiter(cx: &mut TestAppContext) {
        let (view, cx, _) = two_sessions(cx);
        let turns = view.update(cx, |v, cx| {
            let call = serde_json::json!({ "type": "assistant", "message": { "id": "m1", "role": "assistant", "content": [{ "type": "tool_use", "id": "s1", "name": "SendMessage", "input": { "to": "other", "notify_when_idle": true } }] } });
            let said = serde_json::json!({ "success": true, "message": "Subscribed \u{2014} you will get one notice here when \"other\" is next idle (or exits)" }).to_string();
            let done = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "s1", "content": said }] } });
            for line in [call, done] {
                v.transcript.apply(&SessionEvent::Proto(ccx_proto::parse_line(&line.to_string()).unwrap().unwrap()));
            }
            assert!(waiting(v));
            let turns = v.turns;
            v.watch_peer_waits(Instant::now(), cx);
            v.watch_peer_waits(Instant::now() + GRACE, cx);
            assert!(!waiting(v));
            turns
        });
        settle(&view, cx, |v| v.turns == turns + 1 && quiet(v));
    }
}
