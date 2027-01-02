//! The real `claude` against a stand-in for the model API in this process: no account, no tokens, and nothing leaves the
//! machine. Opt-in, as it needs the CLI installed. Worth running after a CLI update, since ccx relies on what it checks.
//! Run: cargo test -p ccx-session --test real_claude_offline -- --ignored --nocapture
use ccx_proto::Event;
use ccx_session::early::Early;
use ccx_session::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Says "ok" to every request.
struct Api {
    url: String,
    /// When each request of a conversation came in (the CLI's own small ones, such as for a title, have few tools).
    asked: Arc<Mutex<Vec<Instant>>>,
}

fn api() -> Api {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (url, asked) = (format!("http://{}", listener.local_addr().unwrap()), Arc::<Mutex<Vec<Instant>>>::default());
    let seen = asked.clone();
    std::thread::spawn(move || {
        for c in listener.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || reply(c, &seen));
        }
    });
    Api { url, asked }
}

fn reply(c: TcpStream, seen: &Mutex<Vec<Instant>>) -> std::io::Result<()> {
    let mut r = BufReader::new(c);
    let (mut first, mut len) = (String::new(), 0);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((_, v)) = line.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            len = v.trim().parse().unwrap_or(0);
        }
        if first.is_empty() {
            first = line;
        }
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let message = |content: Value, stop: Value| json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": body["model"], "content": content, "stop_reason": stop, "stop_sequence": null, "usage": { "input_tokens": 10, "output_tokens": 5 } });
    let (status, kind, out) = if first.starts_with("HEAD") {
        ("200 OK", "application/json", String::new())
    } else if !first.starts_with("POST /v1/messages") {
        ("404 Not Found", "application/json", "{}".to_owned())
    } else if first.contains("count_tokens") {
        ("200 OK", "application/json", json!({ "input_tokens": 10 }).to_string())
    } else {
        if body["tools"].as_array().is_some_and(|t| t.len() > 3) {
            seen.lock().unwrap().push(Instant::now());
        }
        if body["stream"] == true {
            let events = [
                json!({ "type": "message_start", "message": message(json!([]), Value::Null) }),
                json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
                json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "ok" } }),
                json!({ "type": "content_block_stop", "index": 0 }),
                json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn", "stop_sequence": null }, "usage": { "output_tokens": 5 } }),
                json!({ "type": "message_stop" }),
            ];
            let text = events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap_or(""))).collect();
            ("200 OK", "text/event-stream", text)
        } else {
            ("200 OK", "application/json", message(json!([{ "type": "text", "text": "ok" }]), "end_turn".into()).to_string())
        }
    };
    write!(r.get_mut(), "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{out}", out.len())
}

struct Run {
    s: Session,
    q: Arc<EventQueue>,
    t: Transcript,
    ready: bool,
}

impl Run {
    fn until(&mut self, what: &str, done: impl Fn(&Run) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(self) {
            assert!(Instant::now() < end && self.s.is_alive(), "no {what}; stderr={:?}", self.s.stderr_tail());
            std::thread::sleep(Duration::from_millis(5));
            for e in self.q.drain() {
                self.ready |= matches!(&e, SessionEvent::Proto(p) if matches!(p.event, Event::ControlResponse { .. }));
                self.t.apply(&e);
            }
            self.t.end_frame();
        }
    }

    /// Sends a message; the time until the model is asked.
    fn send(&mut self, api: &Api) -> Duration {
        api.asked.lock().unwrap().clear();
        self.t.last_result = None;
        let sent = Instant::now();
        self.s.send_user_text("hello").unwrap();
        self.until("reply", |r| r.t.last_result.is_some());
        *api.asked.lock().unwrap().first().expect("the model was asked") - sent
    }
}

fn git(d: &Path, args: &[&str]) -> String {
    let o = ccx_git::run(d, args).unwrap();
    assert!(o.ok, "git {args:?}: {}", o.stderr);
    o.stdout.trim().to_owned()
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| if e.path().is_dir() { find(&e.path(), name) } else { (e.file_name() == name).then(|| e.path()) })
}

