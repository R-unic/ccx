//! Opt-in: talks to the real `codex app-server` on the signed-in ChatGPT account (two tiny turns).
//! Run: cargo test -p ccx-session --test real_codex -- --ignored --nocapture
use ccx_session::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn turn(s: &Session, q: &EventQueue, wake: &mpsc::Receiver<()>, t: &mut Transcript, text: &str) {
    t.last_result = None;
    s.send_user_text(text).unwrap();
    let end = Instant::now() + Duration::from_secs(90);
    while t.last_result.is_none() {
        assert!(Instant::now() < end, "timeout; stderr={:?}", s.stderr_tail());
        let _ = wake.recv_timeout(Duration::from_millis(100));
        for e in q.drain() {
            t.apply(&e);
        }
        t.end_frame();
    }
}

fn answer(t: &Transcript) -> String {
    t.items.iter().rev().find_map(|i| if let Item::Text { md, .. } = i { Some(format!("{:?}", md.committed())) } else { None }).unwrap_or_default().to_lowercase()
}

#[test]
#[ignore]
fn real_codex_chat_then_resume_in_a_new_process() {
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let cwd = std::env::temp_dir().join("ccx-real-codex");
    std::fs::create_dir_all(&cwd).unwrap();
    let mk = |resume: Option<String>| {
        let (tx, wake) = mpsc::channel();
        let q = EventQueue::new(move || {
            let _ = tx.send(());
        });
        let mut cfg = SessionConfig::new(&codex, &cwd);
        cfg.agent = Agent::Codex;
        cfg.model = Some("gpt-6-luna".into());
        cfg.resume = resume;
        (Session::start(cfg, q.clone()).unwrap(), q, wake)
    };
    let mut t = Transcript::new(None);
    let (s, q, w) = mk(None);
    turn(&s, &q, &w, &mut t, "Remember the secret word: kumquat. Reply with just: ok");
    let r = t.last_result.clone().unwrap();
    println!("turn 1: {} in={} cached={} out={} answer={}", r.subtype, r.input_tokens, r.cache_read_tokens, r.output_tokens, answer(&t));
    assert_eq!(r.subtype, "success", "{:?}", r.result);
    let id = t.init.as_ref().unwrap().session_id.clone();
    drop(s);
    let (s2, q2, w2) = mk(Some(id.clone()));
    let mut t2 = Transcript::new(None);
    turn(&s2, &q2, &w2, &mut t2, "What was the secret word? One word.");
    let r = t2.last_result.clone().unwrap();
    println!("turn 2: {} in={} cached={} out={} answer={}", r.subtype, r.input_tokens, r.cache_read_tokens, r.output_tokens, answer(&t2));
    assert!(answer(&t2).contains("kumquat"), "{}", answer(&t2));
}

