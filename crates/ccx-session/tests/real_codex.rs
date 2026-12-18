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