/// What starting a session ahead of its message saves, and that nothing is left of it when the message never comes.
#[test]
#[ignore]
fn a_session_started_ahead_of_its_message_asks_sooner_and_leaves_nothing_behind() {
    // Nothing inherited may carry an account.
    for (k, _) in std::env::vars_os() {
        if ["CLAUDE", "ANTHROPIC", "CCX", "AI_AGENT"].iter().any(|p| k.to_string_lossy().to_uppercase().starts_with(p)) {
            // SAFETY: the only test in this file, and nothing else has been started yet.
            unsafe { std::env::remove_var(&k) };
        }
    }
    let claude = ccx_proc::resolve_program("claude").expect("claude not found");
    let (api, home, repo, notes) = (api(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let d = repo.path();
    std::fs::write(d.join(".gitignore"), ".claude/\n").unwrap();
    for a in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"], &["add", "."], &["commit", "-qm", "start"]] {
        git(d, a);
    }
    let start = |tweak: &dyn Fn(&mut SessionConfig)| {
        let mut cfg = SessionConfig::new(&claude, d);
        cfg.model = Some("claude-sonnet-5-5".into());
        // A way to nowhere for everything but the stand-in.
        let vars = [("ANTHROPIC_BASE_URL", api.url.as_str()), ("ANTHROPIC_API_KEY", "sk-ant-fake"), ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"), ("DISABLE_AUTOUPDATER", "1"), ("HTTPS_PROXY", "http://127.0.0.1:9"), ("HTTP_PROXY", "http://127.0.0.1:9"), ("NO_PROXY", "127.0.0.1,localhost")];
        cfg.env = vars.iter().map(|(k, v)| (k.into(), v.into())).chain([("CLAUDE_CONFIG_DIR".into(), home.path().into())]).collect();
        (cfg.messaging, cfg.name) = (Some(true), Some("a title".into()));
        tweak(&mut cfg);
        let q = EventQueue::new(|| {});
        let s = Session::start(cfg, q.clone()).unwrap();
        s.initialize().unwrap();
        Run { s, q, t: Transcript::new(None), ready: false }
    };
    let copies = || std::fs::read_dir(d.join(".claude").join("worktrees")).map_or(0, |e| e.count());
    let noted = || std::fs::read_dir(notes.path()).map_or(0, |e| e.count());

    let mut cold = start(&|c| c.worktree = true);
    let first = cold.send(&api);
    drop(cold);
    let ahead = || start(&|c| (c.worktree, c.early) = (true, Early::copy(d, notes.path())));
    let mut r = ahead();
    r.until("answer to initialize", |r| r.ready);
    let Some(Early::Copy(copy)) = r.s.config.early.clone() else { panic!("no copy was planned") };
    assert!(copy.path().join(".gitignore").exists(), "the copy is complete once the CLI answers");
    let second = r.send(&api);
    println!("separate copy: {first:.2?} from sending to the request, {second:.2?} when started ahead");
    assert!(second < first / 2);
    let at = PathBuf::from(&r.t.init.as_ref().unwrap().cwd);
    assert!(at.file_name() == copy.path().file_name() && at.is_dir(), "the session works in the copy ccx named");
    assert!(!r.s.is_waiting_for_first_use() && noted() == 0);
    drop(r);

    // Left at once, while the CLI is still making the copy, and left later.
    for wait in [false, true] {
        let mut r = ahead();
        if wait {
            r.until("answer to initialize", |r| r.ready);
        }
        let pid = r.s.pid();
        drop(r);
        wait_for("the unused copy to go", || noted() == 0 && !ccx_proc::is_alive(pid));
        assert_eq!(copies(), 2, "the two that were used");
        assert_eq!(git(d, &["branch", "--list", "worktree-*"]).lines().count(), 2);
    }

    let mut r = start(&|_| {});
    r.send(&api);
    let id = r.t.init.as_ref().unwrap().session_id.clone();
    let pid = r.s.pid();
    drop(r);
    wait_for("the process to end", || !ccx_proc::is_alive(pid));
    let mut cold = start(&|c| c.resume = Some(id.clone()));
    let first = cold.send(&api);
    let pid = cold.s.pid();
    drop(cold);
    wait_for("the process to end", || !ccx_proc::is_alive(pid));
    let file = find(home.path(), &format!("{id}.jsonl")).expect("the saved session");
    let old = SystemTime::now() - Duration::from_secs(86_400);
    std::fs::OpenOptions::new().append(true).open(&file).unwrap().set_modified(old).unwrap();
    let time = || std::fs::metadata(&file).unwrap().modified().unwrap();
    let mut r = start(&|c| (c.resume, c.early) = (Some(id.clone()), Early::reopened(file.clone())));
    r.until("answer to initialize", |r| r.ready);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(time(), old, "the CLI touches it while it starts and not after");
    assert!(!r.s.is_early_and_outdated());
    let second = r.send(&api);
    println!("saved session: {first:.2?} from sending to the request, {second:.2?} when started ahead");
    assert!(second < first);
    assert!(time() > old, "it was used");
}
