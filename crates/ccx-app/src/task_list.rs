//! Claude's task list: turning it on, and reading it back for its checklist cards.
//!
//! The non-interactive CLI ccx drives only offers the task tools when they are named in `--allowedTools` (verified on
//! CLI 2.1.337; they only edit Claude's own list). They then load on demand and Claude did not reach for them
//! unprompted, so a short system-prompt note says when to.

use ccx_session::{Item, Notice, SessionConfig, ToolStatus};
use serde_json::Value;

const TOOLS: [&str; 4] = ["TaskCreate", "TaskGet", "TaskList", "TaskUpdate"];

const PROMPT: &str = "# Task list (from the ccx app)
For work with three or more steps, keep a task list with TaskCreate and TaskUpdate (load them first if deferred): the user follows progress from it. Create tasks in the order you will do them, with no umbrella task, one in_progress at a time (set one you leave unfinished back to pending). Mark each in_progress when you start it and completed the moment it is done, never batched. Your last tool call before the final reply must leave no task pending or in_progress: complete it, or delete it if skipped.
";

/// Adds the task list to a Claude session about to start, keeping what it already allows and appends. Codex has a
/// checklist tool of its own, which needs no switching on; its updates arrive as `TodoWrite` calls.
pub fn enable(cfg: &mut SessionConfig) {
    if cfg.agent != ccx_session::Agent::Claude {
        return;
    }
    cfg.allowed_tools.extend(TOOLS.map(str::to_owned));
    let base = cfg.append_system_prompt.take();
    cfg.append_system_prompt = Some(base.map_or_else(|| PROMPT.to_owned(), |b| format!("{b}\n{PROMPT}")));
}

/// One task list as the transcript left it.
#[derive(Clone, Default, PartialEq)]
pub struct Checklist {
    /// Item index of the call that started the list: its card sits there once it is no longer pinned.
    pub at: usize,
    /// (status, text shown), in the order the work happened: completed tasks in the order they finished, then the
    /// started ones in the order they started, then the pending ones as created. Only the one started last is
    /// `in_progress` (and shows its `activeForm`); any started before it and still unfinished is `set_aside`.
    pub items: Vec<(String, String)>,
    /// The turn was stopped and Claude has not touched the list since.
    pub cancelled: bool,
    /// The user has sent a message since the list last changed.
    pub answered: bool,
    /// The turn ended with a normal reply and the session is idle with no background work: nothing will touch the list
    /// until the user speaks, so it leaves the spot above the composer. Set by the chat, not read from the transcript.
    pub settled: bool,
}

#[derive(Default)]
struct Draft {
    at: usize,
    // (id, status, subject, activeForm, item index of the last status change)
    tasks: Vec<(String, String, String, Option<String>, usize)>,
    cancelled: bool,
    answered: bool,
}

impl Checklist {
    /// The latest list (empty when Claude never kept one).
    pub fn read(transcript: &[Item]) -> Self {
        Self::all(transcript).pop().unwrap_or_default()
    }

