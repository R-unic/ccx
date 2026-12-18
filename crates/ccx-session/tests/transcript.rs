use ccx_proto::parse_line;
use ccx_session::*;
use std::path::PathBuf;

fn fixture(name: &str) -> Vec<SessionEvent> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude").join(format!("{name}.jsonl"));
    std::fs::read_to_string(p).unwrap().lines().filter_map(|l| parse_line(l).unwrap()).map(SessionEvent::Proto).collect()
}

/// Feed events one per frame (the worst case for splices) and collect them.
fn run(events: &[SessionEvent]) -> (Transcript, Vec<Splice>) {
    let mut t = Transcript::new(None);
    let mut splices = Vec::new();
    for e in events {
        t.begin_frame();
        t.apply(e);
        splices.extend(t.end_frame());
    }
    (t, splices)
}

#[test]
fn message_rows_carry_their_token_counts() {
    let lines = [
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","model":"x","usage":{"input_tokens":3,"cache_read_input_tokens":1000,"output_tokens":1}}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hi"}}}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
        r#"{"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":20}}}"#,
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m2","model":"x","usage":{"input_tokens":3,"cache_read_input_tokens":1100,"output_tokens":1}}}}"#,
    ];
    let mut t = Transcript::new(None);
    t.push_user("hello there");
    assert_eq!(t.tokens.get(&0), Some(&3), "estimated from its length until a reply measures it");
    for l in &lines[..5] {
        t.begin_frame();
        t.apply(&SessionEvent::Proto(parse_line(l).unwrap().unwrap()));
        t.end_frame();
    }
    assert_eq!(t.tokens.get(&1), Some(&20), "the reply's output tokens");
    assert_eq!(t.tokens.get(&0), Some(&3), "no earlier prompt to measure the first message against");
    t.push_user("and now?");
    t.begin_frame();
    t.apply(&SessionEvent::Proto(parse_line(lines[5]).unwrap().unwrap()));
    t.end_frame();
    assert_eq!(t.tokens.get(&2), Some(&80), "prompt grew 1003 -> 1103, minus the reply's 20");
}

fn texts(t: &Transcript) -> Vec<String> {
    t.items
        .iter()
        .filter_map(|i| if let Item::Text { md, .. } = i { Some(md.committed().iter().map(|b| format!("{b:?}")).collect::<String>()) } else { None })
        .collect()
}

#[test]
fn simple_turn_becomes_one_text_row() {
    let (mut t, _) = run(&fixture("simple"));
    assert_eq!(t.items.len(), 1);
    let Item::Text { md, streaming, .. } = &t.items[0] else { panic!() };
    assert!(!streaming);
    assert!(format!("{:?}", md.committed()[0]).contains("pong"));
    assert_eq!(t.init.as_ref().unwrap().model, "claude-haiku-5-5");
    assert!(t.last_result.as_ref().unwrap().subtype == "success");
    assert!(t.rate_limits.contains_key("seven_day"));
    // The event is about the week, but the 5-hour window rides along in `unifiedWindows` and must not be lost.
    assert_eq!(t.rate_limits["five_hour"].utilization, Some(0.05));
    assert_eq!(t.rate_limits["seven_day"].utilization, Some(0.93));
    t.begin_frame();
    assert_eq!(t.end_frame(), None, "idle frame: no splice");
}

#[test]
fn streaming_only_ever_splices_the_tail() {
    let evs = fixture("perm_allow");
    let (_, splices) = run(&evs);
    assert!(!splices.is_empty());
    // At most one splice per frame by construction; every splice replaces a contiguous tail slice of ≤ 2 rows.
    for s in &splices {
        assert!(s.old.len() <= 2 && s.new_count <= 2, "{s:?}");
    }
}

