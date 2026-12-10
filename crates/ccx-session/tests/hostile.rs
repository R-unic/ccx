//! Hostile event streams: cut off, repeated, out of order. The splices must always describe the rows, and no row may
//! be left looking live once its turn is over.

use ccx_proto::parse_line;
use ccx_session::*;
use serde_json::json;

fn ev(v: serde_json::Value) -> SessionEvent {
    SessionEvent::Proto(parse_line(&v.to_string()).unwrap().unwrap())
}

fn stream(e: serde_json::Value) -> SessionEvent {
    ev(json!({ "type": "stream_event", "event": e }))
}

fn message_start(id: &str) -> SessionEvent {
    stream(json!({ "type": "message_start", "message": { "id": id } }))
}

fn block_start(index: u64, block: serde_json::Value) -> SessionEvent {
    stream(json!({ "type": "content_block_start", "index": index, "content_block": block }))
}

fn text_delta(index: u64, text: &str) -> SessionEvent {
    stream(json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": text } }))
}

fn block_stop(index: u64) -> SessionEvent {
    stream(json!({ "type": "content_block_stop", "index": index }))
}

fn interrupted() -> SessionEvent {
    ev(json!({ "type": "user", "message": { "content": [{ "type": "text", "text": "[Request interrupted by user]" }] } }))
}

fn failed(text: &str) -> SessionEvent {
    ev(json!({ "type": "result", "subtype": "error_during_execution", "is_error": true, "result": text }))
}

fn streaming_rows(t: &Transcript) -> usize {
    t.items.iter().filter(|i| matches!(i, Item::Text { streaming: true, .. })).count()
}

fn errors(t: &Transcript) -> Vec<&str> {
    t.items.iter().filter_map(|i| if let Item::Notice(Notice::Error(e)) = i { Some(e.as_str()) } else { None }).collect()
}

fn apply(t: &mut Transcript, events: &[SessionEvent]) {
    events.iter().for_each(|e| t.apply(e));
}

#[test]
fn a_message_restarted_mid_block_leaves_nothing_streaming() {
    let mut t = Transcript::new(None);
    apply(&mut t, &[message_start("a"), block_start(0, json!({ "type": "text" })), text_delta(0, "half")]);
    apply(&mut t, &[message_start("b"), block_start(0, json!({ "type": "text" })), text_delta(0, "whole"), block_stop(0)]);
    assert_eq!(streaming_rows(&t), 0);
    // The same index started twice without a stop.
    apply(&mut t, &[block_start(1, json!({ "type": "text" })), block_start(1, json!({ "type": "text" })), block_stop(1)]);
    assert_eq!(streaming_rows(&t), 0);
}

#[test]
fn an_interrupt_only_excuses_its_own_turn() {
    let mut t = Transcript::new(None);
    t.push_user("one");
    apply(&mut t, &[interrupted(), failed("stopped")]);
    assert!(errors(&t).is_empty(), "{:?}", errors(&t));
    t.push_user("two");
    apply(&mut t, &[failed("API Error: 500")]);
    assert_eq!(errors(&t), ["API Error: 500"]);
}

#[test]
fn an_interrupt_excuses_its_turn_even_with_messages_queued_behind_it() {
    let mut t = Transcript::new(None);
    t.push_user("one");
    apply(&mut t, &[interrupted()]);
    for i in 0..6 {
        t.push_user(&format!("queued {i}"));
    }
    apply(&mut t, &[failed("stopped")]);
    assert!(errors(&t).is_empty(), "{:?}", errors(&t));
}

#[test]
fn quoting_the_interrupt_marker_is_not_an_interrupt() {
    let mut t = Transcript::new(None);
    let quoted = ev(json!({ "type": "user", "parent_tool_use_id": "task", "message": { "content": "Find where \"[Request interrupted by user\" is logged" } }));
    apply(&mut t, &[quoted, failed("boom")]);
    assert_eq!(errors(&t), ["boom"]);
    assert!(!t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s == "Interrupted")));
}

#[test]
fn a_repeated_permission_request_makes_one_card() {
    let ask = ev(json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "t1", "input": {} } }));
    let mut t = Transcript::new(None);
    apply(&mut t, &[ask.clone(), ask]);
    assert_eq!(t.permissions.len(), 1);
}

#[test]
fn random_event_storms_keep_the_splices_honest() {
    let tool = json!({ "type": "tool_use", "id": "t1", "name": "Bash" });
    let atoms: Vec<SessionEvent> = vec![
        message_start("a"),
        message_start("b"),
        block_start(0, json!({ "type": "text" })),
        block_start(0, tool.clone()),
        block_start(1, json!({ "type": "thinking" })),
        block_start(2, json!({ "type": "unknown" })),
        text_delta(0, "para\n\n```\n"),
        text_delta(1, "x"),
        text_delta(9, "nowhere"),
        stream(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"command\":" } })),
        stream(json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "thinking_delta", "thinking": "hm" } })),
        block_stop(0),
        block_stop(1),
        block_stop(7),
        ev(json!({ "type": "assistant", "message": { "id": "z", "content": [{ "type": "text", "text": "full" }, tool] } })),
        ev(json!({ "type": "assistant", "parent_tool_use_id": "t1", "message": { "id": "s", "content": [{ "type": "tool_use", "id": "t2", "name": "Read", "input": 3 }] } })),
        ev(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "ok" }] } })),
        ev(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "ghost", "is_error": true }] } })),
        ev(json!({ "type": "control_request", "request_id": "r1", "request": { "subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "t1", "input": null } })),
        interrupted(),
        failed(""),
        ev(json!({ "type": "result", "subtype": "success" })),
        ev(json!({ "type": "system", "subtype": "compact_boundary" })),
        SessionEvent::Exited { code: Some(1) },
        SessionEvent::BadLine { head: "x".into(), error: "y".into() },
    ];
    let mut seed = 0xfeed_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for round in 0..800 {
        let mut t = Transcript::new(None);
        let mut rows = 0;
        for _ in 0..below(40) {
            for _ in 0..1 + below(4) {
                match below(30) {
                    0 => t.truncate_items(below(t.items.len() + 2)),
                    1 => t.push_user("hi"),
                    2 => {
                        t.take_all_permissions();
                    }
                    _ => t.apply(&atoms[below(atoms.len())]),
                }
            }
            if let Some(s) = t.end_frame() {
                assert!(s.old.start <= s.old.end && s.old.end == rows, "round={round} {s:?} over {rows} rows");
                rows = s.old.start + s.new_count;
            }
            assert_eq!(rows, t.items.len(), "round={round}");
            assert_eq!(t.times.len(), t.items.len());
        }
        t.apply(&SessionEvent::Exited { code: None });
        assert_eq!(streaming_rows(&t), 0, "round={round}");
        assert!(t.permissions.is_empty());
        let live = |i: &Item| matches!(i, Item::Tool(x) if matches!(x.status, ToolStatus::Running | ToolStatus::AwaitingPermission));
        assert!(!t.items.iter().any(live), "round={round}");
    }
}
