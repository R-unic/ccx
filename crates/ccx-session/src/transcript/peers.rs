//! Messages between sessions: the rows they add, and the ones the CLI holds for a person to answer.

use super::{Item, Notice, Transcript};
use ccx_proto::peer::{HoldState, Inbound, PeerHold};
use std::time::{Duration, Instant};

/// How long a plain message counts as awaiting its answer. Nothing says one is coming, so this keeps a message that
/// needed none from holding the process for good. A subscription has no limit: only its notice, the person or the end
/// of the process ends it.
const REPLY_LIMIT: Duration = Duration::from_secs(3600);

/// Something this session waits to hear from another: a `notify_when_idle` subscription, or an answer to a message.
#[derive(Debug, Clone)]
pub struct Waiting {
    /// The `SendMessage` call that made it.
    pub(super) call: String,
    pub(super) name: String,
    pub(super) since: Instant,
    /// A message with no subscription: any answer from that session ends it, and so does [`REPLY_LIMIT`].
    pub(super) reply: bool,
    /// Sent through ccx's own broker, which can take a subscription back. The rest are the CLI's.
    pub(super) broker: bool,
}

impl Waiting {
    fn outstanding(&self) -> bool {
        !self.reply || self.since.elapsed() < REPLY_LIMIT
    }
}

/// The text of a `SendMessage` result: its `message` when it is JSON.
fn said(result: &str) -> String {
    let json: Option<serde_json::Value> = serde_json::from_str(result).ok();
    json.as_ref().and_then(|v| v["message"].as_str()).unwrap_or(result).to_owned()
}

/// The address as called, without the ` [ref]` a listing adds.
fn bare(to: &str) -> &str {
    to.split(" [").next().unwrap_or(to)
}

/// The session a sent message may be answered by. `None` for an answer to a message of theirs (sent to its `uds:`
/// address), for a subagent or teammate (background work, counted as such) and for a call that sent nothing.
fn messaged(result: &str, input: &serde_json::Value) -> Option<String> {
    input["message"].as_str().filter(|m| !m.is_empty())?;
    let to = bare(input["to"].as_str()?);
    let said = said(result);
    let sent = said.contains("(another Claude session on this machine") || said.contains("The message was sent, but no idle subscription was made");
    (sent && !to.is_empty() && !to.starts_with("uds:")).then(|| to.to_owned())
}

/// The session a `SendMessage` result says it subscribed to. `None` when it made no subscription (a refused call, or a
/// recipient that is not a session on this machine).
fn subscribed_to(result: &str, to: &str) -> Option<String> {
    let message = said(result);
    let rest = &message[message.find("Subscribed \u{2014} ")?..];
    let named = rest.split_once("notice here when ").and_then(|(_, r)| r.split_once(" is next idle")).map(|(n, _)| n.trim_matches('"'));
    // Failing that, the address as called.
    let name = named.filter(|n| !n.is_empty()).unwrap_or_else(|| bare(to));
    (!name.is_empty()).then(|| name.to_owned())
}

impl Transcript {
    /// A message from another session, or the CLI's report about one (live, or read back from history).
    pub fn push_peer(&mut self, m: &Inbound) {
        match m {
            Inbound::Message { name, body, .. } => {
                self.waiting.retain(|w| !(w.reply && w.name == *name));
                self.push(Item::Peer { name: name.clone(), text: body.clone() });
            }
            Inbound::Notice { idle, problem, text } => {
                if *idle {
                    self.end_wait(text);
                }
                self.push_notice(if *problem { Notice::Warn(text.clone()) } else { Notice::Info(text.clone()) });
            }
        }
    }

    /// The sessions this one waits to hear from (a subscription or an unanswered message), oldest first.
    pub fn waiting_for(&self) -> impl Iterator<Item = &str> {
        self.waiting.iter().filter(|w| w.outstanding()).map(|w| w.name.as_str())
    }

