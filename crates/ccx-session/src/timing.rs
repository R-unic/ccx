//! Live turn breakdown (V0.3): where one turn's time goes, from send to result. Transcripts cannot say this, because
//! they have no record of a permission request or of the first token.
//!
//! Every moment of a turn is counted in exactly one bucket, so the buckets add up to the turn. When several things are
//! true at once the first of these wins: waiting for you, a tool running, thinking, the rest of the model's time.
//! A sub-agent's work is inside the tool time of the call that started it; its permission requests count as waiting.
//!
//! Pure: the caller passes the time of every event. Nothing here keeps message text or tool input.

use crate::SessionEvent;
use ccx_proto::{BlockStart, ContentBlock, ControlKind, Event};
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Tools whose permission request is a question for you rather than an approval.
const QUESTION_TOOLS: [&str; 2] = ["AskUserQuestion", "ExitPlanMode"];

/// One finished turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnTimes {
    /// From send to the first block of the reply.
    pub first_token: Duration,
    pub thinking: Duration,
    /// Writing text and tool input, and the wait before each later message.
    pub model: Duration,
    pub tool: Duration,
    /// Waiting for you to approve or deny a tool.
    pub permission: Duration,
    /// Waiting for you to answer a question or review a plan.
    pub question: Duration,
    /// Every request that was shown: the tool and how long it waited. Requests can overlap, so these may add up to more
    /// than `permission` and `question`.
    pub asks: Vec<(String, Duration)>,
    pub error: bool,
}

impl TurnTimes {
    pub fn total(&self) -> Duration {
        self.first_token + self.thinking + self.model + self.tool + self.permission + self.question
    }

    /// One line of `turns.jsonl`. `at` is when the turn ended, in milliseconds since the Unix epoch.
    pub fn to_json(&self, at: u64) -> String {
        let ms = |d: Duration| d.as_millis() as u64;
        serde_json::json!({
            "at": at,
            "first_token": ms(self.first_token),
            "thinking": ms(self.thinking),
            "model": ms(self.model),
            "tool": ms(self.tool),
            "permission": ms(self.permission),
            "question": ms(self.question),
            "asks": self.asks.iter().map(|(t, d)| serde_json::json!([t, ms(*d)])).collect::<Vec<_>>(),
            "error": self.error,
        })
        .to_string()
    }
}

struct Ask {
    request_id: String,
    tool_use_id: String,
    tool: String,
    since: Instant,
}

struct Run {
    /// Everything before this has been counted.
    last: Instant,
    times: TurnTimes,
    replied: bool,
    /// Index of the thinking block being streamed.
    thinking: Option<usize>,
    tools: HashSet<String>,
    asks: Vec<Ask>,
}

impl Run {
    /// Count the time since the last event into the bucket that was true during it.
    fn advance(&mut self, at: Instant) {
        let d = at.saturating_duration_since(self.last);
        self.last = self.last.max(at);
        let t = &mut self.times;
        let bucket = if self.asks.iter().any(|a| !QUESTION_TOOLS.contains(&a.tool.as_str())) {
            &mut t.permission
        } else if !self.asks.is_empty() {
            &mut t.question
        } else if !self.tools.is_empty() {
            &mut t.tool
        } else if self.thinking.is_some() {
            &mut t.thinking
        } else if !self.replied {
            &mut t.first_token
        } else {
            &mut t.model
        };
        *bucket += d;
    }

    fn close_asks(&mut self, at: Instant, which: impl Fn(&Ask) -> bool) {
        let mut i = 0;
        while i < self.asks.len() {
            if which(&self.asks[i]) {
                let a = self.asks.remove(i);
                self.times.asks.push((a.tool, at.saturating_duration_since(a.since)));
            } else {
                i += 1;
            }
        }
    }
}

/// Times the turn in progress, if any.
#[derive(Default)]
pub struct TurnClock {
    run: Option<Run>,
}

