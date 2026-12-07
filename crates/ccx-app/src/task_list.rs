//! Claude's task list: turning it on, and reading it back for the checklist card above the composer.
//!
//! The non-interactive CLI ccx drives only offers the task tools when they are named in `--allowedTools` (verified on
//! CLI 2.1.337; they only edit Claude's own list). They then load on demand and Claude did not reach for them
//! unprompted, so a short system-prompt note says when to.

use ccx_session::{Item, Notice, SessionConfig, ToolStatus};
use serde_json::Value;

const TOOLS: [&str; 4] = ["TaskCreate", "TaskGet", "TaskList", "TaskUpdate"];

const PROMPT: &str = "# Task list (from the ccx app)
For work with three or more steps, keep a task list with TaskCreate and TaskUpdate (load them first if deferred): the user follows progress from it. Call TaskUpdate for every task: in_progress when you start it, completed the moment it is done (before the next task, never batched at the end). Complete or delete every task before your final reply.
";

/// Adds the task list to a session about to start, keeping what it already allows and appends.
pub fn enable(cfg: &mut SessionConfig) {
    cfg.allowed_tools.extend(TOOLS.map(str::to_owned));
    let base = cfg.append_system_prompt.take();
    cfg.append_system_prompt = Some(base.map_or_else(|| PROMPT.to_owned(), |b| format!("{b}\n{PROMPT}")));
}

/// The task list as the transcript left it.
pub struct Checklist {
    /// (status, text shown). In-progress items show their `activeForm`.
    pub items: Vec<(String, String)>,
    /// The turn was stopped and Claude has not touched the list since.
    pub cancelled: bool,
}

impl Checklist {
    /// Built from `TodoWrite` (each call replaces the list) and from `TaskCreate` / `TaskUpdate` (applied in order).
    /// Calls that failed or never finished changed nothing, so they are skipped.
    pub fn read(transcript: &[Item]) -> Self {
        // (id, status, subject, activeForm)
        let mut list: Vec<(String, String, String, Option<String>)> = Vec::new();
        let mut next = 1u32;
        let mut cancelled = false;
        // The user has spoken since the list last changed: a finished list is then old news.
        let mut new_request = false;
        for item in transcript {
            let t = match item {
                Item::Tool(t) if !matches!(t.status, ToolStatus::Error | ToolStatus::Aborted) => t,
                Item::Notice(Notice::Info(s)) if s == "Interrupted" => {
                    cancelled = true;
                    continue;
                }
                // Saved sessions keep the stop as the CLI wrote it, not as a notice.
                Item::User { text } => {
                    cancelled |= text.starts_with("[Request interrupted by user");
                    new_request = true;
                    continue;
                }
                _ => continue,
            };
            let Some(inp) = t.input.as_ref() else { continue };
            let s = |k: &str| inp.get(k).and_then(Value::as_str).map(str::to_owned);
            match t.name.as_str() {
                "TodoWrite" => {
                    let Some(a) = inp.get("todos").and_then(Value::as_array) else { continue };
                    list = a
                        .iter()
                        .filter_map(|t| Some((String::new(), t.get("status")?.as_str()?.to_owned(), t.get("content")?.as_str()?.to_owned(), t.get("activeForm").and_then(Value::as_str).map(str::to_owned))))
                        .collect();
                }
                "TaskCreate" => {
                    let Some(subject) = s("subject") else { continue };
                    if new_request && list.iter().all(|e| e.1 == "completed") {
                        list.clear();
                    }
                    // The result reads "Task #3 created successfully: ..."; fall back to counting.
                    let id = t.result.as_deref().and_then(|r| r.split('#').nth(1)).map(|r| r.chars().take_while(char::is_ascii_digit).collect::<String>()).filter(|d| !d.is_empty()).unwrap_or_else(|| next.to_string());
                    next = id.parse::<u32>().map_or(next, |n| n + 1);
                    list.push((id, "pending".into(), subject, s("activeForm")));
                }
                "TaskUpdate" => {
                    let Some(id) = s("taskId") else { continue };
                    if s("status").as_deref() == Some("deleted") {
                        list.retain(|e| e.0 != id);
                    } else if let Some(e) = list.iter_mut().find(|e| e.0 == id) {
                        if let Some(st) = s("status") {
                            e.1 = st;
                        }
                        if let Some(sub) = s("subject") {
                            e.2 = sub;
                        }
                        if let Some(af) = s("activeForm") {
                            e.3 = Some(af);
                        }
                    }
                }
                _ => continue,
            }
            cancelled = false;
            new_request = false;
        }
        let items = list.into_iter().map(|(_, st, sub, af)| if st == "in_progress" { (st, af.unwrap_or(sub)) } else { (st, sub) }).collect();
        Self { items, cancelled }
    }

