//! Spawned agents: which tool calls start another agent, and the id of one left working in the background.

use serde_json::Value;

/// What a call that starts another agent says about it. Every field is empty while the input still streams.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Spawn<'a> {
    /// The agent type ("Explore"), when the call names one.
    pub kind: Option<&'a str>,
    pub description: Option<&'a str>,
    /// A model other than the session's own, when the call asks for one.
    pub model: Option<&'a str>,
}

/// The spawn a tool call makes, or `None` for any other tool. Codex's `spawnAgent` arrives as `Task` too.
pub fn spawn<'a>(name: &str, input: Option<&'a Value>) -> Option<Spawn<'a>> {
    if !matches!(name, "Task" | "Agent") {
        return None;
    }
    let field = |k| input?.get(k)?.as_str().map(str::trim).filter(|s| !s.is_empty());
    Some(Spawn { kind: field("subagent_type"), description: field("description"), model: field("model") })
}

/// The id of the agent a call left working, read from the CLI's launch notice. It is the agent's background task id.
pub fn background_agent_id(result: &str) -> Option<&str> {
    let notice = result.strip_prefix("Async agent launched")?;
    notice.lines().find_map(|l| l.strip_prefix("agentId:"))?.split_whitespace().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_agent_calls_are_spawns() {
        let input = json!({"description": "Find the parser", "subagent_type": "Explore", "model": "haiku", "prompt": "p"});
        assert_eq!(spawn("Agent", Some(&input)), Some(Spawn { kind: Some("Explore"), description: Some("Find the parser"), model: Some("haiku") }));
        assert_eq!(spawn("Task", None), Some(Spawn::default()), "still a spawn while its input streams");
        assert_eq!(spawn("Bash", Some(&input)), None);
        assert_eq!(spawn("WaitForAgent", Some(&input)), None);
    }

    #[test]
    fn a_background_launch_names_its_task() {
        let notice = "Async agent launched successfully. (internal)\nagentId: a5160e5ed0212e32d (internal ID - do not mention)\nThe agent is working in the background.";
        assert_eq!(background_agent_id(notice), Some("a5160e5ed0212e32d"));
        assert_eq!(background_agent_id("The report.\nagentId: a1 (use SendMessage)"), None, "a finished agent's report");
        assert_eq!(background_agent_id("Async agent launched successfully."), None);
    }
}
