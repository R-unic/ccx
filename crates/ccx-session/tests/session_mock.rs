//! End-to-end: real child process (mock-claude), real pipes, real Job Object.
use ccx_proto::{ControlKind, Event};
use ccx_session::transcript::{codex_choice, suggestions_label};
use ccx_session::*;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Once};
use std::time::{Duration, Instant};

fn mock_exe() -> PathBuf {
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let st = std::process::Command::new(cargo).args(["build", "-p", "mock-claude"]).status().expect("cargo build mock-claude");
        assert!(st.success());
    });
    // Newer cargo puts test binaries under `build/<pkg>/<hash>/out`, older under `deps`, so search every ancestor.
    let name = format!("mock-claude{}", std::env::consts::EXE_SUFFIX);
    let start = std::env::current_exe().unwrap();
    let found = start.ancestors().skip(1).map(|d| d.join(&name)).find(|c| c.exists());
    found.unwrap_or_else(|| panic!("mock-claude not found above {}", start.display()))
}

struct Harness {
    s: Session,
    q: Arc<EventQueue>,
    wake: mpsc::Receiver<()>,
    t: Transcript,
}

fn start(scenario: &str, extra_env: &[(&str, &str)], tweak: impl FnOnce(&mut SessionConfig)) -> Harness {
    let (tx, wake) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(mock_exe(), std::env::temp_dir());
    cfg.env.push(("MOCK_CLAUDE_SCENARIO".into(), scenario.into()));
    for (k, v) in extra_env {
        cfg.env.push((k.into(), v.into()));
    }
    tweak(&mut cfg);
    let s = Session::start(cfg, q.clone()).unwrap();
    Harness { s, q, wake, t: Transcript::new(None) }
}

impl Harness {
    /// Drain frames until `pred` holds on the transcript or time runs out.
    fn until(&mut self, what: &str, mut pred: impl FnMut(&Transcript) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.t.begin_frame();
            for e in self.q.drain() {
                self.t.apply(&e);
            }
            self.t.end_frame();
            if pred(&self.t) {
                return;
            }
            assert!(Instant::now() < end, "timed out waiting for: {what}\nitems={} perms={:?}", self.t.items.len(), self.t.permissions);
            let _ = self.wake.recv_timeout(Duration::from_millis(50));
        }
    }
}

fn wait_dead(pids: &[u32]) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if pids.iter().all(|&p| !ccx_proc::is_alive(p)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

#[test]
fn simple_chat_round_trip_and_two_turns() {
    let mut h = start("simple", &[], |_| {});
    assert!(!h.s.is_busy());
    h.s.send_user_text("ping").unwrap();
    assert!(h.s.is_busy());
    h.until("first result", |t| t.last_result.is_some());
    assert!(!h.s.is_busy(), "busy clears on result");
    assert_eq!(h.t.init.as_ref().unwrap().permission_mode, "default");
    // second turn on the same process
    h.t.last_result = None;
    h.s.send_user_text("again").unwrap();
    h.until("second result", |t| t.last_result.is_some());
    assert_eq!(h.t.items.iter().filter(|i| matches!(i, Item::Text { .. })).count(), 2);
}

#[test]
fn initialize_returns_commands() {
    let mut h = start("simple", &[], |_| {});
    h.s.initialize().unwrap();
    h.until("commands", |t| !t.commands.is_empty());
    assert_eq!(h.t.commands, vec!["mock-skill"]);
}

#[test]
fn permission_allow_round_trip() {
    let mut h = start("perm_allow", &[], |_| {});
    h.s.send_user_text("write a file").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    assert!(h.s.is_busy(), "turn must stay open while a permission is pending");
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    h.s.allow_tool(&p.request_id, &p.input).unwrap();
    h.until("result", |t| t.last_result.is_some());
    let tool = h.t.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
    assert_eq!(tool.status, ToolStatus::Done);
}

#[test]
fn permission_deny_round_trip() {
    let mut h = start("perm_allow", &[], |_| {});
    h.s.send_user_text("write a file").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    h.s.deny_tool(&p.request_id, "User denied").unwrap();
    h.until("result", |t| t.last_result.is_some());
    let tool = h.t.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
    assert_eq!(tool.status, ToolStatus::Error, "a denied tool must never be reported as run");
}

#[test]
fn interrupt_mid_stream_keeps_the_process() {
    let mut h = start("interrupt,simple", &[], |_| {});
    h.s.send_user_text("write a long essay").unwrap();
    h.until("streaming started", |t| t.is_streaming());
    h.s.interrupt().unwrap();
    h.until("result after interrupt", |t| t.last_result.is_some());
    assert!(h.t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s == "Interrupted")));
    assert!(h.s.is_alive(), "interrupt must not end the session");
    // and the session still works afterwards
    h.t.last_result = None;
    h.s.send_user_text("ping").unwrap();
    h.until("next turn", |t| t.last_result.as_ref().is_some_and(|r| r.subtype == "success"));
}

/// V4.2: a Bash call that never ends stays Running (with its start time) until it is moved to the background, then
/// returns its tool result, the turn ends and the session stays alive.
#[test]
fn backgrounding_a_running_bash_call_returns_its_result_and_ends_the_turn() {
    let mut h = start("slow_bash", &[], |_| {});
    h.s.send_user_text("run a slow command").unwrap();
    h.until("the call is running", |t| t.items.iter().any(|i| matches!(i, Item::Tool(c) if c.name == "Bash" && c.status == ToolStatus::Running)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(h.t.last_result.is_none(), "the call must still be running, not finished by itself");
    let Some(Item::Tool(call)) = h.t.items.iter().find(|i| matches!(i, Item::Tool(_))) else { unreachable!() };
    assert!(call.started.elapsed() >= Duration::from_millis(250), "the row records when it started");
    let id = call.id.clone();
    h.s.background_tool(&id).unwrap();
    h.until("the turn ended", |t| t.last_result.is_some());
    let Some(Item::Tool(call)) = h.t.items.iter().find(|i| matches!(i, Item::Tool(_))) else { unreachable!() };
    assert_eq!(call.status, ToolStatus::Done);
    assert!(call.result.as_deref().is_some_and(|r| r.contains("backgrounded") && r.contains("mock-output.txt")), "{:?}", call.result);
    assert!(h.s.is_alive());
}

/// Stopping one background task takes only that one off the list; the CLI's refusal is shown.
#[test]
fn stopping_a_background_task_removes_it_and_a_refusal_shows() {
    let mut h = start("bg_task", &[], |_| {});
    h.s.send_user_text("start the servers").unwrap();
    h.until("both tasks listed", |t| t.last_result.is_some() && t.background.len() == 2);
    h.s.stop_task("mockbg1").unwrap();
    h.until("one task left", |t| t.background.len() == 1);
    assert_eq!(h.t.background[0].task_id, "mockbg2");
    h.s.stop_task("mockbg1").unwrap();
    h.until("the refusal", |t| t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(s)) if s.contains("No task found with ID: mockbg1"))));
    assert!(h.s.is_alive());
}

