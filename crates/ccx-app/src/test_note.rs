//! The test note (docs/design/agent-tools.md): after a failed test run, `ccx hook test-note` runs the failed tests
//! again, each alone, and adds to the call's result which are flaky and which are real.
//!
//! It runs on `PostToolUseFailure` and, as a run piped into `tail` exits 0, on `PostToolUse`, under an `if` rule that
//! starts it only for commands holding "test". The rerun holds the checkout's build lock. The note states facts and
//! gives no orders: what they mean is in [`PROMPT`], which goes into the system prompt. Claude only: Codex has no
//! event for a failed tool, so ChatGPT gets the same through `ccx check`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ccx_check::command::TestRun;
use ccx_check::exec::{self, Ran};
use ccx_check::history::History;
use ccx_check::output::{failures, Failure};
use ccx_check::rerun::{self, Verdict, MAX_RERUN};
use ccx_check::workspace::{Affected, Workspace, METADATA};
use ccx_check::{check, ordinal};
use serde_json::{json, Value};

use crate::build_lock::{self, Holder};
use crate::guard::{self, Store};

pub const MARKER: &str = "[ccx tests]";
/// Added to Claude's system prompt while the note is on.
pub const PROMPT: &str = "# Failed tests
When a test run fails, ccx runs the failed tests again, each alone, and adds what it saw to the result. A test that fails in the full run and passes alone is flaky: that is not failing work.
";
/// The hook's own timeout in `--settings`; [`LOCK_WAIT`] and [`RERUN`] together stay under it.
const HOOK_TIMEOUT_SECS: u64 = 300;
const LOCK_WAIT: Duration = Duration::from_secs(60);
const RERUN: Duration = Duration::from_secs(180);

/// The test run in a shell command: what to run again, where, and with which variables.
#[derive(Debug, PartialEq)]
struct Found {
    run: TestRun,
    cwd: PathBuf,
    env: Vec<(String, String)>,
}

/// The test run of `cmd`, after its `cd`s and variables. With several, the first one's place and variables are used,
/// and the whole workspace when their packages differ.
fn find(tool: &str, cmd: &str, cwd: &Path) -> Option<Found> {
    let assignment = |w: &str| w.split_once('=').filter(|(k, v)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !v.contains(['$', '`'])).map(|(k, v)| (k.to_owned(), v.to_owned()));
    let mut dir = cwd.to_path_buf();
    let mut exported: Vec<(String, String)> = Vec::new();
    let mut found: Option<Found> = None;
    for mut w in crate::shell::simple_commands(tool, cmd) {
        if w.first().is_some_and(|x| x == "export") {
            exported.extend(w.iter().skip(1).filter_map(|a| assignment(a)));
            continue;
        }
        let mut env = exported.clone();
        while w.first().is_some_and(|x| x.contains('=') && !x.starts_with('-')) {
            env.extend(assignment(&w.remove(0)));
        }
        build_lock::unwrap(&mut w);
        if w.first().is_some_and(|x| x == "cd") {
            if let Some(d) = w.get(1) {
                dir = guard::absolute(&dir, d);
            }
            continue;
        }
        let Some(run) = TestRun::parse(&w) else { continue };
        match &mut found {
            None => found = Some(Found { run, cwd: dir.clone(), env }),
            Some(f) if f.run.keep != run.keep => f.run.keep = vec!["--workspace".to_owned()],
            Some(_) => {}
        }
    }
    found
}

/// What the call printed: the `error` of a failed call, else what its result holds.
fn printed(payload: &Value) -> String {
    if let Some(e) = payload["error"].as_str() {
        return e.to_owned();
    }
    let r = &payload["tool_response"];
    match r.as_str() {
        Some(s) => s.to_owned(),
        None => ["stdout", "stderr", "output"].iter().filter_map(|k| r[*k].as_str()).collect::<Vec<_>>().join("\n"),
    }
}

/// How the failing test's package stands to the uncommitted files, as a sentence; `None` when nothing can be said.
fn related(failure: &Failure, workspace: &Workspace, changed: &Affected) -> Option<String> {
    if changed.all_because.is_none() && changed.changed.is_empty() {
        return None;
    }
    if let Some(file) = &changed.all_because {
        return Some(format!("`{file}` has uncommitted changes, which every package can see, so a race they brought in would also pass alone."));
    }
    let package = failure.package().map(str::to_owned).or_else(|| match workspace.owner(&workspace.root.join(&failure.at.as_ref()?.0)) {
        ccx_check::workspace::Owner::Package(p) => Some(p.to_owned()),
        _ => None,
    })?;
    let used: Vec<String> = workspace.uses(&package).into_iter().filter(|p| changed.changed.contains(p)).map(|p| format!("`{p}`")).collect();
    Some(if used.is_empty() {
        format!("No uncommitted change is in `{package}` or anything it uses.")
    } else {
        format!("Its package uses {}, with uncommitted changes, so a race they brought in would also pass alone.", used.join(" and "))
    })
}

