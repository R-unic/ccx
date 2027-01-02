//! Searches that `rtk` would garble, part of `ccx hook shell` (`hooks.rs`), only while the global rtk hook is on.
//!
//! `rtk grep` starts Git's grep, which takes the command line of a Windows program apart in its own way. An argument
//! without a space loses its quotes (an odd one swallows the arguments after it), and one with a bracket, a brace, `*`
//! or `?` loses its backslashes. And on the way to rtk, Git Bash turns a pattern that starts like a path (`/settings`,
//! `</div>`) into a Windows path. grep then looks for something else and finds nothing, or waits for input until the
//! call's time limit. Of 37 such searches from real sessions that do have matches, none came back right
//! (docs/findings/faster-2027-01-02.md).
//!
//! Such a call is refused with what to do instead, but only after a look at what grep would really get ([`arrives`],
//! about 0.13 s), so nothing is refused once rtk passes it on whole. Any doubt lets the call run.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use ccx_proc::SpawnSpec;
use serde_json::Value;

use crate::guard;

const MARKER: &str = "[ccx search]";
/// The longest a program asked about a call may take.
const WAIT: Duration = Duration::from_secs(3);
/// Shell words that may stand before a command.
const LEADS: [&str; 10] = ["do", "then", "else", "elif", "if", "while", "until", "!", "{", "("];
/// Characters that make grep's own start-up take an argument for a file pattern, which costs it its backslashes.
const SPECIAL: [char; 7] = ['?', '*', '[', '(', ')', '{', '}'];

/// Whether the call has a search in it at all.
pub fn looks_at(call: &Value) -> bool {
    call["tool_input"]["command"].as_str().is_some_and(|c| c.contains("grep"))
}

/// The refusal of a call whose search would not reach grep as it is written.
pub fn check(call: &Value) -> Option<Value> {
    check_with(call, rewritten, |args| arrives(args, call["cwd"].as_str().map(Path::new)))
}

/// [`check`], given what the rtk hook makes of a call (`None`: it leaves it alone) and what grep gets for some arguments.
fn check_with(call: &Value, rewritten: impl Fn(&Value) -> Option<String>, arrives: impl Fn(&[String]) -> Option<Vec<String>>) -> Option<Value> {
    let cmd = call["tool_input"]["command"].as_str()?;
    let mut found = doubtful(cmd);
    // A plain `grep` goes through rtk only if the hook rewrites it, which it does not in a loop or with a redirect.
    if found.iter().any(|(rtk, _)| !rtk) {
        if let Some(cmd) = rewritten(call) {
            found = doubtful(&cmd);
        }
    }
    let sent: Vec<String> = found.into_iter().filter(|(rtk, _)| *rtk).flat_map(|(_, args)| args).collect();
    if sent.is_empty() {
        return None;
    }
    let got = arrives(&sent)?;
    let at = (0..sent.len()).find(|&i| got.get(i) != Some(&sent[i]))?;
    let clip = |s: &str| if s.chars().count() > 80 { s.chars().take(77).collect::<String>() + "..." } else { s.to_owned() };
    Some(guard::deny(format!(
        "{MARKER} Not run: rtk does not pass this search on whole, so it would find nothing or the wrong lines. grep would get `{}` instead of `{}`. Use the Grep tool, or write `\\grep` for `grep` and `rtk grep` in this command.",
        clip(got.get(at).map_or("", String::as_str)),
        clip(&sent[at])
    )))
}

/// Of each search in `cmd`: whether rtk runs it, and the arguments that may not reach grep whole. Searches without such
/// an argument are left out.
fn doubtful(cmd: &str) -> Vec<(bool, Vec<String>)> {
    let of = |segment: &String| {
        let words = ccx_filter::split_words(segment)?;
        let words: Vec<&str> = words.iter().map(String::as_str).skip_while(|w| LEADS.contains(w) || is_assignment(w)).collect();
        let (rtk, args) = match words.as_slice() {
            ["rtk", "proxy", "grep", args @ ..] | ["rtk", "grep", args @ ..] => (true, args),
            // `\grep` is the way around rtk.
            ["grep", args @ ..] if !segment.contains("\\grep") => (false, args),
            _ => return None,
        };
        let patterns = patterns(args);
        let args: Vec<String> = args.iter().enumerate().filter(|(i, a)| may_change(a, patterns.contains(i))).map(|(_, a)| (*a).to_owned()).collect();
        (!args.is_empty()).then_some((rtk, args))
    };
    guard::segments(cmd).iter().filter_map(of).collect()
}

/// `NAME=value` before a command.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit()))
}

