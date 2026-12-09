use super::*;
use std::path::PathBuf;

fn w(s: &str) -> Vec<String> {
    split_words(s).unwrap()
}

#[test]
fn classify_git_and_cargo() {
    assert_eq!(classify(&w("git status")), Some(FilterId::GitStatus));
    assert_eq!(classify(&w("git -C sub --no-pager log -n 5")), Some(FilterId::GitLog));
    assert_eq!(classify(&w("git -c core.pager=cat show HEAD")), Some(FilterId::GitDiff));
    assert_eq!(classify(&w("C:/Program\\ Files/Git/cmd/git.exe diff")), Some(FilterId::GitDiff));
    assert_eq!(classify(&w("cargo +nightly test -p x")), Some(FilterId::CargoTest));
    assert_eq!(classify(&w("cargo clippy --all")), Some(FilterId::CargoBuild));
    assert_eq!(classify(&w("git commit -m x")), None);
    assert_eq!(classify(&w("cargo run")), None);
    // Git Bash's own tools are never wrapped (argument path conversion).
    assert_eq!(classify(&w("grep -r foo .")), None);
    assert_eq!(classify(&w("ls")), None);
}

#[test]
fn classify_dotnet_and_test_runners() {
    for (cmd, id) in [
        ("dotnet build -c Release", FilterId::DotnetBuild),
        ("dotnet test Lib.Tests", FilterId::DotnetTest),
        ("pytest -q tests", FilterId::Pytest),
        ("python -m pytest -k add", FilterId::Pytest),
        (".venv/Scripts/python.exe -u -m pytest", FilterId::Pytest),
        ("npm test", FilterId::JsTest),
        ("npm run test:unit -- --run", FilterId::JsTest),
        ("pnpm vitest run", FilterId::JsTest),
        ("npx jest src", FilterId::JsTest),
        ("vitest run", FilterId::JsTest),
    ] {
        assert_eq!(classify(&w(cmd)), Some(id), "{cmd}");
    }
    // Not runners, or runs that wait for input or never end.
    for cmd in ["dotnet run", "dotnet watch test", "python app.py -m pytest", "python -m pip install x", "pytest --pdb", "npm install", "npm run build", "npx tsc", "npm test -- --watch", "vitest watch", "jest --watchAll"] {
        assert_eq!(classify(&w(cmd)), None, "{cmd}");
    }
}

#[test]
fn runner_filters_keep_what_failed() {
    let raw = "tests/a.py ..F.. [ 50%]\ntests/b.py ..... [100%]\ntests/c.py::t FAILED [100%]\ntests/c.py::u SKIPPED [100%]\n";
    assert_eq!(filter(FilterId::Pytest, raw, 1).text, "tests/a.py ..F.. [ 50%]\ntests/c.py::t FAILED [100%]\ntests/c.py::u SKIPPED [100%]\n");
    // xunit's early line stays when no `Failed` block follows (a crash mid-run).
    let raw = "[xUnit.net 00:00:00.27]     A.B [FAIL]\n";
    assert_eq!(filter(FilterId::DotnetTest, raw, 1).text, raw);
}

#[test]
fn wrap_target_only_takes_simple_commands() {
    assert_eq!(wrap_target("git status"), Some(FilterId::GitStatus));
    assert_eq!(wrap_target("  cargo test -p ccx-filter -- --nocapture "), Some(FilterId::CargoTest));
    assert_eq!(wrap_target("git log --format='%h %s' -n 3"), Some(FilterId::GitLog));
    for c in [
        "git status | head",
        "cargo build && cargo test",
        "git diff > out.txt",
        "git log $REF",
        "git show $(git rev-parse HEAD)",
        "CCX_RAW=1 git status",
        "rtk git status",
        "ccx filter -- git status",
        "'C:/x/ccx.exe' filter -- git status",
        "git status; ls",
        "cargo test 2>&1",
        "git log -n 1\ngit status",
        "git commit -m 'unterminated",
        "",
    ] {
        assert_eq!(wrap_target(c), None, "{c}");
    }
}

