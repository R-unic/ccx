//! A rule that was written down and still broken (`ccx_workflow::checks`): before a tool call in a project with such a
//! check in use, a matching call is refused once a session (or only warned about), with the rule's text. Part of `ccx hook
//! shell` for shell calls, `ccx hook rule-check` for the other tools. Any failure says nothing, so the call runs.

use std::path::Path;

use ccx_workflow::checks::{self, What};
use ccx_workflow::inbox::Inbox;
use serde_json::Value;

/// The tools that a check in use in `folder` watches.
pub fn watched(inbox: &Inbox, folder: &Path) -> Vec<&'static str> {
    let active = checks::active(inbox, folder);
    checks::TOOLS.into_iter().filter(|t| active.iter().any(|a| a.check.tool == *t)).collect()
}

/// The hook for those of the `watched` tools that are no shell. None without one, so a project that has no check pays
/// nothing.
pub fn hook_groups(watched: &[&str]) -> Vec<(String, Value)> {
    let tools: Vec<&str> = watched.iter().copied().filter(|t| !crate::build_lock::TOOLS.contains(t)).collect();
    let hook = crate::hooks::entry(&["rule-check"]).filter(|_| !tools.is_empty());
    hook.map(|h| ("PreToolUse".to_owned(), crate::hooks::group(&tools.join("|"), h))).into_iter().collect()
}

/// What the checks say to this call. They are read from the inbox on every call, so Revert switches one off in sessions
/// already running.
pub fn check_call(call: &Value) -> (&'static str, Option<Value>) {
    let (Some(inbox), Some(log), Some(cwd)) = (Inbox::default_path(), checks::default_log(), call["cwd"].as_str()) else { return ("pass", None) };
    let active = checks::active(&Inbox::load(&inbox), Path::new(cwd));
    if active.is_empty() {
        return ("pass", None);
    }
    let (events, reply) = checks::decide(&active, call, &checks::load_log(&log), ccx_workflow::spend::now_ms());
    // Recorded before answering: a refusal that is not on record would be made again on every retry.
    if checks::append_log(&log, &events).is_err() {
        return ("pass", None);
    }
    let did = |what| events.iter().any(|e| e.what == what);
    (if did(What::Refused) { "deny" } else if did(What::Warned) { "warn" } else { "pass" }, reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_own_hook_leaves_the_shells_to_theirs() {
        assert!(hook_groups(&[]).is_empty() && hook_groups(&["Bash", "PowerShell"]).is_empty());
        let g = hook_groups(&["Bash", "Read", "Edit"]);
        assert_eq!(g.len(), 1);
        assert_eq!((g[0].0.as_str(), &g[0].1["matcher"]), ("PreToolUse", &Value::from("Read|Edit")));
        assert_eq!(g[0].1["hooks"][0]["args"], serde_json::json!(["hook", "rule-check"]));
    }
}
