//! Spots output that a filter (ccx's, rtk's, or ccx's read-dedup) held back and a later call had to fetch again: the
//! filter then cost a step instead of saving context.
//!
//! Three shapes count, each only when the first call is seen too:
//! * a filter saved the full output (`[full output: …/tee/…]`) and a later call opens that file;
//! * a command is run again with the filter off (`rtk proxy …`, `CCX_RAW=1 …`) within [`RERUN_WINDOW`] calls;
//! * read-dedup refused a `Read` and the file is read anyway within [`REFUSAL_WINDOW`] calls.
//!
//! Turning the filter off up front is not a recovery.

use serde_json::Value;

/// Calls back that an unfiltered re-run still answers.
const RERUN_WINDOW: usize = 5;
/// Calls after a refused read in which reading the file counts as getting around it.
const REFUSAL_WINDOW: usize = 3;
/// How ccx's read-dedup hook starts a refusal (`ccx-app`, `read_dedup::MARKER`).
pub(crate) const REFUSED: &str = "[ccx read-dedup]";
/// Programs whose output a filter shortens; re-running anything else with the filter off recovers nothing.
const FILTERED: [&str; 23] = [
    "git", "cargo", "gradlew", "npm", "pnpm", "yarn", "dotnet", "go", "pytest", "tsc", "eslint", "ruff", "make", "gh",
    "grep", "rg", "find", "ls", "tree", "cat", "head", "tail", "diff",
];

/// Whether a tool result is read-dedup refusing a read. The saved text is prefixed with the CLI's hook-error label.
pub(crate) fn is_refusal(result: &str) -> bool {
    let r = result.trim_start();
    r.strip_prefix("PreToolUse:Read hook error: ").unwrap_or(r).starts_with(REFUSED)
}

#[derive(Default)]
pub(crate) struct Recoveries {
    /// Calls seen so far.
    at: usize,
    /// Saved full outputs not opened yet: (file name, the call that was filtered).
    saved: Vec<(String, String)>,
    /// Recent filtered commands: (call number, command key, the call).
    ran: Vec<(usize, String, String)>,
    /// Refused reads: (call number, file name, the call).
    refused: Vec<(usize, String, String)>,
}

impl Recoveries {
    /// Take the next tool call. Returns the earlier call whose held-back output this one fetches.
    /// `call` is the one-line form used as evidence.
    pub(crate) fn observe(&mut self, name: &str, input: &Value, result: &str, call: &str) -> Option<String> {
        self.at += 1;
        let at = self.at;
        let command = input.get("command").and_then(Value::as_str);
        let target = command.or_else(|| input.get("file_path").and_then(Value::as_str)).unwrap_or_default().replace('\\', "/");
        self.ran.retain(|r| at - r.0 <= RERUN_WINDOW);
        self.refused.retain(|r| at - r.0 <= REFUSAL_WINDOW);

        let mut found = take(&mut self.saved, |s| target.contains(&s.0)).map(|s| s.1);
        let refusal = is_refusal(result);
        if !refusal && matches!(name, "Read" | "Bash") {
            let again = take(&mut self.refused, |r| target.contains(&r.1)).map(|r| r.2);
            found = found.or(again);
        }
        if name == "Bash" {
            // A heredoc body is data, not commands.
            let script = command.unwrap_or_default().split("<<").next().unwrap_or_default();
            // Only the head of a pipeline: what follows `|` reads that output, not the files or the repository.
            let heads = script.split(['\n', ';', '&']).filter_map(|c| c.split('|').next());
            for (unfiltered, key) in heads.filter_map(command_key) {
                if unfiltered {
                    let earlier = take(&mut self.ran, |r| r.0 < at && r.1 == key).map(|r| r.2);
                    found = found.or(earlier);
                } else {
                    self.ran.push((at, key, call.to_owned()));
                }
            }
        }

        if refusal {
            self.refused.push((at, file_name(&target).to_owned(), call.to_owned()));
        }
        if let Some(file) = saved_output(result) {
            self.saved.push((file.to_owned(), call.to_owned()));
        }
        found
    }
}

