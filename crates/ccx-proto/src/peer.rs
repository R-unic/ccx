//! Messages between local Claude sessions (the CLI's `SendMessage`; ccx writes no transport of its own).
//!
//! The same shapes appear on stdout (with `--replay-user-messages`) and in saved session files, so both readers use
//! [`inbound`]. Held messages are a live-only frame, [`PeerHold`]. Fixtures: `fixtures/claude/peer_*.jsonl`.

use serde_json::Value;

const IDLE: &str = "[Cross-session idle notice]";
const DELIVERY: &str = "[Cross-session delivery notice]";

/// Something the CLI put into the conversation on behalf of another session.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// What another session wrote. `from` is its address, `name` the label it goes by.
    Message { from: String, name: String, body: String },
    /// The CLI's own report about another session: it went idle, or (`problem`) a message of ours was not delivered.
    /// `idle` marks the answer to a `notify_when_idle` subscription: it ends that wait, however it reads.
    Notice { idle: bool, problem: bool, text: String },
}

/// Read an injected "user" turn. `origin` is its `origin` object, `content` its message content (or the queued prompt),
/// `injected` whether the CLI marked it as its own (`isMeta`, `isSynthetic`): a person typing a notice's first words
/// is not a notice. A subagent's hand-back is traffic inside one session, so it is not one of these.
pub fn inbound(origin: &Value, content: &Value, injected: bool) -> Option<Inbound> {
    let peer = origin["kind"] == "peer";
    if !peer && !injected {
        return None;
    }
    let text = match content {
        Value::String(t) => t.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    };
    if let Some(rest) = text.strip_prefix(IDLE) {
        return Some(Inbound::Notice { idle: true, problem: false, text: until(rest, &["This is an automated notice"]) });
    }
    if let Some(rest) = text.strip_prefix(DELIVERY) {
        return Some(Inbound::Notice { idle: false, problem: !rest.contains("was delivered"), text: until(&without_address(rest), &["Do not ", "The usual cause"]) });
    }
    if !peer || origin.get("senderTaskId").is_some() || origin.get("handback").is_some() {
        return None;
    }
    let tag = envelope(&text);
    let body = origin["body"].as_str().map(str::to_owned).or_else(|| tag.as_ref().map(|t| t.1.clone()))?;
    let name = origin["name"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| attribute(tag.as_ref()?.0, "from-name"))
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "another session".to_owned());
    Some(Inbound::Message { from: origin["from"].as_str().unwrap_or_default().to_owned(), name, body: body.trim().to_owned() })
}

fn until(text: &str, ends: &[&str]) -> String {
    let cut = ends.iter().filter_map(|e| text.find(e)).min().unwrap_or(text.len());
    text[..cut].trim().to_owned()
}

/// A delivery notice names the recipient by its pipe address and a message id, which mean nothing to a person.
fn without_address(text: &str) -> String {
    match (text.find(" (recipient:"), text.find("msg_id:")) {
        (Some(a), Some(m)) if a < m => match text[m..].find(')') {
            Some(end) => format!("{}{}", &text[..a], &text[m + end + 1..]),
            None => text.to_owned(),
        },
        _ => text.to_owned(),
    }
}