#[test]
fn stream_scenario_delivers_many_deltas_through_few_wakes() {
    let mut h = start("stream:600", &[], |_| {});
    h.s.send_user_text("go").unwrap();
    let mut frames = 0;
    let end = Instant::now() + Duration::from_secs(20);
    while h.t.last_result.is_none() {
        assert!(Instant::now() < end);
        let _ = h.wake.recv_timeout(Duration::from_millis(100));
        h.t.begin_frame();
        for e in h.q.drain() {
            h.t.apply(&e);
        }
        h.t.end_frame();
        frames += 1;
    }
    assert!(frames < 700, "frames={frames}");
    let Item::Text { md, .. } = h.t.items.iter().find(|i| matches!(i, Item::Text { .. })).unwrap() else { unreachable!() };
    assert!(md.committed().len() > 100);
}

#[test]
fn args_are_exactly_the_documented_invocation() {
    let log = std::env::temp_dir().join(format!("ccx-args-{}.log", std::process::id()));
    let mut h = start("simple", &[("MOCK_CLAUDE_ARGS_LOG", log.to_str().unwrap())], |c| {
        c.model = Some("haiku".into());
        c.permission_mode = PermissionMode::AcceptEdits;
        c.resume = Some("11111111-2222-3333-4444-555555555555".into());
    });
    h.s.send_user_text("x").unwrap();
    h.until("result", |t| t.last_result.is_some());
    let line = std::fs::read_to_string(&log).unwrap();
    let args: Vec<String> = serde_json::from_str(line.lines().next().unwrap()).unwrap();
    let s = args.join(" ");
    assert!(s.starts_with("-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio --permission-mode acceptEdits"), "{s}");
    assert!(s.contains("--model haiku") && s.contains("--resume 11111111-2222-3333-4444-555555555555"), "{s}");
    assert!(!s.contains("dangerously"), "{s}");
    // resumed session keeps its id
    assert_eq!(h.t.init.as_ref().unwrap().session_id, "11111111-2222-3333-4444-555555555555");
    std::fs::remove_file(log).ok();
}

/// An unread stderr pipe fills up and blocks Codex before it answers.
#[test]
fn a_chatty_codex_still_answers() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("mock-stderr"), "1000000").unwrap();
    let codex = codex_history::Codex { program: mock_exe(), home: Some(home.path().to_owned()) };
    assert!(!codex_history::list_threads(&codex, None, 10).unwrap().is_empty());
    codex_history::forget(&codex);
}

/// `mock-cswap`, built next to `mock-claude`.
fn mock_cswap() -> PathBuf {
    static BUILD: Once = Once::new();
    BUILD.call_once(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        assert!(std::process::Command::new(cargo).args(["build", "-p", "mock-cswap"]).status().expect("cargo build mock-cswap").success());
    });
    mock_exe().with_file_name(format!("mock-cswap{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn a_pinned_session_runs_its_turns_through_cswap_run() {
    let tag = format!("{}-pin", std::process::id());
    let (state, log) = (std::env::temp_dir().join(format!("ccx-cswap-{tag}.json")), log_path(&tag));
    let _ = std::fs::remove_file(&state);
    let cswap = mock_cswap();
    let mut h = start("simple", &[("MOCK_CSWAP_STATE", state.to_str().unwrap()), ("MOCK_CLAUDE_ARGS_LOG", log.to_str().unwrap())], |c| {
        c.pin = Some(Pin { cswap, account: 2 }); // the fixture's active account is #1
        c.model = Some("haiku".into());
    });
    h.s.send_user_text("x").unwrap();
    h.until("result", |t| t.last_result.is_some());
    let args: Vec<String> = serde_json::from_str(std::fs::read_to_string(&log).unwrap().lines().next().unwrap()).unwrap();
    assert!(args.join(" ").starts_with("-p --input-format stream-json"), "claude gets only its own arguments: {args:?}");
    assert!(h.s.stderr_tail().iter().any(|l| l.contains("Launching Account-2")), "cswap's notice goes to stderr, not the protocol");
    let pid = h.s.pid();
    let mut pids = ccx_proc::tree::descendants(pid);
    pids.push(pid);
    drop(h);
    assert!(wait_dead(&pids), "the wrapper and claude both end with the session");
    std::fs::remove_file(state).ok();
}

#[test]
fn a_pin_to_the_active_account_fails_with_cswaps_message() {
    let state = std::env::temp_dir().join(format!("ccx-cswap-{}-active.json", std::process::id()));
    let _ = std::fs::remove_file(&state);
    let cswap = mock_cswap();
    let mut h = start("simple", &[("MOCK_CSWAP_STATE", state.to_str().unwrap())], |c| c.pin = Some(Pin { cswap, account: 1 }));
    h.until("exit", |t| t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(_)))));
    assert!(h.s.stderr_tail().iter().any(|l| l.contains("require-session")), "{:?}", h.s.stderr_tail());
    std::fs::remove_file(state).ok();
}

#[test]
fn no_mode_can_skip_permissions() {
    for m in PermissionMode::ALL {
        let mut c = SessionConfig::new("claude", ".");
        c.permission_mode = m;
        let a: Vec<String> = c.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(!a.iter().any(|x| x.contains("dangerous") || x.contains("bypass")), "{a:?}");
        assert!(a.windows(2).any(|w| w[0] == "--permission-prompt-tool" && w[1] == "stdio"));
    }
    assert_eq!(SessionConfig::new("claude", ".").permission_mode, PermissionMode::Default, "default mode is `default`");
}

