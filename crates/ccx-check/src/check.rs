//! `ccx check`: test what the uncommitted files can affect, say only what really fails, and answer at once when
//! nothing has changed since it last passed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::command::{Runner, TestRun};
use crate::exec::{self, Ran};
use crate::history::{Green, History};
use crate::output::{failures, lines, Failure};
use crate::rerun::{self, Verdict};
use crate::workspace::{Affected, Workspace, METADATA};
use crate::{ordinal, plural};

/// Failures printed with their message and source; the rest are named.
const BLOCKS: usize = 8;
/// Source lines shown on each side of a panic.
const AROUND: u32 = 3;
/// Lines of a build error that are printed.
const ERROR_LINES: usize = 120;

pub struct Config<'a> {
    /// The checkout's root (the folder with `.git`).
    pub root: &'a Path,
    pub history: &'a History,
    /// Test every package, changed or not.
    pub all: bool,
    pub now: u64,
}

#[derive(Debug, PartialEq)]
pub struct Report {
    pub text: String,
    /// 0 passed, 1 failed, 2 could not check.
    pub code: i32,
    /// For the usage log.
    pub outcome: &'static str,
}

fn report(code: i32, outcome: &'static str, text: String) -> Report {
    Report { text: format!("ccx check: {text}"), code, outcome }
}

/// The files git reports as changed, staged or untracked, relative to `root`.
pub fn changed_files(root: &Path) -> Result<Vec<String>, String> {
    let out = ccx_git::run(root, &["status", "--porcelain", "-z", "--untracked-files=all"])?;
    if !out.ok {
        return Err(format!("git status failed: {}", out.stderr.trim()));
    }
    let mut files = Vec::new();
    let mut entries = out.stdout.split('\0').filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        let (Some(status), Some(path)) = (entry.get(..2), entry.get(3..)) else { continue };
        files.push(path.to_owned());
        // A rename or copy is followed by the path it came from, without a status.
        if status.contains(['R', 'C']) {
            files.extend(entries.next().map(str::to_owned));
        }
    }
    Ok(files)
}

/// Git's tree of the working files as they are, built in an index of its own so the real one is not touched.
fn work_tree(root: &Path) -> Option<String> {
    let git_dir = ccx_git::run(root, &["rev-parse", "--absolute-git-dir"]).ok().filter(|o| o.ok)?;
    let git_dir = PathBuf::from(git_dir.stdout.trim());
    let index = git_dir.join(format!("ccx-check-{}.index", std::process::id()));
    // Starting from the real index lets git skip every file whose size and time are as recorded.
    let _ = std::fs::copy(git_dir.join("index"), &index);
    let env = [("GIT_INDEX_FILE".to_owned(), index.to_string_lossy().into_owned())];
    let git = |args: &[&str]| exec::run("git", &args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>(), root, &env, Instant::now() + Duration::from_secs(120)).ok().filter(Ran::ok);
    let tree = git(&["-c", "core.safecrlf=false", "add", "-A"]).and_then(|_| git(&["write-tree"]));
    let _ = std::fs::remove_file(&index);
    tree?.output.lines().map(str::trim).find(|l| l.len() >= 40 && l.bytes().all(|b| b.is_ascii_hexdigit())).map(str::to_owned)
}

fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        _ => format!("{} h ago", secs / 3600),
    }
}

fn list(names: &BTreeSet<String>) -> String {
    names.iter().cloned().collect::<Vec<_>>().join(", ")
}

/// What was tested and why, e.g. `Tested a, b (changed: a)`.
fn tested(a: &Affected, all: bool) -> String {
    match &a.all_because {
        Some(file) => format!("Tested every package, because `{file}` changed"),
        None if all => "Tested every package".into(),
        None if a.changed.is_empty() => format!("Tested {}", list(&a.test)),
        None => format!("Tested {} (changed: {})", list(&a.test), list(&a.changed)),
    }
}

