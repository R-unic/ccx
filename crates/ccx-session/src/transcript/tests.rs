use super::*;
use serde_json::json;

fn feed(t: &mut Transcript, line: &str) {
    let p = ccx_proto::parse_line(line).unwrap().unwrap();
    t.apply(&SessionEvent::Proto(p));
}

#[test]
fn an_auto_compact_leaves_a_visible_notice() {
    let mut t = Transcript::new(None);
    feed(&mut t, r#"{"type":"system","subtype":"status","status":"compacting"}"#);
    assert_eq!(t.status, "compacting");
    feed(&mut t, r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":167000}}"#);
    assert!(t.status.is_empty());
    assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Info(s))) if s.contains("auto-compacted") && s.contains("167k")));
}

#[test]
fn background_output_path_is_read_from_the_tool_result() {
    let t = r"Command running in background with ID: b911i4y5s. Output is being written to: C:\Temp\claude\x\tasks\b911i4y5s.output. You will be notified when it completes.";
    assert_eq!(background_output(t), Some(("b911i4y5s".into(), r"C:\Temp\claude\x\tasks\b911i4y5s.output".into())));
    assert_eq!(background_output("plain output"), None);
}

#[test]
fn background_tasks_outlive_the_turn_and_end_with_the_process() {
    let mut t = Transcript::new(None);
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","run_id":"r","task_type":"local_bash","description":"Dev server"}]}"#);
    feed(&mut t, r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#);
    assert_eq!(t.background.len(), 1, "a turn ending does not end its background tasks");
    assert_eq!(t.background[0].description, "Dev server");
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#);
    assert!(t.background.is_empty());
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b2","task_type":"local_agent","description":"x"}]}"#);
    t.apply(&SessionEvent::Exited { code: None });
    assert!(t.background.is_empty(), "killing the process kills its tasks");
}

#[test]
fn a_task_that_just_ended_still_counts_as_background_busy_until_its_notification_turn_can_start() {
    let mut t = Transcript::new(None);
    assert!(!t.background_busy());
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"cargo test"}]}"#);
    assert!(t.background_busy());
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#);
    assert!(t.background.is_empty());
    assert!(t.background_busy(), "the CLI has not started the notification turn yet: restarting now would lose it");
    t.background_ended = std::time::Instant::now().checked_sub(BACKGROUND_SETTLE + std::time::Duration::from_secs(1));
    assert!(!t.background_busy(), "settled: nothing is coming");
    // An empty list when nothing ran is not an end.
    let mut idle = Transcript::new(None);
    feed(&mut idle, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#);
    assert!(!idle.background_busy());
}

#[test]
fn a_background_task_keeps_its_start_time_while_it_is_listed() {
    let mut t = Transcript::new(None);
    let one = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"a"}]}"#;
    feed(&mut t, one);
    let started = std::time::SystemTime::UNIX_EPOCH;
    assert!(t.background_since["b1"] > started);
    t.background_since.insert("b1".into(), started);
    feed(&mut t, one);
    assert_eq!(t.background_since["b1"], started, "a repeated list does not restart the clock");
    let mut next = Transcript::new(None);
    next.restore(t.carry());
    assert_eq!(next.background_since["b1"], started, "the start travels with the process");
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#);
    assert!(t.background_since.is_empty());
}

#[test]
fn a_task_read_from_the_history_file_is_dropped_once_nothing_writes_its_output() {
    let mut t = Transcript::new(None);
    for id in ["b1", "b2"] {
        t.background.push(BackgroundTask { task_id: id.into(), task_type: "local_bash".into(), description: id.into() });
        t.background_from_file.insert(id.into());
        t.task_outputs.insert(id.into(), format!("{id}.output"));
    }
    assert!(!t.drop_ended_file_tasks(|_| true));
    assert!(t.drop_ended_file_tasks(|path| path == "b2.output"));
    assert_eq!(t.background.iter().map(|t| t.task_id.as_str()).collect::<Vec<_>>(), ["b2"]);
    assert!(t.background_ended.is_none(), "no notification turn follows, so nothing to settle");
    // A list from the process is its own: the files are no longer consulted.
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b3","task_type":"local_agent","description":"x"}]}"#);
    assert!(!t.drop_ended_file_tasks(|_| false));
    assert_eq!(t.background.len(), 1);
}

#[test]
fn background_tasks_listed_under_a_sub_agent_still_count() {
    let mut t = Transcript::new(None);
    feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","parent_tool_use_id":"toolu_1","tasks":[{"task_id":"b1","task_type":"local_bash","description":"Dev server"}]}"#);
    assert_eq!(t.background.len(), 1);
}

#[test]
fn an_error_result_repeating_the_streamed_reply_is_not_shown_twice() {
    let mut t = Transcript::new(None);
    t.push_user("hi");
    feed(&mut t, r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#);
    feed(&mut t, r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"All done."}}}"#);
    feed(&mut t, r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#);
    feed(&mut t, r#"{"type":"result","subtype":"success","is_error":true,"result":"All done.","terminal_reason":"api_error","api_error_status":529,"session_id":"s"}"#);
    assert!(!t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(_)))));
    assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Info(s))) if s.contains("terminal_reason=api_error, api_error_status=529") && !s.contains("All done")));

    // A different error text is still shown as an error.
    feed(&mut t, r#"{"type":"result","subtype":"success","is_error":true,"result":"API Error: 500","session_id":"s"}"#);
    assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Error(s))) if s == "API Error: 500"));
}

