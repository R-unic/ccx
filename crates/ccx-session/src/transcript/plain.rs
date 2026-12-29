//! Plain-language wording for tool rows and permission prompts, built only from the tool name and input.

use serde_json::Value;

/// How far along a tool call is, for the tense of its sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Not started: "read Budget.xlsx", after "Claude wants to".
    Asking,
    /// Running: "Reading Budget.xlsx".
    Running,
    /// Finished: "Read Budget.xlsx".
    Done,
}

/// A plain sentence for a tool row. `names_target` is true when the sentence already names the file, so the row need not
/// repeat the path. `None` for tools without plain wording (other MCP tools): show their raw name.
pub fn plain_action(name: &str, input: Option<&Value>, phase: Phase) -> Option<(String, bool)> {
    let file = input.and_then(path_of).map(|p| base_name(&p));
    let (verb, rest, names_target): (&str, String, bool) = match name {
        "Read" => ("read", file.clone().unwrap_or_else(|| "a file".into()), file.is_some()),
        "Write" => ("save", file.clone().unwrap_or_else(|| "a file".into()), file.is_some()),
        "Edit" | "MultiEdit" | "NotebookEdit" => ("change", file.clone().unwrap_or_else(|| "a file".into()), file.is_some()),
        "Grep" | "Glob" => ("search", "the files".into(), false),
        "WebFetch" => ("open", "a web page".into(), false),
        "WebSearch" => ("search", "the web".into(), false),
        "Bash" | "PowerShell" => ("run", "a command".into(), false),
        "Task" | "Agent" => ("start", "another agent".into(), false),
        // Codex's other calls on agents it started (see `ccx_proto::codex`).
        "SendAgentInput" => ("send", "input to an agent".into(), false),
        "WaitForAgent" => ("wait", "for an agent".into(), false),
        "ResumeAgent" => ("resume", "an agent".into(), false),
        "CloseAgent" => ("close", "an agent".into(), false),
        // Claude's own messaging tools, and the ones ccx gives sessions of either agent.
        "SendMessage" | "mcp__ccx-peers__send_message" => ("send", "a message".into(), false),
        "ListAgents" | "mcp__ccx-peers__list_sessions" => ("list", "the open sessions".into(), false),
        "AskUserQuestion" => ("ask", "a question".into(), false),
        "ExitPlanMode" => ("propose", "a plan".into(), false),
        "ToolSearch" => ("look up", "tools".into(), false),
        "Skill" => ("use", "a skill".into(), false),
        _ => return None,
    };
    let text = match (phase, verb) {
        (Phase::Asking, v) => format!("{v} {rest}"),
        (Phase::Running, "read") => format!("Reading {rest}"),
        (Phase::Running, "save") => format!("Saving {rest}"),
        (Phase::Running, "change") => format!("Changing {rest}"),
        (Phase::Running, "search") => format!("Searching {rest}"),
        (Phase::Running, "open") => format!("Opening {rest}"),
        (Phase::Running, "run") => format!("Running {rest}"),
        (Phase::Running, "send") => format!("Sending {rest}"),
        (Phase::Running, "list") => format!("Listing {rest}"),
        (Phase::Running, "ask") => format!("Asking {rest}"),
        (Phase::Running, "propose") => format!("Proposing {rest}"),
        (Phase::Running, "look up") => format!("Looking up {rest}"),
        (Phase::Running, "use") => format!("Using {rest}"),
        (Phase::Running, "wait") => format!("Waiting {rest}"),
        (Phase::Running, "resume") => format!("Resuming {rest}"),
        (Phase::Running, "close") => format!("Closing {rest}"),
        (Phase::Running, _) => format!("Starting {rest}"),
        (Phase::Done, "read") => format!("Read {rest}"),
        (Phase::Done, "save") => format!("Saved {rest}"),
        (Phase::Done, "change") => format!("Changed {rest}"),
        (Phase::Done, "search") => format!("Searched {rest}"),
        (Phase::Done, "open") => format!("Opened {rest}"),
        (Phase::Done, "run") => format!("Ran {rest}"),
        (Phase::Done, "send") => format!("Sent {rest}"),
        (Phase::Done, "list") => format!("Listed {rest}"),
        (Phase::Done, "ask") => format!("Asked {rest}"),
        (Phase::Done, "propose") => format!("Proposed {rest}"),
        (Phase::Done, "look up") => format!("Looked up {rest}"),
        (Phase::Done, "use") => format!("Used {rest}"),
        (Phase::Done, "wait") => format!("Waited {rest}"),
        (Phase::Done, "resume") => format!("Resumed {rest}"),
        (Phase::Done, "close") => format!("Closed {rest}"),
        (Phase::Done, _) => format!("Started {rest}"),
    };
    Some((text, names_target))
}