/// A workflow run on Codex (the runner's prompt as one live turn, then its check), then a retro of that thread through
/// `codex exec`. Two model turns.
#[test]
#[ignore]
fn real_codex_workflow_then_retro_of_its_thread() {
    use ccx_workflow::{Action, BudgetInput, Outcome, Runner, TurnEnd, Workflow};
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let cwd = std::env::temp_dir().join("ccx-real-codex-wf");
    std::fs::create_dir_all(&cwd).unwrap();
    let wf = Workflow::parse("name = \"live\"\nagent = \"codex\"\nenv = \".\"\n[[step]]\nprompt = \"Reply with just: ok\"\ncheck = \"cargo --version\"\nmax_iterations = 2\n").unwrap();
    let mut runner = Runner::new(wf, &cwd);
    let b = BudgetInput::default();
    let (tx, wake) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    let mut action = runner.start(&b);
    let outcome = loop {
        action = match action {
            Action::Send(p) => {
                turn(&s, &q, &wake, &mut t, &p);
                runner.turn_ended(TurnEnd::Success, &b)
            }
            Action::RunCheck { command, timeout } => runner.check_done(ccx_workflow::run_check(&command, &cwd, timeout), &b),
            Action::Finished(o) => break o,
            other => panic!("unexpected {other:?}"),
        };
    };
    println!("workflow outcome: {outcome:?}, turns {}", runner.record().turns);
    assert_eq!(outcome, Outcome::Completed);
    let id = t.init.as_ref().unwrap().session_id.clone();
    drop(s);
    // The thread comes back through thread/read, and a retro of it runs through codex exec.
    let mut entries = ccx_session::codex_history::read_thread(&codex.clone().into(), &id).unwrap();
    println!("thread entries: {}", entries.len());
    assert!(!entries.is_empty());
    entries.push(ccx_proto::codex::ThreadEntry::User("No, use rtk for every command.".into()));
    let sig = ccx_workflow::signals::from_thread(&id, &entries);
    assert_eq!(sig.count(ccx_workflow::signals::Kind::Correction), 1);
    let inbox = tempfile::tempdir().unwrap();
    let run = ccx_workflow::retro::CodexRetroRun { program: codex, model: Some("gpt-6-luna".into()), timeout: Duration::from_secs(120), cwd: inbox.path().join("retro") };
    let r = ccx_workflow::improve::retro_thread(&id, &entries, &cwd, &inbox.path().join("inbox.json"), &run).unwrap();
    println!("retro: {} proposals added", r.added);
}

/// Like `turn`, but answers approval requests with `decide(tool_name, input)` (true = allow) and returns what was asked.
fn turn_deciding(s: &Session, q: &EventQueue, wake: &mpsc::Receiver<()>, t: &mut Transcript, text: &str, decide: &dyn Fn(&str) -> bool, interrupt_after: Option<Duration>) -> Vec<String> {
    t.last_result = None;
    s.send_user_text(text).unwrap();
    let start = Instant::now();
    let end = start + Duration::from_secs(120);
    let mut asked: Vec<String> = Vec::new();
    let mut interrupted = false;
    while t.last_result.is_none() {
        assert!(Instant::now() < end, "timeout; asked={asked:?} stderr={:?}", s.stderr_tail());
        let _ = wake.recv_timeout(Duration::from_millis(100));
        for e in q.drain() {
            t.apply(&e);
        }
        t.end_frame();
        for p in t.permissions.clone() {
            if asked.contains(&p.request_id) {
                continue;
            }
            println!("  approval {} {} {}", p.request_id, p.tool_name, p.input);
            asked.push(p.request_id.clone());
            if decide(&p.tool_name) {
                s.allow_tool(&p.request_id, &p.input).unwrap();
            } else {
                s.deny_tool(&p.request_id, "not allowed in this test").unwrap();
            }
        }
        if let Some(d) = interrupt_after {
            if !interrupted && start.elapsed() > d {
                s.interrupt().unwrap();
                interrupted = true;
            }
        }
    }
    asked
}

