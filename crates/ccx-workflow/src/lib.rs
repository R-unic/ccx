//! Workflows (W5 in `docs/design/automation.md`): repeatable `claude` jobs that send prompts, run a check command
//! after a step, feed a failing check back to Claude, and leave a run record. This is the base the self-improvement loop
//! (W6: retros, proposals, evals) is built on.
//!
//! The crate has no GPUI and no session code. [`Runner`] is a pure state machine: the app feeds it turn ends and check
//! results and does what the returned [`Action`] says (send through the session's queue, run the check, pause, stop).
//! That keeps every pause rule testable without a process, and lets the same runner drive a visible session or a
//! headless one.
//!
//! * [`spec`]: the `<name>.toml` format, loading and validation (never `bypassPermissions`, hard rule 5).
//! * [`runner`]: steps, goal loops, budget guard, pause rules.
//! * [`check`]: runs a check command hidden, with a timeout, and keeps the tail of its output.
//! * [`cron`]: five-field schedules → the next run time (one timer, no polling); [`builtin`]: shipped templates.
//! * [`record`]: run records under `%APPDATA%\ccx\runs\<workflow>\`.
//!
//! Self-improvement (W6): [`signals`] (friction from saved history, no tokens) → [`retro`] (one tool-less `claude -p`
//! run that proposes small changes) → [`inbox`] (Accept with backup / Reject with reason / Revert), tied together by
//! [`improve::retro_session`]. [`targets`] measures whether an accepted change stopped what it was made for.
//! What ccx itself should handle goes to [`ccx_tasks`] instead, also from [`self_audit`], a look at ccx's own records,
//! whose [`health`] rules read what ccx measured about itself.
//! [`escaped`] learns from bugs that got through: what a later `fix` commit had to correct. [`answers`] reads what the
//! user chose when asked, so a repeated choice can become a preference. [`trial`] tries a proposed line in every other
//! session before it is written. [`failures`] gives a failure that keeps coming back a retro of its own.
//! [`checks`] enforces a rule that was written down and still broken. [`promote`] offers a
//! line several projects learnt for all of them. [`claims`] checks a turn's commits against what was asked, and
//! [`models`] shows how each model has done.

pub mod answers;
pub mod audit;
pub mod builtin;
pub mod ccx_tasks;
pub mod check;
pub mod checks;
pub mod claims;
pub mod cron;
pub mod earned;
pub mod escaped;
pub mod failures;
pub mod health;
pub mod improve;
pub mod inbox;
pub mod merge;
pub mod models;
pub mod promote;
pub mod record;
mod recovery;
pub mod retro;
pub mod routines;
pub mod runner;
pub mod self_audit;
pub mod signals;
pub mod skill_eval;
pub mod skills;
pub mod spec;
pub mod spend;
pub mod targets;
pub mod trial;

pub use check::{run_check, CheckResult};
pub use record::RunRecord;
pub use runner::{Action, BudgetInput, Outcome, PauseReason, Runner, TurnEnd};
pub use spec::{load_dir, LoadError, PermissionMode, Source, Step, Trigger, Workflow};
