use ccx_proto::*;
use std::path::PathBuf;

fn load(name: &str) -> Vec<Parsed> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude").join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| parse_line(l).unwrap_or_else(|e| panic!("{name}.jsonl line {}: {e}", i + 1)))
        .collect()
}

fn text_of(evs: &[Parsed]) -> String {
    evs.iter().filter_map(|p| if let Event::TextDelta { text, .. } = &p.event { Some(text.as_str()) } else { None }).collect()
}

fn result_of(evs: &[Parsed]) -> &TurnResult {
    evs.iter().rev().find_map(|p| if let Event::Result(r) = &p.event { Some(r) } else { None }).expect("no result")
}

#[test]
fn every_fixture_line_parses() {
    for name in ["simple", "perm_allow", "perm_deny", "interrupt", "resume"] {
        let evs = load(name);
        assert!(evs.len() > 5, "{name}");
        // Nothing in the recorded streams should fall through as an unknown *protocol* type.
        for p in &evs {
            if let Event::Other { kind } = &p.event {
                assert!(
                    kind.starts_with("system/") || kind.starts_with("stream/") || kind.starts_with("delta/"),
                    "{name}: unmodelled type {kind}"
                );
            }
        }
    }
}

/// What the self-audit would call new: no recorded run, of either agent, may hold it.
#[test]
fn every_unread_kind_in_the_recordings_is_ignored_on_purpose() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut unread = std::collections::BTreeSet::new();
    let mut files = 0;
    for agent in ["claude", "codex"] {
        for entry in std::fs::read_dir(root.join(agent)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            files += 1;
            let mut codex = codex::Translator::new();
            for line in std::fs::read_to_string(&path).unwrap().lines() {
                let events = if agent == "claude" {
                    parse_line(line).ok().flatten().into_iter().collect()
                } else {
                    // Codex recordings wrap each line with its direction; `exec` recordings are another protocol.
                    let Ok(record) = serde_json::from_str::<serde_json::Value>(line.trim_start_matches('\u{feff}')) else { continue };
                    if record["dir"] != "in" {
                        continue;
                    }
                    codex.feed(&record["msg"].to_string()).ok().flatten().map(|i| i.events).unwrap_or_default()
                };
                for p in events {
                    if let Event::Other { kind } = p.event {
                        if !ignored_on_purpose(&kind) {
                            unread.insert(kind);
                        }
                    }
                }
            }
        }
    }
    assert!(files > 10, "only {files} recordings found");
    assert!(unread.is_empty(), "read them or add them to IGNORED: {unread:?}");
}

#[test]
fn simple_turn() {
    let evs = load("simple");
    assert!(matches!(&evs[0].event, Event::Init(i) if i.model == "claude-haiku-5-5" && i.permission_mode == "default" && !i.session_id.is_empty()));
    // What the Settings > Plugins page lists.
    let Event::Init(i) = &evs[0].event else { unreachable!() };
    assert!(i.tools.iter().any(|t| t == "Bash"));
    assert!(i.mcp_servers.iter().any(|m| m.name == "claude.ai Gmail" && m.status == "pending" && m.source == "claudeai"));
    assert!(!i.plugins.is_empty() && i.plugins.iter().all(|p| !p.name.is_empty()));
    assert!(i.agents.iter().any(|a| a == "Explore"));
    assert!(!i.skills.is_empty() && !i.slash_commands.is_empty());
    assert_eq!((i.api_key_source.as_str(), i.analytics_disabled), ("none", Some(false)));
    assert_eq!(text_of(&evs), "pong");
    let r = result_of(&evs);
    assert_eq!(r.subtype, "success");
    assert!(!r.is_error);
    assert_eq!(r.result.as_deref(), Some("pong"));
    assert!(evs.iter().any(|p| matches!(&p.event, Event::RateLimit(r) if r.kind == "seven_day" && r.utilization.is_some())));
    assert!(evs.iter().any(|p| matches!(&p.event, Event::PostTurnSummary { category, .. } if category == "completed")));
}