#[test]
fn tool_flow_with_permission() {
    let evs = fixture("perm_allow");
    let mut t = Transcript::new(None);
    let mut saw_pending = false;
    for e in &evs {
        t.begin_frame();
        t.apply(e);
        t.end_frame();
        if !t.permissions.is_empty() {
            saw_pending = true;
            let p = &t.permissions[0];
            assert_eq!(p.tool_name, "Write");
            let Item::Tool(ti) = t.items.iter().find(|i| matches!(i, Item::Tool(_))).unwrap() else { unreachable!() };
            assert_eq!(ti.status, ToolStatus::AwaitingPermission);
            assert!(ti.summary.ends_with("out.txt"), "{}", ti.summary);
            assert_eq!(ti.input.as_ref().unwrap()["content"], "x", "input parsed once at block stop");
        }
    }
    assert!(saw_pending);
    assert!(t.permissions.is_empty(), "cleared by the tool result");
    let Item::Tool(ti) = t.items.iter().find(|i| matches!(i, Item::Tool(_))).unwrap() else { unreachable!() };
    assert_eq!(ti.status, ToolStatus::Done);
    assert!(ti.result.as_deref().unwrap().contains("created"));
    assert_eq!(texts(&t).len(), 1, "the closing sentence");
}

#[test]
fn denied_tool_is_an_error_row() {
    let (t, _) = run(&fixture("perm_deny"));
    let tool = t.items.iter().find_map(|i| if let Item::Tool(x) = i { Some(x) } else { None }).unwrap();
    assert_eq!(tool.status, ToolStatus::Error);
}

#[test]
fn interrupt_leaves_a_notice_and_no_error() {
    let (t, _) = run(&fixture("interrupt"));
    assert!(t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s == "Interrupted")));
    assert!(!t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(_)))), "an interrupt is not an error");
    assert!(t.items.iter().all(|i| !matches!(i, Item::Text { streaming: true, .. })), "streaming flag cleared");
}

#[test]
fn many_deltas_in_one_frame_is_one_splice() {
    let evs = fixture("perm_allow");
    let mut t = Transcript::new(None);
    t.begin_frame();
    for e in &evs {
        t.apply(e);
    }
    let s = t.end_frame().unwrap();
    assert_eq!(s.old, 0..0);
    assert_eq!(s.new_count, t.items.len());
}

#[test]
fn process_exit_closes_everything() {
    let mut t = Transcript::new(None);
    let evs = fixture("perm_allow");
    // stop right after the permission request
    let cut = evs.iter().position(|e| matches!(e, SessionEvent::Proto(p) if matches!(p.event, ccx_proto::Event::ControlRequest(_)))).unwrap();
    for e in &evs[..=cut] {
        t.apply(e);
    }
    assert_eq!(t.permissions.len(), 1);
    t.apply(&SessionEvent::Exited { code: Some(1) });
    assert!(t.permissions.is_empty());
    assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Error(m))) if m.contains("code 1")));
    let Item::Tool(ti) = t.items.iter().find(|i| matches!(i, Item::Tool(_))).unwrap() else { unreachable!() };
    assert_eq!(ti.status, ToolStatus::Aborted);
}

#[test]
fn summaries() {
    use serde_json::json;
    assert_eq!(transcript::summarize("Bash", Some(&json!({"command":"ls -la\nsecond"}))), "ls -la");
    assert_eq!(transcript::summarize("Read", Some(&json!({"file_path":"C:\\a\\b.rs"}))), "C:\\a\\b.rs");
    assert_eq!(transcript::summarize("Whatever", Some(&json!({"n":1,"s":"hello"}))), "hello");
    assert!(transcript::summarize("Bash", Some(&json!({"command":"x".repeat(500)}))).chars().count() <= 120);
    assert_eq!(transcript::summarize("Bash", None), "");
}