#[test]
fn crash_is_reported_and_busy_clears() {
    let mut h = start("simple", &[("MOCK_CLAUDE_EXIT_AFTER", "1")], |_| {});
    h.s.send_user_text("x").unwrap();
    h.until("exit notice", |t| t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(m)) if m.contains("code 3"))));
    assert!(!h.s.is_busy());
    assert!(!h.s.is_alive());
    assert!(h.s.send_user_text("more").is_err() || !h.s.is_alive());
}

#[test]
fn drop_leaves_no_orphan_processes() {
    let mut h = start("interrupt", &[], |_| {});
    h.s.send_user_text("long").unwrap();
    h.until("streaming", |t| t.is_streaming());
    let root = h.s.pid();
    let mut pids = ccx_proc::tree::descendants(root);
    pids.push(root);
    assert!(pids.iter().all(|&p| ccx_proc::is_alive(p)));
    drop(h);
    assert!(wait_dead(&pids), "orphans: {:?}", pids.iter().filter(|&&p| ccx_proc::is_alive(p)).collect::<Vec<_>>());
}

#[test]
fn shutdown_kills_a_session_that_is_waiting_on_a_permission() {
    let mut h = start("perm_allow", &[], |_| {});
    h.s.send_user_text("w").unwrap();
    h.until("permission", |t| !t.permissions.is_empty());
    let pid = h.s.pid();
    h.s.shutdown();
    assert!(wait_dead(&[pid]));
    h.until("exit event", |t| t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Error(_)))));
    let _ = (ControlKind::Other(String::new()), Event::MessageStop); // keep imports honest
}

// ---- M3: permission decisions, streamed tool input, deny-on-interrupt ---------------------------------------------

