//! Messages to the wrong project: `ListAgents` names the other sessions but not where they work, so a title that
//! sounds related ("bug and performance pass") gets a message meant for another project, which costs that session a
//! turn (seen 2027-01-01). Two guard hooks, attached while `session_messaging` is on (docs/design/sessions.md):
//!
//! * **PostToolUse on `ListAgents`:** add each listed session's folder, when one of them works on another project.
//! * **PreToolUse on `SendMessage`:** refuse once a message to a session on another project, naming its folder. The same
//!   call made again goes through: projects that depend on each other do talk.
//!
//! Where a session works comes from the CLI's own `sessions/<pid>.json` files, so sessions outside ccx count too. Only
//! those are read, never the `.key` files beside them. Replies (sent to the sender's address), subagents, teammates and
//! subscriptions without a message are never touched.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::guard::{key, Kind, Rec, Store, MARKER};

/// Sessions listed with their folders after `ListAgents`; the rest are left out.
const LISTED: usize = 12;

/// A running Claude Code session, from the CLI's registry.
struct Running {
    sid: String,
    name: String,
    cwd: PathBuf,
}

fn running(claude_dir: &Path) -> Vec<Running> {
    let Ok(rd) = std::fs::read_dir(claude_dir.join("sessions")) else { return Vec::new() };
    let mut out: Vec<Running> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()?;
            let pid = u32::try_from(v["pid"].as_u64()?).ok()?;
            ccx_proc::is_alive(pid).then_some(())?;
            Some(Running { sid: v["sessionId"].as_str()?.to_owned(), name: v["name"].as_str()?.to_owned(), cwd: v["cwd"].as_str()?.into() })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.sid.cmp(&b.sid)));
    out
}

/// The key of the project a folder belongs to: the main checkout for a repository and its worktrees, else the folder.
fn project(cwd: &Path) -> String {
    let root = crate::memory_dir::root_of(cwd).unwrap_or_else(|| cwd.to_path_buf());
    key(&root.to_string_lossy()).trim_end_matches('/').to_owned()
}

fn inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether two folders are one project: the same repository, or one folder holding the other.
pub(crate) fn same_project(a: &Path, b: &Path) -> bool {
    let (a, b) = (project(a), project(b));
    inside(&a, &b) || inside(&b, &a)
}

/// Same project, or either session has edited a file of the other's: then they do share work.
fn related(recs: &[Rec], me: &str, mine: &Path, them: &Running) -> bool {
    if same_project(mine, &them.cwd) {
        return true;
    }
    let (my, their) = (project(mine), project(&them.cwd));
    recs.iter().any(|r| r.kind == Kind::Edit && ((r.sid == me && inside(&r.path, &their)) || (r.sid == them.sid && inside(&r.path, &my))))
}