/// Title of a permission prompt: "Claude wants to change Budget.xlsx". Unknown tools name the tool.
pub fn permission_title(agent: &str, name: &str, input: Option<&Value>) -> String {
    match plain_action(name, input, Phase::Asking) {
        Some((s, _)) => format!("{agent} wants to {s}"),
        None => format!("{agent} wants to use {name}"),
    }
}

/// A short warning for the few calls that can lose work or reach the internet, judged from the input alone.
pub fn risk_note(name: &str, input: Option<&Value>) -> Option<&'static str> {
    match name {
        "Bash" | "PowerShell" => {
            let c = input?.get("command")?.as_str()?.to_lowercase();
            let words: Vec<&str> = c.split(|ch: char| !(ch.is_alphanumeric() || ch == '-' || ch == '_')).filter(|w| !w.is_empty()).collect();
            let has = |ws: &[&str]| words.iter().any(|w| ws.contains(w));
            if has(&["rm", "rmdir", "del", "erase", "remove-item", "ri", "rd", "format", "shred"]) {
                Some("This can delete files.")
            } else if has(&["curl", "wget", "invoke-webrequest", "iwr", "invoke-restmethod", "irm", "scp", "ssh"]) {
                Some("This reaches the internet.")
            } else {
                None
            }
        }
        "WebFetch" => Some("This reaches the internet."),
        _ => None,
    }
}

fn path_of(v: &Value) -> Option<String> {
    ["file_path", "notebook_path"].iter().find_map(|k| v.get(*k).and_then(Value::as_str)).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn base_name(p: &str) -> String {
    p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(p).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sentences_name_the_file_not_the_tool() {
        let i = json!({"file_path": r"C:\Users\a\Budget.xlsx"});
        assert_eq!(plain_action("Edit", Some(&i), Phase::Done), Some(("Changed Budget.xlsx".into(), true)));
        assert_eq!(plain_action("Read", Some(&i), Phase::Running).unwrap().0, "Reading Budget.xlsx");
        assert_eq!(permission_title("Claude", "Write", Some(&i)), "Claude wants to save Budget.xlsx");
        assert_eq!(permission_title("ChatGPT", "Bash", Some(&json!({"command": "ls"}))), "ChatGPT wants to run a command");
        assert_eq!(plain_action("Bash", Some(&json!({"command": "ls"})), Phase::Done), Some(("Ran a command".into(), false)));
    }

    #[test]
    fn messages_read_alike_for_both_agents() {
        for name in ["SendMessage", "mcp__ccx-peers__send_message"] {
            assert_eq!(plain_action(name, None, Phase::Done).unwrap().0, "Sent a message");
            assert_eq!(permission_title("ChatGPT", name, None), "ChatGPT wants to send a message");
        }
        assert_eq!(plain_action("mcp__ccx-peers__list_sessions", None, Phase::Running).unwrap().0, "Listing the open sessions");
    }

    #[test]
    fn unknown_tools_keep_their_name() {
        assert!(plain_action("mcp__x__y", None, Phase::Done).is_none());
        assert_eq!(plain_action("AskUserQuestion", None, Phase::Running).unwrap().0, "Asking a question");
        assert_eq!(plain_action("ExitPlanMode", None, Phase::Done).unwrap().0, "Proposed a plan");
        assert_eq!(permission_title("Claude", "mcp__x__y", None), "Claude wants to use mcp__x__y");
        assert_eq!(plain_action("Read", None, Phase::Done).unwrap().0, "Read a file");
    }

    #[test]
    fn risk_comes_from_the_input_only() {
        let c = |s: &str| json!({ "command": s });
        assert_eq!(risk_note("Bash", Some(&c("rm -rf build"))), Some("This can delete files."));
        assert_eq!(risk_note("PowerShell", Some(&c("Remove-Item x"))), Some("This can delete files."));
        assert_eq!(risk_note("Bash", Some(&c("curl https://a.b"))), Some("This reaches the internet."));
        assert_eq!(risk_note("Bash", Some(&c("ls -la"))), None);
        assert_eq!(risk_note("Bash", Some(&c("git format-patch"))), None);
        assert_eq!(risk_note("Read", Some(&json!({"file_path": "a"}))), None);
    }
}