    /// Each outstanding wait: the name, when it was made, whether it is a subscription, and whether ccx's broker holds it.
    pub fn waits(&self) -> impl Iterator<Item = (&str, Instant, bool, bool)> {
        self.waiting.iter().filter(|w| w.outstanding()).map(|w| (w.name.as_str(), w.since, !w.reply, w.broker))
    }

    /// Nothing more is coming from `name`, whoever made the wait.
    pub fn end_wait_for(&mut self, name: &str) {
        self.waiting.retain(|w| w.name != name);
    }

    /// The `SendMessage` calls whose subscriptions are outstanding.
    pub fn waiting_calls(&self) -> Vec<String> {
        self.waiting.iter().filter(|w| !w.reply && !w.broker).map(|w| w.call.clone()).collect()
    }

    /// This session sent `name` a message through ccx's broker: a subscription, or a message that may be answered.
    pub fn wait_for(&mut self, name: &str, subscribed: bool) {
        if !subscribed && self.waiting.iter().any(|w| !w.reply && w.name == name) {
            return;
        }
        self.waiting.retain(|w| w.name != name);
        self.waiting.push(Waiting { call: String::new(), name: name.to_owned(), since: Instant::now(), reply: !subscribed, broker: true });
    }

    /// No answer from `name` is coming: the person dropped the message.
    pub fn stop_waiting_for(&mut self, name: &str) {
        self.waiting.retain(|w| !(w.broker && w.name == name));
    }

    /// Whether every outstanding wait is one ccx's broker holds, so ending it needs nothing from the CLI.
    pub fn waits_on_broker_only(&self) -> bool {
        self.waiting.iter().filter(|w| w.outstanding()).all(|w| w.broker)
    }

    /// A notice the CLI saved after `call`, in the line `uuid`: add it if it answers that subscription. Reading the
    /// file again finds the same lines, so each is taken once.
    pub fn saved_notice(&mut self, call: &str, uuid: &str, m: &Inbound) {
        let Inbound::Notice { idle: true, text, .. } = m else { return };
        let Some(w) = self.waiting.iter().find(|w| !w.reply && w.call == call) else { return };
        let answers = self.waiting.iter().filter(|w| !w.reply).count() == 1 || text.contains(&format!("\"{}\"", w.name));
        if answers && self.peer_seen.insert(uuid.to_owned()) {
            self.push_peer(m);
        }
    }

    /// Forget every outstanding wait. The CLI has no way to cancel a subscription.
    pub fn stop_waiting(&mut self) {
        self.waiting.clear();
    }

    /// A `SendMessage` result: remember the subscription it made, or else the message that may be answered.
    pub(super) fn note_subscription(&mut self, tool_use_id: &str, result: &str) {
        let Some(Item::Tool(t)) = self.tools.get(tool_use_id).and_then(|&ix| self.items.get(ix)) else { return };
        let Some(input) = t.input.as_ref().filter(|_| t.name == "SendMessage") else { return };
        let subscribed = (input["notify_when_idle"] == true).then(|| subscribed_to(result, input["to"].as_str().unwrap_or_default())).flatten();
        let reply = subscribed.is_none();
        let Some(name) = subscribed.or_else(|| messaged(result, input)) else { return };
        // A message to a session already subscribed to adds nothing: the subscription holds longer.
        if reply && self.waiting.iter().any(|w| !w.reply && w.name == name) {
            return;
        }
        ccx_log::info!("waiting to hear from another session (reply: {reply})");
        self.waiting.retain(|w| w.name != name);
        self.waiting.push(Waiting { call: tool_use_id.to_owned(), name, since: Instant::now(), reply, broker: false });
    }

    /// An idle notice (idle, exited, expired or refused) ends the wait for the session it names, its answer included.
    /// A session renamed since is named differently there, so with only one subscription outstanding it is that one.
    fn end_wait(&mut self, notice: &str) {
        let subscriptions = self.waiting.iter().filter(|w| !w.reply).count();
        let before = self.waiting.len();
        self.waiting.retain(|w| !notice.contains(&format!("\"{}\"", w.name)));
        if self.waiting.len() == before && subscriptions == 1 {
            self.waiting.retain(|w| w.reply);
        }
    }

