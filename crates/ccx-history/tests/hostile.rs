//! Hostile tests: session files with a line cut mid-character by a crash, and lines of the wrong shape.

use ccx_history::{assistant_text, load_history, load_messages, pending_tasks, read_lines, scan_dir, State};
use std::path::PathBuf;

fn session(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("p")).unwrap();
    let p = d.path().join("p").join("s1.jsonl");
    std::fs::write(&p, bytes).unwrap();
    (d, p)
}

fn line(kind: &str, uuid: &str, parent: &str, text: &str) -> String {
    format!(r#"{{"type":"{kind}","uuid":"{uuid}","parentUuid":"{parent}","cwd":"C:\\w","message":{{"role":"{kind}","content":[{{"type":"text","text":"{text}"}}]}}}}"#)
}

#[test]
fn a_line_cut_mid_character_does_not_hide_the_rest() {
    let mut bytes = line("user", "u1", "", "first").into_bytes();
    bytes.extend_from_slice(b"\r\n{\"type\":\"user\",\"text\":\"caf\xc3\n");
    bytes.extend_from_slice(format!("{}\n", line("assistant", "a1", "u1", "after the crash")).as_bytes());
    let (d, p) = session(&bytes);
    let texts: Vec<String> = load_messages(&p, 100).into_iter().map(|(_, t)| t).collect();
    assert_eq!(texts, ["first", "after the crash"]);
    assert_eq!(load_history(&p, 100).len(), 2);
    assert_eq!(assistant_text(&p, "a1").as_deref(), Some("after the crash"));
    assert!(read_lines(&p).iter().any(|l| l.uuid == "a1"));
    assert_eq!(scan_dir(d.path()).len(), 1);
}

#[test]
fn a_broken_first_line_does_not_hide_the_session() {
    let mut bytes = b"\xff\xfe garbage\n".to_vec();
    bytes.extend_from_slice(format!("{}\n", line("user", "u1", "", "hello")).as_bytes());
    let (d, _p) = session(&bytes);
    let found = scan_dir(d.path());
    assert_eq!(found.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["hello"]);
}

#[test]
fn a_state_file_ccx_cannot_read_is_kept_aside() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("state.json");
    std::fs::write(&p, "\u{feff}{\"names\":{\"s1\":\"mine\"}}").unwrap();
    assert_eq!(State::load(&p).ok().and_then(|s| s.names.get("s1").cloned()).as_deref(), Some("mine"));
    // The app starts empty after an error and saves over the file: a copy must survive that.
    let broken = "{\"names\":{\"s1\":\"mine\"},}";
    std::fs::write(&p, broken).unwrap();
    assert!(State::load(&p).is_err());
    State::default().save(&p).unwrap();
    assert_eq!(std::fs::read_to_string(d.path().join("state.json.bad")).unwrap(), broken);
}

#[test]
fn lines_of_the_wrong_shape_never_panic() {
    let parts = [
        "{", "}", "[", "]", "\"type\":\"user\"", "\"type\":\"assistant\"", "\"type\":\"attachment\"", "\"message\":", "\"content\":", "\"uuid\":\"u\"", "\"parentUuid\":\"u\"", ",", ":", "null", "1", "\"text\"", "\n", "<task-id>", "</task-id>", "running in background with ID: ", "written to: ", ".output", "é", "😀",
        "\"run_in_background\":true", "\"queued_command\"", "\"isSidechain\":true", "\"customTitle\":",
    ];
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("s.jsonl");
    for _ in 0..600 {
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let text: String = (0..next() % 60).map(|_| parts[(next() % parts.len() as u64) as usize]).collect();
        std::fs::write(&p, &text).unwrap();
        let _ = (load_history(&p, 3), load_messages(&p, 0), pending_tasks(&p), read_lines(&p), assistant_text(&p, "u"));
    }
}