fn log_path(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("ccx-resp-{tag}-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

fn logged(p: &PathBuf) -> Vec<serde_json::Value> {
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn edit_tool(t: &Transcript) -> &ToolItem {
    t.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).expect("a tool row")
}

#[test]
fn edit_input_is_parsed_once_and_permission_carries_reason_and_safe_suggestions() {
    let log = log_path("edit");
    let mut h = start("perm_edit", &[("MOCK_CLAUDE_RESPONSES_LOG", log.to_str().unwrap())], |_| {});
    h.s.send_user_text("fix it").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    let t = edit_tool(&h.t);
    assert_eq!(t.status, ToolStatus::AwaitingPermission);
    assert!(t.input.as_ref().is_some_and(|i| i["file_path"] == "src/lib.rs"), "partial JSON must be assembled at block stop");
    assert_eq!(t.summary, "src/lib.rs");
    assert!(!t.expanded, "cards start collapsed");
    let p = &h.t.permissions[0];
    assert_eq!(p.decision_reason.as_deref(), Some("Edits need approval in this mode."));
    assert_eq!(p.suggestions.len(), 1, "the bypassPermissions suggestion must be dropped");
    assert_eq!(p.suggestions[0]["mode"], "acceptEdits");
    // allow once: no permission updates are sent
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    h.s.allow_tool(&p.request_id, &p.input).unwrap();
    h.until("result", |t| t.last_result.is_some());
    assert_eq!(edit_tool(&h.t).status, ToolStatus::Done);
    let sent = logged(&log);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["response"]["response"]["behavior"], "allow");
    assert!(sent[0]["response"]["response"].get("updatedPermissions").is_none());
    let _ = std::fs::remove_file(log);
}

#[test]
fn allow_for_session_forwards_only_the_safe_suggestion() {
    let log = log_path("sess");
    let mut h = start("perm_edit", &[("MOCK_CLAUDE_RESPONSES_LOG", log.to_str().unwrap())], |_| {});
    h.s.send_user_text("fix it").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    h.s.allow_tool_for_session(&p.request_id, &p.input, &p.suggestions).unwrap();
    h.until("result", |t| t.last_result.is_some());
    let sent = logged(&log);
    let up = &sent[0]["response"]["response"]["updatedPermissions"];
    assert_eq!(up.as_array().map(Vec::len), Some(1));
    assert_eq!(up[0]["mode"], "acceptEdits");
    assert!(!sent[0].to_string().contains("bypassPermissions"));
    let _ = std::fs::remove_file(log);
}

#[test]
fn deny_with_message_reaches_the_cli_and_marks_the_tool_failed() {
    let log = log_path("deny");
    let mut h = start("perm_edit", &[("MOCK_CLAUDE_RESPONSES_LOG", log.to_str().unwrap())], |_| {});
    h.s.send_user_text("fix it").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    h.s.deny_tool(&p.request_id, "use compute(a, b) instead").unwrap();
    h.until("result", |t| t.last_result.is_some());
    let t = edit_tool(&h.t);
    assert_eq!(t.status, ToolStatus::Error);
    assert_eq!(t.result.as_deref(), Some("use compute(a, b) instead"));
    let sent = logged(&log);
    assert_eq!(sent[0]["response"]["response"]["behavior"], "deny");
    assert_eq!(sent[0]["response"]["response"]["message"], "use compute(a, b) instead");
    let _ = std::fs::remove_file(log);
}

#[test]
fn interrupt_with_a_pending_permission_denies_it_and_the_tool_never_runs() {
    let log = log_path("int");
    let mut h = start("perm_edit,simple", &[("MOCK_CLAUDE_RESPONSES_LOG", log.to_str().unwrap())], |_| {});
    h.s.send_user_text("fix it").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    // what ChatView does on Stop: deny every pending card, then interrupt
    for p in h.t.take_all_permissions() {
        h.s.deny_tool(&p.request_id, "Interrupted by the user.").unwrap();
    }
    h.s.interrupt().unwrap();
    h.until("result", |t| t.last_result.is_some());
    assert!(h.t.permissions.is_empty());
    assert_ne!(edit_tool(&h.t).status, ToolStatus::Done);
    let sent = logged(&log);
    assert!(sent.iter().all(|m| m["response"]["response"]["behavior"] != "allow"), "{sent:?}");
    // the session is still usable for the next turn
    h.s.send_user_text("again").unwrap();
    h.until("second result", |t| t.last_result.as_ref().is_some_and(|r| r.num_turns >= 1) && !t.items.is_empty());
    let _ = std::fs::remove_file(log);
}

/// The app's checkpoint flow against a mock that really writes the file: snapshot before the allow, record after the
/// result, then undo from the card restores the original bytes.
#[test]
fn edit_then_undo_restores_the_file_on_disk() {
    use ccx_checkpoint::{edit_paths, Checkpoints};
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    let file = work.join("src/lib.rs");
    let original = "fn f() {\n    let value = compute(a, b);\n}\n";
    std::fs::write(&file, original).unwrap();
    let mut cp = Checkpoints::open(dir.path().join("cp")).unwrap();
    cp.begin("u1").unwrap();

    let mut h = start("perm_edit", &[("MOCK_CLAUDE_APPLY_EDITS", "1")], |c| c.cwd = work.clone());
    h.s.send_user_text("fix it").unwrap();
    h.until("permission request", |t| !t.permissions.is_empty());
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    // The mock resolves the relative path against its cwd; the app resolves it against `opts.cwd`: same folder.
    let paths = edit_paths(&p.tool_name, &p.input, &work);
    assert_eq!(paths, vec![file.clone()]);
    for q in &paths {
        cp.track(q).unwrap();
    }
    h.s.allow_tool(&p.request_id, &p.input).unwrap();
    h.until("result", |t| t.last_result.is_some());
    for q in &paths {
        cp.finish(q).unwrap();
    }
    let edited = std::fs::read_to_string(&file).unwrap();
    assert_ne!(edited, original, "the mock must have changed the file");

    let plan = cp.plan_undo("u1", None);
    assert_eq!((plan.changing(), plan.conflicts().len()), (1, 0));
    cp.apply(&plan, &Default::default());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
}

#[test]
fn detached_session_keeps_its_process_and_answers_after_adopt() {
    let mut h = start("simple", &[], |_| {});
    h.s.send_user_text("ping").unwrap();
    h.until("first result", |t| t.last_result.is_some());
    let pid = h.s.pid();

    let Harness { s, q, wake, mut t } = h;
    let d = s.detach().expect("alive");
    assert!(ccx_proc::is_alive(pid), "detach leaves the process running");
    let s = Session::adopt(d, q.clone()).unwrap();
    assert_eq!(s.pid(), pid);

    t.last_result = None;
    let mut h = Harness { s, q, wake, t };
    h.s.send_user_text("again").unwrap();
    h.until("second result", |t| t.last_result.is_some());
    h.s.shutdown();
    assert!(wait_dead(&[pid]), "the adopted session still owns the process");
}

#[test]
fn exported_session_survives_release_of_the_original_handles() {
    let h = start("simple", &[], |_| {});
    let pid = h.s.pid();
    let Harness { s, q, wake, t } = h;
    let d = s.detach().expect("alive");
    // Our own process stands in for the new build: the duplicated handles are what it would receive.
    // The pseudo-handle -1 means "this process".
    let exported = d.export(-1isize as std::os::windows::io::RawHandle).unwrap();
    let json = serde_json::to_string(&exported).unwrap();
    d.release();
    assert!(ccx_proc::is_alive(pid), "releasing does not kill");
    // SAFETY: exported to this process just above, imported once.
    let d = unsafe { Detached::import(serde_json::from_str(&json).unwrap()) };
    let mut h = Harness { s: Session::adopt(d, q.clone()).unwrap(), q, wake, t };
    h.s.send_user_text("ping").unwrap();
    h.until("result", |t| t.last_result.is_some());
    drop(h);
    assert!(wait_dead(&[pid]), "dropping the new owner kills the tree");
}

/// Every reply text block, as debug text, for `contains` checks.
fn dump(items: &[Item]) -> String {
    items.iter().filter_map(|i| if let Item::Text { md, .. } = i { Some(format!("{:?}{:?}", md.committed(), md.tail())) } else { None }).collect()
}

fn codex(extra_env: &[(&str, &str)]) -> Harness {
    start("simple", extra_env, |c| c.agent = Agent::Codex)
}

fn temp_log(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("ccx-codex-{name}-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&p);
    p
}

/// One turn, to its result.
fn turn(h: &mut Harness, text: &str) {
    h.t.last_result = None;
    h.s.send_user_text(text).unwrap();
    h.until(text, |t| t.last_result.is_some());
}

#[test]
fn codex_plan_mode_ends_in_a_plan_to_review() {
    let log = temp_log("plan");
    let mut h = codex(&[("MOCK_CLAUDE_TURNS_LOG", log.to_str().unwrap())]);
    turn(&mut h, "ping");
    assert!(logged(&log)[0].get("collaborationMode").is_none(), "nothing extra outside plan mode");
    h.s.set_permission_mode(PermissionMode::Plan).unwrap();
    turn(&mut h, "tidy the module");
    h.until("the plan", |t| !t.permissions.is_empty());
    let p = h.t.permissions[0].clone();
    assert!(p.is_offer() && p.tool_name == "ExitPlanMode");
    assert_eq!(p.input["plan"], "# The plan\n\n1. Change it");
    assert!(!h.s.is_busy(), "the turn is over: the plan waits for a person, not the agent");
    // The process may stop while the plan is read.
    h.t.process_stopped();
    assert_eq!(h.t.permissions, [p.clone()]);
    h.t.close_offers(Some(&p.request_id));
    assert!(h.t.permissions.is_empty());
    assert!(h.t.items.iter().any(|i| matches!(i, Item::Tool(t) if t.name == "ExitPlanMode" && t.status == ToolStatus::Done)));
    h.s.set_permission_mode(PermissionMode::Default).unwrap();
    turn(&mut h, "Implement the plan.");
    turn(&mut h, "ping");
    let modes: Vec<_> = logged(&log).iter().map(|t| t["collaborationMode"]["mode"].as_str().map(str::to_owned)).collect();
    assert_eq!(modes, [None, Some("plan".into()), Some("default".into()), None]);
    assert_eq!(logged(&log)[1]["collaborationMode"]["settings"]["model"], "gpt-mock", "plan mode names the model it runs on");
    drop(h);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn codex_questions_are_asked_with_the_question_card() {
    let mut h = codex(&[]);
    // Asked without waiting: the card comes at once, while the turn goes on.
    h.s.send_user_text("a question, then wait").unwrap();
    h.until("the question", |t| !t.permissions.is_empty());
    assert!(h.t.permissions[0].is_offer() && h.s.is_busy() && h.t.last_result.is_none());
    assert!(h.s.steer_text("Spaces").unwrap(), "the answer joins the turn");
    h.t.close_offers(None);
    h.until("result", |t| t.last_result.is_some());
    // Unanswered when the turn ends: the card stays for the next message.
    turn(&mut h, "a question please");
    h.until("the question", |t| !t.permissions.is_empty());
    let p = h.t.permissions[0].clone();
    assert!(p.is_offer() && p.tool_name == "AskUserQuestion");
    assert_eq!(p.input["questions"][0]["options"][1]["label"], "Spaces");
    h.t.close_offers(None);
    // Asked and waited for: the answer goes back into the turn.
    h.t.last_result = None;
    h.s.send_user_text("a form please").unwrap();
    h.until("the form", |t| !t.permissions.is_empty());
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    assert!(!p.is_offer() && h.s.is_busy());
    let mut input = p.input.clone();
    input["answers"] = serde_json::json!({"Tabs or spaces?": "Spaces"});
    h.s.allow_tool(&p.request_id, &input).unwrap();
    h.until("result", |t| t.last_result.is_some());
    assert!(dump(&h.t.items).contains("you picked Spaces"));
}

#[test]
fn codex_requests_nobody_can_answer_are_refused_so_the_turn_goes_on() {
    let mut h = codex(&[]);
    turn(&mut h, "an unknown request");
    assert!(dump(&h.t.items).contains("refused"));
}

#[test]
fn codex_checklists_and_limits_read_like_claudes() {
    let mut h = codex(&[]);
    turn(&mut h, "a checklist");
    let list = h.t.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
    assert_eq!((list.name.as_str(), list.status), ("TodoWrite", ToolStatus::Done));
    assert_eq!(list.input.as_ref().unwrap()["todos"][1]["status"], "in_progress");
    turn(&mut h, "hit the limit");
    assert!(h.t.limit_hit.is_some(), "a used-up plan gets the limit card, not a plain error");
    assert_eq!(h.t.rate_limits["five_hour"].utilization, Some(0.12));
}

#[test]
fn codex_slash_commands_compact_review_and_call_skills() {
    let (threads, turns) = (temp_log("threads"), temp_log("skill-turns"));
    let mut h = codex(&[("MOCK_CLAUDE_THREADS_LOG", threads.to_str().unwrap()), ("MOCK_CLAUDE_TURNS_LOG", turns.to_str().unwrap())]);
    h.until("the commands", |t| !t.commands.is_empty() && t.mcp_servers().iter().any(|m| m.name == "docs"));
    assert_eq!(h.t.commands, ["compact", "review", "audit"]);
    turn(&mut h, "ping");
    assert_eq!((h.t.context_tokens, h.t.context_window), (100, 1000), "known as soon as the turn ends");
    turn(&mut h, "/compact");
    assert_eq!(h.t.context_tokens, 30);
    assert!(h.t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(n)) if n.starts_with("Conversation compacted"))));
    turn(&mut h, "/review the parser");
    assert!(dump(&h.t.items).contains("No findings"));
    turn(&mut h, "/audit the docs");
    let t = logged(&turns);
    assert_eq!(t.len(), 2, "compacting and reviewing are requests of their own");
    assert_eq!(t[1]["input"], serde_json::json!([{"type": "skill", "name": "audit", "path": "C:/mock/skills/audit/SKILL.md"}, {"type": "text", "text": "$audit the docs"}]));
    let t = logged(&threads);
    assert_eq!(t.iter().map(|l| l["method"].as_str().unwrap()).collect::<Vec<_>>(), ["thread/start", "thread/compact/start", "review/start"]);
    assert_eq!(t[2]["params"]["target"]["instructions"], "the parser");
    drop(h);
    let _ = (std::fs::remove_file(&threads), std::fs::remove_file(&turns));
}