fn take<T>(v: &mut Vec<T>, matches: impl Fn(&T) -> bool) -> Option<T> {
    v.iter().position(matches).map(|i| v.remove(i))
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The name of the file a filter saved the full output to. The CLI's own truncation notice points elsewhere (no `tee`
/// folder) and does not count: no filter of ours caused it.
fn saved_output(result: &str) -> Option<&str> {
    let rest = &result[result.rfind("[full output: ")? + "[full output: ".len()..];
    let path = &rest[..rest.find(']')?];
    (path.contains("/tee/") || path.contains("\\tee\\")).then(|| file_name(path))
}

/// One simple command as (was the filter turned off, what it asks for: program and non-flag words). `None` for
/// programs no filter touches. The words must all match, so a narrower or wider look is not taken for a re-run.
fn command_key(segment: &str) -> Option<(bool, String)> {
    let mut s = segment.trim();
    let mut unfiltered = false;
    if let Some(rest) = s.strip_prefix("CCX_RAW=1 ") {
        (unfiltered, s) = (true, rest.trim_start());
    }
    if let Some(rest) = s.strip_prefix("rtk proxy ") {
        (unfiltered, s) = (true, rest.trim_start());
    } else if let Some(rest) = s.strip_prefix("rtk ") {
        s = rest.trim_start();
    }
    let mut words = s.split_whitespace().filter(|w| !w.starts_with('-') && !w.contains('>'));
    let program = file_name(words.next()?).trim_end_matches(".bat").trim_end_matches(".exe");
    if !FILTERED.contains(&program) {
        return None;
    }
    let key = std::iter::once(program).chain(words).collect::<Vec<_>>().join(" ");
    Some((unfiltered, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(r: &mut Recoveries, cmd: &str, result: &str) -> Option<String> {
        r.observe("Bash", &json!({ "command": cmd }), result, cmd)
    }

    #[test]
    fn an_unfiltered_rerun_recovers_only_what_ran_filtered_just_before() {
        let mut r = Recoveries::default();
        assert_eq!(bash(&mut r, "rtk proxy git log --oneline", "…"), None, "unfiltered up front");
        assert_eq!(bash(&mut r, "cd x && git diff --stat", "1 file"), None);
        assert_eq!(bash(&mut r, "cd x && rtk proxy git diff src/a.rs", "…"), None, "drilling into one file");
        assert_eq!(bash(&mut r, "cd x && rtk proxy git diff", "…").as_deref(), Some("cd x && git diff --stat"));
        bash(&mut r, "cat > s.py <<'EOF'\ngit log\nEOF", "");
        assert_eq!(bash(&mut r, "rtk proxy git log", "…"), None, "a heredoc body ran nothing");
        bash(&mut r, "git show a1 | grep x", "");
        assert_eq!(bash(&mut r, "git show b2 | rtk proxy grep x", ""), None, "a pipe filter on other input");
        bash(&mut r, "echo done", "done");
        assert_eq!(bash(&mut r, "rtk proxy echo done", "done"), None, "nothing filters echo");
        assert_eq!(bash(&mut r, "grep -n foo a.rs", "+3 more"), None);
        assert_eq!(bash(&mut r, "CCX_RAW=1 grep -n bar a.rs", ""), None, "a different search");
        assert_eq!(bash(&mut r, "CCX_RAW=1 grep foo a.rs", "").as_deref(), Some("grep -n foo a.rs"));
        bash(&mut r, "cargo test", "ok");
        for _ in 0..RERUN_WINDOW {
            bash(&mut r, "ls", "");
        }
        assert_eq!(bash(&mut r, "rtk proxy cargo test", ""), None, "too long ago");
    }

    #[test]
    fn opening_a_saved_full_output_recovers_it_once() {
        let mut r = Recoveries::default();
        bash(&mut r, "cargo build", "ccx: 2 errors\n[full output: C:/Users/x/AppData/Roaming/ccx/tee/17-4.txt]\n");
        bash(&mut r, "cargo doc", "[… earlier output omitted; full output: C:\\Temp\\claude\\b1.txt]");
        assert_eq!(r.observe("Read", &json!({ "file_path": "C:\\Temp\\claude\\b1.txt" }), "", "Read b1"), None);
        let open = json!({ "file_path": "C:\\Users\\x\\AppData\\Roaming\\ccx\\tee\\17-4.txt" });
        assert_eq!(r.observe("Read", &open, "", "Read tee").as_deref(), Some("cargo build"));
        assert_eq!(r.observe("Read", &open, "", "Read tee"), None);
    }

    #[test]
    fn reading_a_refused_file_anyway_recovers_it() {
        let mut r = Recoveries::default();
        let read = json!({ "file_path": "C:/repo/src/a.rs" });
        let note = format!("PreToolUse:Read hook error: {REFUSED} already shown");
        assert_eq!(r.observe("Read", &read, &note, "Read a.rs"), None);
        assert_eq!(r.observe("Edit", &read, "ok", "Edit a.rs"), None, "editing it fetches nothing");
        assert_eq!(bash(&mut r, "sed -n 1,40p src/a.rs", "fn a() {}").as_deref(), Some("Read a.rs"));
        r.observe("Read", &read, &note, "Read a.rs");
        assert_eq!(r.observe("Read", &read, "1\tfn a() {}", "Read a.rs").as_deref(), Some("Read a.rs"));
    }
}