#[test]
fn subagent_messages_are_shown_nested_and_do_not_corrupt_the_main_stream() {
    let line = |s: &str| SessionEvent::Proto(parse_line(s).unwrap().unwrap());
    let mut t = Transcript::new(None);
    // main assistant message starts streaming a text block at index 0
    t.apply(&line(r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1","model":"x"}},"parent_tool_use_id":null}"#));
    t.apply(&line(r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null}"#));
    t.apply(&line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"main "}},"parent_tool_use_id":null}"#));
    // sub-agent traffic arrives in between, with a clashing block index 0
    t.apply(&line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"SUB-DELTA"}},"parent_tool_use_id":"toolu_parent"}"#));
    t.apply(&line(r#"{"type":"assistant","message":{"id":"s1","model":"x","content":[{"type":"text","text":"sub says hi"},{"type":"tool_use","id":"toolu_sub","name":"Read","input":{"file_path":"a.rs"}}]},"parent_tool_use_id":"toolu_parent"}"#));
    t.apply(&line(r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_sub","content":"file body"}]},"parent_tool_use_id":"toolu_parent"}"#));
    t.apply(&line(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"continues"}},"parent_tool_use_id":null}"#));
    let main: String = match &t.items[0] {
        Item::Text { md, nested: false, .. } => format!("{:?}{:?}", md.committed(), md.tail()),
        _ => panic!(),
    };
    assert!(!main.contains("SUB-DELTA"), "sub-agent delta leaked into the main block");
    t.end_frame();
    let main = match &t.items[0] { Item::Text { md, .. } => format!("{:?}", md.tail()), _ => panic!() };
    assert!(main.contains("main continues"), "{main}");
    assert!(matches!(&t.items[1], Item::Text { nested: true, .. }));
    let Item::Tool(tool) = &t.items[2] else { panic!() };
    assert!(tool.nested && tool.status == ToolStatus::Done && tool.result.as_deref() == Some("file body"));
}

#[test]
fn generated_session_title_is_kept() {
    let line = |s: &str| SessionEvent::Proto(parse_line(s).unwrap().unwrap());
    let mut t = Transcript::new(None);
    assert_eq!(t.ai_title, None);
    t.apply(&line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"title-1","response":{"title":"Window title showing first prompt"}}}"#));
    assert_eq!(t.ai_title.as_deref(), Some("Window title showing first prompt"));
    // Other control responses leave it alone.
    t.apply(&line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"init-0","response":{"commands":[]}}}"#));
    assert_eq!(t.ai_title.as_deref(), Some("Window title showing first prompt"));
}

#[test]
fn remote_control_reply_bridge_state_and_exit() {
    let line = |s: &str| SessionEvent::Proto(parse_line(s).unwrap().unwrap());
    let mut t = Transcript::new(None);
    t.remote.requested("rc-1".into(), true);
    assert_eq!(t.remote.label(), "Connecting…");
    t.apply(&line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"rc-1","response":{"session_url":"https://claude.ai/code/session_x","environment_id":"e"}}}"#));
    assert_eq!(t.remote.url.as_deref(), Some("https://claude.ai/code/session_x"));
    assert!(t.remote.pending.is_none());
    t.apply(&line(r#"{"type":"system","subtype":"bridge_state","state":"failed","detail":"auth expired","session_id":"s"}"#));
    assert_eq!(t.remote.label(), "Failed");
    assert_eq!(t.remote.error.as_deref(), Some("auth expired"));
    t.apply(&line(r#"{"type":"system","subtype":"bridge_state","state":"connected","session_id":"s"}"#));
    assert_eq!(t.remote.label(), "Connected");
    assert!(t.remote.error.is_none());
    // The process going away drops the link but keeps the choice, so a respawn turns it back on.
    t.apply(&SessionEvent::Exited { code: Some(0) });
    assert!(t.remote.wanted && t.remote.url.is_none());
}

#[test]
fn remote_control_error_reply_turns_it_off() {
    let line = |s: &str| SessionEvent::Proto(parse_line(s).unwrap().unwrap());
    let mut t = Transcript::new(None);
    t.remote.requested("rc-2".into(), true);
    t.apply(&line(r#"{"type":"control_response","response":{"subtype":"error","request_id":"rc-2","error":"Remote Control is not available for this account"}}"#));
    assert!(!t.remote.wanted);
    assert_eq!(t.remote.label(), "Off");
    assert_eq!(t.remote.error.as_deref(), Some("Remote Control is not available for this account"));
}