#[test]
fn codex_model_and_effort_change_without_a_restart() {
    let log = temp_log("model");
    let mut h = codex(&[("MOCK_CLAUDE_TURNS_LOG", log.to_str().unwrap())]);
    turn(&mut h, "ping");
    assert!(h.s.set_codex_model(Some("gpt-other"), Some("high")));
    turn(&mut h, "ping");
    turn(&mut h, "ping");
    let t = logged(&log);
    assert_eq!(t.iter().map(|t| (t["model"].as_str(), t["effort"].as_str())).collect::<Vec<_>>(), [(None, None), (Some("gpt-other"), Some("high")), (None, Some("high"))]);
    drop(h);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn codex_resume_and_copy_follow_the_current_settings() {
    let log = temp_log("resume");
    let open = |at: Option<&str>, model: Option<&str>| {
        start("simple", &[("MOCK_CLAUDE_THREADS_LOG", log.to_str().unwrap())], |c| {
            c.agent = Agent::Codex;
            c.resume = Some("old".into());
            c.resume_at = at.map(str::to_owned);
            c.model = model.map(str::to_owned);
            c.permission_mode = PermissionMode::AcceptEdits;
        })
    };
    let mut h = open(None, None);
    h.until("init", |t| t.init.is_some());
    assert_eq!(h.t.init.as_ref().unwrap().session_id, "old");
    drop(h);
    let mut h = open(Some("turn-2"), Some("gpt-picked"));
    h.until("init", |t| t.init.is_some());
    assert_eq!((h.t.init.as_ref().unwrap().session_id.as_str(), h.t.init.as_ref().unwrap().model.as_str()), ("old-copy", "gpt-picked"));
    drop(h);
    let l = logged(&log);
    assert_eq!((l[0]["method"].as_str(), l[0]["params"]["approvalPolicy"].as_str()), (Some("thread/resume"), Some("on-request")));
    assert!(l[0]["params"].get("model").is_none(), "a resumed thread keeps its own model");
    assert_eq!((l[1]["method"].as_str(), l[1]["params"]["lastTurnId"].as_str(), l[1]["params"]["model"].as_str()), (Some("thread/fork"), Some("turn-2"), Some("gpt-picked")));
    let _ = std::fs::remove_file(&log);
}

/// A repository with one commit, and the runner for git in it.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("CLAUDE.md"), "rules\n").unwrap();
    for a in [&["init", "-q"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"], &["add", "."], &["commit", "-qm", "start"]] {
        assert!(std::process::Command::new("git").args(a).current_dir(d.path()).status().unwrap().success());
    }
    d
}

/// A session started in a separate copy of `d` before it has a message, and where that copy will be.
fn early(d: &std::path::Path, notes: &std::path::Path) -> (Harness, PathBuf) {
    let h = start("simple", &[], |c| (c.worktree, c.cwd, c.early) = (true, d.to_owned(), early::Early::copy(d, notes)));
    h.s.initialize().unwrap();
    let Some(early::Early::Copy(c)) = &h.s.config.early else { panic!("no copy was planned") };
    let copy = c.path();
    (h, copy)
}

fn notes_in(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |d| d.count())
}

