//! `ccx hook rule-check` runs before a tool call in a project with a check in use (`ccx_workflow::checks`): a rule
//! that was written down and still broken. A matching call is refused once a session (or only warned about), with the
//! rule's text. Any failure prints nothing, so the call runs.

use std::io::{Read, Write};
use std::path::Path;

use ccx_workflow::checks::{self, Active, What};
use ccx_workflow::inbox::Inbox;
use serde_json::{json, Value};

/// The hook command for `--settings`, or `None` when `ccx.exe` cannot be named.
fn command() -> Option<String> {
    let exe = crate::hot::exe_path()?;
    Some(format!("{} hook rule-check", crate::filter_cmd::sh_quote(&exe)?))
}

/// The `cfg.hooks` groups for `checks`: one, on the tools they watch; none without a check, so a project that has
/// none pays nothing.
fn groups(checks: &[Active], cmd: &str) -> Vec<(String, Value)> {
    let mut tools: Vec<&str> = checks.iter().map(|a| a.check.tool.as_str()).filter(|t| checks::TOOLS.contains(t)).collect();
    tools.sort_unstable();
    tools.dedup();
    if tools.is_empty() {
        return Vec::new();
    }
    vec![("PreToolUse".into(), json!({ "matcher": tools.join("|"), "hooks": [{ "type": "command", "command": cmd }] }))]
}

/// The hook groups a new session in `folder` gets.
pub fn hook_groups(inbox: &Inbox, folder: &Path) -> Vec<(String, Value)> {
    let checks = checks::active(inbox, folder);
    if checks.is_empty() {
        return Vec::new();
    }
    command().map(|c| groups(&checks, &c)).unwrap_or_default()
}

/// `ccx hook rule-check`: always exits 0. The checks are read from the inbox on every call, so Revert switches one off
/// in sessions already running.
pub fn run_hook() -> i32 {
    let t = std::time::Instant::now();
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_CHECKS").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let (Some(inbox), Some(log), Some(cwd)) = (Inbox::default_path(), checks::default_log(), v["cwd"].as_str()) else { return 0 };
    let (events, out) = std::panic::catch_unwind(|| {
        let active = checks::active(&Inbox::load(&inbox), Path::new(cwd));
        if active.is_empty() {
            return (Vec::new(), None);
        }
        checks::decide(&active, &v, &checks::load_log(&log), ccx_workflow::spend::now_ms())
    })
    .unwrap_or_default();
    // Recorded before answering: a refusal that is not on record would be made again on every retry.
    if checks::append_log(&log, &events).is_err() {
        return 0;
    }
    if let Some(o) = &out {
        let mut so = std::io::stdout();
        let _ = so.write_all(o.to_string().as_bytes());
        let _ = so.flush();
    }
    if let Some(root) = crate::guard::Store::default_dir() {
        let outcome = if events.iter().any(|e| e.what == What::Refused) { "deny" } else if events.iter().any(|e| e.what == What::Warned) { "warn" } else { "pass" };
        let chars = out.as_ref().map_or(0, |o| o.to_string().len());
        crate::guard::Store::new(root).log_tool(v["session_id"].as_str().unwrap_or(""), "rule-check", outcome, t, chars, v["tool_name"].as_str());
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_workflow::checks::Check;

    #[test]
    fn the_hook_watches_only_the_tools_with_a_check() {
        let a = |id, tool: &str| Active { id, check: Check { tool: tool.into(), pattern: "abc".into(), warn: false, whole: false }, message: "m".into() };
        assert!(groups(&[], "ccx hook rule-check").is_empty());
        let g = groups(&[a(1, "Read"), a(2, "Bash"), a(3, "Bash"), a(4, "Agent")], "c");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].1["matcher"], "Bash|Read");
        assert_eq!(g[0].1["hooks"][0]["command"], "c");
    }
}
