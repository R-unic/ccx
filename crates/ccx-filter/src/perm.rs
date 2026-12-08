//! When may the hook wrap a command *and* answer `allow`?
//!
//! Verified with real runs (CLI 2.1.3xx, 2026-12-05): Claude Code checks permissions against the hook's *rewritten*
//! command, so a `Bash(git log:*)` allow rule no longer matches `'ccx.exe' filter -- git log`, and read-only git that
//! the CLI would run unprompted starts asking. So the hook only wraps a command that would be allowed anyway, and
//! says `allow` for it: an allow rule of the user matches the original command and no deny or ask rule could, or it
//! is plainly read-only git. Everything else is left alone (unfiltered, permissions exactly as before).

use crate::split_words;

/// Does a `Bash(...)` permission rule match this command? `Bash` / `Bash(*)` match everything, `Bash(p:*)` matches
/// `p` and `p <args>`, a pattern with `*` is a wildcard match, anything else must match exactly. Rules for other tools
/// never match.
pub fn bash_rule_matches(rule: &str, cmd: &str) -> bool {
    let r = rule.trim();
    let cmd = cmd.trim();
    if r == "Bash" {
        return true;
    }
    let Some(inner) = r.strip_prefix("Bash(").and_then(|x| x.strip_suffix(')')) else { return false };
    let inner = inner.trim();
    if let Some(p) = inner.strip_suffix(":*") {
        let p = p.trim_end();
        return cmd == p || cmd.strip_prefix(p).is_some_and(|rest| rest.starts_with(' '));
    }
    if inner.contains('*') {
        return glob(inner, cmd);
    }
    cmd == inner
}

/// Could a deny / ask rule match? Wider than [`bash_rule_matches`] on purpose: `Bash(git push *)` also counts for a
/// bare `git push`.
pub(crate) fn rule_might_match(rule: &str, cmd: &str) -> bool {
    if bash_rule_matches(rule, cmd) {
        return true;
    }
    let r = rule.trim();
    r.strip_prefix("Bash(").and_then(|x| x.strip_suffix(')')).and_then(|i| i.trim().strip_suffix(" *")).is_some_and(|p| cmd.trim() == p.trim())
}

/// `*` matches any run of characters (spaces included); everything else is literal.
fn glob(pat: &str, s: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !s.starts_with(first) || s.len() < first.len() + last.len() || !s.ends_with(last) {
        return false;
    }
    let mut rest = &s[first.len()..s.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

/// Plain read-only git: `status`, `log`, `diff`, `show`, and `branch` that only lists. No options before the
/// subcommand (`-c` can run programs, `-C` moves elsewhere), and no option that writes files or runs external
/// programs (`--output`, `--ext-diff`, `--textconv`).
pub fn read_only_git(cmd: &str) -> bool {
    let Some(w) = split_words(cmd.trim()) else { return false };
    if w.first().map(String::as_str) != Some("git") || w.len() < 2 {
        return false;
    }
    let args = &w[2..];
    let risky = |a: &String| a.starts_with("--output") || a.starts_with("--ext-diff") || a.starts_with("--textconv") || a.starts_with("--exec");
    match w[1].as_str() {
        "status" | "log" | "diff" | "show" => !args.iter().any(risky),
        "branch" => args.iter().all(|a| {
            matches!(a.as_str(), "-a" | "--all" | "-r" | "--remotes" | "-v" | "-vv" | "--verbose" | "--show-current" | "--list" | "-l" | "--no-color" | "--merged" | "--no-merged")
                || a.starts_with("--sort=")
                || a.starts_with("--format=")
        }),
        _ => false,
    }
}

/// Wrap and allow? Only for a command [`crate::wrap_target`] accepts, that no deny / ask rule could match, and that
/// is read-only git or matched by an allow rule.
pub fn may_wrap(cmd: &str, allow: &[String], deny_or_ask: &[String]) -> bool {
    if crate::wrap_target(cmd).is_none() || deny_or_ask.iter().any(|r| rule_might_match(r, cmd)) {
        return false;
    }
    read_only_git(cmd) || allow.iter().any(|r| bash_rule_matches(r, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(rules: &[&str]) -> Vec<String> {
        rules.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rule_forms() {
        assert!(bash_rule_matches("Bash(git log:*)", "git log"));
        assert!(bash_rule_matches("Bash(git log:*)", "git log -n 2 ."));
        assert!(!bash_rule_matches("Bash(git log:*)", "git logx"));
        assert!(bash_rule_matches("Bash(cargo test)", "cargo test"));
        assert!(!bash_rule_matches("Bash(cargo test)", "cargo test -p x"));
        assert!(bash_rule_matches("Bash(cargo *)", "cargo build --release"));
        assert!(!bash_rule_matches("Bash(cargo *)", "cargo"));
        assert!(bash_rule_matches("Bash(cargo * -p ccx-*)", "cargo test -p ccx-filter"));
        assert!(bash_rule_matches("Bash", "anything"));
        assert!(bash_rule_matches("Bash(*)", "anything"));
        assert!(!bash_rule_matches("Read(*)", "git status"));
        assert!(!bash_rule_matches("PowerShell(git log:*)", "git log"));
    }

    #[test]
    fn read_only_git_is_narrow() {
        for c in ["git status", "git log -n 2 .", "git diff HEAD~1 -- src", "git show HEAD --stat", "git branch", "git branch -a -v", "git branch --show-current"] {
            assert!(read_only_git(c), "{c}");
        }
        for c in ["git branch new-feature", "git branch -D old", "git diff --output=x.patch", "git log --ext-diff -p", "git -c core.pager=x log", "git -C .. status", "git commit", "git", "cargo test"] {
            assert!(!read_only_git(c), "{c}");
        }
    }

    #[test]
    fn may_wrap_mirrors_what_would_be_allowed() {
        let none: Vec<String> = vec![];
        // Read-only git: allowed without rules.
        assert!(may_wrap("git log -n 2", &none, &none));
        // Cargo runs build scripts: only with an allow rule.
        assert!(!may_wrap("cargo test -p x", &none, &none));
        assert!(may_wrap("cargo test -p x", &v(&["Bash(cargo test:*)"]), &none));
        // A deny or ask rule always wins, even a wildcard one that only nearly matches.
        assert!(!may_wrap("cargo test -p x", &v(&["Bash(cargo test:*)"]), &v(&["Bash(cargo test *)"])));
        assert!(!may_wrap("git status", &none, &v(&["Bash"])));
        assert!(!may_wrap("git push", &v(&["Bash"]), &v(&["Bash(git push *)"])));
        // Never for commands the filter does not take.
        assert!(!may_wrap("git status | head", &v(&["Bash"]), &none));
        assert!(!may_wrap("npm install", &v(&["Bash"]), &none));
        assert!(may_wrap("npm test", &v(&["Bash(npm test)"]), &none));
        assert!(!may_wrap("npm test", &none, &none));
    }
}
