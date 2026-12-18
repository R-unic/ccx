//! The workflow state machine. Pure: no processes, no clock reads except the record's wall-clock stamps.
//!
//! The app drives it:
//! 1. [`Runner::start`] → usually [`Action::Send`]: put the prompt on the job session's queue.
//! 2. When that turn's `result` arrives → [`Runner::turn_ended`].
//! 3. If it returns [`Action::RunCheck`], run [`crate::run_check`] off the UI thread → [`Runner::check_done`].
//! 4. Repeat until [`Action::Finished`]. [`Action::Pause`] waits for the user: [`Runner::resume`] or [`Runner::stop`].
//!
//! Pause rules are the W1 queue's: an error, a usage limit, an interrupt or a turn with no result pauses, and nothing
//! is ever resent without the user pressing Resume. The budget guard runs before every send.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::check::CheckResult;
use crate::record::{CheckRecord, RunRecord, StepRecord};
use crate::spec::Workflow;

/// How a job turn ended (from its `result` event, or its absence).
#[derive(Debug, Clone, PartialEq)]
pub enum TurnEnd {
    Success,
    /// `result` with an error subtype; carries its text for the banner.
    Error(String),
    /// The turn ended on a usage limit. Never resent automatically.
    UsageLimit,
    /// The user stopped the turn.
    Interrupted,
    /// The process died without a `result`.
    NoResult,
}