/// The note's text. `flaky` holds each with how often it has done this here and the sentence about the changes.
fn text(flaky: &[(&Failure, u64, Option<String>)], real: &[&Failure], unknown: &[&Failure]) -> String {
    let n = flaky.len() + real.len() + unknown.len();
    let mut out = vec![if n == 1 { format!("{MARKER} The failed test was run again on its own.") } else { format!("{MARKER} The {n} failed tests were run again, each on its own.") }];
    if !flaky.is_empty() {
        out.push("Passed alone, so flaky:".into());
        out.extend(flaky.iter().map(|(f, times, about)| {
            let times = if *times > 1 { format!(" ({} time in this checkout)", ordinal(*times)) } else { String::new() };
            format!("- {}{times}{}", f.label(), about.as_ref().map_or_else(String::new, |a| format!(". {a}")))
        }));
    }
    for (head, list) in [("Failed again on its own:", real), ("Not checked:", unknown)] {
        if !list.is_empty() {
            out.push(head.into());
            out.extend(list.iter().map(|f| format!("- {}", f.label())));
        }
    }
    out.join("\n")
}

/// Decide and run for one hook payload. `cargo` runs cargo in a folder with variables, until a time; `sleep` waits for
/// the lock. Both are injected for tests.
fn note(store_dir: &Path, history: &History, payload: &Value, mut cargo: impl FnMut(&Path, &[String], &[(String, String)], Instant) -> Result<Ran, String>, mut sleep: impl FnMut(Duration)) -> (&'static str, Option<Value>) {
    let input = &payload["tool_input"];
    if payload["is_interrupt"].as_bool() == Some(true) || input["run_in_background"].as_bool() == Some(true) {
        return ("pass", None);
    }
    let (Some(cmd), Some(cwd), Some(sid)) = (input["command"].as_str(), payload["cwd"].as_str(), payload["session_id"].as_str()) else { return ("pass", None) };
    let tool = payload["tool_name"].as_str().unwrap_or("Bash");
    let Some(found) = find(tool, cmd, Path::new(cwd)) else { return ("pass", None) };
    let failed = failures(&printed(payload));
    if failed.is_empty() {
        return ("pass", None);
    }
    if failed.len() > MAX_RERUN {
        return ("many", None);
    }

    // The rerun builds and tests, so it waits its turn like any build; the call that just ended may still hold it.
    let now = guard::now();
    let me = Holder { sid: sid.to_owned(), id: format!("note:{}", payload["tool_use_id"].as_str().unwrap_or("")), cmd: "test note: failed tests again".into(), since: now, until: now + (RERUN + LOCK_WAIT).as_secs(), told: Vec::new() };
    let lock = build_lock::lock_for(store_dir, tool, cmd, Path::new(cwd));
    if let Some(lock) = &lock {
        let mut waited = Duration::ZERO;
        let step = Duration::from_millis(500);
        while lock.try_take(&me, true, guard::now()).is_some_and(|others| !others.is_empty()) {
            if waited >= LOCK_WAIT {
                return ("busy", None);
            }
            sleep(step);
            waited += step;
        }
    }
    let deadline = Instant::now() + RERUN;
    let verdicts = rerun::alone(&found.run, &failed, |args| cargo(&found.cwd, args, &found.env, deadline));
    if let Some(lock) = &lock {
        lock.release(&me.sid, &me.id);
    }
    if verdicts.iter().all(|v| *v == Verdict::Unknown) {
        return ("none", None);
    }

    let of = |wanted: Verdict| failed.iter().zip(&verdicts).filter(move |(_, v)| **v == wanted).map(|(f, _)| f);
    let flaky: Vec<&Failure> = of(Verdict::Flaky).collect();
    let checkout = guard::repo_root(&found.cwd).unwrap_or_else(|| found.cwd.clone());
    let counts = history.flaky(&checkout, &flaky.iter().map(|f| f.label()).collect::<Vec<_>>());
    // Only asked when there is something to say about it.
    let about = (!flaky.is_empty())
        .then(|| {
            let args: Vec<String> = METADATA.iter().map(|a| (*a).to_owned()).collect();
            let workspace = cargo(&found.cwd, &args, &found.env, Instant::now() + Duration::from_secs(30)).ok().filter(Ran::ok).and_then(|r| Workspace::from_metadata(&r.output).ok())?;
            let files: Vec<(String, PathBuf)> = check::changed_files(&checkout).ok()?.into_iter().map(|f| (f.clone(), checkout.join(f))).collect();
            let changed = workspace.affected(&files);
            Some((workspace, changed))
        })
        .flatten();
    let flaky: Vec<(&Failure, u64, Option<String>)> = flaky.into_iter().zip(counts).map(|(f, n)| (f, n, about.as_ref().and_then(|(w, c)| related(f, w, c)))).collect();
    let real: Vec<&Failure> = of(Verdict::Real).collect();
    let unknown: Vec<&Failure> = of(Verdict::Unknown).collect();
    let event = payload["hook_event_name"].as_str().unwrap_or("PostToolUseFailure");
    ("noted", Some(json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text(&flaky, &real, &unknown) } })))
}

