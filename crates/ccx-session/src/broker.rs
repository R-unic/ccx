//! Messaging broker core: who may message whom, what is delivered now, queued, held or refused, and idle subscriptions.
//! Pure state machine (no process, no UI); the app feeds it session state and carries out the [`Action`]s it returns.

use crate::Agent;

/// What a live session is doing, as far as delivery cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Busy,
    /// A permission or question card is open: a turn is paused, not finished.
    WaitingPermission,
    /// Not running (closed process kept in the list): nothing can be delivered.
    Parked,
}

/// One live session as the broker sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub id: String,
    /// The title once it has one, else a short id.
    pub name: String,
    pub agent: Agent,
    pub folder: String,
    pub state: State,
    /// Same value for sessions whose messages may flow freely (today: the permission mode). A message between different
    /// values is held for the person to deliver or drop.
    pub context: String,
    /// False when the session's own settings refuse inbound messages.
    pub accepts: bool,
}

/// A message as it will be shown and sent to the target.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub from_id: String,
    pub from_name: String,
    pub from_agent: Agent,
    pub text: String,
    /// An idle subscription's notice, not something the sender wrote.
    pub idle: bool,
}

impl Message {
    /// The user-turn text for an agent that has no inbound channel: attributed, never the user's own words.
    pub fn framed(&self) -> String {
        if self.idle {
            return format!("[ccx notice] {} ({}) is idle now: it has finished its turn.", self.from_name, self.from_agent.name());
        }
        format!("[from {} ({})] {}", self.from_name, self.from_agent.name(), self.text)
    }
}

/// The answer a sender gets back, so it need not poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    /// Behind a running turn or an open card; goes out when the target is idle.
    Queued,
    /// Waiting for the person to deliver or drop it (the id for [`Broker::release`] and [`Broker::drop_held`]).
    Held(u64),
    Refused(String),
}

impl Outcome {
    /// The tool result text.
    pub fn text(&self) -> String {
        match self {
            Outcome::Delivered => "delivered".into(),
            Outcome::Queued => "queued behind a running turn".into(),
            Outcome::Held(_) => "held for the user".into(),
            Outcome::Refused(why) => format!("refused: {why}"),
        }
    }
}

/// Something the app must do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Start a turn in `to` carrying these messages (one turn for all of them).
    Deliver { to: String, messages: Vec<Message> },
}

/// A message waiting for the person's decision.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub id: u64,
    pub to: String,
    pub message: Message,
    pub notify_when_idle: bool,
}

#[derive(Debug, Default)]
pub struct Broker {
    enabled: bool,
    peers: Vec<Peer>,
    queued: Vec<(String, Message)>,
    held: Vec<Held>,
    /// (waiter, target)
    subs: Vec<(String, String)>,
    next_held: u64,
}

