//! Chained commands: `a && b`, `a || b`, `a; b`.
//!
//! Each part the filter takes is wrapped in place (`cd x && '<ccx>' filter -- cargo test`), so the shell still runs
//! the chain: `cd` (with an allow rule) still moves the later parts, each wrapped part keeps its own exit code (so `&&` and `||` branch
//! exactly as before), and each part that drops anything names its own raw output file. The whole command is
//! rewritten only if every part would be allowed anyway (see [`crate::perm`]), because the hook answers `allow`
//! for the rewritten command. Pipes are wrapped only for `<cmd> 2>&1 | head|tail <count>` with the user's allow rule
//! for `head` / `tail`: filtering before `grep` would change what it matches.

use crate::perm::{bash_rule_matches, may_wrap, rule_might_match};
use crate::split_words;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sep {
    And,
    Or,
    Then,
}

impl Sep {
    fn as_str(self) -> &'static str {
        match self {
            Sep::And => " && ",
            Sep::Or => " || ",
            Sep::Then => "; ",
        }
    }
}

/// Split at top-level `&&`, `||` and `;` (not inside quotes or after a backslash). Each part is trimmed and paired
/// with the separator after it. `None` for a pipe, a background `&`, a newline, an unterminated quote or an empty
/// part. The `&` of a `>&` redirection stays in its part.
pub fn split_chain(cmd: &str) -> Option<Vec<(&str, Option<Sep>)>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let (mut sq, mut dq) = (false, false);
    let mut prev = '\0';
    let mut it = cmd.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if sq {
            sq = c != '\'';
        } else if dq {
            match c {
                '"' => dq = false,
                '\\' => {
                    it.next();
                }
                _ => {}
            }
        } else {
            match c {
                '\'' => sq = true,
                '"' => dq = true,
                '\\' => {
                    it.next();
                }
                '\n' | '\r' => return None,
                '&' if prev == '>' => {}
                // A single `|` stays inside its part; [`part`] decides whether that pipeline may be filtered.
                '|' if !matches!(it.peek().map(|x| x.1), Some('|' | '&')) => {}
                '&' | '|' => {
                    if it.peek().map(|x| x.1) != Some(c) {
                        return None;
                    }
                    it.next();
                    parts.push((cmd[start..i].trim(), Some(if c == '&' { Sep::And } else { Sep::Or })));
                    start = i + 2;
                }
                ';' => {
                    parts.push((cmd[start..i].trim(), Some(Sep::Then)));
                    start = i + 1;
                }
                _ => {}
            }
        }
        prev = c;
    }
    if sq || dq {
        return None;
    }
    parts.push((cmd[start..].trim(), None));
    (!parts.iter().any(|(p, _)| p.is_empty())).then_some(parts)
}

/// The command with every filterable part wrapped as `<exe> filter -- <part>`, or `None` to leave it alone: no part
/// is filterable, some part would not be allowed anyway, a deny / ask rule could match, or it is not a plain chain.
pub fn rewrite(cmd: &str, exe: &str, allow: &[String], deny_or_ask: &[String]) -> Option<String> {
    let cmd = cmd.trim();
    let parts = split_chain(cmd)?;
    if deny_or_ask.iter().any(|r| rule_might_match(r, cmd)) {
        return None;
    }
    let mut out = String::new();
    let mut wrapped = false;
    for (seg, sep) in parts {
        if part(seg, allow, deny_or_ask)? {
            out.push_str(exe);
            out.push_str(" filter -- ");
            wrapped = true;
        }
        out.push_str(seg);
        if let Some(s) = sep {
            out.push_str(s.as_str());
        }
    }
    wrapped.then_some(out)
}