/// `ccx hook test-note`: always exits 0; any failure prints nothing.
pub fn run_hook() -> i32 {
    let t = Instant::now();
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_TEST_NOTE").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let (Some(store_dir), Some(history)) = (Store::default_dir(), History::default_dir()) else { return 0 };
    let cargo = |cwd: &Path, args: &[String], env: &[(String, String)], deadline: Instant| exec::run("cargo", args, cwd, env, deadline);
    let (outcome, out) = std::panic::catch_unwind(|| note(&store_dir, &History::new(history), &v, cargo, std::thread::sleep)).unwrap_or(("panic", None));
    let chars = out.as_ref().and_then(|o| o["hookSpecificOutput"]["additionalContext"].as_str()).map_or(0, str::len);
    if let Some(o) = &out {
        let mut so = std::io::stdout();
        let _ = so.write_all(o.to_string().as_bytes());
        let _ = so.flush();
    }
    Store::new(&store_dir).log_tool(v["session_id"].as_str().unwrap_or(""), "test_note", outcome, t, chars, v["tool_name"].as_str());
    0
}

/// One rule per shell tool and event, so a command starts at most one process. The hook is waited for: its note has to
/// arrive with the result.
pub fn hook_groups(s: &crate::settings::Settings) -> Vec<(String, Value)> {
    let Some(mut hook) = crate::hooks::entry(&["test-note"]).filter(|_| s.test_note) else { return Vec::new() };
    hook["timeout"] = HOOK_TIMEOUT_SECS.into();
    let of = |event: &str, tool: &str| {
        let mut hook = hook.clone();
        hook["if"] = format!("{tool}(*test*)").into();
        (event.to_owned(), crate::hooks::group(tool, hook))
    };
    ["PostToolUse", "PostToolUseFailure"].iter().flat_map(|event| build_lock::TOOLS.map(|tool| of(event, tool))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../../fixtures/test-output/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    struct Fixture {
        repo: tempfile::TempDir,
        store: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Fixture {
            let f = Fixture { repo: tempfile::tempdir().unwrap(), store: tempfile::tempdir().unwrap() };
            assert!(ccx_git::run(f.repo.path(), &["init", "-q"]).unwrap().ok);
            f
        }
        fn write(&self, file: &str) {
            let p = self.repo.path().join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x\n").unwrap();
        }
        fn payload(&self, event: &str, cmd: &str) -> Value {
            let mut p = json!({ "session_id": "A", "tool_use_id": "t1", "cwd": self.repo.path().to_string_lossy(), "hook_event_name": event, "tool_name": "Bash", "tool_input": { "command": cmd } });
            if event == "PostToolUse" {
                p["tool_response"] = json!({ "stdout": fixture("nextest.txt"), "stderr": "" });
            } else {
                p["error"] = format!("Exit code 100\n{}", fixture("nextest.txt")).into();
            }
            p
        }
        /// Run the note with cargo answering from the fixtures; returns it with cargo's calls.
        fn note(&self, payload: &Value) -> (&'static str, String, Vec<String>) {
            let root = self.repo.path().to_string_lossy().replace('\\', "/");
            let mut calls = Vec::new();
            let history = History::new(self.store.path().join("check"));
            let (outcome, out) = note(
                self.store.path(),
                &history,
                payload,
                |_, args, _, _| {
                    calls.push(args.join(" "));
                    let packages = ["core", "slow"].map(|p| json!({ "name": format!("toy-{p}"), "manifest_path": format!("{root}/{p}/Cargo.toml"), "dependencies": [] }));
                    let meta = json!({ "workspace_root": root, "packages": packages });
                    Ok(Ran { code: Some(0), output: if args[0] == "metadata" { meta.to_string() } else { fixture("rerun-nextest.txt") } })
                },
                |_| {},
            );
            (outcome, out.map_or_else(String::new, |v| v["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_owned()), calls)
        }
    }

    #[test]
    fn a_failed_run_gets_the_note_and_the_lock_is_given_back() {
        let f = Fixture::new();
        f.write("core/src/lib.rs");
        let p = f.payload("PostToolUseFailure", "rtk cargo nextest run --workspace");
        let (outcome, note, calls) = f.note(&p);
        assert_eq!(outcome, "noted");
        assert_eq!(note, "[ccx tests] The 2 failed tests were run again, each on its own.\nPassed alone, so flaky:\n- toy-slow tests::needs_the_flag_free. No uncommitted change is in `toy-slow` or anything it uses.\nFailed again on its own:\n- toy-core tests::broken_sum");
        assert!(calls[0].starts_with("nextest run --workspace --no-fail-fast") && calls[0].contains("test(=tests::broken_sum)"), "{calls:?}");
        // No line of the note tells the agent what to do.
        assert!(!note.contains("do not") && !note.contains("must"));
        let lock = build_lock::lock_for(f.store.path(), "Bash", "cargo test", f.repo.path()).unwrap();
        let other = Holder { sid: "B".into(), id: "b".into(), cmd: String::new(), since: 0, until: u64::MAX, told: vec![] };
        assert_eq!(lock.try_take(&other, false, guard::now()).unwrap(), []);
        // The next time it says how often this has happened.
        assert!(f.note(&p).1.contains("needs_the_flag_free (2nd time in this checkout)"));
    }

    #[test]
    fn a_change_under_the_flaky_test_is_said() {
        let f = Fixture::new();
        f.write("slow/src/lib.rs");
        let (_, note, _) = f.note(&f.payload("PostToolUse", "cargo nextest run 2>&1 | tail -40"));
        assert!(note.contains("Its package uses `toy-slow`, with uncommitted changes"), "{note}");
    }

    #[test]
    fn nothing_to_say_runs_nothing() {
        let f = Fixture::new();
        let mut interrupted = f.payload("PostToolUseFailure", "cargo test");
        interrupted["is_interrupt"] = true.into();
        let mut green = f.payload("PostToolUse", "cargo test");
        green["tool_response"] = json!({ "stdout": "test result: ok. 3 passed; 0 failed" });
        for p in [interrupted, green, f.payload("PostToolUseFailure", "cat test.log"), f.payload("PostToolUseFailure", "cargo test -- --ignored")] {
            let (outcome, note, calls) = f.note(&p);
            assert_eq!((outcome, note.as_str(), calls.len()), ("pass", "", 0));
        }
    }

    #[test]
    fn a_busy_checkout_is_left_alone() {
        let f = Fixture::new();
        let other = Holder { sid: "B".into(), id: "b".into(), cmd: "cargo test".into(), since: guard::now(), until: u64::MAX, told: vec![] };
        build_lock::lock_for(f.store.path(), "Bash", "cargo test", f.repo.path()).unwrap().force(&other);
        let (outcome, _, calls) = f.note(&f.payload("PostToolUseFailure", "cargo test"));
        assert_eq!((outcome, calls.len()), ("busy", 0));
    }

    #[test]
    fn the_command_is_read_past_folders_variables_and_wrappers() {
        let cwd = Path::new("C:/w");
        let f = find("Bash", "cd sub && CARGO_TARGET_DIR=D:/t RUSTFLAGS=$X rtk cargo test -p a 2>&1 | tail -3", cwd).unwrap();
        assert_eq!((f.cwd, f.env, f.run.keep), (cwd.join("sub"), vec![("CARGO_TARGET_DIR".to_owned(), "D:/t".to_owned())], vec!["-p".to_owned(), "a".to_owned()]));
        let f = find("PowerShell", "$env:CARGO_TARGET_DIR='D:/t'; & 'C:/x/ccx.exe' filter -- cargo nextest run", cwd).unwrap();
        assert_eq!(f.env, [("CARGO_TARGET_DIR".to_owned(), "D:/t".to_owned())]);
        assert_eq!(find("Bash", "cargo test -p a && cargo test -p b", cwd).unwrap().run.keep, ["--workspace"]);
        assert_eq!(find("Bash", "cargo build", cwd), None);
    }

    #[test]
    fn one_waited_for_rule_per_tool_and_event() {
        let on = crate::settings::Settings { test_note: true, ..Default::default() };
        assert!(hook_groups(&crate::settings::Settings { test_note: false, ..on.clone() }).is_empty());
        let g = hook_groups(&on);
        assert_eq!(g.iter().map(|(e, v)| format!("{e} {}", v["hooks"][0]["if"].as_str().unwrap())).collect::<Vec<_>>(), ["PostToolUse Bash(*test*)", "PostToolUse PowerShell(*test*)", "PostToolUseFailure Bash(*test*)", "PostToolUseFailure PowerShell(*test*)"]);
        assert!(g.iter().all(|(_, v)| v["hooks"][0]["async"].is_null()));
        assert!(PROMPT.len() < 280, "rides along with every call: {} bytes", PROMPT.len());
        assert!((LOCK_WAIT + RERUN).as_secs() < HOOK_TIMEOUT_SECS);
    }
}
