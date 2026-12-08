//! Chained commands: `a && b`, `a || b`, `a; b`.
//!
//! Each part the filter takes is wrapped in place (`cd x && '<ccx>' filter -- cargo test`), so the shell still runs
//! the chain: `cd` (with an allow rule) still moves the later parts, each wrapped part keeps its own exit code (so `&&` and `||` branch
//! exactly as before), and each part that drops anything names its own raw output file. The whole command is
//! rewritten only if every part would be allowed anyway (see [`crate::perm`]), because the hook answers `allow`
//! for the rewritten command. Pipes are never wrapped: filtering before `grep` or `head` would change what they get.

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

/// `Some(true)` to wrap the part, `Some(false)` to keep it as it is (allowed, not filterable), `None` if it would
/// not be allowed anyway. A trailing `2>&1` is allowed: the filter merges both streams already.
fn part(seg: &str, allow: &[String], deny_or_ask: &[String]) -> Option<bool> {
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
    allow.iter().any(|r| bash_rule_matches(r, seg) || bash_rule_matches(r, body)).then_some(false)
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
        for c in ["a | b", "a & b", "a &&", "a;", "&& a", "a\nb", "a 'b", "a |& b", "a &> f"] {
            assert_eq!(split_chain(c), None, "{c}");
        }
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