#[test]
fn permission_allow_flow() {
    let evs = load("perm_allow");
    let req = evs
        .iter()
        .find_map(|p| match &p.event {
            Event::ControlRequest(ControlRequest { request_id, kind: ControlKind::CanUseTool(t) }) => Some((request_id, t)),
            _ => None,
        })
        .expect("can_use_tool");
    assert_eq!(req.1.tool_name, "Write");
    assert!(req.1.tool_use_id.starts_with("toolu_"));
    assert_eq!(req.1.input["content"], "x");
    assert!(!req.1.permission_suggestions.is_empty());
    // tool_use input streams as partial JSON and reassembles into the same object.
    let json: String = evs.iter().filter_map(|p| if let Event::InputJsonDelta { partial, .. } = &p.event { Some(partial.as_str()) } else { None }).collect();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v, req.1.input);
    // The tool result came back as a success and the model said something afterwards.
    let tr = evs.iter().find_map(|p| if let Event::User(u) = &p.event { u.tool_results.first() } else { None }).unwrap();
    assert!(!tr.is_error && tr.tool_use_id == req.1.tool_use_id);
    assert!(text_of(&evs).contains("out.txt"));
    // The first line of this fixture is the `initialize` response.
    assert!(matches!(&evs[0].event, Event::ControlResponse { request_id, success: true, .. } if request_id == "init1"));
    assert_eq!(result_of(&evs).subtype, "success");
}

#[test]
fn permission_deny_flow() {
    let evs = load("perm_deny");
    let tr = evs.iter().flat_map(|p| if let Event::User(u) = &p.event { u.tool_results.clone() } else { vec![] }).next().expect("tool_result");
    assert!(tr.is_error, "denied tool must come back as an error result");
    assert!(evs.iter().any(|p| matches!(&p.event, Event::ControlRequest(_))));
}

#[test]
fn interrupt_ends_turn_but_not_session() {
    let evs = load("interrupt");
    let r = result_of(&evs);
    assert_eq!(r.subtype, "error_during_execution");
    assert!(evs.iter().any(|p| matches!(&p.event, Event::ControlResponse { request_id, success: true, .. } if request_id == "int1")));
    assert!(evs.iter().any(|p| matches!(&p.event, Event::User(u) if u.text.iter().any(|t| t.contains("interrupted")))));
}

#[test]
fn bom_blank_and_garbage() {
    assert_eq!(parse_line("").unwrap(), None);
    assert_eq!(parse_line("  \r\n").unwrap(), None);
    let p = parse_line("\u{feff}{\"type\":\"system\",\"subtype\":\"status\",\"status\":\"requesting\"}").unwrap().unwrap();
    assert_eq!(p.event, Event::Status("requesting".into()));
    assert!(parse_line("not json").is_err());
    assert!(parse_line("[1,2]").is_err());
    assert!(parse_line("{\"x\":1}").is_err());
    // unknown future type is not an error
    assert!(matches!(parse_line("{\"type\":\"brand_new\"}").unwrap().unwrap().event, Event::Other { .. }));
}

#[test]
fn outgoing_lines_roundtrip() {
    let v: serde_json::Value = serde_json::from_str(&out::user_message("hi \"there\"\nline2")).unwrap();
    assert_eq!(v["message"]["content"][0]["text"], "hi \"there\"\nline2");
    assert!(!out::user_message("a\nb").contains('\n'), "must stay a single line");
    let allow = out::permission_allow("r1", &serde_json::json!({"a":1}));
    let v: serde_json::Value = serde_json::from_str(&allow).unwrap();
    assert_eq!(v["response"]["response"]["behavior"], "allow");
    assert_eq!(v["response"]["request_id"], "r1");
    let deny: serde_json::Value = serde_json::from_str(&out::permission_deny("r2", "no")).unwrap();
    assert_eq!(deny["response"]["response"]["message"], "no");
    // our own control lines parse as what they are (mock-claude relies on this shape)
    let p = parse_line(&out::interrupt("int1")).unwrap().unwrap();
    assert!(matches!(p.event, Event::ControlRequest(ControlRequest { kind: ControlKind::Other(ref s), .. }) if s == "interrupt"));
}

#[test]
fn resume_round_trip_fixture() {
    // Recorded from a real run: turn 2 of a session resumed with --resume. Same session id, earlier context remembered.
    let evs = load("resume");
    assert_eq!(text_of(&evs).trim().to_lowercase(), "pineapple");
    let init = evs.iter().find_map(|p| if let Event::Init(i) = &p.event { Some(i) } else { None }).unwrap();
    assert_eq!(init.session_id, "d427b5cf-1ea3-4b5a-8c35-88e621707ea2");
    assert_eq!(result_of(&evs).session_id, init.session_id);
}