/// Which arguments are patterns: each value of `-e`, else the first that is neither an option nor the value of one.
fn patterns(args: &[&str]) -> Vec<usize> {
    let (mut given, mut first, mut i) = (Vec::new(), None, 0);
    while i < args.len() {
        let a = args[i];
        // `-rnA 3`: the last of several short options takes the value.
        let short = a.strip_prefix('-').filter(|s| !s.starts_with('-')).and_then(|s| s.chars().last());
        match (a, short) {
            ("--regexp", _) | (_, Some('e')) => {
                i += 1;
                given.push(i);
            }
            // The patterns are in a file.
            ("--file", _) | (_, Some('f')) => return Vec::new(),
            ("--include" | "--exclude" | "--exclude-dir" | "--max-count" | "--context" | "--after-context" | "--before-context", _) | (_, Some('A' | 'B' | 'C' | 'm' | 'd' | 'D')) => i += 1,
            _ if !a.starts_with('-') && first.is_none() => first = Some(i),
            _ => {}
        }
        i += 1;
    }
    given.retain(|i| *i < args.len());
    if given.is_empty() { first.into_iter().collect() } else { given }
}

/// Whether `arg` may reach grep as something else. Of an argument that is not a pattern only a quote matters: the shell
/// itself expands a file's `*` and `{a,b}`, and is right to turn its `/c/x` into `C:/x`.
fn may_change(arg: &str, pattern: bool) -> bool {
    // What the shell puts there is not known here.
    if arg.contains('`') || arg.match_indices('$').any(|(i, _)| arg[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '{' | '('))) {
        return false;
    }
    // rtk quotes an argument with a space, and then it is read back as it was.
    let bare = !arg.contains([' ', '\t']);
    let quote = arg.contains(['"', '\'']);
    // Without the backslash, `\.` and the like still find what they were meant to.
    let escape = || arg.match_indices('\\').any(|(i, _)| !arg[i + 1..].starts_with(['.', '-', '/', '_', ':', '=', ',', '#', '@', '&', '%', '~', '!']));
    let like_a_path = || arg.contains("=/") || arg.find('/').is_some_and(|i| !arg[i..].starts_with("//") && !arg[..i].contains(|c: char| c.is_alphanumeric() || matches!(c, '.' | '\\' | '*' | '[' | ' ')));
    (bare && quote) || (pattern && ((bare && (arg.contains(['{', '}']) || (arg.contains(SPECIAL) && escape()))) || like_a_path()))
}

/// The command as the rtk hook rewrites it, or `None` when it leaves the call alone.
pub fn rewritten(call: &Value) -> Option<String> {
    let out = ask(&SpawnSpec::new(ccx_proc::resolve_program("rtk")?).args(["hook", "claude"]), &call.to_string())?;
    serde_json::from_str::<Value>(&out).ok()?["hookSpecificOutput"]["updatedInput"]["command"].as_str().map(str::to_owned)
}

/// What a program of Git's gets for `args` when Git Bash has rtk start it: its `printf`, in grep's place, prints them.
fn arrives(args: &[String], cwd: Option<&Path>) -> Option<Vec<String>> {
    let quoted: String = args.iter().map(|a| format!(" '{}'", a.replace('\'', r"'\''"))).collect();
    let mut bash = SpawnSpec::new(ccx_term::find_git_bash()?).args(["--noprofile", "--norc", "-s"]);
    bash.cwd = cwd.filter(|d| d.is_dir()).map(Path::to_path_buf);
    let out = ask(&bash, &format!("rtk proxy printf '%s\\0'{quoted} </dev/null\n"))?;
    Some(out.split_terminator('\0').map(str::to_owned).collect())
}

