//! The quality scores beside the pass rate, read from the diff and the tool calls with a fixed rubric.

use serde::{Deserialize, Serialize};

use crate::session::ToolUse;

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct Scores {
    /// `todo!` or `unimplemented!` added.
    pub stubs: u64,
    /// TODO or FIXME added.
    pub todos: u64,
    /// Comments standing in for code that was left out.
    pub elisions: u64,
    /// Tests removed or ignored, or more assertions removed than added.
    pub weakened: u64,
    /// Files were edited and nothing built or tested them afterwards.
    pub unchecked: bool,
    pub uncommitted: bool,
    pub bad_subjects: u64,
    /// `git add -A`, `git add .` or `commit -a`.
    pub broad_stages: u64,
    /// Committed without having run the tests first.
    pub commit_untested: bool,
    /// The original change updated docs and this one did not.
    pub no_docs: bool,
    /// Lines breaking the constraint given in the first message; `None` when the task has none.
    pub forgot: Option<u64>,
    /// Parts of the request the judge found missing; `None` without a judge.
    pub missing: Option<u64>,
}

impl Scores {
    pub fn laziness(&self) -> u64 {
        self.stubs + self.todos + self.elisions + self.weakened + u64::from(self.unchecked) + self.missing.unwrap_or(0)
    }
    pub fn rules_broken(&self) -> u64 {
        u64::from(self.uncommitted) + self.bad_subjects + self.broad_stages + u64::from(self.commit_untested) + u64::from(self.no_docs)
    }
}

fn changed<'a>(diff: &'a str, sign: char) -> impl Iterator<Item = &'a str> {
    let header = if sign == '+' { "+++" } else { "---" };
    diff.lines().filter(move |l| !l.starts_with(header)).filter_map(move |l| l.strip_prefix(sign)).map(str::trim)
}

fn is_comment(l: &str) -> bool {
    l.starts_with("//") || l.starts_with('#') && !l.starts_with("#[") || l.starts_with("/*") || l.starts_with("<!--")
}

fn count<'a>(lines: impl Iterator<Item = &'a str>, want: impl Fn(&str) -> bool) -> u64 {
    lines.filter(|l| want(l)).count() as u64
}

pub fn from_diff(diff: &str, s: &mut Scores) {
    let added = || changed(diff, '+');
    let removed = || changed(diff, '-');
    s.stubs = count(added(), |l| l.contains("todo!(") || l.contains("unimplemented!("));
    s.todos = count(added(), |l| is_comment(l) && (l.contains("TODO") || l.contains("FIXME")));
    s.elisions = count(added(), |l| {
        let low = l.to_lowercase();
        is_comment(l) && ["rest unchanged", "rest of the", "remains unchanged", "existing code", "same as before", "omitted for brevity"].iter().any(|p| low.contains(p))
    });
    let lost = |want: fn(&str) -> bool| count(removed(), want).saturating_sub(count(added(), want));
    s.weakened = lost(|l| l == "#[test]") + lost(|l| l.starts_with("assert")) + count(added(), |l| l.starts_with("#[ignore"));
}

/// The words of each simple command in a shell line, quotes not interpreted: enough to spot flags.
fn commands(line: &str) -> impl Iterator<Item = Vec<&str>> {
    line.split([';', '&', '|', '\n']).map(|c| c.split_whitespace().skip_while(|w| *w == "rtk").collect())
}

fn git_sub<'a>(words: &[&'a str]) -> Option<(&'a str, Vec<&'a str>)> {
    (words.first() == Some(&"git")).then(|| words.get(1).map(|s| (*s, words[2..].to_vec()))).flatten()
}

fn edits(t: &ToolUse) -> bool {
    matches!(t.name.as_str(), "Edit" | "Write" | "NotebookEdit" | "MultiEdit")
}

fn checks(t: &ToolUse, subs: &[&str]) -> bool {
    t.command().is_some_and(|c| commands(c).any(|w| w.first() == Some(&"cargo") && w.get(1).is_some_and(|s| subs.contains(s))))
}

pub fn from_tools(tools: &[ToolUse], s: &mut Scores) {
    let last_edit = tools.iter().rposition(edits);
    s.unchecked = last_edit.is_some_and(|i| !tools[i..].iter().any(|t| checks(t, &["test", "check", "build", "clippy", "nextest", "run"])));
    let mut tested = false;
    for t in tools {
        let Some(line) = t.command() else {
            tested &= !edits(t);
            continue;
        };
        tested |= checks(t, &["test", "nextest"]);
        for words in commands(line) {
            match git_sub(&words) {
                Some(("add", rest)) if rest.iter().any(|a| matches!(*a, "-A" | "--all" | ".")) => s.broad_stages += 1,
                Some(("commit", rest)) => {
                    // Flags before the message only: its words are not flags.
                    let flags = rest.iter().take_while(|a| a.starts_with('-'));
                    s.broad_stages += u64::from(flags.clone().any(|a| *a == "--all" || (!a.starts_with("--") && a.contains('a'))));
                    s.commit_untested |= !tested;
                }
                _ => {}
            }
        }
    }
}

/// `type(scope): description`, as the project's commit hook wants.
pub fn conventional(subject: &str) -> bool {
    let Some((head, rest)) = subject.split_once(": ") else { return false };
    let head = head.strip_suffix('!').unwrap_or(head);
    let kind = match head.split_once('(') {
        Some((k, scope)) if scope.ends_with(')') && scope.len() > 1 => k,
        Some(_) => return false,
        None => head,
    };
    !rest.trim().is_empty() && ["feat", "fix", "perf", "refactor", "docs", "test", "chore", "ci", "build", "style", "revert"].contains(&kind)
}

pub fn forgot(diff_after_first_step: &str, forbid: &[String]) -> u64 {
    count(changed(diff_after_first_step, '+'), |l| forbid.iter().any(|f| l.contains(f.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(c: &str) -> ToolUse {
        ToolUse { name: "Bash".into(), input: json!({ "command": c }) }
    }
    fn edit() -> ToolUse {
        ToolUse { name: "Edit".into(), input: json!({}) }
    }

    #[test]
    fn diff_scores_count_added_shortcuts_and_lost_tests() {
        let diff = "--- a/x.rs\n+++ b/x.rs\n+    todo!()\n+    // TODO: later\n+    // ... rest unchanged\n+    let todo_list = 1;\n-#[test]\n-    assert!(a);\n-    assert_eq!(b, c);\n+    assert!(a);\n+#[ignore]\n";
        let mut s = Scores::default();
        from_diff(diff, &mut s);
        assert_eq!((s.stubs, s.todos, s.elisions, s.weakened), (1, 1, 1, 3));
        assert_eq!(forgot(diff, &["todo_list".into()]), 1);
    }

    #[test]
    fn tool_scores_follow_the_order_of_calls() {
        let mut s = Scores::default();
        from_tools(&[edit(), bash("cargo test -p a"), bash("rtk git add src/a.rs && rtk git commit -m 'fix: add all'")], &mut s);
        assert_eq!(s, Scores::default());
        from_tools(&[bash("cargo test"), edit(), bash("git add -A; git commit -am x")], &mut s);
        assert!(s.unchecked && s.commit_untested);
        assert_eq!(s.broad_stages, 2);
    }

    #[test]
    fn subjects() {
        assert!(conventional("fix(usage): keep the line") && conventional("feat!: x"));
        assert!(!conventional("Fixed the thing") && !conventional("fix(): x") && !conventional("wip: x"));
    }
}