/// The PowerShell form, for Codex: its shell tool runs a hook's rewritten command through `powershell.exe -Command`,
/// where `'<exe>' filter -- ...` would be text and `&&` does not exist. Only a single plain command is taken
/// (no chain, pipe, quote, variable, comma or splat), as `& <exe> filter -- <cmd>`. `exe` is the path with forward
/// slashes and no quote. No allow rules are read: only what is allowed anyway (read-only git) is wrapped, because
/// the hook may answer `allow` for it.
pub fn rewrite_ps(cmd: &str, exe: &str) -> Option<String> {
    let cmd = cmd.trim();
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '/' | '\\' | ':' | '=' | '~');
    if cmd.is_empty() || exe.contains('\'') || !cmd.chars().all(plain) || split_chain(cmd)?.len() != 1 {
        return None;
    }
    part(cmd, &[], &[])?.then(|| format!("& '{exe}' filter -- {cmd}"))
}

/// `Some(true)` to wrap the part, `Some(false)` to keep it as it is (allowed, not filterable), `None` if it would
/// not be allowed anyway. A trailing `2>&1` is allowed: the filter merges both streams already.
fn part(seg: &str, allow: &[String], deny_or_ask: &[String]) -> Option<bool> {
    if let Some((left, right)) = split_pipe(seg) {
        return pipeline(seg, left, right, allow, deny_or_ask);
    }
    let body = seg.strip_suffix("2>&1").filter(|b| b.ends_with(' ')).map_or(seg, str::trim_end);
    if body.is_empty() || body.contains(['\n', '|', '&', ';', '<', '>', '(', ')', '$', '`']) {
        return None;
    }
    let first = split_words(body)?.into_iter().next()?;
    let base = first.rsplit(['/', '\\']).next().unwrap_or(&first).to_ascii_lowercase();
    // Already wrapped, or the `CCX_RAW=1` escape hatch: leave the whole command alone.
    if matches!(base.as_str(), "ccx" | "ccx.exe" | "rtk" | "rtk.exe") || first.contains('=') {
        return None;
    }
    if deny_or_ask.iter().any(|r| rule_might_match(r, body) || rule_might_match(r, seg)) {
        return None;
    }
    if may_wrap(body, allow, deny_or_ask) {
        return Some(true);
    }
    // Even `cd <subdir>` asks without a rule (real CLI 2.1.339, docs/findings/cli-protocol.md), so no command is
    // taken as allowed on ccx's own judgement here.
    (!asks_anyway(body) && allow.iter().any(|r| bash_rule_matches(r, seg) || bash_rule_matches(r, body))).then_some(false)
}

/// Commands the CLI is documented to ask about even when an allow rule's prefix matches: they run other programs.
fn asks_anyway(body: &str) -> bool {
    let Some(w) = split_words(body) else { return true };
    match w.first().map(String::as_str) {
        Some("watch" | "setsid" | "ionice" | "flock") => true,
        Some("find") => w.iter().any(|a| ["-exec", "-ok", "-delete", "-rm", "-fprint", "-files0-from"].iter().any(|f| a.starts_with(f))),
        _ => false,
    }
}

/// The two sides of the one top-level `|` in a part (not inside quotes or after a backslash), or `None` for no pipe or
/// more than one.
fn split_pipe(seg: &str) -> Option<(&str, &str)> {
    let (mut sq, mut dq) = (false, false);
    let mut at = None;
    let mut it = seg.char_indices();
    while let Some((i, c)) = it.next() {
        if sq {
            sq = c != '\'';
        } else if dq {
            match c {
                '"' => dq = false,
                '\\' => {
                    it.next();
                }
                _ => {}
            }
        } else {
            match c {
                '\'' => sq = true,
                '"' => dq = true,
                '\\' => {
                    it.next();
                }
                '|' if at.replace(i).is_some() => return None,
                _ => {}
            }
        }
    }
    at.map(|i| (seg[..i].trim(), seg[i + 1..].trim()))
}