/// What the runner needs to know about the world before a send.
#[derive(Debug, Clone, Copy, Default)]
pub struct BudgetInput {
    /// Time since the run started.
    pub elapsed: Duration,
    /// Active account's 5-hour usage in percent, if known (`ccx-accounts`, read-only).
    pub usage_5h_percent: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Send this prompt as the job session's next turn.
    Send(String),
    /// Run this check command in the job's folder, then call [`Runner::check_done`].
    RunCheck { command: String, timeout: Duration },
    /// Wait for the user (Resume or Stop).
    Pause(PauseReason),
    /// The run is over; the record is final.
    Finished(Outcome),
    /// Nothing to do (a call that did not fit the current state, e.g. a stray turn end while paused).
    Wait,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum PauseReason {
    Error { message: String },
    UsageLimit,
    Interrupted,
    NoResult,
    /// The 5-hour usage guard: resume once usage has dropped (or raise the threshold).
    UsageHigh { percent: f32, limit: u8 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    /// A step's check still failed after its last iteration.
    CheckFailed { step: usize },
    OutOfTurns,
    OutOfTime,
    Stopped,
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    NotStarted,
    AwaitingTurn,
    AwaitingCheck,
    /// Paused; resuming sends this prompt again.
    Paused(String),
    Finished,
}

pub struct Runner {
    wf: Workflow,
    state: State,
    step: usize,
    /// 1-based round within the current step (first try = 1).
    round: u8,
    /// The prompt of the turn in flight, resent on Resume after a pause.
    last_prompt: String,
    record: RunRecord,
    /// Values for `{{project}}` and `{{past_runs}}` in prompts (see [`Runner::set_context`]).
    project: String,
    past_runs: String,
    /// Tail of the most recent check's output, for `{{check_output}}`.
    last_check: String,
    /// The step's `on_fail` turn is in flight; when it ends the run ends as `CheckFailed`.
    in_on_fail: bool,
    /// The check in flight is a `check_first` one, run before any turn of its step.
    pre_check: bool,
}

impl Runner {
    pub fn new(wf: Workflow, env: impl Into<std::path::PathBuf>) -> Runner {
        let record = RunRecord::new(&wf.name, env.into());
        Runner {
            wf,
            state: State::NotStarted,
            step: 0,
            round: 1,
            last_prompt: String::new(),
            record,
            project: String::new(),
            past_runs: String::new(),
            last_check: String::new(),
            in_on_fail: false,
            pre_check: false,
        }
    }

    /// What the placeholders in step prompts expand to: `{{project}}` (folder name) and `{{past_runs}}` (see
    /// [`crate::record::summarize`]), which lets a workflow start from what earlier runs learned.
    /// `{{check_output}}` is filled in by the runner from the latest check.
    pub fn set_context(&mut self, project: &str, past_runs: &str) {
        self.project = project.to_owned();
        self.past_runs = past_runs.to_owned();
    }

    fn expand(&self, prompt: &str) -> String {
        prompt
            .replace("{{project}}", &self.project)
            .replace("{{past_runs}}", if self.past_runs.is_empty() { "(no earlier runs)" } else { &self.past_runs })
            .replace("{{check_output}}", if self.last_check.is_empty() { "(no check has run yet)" } else { &self.last_check })
    }

    pub fn workflow(&self) -> &Workflow {
        &self.wf
    }
    pub fn record(&self) -> &RunRecord {
        &self.record
    }
    pub fn record_mut(&mut self) -> &mut RunRecord {
        &mut self.record
    }
    /// Zero-based index of the current step.
    pub fn step(&self) -> usize {
        self.step
    }
    pub fn round(&self) -> u8 {
        self.round
    }
    pub fn is_paused(&self) -> bool {
        matches!(self.state, State::Paused(_))
    }
    pub fn is_finished(&self) -> bool {
        self.state == State::Finished
    }

    pub fn start(&mut self, b: &BudgetInput) -> Action {
        if self.state != State::NotStarted {
            return Action::Wait;
        }
        self.record.steps.push(StepRecord { index: 0, turns: 0, checks: Vec::new() });
        self.begin_step(b)
    }

    /// First action of the current step: its check when `check_first` (no turn spent yet), else its prompt.
    fn begin_step(&mut self, b: &BudgetInput) -> Action {
        let step = &self.wf.steps[self.step];
        if step.check_first {
            if let Some(c) = step.check.clone() {
                self.pre_check = true;
                self.state = State::AwaitingCheck;
                return Action::RunCheck { command: c, timeout: step.check_timeout() };
            }
        }
        let p = self.expand(&self.wf.steps[self.step].prompt);
        self.send(p, b)
    }

    pub fn turn_ended(&mut self, end: TurnEnd, b: &BudgetInput) -> Action {
        if self.state != State::AwaitingTurn {
            return Action::Wait;
        }
        let reason = match end {
            TurnEnd::Success if self.in_on_fail => return self.finish(Outcome::CheckFailed { step: self.step }),
            TurnEnd::Success => {
                return match &self.wf.steps[self.step].check {
                    Some(c) => {
                        self.state = State::AwaitingCheck;
                        Action::RunCheck { command: c.clone(), timeout: self.wf.steps[self.step].check_timeout() }
                    }
                    None => self.next_step(b),
                };
            }
            TurnEnd::Error(message) => PauseReason::Error { message },
            TurnEnd::UsageLimit => PauseReason::UsageLimit,
            TurnEnd::Interrupted => PauseReason::Interrupted,
            TurnEnd::NoResult => PauseReason::NoResult,
        };
        self.pause(reason)
    }

    pub fn check_done(&mut self, r: CheckResult, b: &BudgetInput) -> Action {
        if self.state != State::AwaitingCheck {
            return Action::Wait;
        }
        let passed = r.passed();
        let status = r.status_text();
        let tail = r.output_tail.clone();
        self.current_step_record().checks.push(CheckRecord::from(&r));
        self.last_check = tail.clone();
        if std::mem::take(&mut self.pre_check) {
            if passed {
                return self.next_step(b);
            }
            let p = self.expand(&self.wf.steps[self.step].prompt);
            return self.send(p, b);
        }
        if passed {
            return self.next_step(b);
        }
        let step = &self.wf.steps[self.step];
        let max = step.iterations();
        if self.round >= max {
            return match step.on_fail.clone() {
                Some(f) => {
                    self.in_on_fail = true;
                    let p = self.expand(&f);
                    self.send(p, b)
                }
                None => self.finish(Outcome::CheckFailed { step: self.step }),
            };
        }
        self.round += 1;
        let prompt = fix_prompt(step.check.as_deref().unwrap_or(""), &status, &tail, self.round, max);
        self.send(prompt, b)
    }

    /// Resume after a pause: sends the interrupted prompt again (after the budget guard).
    pub fn resume(&mut self, b: &BudgetInput) -> Action {
        let State::Paused(p) = &self.state else { return Action::Wait };
        let p = p.clone();
        self.send(p, b)
    }

    pub fn stop(&mut self) -> Action {
        if self.state == State::Finished {
            return Action::Wait;
        }
        self.finish(Outcome::Stopped)
    }

    fn next_step(&mut self, b: &BudgetInput) -> Action {
        self.step += 1;
        self.round = 1;
        if self.step >= self.wf.steps.len() {
            return self.finish(Outcome::Completed);
        }
        self.record.steps.push(StepRecord { index: self.step, turns: 0, checks: Vec::new() });
        self.begin_step(b)
    }

    /// The budget guard, then a send.
    fn send(&mut self, prompt: String, b: &BudgetInput) -> Action {
        let budget = &self.wf.budget;
        if budget.max_turns.is_some_and(|m| self.record.turns >= m) {
            return self.finish(Outcome::OutOfTurns);
        }
        if budget.max_minutes.is_some_and(|m| b.elapsed >= Duration::from_secs(u64::from(m) * 60)) {
            return self.finish(Outcome::OutOfTime);
        }
        if let (Some(limit), Some(percent)) = (budget.stop_if_5h_usage_over, b.usage_5h_percent) {
            if percent > f32::from(limit) {
                self.state = State::Paused(prompt);
                return self.pause_record(PauseReason::UsageHigh { percent, limit });
            }
        }
        self.record.turns += 1;
        self.current_step_record().turns += 1;
        self.last_prompt = prompt.clone();
        self.state = State::AwaitingTurn;
        Action::Send(prompt)
    }

    fn pause(&mut self, reason: PauseReason) -> Action {
        self.state = State::Paused(self.last_prompt.clone());
        self.pause_record(reason)
    }

    fn pause_record(&mut self, reason: PauseReason) -> Action {
        self.record.pauses.push(reason.clone());
        Action::Pause(reason)
    }

    fn finish(&mut self, o: Outcome) -> Action {
        self.state = State::Finished;
        self.record.finish(o.clone());
        Action::Finished(o)
    }

    fn current_step_record(&mut self) -> &mut StepRecord {
        if self.record.steps.is_empty() {
            self.record.steps.push(StepRecord { index: self.step, turns: 0, checks: Vec::new() });
        }
        self.record.steps.last_mut().expect("just ensured")
    }
}

/// The turn that sends a failing check back to the job's agent.
pub fn fix_prompt(command: &str, status: &str, tail: &str, round: u8, max: u8) -> String {
    format!(
        "The check `{command}` failed ({status}). Fix the cause (change nothing unrelated), then stop: the check runs again when you finish (round {round} of {max}).\n\n```\n{tail}\n```"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wf(toml: &str) -> Workflow {
        Workflow::parse(toml).unwrap()
    }

    const LOOP: &str = r#"
name = "t"
[[step]]
prompt = "fix it"
check = "cargo test"
max_iterations = 3
[[step]]
prompt = "summarise"
"#;

    #[test]
    fn check_first_skips_the_turn_when_the_check_already_passes() {
        let w = wf("name = \"t\"
[[step]]
prompt = \"fix: {{check_output}}\"
check = \"build\"
check_first = true
max_iterations = 2
");
        let b = BudgetInput::default();
        let mut r = Runner::new(w.clone(), ".");
        assert!(matches!(r.start(&b), Action::RunCheck { ref command, .. } if command == "build"));
        assert_eq!(r.check_done(check(0), &b), Action::Finished(Outcome::Completed));
        assert_eq!(r.record().turns, 0, "no turn was spent");
        // Failing first: the prompt goes out with the check's output, then the normal fix rounds follow.
        let mut r = Runner::new(w, ".");
        r.start(&b);
        let Action::Send(p) = r.check_done(check(1), &b) else { panic!("expected a send") };
        assert_eq!(p, "fix: exit 1");
        assert!(matches!(r.turn_ended(TurnEnd::Success, &b), Action::RunCheck { .. }));
        let Action::Send(p) = r.check_done(check(1), &b) else { panic!("expected a fix round") };
        assert!(p.contains("round 2 of 2"), "{p}");
        assert!(matches!(r.turn_ended(TurnEnd::Success, &b), Action::RunCheck { .. }));
        assert_eq!(r.check_done(check(0), &b), Action::Finished(Outcome::Completed));
    }

    #[test]
    fn check_first_needs_a_check() {
        assert!(Workflow::parse("name = \"t\"
[[step]]
prompt = \"x\"
check_first = true
").is_err());
    }

    fn check(code: i32) -> CheckResult {
        CheckResult { exit_code: Some(code), timed_out: false, duration: Duration::from_millis(5), output_tail: format!("exit {code}") }
    }

    #[test]
    fn failing_check_loops_twice_then_passes() {
        let b = BudgetInput::default();
        let mut r = Runner::new(wf(LOOP), "C:/x");
        assert_eq!(r.start(&b), Action::Send("fix it".into()));
        assert!(matches!(r.turn_ended(TurnEnd::Success, &b), Action::RunCheck { ref command, .. } if command == "cargo test"));
        let Action::Send(p) = r.check_done(check(1), &b) else { panic!() };
        assert!(p.contains("round 2 of 3") && p.contains("exit 1"), "{p}");
        r.turn_ended(TurnEnd::Success, &b);
        assert!(matches!(r.check_done(check(101), &b), Action::Send(_)));
        r.turn_ended(TurnEnd::Success, &b);
        assert_eq!(r.check_done(check(0), &b), Action::Send("summarise".into()));
        assert_eq!(r.turn_ended(TurnEnd::Success, &b), Action::Finished(Outcome::Completed));
        let rec = r.record();
        assert_eq!(rec.turns, 4);
        assert_eq!(rec.steps[0].turns, 3);
        assert_eq!(rec.steps[0].checks.len(), 3);
        assert_eq!(rec.outcome, Some(Outcome::Completed));
    }

    #[test]
    fn check_that_never_passes_ends_the_run() {
        let b = BudgetInput::default();
        let mut r = Runner::new(wf(LOOP), "C:/x");
        r.start(&b);
        for _ in 0..2 {
            r.turn_ended(TurnEnd::Success, &b);
            assert!(matches!(r.check_done(check(1), &b), Action::Send(_)));
        }
        r.turn_ended(TurnEnd::Success, &b);
        assert_eq!(r.check_done(check(1), &b), Action::Finished(Outcome::CheckFailed { step: 0 }));
        assert!(r.is_finished());
    }

    #[test]
    fn limit_error_and_interrupt_pause_and_resume_resends_only_on_request() {
        let b = BudgetInput::default();
        for (end, reason) in [
            (TurnEnd::UsageLimit, PauseReason::UsageLimit),
            (TurnEnd::Error("boom".into()), PauseReason::Error { message: "boom".into() }),
            (TurnEnd::Interrupted, PauseReason::Interrupted),
            (TurnEnd::NoResult, PauseReason::NoResult),
        ] {
            let mut r = Runner::new(wf(LOOP), "C:/x");
            r.start(&b);
            assert_eq!(r.turn_ended(end, &b), Action::Pause(reason));
            assert!(r.is_paused());
            // A stray event while paused does nothing.
            assert_eq!(r.turn_ended(TurnEnd::Success, &b), Action::Wait);
            assert_eq!(r.resume(&b), Action::Send("fix it".into()));
            assert_eq!(r.record().turns, 2);
        }
    }

    #[test]
    fn budget_guard_stops_or_pauses_before_a_send() {
        let turns = LOOP.replace("name = \"t\"", "name = \"t\"\nbudget = { max_turns = 2 }");
        let b = BudgetInput::default();
        let mut r = Runner::new(wf(&turns), "C:/x");
        r.start(&b);
        r.turn_ended(TurnEnd::Success, &b);
        r.check_done(check(1), &b);
        r.turn_ended(TurnEnd::Success, &b);
        assert_eq!(r.check_done(check(1), &b), Action::Finished(Outcome::OutOfTurns));

        let mins = LOOP.replace("name = \"t\"", "name = \"t\"\nbudget = { max_minutes = 1 }");
        let mut r = Runner::new(wf(&mins), "C:/x");
        let late = BudgetInput { elapsed: Duration::from_secs(61), ..Default::default() };
        assert_eq!(r.start(&late), Action::Finished(Outcome::OutOfTime));

        let usage = LOOP.replace("name = \"t\"", "name = \"t\"\nbudget = { stop_if_5h_usage_over = 80 }");
        let mut r = Runner::new(wf(&usage), "C:/x");
        let high = BudgetInput { usage_5h_percent: Some(91.0), ..Default::default() };
        assert_eq!(r.start(&high), Action::Pause(PauseReason::UsageHigh { percent: 91.0, limit: 80 }));
        assert_eq!(r.record().turns, 0);
        let low = BudgetInput { usage_5h_percent: Some(40.0), ..Default::default() };
        assert_eq!(r.resume(&low), Action::Send("fix it".into()));
    }

    #[test]
    fn on_fail_runs_once_after_the_last_round_then_ends_the_run() {
        let t = "name = \"t\"
[[step]]
prompt = \"fix {{project}}\"
check = \"c\"
max_iterations = 2
on_fail = \"write notes: {{check_output}}\"
";
        let b = BudgetInput::default();
        let mut r = Runner::new(wf(t), "C:/x");
        r.set_context("ccx", "");
        assert_eq!(r.start(&b), Action::Send("fix ccx".into()));
        r.turn_ended(TurnEnd::Success, &b);
        assert!(matches!(r.check_done(check(1), &b), Action::Send(_)));
        r.turn_ended(TurnEnd::Success, &b);
        assert_eq!(r.check_done(check(2), &b), Action::Send("write notes: exit 2".into()));
        assert_eq!(r.turn_ended(TurnEnd::Success, &b), Action::Finished(Outcome::CheckFailed { step: 0 }));
        assert_eq!(r.record().turns, 3);
    }

    #[test]
    fn past_runs_placeholder_is_filled() {
        let t = "name = \"t\"
[[step]]
prompt = \"history: {{past_runs}}\"
";
        let mut r = Runner::new(wf(t), "C:/x");
        r.set_context("p", "3 runs");
        assert_eq!(r.start(&BudgetInput::default()), Action::Send("history: 3 runs".into()));
        let mut r = Runner::new(wf(t), "C:/x");
        assert_eq!(r.start(&BudgetInput::default()), Action::Send("history: (no earlier runs)".into()));
    }

    #[test]
    fn stop_finishes_once() {
        let mut r = Runner::new(wf(LOOP), "C:/x");
        r.start(&BudgetInput::default());
        assert_eq!(r.stop(), Action::Finished(Outcome::Stopped));
        assert_eq!(r.stop(), Action::Wait);
        assert_eq!(r.record().outcome, Some(Outcome::Stopped));
    }
}
