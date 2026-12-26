//! `ccx check [--all] [--session <id>]`: test what this session's uncommitted files can affect (`ccx_check::check`,
//! docs/design/agent-tools.md), and put `ccx` where the agent's shell finds it.

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use ccx_check::check::{check, Config};
use ccx_check::exec;
use ccx_check::history::History;

use crate::guard::{self, Kind, Store};

const USAGE: &str = "usage: ccx check [--all] [--session <id>]\n  tests what the uncommitted files can affect; --all runs every test";
/// Longest the tests may take. The agent's own tool timeout usually ends a run well before this.
const LIMIT: Duration = Duration::from_secs(30 * 60);
/// The rule a project can put in its `CLAUDE.md` or `AGENTS.md` so agents use the check (ccx never writes it there).
pub const RULE: &str = "Before a commit run `ccx check` (it tests what your uncommitted files can affect; in PowerShell `ccx check | Out-String`). Where `ccx` is not found, run the full tests.";

/// Does `file` hold only changes of sessions other than `me`, going by the guard's record?
fn only_others(store: &Store, root: &Path, me: &str, file: &Path) -> bool {
    let recs = store.records();
    let path = guard::key(&file.to_string_lossy());
    let edits: Vec<_> = guard::pending(&recs, &path).into_iter().filter(|r| r.kind == Kind::Edit).collect();
    if edits.is_empty() || edits.iter().any(|r| r.sid == me) {
        return false;
    }
    // An edit older than the last commit of the file is in it already.
    let Ok(rel) = file.strip_prefix(root) else { return false };
    let since = guard::settled(root, &rel.to_string_lossy().replace('\\', "/"), &path, &recs);
    edits.iter().any(|r| r.ts >= since)
}

/// `ccx check`: exit 0 passed, 1 failed, 2 for a usage error or a project it cannot check.
pub fn run(args: Vec<String>) -> i32 {
    let t = Instant::now();
    let fail = |text: &str| {
        let _ = writeln!(std::io::stderr(), "ccx check: {text}");
        2
    };
    let (mut all, mut session) = (false, None);
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--all" => all = true,
            "--session" => session = args.next(),
            "-h" | "--help" => {
                let _ = writeln!(std::io::stdout(), "{USAGE}");
                return 0;
            }
            _ => return fail(&format!("unknown argument `{a}`\n{USAGE}")),
        }
    }
    let Ok(cwd) = std::env::current_dir() else { return fail("no working directory") };
    let Some(root) = guard::repo_root(&cwd) else { return fail("not in a git repository") };
    let (Some(store_dir), Some(history)) = (Store::default_dir(), History::default_dir()) else { return fail("no APPDATA folder") };
    let store = Store::new(store_dir);
    let settings = crate::settings::Settings::load();
    let session = session.filter(|s| !s.is_empty()).or_else(|| crate::commit_mine::shell_session(|k| std::env::var(k).ok()));
    let ledger = settings.conflict_guard && std::env::var_os("CCX_NO_GUARD").is_none();
    if let Some(sid) = session.as_deref().filter(|_| ledger) {
        // Shell edits made earlier in this same call reach the record only when the call ends (see `commit_mine`).
        crate::guard_bash::record_open(&store, sid, &root, Duration::from_secs(2));
    }
    // The setting off means no picking: every test runs.
    let history = History::new(history);
    let config = Config { root: &root, history: &history, all: all || !settings.ccx_check, now: guard::now() };
    let deadline = Instant::now() + LIMIT;
    let report = check(&config, &mut |a| exec::run("cargo", a, &cwd, &[], deadline), &|file| session.as_deref().is_some_and(|me| ledger && only_others(&store, &root, me, file)));
    let _ = writeln!(std::io::stdout(), "{}", report.text);
    store.log(session.as_deref().unwrap_or(""), "check", report.outcome, t, report.text.len());
    report.code
}

/// The `PATH` for an agent's process with the folder of `ccx.exe` at its end, so `ccx check` is found. `env` holds the
/// variables already set for it. `None` when the folder is on it, or `exe` is not ccx.
pub fn path_with_ccx(env: &[(OsString, OsString)], exe: &Path, system: Option<OsString>) -> Option<OsString> {
    if !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ccx.exe")) {
        return None;
    }
    let dir = exe.parent()?;
    let current = env.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.clone()).or(system).unwrap_or_default();
    let mut parts: Vec<_> = std::env::split_paths(&current).collect();
    if parts.iter().any(|p| guard::key(&p.to_string_lossy()) == guard::key(&dir.to_string_lossy())) {
        return None;
    }
    // Last, so nothing else in that folder can stand in for a program of the same name.
    parts.push(dir.to_path_buf());
    std::env::join_paths(parts).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guard::Rec;

    #[test]
    fn only_another_sessions_edit_leaves_a_file_out() {
        let (repo, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(ccx_git::run(repo.path(), &["init", "-q"]).unwrap().ok);
        let store = Store::new(dir.path());
        let edit = |sid: &str, name: &str| store.add(&Rec::new(guard::now(), sid, Kind::Edit, guard::key(&repo.path().join(name).to_string_lossy())));
        edit("B", "theirs.rs");
        edit("B", "both.rs");
        edit("A", "both.rs");
        let left_out = |name: &str| only_others(&store, repo.path(), "A", &repo.path().join(name));
        assert_eq!([left_out("theirs.rs"), left_out("both.rs"), left_out("nobody.rs")], [true, false, false]);
    }

    #[test]
    fn the_exe_folder_goes_to_the_end_of_path_once() {
        let env = [(OsString::from("Path"), OsString::from(r"C:\a;C:\b"))];
        let exe = Path::new(r"C:\Apps\ccx\ccx.exe");
        assert_eq!(path_with_ccx(&env, exe, None), Some(r"C:\a;C:\b;C:\Apps\ccx".into()));
        assert_eq!(path_with_ccx(&[], exe, Some(r"C:\apps\ccx;C:\a".into())), None);
        assert_eq!(path_with_ccx(&env, Path::new(r"C:\t\ccx_app-123.exe"), None), None);
    }
}