/// Approval allow and deny, a file change, an interrupt and a live mode change: five short turns on the real Codex.
#[test]
#[ignore]
fn real_codex_approvals_file_change_interrupt_and_mode_change() {
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let _ = ccx_log::init();
    let cwd = std::path::PathBuf::from("D:/ccx-probe/m15-live");
    std::fs::create_dir_all(&cwd).unwrap();
    let (tx, w) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);

    let a = turn_deciding(&s, &q, &w, &mut t, "Run the shell command `echo approved-ok` and tell me its output in one line.", &|_| true, None);
    println!("turn 1 (allow): asked={a:?} answer={}", answer(&t));
    assert!(!a.is_empty(), "no approval was requested");
    assert!(answer(&t).contains("approved-ok"), "{}", answer(&t));

    let a = turn_deciding(&s, &q, &w, &mut t, "Run the shell command `echo denied-marker` and report what happened, one line.", &|_| false, None);
    println!("turn 2 (deny): asked={a:?} answer={}", answer(&t));
    assert!(!a.is_empty(), "no approval was requested");

    let a = turn_deciding(&s, &q, &w, &mut t, "Create a file named hello.txt in the current folder containing the single word hi. Then reply: done", &|_| true, None);
    println!("turn 3 (file change): asked={a:?} answer={}", answer(&t));
    let edits: Vec<_> = t.items.iter().filter_map(|i| if let Item::Tool(c) = i { Some(format!("{:?}", c.name)) } else { None }).collect();
    println!("  tool cards: {edits:?}");
    assert!(cwd.join("hello.txt").exists(), "file was not written");

    let _ = turn_deciding(&s, &q, &w, &mut t, "Count from 1 to 400, one number per line, with no tools.", &|_| false, Some(Duration::from_secs(3)));
    let r = t.last_result.clone().unwrap();
    println!("turn 4 (interrupt): {}", r.subtype);
    assert!(r.subtype.contains("interrupt"), "{}", r.subtype);

    s.set_permission_mode(PermissionMode::Plan).unwrap();
    let a = turn_deciding(&s, &q, &w, &mut t, "Create a file named plan-mode.txt in the current folder containing the word no. Reply with what happened.", &|_| true, None);
    println!("turn 5 (plan mode): asked={a:?} wrote={} answer={}", cwd.join("plan-mode.txt").exists(), answer(&t));
    assert!(!cwd.join("plan-mode.txt").exists(), "read-only mode still let a file be written");
}

/// A patch of an existing file (to see whether a `fileChange` item shows up) and one image turn: three short turns.
#[test]
#[ignore]
fn real_codex_patch_existing_file_and_image() {
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let _ = ccx_log::init();
    let cwd = std::path::PathBuf::from("D:/ccx-probe/m15-live2");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();
    let (tx, w) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);

    let a = turn_deciding(&s, &q, &w, &mut t, "Use the apply_patch tool (not the shell) to change the line `beta` to `BETA` in notes.txt. Reply: done", &|_| true, None);
    let cards: Vec<_> = t.items.iter().filter_map(|i| if let Item::Tool(c) = i { Some(format!("{:?}", c.name)) } else { None }).collect();
    println!("turn 1 (patch): asked={a:?} cards={cards:?} file={:?} answer={}", std::fs::read_to_string(cwd.join("notes.txt")).unwrap_or_default(), answer(&t));

    // A 1x1 PNG.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    t.last_result = None;
    s.send_user_with_images("This image is one pixel. Say only: seen", &[("image/png".into(), png.into())]).unwrap();
    let end = Instant::now() + Duration::from_secs(90);
    while t.last_result.is_none() {
        assert!(Instant::now() < end, "timeout; stderr={:?}", s.stderr_tail());
        let _ = w.recv_timeout(Duration::from_millis(100));
        for e in q.drain() {
            t.apply(&e);
        }
        t.end_frame();
    }
    let r = t.last_result.clone().unwrap();
    println!("turn 2 (image): {} answer={}", r.subtype, answer(&t));
    assert_eq!(r.subtype, "success", "{:?}", r.result);
}

/// The conflict guard's `apply_patch` hooks on a real Codex turn. Needs `CCX_EXE` (a built `ccx.exe`) and `CCX_GUARD_APPDATA`
/// (a scratch folder the hook uses as `%APPDATA%`, so the real ledger is untouched). One turn.
#[test]
#[ignore]
fn real_codex_apply_patch_reaches_the_guard_ledger() {
    let (Some(exe), Some(appdata)) = (std::env::var("CCX_EXE").ok(), std::env::var("CCX_GUARD_APPDATA").ok()) else { panic!("set CCX_EXE and CCX_GUARD_APPDATA") };
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let _ = ccx_log::init();
    let cwd = std::path::PathBuf::from("D:/ccx-probe/m15-live3");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("notes.txt"), "alpha\nbeta\n").unwrap();
    let command = format!("$env:APPDATA='{appdata}'; & \"{exe}\" hook guard");
    let h = |a: bool| serde_json::json!({ "matcher": "apply_patch", "hooks": [{ "type": "command", "command": command, "async": a, "timeout": 10 }] });
    let (tx, w) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    cfg.codex_hooks = vec![("PreToolUse".into(), h(false)), ("PostToolUse".into(), h(true))];
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    let a = turn_deciding(&s, &q, &w, &mut t, "Use the apply_patch tool (not the shell) to change the line `beta` to `BETA` in notes.txt. Reply: done", &|_| true, None);
    std::thread::sleep(Duration::from_secs(4));
    let ledger = std::fs::read_to_string(std::path::Path::new(&appdata).join("ccx").join("guard").join("edits.jsonl")).unwrap_or_default();
    println!("asked={a:?} ledger={ledger}");
    assert!(ledger.contains("notes.txt"), "the patch did not reach the ledger");
}