    /// Every list of the conversation, oldest first. Built from `TodoWrite` (each call replaces the list) and from
    /// `TaskCreate` / `TaskUpdate` (applied in order). A new list starts when Claude adds tasks for a new request after
    /// finishing the previous one. Calls that failed or never finished changed nothing, so they are skipped.
    pub fn all(transcript: &[Item]) -> Vec<Self> {
        let mut lists: Vec<Draft> = Vec::new();
        let mut next = 1u32;
        // The user has spoken since a list last changed: a finished list is then old news.
        let mut new_request = false;
        for (ix, item) in transcript.iter().enumerate() {
            let stopped = match item {
                Item::Notice(Notice::Info(s)) => s == "Interrupted",
                // Saved sessions keep the stop as the CLI wrote it, not as a notice.
                Item::User { text } => {
                    let stop = text.starts_with("[Request interrupted by user");
                    if !stop {
                        new_request = true;
                        if let Some(l) = lists.last_mut() {
                            l.answered = true;
                        }
                    }
                    stop
                }
                _ => false,
            };
            if stopped {
                if let Some(l) = lists.last_mut() {
                    l.cancelled = true;
                }
            }
            let Item::Tool(t) = item else { continue };
            if matches!(t.status, ToolStatus::Error | ToolStatus::Aborted) {
                continue;
            }
            let Some(inp) = t.input.as_ref() else { continue };
            let s = |k: &str| inp.get(k).and_then(Value::as_str).map(str::to_owned);
            let finished = |l: &Draft| l.tasks.iter().all(|e| e.1 == "completed");
            match t.name.as_str() {
                "TodoWrite" | "TaskCreate" => {
                    if lists.last().is_none_or(|l| new_request && finished(l)) {
                        lists.push(Draft { at: ix, ..Draft::default() });
                    }
                }
                "TaskUpdate" => {}
                _ => continue,
            }
            let Some(list) = lists.last_mut() else { continue };
            // A list emptied by deletions has no card left: the next task puts it here.
            if list.tasks.is_empty() {
                list.at = ix;
            }
            match t.name.as_str() {
                "TodoWrite" => {
                    let Some(a) = inp.get("todos").and_then(Value::as_array) else { continue };
                    list.tasks = a
                        .iter()
                        .filter_map(|t| Some((String::new(), t.get("status")?.as_str()?.to_owned(), t.get("content")?.as_str()?.to_owned(), t.get("activeForm").and_then(Value::as_str).map(str::to_owned), 0)))
                        .collect();
                }
                "TaskCreate" => {
                    let Some(subject) = s("subject") else { continue };
                    // The result reads "Task #3 created successfully: ..."; fall back to counting.
                    let id = t.result.as_deref().and_then(|r| r.split('#').nth(1)).map(|r| r.chars().take_while(char::is_ascii_digit).collect::<String>()).filter(|d| !d.is_empty()).unwrap_or_else(|| next.to_string());
                    next = id.parse::<u32>().map_or(next, |n| n + 1);
                    list.tasks.push((id, "pending".into(), subject, s("activeForm"), ix));
                }
                _ => {
                    let Some(id) = s("taskId") else { continue };
                    if s("status").as_deref() == Some("deleted") {
                        list.tasks.retain(|e| e.0 != id);
                    } else if let Some(e) = list.tasks.iter_mut().find(|e| e.0 == id) {
                        if let Some(st) = s("status").filter(|st| *st != e.1) {
                            e.1 = st;
                            e.4 = ix;
                        }
                        if let Some(sub) = s("subject") {
                            e.2 = sub;
                        }
                        if let Some(af) = s("activeForm") {
                            e.3 = Some(af);
                        }
                    }
                }
            }
            list.cancelled = false;
            list.answered = false;
            new_request = false;
        }
        lists
            .into_iter()
            .filter(|l| !l.tasks.is_empty())
            .map(|mut l| {
                // Stable: pending tasks keep their creation order, as do TodoWrite lists (no history to sort by).
                l.tasks.sort_by_key(|e| match e.1.as_str() {
                    "completed" => (0, e.4),
                    "in_progress" => (1, e.4),
                    _ => (2, 0),
                });
                // Steering leaves tasks marked in progress behind: only the one started last is being worked on.
                let current = l.tasks.iter().rposition(|e| e.1 == "in_progress");
                let items = l.tasks.into_iter().enumerate().map(|(i, (_, st, sub, af, _))| match st.as_str() {
                    "in_progress" if current == Some(i) => (st, af.unwrap_or(sub)),
                    "in_progress" => ("set_aside".to_owned(), sub),
                    _ => (st, sub),
                });
                Self { at: l.at, cancelled: l.cancelled, answered: l.answered, settled: false, items: items.collect() }
            })
            .collect()
    }

    /// Leading finished tasks a card may fold into one line: all but the last two, while the list has work left. A
    /// single one is not folded (the line replacing it is as tall).
    pub fn foldable(&self) -> usize {
        let done = self.done();
        if done < self.items.len() && done > 3 {
            done - 2
        } else {
            0
        }
    }

    pub fn done(&self) -> usize {
        self.items.iter().filter(|(s, _)| s == "completed").count()
    }

    /// There is open work that has not been cancelled.
    pub fn open(&self) -> bool {
        !self.cancelled && self.done() < self.items.len()
    }

    /// The newest list stays above the composer while it has open work, and after that until the next message, unless
    /// the session has settled (see `settled`).
    pub fn pinned(&self) -> bool {
        !self.settled && (self.open() || !self.answered)
    }

