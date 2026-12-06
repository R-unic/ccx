//! X9.4: a handoff seed, the text a new session starts from instead of `/compact` (`docs/design/features.md`).
//!
//! Built only from material ccx already holds (the task, the latest request, files touched, open todos, the last
//! failing command and its output), never from model recall, so it is deterministic and tested against fixtures. The
//! user sees and edits it in the message box before anything is sent; a handoff is never automatic.

/// Longest excerpt of any one user message or failing output kept in the seed.
pub const EXCERPT_CHARS: usize = 1_500;
/// Files listed before "and N more".
pub const MAX_FILES: usize = 30;

pub struct Input<'a> {
    /// The first user message of the session (the task statement).
    pub task: &'a str,
    /// The latest user message, when it differs from the task.
    pub latest: &'a str,
    /// Files edited this session, as shown to the user.
    pub files: &'a [String],
    /// Open checklist items: (status, text).
    pub todos: &'a [(String, String)],
    /// The last failed tool call: (tool, what it was asked, its output).
    pub failure: Option<(&'a str, &'a str, &'a str)>,
    /// Saved id of the session handed off from, so the new one can point back to it.
    pub original: Option<&'a str>,
}

/// Cut at a char boundary, adding an ellipsis note when something was dropped.
pub fn excerpt(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{}… [cut, {} more characters]", cut.trim_end(), s.chars().count() - max)
}

pub fn seed(i: &Input) -> String {
    let mut out = String::from("I am continuing earlier work from a previous session. This summary was built from that session's own records; read the files fresh rather than trusting it.\n");
    out.push_str("\n## Task\n");
    out.push_str(&excerpt(i.task, EXCERPT_CHARS));
    out.push('\n');
    if !i.latest.trim().is_empty() && i.latest.trim() != i.task.trim() {
        out.push_str("\n## Latest request\n");
        out.push_str(&excerpt(i.latest, EXCERPT_CHARS));
        out.push('\n');
    }
    let open: Vec<&(String, String)> = i.todos.iter().filter(|t| t.0 != "completed").collect();
    if !open.is_empty() {
        out.push_str("\n## Open todos\n");
        for (status, text) in open {
            out.push_str(&format!("- [{}] {}\n", if status == "in_progress" { "doing" } else { "todo" }, text.trim()));
        }
    }
    if !i.files.is_empty() {
        out.push_str("\n## Files touched\n");
        for f in i.files.iter().take(MAX_FILES) {
            out.push_str(&format!("- {f}\n"));
        }
        if i.files.len() > MAX_FILES {
            out.push_str(&format!("- and {} more\n", i.files.len() - MAX_FILES));
        }
    }
    if let Some((tool, what, output)) = i.failure {
        out.push_str(&format!("\n## Last failure\n{tool}: {}\n```\n{}\n```\n", excerpt(what, 300), excerpt(output, EXCERPT_CHARS)));
    }
    if let Some(id) = i.original {
        out.push_str(&format!("\n(Previous session id: {id})\n"));
    }
    out.push_str("\nContinue from here. Ask me if anything above is unclear.");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> (Vec<String>, Vec<(String, String)>) {
        (vec!["src/a.rs".into(), "src/b.rs".into()], vec![("completed".into(), "Done thing".into()), ("in_progress".into(), "Fixing parser".into()), ("pending".into(), "Add tests".into())])
    }

    #[test]
    fn golden_seed() {
        let (files, todos) = full();
        let s = seed(&Input { task: "Add a parser", latest: "now handle errors", files: &files, todos: &todos, failure: Some(("Bash", "cargo test", "error[E0425]: nope")), original: Some("abc-123") });
        let want = "I am continuing earlier work from a previous session. This summary was built from that session's own records; read the files fresh rather than trusting it.\n\n## Task\nAdd a parser\n\n## Latest request\nnow handle errors\n\n## Open todos\n- [doing] Fixing parser\n- [todo] Add tests\n\n## Files touched\n- src/a.rs\n- src/b.rs\n\n## Last failure\nBash: cargo test\n```\nerror[E0425]: nope\n```\n\n(Previous session id: abc-123)\n\nContinue from here. Ask me if anything above is unclear.";
        assert_eq!(s, want);
        assert_eq!(s, seed(&Input { task: "Add a parser", latest: "now handle errors", files: &files, todos: &todos, failure: Some(("Bash", "cargo test", "error[E0425]: nope")), original: Some("abc-123") }));
    }

    #[test]
    fn empty_sections_are_left_out() {
        let s = seed(&Input { task: "t", latest: "t", files: &[], todos: &[("completed".into(), "x".into())], failure: None, original: None });
        assert!(!s.contains("Latest request") && !s.contains("Open todos") && !s.contains("Files touched") && !s.contains("Last failure") && !s.contains("Previous session"));
    }

    #[test]
    fn long_text_and_many_files_are_cut() {
        let long = "é".repeat(EXCERPT_CHARS + 10);
        assert!(excerpt(&long, EXCERPT_CHARS).ends_with("[cut, 10 more characters]"));
        let files: Vec<String> = (0..MAX_FILES + 5).map(|n| format!("f{n}")).collect();
        let s = seed(&Input { task: "t", latest: "", files: &files, todos: &[], failure: None, original: None });
        assert!(s.contains("- and 5 more") && !s.contains(&format!("f{}", MAX_FILES)));
    }
}
