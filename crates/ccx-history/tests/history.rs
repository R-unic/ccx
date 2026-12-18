use ccx_history::*;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn write_session(root: &std::path::Path, proj: &str, id: &str, cwd: &str, msgs: usize, title: Option<&str>) {
    let dir = root.join(proj);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = String::new();
    s.push_str(r#"{"type":"queue-operation","operation":"enqueue"}"#);
    s.push('\n');
    for i in 0..msgs {
        let (t, role) = if i % 2 == 0 { ("user", "user") } else { ("assistant", "assistant") };
        s.push_str(&format!(
            r#"{{"type":"{t}","cwd":{cwd},"sessionId":"{id}","message":{{"role":"{role}","content":"message number {i} about widgets"}}}}"#,
            cwd = serde_json::to_string(cwd).unwrap()
        ));
        s.push('\n');
    }
    if let Some(t) = title {
        s.push_str(&format!(r#"{{"type":"custom-title","customTitle":"{t}","sessionId":"{id}"}}"#));
        s.push('\n');
    }
    s.push_str(&format!(r#"{{"type":"last-prompt","lastPrompt":"final words","sessionId":"{id}"}}"#));
    s.push('\n');
    std::fs::write(dir.join(format!("{id}.jsonl")), s).unwrap();
}

#[test]
fn lists_titles_envs_and_hides_empty_shells() {
    let root = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path().to_string_lossy().into_owned();
    write_session(root.path(), "p1", "aaa", &cwd, 4, None);
    write_session(root.path(), "p1", "bbb", &cwd, 4, Some("Renamed one"));
    std::fs::write(root.path().join("p1").join("empty.jsonl"), "{\"type\":\"queue-operation\"}\n").unwrap();
    let b = LocalBackend::new(root.path());
    let all = b.sessions(None);
    assert_eq!(all.len(), 2);
    let a = all.iter().find(|s| s.id == "aaa").unwrap();
    assert_eq!(a.title, "message number 0 about widgets");
    assert!(!a.renamed);
    assert_eq!(a.last_prompt.as_deref(), Some("final words"));
    let r = all.iter().find(|s| s.id == "bbb").unwrap();
    assert_eq!((r.title.as_str(), r.renamed), ("Renamed one", true));
    assert_eq!(b.environments(), vec![Environment::from_path(work.path())]);
    assert!(b.sessions(Some(&Environment::from_path(root.path()))).is_empty());
}

#[test]
fn recent_sessions_lists_only_the_asked_folders_up_to_the_limit() {
    let root = tempfile::tempdir().unwrap();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (c1, c2) = (one.path().to_string_lossy().into_owned(), two.path().to_string_lossy().into_owned());
    // Directory names unlike the CLI's, so the folders are found by the recorded `cwd`; "a" is the oldest.
    for id in ["a", "b", "c", "old"] {
        write_session(root.path(), "p1", id, &c1, 2, None);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    write_session(root.path(), "p2", "other", &c2, 2, None);
    let envs = [Environment::from_path(one.path()), Environment::from_path(two.path()), Environment::from_path(root.path())];
    let got = recent_sessions(root.path(), &envs, 2, |id| id == "old" || id == "a");
    let ids: Vec<Vec<&str>> = got.iter().map(|l| l.iter().map(|s| s.id.as_str()).collect()).collect();
    assert_eq!(ids, vec![vec!["c", "b", "old", "a"], vec!["other"], vec![]]);
}

#[test]
fn recent_sessions_includes_the_folders_worktree_sessions() {
    let root = tempfile::tempdir().unwrap();
    let main = tempfile::tempdir().unwrap();
    // The worktree folder need not exist (a removed `.claude/worktrees` copy still maps to its project).
    let wt = main.path().join(".claude").join("worktrees").join("calm-fox");
    write_session(root.path(), "p1", "plain", &main.path().to_string_lossy(), 2, None);
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_session(root.path(), "p1-wt", "wt", &wt.to_string_lossy(), 2, None);
    let got = recent_sessions(root.path(), &[Environment::from_path(main.path())], 30, |_| false);
    let ids: Vec<&str> = got[0].iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["wt", "plain"]);
}

#[test]
fn search_finds_text_and_honours_cancel() {
    let root = tempfile::tempdir().unwrap();
    write_session(root.path(), "p", "s1", "C:\\x", 6, None);
    let b = LocalBackend::new(root.path());
    let hits = b.search("NUMBER 3", None, &AtomicBool::new(false));
    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.contains("number 3"));
    assert!(b.search("nothing here", None, &AtomicBool::new(false)).is_empty());
    assert!(b.search("widgets", None, &AtomicBool::new(true)).is_empty());
}

#[test]
fn state_round_trips_pins_names_and_survives_missing_or_corrupt_files() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("ccx").join("state.json");
    assert_eq!(State::load(&path).unwrap(), State::default());
    let mut st = State::default();
    let env = Environment::from_path(d.path());
    st.toggle_pin(&env);
    st.last_env = Some(env.id.clone());
    st.rename("s1", "  My name ");
    st.set_archived("s1", true);
    st.set_env_vars(&env, [("FOO".to_owned(), "bar".to_owned())]);
    st.save(&path).unwrap();
    let back = State::load(&path).unwrap();
    assert!(back.is_pinned(&env));
    assert!(back.is_archived("s1") && !back.is_archived("s2"));
    assert_eq!(back.env_vars(&env), vec![("FOO".to_owned(), "bar".to_owned())]);
    assert!(back.env_vars(&Environment::from_path(d.path().join("other"))).is_empty());
    let mut f = back.clone();
    f.forget("s1");
    assert!(f.names.is_empty() && f.archived.is_empty());
    assert_eq!(back.display_title("s1", "cli"), "My name");
    assert_eq!(back.display_title("s2", "cli"), "cli");
    let mut back = back;
    back.toggle_pin(&env);
    back.rename("s1", "");
    back.set_env_vars(&env, []);
    assert!(!back.is_pinned(&env) && back.names.is_empty() && back.env_vars.is_empty());
    std::fs::write(&path, "{ nope").unwrap();
    assert!(State::load(&path).is_err());
}

/// Acceptance: opening the list with a 2,000-message history among other sessions stays far under 100 ms.
#[test]
fn listing_with_a_2000_message_history_is_fast() {
    let root = tempfile::tempdir().unwrap();
    write_session(root.path(), "big", "big1", "C:\\x", 2000, Some("Big"));
    for i in 0..30 {
        write_session(root.path(), "many", &format!("s{i}"), "C:\\y", 100, None);
    }
    let b = LocalBackend::new(root.path());
    let t = Instant::now();
    let all = b.sessions(None);
    let took = t.elapsed();
    assert_eq!(all.len(), 31);
    assert!(took.as_millis() < 100, "listing took {took:?}");
}

#[test]
fn recent_dirs_is_fast_on_real_history() {
    let Some(dir) = LocalBackend::default_dir() else { return };
    if !dir.exists() { return; }
    let t = std::time::Instant::now();
    let v = ccx_history::recent_dirs(&dir, 12);
    eprintln!("recent_dirs: {:?} -> {} dirs", t.elapsed(), v.len());
    assert!(t.elapsed().as_millis() < 1500);
}

#[test]
fn name_prefers_rename_then_generated_title_then_first_prompt() {
    let root = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path().to_string_lossy().into_owned();
    write_session(root.path(), "p1", "gen", &cwd, 4, None);
    write_session(root.path(), "p1", "both", &cwd, 4, Some("My rename"));
    for id in ["gen", "both"] {
        let path = root.path().join("p1").join(format!("{id}.jsonl"));
        let mut s = std::fs::read_to_string(&path).unwrap();
        s.push_str(&format!("{{\"type\":\"ai-title\",\"aiTitle\":\"Generated name\",\"sessionId\":\"{id}\"}}\n"));
        std::fs::write(&path, s).unwrap();
    }
    assert_eq!(session_name(root.path(), "gen").as_deref(), Some("Generated name"));
    assert_eq!(session_name(root.path(), "both").as_deref(), Some("My rename"));
    assert_eq!(session_name(root.path(), "missing"), None);
    let all = LocalBackend::new(root.path()).sessions(None);
    assert_eq!(all.iter().find(|s| s.id == "gen").unwrap().title, "Generated name");
    assert_eq!(all.iter().find(|s| s.id == "both").unwrap().title, "My rename");
}

#[test]
fn temp_folders_and_worktrees_are_not_environments() {
    let tmp = std::env::temp_dir().join("ccx-probe");
    assert!(is_ephemeral(&tmp));
    assert!(is_ephemeral(std::path::Path::new(r"C:\Users\x\AppData\Local\Temp\claude-s-1\scratchpad\repo")));
    assert!(is_ephemeral(std::path::Path::new(r"C:\code\app\.claude\worktrees\jolly-leaping-hare")));
    assert!(is_ephemeral(std::path::Path::new(r"D:\ccx-probe\m11\c\roles\work")));
    assert!(is_ephemeral(std::path::Path::new(r"C:\Users\x\AppData\Roaming\Claude\scratch-workspaces\a\b")));
    assert!(!is_ephemeral(std::path::Path::new(r"C:\Users\x\dev\rust\ccx")));
    // A linked worktree elsewhere: `.git` is a file.
    let wt = tempfile::tempdir_in(std::env::current_dir().unwrap()).ok();
    if let Some(wt) = wt {
        std::fs::write(wt.path().join(".git"), "gitdir: elsewhere").unwrap();
        assert!(is_ephemeral(wt.path()));
    }
}

#[test]
fn worktrees_belong_to_their_main_checkout() {
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("repo");
    std::fs::create_dir_all(main.join(".git").join("worktrees").join("w2")).unwrap();
    let want = ccx_history::canonical(&main);
    assert_eq!(ccx_history::project_of(&main), want);
    // Under `.claude/worktrees`, even once removed; a subfolder keeps its place.
    let gone = main.join(".claude").join("worktrees").join("w1");
    assert_eq!(ccx_history::project_of(&gone), want);
    assert_eq!(ccx_history::project_of(&gone.join("sub")), want.join("sub"));
    // A linked worktree elsewhere.
    let other = d.path().join("w2");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join(".git"), format!("gitdir: {}\n", main.join(".git/worktrees/w2").display())).unwrap();
    assert_eq!(ccx_history::project_of(&other), want);
    // A submodule is its own project.
    std::fs::write(other.join(".git"), "gitdir: ../repo/.git/modules/w2\n").unwrap();
    assert_eq!(ccx_history::project_of(&other), ccx_history::canonical(&other));
}
