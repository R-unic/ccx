//! Opt-in: a real Codex model calls `send_message` of the real `ccx mcp peers` server (one turn on the ChatGPT account).
//! The broker side is a stand-in on loopback that records the call and answers `delivered`.
//! Run: cargo test -p ccx-app --test real_codex_peers -- --ignored --nocapture
use ccx_session::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn real_codex_calls_send_message_through_the_peers_server() {
    if std::env::var_os("CCX_LOG").is_some() {
        let _ = ccx_log::init();
    }
    let codex = ccx_proc::resolve_program("codex").expect("codex not found");
    let exe = env!("CARGO_BIN_EXE_ccx");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let mut w = conn.try_clone().unwrap();
            let mut line = String::new();
            if BufReader::new(conn).read_line(&mut line).is_err() {
                continue;
            }
            let v: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
            println!("broker got: {v}");
            log.lock().unwrap().push(v);
            let _ = writeln!(w, "{}", serde_json::json!({ "ok": true, "text": "delivered" }));
        }
    });
    let cwd = std::env::temp_dir().join("ccx-real-codex-peers");
    std::fs::create_dir_all(&cwd).unwrap();
    let (tx, wake) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&codex, &cwd);
    cfg.agent = Agent::Codex;
    cfg.model = Some("gpt-6-luna".into());
    let entry = serde_json::json!({ "type": "stdio", "command": exe, "args": ["mcp", "peers"], "env": { "CCX_MCP_PORT": port.to_string(), "CCX_MCP_SECRET": "tok.1" } });
    cfg.mcp_config = Some(serde_json::json!({ "mcpServers": { "ccx-peers": entry } }).to_string());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    s.send_user_text("Call the send_message tool of the ccx-peers MCP server with to=\"other\" and text=\"hello from the test\". Then reply with just the tool's answer.").unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    let mut asked: Vec<String> = Vec::new();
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
            println!("approval {} {} {}", p.request_id, p.tool_name, p.input);
            asked.push(p.request_id.clone());
            s.allow_tool(&p.request_id, &p.input).unwrap();
        }
    }
    let r = t.last_result.clone().unwrap();
    println!("result: {} approvals={asked:?}", r.subtype);
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["tool"], "send_message");
    assert_eq!(calls[0]["args"]["to"], "other");
}