    /// Keep the list of held messages in step with a `peer_message_hold` frame.
    pub(super) fn apply_hold(&mut self, h: &PeerHold) {
        let at = self.held.iter().position(|x| !h.hold_id.is_empty() && x.hold_id == h.hold_id);
        match h.state {
            // Without a handle there is nothing to answer: say it arrived.
            HoldState::Held if h.hold_id.is_empty() => {
                self.push_notice(Notice::Warn(format!("A message from {} is held and has not been delivered.", h.from_name)));
            }
            HoldState::Held => match at {
                Some(i) => {
                    let preview = std::mem::take(&mut self.held[i].preview);
                    self.held[i] = h.clone();
                    if self.held[i].preview.is_empty() {
                        self.held[i].preview = preview;
                    }
                }
                None => self.held.push(h.clone()),
            },
            HoldState::Released | HoldState::Dropped => {
                if let Some(i) = at {
                    self.held.remove(i);
                }
                // "denied" is the person's own choice, which needs no report.
                if h.state == HoldState::Dropped && h.outcome != "denied" {
                    self.push_notice(Notice::Warn(format!("A message from {} was not delivered ({}).", h.from_name, h.outcome)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionEvent;
    use ccx_proto::parse_line;

    fn feed(t: &mut Transcript, fixture: &str) {
        let path = format!("{}/../../fixtures/claude/{fixture}.jsonl", env!("CARGO_MANIFEST_DIR"));
        for line in std::fs::read_to_string(path).unwrap().lines() {
            if let Some(p) = parse_line(line).unwrap() {
                t.apply(&SessionEvent::Proto(p));
            }
        }
    }

    #[test]
    fn a_received_message_is_one_row_above_the_reply_it_caused() {
        let mut t = Transcript::new(None);
        feed(&mut t, "peer_receive");
        feed(&mut t, "peer_receive"); // the same echo again adds no second message
        let peers = t.items.iter().filter(|i| matches!(i, Item::Peer { .. })).count();
        assert_eq!(peers, 1);
        assert!(matches!(&t.items[0], Item::Peer { name, text } if name == "ccx-spike-replay-a" && text.starts_with("ping")));
        assert!(!t.items.iter().any(|i| matches!(i, Item::User { .. })), "it is not the person's own message");
    }

    #[test]
    fn a_sent_message_is_summarized_by_recipient_and_first_line() {
        let mut t = Transcript::new(None);
        feed(&mut t, "peer_send");
        let summary = t.items.iter().find_map(|i| if let Item::Tool(c) = i { (c.name == "SendMessage").then(|| c.summary.clone()) } else { None });
        assert!(summary.is_some_and(|s| s.starts_with("to ccx-spike-replay-b: ping from the spike.")));
        let reply = serde_json::json!({ "to": r"uds:\\.\pipe\x", "message": "done\nmore" });
        assert_eq!(crate::transcript::summarize("SendMessage", Some(&reply)), "to the sender: done");
        let ours = |v: serde_json::Value| crate::transcript::summarize("mcp__ccx-peers__send_message", Some(&v));
        assert_eq!(ours(serde_json::json!({ "to": "parser-fix", "text": "done\nmore" })), "to parser-fix: done");
        assert_eq!(ours(serde_json::json!({ "to": "parser-fix", "notify_when_idle": true })), "to parser-fix: tell me when it is idle");
    }

    #[test]
    fn a_held_message_waits_in_the_list_until_it_is_dropped() {
        let mut t = Transcript::new(None);
        let path = format!("{}/../../fixtures/claude/peer_hold.jsonl", env!("CARGO_MANIFEST_DIR"));
        let events: Vec<_> = std::fs::read_to_string(path).unwrap().lines().filter_map(|l| parse_line(l).unwrap()).collect();
        let held = events.iter().position(|p| matches!(&p.event, ccx_proto::Event::PeerHold(h) if h.state == HoldState::Held)).unwrap();
        for p in &events[..=held] {
            t.apply(&SessionEvent::Proto(p.clone()));
        }
        assert_eq!(t.held.len(), 1);
        assert!(t.items.is_empty(), "held text is not part of the conversation");
        for p in &events[held + 1..] {
            t.apply(&SessionEvent::Proto(p.clone()));
        }
        assert!(t.held.is_empty());
        assert!(t.items.is_empty(), "a drop the person chose needs no notice");
    }

    /// A `SendMessage` call and its result, as the CLI streams them when partial messages are off.
    fn send(t: &mut Transcript, id: &str, input: serde_json::Value, result: &str) {
        let call = serde_json::json!({ "type": "assistant", "message": { "id": format!("msg_{id}"), "role": "assistant", "content": [{ "type": "tool_use", "id": id, "name": "SendMessage", "input": input }] } });
        let done = serde_json::json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": id, "content": result }] } });
        for line in [call, done] {
            t.apply(&SessionEvent::Proto(parse_line(&line.to_string()).unwrap().unwrap()));
        }
    }

    /// ccx's own messages: the wait shows, ends on the answer or the notice, and is never looked for in the CLI's file.
    #[test]
    fn a_wait_on_the_broker_ends_with_its_answer_or_notice() {
        let mut t = Transcript::new(None);
        t.wait_for("audit", true);
        t.wait_for("audit", false); // a later plain message does not shorten the subscription
        t.wait_for("fix", false);
        assert_eq!(waits(&t), ["audit", "fix"]);
        assert!(t.waiting_calls().is_empty() && t.waits_on_broker_only());
        t.push_peer(&Inbound::Message { from: "3".into(), name: "fix".into(), body: "done".into() });
        t.push_peer(&Inbound::Message { from: "2".into(), name: "audit".into(), body: "still going".into() });
        assert_eq!(waits(&t), ["audit"], "a subscription outlasts an answer");
        t.push_peer(&Inbound::Notice { idle: true, problem: false, text: "\"audit\" is idle now.".into() });
        assert!(waits(&t).is_empty());
        t.wait_for("gone", true);
        t.stop_waiting_for("gone");
        assert!(waits(&t).is_empty());
    }

    fn notice(t: &mut Transcript, text: &str) {
        let line = serde_json::json!({ "type": "user", "isSynthetic": true, "message": { "role": "user", "content": format!("[Cross-session idle notice] {text} This is an automated notice from that session's harness.") } });
        t.apply(&SessionEvent::Proto(parse_line(&line.to_string()).unwrap().unwrap()));
    }

    fn subscribed(name: &str) -> String {
        serde_json::json!({ "success": true, "message": format!("Subscribed \u{2014} you will get one notice here when \"{name}\" is next idle (or exits), provided that session runs in the same permission class.") }).to_string()
    }

    fn waits(t: &Transcript) -> Vec<&str> {
        t.waiting_for().collect()
    }

    #[test]
    fn a_subscription_is_outstanding_until_its_notice() {
        let mut t = Transcript::new(None);
        let sub = |to: &str| serde_json::json!({ "to": to, "notify_when_idle": true });
        send(&mut t, "a", sub("Parser fix [c0c1c6]"), &subscribed("Parser fix"));
        send(&mut t, "b", sub("Docs"), &subscribed("Docs"));
        send(&mut t, "c", sub("Docs"), &subscribed("Docs")); // asked again: still one wait
        assert_eq!(waits(&t), ["Parser fix", "Docs"]);
        notice(&mut t, "\"Docs\", which you asked to be notified about, is idle now \u{2014} it finished a turn at 13:15.");
        assert_eq!(waits(&t), ["Parser fix"]);
        // The last one, renamed meanwhile; an exit or expiry notice ends a wait the same way.
        notice(&mut t, "No idle signal arrived from \"Parser rewrite\"; the idle subscription expired.");
        assert!(waits(&t).is_empty());
        assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Info(s))) if s.contains("expired")));
    }

    #[test]
    fn a_saved_notice_ends_the_wait_it_answers_once() {
        let mut t = Transcript::new(None);
        let sub = |to: &str| serde_json::json!({ "to": to, "notify_when_idle": true });
        send(&mut t, "a", sub("A"), &subscribed("A"));
        send(&mut t, "b", sub("B"), &subscribed("B"));
        assert_eq!(t.waiting_calls(), ["a", "b"]);
        let about_b = Inbound::Notice { idle: true, problem: false, text: "\"B\", which you asked to be notified about, is idle now".into() };
        let rows = t.items.len();
        t.saved_notice("a", "u1", &about_b); // after A's call too, but not about A
        assert_eq!((waits(&t), t.items.len()), (vec!["A", "B"], rows));
        t.saved_notice("b", "u1", &about_b);
        assert_eq!((waits(&t), t.items.len()), (vec!["A"], rows + 1));
        // The same line read again, now with one wait left, is not taken as that one's answer.
        t.saved_notice("a", "u1", &about_b);
        assert_eq!((waits(&t), t.items.len()), (vec!["A"], rows + 1));
    }

    #[test]
    fn only_a_subscription_that_was_made_is_waited_for() {
        let mut t = Transcript::new(None);
        // A refused subscription, and results that say nothing reached another session.
        send(&mut t, "b", serde_json::json!({ "to": "B", "notify_when_idle": true }), "Error: permission denied");
        send(&mut t, "c", serde_json::json!({ "to": "worker", "message": "hi" }), r#"{"success":true,"message":"Message sent to worker's inbox"}"#);
        assert!(waits(&t).is_empty());
        // It ends with the process that made it.
        send(&mut t, "d", serde_json::json!({ "to": "B", "notify_when_idle": true }), &subscribed("B"));
        assert_eq!(waits(&t), ["B"]);
        let carried = t.carry();
        t.process_stopped();
        assert!(waits(&t).is_empty());
        // A new ccx build taking the process over keeps it.
        let mut next = Transcript::new(None);
        next.restore(carried);
        assert_eq!(waits(&next), ["B"]);
        // A subscription never stops counting by itself.
        if let Some(long_ago) = Instant::now().checked_sub(REPLY_LIMIT * 2) {
            next.waiting[0].since = long_ago;
            assert_eq!(waits(&next), ["B"]);
        }
    }

    #[test]
    fn a_message_to_another_session_is_awaited_until_answered() {
        let mut t = Transcript::new(None);
        let sent = r#"{"success":true,"message":"\u201cAsk\u201d \u2192 B (another Claude session on this machine; in that session's inbox)"}"#;
        let ask = |to: &str| serde_json::json!({ "to": to, "message": "which file?" });
        send(&mut t, "a", ask(r"uds:\\.\pipe\x"), sent); // an answer to them, not a question
        assert!(waits(&t).is_empty());
        send(&mut t, "b", ask("B [c0c1c6]"), sent);
        send(&mut t, "c", serde_json::json!({ "to": "C", "message": "hi", "notify_when_idle": true }), r#"{"success":true,"message":"The message was sent, but no idle subscription was made."}"#);
        assert_eq!(waits(&t), ["B", "C"]);
        assert!(t.waiting_calls().is_empty(), "no notice to look for in the file");
        let mut next = Transcript::new(None);
        next.restore(t.carry());
        assert_eq!(waits(&next), ["B", "C"]);
        t.push_peer(&Inbound::Message { from: "uds:x".into(), name: "B".into(), body: "that one".into() });
        assert_eq!(waits(&t), ["C"]);
        // With no answer it stops counting after a while.
        if let Some(long_ago) = Instant::now().checked_sub(REPLY_LIMIT) {
            t.waiting[0].since = long_ago;
            assert!(waits(&t).is_empty());
        }
        // A subscription is not ended by a message, nor replaced by one sent after it.
        send(&mut t, "d", serde_json::json!({ "to": "B", "notify_when_idle": true }), &subscribed("B"));
        send(&mut t, "e", ask("B"), sent);
        t.push_peer(&Inbound::Message { from: "uds:x".into(), name: "B".into(), body: "still busy".into() });
        assert_eq!((waits(&t), t.waiting_calls()), (vec!["B"], vec!["d".to_owned()]));
    }
}
