//! ccx's own hooks in a Claude session: how each is started, and `ccx hook shell`, the one around every shell call.
//!
//! The CLI starts a hook that has `args` directly (2.1.139). One without goes through Git Bash, which makes the call wait
//! longer. And all that ccx does before a command is one process: the hooks of a call run side by side, but each is a
//! start of its own, and for a command the CLI cannot parse (a loop, a heredoc) it runs them all, whatever their `if`
//! rule says. Measured in docs/findings/faster-2027-01-02.md.

use crate::guard::{self, Store};
use crate::settings::Settings;
use crate::{build_lock, bulk_output, filter_cmd, guard_bash, rtk_search, rule_check};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

/// The longest a rewritten command waits for the hooks beside this one ([`last_word`]).
const LAST_WORD: Duration = Duration::from_secs(5);

/// A hook that runs `ccx hook <args>`, in the CLI's own shape. `None` when `ccx.exe` cannot be named.
pub fn entry(args: &[&str]) -> Option<Value> {
    // A CLI that does not know `args` hands the path alone to Git Bash. With backslashes it finds nothing there; one it
    // could read would open the app on every call.
    let exe = crate::hot::exe_path()?.to_string_lossy().replace('/', "\\");
    let args: Vec<&str> = ["hook"].iter().chain(args).copied().collect();
    Some(json!({ "type": "command", "command": exe, "args": args }))
}

pub fn group(matcher: &str, hook: Value) -> Value {
    json!({ "matcher": matcher, "hooks": [hook] })
}

/// What `ccx hook shell` does around a shell call, named on its command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Before: other sessions' files in a `git add` or `git commit` (`guard.rs`).
    Commit,
    /// Before: a command that prints a big file whole (`bulk_output.rs`).
    Bulk,
    /// Before: a search that rtk would garble (`rtk_search.rs`).
    Search,
    /// Before: a rule that was written down and still broken (`rule_check.rs`).
    Rules,
    /// Before: wait for another session's build and take the lock. After: give it back (`build_lock.rs`).
    Lock,
    /// Before: run the command through the output filter (`filter_cmd.rs`).
    Filter,
    /// Around: which files the command changed (`guard_bash.rs`).
    Edits,
}

impl Part {
    const ALL: [Part; 7] = [Part::Commit, Part::Bulk, Part::Search, Part::Rules, Part::Lock, Part::Filter, Part::Edits];

    fn name(self) -> &'static str {
        match self {
            Part::Commit => "commit",
            Part::Bulk => "bulk",
            Part::Search => "search",
            Part::Rules => "rules",
            Part::Lock => "lock",
            Part::Filter => "filter",
            Part::Edits => "edits",
        }
    }

    /// The variable that switches it off for a session already running (docs/settings.md).
    fn switch(self) -> Option<&'static str> {
        match self {
            Part::Commit | Part::Edits => Some("CCX_NO_GUARD"),
            Part::Bulk => Some("CCX_NO_BULK_GUARD"),
            Part::Search => Some("CCX_NO_SEARCH_GUARD"),
            Part::Rules => Some("CCX_NO_CHECKS"),
            Part::Lock => Some("CCX_NO_BUILD_LOCK"),
            Part::Filter => None,
        }
    }
}

/// The hooks around every shell call, for what is switched on. `watched`: the tools a rule check looks at. `rtk`: the
/// global rtk hook is on.
pub fn shell_groups(s: &Settings, watched: &[&str], rtk: bool) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    let mut add = |event: &str, tools: &str, parts: &[Part]| {
        let on = |p: &Part| match p {
            Part::Commit | Part::Edits => s.conflict_guard,
            Part::Bulk => s.output_filter,
            Part::Search => rtk,
            Part::Rules => watched.contains(&tools),
            Part::Lock => s.build_lock,
            Part::Filter => filter_cmd::filters(s),
        };
        let parts: Vec<Part> = parts.iter().copied().filter(on).collect();
        let args: Vec<&str> = ["shell"].into_iter().chain(parts.iter().map(|p| p.name())).collect();
        let Some(mut hook) = entry(&args).filter(|_| !parts.is_empty()) else { return };
        if event != "PreToolUse" {
            hook["async"] = true.into(); // it says nothing, so no call has to wait for it
        } else if parts.contains(&Part::Lock) {
            hook["timeout"] = build_lock::HOOK_TIMEOUT_SECS.into();
        }
        out.push((event.to_owned(), group(tools, hook)));
    };
    add("PreToolUse", "Bash", &Part::ALL);
    add("PreToolUse", "PowerShell", &[Part::Rules, Part::Lock, Part::Edits]);
    for event in ["PostToolUse", "PostToolUseFailure"] {
        add(event, guard_bash::TOOLS, &[Part::Lock, Part::Edits]);
    }
    add("PermissionDenied", guard_bash::TOOLS, &[Part::Lock]);
    out
}