fn shown(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// `name` without the ` [1a2b3c]` that `ListAgents` prints after it.
fn without_ref(to: &str) -> &str {
    match to.strip_suffix(']').and_then(|t| t.rsplit_once(" [")) {
        Some((name, r)) if !r.is_empty() && r.bytes().all(|b| b.is_ascii_hexdigit()) => name,
        _ => to,
    }
}

/// PreToolUse on `SendMessage`: the refusal, or `None` to let the call through.
pub fn check_send(store: &Store, claude_dir: &Path, payload: &Value, now: u64) -> Option<Value> {
    let me = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let mine = Path::new(payload["cwd"].as_str()?);
    let input = &payload["tool_input"];
    // A subscription alone starts no turn in the other session.
    if input["message"].as_str().map_or(input["message"].is_null(), |m| m.trim().is_empty()) {
        return None;
    }
    let to = input["to"].as_str()?.trim();
    let all = running(claude_dir);
    let named = |name: &str| all.iter().filter(|s| s.sid != me && (s.sid == name || s.name.eq_ignore_ascii_case(name))).collect::<Vec<_>>();
    let mut hits = named(to);
    if hits.is_empty() {
        hits = named(without_ref(to));
    }
    let recs = store.records();
    // Two sessions of one name: the CLI asks which is meant, so any related one lets the call through.
    if hits.iter().any(|s| related(&recs, me, mine, s)) {
        return None;
    }
    let them = hits.first()?;
    let told = format!("msg:{}", them.sid);
    if recs.iter().any(|r| r.kind == Kind::Denied && r.sid == me && r.path == told) {
        return None;
    }
    store.add(&Rec::new(now, me, Kind::Denied, told));
    let text = format!(
        "{MARKER} \"{}\" works in {}, another project than yours ({}). A message starts a turn there. If your task does not touch that project, do not send it; session names do not say which project they are on. If it does, send it again and it will go.",
        them.name,
        shown(&them.cwd),
        shown(mine)
    );
    Some(json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": text } }))
}

/// PostToolUse on `ListAgents`: where each session works, when not all are on the caller's project.
pub fn list_folders(store: &Store, claude_dir: &Path, payload: &Value) -> Option<Value> {
    let me = payload["session_id"].as_str().filter(|s| !s.is_empty())?;
    let mine = Path::new(payload["cwd"].as_str()?);
    let others: Vec<Running> = running(claude_dir).into_iter().filter(|s| s.sid != me).collect();
    let recs = store.records();
    let mut elsewhere = false;
    let mut lines: Vec<String> = others
        .iter()
        .take(LISTED)
        .map(|s| {
            let mark = if related(&recs, me, mine, s) { "" } else { " (another project)" };
            elsewhere |= !mark.is_empty();
            format!("\"{}\": {}{mark}", s.name, shown(&s.cwd))
        })
        .collect();
    if !elsewhere {
        return None;
    }
    if others.len() > LISTED {
        lines.push(format!("and {} more", others.len() - LISTED));
    }
    let text = format!("{MARKER} Where these sessions work (yours: {}):\n{}\nMessage only a session whose project your task touches.", shown(mine), lines.join("\n"));
    Some(json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": text } }))
}

/// Both are waited for: one may refuse the message, the other adds to the list.
pub fn hook_groups(s: &crate::settings::Settings) -> Vec<(String, Value)> {
    let Some(hook) = crate::hooks::entry(&["guard"]).filter(|_| s.session_messaging) else { return Vec::new() };
    vec![("PreToolUse".into(), crate::hooks::group("SendMessage", hook.clone())), ("PostToolUse".into(), crate::hooks::group("ListAgents", hook))]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fix {
        dir: tempfile::TempDir,
        store: Store,
    }

    /// Two repositories `a` and `b` with a session in each (`A`, `B`), a session in a worktree of `a` (`W`), and `me`.
    fn fix() -> Fix {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        for repo in ["a", "b"] {
            std::fs::create_dir_all(p.join(repo).join(".git").join("worktrees").join("w")).unwrap();
        }
        std::fs::create_dir_all(p.join("wt")).unwrap();
        std::fs::write(p.join("wt").join(".git"), format!("gitdir: {}\n", shown(&p.join("a").join(".git").join("worktrees").join("w")))).unwrap();
        std::fs::create_dir_all(p.join("claude").join("sessions")).unwrap();
        let f = Fix { store: Store::new(p.join("guard")), dir };
        for (n, (sid, name, folder)) in [("me", "Mine", "a"), ("A", "Same repo", "a"), ("W", "In a worktree", "wt"), ("B", "Bug pass", "b")].into_iter().enumerate() {
            f.register(n, sid, name, folder, std::process::id());
        }
        f
    }

    impl Fix {
        fn register(&self, n: usize, sid: &str, name: &str, folder: &str, pid: u32) {
            let v = json!({ "pid": pid, "sessionId": sid, "name": name, "cwd": self.dir.path().join(folder) });
            std::fs::write(self.claude().join("sessions").join(format!("{n}.json")), v.to_string()).unwrap();
        }
        fn claude(&self) -> PathBuf {
            self.dir.path().join("claude")
        }
        fn call(&self, tool: &str, input: Value) -> Value {
            json!({ "session_id": "me", "cwd": self.dir.path().join("a"), "tool_name": tool, "tool_input": input })
        }
        fn send(&self, to: &str, message: &str) -> Option<Value> {
            check_send(&self.store, &self.claude(), &self.call("SendMessage", json!({ "to": to, "message": message })), 10)
        }
    }

    #[test]
    fn a_message_to_another_project_is_refused_once() {
        let f = fix();
        let no = f.send("Bug pass", "what are you changing?").expect("refused");
        let why = no["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert_eq!(no["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(why.contains("\"Bug pass\" works in ") && why.contains("/b, another project"), "{why}");
        assert_eq!(f.send("Bug pass", "I really do depend on you"), None, "the second try goes through");
    }

    #[test]
    fn the_listed_ref_and_the_session_id_name_the_same_session() {
        assert!(fix().send("Bug pass [7e7bbc]", "hi").is_some());
        assert!(fix().send("B", "hi").is_some());
        assert!(fix().send("bug pass", "hi").is_some());
    }

    #[test]
    fn related_and_unknown_recipients_and_empty_messages_are_left_alone() {
        let f = fix();
        assert_eq!(f.send("Same repo", "hi"), None);
        assert_eq!(f.send("In a worktree", "hi"), None, "a worktree is its repository");
        assert_eq!(f.send("uds:\\\\.\\pipe\\LOCAL\\cc-msg-1", "done"), None, "a reply");
        assert_eq!(f.send("researcher", "hi"), None, "a subagent");
        assert_eq!(f.send("Bug pass", " "), None);
        assert_eq!(check_send(&f.store, &f.claude(), &f.call("SendMessage", json!({ "to": "Bug pass", "notify_when_idle": true })), 10), None);
        assert!(f.store.records().is_empty());
    }

    #[test]
    fn a_session_that_edited_the_others_project_may_write_to_it() {
        let f = fix();
        let file = key(&f.dir.path().join("b").join("x.rs").to_string_lossy());
        f.store.add(&Rec::new(1, "me", Kind::Edit, file));
        assert_eq!(f.send("Bug pass", "I changed a file of yours"), None);
        let g = fix();
        let file = key(&g.dir.path().join("a").join("x.rs").to_string_lossy());
        g.store.add(&Rec::new(1, "B", Kind::Edit, file));
        assert_eq!(g.send("Bug pass", "your edit broke my build"), None);
    }

    #[test]
    fn a_dead_session_and_the_key_files_are_ignored() {
        let f = fix();
        f.register(3, "B", "Bug pass", "b", u32::MAX - 1);
        std::fs::write(f.claude().join("sessions").join("9.key"), json!({ "pid": std::process::id(), "sessionId": "K", "name": "Key", "cwd": f.dir.path().join("b") }).to_string()).unwrap();
        assert_eq!(f.send("Bug pass", "hi"), None);
        assert_eq!(f.send("Key", "hi"), None);
    }

    #[test]
    fn the_list_gets_folders_only_when_a_session_is_elsewhere() {
        let f = fix();
        let out = list_folders(&f.store, &f.claude(), &f.call("ListAgents", json!({}))).expect("one is elsewhere");
        let text = out["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let marked: Vec<&str> = text.lines().filter(|l| l.starts_with('"') && l.ends_with("(another project)")).collect();
        assert!(marked.len() == 1 && marked[0].starts_with("\"Bug pass\": "), "{text}");
        assert!(text.contains("\"Same repo\": ") && !text.contains("\"Mine\""), "{text}");
        f.register(3, "B", "Bug pass", "a", std::process::id());
        assert_eq!(list_folders(&f.store, &f.claude(), &f.call("ListAgents", json!({}))), None);
    }

    #[test]
    fn the_hooks_cover_the_two_tools() {
        let on = crate::settings::Settings { session_messaging: true, ..Default::default() };
        assert!(hook_groups(&crate::settings::Settings { session_messaging: false, ..on.clone() }).is_empty());
        let g = hook_groups(&on);
        assert_eq!(g.iter().map(|(e, v)| (e.as_str(), v["matcher"].as_str().unwrap())).collect::<Vec<_>>(), [("PreToolUse", "SendMessage"), ("PostToolUse", "ListAgents")]);
        assert!(g.iter().all(|(_, v)| v["hooks"][0].get("async").is_none()), "both must be waited for");
    }
}