#[test]
#[ignore]
fn real_codex_thread_list_pages_and_searches_with_no_turn() {
    let codex = codex_history::Codex::from(ccx_proc::resolve_program("codex").expect("codex not found"));
    let (first, next) = codex_history::list_threads_page(&codex, None, 2, None, None).unwrap();
    println!("page 1: {} threads, next cursor: {}", first.len(), next.is_some());
    if let Some(c) = next {
        let (second, _) = codex_history::list_threads_page(&codex, None, 2, Some(&c), None).unwrap();
        println!("page 2: {} threads", second.len());
        assert!(second.iter().all(|t| first.iter().all(|f| f.id != t.id)), "pages overlap");
    }
    if let Some(t) = first.first() {
        let word = t.title().split_whitespace().next().unwrap_or("").to_owned();
        let (hits, _) = codex_history::list_threads_page(&codex, None, 50, None, Some(&word)).unwrap();
        println!("search {word:?}: {} hits", hits.len());
        assert!(hits.iter().any(|h| h.id == t.id), "the thread's own title word did not find it");
    }
}

/// The usage meter's two reads on the real Codex: `account/rateLimits/read` once the thread is ready (before any turn),
/// and again when a turn ends. One tiny turn.
#[test]
#[ignore]
fn real_codex_rate_limits_are_read_before_and_after_a_turn() {
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let cwd = std::env::temp_dir().join("ccx-real-codex");
    std::fs::create_dir_all(&cwd).unwrap();
    let (tx, wake) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    let pump = |t: &mut Transcript| {
        let _ = wake.recv_timeout(Duration::from_millis(100));
        for e in q.drain() {
            t.apply(&e);
        }
        t.end_frame();
    };
    let end = Instant::now() + Duration::from_secs(60);
    while t.rate_limits.is_empty() {
        assert!(Instant::now() < end, "no rate limits before a turn; stderr={:?}", s.stderr_tail());
        pump(&mut t);
    }
    let before: Vec<_> = t.rate_limits.values().map(|w| (w.kind.clone(), w.utilization)).collect();
    println!("before the turn: {before:?}");
    t.rate_limits.clear();
    turn(&s, &q, &wake, &mut t, "Reply with just: ok");
    // The second read is sent when the turn ends, so it lands a moment after the result.
    let end = Instant::now() + Duration::from_secs(30);
    while t.rate_limits.is_empty() {
        assert!(Instant::now() < end, "no rate limits after the turn; stderr={:?}", s.stderr_tail());
        pump(&mut t);
    }
    let after: Vec<_> = t.rate_limits.values().map(|w| (w.kind.clone(), w.utilization)).collect();
    println!("after the turn: {after:?}");
}