/// `ccx hook shell <part>...`: always exits 0. A part that fails says nothing, and the others still run.
pub fn run_shell<S: AsRef<str>>(parts: impl IntoIterator<Item = S>) -> i32 {
    // Read before anything else: after a call, this is when its command ended.
    let now = guard_bash::now_ms();
    let on = |name: &str| Part::ALL.into_iter().find(|p| p.name() == name && p.switch().is_none_or(|v| std::env::var_os(v).is_none()));
    let parts: Vec<Part> = parts.into_iter().filter_map(|p| on(p.as_ref())).collect();
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() {
        return 0;
    }
    let (Ok(call), Some(dir)) = (serde_json::from_str::<Value>(&s), Store::default_dir()) else { return 0 };
    let store = Store::new(dir);
    if call["hook_event_name"] != "PreToolUse" {
        after(&store, &call, &parts, now);
    } else if let Some(mut reply) = before(&store, &call, &parts) {
        if reply["hookSpecificOutput"]["updatedInput"].is_object() && call["tool_name"] == "Bash" && filter_cmd::rtk_hook_present() {
            // Those of other calls made at the same time are ccx's too: not counted, or two would wait for each other.
            let others = || !ccx_proc::tree::started_beside(std::process::id(), Duration::from_secs(1)).is_empty();
            reply = last_word(&call, reply, rtk_search::rewritten, others);
        }
        let mut out = std::io::stdout();
        let _ = out.write_all(reply.to_string().as_bytes());
        let _ = out.flush();
    }
    0
}