/// `N tests` from the runner's own totals, when it printed any.
fn count(output: &str) -> Option<usize> {
    let mut total = 0;
    let mut seen = false;
    for l in lines(output) {
        let t = l.trim_start();
        if t.starts_with("Summary [") {
            return t.split_once("] ")?.1.split_whitespace().next()?.split('/').next()?.parse().ok();
        }
        if let Some(rest) = t.strip_prefix("test result: ").and_then(|r| r.split_once(". ")) {
            seen = true;
            total += rest.1.split(';').filter_map(|p| p.trim().strip_suffix(" passed").or_else(|| p.trim().strip_suffix(" failed"))).filter_map(|n| n.parse::<usize>().ok()).sum::<usize>();
        }
    }
    seen.then_some(total)
}

/// The source around line `row` of `file`, the panic's line marked.
fn source(root: &Path, file: &str, row: u32) -> Option<String> {
    let text = std::fs::read_to_string(root.join(file)).ok()?;
    let shown: Vec<String> = text.lines().zip(1u32..).filter(|(_, n)| n.abs_diff(row) <= AROUND).map(|(l, n)| format!("  {}{n:>5} | {l}", if n == row { '>' } else { ' ' })).collect();
    (!shown.is_empty()).then(|| format!("  {file}\n{}", shown.join("\n")))
}

fn block(root: &Path, f: &Failure) -> String {
    let mut out = vec![format!("--- {}", f.label())];
    out.extend(f.panic.iter().map(|l| format!("  {l}")));
    out.extend(f.at.as_ref().and_then(|(file, row)| source(root, file, *row)));
    out.join("\n")
}

/// The part of a failed build's output that says what is wrong: from the first error on, without progress lines.
/// Returns it and whether anything was cut off.
fn errors(output: &str) -> (String, bool) {
    let progress = |l: &str| l.starts_with(' ') && ["Compiling", "Checking", "Finished", "Running", "Blocking", "Downloading", "Downloaded"].iter().any(|p| l.trim_start().starts_with(p));
    // nextest ends with the cargo command it ran, which says nothing about the errors.
    let all: Vec<String> = lines(output).filter(|l| !progress(l) && !l.starts_with("error: command `")).collect();
    let start = all.iter().position(|l| l.starts_with("error")).unwrap_or_else(|| all.len().saturating_sub(ERROR_LINES));
    let end = all.len().min(start + ERROR_LINES);
    (all[start..end].join("\n"), end < all.len())
}

/// Print a failure that names no test: the build's errors, with the whole output kept in a file when it is cut.
fn other_failure(cfg: &Config, what: &str, output: &str) -> Report {
    let (mut text, cut) = errors(output);
    if cut {
        let file = cfg.history.dir().join("last.txt");
        if std::fs::create_dir_all(cfg.history.dir()).is_ok() && std::fs::write(&file, output).is_ok() {
            text = format!("{text}\n[more in {}]", file.display());
        }
    }
    report(1, "failed", format!("FAILED. {what}\n\n{text}"))
}