impl Broker {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, ..Self::default() }
    }

    /// The `session_messaging` switch: off refuses everything, for every agent.
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    pub fn held(&self) -> &[Held] {
        &self.held
    }

    /// Messages waiting for `to` to go idle.
    pub fn queued_for(&self, to: &str) -> usize {
        self.queued.iter().filter(|(t, _)| t == to).count()
    }

    /// Add a session, or refresh its name, folder, context and `accepts`. The state of a known session changes only through
    /// [`Broker::set_state`], so queued messages and subscriptions are acted on.
    pub fn upsert(&mut self, p: Peer) {
        match self.peers.iter_mut().find(|q| q.id == p.id) {
            Some(q) => *q = Peer { state: q.state, ..p },
            None => self.peers.push(p),
        }
    }

    /// A session closed: its queue, held messages and subscriptions (as waiter or target) go with it.
    pub fn remove(&mut self, id: &str) {
        self.peers.retain(|p| p.id != id);
        self.queued.retain(|(to, m)| to != id && m.from_id != id);
        self.held.retain(|h| h.to != id && h.message.from_id != id);
        self.subs.retain(|(w, t)| w != id && t != id);
    }

    /// Resolve `to` as an id, else a unique name (case-insensitive).
    fn resolve(&self, to: &str) -> Result<&Peer, String> {
        if let Some(p) = self.peers.iter().find(|p| p.id == to) {
            return Ok(p);
        }
        let mut hits = self.peers.iter().filter(|p| p.name.eq_ignore_ascii_case(to));
        match (hits.next(), hits.next()) {
            (Some(p), None) => Ok(p),
            (Some(_), Some(_)) => Err(format!("more than one session is named \"{to}\"; use its id")),
            _ => Err(format!("no live session \"{to}\"")),
        }
    }

    /// Send `text` from `from` to `to` (id or name). Returns what the sender is told and what the app must do now.
    pub fn send(&mut self, from: &str, to: &str, text: &str, notify_when_idle: bool) -> (Outcome, Vec<Action>) {
        let refuse = |why: &str| (Outcome::Refused(why.to_owned()), Vec::new());
        if !self.enabled {
            return refuse("messaging between sessions is switched off");
        }
        let Some(sender) = self.peers.iter().find(|p| p.id == from).cloned() else {
            return refuse("the sender is not a live session");
        };
        let target = match self.resolve(to) {
            Ok(t) => t.clone(),
            Err(e) => return refuse(&e),
        };
        if target.id == sender.id {
            return refuse("a session cannot message itself");
        }
        if !target.accepts {
            return refuse("that session does not accept messages");
        }
        if target.state == State::Parked {
            return refuse("that session is not running");
        }
        let message = Message { from_id: sender.id.clone(), from_name: sender.name.clone(), from_agent: sender.agent, text: text.to_owned(), idle: false };
        if sender.context != target.context {
            let id = self.next_held;
            self.next_held += 1;
            self.held.push(Held { id, to: target.id, message, notify_when_idle });
            return (Outcome::Held(id), Vec::new());
        }
        self.route(&sender.id, target, message, notify_when_idle)
    }

    /// Deliver now when idle, else queue; register the idle subscription.
    fn route(&mut self, waiter: &str, target: Peer, message: Message, notify_when_idle: bool) -> (Outcome, Vec<Action>) {
        if notify_when_idle && !self.subs.iter().any(|(w, t)| w == waiter && *t == target.id) {
            self.subs.push((waiter.to_owned(), target.id.clone()));
        }
        if target.state == State::Idle {
            self.set_peer_state(&target.id, State::Busy);
            (Outcome::Delivered, vec![Action::Deliver { to: target.id, messages: vec![message] }])
        } else {
            self.queued.push((target.id, message));
            (Outcome::Queued, Vec::new())
        }
    }

    /// The person chose "Deliver" on a held message: it goes through the normal routing.
    pub fn release(&mut self, held_id: u64) -> (Outcome, Vec<Action>) {
        let Some(i) = self.held.iter().position(|h| h.id == held_id) else {
            return (Outcome::Refused("that message is no longer held".into()), Vec::new());
        };
        let h = self.held.remove(i);
        let Some(target) = self.peers.iter().find(|p| p.id == h.to).cloned() else {
            return (Outcome::Refused("that session has closed".into()), Vec::new());
        };
        if target.state == State::Parked {
            return (Outcome::Refused("that session is not running".into()), Vec::new());
        }
        let waiter = h.message.from_id.clone();
        self.route(&waiter, target, h.message, h.notify_when_idle)
    }

    /// The person chose "Drop".
    pub fn drop_held(&mut self, held_id: u64) -> bool {
        let n = self.held.len();
        self.held.retain(|h| h.id != held_id);
        self.held.len() != n
    }

    fn set_peer_state(&mut self, id: &str, state: State) {
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.state = state;
        }
    }

    /// A session's state changed. Going idle delivers what queued for it (all in one turn); with nothing queued, the idle
    /// subscriptions on it fire once and are dropped.
    pub fn set_state(&mut self, id: &str, state: State) -> Vec<Action> {
        self.set_peer_state(id, state);
        if state != State::Idle {
            return Vec::new();
        }
        let messages: Vec<Message> = self.queued.iter().filter(|(t, _)| t == id).map(|(_, m)| m.clone()).collect();
        if !messages.is_empty() {
            self.queued.retain(|(t, _)| t != id);
            self.set_peer_state(id, State::Busy);
            return vec![Action::Deliver { to: id.to_owned(), messages }];
        }
        let (about_name, about_agent) = self.peers.iter().find(|p| p.id == id).map(|p| (p.name.clone(), p.agent)).unwrap_or_default();
        let waiters: Vec<String> = self.subs.iter().filter(|(_, t)| t == id).map(|(w, _)| w.clone()).collect();
        self.subs.retain(|(_, t)| t != id);
        let mut actions = Vec::new();
        for w in waiters {
            let notice = Message { from_id: id.to_owned(), from_name: about_name.clone(), from_agent: about_agent, text: String::new(), idle: true };
            match self.peers.iter().find(|p| p.id == w).map(|p| p.state) {
                Some(State::Idle) => {
                    self.set_peer_state(&w, State::Busy);
                    actions.push(Action::Deliver { to: w, messages: vec![notice] });
                }
                Some(State::Busy | State::WaitingPermission) => self.queued.push((w, notice)),
                _ => {}
            }
        }
        actions
    }

    /// The `list_sessions` tool: every live session but the asker, with its state.
    pub fn list_for(&self, asker: &str) -> Vec<&Peer> {
        self.peers.iter().filter(|p| p.id != asker).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, agent: Agent, state: State) -> Peer {
        Peer { id: id.into(), name: format!("name-{id}"), agent, folder: "D:/x".into(), state, context: "default".into(), accepts: true }
    }

    fn two(a_state: State, b_state: State) -> Broker {
        let mut b = Broker::new(true);
        b.upsert(peer("a", Agent::Codex, a_state));
        b.upsert(peer("b", Agent::Claude, b_state));
        b
    }

    #[test]
    fn idle_target_gets_it_now_and_becomes_busy() {
        let mut b = two(State::Busy, State::Idle);
        let (o, acts) = b.send("a", "b", "hi", false);
        assert_eq!(o, Outcome::Delivered);
        assert_eq!(acts.len(), 1);
        let Action::Deliver { to, messages } = &acts[0] else { panic!() };
        assert_eq!(to, "b");
        assert_eq!(messages[0].framed(), "[from name-a (ChatGPT)] hi");
        assert_eq!(b.peers()[1].state, State::Busy);
    }

    #[test]
    fn busy_or_waiting_target_queues_until_idle_then_one_turn() {
        for st in [State::Busy, State::WaitingPermission] {
            let mut b = two(State::Idle, st);
            assert_eq!(b.send("a", "b", "one", false).0, Outcome::Queued);
            assert_eq!(b.send("a", "b", "two", false).0, Outcome::Queued);
            assert_eq!(b.queued_for("b"), 2);
            let acts = b.set_state("b", State::Idle);
            let [Action::Deliver { messages, .. }] = &acts[..] else { panic!("{acts:?}") };
            assert_eq!(messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["one", "two"]);
            assert_eq!(b.queued_for("b"), 0);
            assert_eq!(b.peers()[1].state, State::Busy);
        }
    }

    #[test]
    fn refusals() {
        let mut b = two(State::Idle, State::Idle);
        assert!(matches!(b.send("a", "zzz", "x", false).0, Outcome::Refused(_)));
        assert!(matches!(b.send("a", "a", "x", false).0, Outcome::Refused(_)));
        assert!(matches!(b.send("nobody", "b", "x", false).0, Outcome::Refused(_)));
        b.upsert(Peer { accepts: false, ..peer("b", Agent::Claude, State::Idle) });
        assert!(matches!(b.send("a", "b", "x", false).0, Outcome::Refused(_)));
        b.upsert(Peer { accepts: true, ..peer("b", Agent::Claude, State::Idle) });
        b.set_state("b", State::Parked);
        assert!(matches!(b.send("a", "b", "x", false).0, Outcome::Refused(_)));
        b.set_state("b", State::Idle);
        b.set_enabled(false);
        assert_eq!(b.send("a", "b", "x", false).0, Outcome::Refused("messaging between sessions is switched off".into()));
    }

    #[test]
    fn names_resolve_case_insensitively_and_ambiguity_is_refused() {
        let mut b = two(State::Idle, State::Idle);
        assert_eq!(b.send("a", "NAME-B", "x", false).0, Outcome::Delivered);
        b.upsert(Peer { name: "name-b".into(), ..peer("c", Agent::Codex, State::Idle) });
        let (o, _) = b.send("a", "name-b", "x", false);
        assert!(matches!(&o, Outcome::Refused(w) if w.contains("more than one")), "{o:?}");
    }

    #[test]
    fn a_different_context_is_held_until_released_or_dropped() {
        let mut b = two(State::Idle, State::Idle);
        b.upsert(Peer { context: "bypass".into(), ..peer("b", Agent::Claude, State::Idle) });
        let (o, acts) = b.send("a", "b", "hi", false);
        let Outcome::Held(id) = o else { panic!("{o:?}") };
        assert!(acts.is_empty());
        assert_eq!(b.held().len(), 1);
        let (o, acts) = b.release(id);
        assert_eq!(o, Outcome::Delivered);
        assert_eq!(acts.len(), 1);
        assert!(b.held().is_empty());
        let (Outcome::Held(id2), _) = b.send("a", "b", "again", false) else { panic!() };
        assert!(b.drop_held(id2));
        assert!(!b.drop_held(id2));
        assert!(matches!(b.release(id2).0, Outcome::Refused(_)));
    }

    #[test]
    fn idle_subscription_fires_once_when_the_target_goes_idle() {
        let mut b = two(State::Idle, State::Idle);
        assert_eq!(b.send("a", "b", "work", true).0, Outcome::Delivered);
        // The waiter is still in its own turn: the notice waits for it.
        b.set_state("a", State::Busy);
        assert!(b.set_state("b", State::Idle).is_empty());
        assert_eq!(b.queued_for("a"), 1);
        let acts = b.set_state("a", State::Idle);
        let [Action::Deliver { to, messages }] = &acts[..] else { panic!("{acts:?}") };
        assert_eq!((to.as_str(), messages.len(), messages[0].idle, messages[0].from_name.as_str()), ("a", 1, true, "name-b"));
        assert!(messages[0].framed().contains("is idle now"));
        assert!(b.set_state("b", State::Busy).is_empty());
        assert!(b.set_state("b", State::Idle).is_empty(), "a subscription fires once");
    }

    #[test]
    fn several_waiters_all_hear_and_a_flush_defers_the_notice() {
        let mut b = Broker::new(true);
        for id in ["a", "c"] {
            b.upsert(peer(id, Agent::Codex, State::Idle));
        }
        b.upsert(peer("b", Agent::Claude, State::Busy));
        b.send("a", "b", "x", true);
        b.send("c", "b", "y", true);
        let acts = b.set_state("b", State::Idle);
        assert!(matches!(&acts[..], [Action::Deliver { messages, .. }] if messages.len() == 2), "{acts:?}");
        let acts = b.set_state("b", State::Idle);
        let mut to: Vec<_> = acts.iter().map(|a| match a { Action::Deliver { to, .. } => to.clone() }).collect();
        to.sort();
        assert_eq!(to, ["a", "c"]);
    }

    #[test]
    fn closing_a_session_drops_its_queue_holds_and_subscriptions() {
        let mut b = two(State::Idle, State::Busy);
        b.send("a", "b", "x", true);
        b.remove("a");
        assert_eq!(b.queued_for("b"), 0);
        assert!(b.set_state("b", State::Idle).is_empty());
        let mut b = two(State::Idle, State::Busy);
        b.send("a", "b", "x", true);
        b.remove("b");
        assert_eq!(b.queued_for("b"), 0);
        assert_eq!(b.send("a", "b", "x", false).0, Outcome::Refused("no live session \"b\"".into()));
    }

    #[test]
    fn list_leaves_out_the_asker() {
        let b = two(State::Idle, State::Idle);
        assert_eq!(b.list_for("a").iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["b"]);
    }
}