/// Does one part's work and logs it as `name`. A panic in it counts as nothing said.
fn step(store: &Store, call: &Value, name: &str, work: impl FnOnce() -> (&'static str, Option<Value>)) -> Option<Value> {
    let t = Instant::now();
    let (outcome, reply) = catch_unwind(AssertUnwindSafe(work)).unwrap_or(("panic", None));
    store.log_tool(call["session_id"].as_str().unwrap_or(""), name, outcome, t, guard::outcome(&reply).1, call["tool_name"].as_str());
    reply
}

/// What ccx has to say to the call before it runs.
fn before(store: &Store, call: &Value, parts: &[Part]) -> Option<Value> {
    let named = |r: Option<Value>| (guard::outcome(&r).0, r);
    let mut said: Vec<Value> = Vec::new();
    if parts.contains(&Part::Commit) {
        said.extend(step(store, call, "commit", || named(guard::check_commit(store, call, guard::now()))));
    }
    if parts.contains(&Part::Bulk) {
        said.extend(step(store, call, "bulk-output", || named(bulk_output::check_call(store.dir(), call))));
    }
    if parts.contains(&Part::Search) && rtk_search::looks_at(call) {
        said.extend(step(store, call, "search", || named(rtk_search::check(call))));
    }
    if parts.contains(&Part::Rules) {
        said.extend(step(store, call, "rule-check", || rule_check::check_call(call)));
    }
    // After everything else that can refuse: a call that does not run would leave it taken.
    if parts.contains(&Part::Lock) && !said.iter().any(refuses) {
        said.extend(step(store, call, "lock", || build_lock::acquire(store.dir(), call, build_lock::MAX_WAIT, std::thread::sleep, guard::now)));
    }
    if said.iter().any(refuses) {
        return join(&said);
    }
    if parts.contains(&Part::Filter) {
        // The command as the lock may have rewritten it.
        let mut call = call.clone();
        if let Some(input) = said.iter().map(|r| &r["hookSpecificOutput"]["updatedInput"]).find(|i| i.is_object()) {
            call["tool_input"] = input.clone();
        }
        said.extend(catch_unwind(|| filter_cmd::reply_to(&call)).ok().flatten());
    }
    if parts.contains(&Part::Edits) {
        // Last, as the command starts only now: the lock may have waited for minutes.
        step(store, call, "bash_pre", || (guard_bash::start(store.dir(), call, guard_bash::now_ms()), None));
    }
    join(&said)
}

/// `reply`, which rewrites the command, so that it holds beside the rtk hook. Of two hooks that do, the CLI takes the
/// command of the one that ends last. So this one ends after those started with it (`others`: one still runs), which
/// keeps nobody: the CLI waits for them all. And the command goes through rtk, as it would have without ccx.
fn last_word(call: &Value, mut reply: Value, rewritten: impl Fn(&Value) -> Option<String>, others: impl Fn() -> bool) -> Value {
    let input = &mut reply["hookSpecificOutput"]["updatedInput"];
    let mut call = call.clone();
    call["tool_input"] = input.clone();
    if let Some(cmd) = rewritten(&call) {
        input["command"] = cmd.into();
    }
    let t = Instant::now();
    while others() && t.elapsed() < LAST_WORD {
        std::thread::sleep(Duration::from_millis(10));
    }
    reply
}

/// What is left to do once the call is over. The lock goes first: another session may be waiting for it.
fn after(store: &Store, call: &Value, parts: &[Part], now: u64) {
    if parts.contains(&Part::Lock) {
        step(store, call, "lock", || (build_lock::release(store.dir(), call), None));
    }
    if parts.contains(&Part::Edits) {
        let t = Instant::now();
        let (outcome, files) = catch_unwind(AssertUnwindSafe(|| guard_bash::finish_when_open(store, store.dir(), call, now, guard_bash::LATE_PRE))).unwrap_or(("panic", 0));
        // The log's character count holds the number of files recorded here: nothing reaches the model.
        store.log(call["session_id"].as_str().unwrap_or(""), "bash_post", outcome, t, files);
    }
}

fn refuses(reply: &Value) -> bool {
    reply["hookSpecificOutput"]["permissionDecision"] == "deny"
}

/// One reply out of several. A refusal leaves only the refusals: the call does not run, so nothing else matters to it.
/// Otherwise all that was said about the call, and the command as it was rewritten last.
fn join(said: &[Value]) -> Option<Value> {
    let lines = |replies: &[&Value], key: &str| replies.iter().filter_map(|r| r["hookSpecificOutput"][key].as_str()).collect::<Vec<_>>().join("\n");
    let refused: Vec<&Value> = said.iter().filter(|r| refuses(r)).collect();
    if !refused.is_empty() {
        return Some(guard::deny(lines(&refused, "permissionDecisionReason")));
    }
    let mut out = said.iter().rev().find(|r| r["hookSpecificOutput"]["updatedInput"].is_object()).cloned().unwrap_or_else(|| json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse" } }));
    let context = lines(&said.iter().collect::<Vec<_>>(), "additionalContext");
    if !context.is_empty() {
        out["hookSpecificOutput"]["additionalContext"] = context.into();
    }
    (!said.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn git(d: &Path, args: &[&str]) {
        let o = ccx_git::run(d, args).unwrap();
        assert!(o.ok, "git {args:?}: {}", o.stderr);
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.rs"), "a\n").unwrap();
        for a in [&["init", "-q"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"], &["add", "."], &["commit", "-qm", "start"]] {
            git(d.path(), a);
        }
        d
    }

    fn call(d: &Path, event: &str, cmd: &str) -> Value {
        json!({ "session_id": "A", "tool_use_id": "t1", "cwd": d.to_string_lossy(), "hook_event_name": event, "tool_name": "Bash", "tool_input": { "command": cmd } })
    }

    fn logged(store: &Store) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(store.log_file()).unwrap_or_default();
        let rows = text.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
        rows.map(|r| (r["h"].as_str().unwrap().to_owned(), r["o"].as_str().unwrap().to_owned())).collect()
    }

    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |d| d.count())
    }

    fn all_on() -> Settings {
        Settings { conflict_guard: true, build_lock: true, output_filter: true, filter_over_rtk: true, ..Default::default() }
    }

    /// The arguments of the hooks for `event` on `tool`.
    fn args<'a>(groups: &'a [(String, Value)], event: &str, tool: &str) -> Vec<&'a Value> {
        let of = |g: &&(String, Value)| g.0 == event && g.1["matcher"].as_str().unwrap().split('|').any(|t| t == tool);
        groups.iter().filter(of).map(|g| &g.1["hooks"]).inspect(|h| assert_eq!(h.as_array().unwrap().len(), 1)).map(|h| &h[0]["args"]).collect()
    }

    #[test]
    fn a_shell_call_has_one_hook_before_it_and_one_after() {
        let g = shell_groups(&all_on(), &["Bash", "Read"], true);
        assert_eq!(args(&g, "PreToolUse", "Bash"), [&json!(["hook", "shell", "commit", "bulk", "search", "rules", "lock", "filter", "edits"])]);
        assert_eq!(args(&g, "PreToolUse", "PowerShell"), [&json!(["hook", "shell", "lock", "edits"])]);
        for tool in build_lock::TOOLS {
            for event in ["PostToolUse", "PostToolUseFailure"] {
                assert_eq!(args(&g, event, tool), [&json!(["hook", "shell", "lock", "edits"])]);
            }
            assert_eq!(args(&g, "PermissionDenied", tool), [&json!(["hook", "shell", "lock"])]);
        }
        for (event, v) in &g {
            let hook = &v["hooks"][0];
            assert!(hook.get("if").is_none(), "it picks the commands out itself: {v}");
            assert_eq!(hook["async"] == true, event != "PreToolUse", "only what may say something is waited for: {v}");
            assert_eq!(hook["timeout"].as_u64(), (event == "PreToolUse").then_some(build_lock::HOOK_TIMEOUT_SECS), "{v}");
        }
    }

    #[test]
    fn only_what_is_switched_on_is_started() {
        let off = Settings { conflict_guard: false, build_lock: false, output_filter: false, ..Default::default() };
        assert!(shell_groups(&off, &[], false).is_empty());
        assert_eq!(args(&shell_groups(&off, &[], true), "PreToolUse", "Bash"), [&json!(["hook", "shell", "search"])]);
        let g = shell_groups(&Settings { conflict_guard: true, ..off.clone() }, &[], false);
        assert_eq!(args(&g, "PreToolUse", "Bash"), [&json!(["hook", "shell", "commit", "edits"])]);
        assert!(g.iter().all(|(_, v)| v["hooks"][0].get("timeout").is_none()), "nothing waits for a build");
        assert!(args(&g, "PermissionDenied", "Bash").is_empty());
        let g = shell_groups(&off, &["PowerShell"], false);
        assert_eq!(g.len(), 1);
        assert_eq!(args(&g, "PreToolUse", "PowerShell"), [&json!(["hook", "shell", "rules"])]);
    }

    /// A CLI older than `args` runs `command` alone, in Git Bash.
    #[test]
    fn the_program_is_named_so_that_only_a_direct_start_finds_it() {
        let hook = entry(&["guard"]).unwrap();
        let exe = hook["command"].as_str().unwrap();
        assert!(Path::new(exe).is_file() && exe.contains('\\') && !exe.contains(['/', '\'', '"']), "{exe}");
        assert_eq!(hook["args"], json!(["hook", "guard"]));
    }

    #[test]
    fn a_refused_call_takes_no_lock_and_opens_no_window() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        // Another session's uncommitted edit.
        std::fs::write(r.path().join("a.rs"), "theirs\n").unwrap();
        store.add(&guard::Rec::new(guard::now(), "B", guard::Kind::Edit, guard::key(&r.path().join("a.rs").to_string_lossy())));
        let c = call(r.path(), "PreToolUse", "git add . && cargo build && git commit -m x");
        let parts = [Part::Commit, Part::Bulk, Part::Lock, Part::Edits];
        let out = before(&store, &c, &parts).expect("refused");
        assert!(refuses(&out) && out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("a.rs"), "{out}");
        assert_eq!((files(&s.path().join("locks")), files(&s.path().join("bash"))), (0, 0));
        assert_eq!(logged(&store), [("commit".into(), "deny".into()), ("bulk-output".into(), "pass".into())]);
        // Asked again it runs, with a warning, and now holds the lock.
        let out = before(&store, &c, &parts).expect("warned");
        assert!(!refuses(&out) && out["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("a.rs"), "{out}");
        assert_eq!(files(&s.path().join("locks")), 1);
        after(&store, &call(r.path(), "PostToolUse", "git add . && cargo build && git commit -m x"), &[Part::Lock], 2);
        assert_eq!(logged(&store).last().unwrap(), &("lock".into(), "released".into()));
    }

    #[test]
    fn a_plain_command_says_nothing_and_its_edits_are_recorded() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        let cmd = "sed -i s/a/b/ a.rs";
        assert_eq!(before(&store, &call(r.path(), "PreToolUse", cmd), &[Part::Commit, Part::Bulk, Part::Lock, Part::Edits]), None);
        std::fs::write(r.path().join("a.rs"), "b\n").unwrap();
        after(&store, &call(r.path(), "PostToolUse", cmd), &[Part::Lock, Part::Edits], guard_bash::now_ms());
        assert_eq!(store.records().iter().map(|e| (e.sid.as_str(), e.kind)).collect::<Vec<_>>(), [("A", guard::Kind::Edit)]);
        let names: Vec<(String, String)> = logged(&store);
        let wanted = [("commit", "pass"), ("bulk-output", "pass"), ("lock", "pass"), ("bash_pre", "opened"), ("lock", "pass"), ("bash_post", "recorded")];
        assert_eq!(names.iter().map(|(h, o)| (h.as_str(), o.as_str())).collect::<Vec<_>>(), wanted);
    }

    #[test]
    fn a_big_cat_runs_with_its_note_and_a_transcript_is_refused() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let store = Store::new(s.path());
        for name in ["big.txt", "t.jsonl"] {
            std::fs::write(r.path().join(name), "x".repeat(30_000)).unwrap();
        }
        let ask = |cmd: &str| before(&store, &call(r.path(), "PreToolUse", cmd), &[Part::Bulk, Part::Lock]);
        let note = ask("cat big.txt").expect("a note");
        assert!(!refuses(&note) && note["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("big.txt"), "{note}");
        assert_eq!(ask("cat big.txt"), None, "once a session");
        assert!(refuses(&ask("cat t.jsonl").unwrap()));
        let bulk: Vec<String> = logged(&store).into_iter().filter(|(h, _)| h == "bulk-output").map(|(_, o)| o).collect();
        assert_eq!(bulk, ["warn", "pass", "deny"]);
    }

    #[test]
    fn the_filter_gets_the_command_last() {
        let (r, s) = (repo(), tempfile::tempdir().unwrap());
        let (store, c) = (Store::new(s.path()), call(r.path(), "PreToolUse", "git status"));
        // What the filter itself says depends on this machine's permission rules.
        let out = before(&store, &c, &[Part::Commit, Part::Filter, Part::Edits]);
        assert_eq!(out, filter_cmd::reply_to(&c));
        assert_eq!(logged(&store), [("commit".into(), "pass".into()), ("bash_pre".into(), "opened".into())]);
    }

    #[test]
    fn a_rewritten_command_goes_through_rtk_and_ends_after_the_other_hooks() {
        let reply = |cmd: &str| json!({ "hookSpecificOutput": { "updatedInput": { "command": cmd, "timeout": 5 }, "additionalContext": "moved" } });
        let c = json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test", "timeout": 5 } });
        let looked = std::cell::Cell::new(0);
        let others = || {
            looked.set(looked.get() + 1);
            looked.get() < 3
        };
        let rtk = |c: &Value| Some(format!("rtk {}", c["tool_input"]["command"].as_str()?));
        assert_eq!(last_word(&c, reply("cargo test --target-dir x"), rtk, others), reply("rtk cargo test --target-dir x"));
        assert_eq!(looked.get(), 3, "until none of them runs");
        assert_eq!(last_word(&c, reply("ccx.exe filter -- git status"), |_| None, || false), reply("ccx.exe filter -- git status"));
    }

    #[test]
    fn several_replies_become_one() {
        let say = |fields: Value| json!({ "hookSpecificOutput": fields });
        let note = |t: &str| say(json!({ "hookEventName": "PreToolUse", "additionalContext": t }));
        let input = |cmd: &str| say(json!({ "hookEventName": "PreToolUse", "updatedInput": { "command": cmd }, "additionalContext": "moved" }));
        assert_eq!(join(&[]), None);
        assert_eq!(join(&[note("one"), note("two")]), Some(note("one\ntwo")));
        assert_eq!(join(&[note("one"), guard::deny("no".into()), guard::deny("nor this".into())]), Some(guard::deny("no\nnor this".into())));
        let filtered = say(json!({ "hookEventName": "PreToolUse", "permissionDecision": "allow", "permissionDecisionReason": "ok", "updatedInput": { "command": "c" } }));
        let out = join(&[note("one"), input("b"), filtered]).unwrap();
        let o = &out["hookSpecificOutput"];
        assert_eq!((&o["updatedInput"]["command"], &o["permissionDecision"], &o["additionalContext"]), (&json!("c"), &json!("allow"), &json!("one\nmoved")));
        // Nobody allowed the command the lock made.
        assert!(join(&[input("b")]).unwrap()["hookSpecificOutput"].get("permissionDecision").is_none());
    }
}
