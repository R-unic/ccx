//! Hostile commands for the hook, which answers `allow` for what it rewrites: it must never do that for something the
//! user's settings would have stopped or asked about.

use crate::chain::rewrite;
use crate::perm::read_only_git;
use crate::{filter, split_words, wrap_target, ALL};

const EXE: &str = "'C:/x/ccx.exe'";

fn v(rules: &[&str]) -> Vec<String> {
    rules.iter().map(|s| s.to_string()).collect()
}

#[test]
fn shell_expansion_cannot_smuggle_an_option_into_read_only_git() {
    // Bash turns the first of these into `git diff --output=x HEAD`, which writes a file.
    for c in [
        "git diff {--output=x,HEAD}",
        "git log {--ext-diff,-p}",
        "git diff --out{put=x,put=y}",
        "git log --outpu?=x",
        "git log [-]-output=x",
        "git diff *",
        "git diff --out'put'=x",
        r"git diff --out\put=x",
        "git diff \"--output=x\"",
    ] {
        assert!(!read_only_git(c), "{c}");
        assert_eq!(rewrite(c, EXE, &[], &[]), None, "{c}");
    }
    for c in ["git diff -- '*.rs'", "git log --format='{%h}'", "git log --grep=\"a?b\"", r"git log --grep=a\?"] {
        assert!(read_only_git(c), "{c}");
    }
}

#[test]
fn a_deny_rule_is_not_dodged_by_how_the_command_is_written() {
    let deny = v(&["Bash(git log:*)", "Bash(rm *)", "Bash(git status)"]);
    let allow = v(&["Bash(timeout:*)", "Bash(nice:*)", "Bash(nohup:*)", "Bash(env:*)", "Bash(git:*)", "Bash(cargo test:*)", "Bash(time:*)"]);
    for c in [
        "git 'log'",
        "git  log -n 1",
        r"git l\og",
        "git \"status\"",
        "git status && timeout 5 rm -rf x",
        "git diff && nice -n 5 rm x",
        "git diff && nohup time rm x",
        "git diff; time git log",
    ] {
        assert_eq!(rewrite(c, EXE, &allow, &deny), None, "{c}");
    }
    assert!(rewrite("git diff && cargo test", EXE, &allow, &deny).is_some());
}

#[test]
fn commands_that_run_other_programs_are_not_vouched_for() {
    let allow = v(&["Bash(find:*)", "Bash(watch:*)", "Bash(flock:*)", "Bash(setsid:*)", "Bash(ionice:*)"]);
    for c in [
        "git status && find . -delete",
        "git status && find . -execdir rm {} +",
        "git status && find . -exec rm x +",
        "git status && find . -fprintf out x",
        "git status && watch rm x",
        "git status && flock f rm x",
        "git status && setsid rm x",
        "git status && ionice rm x",
    ] {
        assert_eq!(rewrite(c, EXE, &allow, &[]), None, "{c}");
    }
    assert!(rewrite("git status && find . -name x", EXE, &allow, &[]).is_some());
}

/// With every program but the harmless ones unlisted, no spelling of a chain may sneak an `rm` past the rules.
#[test]
fn random_chains_never_vouch_for_an_unlisted_program() {
    const ATOMS: &[&str] = &[
        "git status", "git log", "cargo test", "rm -rf x", " ", "&&", "||", ";", "|", "&", "\n", "\r", "'", "\"", "\\", "#", "$", "(", ")", "`", "<", ">", "2>&1",
        "tail -5", "{", "}", "!", "=", "<<EOF", "$'", "~",
    ];
    let allow = v(&["Bash(cargo test:*)", "Bash(tail:*)"]);
    let mut seed = 0x5eed_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut rewritten = 0;
    for _ in 0..200_000 {
        let cmd: String = (0..1 + below(7)).map(|_| ATOMS[below(ATOMS.len())]).collect::<Vec<_>>().join(if below(2) == 0 { " " } else { "" });
        let _ = (split_words(&cmd), wrap_target(&cmd));
        let Some(out) = rewrite(&cmd, EXE, &allow, &[]) else { continue };
        rewritten += 1;
        for bad in ["$", "`", "\n", "<", "(", ")"] {
            assert!(!out.replace(EXE, "").contains(bad), "{cmd:?} -> {out:?}");
        }
        // Every part of what runs starts with a program the rules or the read-only list cover.
        for part in crate::chain::split_chain(&out).unwrap() {
            let words = split_words(part.0).unwrap();
            let ok = words[0].ends_with("ccx.exe") || words[0] == "git" || words[0] == "cargo" || words[0] == "tail";
            assert!(ok, "{cmd:?} -> {out:?}");
        }
    }
    assert!(rewritten > 100, "the generator made too few accepted chains: {rewritten}");
}

#[test]
fn no_filter_panics_on_garbage_or_swallows_an_error_line() {
    const ATOMS: &[&str] = &[
        "\n", "\r", "\x1b[31m", "\x1b", "[", "]", " ", "error: boom", "warning: x", "diff --git a/x b/x", "@@ -1 +1 @@", "+++ b/x", "--- a/x", "+a", "-b",
        "commit 0123456789012345678901234567890123456789", "Author: n", "Date: d", "    msg", "On branch x", "Changes not staged for commit:", "\tmodified:   x",
        "running 3 tests", "test a ... ok", "test b ... FAILED", "test result: ok.", "failures:", "---- b stdout ----", "   Compiling x", "é漢", "\0",
        "============================= test session starts =", "PASSED", "  Passed T [1 ms]", " ✓ a", " ✗ b",
    ];
    let mut seed = 0xabc_u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..3000 {
        let raw: String = (0..below(60)).map(|_| ATOMS[below(ATOMS.len())]).collect();
        for id in ALL {
            for exit in [0, 1] {
                let _ = filter(id, &raw, exit);
            }
        }
    }
    // An error buried in a very long output survives the cap.
    let long = format!("{}\nerror: the needle\n{}", "noise 1\nnoise 2\n".repeat(3000), "more 1\nmore 2\n".repeat(3000));
    for id in ALL {
        let out = filter(id, &long, 1);
        assert!(out.text.contains("error: the needle"), "{} lost it", id.name());
        assert!(out.lossy || out.text.len() >= long.len() - 100, "{} dropped lines without saying so", id.name());
    }
}