impl TurnClock {
    /// A message is about to be sent.
    pub fn start(&mut self, at: Instant) {
        self.run = Some(Run { last: at, times: TurnTimes::default(), replied: false, thinking: None, tools: HashSet::new(), asks: Vec::new() });
    }

    /// A permission, question or plan request was answered.
    pub fn answered(&mut self, request_id: &str, at: Instant) {
        let Some(run) = &mut self.run else { return };
        run.advance(at);
        run.close_asks(at, |a| a.request_id == request_id);
    }

    /// Feed one event, with the time it was read. Returns the finished turn on its `result`. A process that exits
    /// mid-turn drops the turn: there is no end to measure.
    pub fn observe(&mut self, ev: &SessionEvent, at: Instant) -> Option<TurnTimes> {
        let p = match ev {
            SessionEvent::Proto(p) => p,
            SessionEvent::Exited { .. } => {
                self.run = None;
                return None;
            }
            SessionEvent::BadLine { .. } | SessionEvent::Stderr(_) => return None,
        };
        let run = self.run.as_mut()?;
        run.advance(at);
        // A sub-agent asks through the same request, so those count whoever sent them.
        if let Event::ControlRequest(r) = &p.event {
            // An offer holds nothing up: the agent goes on, so the time is not spent waiting for the person.
            if let ControlKind::CanUseTool(t) = &r.kind {
                if r.request_id.starts_with(ccx_proto::codex::OFFER) {
                    return None;
                }
                run.asks.push(Ask { request_id: r.request_id.clone(), tool_use_id: t.tool_use_id.clone(), tool: t.tool_name.clone(), since: at });
            }
            return None;
        }
        if p.parent_tool_use_id.is_some() {
            return None;
        }
        match &p.event {
            Event::MessageStart { .. } => run.thinking = None,
            Event::BlockStart { index, block } => {
                run.replied = true;
                if matches!(block, BlockStart::Thinking) {
                    run.thinking = Some(*index);
                }
            }
            Event::BlockStop { index } if run.thinking == Some(*index) => run.thinking = None,
            // A call starts running once its block is complete, which is when this line arrives.
            Event::Assistant(m) => {
                run.replied = true;
                for b in &m.content {
                    if let ContentBlock::ToolUse { id, .. } = b {
                        run.tools.insert(id.clone());
                    }
                }
            }
            Event::User(u) => {
                for r in &u.tool_results {
                    run.tools.remove(&r.tool_use_id);
                    run.close_asks(at, |a| a.tool_use_id == r.tool_use_id);
                }
            }
            Event::Result(r) => {
                run.close_asks(at, |_| true);
                let mut times = self.run.take()?.times;
                times.error = r.is_error;
                return Some(times);
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_proto::parse_line;
    use serde_json::{json, Value};

    fn ev(v: Value) -> SessionEvent {
        SessionEvent::Proto(parse_line(&v.to_string()).expect("valid line").expect("an event"))
    }
    fn stream(e: Value) -> SessionEvent {
        ev(json!({ "type": "stream_event", "event": e }))
    }
    fn block_start(index: usize, kind: &str) -> SessionEvent {
        stream(json!({ "type": "content_block_start", "index": index, "content_block": { "type": kind } }))
    }
    fn block_stop(index: usize) -> SessionEvent {
        stream(json!({ "type": "content_block_stop", "index": index }))
    }
    fn call(id: &str, name: &str) -> SessionEvent {
        ev(json!({ "type": "assistant", "message": { "id": "m", "content": [{ "type": "tool_use", "id": id, "name": name, "input": {} }] } }))
    }
    fn tool_result(id: &str) -> SessionEvent {
        ev(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }] } }))
    }
    fn ask(request: &str, id: &str, tool: &str) -> SessionEvent {
        ev(json!({ "type": "control_request", "request_id": request, "request": { "subtype": "can_use_tool", "tool_name": tool, "tool_use_id": id, "input": {} } }))
    }
    fn done() -> SessionEvent {
        ev(json!({ "type": "result", "subtype": "success", "is_error": false }))
    }

    /// A clock started at zero, and a way to name later instants in seconds.
    fn started() -> (TurnClock, impl Fn(u64) -> Instant) {
        let t0 = Instant::now();
        let mut c = TurnClock::default();
        c.start(t0);
        (c, move |s| t0 + Duration::from_secs(s))
    }
    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn each_moment_of_a_turn_goes_into_one_bucket() {
        let (mut c, at) = started();
        c.observe(&block_start(0, "thinking"), at(2));
        c.observe(&block_stop(0), at(5));
        c.observe(&block_start(1, "tool_use"), at(6));
        c.observe(&call("t1", "Bash"), at(7));
        c.observe(&ask("r1", "t1", "Bash"), at(8));
        c.answered("r1", at(18));
        c.observe(&tool_result("t1"), at(22));
        let t = c.observe(&done(), at(25)).expect("turn finished");
        assert_eq!((t.first_token, t.thinking, t.model), (secs(2), secs(3), secs(5)));
        assert_eq!((t.tool, t.permission, t.question), (secs(5), secs(10), secs(0)));
        assert_eq!(t.total(), secs(25));
        assert_eq!(t.asks, vec![("Bash".to_owned(), secs(10))]);
        assert!(!t.error);
    }

    #[test]
    fn questions_are_counted_apart_from_approvals() {
        let (mut c, at) = started();
        c.observe(&call("t1", "AskUserQuestion"), at(1));
        c.observe(&ask("r1", "t1", "AskUserQuestion"), at(1));
        c.answered("r1", at(31));
        let t = c.observe(&done(), at(32)).unwrap();
        assert_eq!((t.question, t.permission), (secs(30), secs(0)));
    }

    #[test]
    fn a_request_closed_by_its_tool_result_or_the_turn_end_still_counts() {
        let (mut c, at) = started();
        c.observe(&ask("r1", "t1", "Edit"), at(1));
        c.observe(&tool_result("t1"), at(4));
        c.observe(&ask("r2", "t2", "Write"), at(5));
        let t = c.observe(&done(), at(7)).unwrap();
        assert_eq!(t.asks, vec![("Edit".to_owned(), secs(3)), ("Write".to_owned(), secs(2))]);
        assert_eq!(t.permission, secs(5));
    }

    #[test]
    fn a_sub_agents_events_do_not_end_or_split_the_call_that_runs_it() {
        let (mut c, at) = started();
        c.observe(&call("agent", "Agent"), at(1));
        c.observe(&ev(json!({ "type": "user", "parent_tool_use_id": "agent", "message": { "content": [{ "type": "tool_result", "tool_use_id": "agent", "content": "inner" }] } })), at(5));
        c.observe(&tool_result("agent"), at(9));
        let t = c.observe(&done(), at(9)).unwrap();
        assert_eq!(t.tool, secs(8));
    }

    #[test]
    fn nothing_is_reported_without_a_started_turn_or_after_the_process_exits() {
        let mut idle = TurnClock::default();
        assert_eq!(idle.observe(&done(), Instant::now()), None);
        let (mut c, at) = started();
        c.observe(&SessionEvent::Exited { code: Some(1) }, at(1));
        assert_eq!(c.observe(&done(), at(2)), None);
    }

    #[test]
    fn the_stored_line_holds_numbers_and_tool_names_only() {
        let t = TurnTimes { first_token: secs(1), tool: secs(2), asks: vec![("Bash".into(), secs(3))], error: true, ..Default::default() };
        let v: Value = serde_json::from_str(&t.to_json(42)).unwrap();
        assert_eq!(v, json!({ "at": 42, "first_token": 1000, "thinking": 0, "model": 0, "tool": 2000, "permission": 0, "question": 0, "asks": [["Bash", 3000]], "error": true }));
    }
}