/// What a program answers on stdout to `input`, if it succeeds within [`WAIT`]. It and all it started are gone after.
fn ask(spec: &SpawnSpec, input: &str) -> Option<String> {
    let mut child = ccx_proc::spawn_hidden(spec).ok()?;
    child.stdin.take()?.write_all(input.as_bytes()).ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = tx.send(stdout.read_to_string(&mut s).ok().map(|_| s));
    });
    let out = rx.recv_timeout(WAIT).ok()??;
    child.wait().ok()?.success().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(cmd: &str) -> Value {
        json!({ "tool_name": "Bash", "tool_input": { "command": cmd } })
    }

    /// The arguments in doubt of the searches rtk runs.
    fn through_rtk(cmd: &str) -> Vec<String> {
        doubtful(cmd).into_iter().filter(|(rtk, _)| *rtk).flat_map(|(_, a)| a).collect()
    }

    /// Git's reading of an argument without a space, near enough: no quotes, no backslashes.
    fn garbled(args: &[String]) -> Option<Vec<String>> {
        Some(args.iter().map(|a| a.replace(['"', '\'', '\\'], "")).collect())
    }

    fn untouched(args: &[String]) -> Option<Vec<String>> {
        Some(args.to_vec())
    }

    #[test]
    fn arguments_that_rtk_passes_on_changed_are_found() {
        for (cmd, want) in [
            (r#"rtk grep -n '"hook"' src/a.rs"#, r#""hook""#),
            (r#"rtk grep -rn "it's" ."#, "it's"),
            (r#"rtk proxy grep -n "is_some()\|is_none()" a.rs"#, r"is_some()\|is_none()"),
            (r#"cd src && rtk grep -rnE "(info|warn)!\(" . --include=*.rs | head -5"#, r"(info|warn)!\("),
            (r"for f in a b; do rtk grep -rnA 3 '\bfoo(' $f; done", r"\bfoo("),
            (r"rtk grep -E 'a{1,3}' f", "a{1,3}"),
            (r"rtk grep -rn '/settings' docs", "/settings"),
            (r"rtk grep -rn '</div>' web", "</div>"),
            (r"rtk grep 'href=/a b' web", "href=/a b"),
            (r#"LC_ALL=C rtk grep -c -e plain -e '"q"' f"#, r#""q""#),
            (r#"rtk grep -n plain "it's.txt""#, "it's.txt"),
        ] {
            assert_eq!(through_rtk(cmd), [want], "{cmd}");
        }
    }

    #[test]
    fn everyday_searches_are_not_looked_at() {
        for cmd in [
            r#"rtk grep -n "alpha\|beta" a.rs"#,
            r"rtk grep -n 'foo\.bar' a.rs",
            r"rtk grep -n 'fn a(' a.rs",
            r"rtk grep -n 'foo(' a.rs",
            r"rtk grep -n '[a-z]*two' a.rs",
            r"rtk grep -rn 'mod\.rs*' src",
            // With a space rtk quotes it.
            r#"rtk grep -n 'fn "a"\|b(' a.rs"#,
            // The shell's own work on the files.
            r"rtk grep -rn foo /c/Users/x/src/*.rs src/{a,b}.rs",
            r#"rtk grep -n foo "$DIR/a.rs" "${DIR}/b.rs""#,
            r"rtk grep -rn src/main.rs .",
            r"rtk grep -f '/c/p (1)' a.rs",
            "rtk git log --grep '\"x\"'",
            r#"git grep -n '"x"'"#,
            r#"\grep -n '"x"' a.rs"#,
            r#"/usr/bin/grep -n '"x"' a.rs"#,
            r#"echo 'rtk grep "x"'"#,
        ] {
            assert!(doubtful(cmd).is_empty(), "{cmd}: {:?}", doubtful(cmd));
        }
    }

    #[test]
    fn the_pattern_is_told_from_options_and_files() {
        for (args, want) in [(&["-rn", "pat", "file"][..], &[1][..]), (&["-rnA", "3", "pat"], &[2]), (&["--include", "*.rs", "pat", "."], &[2]), (&["-A3", "pat"], &[1]), (&["-e", "a", "-rne", "b", "f"], &[1, 3]), (&["-f", "list", "f"], &[]), (&["-n", "-e"], &[]), (&[], &[])] {
            assert_eq!(patterns(args), want, "{args:?}");
        }
    }

    #[test]
    fn only_a_search_that_arrives_changed_is_refused() {
        let c = call(r#"rtk grep -n "is_some()\|is_none()" a.rs"#);
        let out = check_with(&c, |_| unreachable!("rtk is named already"), garbled).expect("refused");
        let why = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(why.contains("`is_some()|is_none()` instead of `is_some()\\|is_none()`") && why.contains("Grep tool") && why.contains(r"`\grep`"), "{why}");
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        // rtk passes it on whole, or nobody can tell.
        assert_eq!(check_with(&c, |_| None, untouched), None);
        assert_eq!(check_with(&c, |_| None, |_| None), None);
        // An odd quote took the rest of the line with it.
        assert!(check_with(&call("rtk grep \"it's\" a.rs"), |_| None, |_| Some(Vec::new())).is_some());
    }

    #[test]
    fn a_plain_grep_counts_when_the_hook_sends_it_through_rtk() {
        let c = call(r#"cat x | grep '"a"'"#);
        assert!(check_with(&c, |c| c["tool_input"]["command"].as_str().map(|s| s.replace("grep", "rtk grep")), garbled).is_some());
        assert_eq!(check_with(&c, |_| None, |_| unreachable!("rtk does not run it")), None);
        assert_eq!(check_with(&call("grep -n foo a.rs"), |_| unreachable!("nothing in doubt"), |_| unreachable!()), None);
    }

    /// Needs rtk and Git Bash. What they pass on whole is not refused, in the folder of the call.
    #[test]
    fn a_look_at_the_real_programs() {
        if ccx_proc::resolve_program("rtk").is_none() || ccx_term::find_git_bash().is_none() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let args: Vec<String> = ["plain", "a \"b\" c", r"a b\|c(", "ü x"].map(str::to_owned).to_vec();
        assert_eq!(arrives(&args, Some(d.path())), Some(args.clone()));
        assert_eq!(arrives(&args, Some(&d.path().join("gone"))), Some(args));
    }
}
