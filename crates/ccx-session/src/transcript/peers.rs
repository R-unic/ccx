//! Messages between sessions: the rows they add, and the ones the CLI holds for a person to answer.

use super::{Item, Notice, Transcript};
use ccx_proto::peer::{HoldState, Inbound, PeerHold};
use std::time::{Duration, Instant};

/// How long a subscription counts as outstanding. The CLI's own lifetime for one is not known; its expiry notice ends
/// the wait sooner, and this keeps a notice that never arrives from holding the process for good.
const WAIT_LIMIT: Duration = Duration::from_secs(3600);

/// A `notify_when_idle` subscription this session made and has not been answered.
#[derive(Debug, Clone)]
pub struct Waiting {
    /// The `SendMessage` call that made it.
    pub(super) call: String,
    pub(super) name: String,
    pub(super) since: Instant,
}

/// The session a `SendMessage` result says it subscribed to. `None` when it made no subscription (a refused call, or a
/// recipient that is not a session on this machine).
fn subscribed_to(result: &str, to: &str) -> Option<String> {
    let json: Option<serde_json::Value> = serde_json::from_str(result).ok();
    let message = json.as_ref().and_then(|v| v["message"].as_str()).unwrap_or(result);
    let rest = &message[message.find("Subscribed \u{2014} ")?..];
    let named = rest.split_once("notice here when ").and_then(|(_, r)| r.split_once(" is next idle")).map(|(n, _)| n.trim_matches('"'));
    // Failing that, the address as called, without the ` [ref]` a listing adds.
    let name = named.filter(|n| !n.is_empty()).unwrap_or_else(|| to.split(" [").next().unwrap_or(to));
    (!name.is_empty()).then(|| name.to_owned())
}

impl Transcript {
    /// A message from another session, or the CLI's report about one (live, or read back from history).
    pub fn push_peer(&mut self, m: &Inbound) {
        match m {
            Inbound::Message { name, body, .. } => {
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

    /// The sessions this one subscribed to with `notify_when_idle` and has not heard from, oldest first.
    pub fn waiting_for(&self) -> impl Iterator<Item = &str> {
        self.waiting.iter().filter(|w| w.since.elapsed() < WAIT_LIMIT).map(|w| w.name.as_str())
    }

    /// The `SendMessage` calls whose subscriptions are outstanding.
    pub fn waiting_calls(&self) -> Vec<String> {
        self.waiting.iter().filter(|w| w.since.elapsed() < WAIT_LIMIT).map(|w| w.call.clone()).collect()
    }

    /// A notice the CLI saved after `call`, in the line `uuid`: add it if it answers that subscription. Reading the
    /// file again finds the same lines, so each is taken once.
    pub fn saved_notice(&mut self, call: &str, uuid: &str, m: &Inbound) {
        let Inbound::Notice { idle: true, text, .. } = m else { return };
        let Some(w) = self.waiting.iter().find(|w| w.call == call) else { return };
        let answers = self.waiting.len() == 1 || text.contains(&format!("\"{}\"", w.name));
        if answers && self.peer_seen.insert(uuid.to_owned()) {
            self.push_peer(m);
        }
    }

    /// Forget every outstanding subscription. The CLI has no way to cancel one.
    pub fn stop_waiting(&mut self) {
        self.waiting.clear();
    }

    /// A `SendMessage` result: remember the subscription it made, if it made one.
    pub(super) fn note_subscription(&mut self, tool_use_id: &str, result: &str) {
        let Some(Item::Tool(t)) = self.tools.get(tool_use_id).and_then(|&ix| self.items.get(ix)) else { return };
        let Some(input) = t.input.as_ref().filter(|i| t.name == "SendMessage" && i["notify_when_idle"] == true) else { return };
        let Some(name) = subscribed_to(result, input["to"].as_str().unwrap_or_default()) else { return };
        ccx_log::info!("waiting for another session to go idle");
        self.waiting.retain(|w| w.name != name);
        self.waiting.push(Waiting { call: tool_use_id.to_owned(), name, since: Instant::now() });
    }

    /// An idle notice (idle, exited, expired or refused) ends the wait for the session it names. A session renamed
    /// since is named differently there, so with only one wait outstanding it is that one.
    fn end_wait(&mut self, notice: &str) {
        let before = self.waiting.len();
        self.waiting.retain(|w| !notice.contains(&format!("\"{}\"", w.name)));
        if self.waiting.len() == before && before == 1 {
            self.waiting.clear();
        }
    }

    /// Keep the list of held messages in step with a `peer_message_hold` frame.
    pub(super) fn apply_hold(&mut self, h: &PeerHold) {
        let at = self.held.iter().position(|x| !h.hold_id.is_empty() && x.hold_id == h.hold_id);
        match h.state {
            // Without a handle there is nothing to answer: say it arrived.
            HoldState::Held if h.hold_id.is_empty() => {
                self.push_notice(Notice::Warn(format!("A message from {} is held and has not reached Claude.", h.from_name)));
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
                    self.push_notice(Notice::Warn(format!("A message from {} was not delivered to Claude ({}).", h.from_name, h.outcome)));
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
        // A plain message, a refused subscription, and a recipient subscriptions do not reach.
        send(&mut t, "a", serde_json::json!({ "to": "B", "message": "hi" }), &subscribed("B"));
        send(&mut t, "b", serde_json::json!({ "to": "B", "notify_when_idle": true }), "Error: permission denied");
        send(&mut t, "c", serde_json::json!({ "to": "B", "message": "hi", "notify_when_idle": true }), r#"{"success":true,"message":"The message was sent, but no idle subscription was made."}"#);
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
        // One the CLI never answered stops counting after a while.
        if let Some(long_ago) = Instant::now().checked_sub(WAIT_LIMIT) {
            next.waiting[0].since = long_ago;
            assert!(waits(&next).is_empty());
        }
    }
}