    /// Whether `transcript` ends in a normal reply: the last item is finished assistant text, not a stop, an error or a
    /// tool still running.
    pub fn ends_with_reply(transcript: &[Item]) -> bool {
        matches!(transcript.last(), Some(Item::Text { streaming: false, nested: false, .. }))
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
        let mut c = SessionConfig::new("codex", ".");
        c.agent = ccx_session::Agent::Codex;
        enable(&mut c);
        assert!(c.allowed_tools.is_empty() && c.append_system_prompt.is_none(), "Codex has no such tools");
        // It rides along with every API call (cached).
        assert!(PROMPT.len() < 560 && !PROMPT.contains('\r'));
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
    fn lists_open_and_close_with_their_tasks() {
        let mut t = Transcript::new(None);
        assert!(!Checklist::read(&t.items).open(), "no list");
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
    fn stopping_the_turn_cancels_the_list_until_it_changes() {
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
    fn each_finished_list_stays_where_it_was_started() {
        let mut t = Transcript::new(None);
        t.push_user("one");
        create(&mut t, "a");
        set(&mut t, "1", "completed");
        t.push_user("two");
        create(&mut t, "b");
        let all = Checklist::all(&t.items);
        assert_eq!(all.iter().map(|l| (l.at, l.done(), l.items.len())).collect::<Vec<_>>(), [(1, 1, 1), (4, 0, 1)]);
    }

    #[test]
    fn a_list_stays_pinned_until_it_is_over_and_answered() {
        let mut t = Transcript::new(None);
        t.push_user("one");
        create(&mut t, "a");
        t.push_user("also this");
        assert!(Checklist::read(&t.items).pinned(), "open work survives a message");
        set(&mut t, "1", "completed");
        assert!(Checklist::read(&t.items).pinned(), "just finished");
        t.push_user("two");
        assert!(!Checklist::read(&t.items).pinned());
        create(&mut t, "b");
        t.push_user("[Request interrupted by user]");
        assert!(Checklist::read(&t.items).pinned(), "the stop itself is not a message");
        t.push_user("never mind");
        assert!(!Checklist::read(&t.items).pinned());
    }

    #[test]
    fn a_settled_list_leaves_the_pinned_spot_even_with_open_work() {
        let mut t = Transcript::new(None);
        t.push_user("one");
        create(&mut t, "a");
        let mut c = Checklist::read(&t.items);
        assert!(c.pinned() && c.open());
        c.settled = true;
        assert!(!c.pinned(), "the turn ended with a reply and nothing is running");
        assert!(!Checklist::ends_with_reply(&t.items), "a tool call is not a reply");
        assert!(!Checklist::ends_with_reply(&[]));
    }

    #[test]
    fn tasks_show_in_the_order_the_work_happened() {
        let mut t = Transcript::new(None);
        for s in ["a", "b", "c", "d", "e"] {
            create(&mut t, s);
        }
        set(&mut t, "1", "completed");
        set(&mut t, "5", "in_progress");
        set(&mut t, "4", "completed");
        set(&mut t, "2", "in_progress");
        // Re-sending the same status does not move a task.
        set(&mut t, "5", "in_progress");
        let order = |t: &Transcript| Checklist::read(&t.items).items.into_iter().map(|(s, n)| format!("{n}:{s}")).collect::<Vec<_>>();
        assert_eq!(order(&t), ["a:completed", "d:completed", "e:set_aside", "b:in_progress", "c:pending"]);
        set(&mut t, "2", "completed");
        assert_eq!(order(&t), ["a:completed", "d:completed", "b:completed", "e:in_progress", "c:pending"]);
    }

    #[test]
    fn older_finished_tasks_fold_while_work_is_left() {
        let mut t = Transcript::new(None);
        for s in ["a", "b", "c", "d", "e"] {
            create(&mut t, s);
        }
        for id in ["1", "2", "3"] {
            set(&mut t, id, "completed");
        }
        assert_eq!(Checklist::read(&t.items).foldable(), 0, "three still fit");
        set(&mut t, "4", "completed");
        assert_eq!(Checklist::read(&t.items).foldable(), 2);
        set(&mut t, "5", "completed");
        assert_eq!(Checklist::read(&t.items).foldable(), 0, "a finished list shows whole");
    }

    #[test]
    fn failed_calls_leave_no_phantom_task() {
        let mut t = Transcript::new(None);
        call(&mut t, "TaskCreate", json!({ "subject": "never made" }), true);
        assert!(Checklist::read(&t.items).items.is_empty());
    }
}