/// Run the check. `cargo` runs cargo in the folder the command was given in; `others` says whether a file holds only
/// other sessions' changes, which are then left out.
pub fn check(cfg: &Config, cargo: &mut dyn FnMut(&[String]) -> Result<Ran, String>, others: &dyn Fn(&Path) -> bool) -> Report {
    let started = Instant::now();
    let args = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let workspace = match cargo(&args(&METADATA)) {
        Ok(r) if r.ok() => Workspace::from_metadata(&r.output),
        Ok(r) => Err(lines(&r.output).find(|l| l.starts_with("error")).unwrap_or_else(|| "cargo metadata failed".into())),
        Err(e) => Err(e),
    };
    let workspace = match workspace {
        Ok(w) => w,
        Err(e) => return report(2, "unsupported", format!("only cargo projects so far. {e}")),
    };
    let affected = if cfg.all {
        Affected { test: workspace.names(), ..Default::default() }
    } else {
        let files = match changed_files(cfg.root) {
            Ok(f) => f,
            Err(e) => return report(2, "unsupported", e),
        };
        let mine: Vec<(String, PathBuf)> = files.iter().map(|f| (f.clone(), cfg.root.join(f))).filter(|(_, p)| !others(p)).collect();
        if mine.is_empty() {
            let what = if files.is_empty() { "nothing uncommitted to test" } else { "the uncommitted files hold only other sessions' changes, so there is nothing of yours to test" };
            return report(0, "nothing", format!("{what}. `ccx check --all` runs every test."));
        }
        workspace.affected(&mine)
    };
    if affected.test.is_empty() {
        return report(0, "nothing", "nothing to test: no uncommitted file is in a package or read by one.".into());
    }
    let every = affected.test == workspace.names();
    let tree = work_tree(cfg.root);
    // `--all` always runs.
    if let Some(g) = cfg.history.green(cfg.root).filter(|g| !cfg.all && Some(&g.tree) == tree.as_ref() && affected.test.iter().all(|p| g.packages.contains(p))) {
        return report(0, "cached", format!("passed {} and no file has changed since ({}).", ago(cfg.now.saturating_sub(g.at)), list(&affected.test)));
    }

    // Programs other packages' tests run, which building the tests does not rebuild.
    for p in affected.changed.iter().filter(|p| workspace.is_used_by_tests(p)) {
        match cargo(&args(&["build", "--color", "never", "-p", p])) {
            Ok(r) if r.ok() => {}
            Ok(r) => return other_failure(cfg, &format!("`cargo build -p {p}` failed."), &r.output),
            Err(e) => return report(2, "unsupported", e),
        }
    }
    let runner = if cargo(&args(&["nextest", "--version"])).is_ok_and(|r| r.ok()) { Runner::Nextest } else { Runner::Cargo };
    let mut command = match runner {
        // The whole workspace is built, as a full run builds it, so the two share their build; only the tests differ.
        Runner::Nextest => args(&["nextest", "run", "--workspace", "--no-fail-fast", "--color", "never", "--status-level", "fail", "--no-tests", "pass"]),
        Runner::Cargo => args(&["test", "--no-fail-fast", "--color", "never"]),
    };
    let keep = match runner {
        Runner::Cargo if !every => affected.test.iter().flat_map(|p| ["-p".to_owned(), p.clone()]).collect(),
        _ => vec!["--workspace".to_owned()],
    };
    match runner {
        Runner::Cargo => command.extend(keep.clone()),
        Runner::Nextest if !every => command.extend(["-E".to_owned(), affected.test.iter().map(|p| format!("package(={p})")).collect::<Vec<_>>().join(" | ")]),
        Runner::Nextest => {}
    }
    let ran = match cargo(&command) {
        Ok(r) => r,
        Err(e) => return report(2, "unsupported", e),
    };
    let what = tested(&affected, cfg.all);
    let took = |at: Instant| format!("{} s", at.elapsed().as_secs());
    let passed = |history: &History| {
        // Only for the files that were tested: an edit made while the tests ran is not covered.
        if let Some(t) = tree.clone().filter(|t| work_tree(cfg.root).as_ref() == Some(t)) {
            history.set_green(cfg.root, &Green { tree: t, packages: affected.test.iter().cloned().collect(), at: cfg.now + started.elapsed().as_secs() });
        }
    };
    if ran.ok() {
        passed(cfg.history);
        let n = count(&ran.output).map_or_else(String::new, |n| format!(": {}", plural(n, "test")));
        return report(0, "passed", format!("passed. {what}{n} in {}.", took(started)));
    }
    if ran.code.is_none() {
        return other_failure(cfg, "The tests did not finish in time and were stopped.", &ran.output);
    }
    let failed = failures(&ran.output);
    // Something besides named tests went wrong: the build, or a test program that died.
    let beyond = match runner {
        Runner::Nextest => ran.code != Some(100),
        Runner::Cargo => ran.output.contains("process didn't exit successfully"),
    };
    if failed.is_empty() {
        return other_failure(cfg, &format!("{what}."), &ran.output);
    }
    let run = TestRun { runner, toolchain: None, keep };
    let verdicts = rerun::alone(&run, &failed, |a| cargo(a));
    let flaky: Vec<&Failure> = failed.iter().zip(&verdicts).filter(|(_, v)| **v == Verdict::Flaky).map(|(f, _)| f).collect();
    let real: Vec<&Failure> = failed.iter().zip(&verdicts).filter(|(_, v)| **v != Verdict::Flaky).map(|(f, _)| f).collect();
    let counts = cfg.history.flaky(cfg.root, &flaky.iter().map(|f| f.label()).collect::<Vec<_>>());
    let flaky_line = (!flaky.is_empty()).then(|| {
        let names = flaky.iter().zip(&counts).map(|(f, n)| if *n > 1 { format!("{} ({} time here)", f.label(), ordinal(*n)) } else { f.label() }).collect::<Vec<_>>().join(", ");
        format!("Failed in the full run and passed alone, so flaky, not failing work: {names}.")
    });
    if real.is_empty() && !beyond {
        passed(cfg.history);
        return report(0, "flaky", format!("passed. {what} in {}.\n{}", took(started), flaky_line.unwrap_or_default()));
    }
    if real.is_empty() {
        return other_failure(cfg, &format!("{what}. {}", flaky_line.unwrap_or_default()), &ran.output);
    }
    let again = real.iter().all(|f| failed.iter().zip(&verdicts).any(|(g, v)| g == *f && *v == Verdict::Real));
    let head = format!("FAILED. {} {}{}. {what} in {}.", plural(real.len(), "test"), if real.len() == 1 { "fails" } else { "fail" }, if again { " (also alone)" } else { "" }, took(started));
    let mut parts = vec![head];
    parts.extend(flaky_line);
    parts.extend(real.iter().take(BLOCKS).map(|f| block(&workspace.root, f)));
    if real.len() > BLOCKS {
        parts.push(format!("Also failing: {}.", real[BLOCKS..].iter().map(|f| f.label()).collect::<Vec<_>>().join(", ")));
    }
    report(1, "failed", parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::tests::metadata;

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{}/../../fixtures/test-output/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn ok(output: &str) -> Ran {
        Ran { code: Some(0), output: output.into() }
    }

    struct Repo {
        dir: tempfile::TempDir,
        store: tempfile::TempDir,
    }

    impl Repo {
        fn new() -> Repo {
            let r = Repo { dir: tempfile::tempdir().unwrap(), store: tempfile::tempdir().unwrap() };
            r.git(&["init", "-q"]);
            r.write("core/src/lib.rs", "// 1\n// 2\n// 3\n// 4\n// 5\n// 6\n// 7\n// 8\n// 9\n// 10\n// 11\n// 12\n// 13\nassert_eq!(add(2, 2), 5);\n// 15\n");
            r.write("slow/src/lib.rs", "// slow\n");
            r.git(&["add", "-A"]);
            r.git(&["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "start"]);
            r
        }
        fn git(&self, args: &[&str]) {
            assert!(ccx_git::run(self.dir.path(), args).unwrap().ok, "{args:?}");
        }
        fn write(&self, file: &str, text: &str) {
            let p = self.dir.path().join(file);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
        /// Run the check with `run` as the test run's result; returns the report and cargo's calls after metadata.
        fn check(&self, run: Ran, others: &[&str]) -> (Report, Vec<String>) {
            let history = History::new(self.store.path());
            let cfg = Config { root: self.dir.path(), history: &history, all: false, now: 1000 };
            let mut calls = Vec::new();
            let r = check(
                &cfg,
                &mut |a: &[String]| {
                    let line = a.join(" ");
                    if line.starts_with("metadata") {
                        return Ok(ok(&metadata(self.dir.path())));
                    }
                    calls.push(line.clone());
                    Ok(match () {
                        () if line.starts_with("nextest --version") || line.starts_with("build") => ok(""),
                        () if line.contains("--test-threads 1") => Ran { code: Some(100), output: fixture("rerun-nextest.txt").replace("toy-", "") },
                        () => run.clone(),
                    })
                },
                &|p| others.iter().any(|o| p.ends_with(o)),
            );
            (r, calls)
        }
    }

    #[test]
    fn a_pass_is_remembered_until_a_file_changes() {
        let r = Repo::new();
        let (none, calls) = r.check(ok(""), &[]);
        assert_eq!((none.code, none.outcome, calls.len()), (0, "nothing", 0), "{}", none.text);
        r.write("core/src/new.rs", "fn f() {}\n");
        let (first, calls) = r.check(ok("     Summary [ 1.0s] 4 tests run: 4 passed, 0 skipped\n"), &[]);
        assert_eq!((first.code, first.outcome), (0, "passed"), "{}", first.text);
        assert!(first.text.contains("Tested core, docs, mid (changed: core): 4 tests in "), "{}", first.text);
        assert!(calls[1].ends_with("-E package(=core) | package(=docs) | package(=mid)"), "{calls:?}");
        let (again, calls) = r.check(ok(""), &[]);
        assert_eq!((again.outcome, calls.len()), ("cached", 0), "{}", again.text);
        // Committing changes no file, so nothing is left to test; an edit does.
        r.write("core/src/new.rs", "fn g() {}\n");
        assert_eq!(r.check(ok(""), &[]).0.outcome, "passed");
        assert!(ccx_git::run(r.dir.path(), &["diff", "--cached", "--name-only"]).unwrap().stdout.is_empty(), "the real index is untouched");
    }

    #[test]
    fn real_failures_are_shown_with_their_source_and_flaky_ones_named() {
        let r = Repo::new();
        r.write("core/src/extra.rs", "\n");
        let failing = Ran { code: Some(100), output: fixture("nextest.txt").replace("toy-", "") };
        let (report, calls) = r.check(failing, &[]);
        assert_eq!((report.code, report.outcome), (1, "failed"));
        let t = &report.text;
        assert!(t.starts_with("ccx check: FAILED. 1 test fails (also alone)."), "{t}");
        assert!(t.contains("passed alone, so flaky, not failing work: slow tests::needs_the_flag_free."), "{t}");
        assert!(t.contains("--- core tests::broken_sum") && t.contains("  left: 4") && t.contains(">   14 | assert_eq!(add(2, 2), 5);"), "{t}");
        assert_eq!(calls.len(), 3, "{calls:?}");
    }

    #[test]
    fn a_broken_build_prints_the_errors() {
        let r = Repo::new();
        r.write("mock/src/main.rs", "\n");
        let (report, calls) = r.check(Ran { code: Some(101), output: "   Compiling mid v0.1.0\nerror[E0425]: cannot find value `x`\n --> mid/src/lib.rs:2:5\n".into() }, &[]);
        assert_eq!(report.code, 1);
        assert!(report.text.contains("error[E0425]") && !report.text.contains("Compiling"), "{}", report.text);
        // A program other packages' tests run is built first.
        assert_eq!(calls[0], "build --color never -p mock");
    }

    #[test]
    fn other_sessions_files_are_left_out() {
        let r = Repo::new();
        r.write("slow/src/theirs.rs", "\n");
        let (report, calls) = r.check(ok(""), &["theirs.rs"]);
        assert_eq!((report.outcome, calls.len()), ("nothing", 0));
        assert!(report.text.contains("only other sessions' changes"), "{}", report.text);
    }

    #[test]
    fn renames_list_both_paths() {
        let r = Repo::new();
        r.git(&["mv", "slow/src/lib.rs", "slow/src/main.rs"]);
        r.write("a b.rs", "\n");
        let mut files = changed_files(r.dir.path()).unwrap();
        files.sort();
        assert_eq!(files, ["a b.rs", "slow/src/lib.rs", "slow/src/main.rs"]);
    }

    #[test]
    fn counts_come_from_the_runner() {
        assert_eq!(count("     Summary [   1.5s] 5 tests run: 3 passed, 2 failed, 0 skipped"), Some(5));
        assert_eq!(count(&fixture("cargo-test.txt")), Some(5));
        assert_eq!(count("error"), None);
    }
}
