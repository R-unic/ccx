//! Messages between sessions: the rows they add, and the ones the CLI holds for a person to answer.

use super::{Item, Notice, Transcript};
use ccx_proto::peer::{HoldState, Inbound, PeerHold};

impl Transcript {
    /// A message from another session, or the CLI's report about one (live, or read back from history).
    pub fn push_peer(&mut self, m: &Inbound) {
        match m {
            Inbound::Message { name, body, .. } => {
                self.push(Item::Peer { name: name.clone(), text: body.clone() });
            }
            Inbound::Notice { problem: true, text } => self.push_notice(Notice::Warn(text.clone())),
            Inbound::Notice { problem: false, text } => self.push_notice(Notice::Info(text.clone())),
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

    /// The person answered a held message: take its card down at once (the CLI's own frame follows).
    pub fn resolve_held(&mut self, hold_id: &str) {
        self.held.retain(|h| h.hold_id != hold_id);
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
}