#[test]
fn a_rejected_window_marks_the_turn_as_limited() {
    let mut t = Transcript::new(None);
    t.push_user("hi");
    feed(&mut t, r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","utilization":1.0,"resetsAt":1800000000,"unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":1800000000,"status":"rejected"},"seven_day":{"utilization":0.4,"resetsAt":1900000000,"status":"allowed"}}}}"#);
    feed(&mut t, r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your session limit · resets 3pm (Europe/London)","session_id":"s"}"#);
    let l = t.limit_hit.clone().expect("limit");
    assert_eq!((l.kind.as_str(), l.resets_at, l.label().as_str()), ("five_hour", Some(1_800_000_000), "5-hour limit"));
    assert!(l.message.starts_with("You've hit your session limit"));
    t.push_user("Continue");
    assert!(t.limit_hit.is_none());
}

#[test]
fn a_wrap_up_past_the_limit_is_marked_once_and_cleared() {
    let mut t = Transcript::new(None);
    t.push_user("hi");
    let grace = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour","resetsAt":4000000000,"rateLimitGraceActive":true,"unifiedWindows":{"five_hour":{"utilization":1.02,"resetsAt":4000000000,"status":"rejected"},"seven_day":{"utilization":0.4,"resetsAt":4100000000,"status":"allowed"}}}}"#;
    feed(&mut t, grace);
    feed(&mut t, grace);
    assert_eq!(t.grace, Some(Grace { kind: "five_hour".into(), resets_at: Some(4_000_000_000), credits: false }));
    let marks = t.items.iter().filter(|i| matches!(i, Item::Notice(Notice::Warn(s)) if s.contains("5-hour limit") && s.contains("wrapping up"))).count();
    assert_eq!(marks, 1, "repeated events add one row");
    feed(&mut t, r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#);
    assert!(t.grace.is_some(), "the window is still used up");
    assert!(t.limit_hit.as_ref().is_some_and(|l| l.wrapped_up && l.resets_at == Some(4_000_000_000)), "work waits for the reset");
    t.process_stopped();
    assert!(t.grace.is_some(), "an idle exit does not give the usage back");
    feed(&mut t, r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.01,"resetsAt":4100000000}}"#);
    assert_eq!(t.grace, None);
}

#[test]
fn a_wrap_up_with_usage_credits_says_so() {
    let mut t = Transcript::new(None);
    feed(&mut t, r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","resetsAt":4000000000,"overageStatus":"allowed","rateLimitGraceActive":true}}"#);
    assert!(t.grace.as_ref().is_some_and(|g| g.credits && g.kind == "seven_day" && g.resets_at == Some(4_000_000_000)));
    assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Warn(s))) if s.contains("weekly limit") && s.contains("usage credits")));
    feed(&mut t, r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#);
    assert!(t.limit_hit.is_none(), "credits carry on, so nothing waits");
}

#[test]
fn a_wrap_up_stops_nothing_once_the_window_has_reset() {
    let g = |resets_at| Grace { kind: "five_hour".into(), resets_at, credits: false };
    assert!(g(Some(100)).stop(99).is_some());
    assert!(g(Some(100)).stop(100).is_none());
    assert!(g(None).stop(100).is_some(), "an unknown reset still holds");
}

#[test]
fn a_dead_login_is_read_from_the_cli_text_or_a_401() {
    let r = TurnResult { is_error: true, result: Some("Failed to authenticate: OAuth session expired and could not be refreshed".into()), ..Default::default() };
    assert!(auth_failure(&r));
    assert!(!auth_failure(&TurnResult { is_error: false, ..r.clone() }), "a reply that quotes the words is not one");
    assert!(auth_failure(&TurnResult { is_error: true, error_detail: Some("api_error_status=401".into()), ..Default::default() }));
    assert!(!auth_failure(&TurnResult { is_error: true, result: Some("API Error: 500".into()), ..Default::default() }));
}

#[test]
fn limit_text_alone_is_enough_and_other_errors_are_not_limits() {
    let r = |text: &str| TurnResult { is_error: true, result: Some(text.into()), ..Default::default() };
    let none = HashMap::new();
    let l = limit_failure(&r("Claude AI usage limit reached|1733432400"), None, &none).unwrap();
    assert_eq!((l.resets_at, l.message.as_str()), (Some(1_733_432_400), "Claude AI usage limit reached"));
    assert!(limit_failure(&r("API Error: 500 Internal Server Error"), None, &none).is_none());
    let ok = TurnResult { is_error: false, ..Default::default() };
    assert!(limit_failure(&ok, None, &none).is_none());
    assert_eq!(LimitHit { kind: "seven_day_opus".into(), resets_at: None, message: String::new(), wrapped_up: false }.label(), "weekly Opus limit");
}

