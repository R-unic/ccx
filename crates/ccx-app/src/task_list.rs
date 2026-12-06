//! Turns on Claude's task list, which the checklist card above the composer shows.
//!
//! The non-interactive CLI ccx drives only offers the task tools when they are named in `--allowedTools` (verified on
//! CLI 2.1.337; they only edit Claude's own list). They then load on demand and Claude did not reach for them
//! unprompted, so a short system-prompt note says when to.

use ccx_session::SessionConfig;

const TOOLS: [&str; 4] = ["TaskCreate", "TaskGet", "TaskList", "TaskUpdate"];

const PROMPT: &str = "# Task list (from the ccx app)
For work with three or more steps, keep a task list with TaskCreate and TaskUpdate (load them first if deferred): the user follows progress from it. Mark each task in_progress when you start it and completed when it is done.
";

/// Adds the task list to a session about to start, keeping what it already allows and appends.
pub fn enable(cfg: &mut SessionConfig) {
    cfg.allowed_tools.extend(TOOLS.map(str::to_owned));
    let base = cfg.append_system_prompt.take();
    cfg.append_system_prompt = Some(base.map_or_else(|| PROMPT.to_owned(), |b| format!("{b}\n{PROMPT}")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_to_what_a_session_already_has() {
        let mut c = SessionConfig::new("claude", ".");
        c.allowed_tools = vec!["Read".into()];
        c.append_system_prompt = Some("base".into());
        enable(&mut c);
        assert_eq!(c.allowed_tools, ["Read", "TaskCreate", "TaskGet", "TaskList", "TaskUpdate"]);
        assert_eq!(c.append_system_prompt, Some(format!("base\n{PROMPT}")));
        // It rides along with every API call (cached).
        assert!(PROMPT.len() < 300 && !PROMPT.contains('\r'));
    }
}
