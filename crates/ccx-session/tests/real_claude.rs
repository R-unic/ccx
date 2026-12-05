//! Opt-in: talks to the real `claude` (haiku, tiny prompts, a few cents at most).
//! Run: cargo test -p ccx-session --test real_claude -- --ignored --nocapture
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
fn real_chat_then_resume_after_restart() {
    let claude = ccx_proc::resolve_program("claude").expect("claude not found");
    let cwd = std::env::temp_dir().join("ccx-real-test");
    std::fs::create_dir_all(&cwd).unwrap();
    let mk = |resume: Option<String>| {
        let (tx, wake) = mpsc::channel();
        let q = EventQueue::new(move || {
            let _ = tx.send(());
        });
        let mut cfg = SessionConfig::new(&claude, &cwd);
        cfg.model = Some("haiku".into());
        cfg.resume = resume;
        (Session::start(cfg, q.clone()).unwrap(), q, wake)
    };
    let mut t = Transcript::new(None);
    let (s, q, w) = mk(None);
    turn(&s, &q, &w, &mut t, "Remember the secret word: kumquat. Reply with just: ok");
    let id = t.init.as_ref().unwrap().session_id.clone();
    assert_eq!(t.init.as_ref().unwrap().permission_mode, "default");
    drop(s); // process tree killed
    let (s2, q2, w2) = mk(Some(id.clone()));
    let mut t2 = Transcript::new(None);
    turn(&s2, &q2, &w2, &mut t2, "What was the secret word? One word.");
    assert_eq!(t2.init.as_ref().unwrap().session_id, id);
    assert!(answer(&t2).contains("kumquat"), "{}", answer(&t2));
}

/// Verifies the image content block shape against the real CLI: a solid red PNG must be described as red.
#[test]
#[ignore]
fn real_image_block_is_understood() {
    let claude = ccx_proc::resolve_program("claude").expect("claude not found");
    let cwd = std::env::temp_dir().join("ccx-real-test");
    std::fs::create_dir_all(&cwd).unwrap();
    let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/red.png")).unwrap();
    let (tx, wake) = mpsc::channel();
    let q = EventQueue::new(move || {
        let _ = tx.send(());
    });
    let mut cfg = SessionConfig::new(&claude, &cwd);
    cfg.model = Some("haiku".into());
    let s = Session::start(cfg, q.clone()).unwrap();
    let mut t = Transcript::new(None);
    s.send_user_with_images("What single color fills this image? One word.", &[("image/png".into(), ccx_proto::base64_encode(&png))]).unwrap();
    let end = Instant::now() + Duration::from_secs(90);
    while t.last_result.is_none() {
        assert!(Instant::now() < end, "timeout; stderr={:?}", s.stderr_tail());
        let _ = wake.recv_timeout(Duration::from_millis(100));
        for e in q.drain() {
            t.apply(&e);
        }
        t.end_frame();
    }
    assert!(answer(&t).contains("red"), "{}", answer(&t));
}