#[test]
fn truncate_drops_rows_and_reports_one_splice() {
    let mut t = Transcript::new(None);
    t.begin_frame();
    t.push_user("one");
    t.push_history_text("reply one");
    t.push_user("two");
    t.push_history_text("reply two");
    assert_eq!(t.end_frame(), Some(Splice { old: 0..0, new_count: 4 }));
    t.begin_frame();
    t.truncate_items(2);
    assert_eq!(t.items.len(), 2);
    assert_eq!(t.end_frame(), Some(Splice { old: 2..4, new_count: 0 }));
    t.begin_frame();
    t.push_user("two, edited");
    assert_eq!(t.end_frame(), Some(Splice { old: 2..2, new_count: 1 }));
}

#[test]
fn bypass_suggestions_are_never_usable() {
    let raw = vec![json!({"type":"setMode","mode":"bypassPermissions"}), json!({"type":"setMode","mode":"acceptEdits"})];
    let u = usable_suggestions(&raw);
    assert_eq!(u, vec![json!({"type":"setMode","mode":"acceptEdits"})]);
    assert_eq!(suggestion_mode(&u[0]), Some("acceptEdits"));
    assert_eq!(suggestion_mode(&json!({"type":"addRules"})), None);
}

#[test]
fn labels_say_exactly_what_will_change() {
    assert_eq!(suggestions_label(&[]), "Allow for this session");
    assert_eq!(suggestions_label(&[json!({"type":"setMode","mode":"acceptEdits"})]), "Allow for this session: accept edits");
    let rules = json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"},{"toolName":"Read"}]});
    assert_eq!(suggestions_label(&[rules]), "Allow for this session: Bash(npm test:*), Read");
    assert_eq!(suggestions_label(&[json!({"type":"addDirectories","directories":["a","b"]})]), "Allow for this session: 2 folders");
}

#[test]
fn speed_is_kept_per_mode_and_skips_short_or_failed_turns() {
    let turn = |out, api_ms, fast: Option<&str>, err| TurnResult { output_tokens: out, api_ms, fast_mode_state: fast.map(Into::into), is_error: err, ..Default::default() };
    let mut s = Speed::default();
    s.record(&turn(50, 1000, None, false)); // too short
    s.record(&turn(500, 10_000, Some("off"), false));
    s.record(&turn(500, 5_000, Some("on"), false));
    s.record(&turn(500, 0, Some("on"), false)); // no API time reported
    s.record(&turn(500, 1000, None, true)); // failed
    assert_eq!((s.standard, s.fast), (Some(50.0), Some(100.0)));
    s.record(&turn(1000, 10_000, Some("off"), false)); // 100 tok/s: 0.6 * 50 + 0.4 * 100
    assert!((s.standard.unwrap() - 70.0).abs() < 1e-9);
}

#[test]
fn mcp_status_replaces_the_init_list_and_a_refused_toggle_is_shown() {
    let mut t = Transcript::new(None);
    feed(&mut t, r#"{"type":"system","subtype":"init","session_id":"s","mcp_servers":[{"name":"dummy","status":"pending"}]}"#);
    assert_eq!(t.mcp_servers()[0].status, "pending");
    for line in include_str!("../../../../fixtures/mcp_toggle.jsonl").lines() {
        feed(&mut t, line);
    }
    assert_eq!((t.mcp_servers()[0].name.as_str(), t.mcp_servers()[0].status.as_str()), ("dummy", "disabled"));
    assert!(matches!(t.items.last(), Some(Item::Notice(Notice::Error(s))) if s.contains("Server not found: nosuch")));
}

#[test]
fn a_classifier_denial_is_told_apart_from_other_errors() {
    let mut t = Transcript::new(None);
    let denied = "Error: Permission for this action was denied by the Claude Code auto mode classifier. Reason: [x].";
    let none = "The server-side auto mode classifier gave no verdict for Bash: a hook changed this call's input.";
    t.push_history_tool("a", "Bash", json!({"command":"python x.py"}), Some(denied.into()), true);
    t.push_history_tool("b", "Bash", json!({"command":"ls"}), Some(none.into()), true);
    t.push_history_tool("c", "Bash", json!({"command":"ls"}), Some(denied.into()), false);
    let flags: Vec<bool> = t.items.iter().filter_map(|i| if let Item::Tool(x) = i { Some(x.denied_by_classifier()) } else { None }).collect();
    assert_eq!(flags, [true, false, false]);
}

#[test]
fn a_thinking_row_remembers_how_long_its_block_was_open() {
    let mut t = Transcript::new(None);
    feed(&mut t, r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}}"#);
    assert!(t.think_secs.is_empty(), "still open");
    std::thread::sleep(std::time::Duration::from_millis(30));
    feed(&mut t, r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#);
    let ix = t.items.iter().position(|i| matches!(i, Item::Thinking { .. })).unwrap();
    assert!(t.think_secs[&ix] >= 0.02, "{:?}", t.think_secs);
    t.truncate_items(ix);
    assert!(t.think_secs.is_empty(), "a trimmed row takes its time with it");
}