#[test]
fn split_words_quotes() {
    assert_eq!(w(r#"a 'b c' "d \"e\" \q" f\ g"#), vec!["a", "b c", r#"d "e" \q"#, "f g"]);
    assert_eq!(split_words("a 'b"), None);
    assert_eq!(w("''"), vec![""]);
}

#[test]
fn generic_strips_ansi_redraws_and_folds_repeats() {
    let raw = "\x1b[32mok\x1b[0m\r\nprogress 10%\rprogress 50%\rprogress 100%\n\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\\nsame\nsame\nsame\nsame\n\n\n\nend   \n\n";
    let f = filter(FilterId::Generic, raw, 0);
    assert_eq!(f.text, "ok\nprogress 100%\nlink\nsame (×4)\n\nend\n");
    assert!(!f.lossy);
}

#[test]
fn long_output_keeps_head_tail_and_errors() {
    let mut raw = String::new();
    for i in 0..1000 {
        if i == 500 {
            raw.push_str("ERROR: disk full\n");
        } else {
            raw.push_str(&format!("line {i}\n"));
        }
    }
    let f = filter(FilterId::Generic, &raw, 0);
    assert!(f.lossy);
    assert!(f.text.starts_with("line 0\n"));
    assert!(f.text.ends_with("line 999\n"));
    assert!(f.text.contains("line 498\nline 499\nERROR: disk full\nline 501\nline 502\n"));
    assert!(f.text.contains("… 398 lines elided …"));
    assert!(f.text.contains("… 417 lines elided …"));
    // A failing command keeps twice as much.
    let failed = filter(FilterId::Generic, &raw, 1);
    assert!(failed.text.lines().count() > f.text.lines().count());
}

#[test]
fn short_output_is_never_capped() {
    let raw: String = (0..150).map(|i| format!("{i}\n")).collect();
    assert_eq!(filter(FilterId::Generic, &raw, 0).text, raw);
}

#[test]
fn empty_output_stays_empty() {
    assert_eq!(filter(FilterId::CargoTest, "", 0), Filtered { text: String::new(), lossy: false });
}

#[test]
fn every_filter_name_round_trips() {
    for f in ALL {
        assert_eq!(FilterId::from_name(f.name()), Some(f));
    }
}

/// Golden files: `fixtures/filter/<case>/{cmd.txt, raw.txt, expected.txt}`. `cmd.txt` holds the command line and the
/// exit code it had. `UPDATE_GOLDEN=1 cargo test -p ccx-filter` rewrites the expected files (review the diff).
#[test]
fn golden_fixtures() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/filter");
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let mut cases = 0;
    let mut report = Vec::new();
    for entry in std::fs::read_dir(&root).expect("fixtures/filter") {
        let dir = entry.unwrap().path();
        let cmd = std::fs::read_to_string(dir.join("cmd.txt")).unwrap();
        let mut it = cmd.lines();
        let line = it.next().unwrap();
        let exit: i32 = it.next().unwrap().trim().parse().unwrap();
        let raw = std::fs::read_to_string(dir.join("raw.txt")).unwrap();
        let id = classify(&w(line)).unwrap_or(FilterId::Generic);
        let got = filter(id, &raw, exit);
        let expected_path = dir.join("expected.txt");
        if update {
            std::fs::write(&expected_path, &got.text).unwrap();
        } else {
            let want = std::fs::read_to_string(&expected_path).unwrap_or_else(|_| panic!("{} missing; run with UPDATE_GOLDEN=1", expected_path.display()));
            assert_eq!(got.text, want.replace("\r\n", "\n"), "{}", dir.display());
        }
        // Zero lost errors: every error line of the cleaned raw output is still there.
        for l in generic::clean(&raw) {
            if l.to_ascii_lowercase().contains("error") {
                assert!(got.text.contains(&l), "{}: lost error line {l:?}", dir.display());
            }
        }
        // Exit-code-independent sanity: filtering never grows the output.
        assert!(got.text.len() <= raw.len(), "{}", dir.display());
        report.push(format!("{:<20} {:<12} raw {:>6} B  filtered {:>6} B", dir.file_name().unwrap().to_string_lossy(), id.name(), raw.len(), got.text.len()));
        cases += 1;
    }
    assert!(cases >= 6, "expected the recorded fixtures, found {cases}");
    eprintln!("{}", report.join("\n"));
}

#[test]
fn cargo_summary_is_exact_and_silent_when_green() {
    // Errors: counted from the raw text, first location named.
    let raw = "   Compiling a v0.1.0\nwarning: unused variable: `x`\n --> src/lib.rs:3:9\nerror[E0308]: mismatched types\n --> src/main.rs:42:9\n  |\nerror[E0425]: cannot find value `y`\n --> src/main.rs:50:1\nwarning: `a` (bin \"a\") generated 1 warning\nerror: could not compile `a` (bin \"a\") due to 2 previous errors; 1 warning emitted\n";
    let f = filter(FilterId::CargoBuild, raw, 101);
    assert!(f.text.starts_with("ccx: 2 errors, 1 warning; first error at src/main.rs:42:9\n"), "{}", f.text);
    // A clean build or a few warnings in short output get no headline.
    assert!(!filter(FilterId::CargoBuild, "   Compiling a v0.1.0\n    Finished dev\n", 0).text.contains("ccx:"));
    assert!(!filter(FilterId::CargoBuild, "warning: unused\n --> a.rs:1:1\n    Finished dev\n", 0).text.contains("ccx:"));
    // Tests: totals over every binary and the failed names; nothing when all passed.
    let raw = "running 2 tests\ntest a::ok ... ok\ntest a::bad ... FAILED\n\nfailures:\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\nrunning 3 tests\ntest b::x ... ok\ntest b::y ... ok\ntest b::z ... ok\n\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    let f = filter(FilterId::CargoTest, raw, 101);
    assert!(f.text.starts_with("ccx: 4 passed, 1 failed (a::bad)\n"), "{}", f.text);
    let ok = "running 1 test\ntest a::ok ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    // A green run is one line, without a pointer to the full output; anything else in it keeps the output.
    let f = filter(FilterId::CargoTest, ok, 0);
    assert_eq!((f.text.as_str(), f.lossy), ("ccx: 1 passed (1 suite, 0.00s)
", false));
    let warned = format!("warning: unused variable
 --> a.rs:1:1
{ok}");
    assert!(filter(FilterId::CargoTest, &warned, 0).text.contains("warning: unused variable"));
    let two = format!("{ok}
{ok}").replace("0 ignored", "2 ignored");
    assert_eq!(filter(FilterId::CargoTest, &two, 0).text, "ccx: 2 passed, 4 ignored (2 suites, 0.00s)
");
}

#[test]
fn diff_context_is_cut_to_one_line_and_headers_are_recomputed() {
    let raw = "diff --git a/f.rs b/f.rs\nindex 1111111..2222222 100644\n--- a/f.rs\n+++ b/f.rs\n@@ -10,13 +10,13 @@ fn main() {\n c1\n c2\n c3\n-old\n+new\n c4\n c5\n c6\n c7\n c8\n-old2\n+new2\n c9\n c10\n c11\n";
    let f = filter(FilterId::GitDiff, raw, 0);
    assert!(f.lossy);
    assert_eq!(
        f.text,
        "diff --git a/f.rs b/f.rs\n@@ -12,3 +12,3 @@ fn main() {\n c3\n-old\n+new\n c4\n@@ -18,3 +18,3 @@\n c8\n-old2\n+new2\n c9\n"
    );
    // Hunk pieces that touch stay one hunk.
    let raw = "@@ -1,8 +1,8 @@\n a\n b\n-x\n+y\n c\n-p\n+q\n d\n e\n f\n";
    let f = filter(FilterId::GitDiff, raw, 0);
    assert_eq!(f.text, "@@ -2,5 +2,5 @@\n b\n-x\n+y\n c\n-p\n+q\n d\n");
}

#[test]
fn diff_trim_handles_file_edges_blank_context_and_missing_newline() {
    // An insert at the top of a file: empty old range, then a blank context line.
    let raw = "@@ -0,0 +1,2 @@\n+a\n+b\n";
    assert_eq!(filter(FilterId::GitDiff, raw, 0).text, raw);
    let raw = "@@ -1,3 +1,4 @@\n+new\n \n x\n y\n";
    let f = filter(FilterId::GitDiff, raw, 0);
    assert_eq!(f.text, "@@ -1 +1,2 @@\n+new\n \n");
    assert!(f.lossy);
    let raw = "@@ -1,3 +1,3 @@\n a\n b\n-c\n\\ No newline at end of file\n+d\n\\ No newline at end of file\n";
    let f = filter(FilterId::GitDiff, raw, 0);
    assert_eq!(f.text, "@@ -2,2 +2,2 @@\n b\n-c\n\\ No newline at end of file\n+d\n\\ No newline at end of file\n");
}

#[test]
fn diff_trim_leaves_alone_what_it_cannot_trust() {
    // `-U5`: more than git's default 3 context lines, so the caller chose the amount.
    let raw = "@@ -1,11 +1,11 @@\n 1\n 2\n 3\n 4\n 5\n-x\n+y\n 6\n 7\n 8\n 9\n 10\n";
    assert!(!filter(FilterId::GitDiff, raw, 0).lossy);
    assert_eq!(filter(FilterId::GitDiff, raw, 0).text, raw);
    // Combined diff and a truncated hunk.
    let raw = "@@@ -1,3 -1,3 +1,3 @@@\n  a\n- b\n++c\n";
    assert_eq!(filter(FilterId::GitDiff, raw, 0).text, raw);
    let raw = "@@ -1,9 +1,9 @@\n a\n-b\n+c\n";
    assert_eq!(filter(FilterId::GitDiff, raw, 0).text, raw);
}

#[test]
fn diff_trim_restores_blank_context_that_ended_the_output() {
    // `generic::clean` drops the blank lines that end the output, so a last hunk looks two lines short.
    let raw = "@@ -1,4 +1,5 @@\n a\n b\n c\n+x\n";
    let f = filter(FilterId::GitDiff, raw, 0);
    assert_eq!(f.text, "@@ -3,2 +3,3 @@\n c\n+x\n \n");
}

#[test]
fn git_add_drops_line_ending_notices_only() {
    assert_eq!(classify(&w("git add src/a.rs")), Some(FilterId::GitAdd));
    assert_eq!(classify(&w("git add -p")), None);
    let raw = "warning: in the working copy of 'a.rs', LF will be replaced by CRLF the next time Git touches it\nwarning: in the working copy of 'b.rs', LF will be replaced by CRLF the next time Git touches it\nfatal: pathspec 'zzz' did not match any files\n";
    let f = filter(FilterId::GitAdd, raw, 128);
    assert_eq!(f.text, "fatal: pathspec 'zzz' did not match any files\n");
    assert!(!f.lossy);
    // Other warnings stay.
    let raw = "warning: adding embedded git repository: sub\n";
    assert_eq!(filter(FilterId::GitAdd, raw, 0).text, raw);
}

#[test]
fn short_status_folds_runs_in_one_folder() {
    let raw = "## master...origin/master\n M src/a/x.rs\n M src/a/y.rs\n M src/a/z.rs\n M src/b/p.rs\n M src/b/q.rs\n?? top.txt\n?? new/\nR  old.rs -> new.rs\n?? \"sp ace/f.rs\"\n";
    let f = filter(FilterId::GitStatus, raw, 0);
    assert_eq!(f.text, "## master...origin/master\n M src/a/: x.rs, y.rs, z.rs\n M src/b/p.rs\n M src/b/q.rs\n?? top.txt\n?? new/\nR  old.rs -> new.rs\n?? \"sp ace/f.rs\"\n");
    // The long format becomes the short one first, so it folds too.
    let raw = "On branch master\nChanges not staged for commit:\n\tmodified:   a/x.rs\n\tmodified:   a/y.rs\n\tmodified:   a/z.rs\n";
    assert_eq!(filter(FilterId::GitStatus, raw, 0).text, "## master\n M a/: x.rs, y.rs, z.rs\n");
}

#[test]
fn git_log_dates_are_short_and_attribution_trailers_go() {
    let raw = "commit 1493571aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nAuthor: R <r@example.com>\nDate:   Wed Dec 9 00:57:22 2026 -0500\n\n    feat(x): do it\n\n    Why.\n\n    Co-Authored-By: Claude <noreply@anthropic.com>\n\ncommit 5c059a5bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\nAuthor: R <r@example.com>\nDate:   2026-12-08\n\n    fix: y\n    Signed-off-by: R <r@example.com>\n";
    let f = filter(FilterId::GitLog, raw, 0);
    assert_eq!(f.text, "1493571 feat(x): do it (2026-12-09) <R>\n  Why.\n5c059a5 fix: y (2026-12-08) <R>\n");
    assert!(!f.lossy);
}

#[test]
fn long_status_becomes_the_short_form() {
    let raw = "On branch master\nYour branch is ahead of 'origin/master' by 2 commits.\n  (use \"git push\" to publish your local commits)\n\nChanges to be committed:\n  (use \"git restore --staged <file>...\" to unstage)\n\tnew file:   a.rs\n\trenamed:    b.rs -> c.rs\n\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n\tmodified:   d.rs\n\tdeleted:    e.rs\n\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n\tf/\n\n";
    assert_eq!(filter(FilterId::GitStatus, raw, 0).text, "## master...origin/master [ahead 2]\nA  a.rs\nR  b.rs -> c.rs\n M d.rs\n D e.rs\n?? f/\n");
    let clean = "On branch main\nYour branch is up to date with 'origin/main'.\n\nnothing to commit, working tree clean\n";
    assert_eq!(filter(FilterId::GitStatus, clean, 0).text, "## main...origin/main\n");
    // Anything it does not know stays long.
    let det = "HEAD detached at 1234567\nnothing to commit, working tree clean\n";
    assert_eq!(filter(FilterId::GitStatus, det, 0).text, det);
    let merge = "On branch m\nYou have unmerged paths.\n\nUnmerged paths:\n\tboth modified:   x.rs\n";
    assert_eq!(filter(FilterId::GitStatus, merge, 128).text, merge);
}