    pub fn done(&self) -> usize {
        self.items.iter().filter(|(s, _)| s == "completed").count()
    }

    /// Whether the card belongs on screen: there is open work that has not been cancelled.
    pub fn open(&self) -> bool {
        !self.cancelled && self.done() < self.items.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_session::Transcript;
    use serde_json::json;

    #[test]
    fn adds_to_what_a_session_already_has() {
        let mut c = SessionConfig::new("claude", ".");
        c.allowed_tools = vec!["Read".into()];
        c.append_system_prompt = Some("base".into());
        enable(&mut c);
        assert_eq!(c.allowed_tools, ["Read", "TaskCreate", "TaskGet", "TaskList", "TaskUpdate"]);
        assert_eq!(c.append_system_prompt, Some(format!("base\n{PROMPT}")));
        // It rides along with every API call (cached).
        assert!(PROMPT.len() < 450 && !PROMPT.contains('\r'));
    }

    fn call(t: &mut Transcript, name: &str, input: Value, failed: bool) {
        t.push_history_tool(&format!("t{}", t.items.len()), name, input, Some("ok".into()), failed);
    }

    fn create(t: &mut Transcript, subject: &str) {
        call(t, "TaskCreate", json!({ "subject": subject }), false);
    }

    fn set(t: &mut Transcript, id: &str, status: &str) {
        call(t, "TaskUpdate", json!({ "taskId": id, "status": status }), false);
    }

    #[test]
    fn the_card_goes_away_when_everything_is_done_or_deleted() {
        let mut t = Transcript::new(None);
        assert!(!Checklist::read(&t.items).open(), "no list, no card");
        create(&mut t, "a");
        create(&mut t, "b");
        set(&mut t, "1", "completed");
        assert!(Checklist::read(&t.items).open());
        set(&mut t, "2", "completed");
        assert!(!Checklist::read(&t.items).open(), "all done");
        // The next request starts a fresh list instead of adding to the finished one.
        t.push_user("more");
        create(&mut t, "c");
        let c = Checklist::read(&t.items);
        assert!(c.open());
        assert_eq!(c.items, [("pending".to_owned(), "c".to_owned())]);
        set(&mut t, "3", "deleted");
        assert!(!Checklist::read(&t.items).open(), "deleted");
    }

    #[test]
    fn stopping_the_turn_cancels_the_card_until_the_list_changes() {
        for saved in [false, true] {
            let mut t = Transcript::new(None);
            create(&mut t, "a");
            if saved {
                t.push_user("[Request interrupted by user]");
            } else {
                t.push_notice(Notice::Info("Interrupted".into()));
            }
            assert!(!Checklist::read(&t.items).open());
            t.push_user("carry on");
            assert!(!Checklist::read(&t.items).open(), "a message alone does not bring it back");
            set(&mut t, "1", "in_progress");
            assert!(Checklist::read(&t.items).open());
        }
    }

    #[test]
    fn failed_calls_leave_no_phantom_task() {
        let mut t = Transcript::new(None);
        call(&mut t, "TaskCreate", json!({ "subject": "never made" }), true);
        assert!(Checklist::read(&t.items).items.is_empty());
    }
}