/// The opening tag and body of the `<cross-session-message …>` envelope.
fn envelope(text: &str) -> Option<(&str, String)> {
    let from = &text[text.find("<cross-session-message")?..];
    let open = from.find('>')?;
    let tag = &from[..open];
    let rest = &from[open + 1..];
    let body = &rest[..rest.find("</cross-session-message>").unwrap_or(rest.len())];
    let body = if attribute(tag, "encoded").is_some() { body.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&") } else { body.to_owned() };
    Some((tag, body))
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let key = format!(" {name}=\"");
    let from = tag.find(&key)? + key.len();
    Some(tag[from..from + tag[from..].find('"')?].to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HoldState {
    /// Parked: the model has not seen it.
    Held,
    /// It entered the queue after all; the usual replay of the message follows.
    Released,
    /// The model will never see it (see `outcome`).
    Dropped,
}

/// `system/peer_message_hold`: a message this session's inbound policy parked, and how that ended.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PeerHold {
    pub state: HoldState,
    /// What a decision refers to; the same on every frame of one message. Empty where it cannot be answered.
    pub hold_id: String,
    pub from_name: String,
    /// The sender's words, which no model may see until the message is released.
    pub preview: String,
    /// False where the preview was cut or leaves something out.
    pub whole: bool,
    /// Why it is held (`mode-mismatch`, `explicit-setting`, ...).
    pub cause: String,
    /// False where a setting holds it: it can then only be dropped.
    pub can_deliver: bool,
    /// For `Dropped`: `expired`, `refused`, `dropped`, `discarded` or `denied`.
    pub outcome: String,
}

pub(crate) fn hold(v: &Value) -> Option<PeerHold> {
    let g = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let state = match v["state"].as_str()? {
        "held" => HoldState::Held,
        "released" => HoldState::Released,
        "dropped" => HoldState::Dropped,
        _ => return None,
    };
    Some(PeerHold {
        state,
        hold_id: g(&v["hold_id"]),
        from_name: Some(g(&v["from_name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| "another session".to_owned()),
        preview: g(&v["preview"]["text"]),
        whole: v["preview"]["is_whole"].as_bool().unwrap_or(false),
        cause: g(&v["cause"]),
        can_deliver: v["can_deliver"].as_bool().unwrap_or(false),
        outcome: g(&v["outcome"]),
    })
}

/// The name a session goes by to its peers, made from its title: one line, no `[ ]` (the CLI's own suffix for telling
/// two of a name apart), at most 60 characters. `None` when nothing usable is left.
pub fn peer_name(title: &str) -> Option<String> {
    let flat: String = title.chars().map(|c| if c.is_control() || matches!(c, '[' | ']' | '"') { ' ' } else { c }).collect();
    let name: String = flat.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    let name = name.trim_end().to_owned();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tagged(attrs: &str, body: &str) -> Value {
        json!(format!("Another Claude session sent a message:\n<cross-session-message {attrs}>\n{body}\n</cross-session-message>\n\nThis came from another Claude session."))
    }

    #[test]
    fn a_message_is_read_from_its_origin() {
        let origin = json!({ "kind": "peer", "from": "uds:x", "name": "Other work", "body": "ping" });
        assert_eq!(inbound(&origin, &tagged("from=\"uds:x\"", "ping"), true), Some(Inbound::Message { from: "uds:x".into(), name: "Other work".into(), body: "ping".into() }));
    }

    #[test]
    fn a_message_without_a_body_in_its_origin_is_read_from_the_envelope() {
        let content = tagged("from=\"local_1\" from-name=\"Merge\" encoded=\"1\"", "a &lt;b&gt; &amp; c");
        let got = inbound(&json!({ "kind": "peer", "from": "local_1" }), &content, true);
        assert_eq!(got, Some(Inbound::Message { from: "local_1".into(), name: "Merge".into(), body: "a <b> & c".into() }));
    }

    #[test]
    fn subagent_hand_backs_and_typed_text_are_not_peer_messages() {
        let handback = json!({ "kind": "peer", "from": "a1", "senderTaskId": "a1", "handback": true, "body": "report" });
        assert_eq!(inbound(&handback, &json!("<agent-message from=\"a1\">report</agent-message>"), true), None);
        assert_eq!(inbound(&Value::Null, &json!("[Cross-session idle notice] typed by a person"), false), None);
        assert_eq!(inbound(&json!({ "kind": "task-notification" }), &json!("<task-id>1</task-id>"), true), None);
    }

    #[test]
    fn notices_keep_what_a_person_needs() {
        let idle = json!("[Cross-session idle notice] \"Audit\", which you asked to be notified about, is idle now — it finished a turn at 13:15. This is an automated notice from that session's harness.");
        assert_eq!(inbound(&Value::Null, &idle, true), Some(Inbound::Notice { idle: true, problem: false, text: "\"Audit\", which you asked to be notified about, is idle now — it finished a turn at 13:15.".into() }));
        let held = json!("[Cross-session delivery notice] Your message to another session was held by that session (recipient: uds:\\\\.\\pipe\\x; msg_id: 9b). NOT delivered: its Claude has not seen it. Do not report it as delivered.");
        let got = inbound(&Value::Null, &held, true);
        assert_eq!(got, Some(Inbound::Notice { idle: false, problem: true, text: "Your message to another session was held by that session. NOT delivered: its Claude has not seen it.".into() }));
    }

    #[test]
    fn peer_names_are_one_short_line() {
        assert_eq!(peer_name("  Fix the\n[queue] \"bug\" "), Some("Fix the queue bug".into()));
        assert_eq!(peer_name(&"word ".repeat(40)).unwrap().chars().count(), 59);
        assert_eq!(peer_name(" [] "), None);
    }
}