/// The note goes last, once the copy and its branch are gone.
fn assert_taken_away(d: &std::path::Path, notes: &std::path::Path, copy: &std::path::Path) {
    let end = Instant::now() + Duration::from_secs(20);
    while notes_in(notes) > 0 {
        assert!(Instant::now() < end, "the unused copy is still there");
        std::thread::sleep(Duration::from_millis(25));
    }
    let git = |args: &[&str]| String::from_utf8(std::process::Command::new("git").args(args).current_dir(d).output().unwrap().stdout).unwrap();
    assert!(!copy.exists());
    assert_eq!(git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(git(&["branch", "--list", "worktree-*"]), "");
}

#[test]
fn a_copy_made_ahead_of_a_message_that_never_comes_is_taken_away() {
    let (d, notes) = (repo(), tempfile::tempdir().unwrap());
    let (h, copy) = early(d.path(), notes.path());
    assert!(h.s.is_waiting_for_first_use() && !h.s.is_early_and_outdated());
    assert_eq!(notes_in(notes.path()), 1);
    drop(h); // most likely before the copy is there at all
    assert_taken_away(d.path(), notes.path(), &copy);

    // Handed to another build in between, it is still known to be unused.
    let (h, copy) = early(d.path(), notes.path());
    let Harness { s, q, .. } = h;
    let json = {
        let moving = s.detach().expect("alive");
        let json = serde_json::to_string(&moving.export(-1isize as std::os::windows::io::RawHandle).unwrap()).unwrap();
        moving.release();
        json
    };
    // SAFETY: exported to this process just above, imported once.
    let s = Session::adopt(unsafe { Detached::import(serde_json::from_str(&json).unwrap()) }, q).unwrap();
    assert!(s.is_waiting_for_first_use());
    s.initialize().unwrap();
    drop(s);
    assert_taken_away(d.path(), notes.path(), &copy);
}

#[test]
fn a_copy_made_ahead_of_a_message_stays_once_the_message_comes() {
    let (d, notes) = (repo(), tempfile::tempdir().unwrap());
    let (mut h, copy) = early(d.path(), notes.path());
    turn(&mut h, "ping");
    assert!(!h.s.is_waiting_for_first_use());
    assert_eq!(notes_in(notes.path()), 0);
    assert_eq!(std::path::Path::new(&h.t.init.as_ref().unwrap().cwd), copy);
    let pid = h.s.pid();
    drop(h);
    assert!(wait_dead(&[pid]));
    std::thread::sleep(Duration::from_millis(300)); // what would take it away runs after the kill
    assert!(copy.join("CLAUDE.md").exists());
}

#[test]
fn a_saved_session_opened_ahead_of_a_message_that_never_comes_keeps_its_time() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("old.jsonl");
    std::fs::write(&file, "{\"type\":\"user\"}\n").unwrap();
    let touch = |t| std::fs::OpenOptions::new().append(true).open(&file).unwrap().set_modified(t).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86_400);
    touch(old);
    let open = || {
        let h = start("simple", &[], |c| (c.resume, c.early) = (Some("old".into()), early::Early::reopened(file.clone())));
        // What the CLI adds while it starts.
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&file).unwrap(), b"{\"type\":\"custom-title\"}\n").unwrap();
        h.s.initialize().unwrap();
        h
    };
    let time = || std::fs::metadata(&file).unwrap().modified().unwrap();
    let time_is_old = || {
        let end = Instant::now() + Duration::from_secs(10);
        while time() != old {
            assert!(Instant::now() < end, "it still looks just used");
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let h = open();
    time_is_old();
    assert!(h.s.is_alive() && h.s.is_waiting_for_first_use() && !h.s.is_early_and_outdated());
    touch(std::time::SystemTime::now());
    drop(h);
    time_is_old();

    let mut h = open();
    turn(&mut h, "ping");
    touch(std::time::SystemTime::now());
    let pid = h.s.pid();
    drop(h);
    assert!(wait_dead(&[pid]));
    std::thread::sleep(Duration::from_millis(300));
    assert!(time() > old, "it was used");
}

#[test]
fn codex_separate_copy_starts_the_thread_in_a_new_worktree() {
    let (log, d) = (temp_log("copy"), repo());
    let mut h = start("simple", &[("MOCK_CLAUDE_THREADS_LOG", log.to_str().unwrap())], |c| {
        (c.agent, c.worktree, c.cwd) = (Agent::Codex, true, d.path().to_owned());
    });
    turn(&mut h, "ping"); // sent before the copy is there
    let at = std::path::PathBuf::from(&h.t.init.as_ref().unwrap().cwd);
    assert!(at.join("CLAUDE.md").exists() && at.parent().unwrap().ends_with(".claude/worktrees"), "{}", at.display());
    let l = logged(&log);
    assert_eq!((l[0]["method"].as_str(), l[0]["params"]["cwd"].as_str()), (Some("thread/start"), at.to_str()));
    assert_eq!(l[0]["params"]["config"]["project_doc_fallback_filenames"][0], "CLAUDE.md", "the copy has no AGENTS.md of its own");
    drop(h);
    // Reopened, the thread stays where it is; when its copy is gone it goes on in the session's folder.
    for moved in [false, true] {
        let _ = std::fs::remove_file(&log);
        let mut h = start("simple", &[("MOCK_CLAUDE_THREADS_LOG", log.to_str().unwrap())], |c| {
            (c.agent, c.worktree, c.moved, c.cwd, c.resume) = (Agent::Codex, !moved, moved, d.path().to_owned(), Some("old".into()));
        });
        turn(&mut h, "ping");
        let r = &logged(&log)[0];
        assert_eq!((r["method"].as_str(), r["params"]["cwd"].as_str()), (Some("thread/resume"), d.path().to_str().filter(|_| moved)));
    }
    let _ = std::fs::remove_file(&log);
}

#[test]
fn codex_separate_copy_that_cannot_be_made_ends_the_session_and_not_in_the_main_checkout() {
    let (log, d) = (temp_log("nocopy"), tempfile::tempdir().unwrap());
    let mut h = start("simple", &[("MOCK_CLAUDE_THREADS_LOG", log.to_str().unwrap())], |c| {
        (c.agent, c.worktree, c.cwd) = (Agent::Codex, true, d.path().to_owned());
    });
    h.s.send_user_text("ping").unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while h.s.is_alive() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!h.s.is_alive());
    h.until("the reason", |t| t.last_result.is_some());
    assert!(h.t.last_result.as_ref().unwrap().result.as_deref().unwrap().contains("Could not make a separate copy"));
    assert!(logged(&log).is_empty(), "no thread was started");
}