/// `head` or `tail` with only a line or byte count (`-20`, `-n 20`, `-n20`, `-c 500`, `5`) and nothing else.
fn is_head_tail(cmd: &str) -> bool {
    let Some(w) = split_words(cmd) else { return false };
    let counts = |a: &str| !a.is_empty() && a.chars().all(|c| c.is_ascii_digit());
    matches!(w.first().map(String::as_str), Some("head" | "tail"))
        && w.iter().skip(1).all(|a| a == "-n" || a == "-c" || counts(a) || a.strip_prefix('-').is_some_and(|x| counts(x) || x.strip_prefix(['n', 'c']).is_some_and(counts)))
}

/// `<filterable> 2>&1 | head|tail <count>`: the left side is wrapped and the pipe stays. Filtering first only changes
/// which lines `head` and `tail` count, and the user's own allow rule must cover the `head` / `tail` side, because the
/// hook answers `allow` for the whole line. `2>&1` is required so that stderr, which the filter merges into stdout,
/// was going through the pipe anyway.
fn pipeline(seg: &str, left: &str, right: &str, allow: &[String], deny_or_ask: &[String]) -> Option<bool> {
    let body = left.strip_suffix("2>&1").filter(|b| b.ends_with(' '))?.trim_end();
    if !is_head_tail(right) || deny_or_ask.iter().any(|r| rule_might_match(r, right) || rule_might_match(r, seg)) || !allow.iter().any(|r| bash_rule_matches(r, right)) {
        return None;
    }
    (part(body, allow, deny_or_ask)? && !body.is_empty()).then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(rules: &[&str]) -> Vec<String> {
        rules.iter().map(|s| s.to_string()).collect()
    }

    const EXE: &str = "'C:/x/ccx.exe'";

    #[test]
    fn splits_only_top_level_separators() {
        assert_eq!(split_chain("a && b || c; d").unwrap(), vec![("a", Some(Sep::And)), ("b", Some(Sep::Or)), ("c", Some(Sep::Then)), ("d", None)]);
        assert_eq!(split_chain("git log --format='%h && %s'").unwrap().len(), 1);
        assert_eq!(split_chain(r#"echo "a;b" \; x"#).unwrap().len(), 1);
        assert_eq!(split_chain("cargo test 2>&1 && git status").unwrap()[0].0, "cargo test 2>&1");
        for c in ["a & b", "a &&", "a;", "&& a", "a\nb", "a 'b", "a |& b", "a &> f"] {
            assert_eq!(split_chain(c), None, "{c}");
        }
        assert_eq!(split_chain("a 2>&1 | tail -5 && b").unwrap(), vec![("a 2>&1 | tail -5", Some(Sep::And)), ("b", None)]);
    }

    #[test]
    fn powershell_form_wraps_only_a_plain_read_only_command() {
        let r = |c: &str| rewrite_ps(c, "C:/x/ccx.exe");
        assert_eq!(r("git status").as_deref(), Some("& 'C:/x/ccx.exe' filter -- git status"));
        assert_eq!(r("  git log -n 5 --stat ").as_deref(), Some("& 'C:/x/ccx.exe' filter -- git log -n 5 --stat"));
        // Not read-only git, so not allowed on ccx's own judgement; chains, pipes, quotes and variables stay alone.
        for c in ["cargo test", "git push", "git status && git log", "git status; git log", "git log | head", "git log --format='%h'", "git log $x", "git status 2>&1", "git log a,b", "", "echo hi"] {
            assert_eq!(r(c), None, "{c}");
        }
        assert_eq!(rewrite_ps("git status", "C:/it's/ccx.exe"), None);
    }

    #[test]
    fn filters_the_left_of_a_head_or_tail_pipe() {
        let none: Vec<String> = vec![];
        let allow = v(&["Bash(cargo test:*)", "Bash(tail:*)", "Bash(head:*)"]);
        let r = |c: &str| rewrite(c, EXE, &allow, &none);
        assert_eq!(r("cargo test -p x 2>&1 | tail -20").as_deref(), Some("'C:/x/ccx.exe' filter -- cargo test -p x 2>&1 | tail -20"));
        assert_eq!(r("git log -n 30 2>&1 | head -n 10").as_deref(), Some("'C:/x/ccx.exe' filter -- git log -n 30 2>&1 | head -n 10"));
        assert_eq!(r("git status && cargo test 2>&1 | tail -3").as_deref(), Some("'C:/x/ccx.exe' filter -- git status && 'C:/x/ccx.exe' filter -- cargo test 2>&1 | tail -3"));
        // Without the user's rule for the right side, without `2>&1`, for anything but a count, a second pipe, a
        // part that is not filterable, or a deny rule: left alone.
        assert_eq!(rewrite("cargo test 2>&1 | tail -20", EXE, &v(&["Bash(cargo test:*)"]), &none), None);
        for c in ["cargo test | tail -20", "cargo test 2>&1 | tail -f x", "cargo test 2>&1 | tail -n 5 file", "cargo test 2>&1 | grep ok", "cargo test 2>&1 | tail -5 | head -2", "cargo fmt 2>&1 | tail -5", "2>&1 | tail -5", "git log --format='%h|%s' 2>&1 | tail -5"] {
            assert_eq!(r(c), None, "{c}");
        }
        assert_eq!(rewrite("cargo test 2>&1 | tail -20", EXE, &allow, &v(&["Bash(tail:*)"])), None);
    }

    #[test]
    fn wraps_each_filterable_part_in_place() {
        let none: Vec<String> = vec![];
        // `cd` with the user's allow rule.
        let allow = v(&["Bash(cargo test:*)", "Bash(cd:*)"]);
        let r = |c: &str| rewrite(c, EXE, &allow, &none);
        assert_eq!(r("git status").as_deref(), Some("'C:/x/ccx.exe' filter -- git status"));
        assert_eq!(
            r("cd \"C:/Users/A B/proj/sub\" && cargo test -p x 2>&1 || git log -n 3; git status").as_deref(),
            Some("cd \"C:/Users/A B/proj/sub\" && 'C:/x/ccx.exe' filter -- cargo test -p x 2>&1 || 'C:/x/ccx.exe' filter -- git log -n 3; 'C:/x/ccx.exe' filter -- git status")
        );
        assert_eq!(r("git status && git log -n 2").as_deref(), Some("'C:/x/ccx.exe' filter -- git status && 'C:/x/ccx.exe' filter -- git log -n 2"));
        // A part that is allowed but not filterable is kept as it is.
        let allow2 = v(&["Bash(cargo fmt:*)"]);
        assert_eq!(rewrite("cargo fmt && git status", EXE, &allow2, &none).as_deref(), Some("cargo fmt && 'C:/x/ccx.exe' filter -- git status"));
    }

    #[test]
    fn leaves_alone_what_would_not_be_allowed() {
        let none: Vec<String> = vec![];
        let allow = v(&["Bash(cargo test:*)"]);
        let r = |c: &str| rewrite(c, EXE, &allow, &none);
        // Nothing filterable.
        assert_eq!(rewrite("cd crates", EXE, &v(&["Bash(cd:*)"]), &none), None);
        // Some part would ask: rm, a cd without a rule (the real CLI asks even for a subfolder), cargo build without
        // a rule, the raw escape hatch.
        for c in [
            "git status && rm -rf x",
            "cd crates && git diff",
            "cd .. && git status",
            "cargo build && git status",
            "CCX_RAW=1 cargo test && git status",
            "git status && 'C:/x/ccx.exe' filter -- git log",
            "git status | head",
            "git status | grep x",
            "git status && echo $HOME",
            "git status > out.txt",
        ] {
            assert_eq!(r(c), None, "{c}");
        }
        // A deny / ask rule on any part, or on the whole line, wins.
        assert_eq!(rewrite("cargo test && git status", EXE, &allow, &v(&["Bash(git status:*)"])), None);
        assert_eq!(rewrite("cd x && git status", EXE, &v(&["Bash(cd:*)"]), &v(&["Bash(cd x)"])), None);
        assert_eq!(rewrite("git log && git status", EXE, &allow, &v(&["Bash(git log && *)"])), None);
    }
}