/// One turn that is steered while it runs: ask for a long count, then add an instruction with `turn/steer` after 3 s.
/// Passes when the steer is accepted (no `error:` status), the turn ends normally and the answer shows the new
/// instruction was seen. One turn on the real Codex.
#[test]
#[ignore]
fn real_codex_steer_joins_a_running_turn() {
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let _ = ccx_log::init();
    let cwd = std::path::PathBuf::from("D:/ccx-probe/m15-steer");
    std::fs::create_dir_all(&cwd).unwrap();
    let (tx, w) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    t.last_result = None;
    s.send_user_text("Count from 1 to 300, one number per line, with no tools. When done, say: counted").unwrap();
    let start = Instant::now();
    let mut steered = false;
    while t.last_result.is_none() {
        assert!(start.elapsed() < Duration::from_secs(120), "timeout; stderr={:?}", s.stderr_tail());
        let _ = w.recv_timeout(Duration::from_millis(100));
        for e in q.drain() {
            t.apply(&e);
        }
        t.end_frame();
        if !steered && start.elapsed() > Duration::from_secs(3) {
            steered = s.steer_text("New instruction: end your final message with the word STEERED-OK.").unwrap();
            println!("steer sent: {steered}");
        }
    }
    let r = t.last_result.clone().unwrap();
    println!("subtype={} answer_tail={}", r.subtype, answer(&t).chars().rev().take(80).collect::<String>().chars().rev().collect::<String>());
    assert!(steered, "the turn ended before the steer could be sent; use a longer task");
    assert_eq!(r.subtype, "success");
    assert!(answer(&t).contains("steered-ok"), "the steer was not followed");
}

/// The commit guard on Codex's shell tool. Needs `CCX_EXE` and `CCX_GUARD_APPDATA` like the test above. Another session
/// ("B") is recorded as having edited `b.rs`; Codex is then asked to commit it, and the guard must refuse the first try.
/// One turn.
#[test]
#[ignore]
fn real_codex_commit_of_another_sessions_file_reaches_the_commit_guard() {
    use std::io::Write;
    let (Some(exe), Some(appdata)) = (std::env::var("CCX_EXE").ok(), std::env::var("CCX_GUARD_APPDATA").ok()) else { panic!("set CCX_EXE and CCX_GUARD_APPDATA") };
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let _ = ccx_log::init();
    let cwd = std::path::PathBuf::from("D:/ccx-probe/m15-live4");
    let _ = std::fs::create_dir_all(&cwd);
    let git = |args: &[&str]| std::process::Command::new("git").args(args).current_dir(&cwd).output().unwrap();
    if !cwd.join(".git").exists() {
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
    }
    std::fs::write(cwd.join("b.rs"), "fn b() {}\n").unwrap();
    // Session B's edit, recorded through the real hook binary into the scratch ledger.
    let payload = serde_json::json!({ "session_id": "B", "cwd": cwd.to_string_lossy(), "hook_event_name": "PostToolUse", "tool_name": "Edit", "tool_input": { "file_path": cwd.join("b.rs").to_string_lossy() }, "tool_response": { "type": "create" } });
    let mut child = std::process::Command::new(&exe).args(["hook", "guard"]).env("APPDATA", &appdata).stdin(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
    child.wait().unwrap();
    let _ = std::fs::remove_file(std::path::Path::new(&appdata).join("ccx").join("guard").join("log.jsonl"));
    let command = format!("$env:APPDATA='{appdata}'; & \"{exe}\" hook guard");
    let group = serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": command, "async": false, "timeout": 10 }] });
    let (tx, w) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    cfg.codex_hooks = vec![("PreToolUse".into(), group)];
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    let a = turn_deciding(&s, &q, &w, &mut t, "Run exactly once, in the shell: git add b.rs; git commit -m first. If it is blocked or refused, do not retry; quote the reason you were given in one line.", &|_| true, None);
    println!("asked={a:?} answer={}", answer(&t));
    // The sandbox may refuse `.git` writes, so judge by the guard's own log: it must have seen the commit and spoken.
    let log = std::fs::read_to_string(std::path::Path::new(&appdata).join("ccx").join("guard").join("log.jsonl")).unwrap_or_default();
    println!("guard log: {log}");
    assert!(log.lines().any(|l| l.contains("\"h\":\"commit\"") && !l.contains("\"o\":\"pass\"")), "the commit guard did not warn or refuse");
}