#[test]
fn codex_archive_waits_for_a_closing_session() {
    // The mock counts its refusals per process, so this also needs the kept server to outlive an error answer.
    let codex: codex_history::Codex = mock_exe().into();
    codex_history::archive(&codex, "closing-thread").unwrap();
}

#[test]
fn codex_thread_that_cannot_open_ends_the_turn_and_is_tried_again() {
    let log = temp_log("busy");
    let mut h = start("simple", &[("MOCK_CLAUDE_THREADS_LOG", log.to_str().unwrap())], |c| {
        c.agent = Agent::Codex;
        c.resume = Some("busy-thread".into());
    });
    for _ in 0..2 {
        turn(&mut h, "ping");
        let r = h.t.last_result.as_ref().unwrap();
        assert!(r.is_error && r.result.as_deref().unwrap().contains("active writer"));
        assert!(!h.s.is_busy() && h.s.is_alive());
    }
    drop(h);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn codex_session_moves_to_another_build_with_its_thread() {
    let mut h = codex(&[]);
    turn(&mut h, "ping");
    let pid = h.s.pid();
    let Harness { s, q, wake, t } = h;
    let d = s.detach().expect("alive");
    let json = serde_json::to_string(&d.export(-1isize as std::os::windows::io::RawHandle).unwrap()).unwrap();
    d.release();
    // SAFETY: exported to this process just above, imported once.
    let d = unsafe { Detached::import(serde_json::from_str(&json).unwrap()) };
    let mut h = Harness { s: Session::adopt(d, q.clone()).unwrap(), q, wake, t };
    turn(&mut h, "again");
    assert_eq!((h.s.pid(), h.t.last_result.as_ref().unwrap().session_id.as_str()), (pid, "mock-thread"));
}

#[test]
fn codex_handshake_then_two_turns() {
    let mut h = codex(&[]);
    // Sent before the thread exists: queued until `thread/start` is answered.
    h.s.send_user_text("ping").unwrap();
    assert!(h.s.is_busy());
    h.until("first result", |t| t.last_result.is_some());
    assert!(!h.s.is_busy());
    assert_eq!(h.t.init.as_ref().unwrap().session_id, "mock-thread");
    assert!(dump(&h.t.items).contains("pong"));
    let r = h.t.last_result.take().unwrap();
    assert_eq!((r.subtype.as_str(), r.input_tokens, r.cache_read_tokens, r.output_tokens), ("success", 60, 40, 5));
    // A second turn on the same process: usage is the change since the turn started.
    h.s.send_user_text("again").unwrap();
    h.until("second result", |t| t.last_result.is_some());
    let r = h.t.last_result.take().unwrap();
    assert_eq!((r.input_tokens, r.output_tokens), (60, 5));
    assert!(h.s.is_alive());
}

#[test]
fn codex_without_a_model_starts_on_the_logins_default() {
    // No model chosen: the session reads `model/list` first, so the user's config.toml cannot name one the login lacks.
    let mut h = codex(&[]);
    h.until("init", |t| t.init.is_some());
    assert_eq!(h.t.init.as_ref().unwrap().model, "gpt-mock");
    let models = ccx_session::codex_history::list_models(&mock_exe().into()).unwrap();
    assert_eq!((models.len(), models[0].id.as_str(), models[0].is_default), (1, "gpt-mock", true));
}

#[test]
fn codex_approval_decisions_reach_the_server() {
    let log = temp_log("approval");
    let mut h = codex(&[("MOCK_CLAUDE_RESPONSES_LOG", log.to_str().unwrap())]);
    h.s.send_user_text("approve this").unwrap();
    h.until("approval request", |t| !t.permissions.is_empty());
    assert!(h.s.is_busy(), "the turn stays open while an approval is pending");
    let p = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap();
    let pick = |scope: &str| std::slice::from_ref(codex_choice(&p.suggestions, scope).unwrap());
    assert_eq!((suggestions_label(pick("session")).as_str(), suggestions_label(pick("always")).as_str()), ("Allow for this session", "Always allow \u{201c}echo hi\u{201d}"));
    h.s.allow_tool_for_session(&p.request_id, &p.input, pick("session")).unwrap();
    h.until("result", |t| t.last_result.is_some());
    assert!(dump(&h.t.items).contains("approved"));
    h.t.last_result = None;
    h.s.send_user_text("approve it always").unwrap();
    h.until("second approval", |t| !t.permissions.is_empty());
    let id = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap().request_id;
    h.s.allow_tool_for_session(&id, &p.input, pick("always")).unwrap();
    h.until("second result", |t| t.last_result.is_some());
    h.t.last_result = None;
    h.s.send_user_text("approve that").unwrap();
    h.until("third approval", |t| !t.permissions.is_empty());
    let id = h.t.resolve_permission(&h.t.permissions[0].request_id.clone()).unwrap().request_id;
    h.s.deny_tool(&id, "no").unwrap();
    h.until("third result", |t| t.last_result.is_some());
    assert_eq!(h.t.last_result.as_ref().unwrap().subtype, "interrupted", "a declined command ends a Codex turn");
    assert!(h.t.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(n)) if n == "Interrupted")));
    let decisions: Vec<serde_json::Value> = logged(&log).into_iter().map(|l| l["result"]["decision"].clone()).collect();
    let rule = serde_json::json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["echo", "hi"]}});
    assert_eq!(decisions, [serde_json::json!("acceptForSession"), rule, serde_json::json!("decline")]);
    drop(h);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn codex_interrupt_ends_the_turn_and_keeps_the_process() {
    let mut h = codex(&[]);
    h.s.send_user_text("wait for me").unwrap();
    h.until("streaming", |t| dump(&t.items).contains("working"));
    h.s.interrupt().unwrap();
    h.until("result after interrupt", |t| t.last_result.is_some());
    assert_eq!(h.t.last_result.take().unwrap().subtype, "interrupted");
    assert!(!h.s.is_busy() && h.s.is_alive());
    h.s.send_user_text("ping").unwrap();
    h.until("a turn after it", |t| t.last_result.is_some());
}