#[test]
fn set_auto_mode_fixture() {
    // Recorded from CLI 2.1.336: spawned in `default`, switched live to `auto`; the next turn's init reports it.
    let evs = load("set_auto");
    assert!(evs.iter().any(|p| matches!(&p.event, Event::ControlResponse { request_id, success: true, .. } if request_id == "m1")));
    let init = evs.iter().find_map(|p| if let Event::Init(i) = &p.event { Some(i) } else { None }).unwrap();
    assert_eq!(init.permission_mode, "auto");
    assert_eq!(result_of(&evs).result.as_deref().map(|r| r.trim().to_lowercase().trim_end_matches('.').to_owned()).as_deref(), Some("ok"));
}

#[test]
fn set_options_fixture_and_builders() {
    let evs = load("set_options");
    let ok = |id: &str| evs.iter().any(|p| matches!(&p.event, Event::ControlResponse { request_id, success: true, .. } if request_id == id));
    assert!(ok("m1") && ok("s1"), "set_permission_mode and set_model must succeed");
    // the next turn ran with the new settings
    let init = evs.iter().find_map(|p| if let Event::Init(i) = &p.event { Some(i) } else { None }).unwrap();
    assert_eq!(init.permission_mode, "acceptEdits");
    assert_eq!(init.model, "claude-sonnet-5-5");
    let m: serde_json::Value = serde_json::from_str(&out::set_model("s1", "sonnet")).unwrap();
    assert_eq!(m["request"], serde_json::json!({"subtype":"set_model","model":"sonnet"}));
    let m: serde_json::Value = serde_json::from_str(&out::set_permission_mode("m1", "acceptEdits")).unwrap();
    assert_eq!(m["request"], serde_json::json!({"subtype":"set_permission_mode","mode":"acceptEdits"}));
}

#[test]
fn background_task_list_follows_the_task() {
    let evs = load("background_task");
    let lists: Vec<&Vec<BackgroundTask>> = evs.iter().filter_map(|p| if let Event::BackgroundTasks(t) = &p.event { Some(t) } else { None }).collect();
    assert_eq!(lists.len(), 2, "one list when the task starts, one (empty) when it ends");
    assert_eq!(lists[0].len(), 1);
    assert_eq!((lists[0][0].task_id.as_str(), lists[0][0].task_type.as_str()), ("b911i4y5s", "local_bash"));
    assert_eq!(lists[0][0].description, "Background sleep then echo marker");
    assert!(lists[1].is_empty());
    // The list change arrives after the turn's result: the task outlives the turn.
    let first_result = evs.iter().position(|p| matches!(p.event, Event::Result(_))).unwrap();
    let emptied = evs.iter().position(|p| matches!(&p.event, Event::BackgroundTasks(t) if t.is_empty())).unwrap();
    assert!(emptied > first_result);
}

#[test]
fn a_turn_woken_by_an_idle_notice_announces_itself_only_with_init() {
    let evs = load("idle_wake");
    let end = evs.iter().position(|p| matches!(p.event, Event::Result(_))).expect("the subscribing turn");
    assert!(matches!(evs[end + 1].event, Event::Init(_)));
    assert!(!evs.iter().any(|p| matches!(p.event, Event::Peer(_) | Event::CommandStarted)));
}

#[test]
fn a_message_from_another_session_is_a_peer_event_after_the_turn_starts() {
    let evs = load("peer_receive");
    let started = evs.iter().position(|p| p.event == Event::CommandStarted).expect("command started");
    let message = evs.iter().position(|p| matches!(p.event, Event::Peer(_))).expect("peer message");
    let reply = evs.iter().position(|p| matches!(p.event, Event::BlockStart { .. })).expect("reply");
    assert!(started < message && message < reply);
    let Event::Peer(peer::Inbound::Message { name, body, from }) = &evs[message].event else { panic!("not a message") };
    assert_eq!(name, "ccx-spike-replay-a");
    assert!(body.starts_with("ping from the spike") && !body.contains("cross-session-message"));
    assert!(from.starts_with("uds:"));
}

#[test]
fn a_held_message_carries_its_preview_then_reports_the_drop() {
    let holds: Vec<_> = load("peer_hold").into_iter().filter_map(|p| if let Event::PeerHold(h) = p.event { Some(h) } else { None }).collect();
    assert_eq!(holds.len(), 2);
    assert_eq!((holds[0].state, holds[0].cause.as_str(), holds[0].can_deliver), (peer::HoldState::Held, "explicit-setting", false));
    assert_eq!(holds[0].from_name, "ccx-demo");
    assert!(holds[0].whole && holds[0].preview.starts_with("Hold test") && !holds[0].hold_id.is_empty());
    assert_eq!((holds[1].state, holds[1].outcome.as_str(), &holds[1].hold_id), (peer::HoldState::Dropped, "denied", &holds[0].hold_id));
}