#[test]
fn codex_steer_joins_the_running_turn_and_is_not_a_new_turn() {
    let mut h = codex(&[]);
    assert!(!h.s.steer_text("nothing is running").unwrap(), "no turn: the caller sends a normal turn");
    h.s.send_user_text("wait for me").unwrap();
    h.until("streaming", |t| dump(&t.items).contains("working"));
    assert!(h.s.steer_text("also say hi").unwrap());
    h.until("result", |t| t.last_result.is_some());
    assert_eq!(h.t.last_result.take().unwrap().subtype, "success");
    assert!(dump(&h.t.items).contains("steered") && !h.s.is_busy() && h.s.is_alive());
}

#[test]
fn codex_file_change_becomes_an_edit_card() {
    let mut h = codex(&[]);
    h.s.send_user_text("make a patch").unwrap();
    h.until("result", |t| t.last_result.is_some());
    let call = h.t.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).expect("an Edit card");
    assert_eq!(call.name, "Edit");
    assert_eq!(call.input.as_ref().unwrap()["file_path"], "src/a.rs");
    assert_eq!(call.status, ToolStatus::Done);
}

#[test]
fn codex_images_and_mode_changes_ride_the_next_turn() {
    let log = temp_log("turns");
    let mut h = codex(&[("MOCK_CLAUDE_TURNS_LOG", log.to_str().unwrap())]);
    h.s.send_user_with_images("look", &[("image/png".into(), "QUJD".into())]).unwrap();
    h.until("first result", |t| t.last_result.is_some());
    h.t.last_result = None;
    h.s.set_permission_mode(PermissionMode::Plan).unwrap();
    h.s.send_user_text("again").unwrap();
    h.until("second result", |t| t.last_result.is_some());
    h.t.last_result = None;
    h.s.send_user_text("third").unwrap();
    h.until("third result", |t| t.last_result.is_some());
    let turns: Vec<serde_json::Value> = std::fs::read_to_string(&log).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(turns[0]["input"][0], serde_json::json!({"type": "image", "url": "data:image/png;base64,QUJD"}));
    assert_eq!(turns[0]["input"][1]["text"], "look");
    assert!(turns[0].get("approvalPolicy").is_none(), "no override while the mode is unchanged");
    assert_eq!((turns[1]["approvalPolicy"].as_str(), turns[1]["sandboxPolicy"]["type"].as_str()), (Some("untrusted"), Some("readOnly")));
    assert!(turns[2].get("approvalPolicy").is_none(), "the override is sent once");
    drop(h);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn codex_claude_only_calls_are_harmless() {
    let mut h = codex(&[]);
    h.s.set_permission_mode(PermissionMode::Plan).unwrap();
    h.s.request_context_usage().unwrap();
    h.s.send_user_text("ping").unwrap();
    h.until("result", |t| t.last_result.is_some());
    assert!(h.t.items.iter().all(|i| !matches!(i, Item::Notice(Notice::Error(_)))), "errors shown");
}

#[test]
fn codex_saved_threads_are_listed_and_read_through_the_app_server() {
    use ccx_proto::codex::ThreadEntry;
    let mock = ccx_session::codex_history::Codex::from(mock_exe());
    let list = ccx_session::codex_history::list_threads(&mock, Some(std::path::Path::new("C:\\proj")), 10).unwrap();
    assert_eq!(list.len(), 1, "the sub-agent thread is left out");
    assert_eq!((list[0].id.as_str(), list[0].title().as_str(), list[0].cwd.as_str()), ("old-thread", "earlier question", "C:\\proj"));
    let entries = ccx_session::codex_history::read_thread(&mock, "old-thread").unwrap();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0], ThreadEntry::User("earlier question".into()));
    assert!(matches!(&entries[1], ThreadEntry::Tool { name, result: Some(r), .. } if name == "Bash" && r == "hi\n"));
    assert_eq!(entries[2], ThreadEntry::Assistant("earlier answer".into()));
    assert!(ccx_session::codex_history::list_threads(&"Z:\\no\\such\\codex.exe".into(), None, 1).is_err());
    // Paging and the server-side title search.
    let (first, next) = ccx_session::codex_history::list_threads_page(&mock, &[], 10, None, None).unwrap();
    assert_eq!((first.len(), next.as_deref()), (1, Some("page2")));
    let (second, end) = ccx_session::codex_history::list_threads_page(&mock, &[], 10, next.as_deref(), None).unwrap();
    assert_eq!((second[0].id.as_str(), end), ("older-thread", None));
    let (hits, _) = ccx_session::codex_history::list_threads_page(&mock, &[], 10, None, Some("nothing like it")).unwrap();
    assert!(hits.is_empty());
}
