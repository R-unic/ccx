//! W5 workflow runner in the app (`docs/design/automation.md`).
//!
//! A run is a normal live session (it shows in the sidebar, can be opened, and asks for permissions like any other)
//! that is driven by a [`ccx_workflow::Runner`]: the runner decides what to send next, this file sends it, runs the
//! `check` command off the UI thread, and turns the session's `result` events back into [`TurnEnd`]s.
//!
//! * **Triggers**: manual (Workflows card), `schedule` (one timer armed to the next run, no polling; a run missed while
//!   ccx was closed starts once on launch if `catch_up = true`), `session_end`, `turn_end` and `git_commit` (for a workflow whose
//!   folder is the one that session ran in; `git_commit` looks at the folder's HEAD after each turn and after a commit
//!   made from ccx, so it also sees commits Claude made).
//! * **Safety**: `allowed_tools` is the only pre-approval (`--allowedTools`); permissions stay interactive and a
//!   pending one raises the normal tray balloon. A usage limit, error, interrupt or dead process **pauses** the run
//!   and nothing is resent until Resume. Without `worktree = true` a run refuses to start in a folder where another
//!   session is working or waiting.
//! * **Records**: `%APPDATA%\ccx\runs\<workflow>\<started ms>.json`, written after every step.

use super::*;
use super::dropdown::DropOpt;
use ccx_workflow::builtin;
use ccx_workflow::cron::{self, Cron};
use ccx_workflow::spec::Event as WfEvent;
use ccx_workflow::{Action, BudgetInput, CheckResult, Outcome, PauseReason, RunRecord, Runner, Source, TurnEnd, Workflow};
use std::path::Path;
use std::sync::Mutex;

/// Finished runs kept in the card (the records stay on disk).
const SHOWN_JOBS: usize = 6;
/// A timer sleeps at most this long, then re-arms (survives suspend and clock changes).
const MAX_SLEEP: Duration = Duration::from_secs(3600);

/// A workflow the user can run: from a file (`file` is set) or a built-in template.
pub(super) struct Def {
    wf: Workflow,
    source: Source,
    file: Option<PathBuf>,
}

/// One run: the session that carries it and the runner that drives it.
pub(super) struct Job {
    uid: u64,
    runner: Runner,
    started: Instant,
    /// Why the run waits for the user.
    paused: Option<PauseReason>,
    /// The check command is running.
    checking: bool,
    /// The user stopped the turn in flight (its `result` then reads as an error otherwise).
    interrupted: bool,
    done: Option<Outcome>,
}

/// Spawn-time settings of a job session, looked up by uid in `ensure_session`.
pub(super) struct JobCfg {
    pub(super) model: Option<String>,
    pub(super) allowed_tools: Vec<String>,
    pub(super) worktree: bool,
}

#[derive(Default)]
pub(super) struct Workflows {
    /// The full Workflows page is showing (`pages.rs`).
    pub(super) open: bool,
    defs: Vec<Def>,
    errors: Vec<String>,
    jobs: Vec<Job>,
    pub(super) cfgs: HashMap<u64, JobCfg>,
    /// Check results from the worker threads: (session uid, result).
    checks: Arc<Mutex<Vec<(u64, CheckResult)>>>,
    /// Runs asked for by a trigger, started on the next tick (never from inside a session swap).
    pending: Vec<String>,
    /// Folder the definitions were read for.
    loaded_for: Option<PathBuf>,
    /// Bumped each time the schedule timer is re-armed; a sleeping timer with an old number does nothing.
    timer_gen: u64,
    /// Local seconds up to which schedules have been looked at.
    sched_from: i64,
    message: Option<String>,
    /// The commit each folder's checkout was last seen at, for the `git_commit` trigger.
    heads: HashMap<PathBuf, Option<String>>,
}

fn global_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("workflows"))
}

fn trigger_label(wf: &Workflow) -> String {
    if let Some(s) = &wf.trigger.schedule {
        return format!("schedule {s}");
    }
    match wf.trigger.on {
        Some(WfEvent::SessionEnd) => "when a session ends".into(),
        Some(WfEvent::TurnEnd) => "after every turn".into(),
        Some(WfEvent::GitCommit) => "after a commit".into(),
        None => "when you press Run".into(),
    }
}

fn pause_text(r: &PauseReason) -> String {
    match r {
        PauseReason::Error { message } => format!("paused: the turn ended with an error ({message})"),
        PauseReason::UsageLimit => "paused: usage limit reached".into(),
        PauseReason::Interrupted => "paused: you stopped the turn".into(),
        PauseReason::NoResult => "paused: the session stopped before finishing".into(),
        PauseReason::UsageHigh { percent, limit } => format!("paused: 5-hour usage is {percent:.0}% (limit {limit}%)"),
    }
}

/// What earlier runs of `workflow` in `env` did, for `{{past_runs}}` (empty in tests: they must not read the user's records).
pub(super) fn past_runs_summary(env: &Path, workflow: &str) -> String {
    if cfg!(test) {
        return String::new();
    }
    let Some(root) = RunRecord::default_root() else { return String::new() };
    let here: Vec<RunRecord> = RunRecord::list(&root, workflow).into_iter().filter(|r| ccx_history::canonical(&r.env) == ccx_history::canonical(env)).collect();
    ccx_workflow::record::summarize(&here)
}

/// Where the check of a `worktree = true` run belongs: the folder matching `env` in the worktree the session reported
/// (`init.cwd`). A workflow of a subfolder is checked in that subfolder. Never falls back to the main folder, whose
/// files say nothing about the work.
fn worktree_check_dir(env: &Path, reported: &str) -> Result<PathBuf, String> {
    let tree = Path::new(reported);
    let repo = env.ancestors().find(|p| p.join(".git").exists()).unwrap_or(env);
    if !tree.is_dir() || ccx_history::canonical(tree) == ccx_history::canonical(repo) {
        return Err(format!("The check was not run: the session did not report a worktree to run it in (got \"{reported}\")."));
    }
    let sub = env.strip_prefix(repo).unwrap_or(Path::new(""));
    let inside = tree.join(sub);
    Ok(if sub.as_os_str().is_empty() || tree.ends_with(sub) || !inside.is_dir() { tree.to_path_buf() } else { inside })
}

/// The `builtin:rebuild-ccx` check: build ccx from its source like `--hot` does. Blocking; runs on a worker thread.
fn rebuild_check() -> CheckResult {
    let started = Instant::now();
    let done = |code: Option<i32>, out: String| CheckResult { exit_code: code, timed_out: false, duration: started.elapsed(), output_tail: out };
    if cfg!(test) {
        return done(None, "builds are not run in tests".into());
    }
    let Some(root) = crate::hot::workspace_root() else {
        return done(None, "ccx's source folder was not found (looked next to the exe in `src`, then at the checkout this build came from).".into());
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match crate::hot::build(&root, &cancel) {
        Ok(()) => done(Some(0), "built".into()),
        Err(errors) => done(Some(1), ccx_workflow::check::tail(&errors)),
    }
}

fn outcome_text(o: &Outcome) -> String {
    match o {
        Outcome::Completed => "done".into(),
        Outcome::CheckFailed { step } => format!("the check still failed after its last try (step {})", step + 1),
        Outcome::OutOfTurns => "stopped: turn budget used up".into(),
        Outcome::OutOfTime => "stopped: time budget used up".into(),
        Outcome::Stopped => "stopped".into(),
    }
}

impl Workflows {
    /// Names of the workflows visible from the current folder (files and built-in templates), for the Improve view.
    pub(super) fn names(&self) -> Vec<String> {
        self.defs.iter().map(|d| d.wf.name.clone()).collect()
    }

    /// Definitions visible from `folder`: global files, then the folder's own `.ccx\workflows`, then the built-in
    /// templates that no file replaces. A bad file is listed as an error and never hides the good ones.
    fn load(folder: &Path) -> (Vec<Def>, Vec<String>) {
        let mut defs: Vec<Def> = Vec::new();
        let mut errors = Vec::new();
        let mut dirs: Vec<PathBuf> = Vec::new();
        if !cfg!(test) {
            dirs.extend(global_dir());
        }
        dirs.push(folder.join(".ccx").join("workflows"));
        for dir in dirs {
            for r in ccx_workflow::load_dir(&dir) {
                match r {
                    Ok((file, wf)) => {
                        if defs.iter().any(|d| d.wf.name == wf.name) {
                            errors.push(format!("{}: `{}` is already defined by another file", file.display(), wf.name));
                        } else {
                            defs.push(Def { source: Source::of_file(&file), wf, file: Some(file) });
                        }
                    }
                    Err(e) => errors.push(e.to_string()),
                }
            }
        }
        for name in builtin::names_for(folder) {
            if defs.iter().all(|d| d.wf.name != name) {
                if let Some(wf) = builtin::template(folder, &name) {
                    defs.push(Def { wf, source: Source::Project(folder.to_path_buf()), file: None });
                }
            }
        }
        (defs, errors)
    }

    pub(super) fn loaded_for(&self) -> Option<&PathBuf> {
        self.loaded_for.as_ref()
    }

    fn job_of(&self, uid: u64) -> Option<usize> {
        self.jobs.iter().position(|j| j.uid == uid)
    }

    /// Workflows defined for this folder, and runs still going.
    pub(super) fn counts(&self) -> (usize, usize) {
        (self.defs.len(), self.jobs.iter().filter(|j| j.done.is_none()).count())
    }

    fn active(&self, name: &str) -> bool {
        self.jobs.iter().any(|j| j.done.is_none() && j.runner.workflow().name == name)
    }

    /// Ask for runs of every workflow triggered by `ev` in `folder`. Started on the next tick.
    pub(super) fn fire_event(&mut self, ev: WfEvent, folder: &Path) {
        let folder = ccx_history::canonical(folder);
        let names: Vec<String> = self
            .defs
            .iter()
            .filter(|d| d.wf.trigger.on == Some(ev))
            .filter(|d| d.wf.resolve_env(&d.source).is_ok_and(|e| ccx_history::canonical(&e) == folder))
            .map(|d| d.wf.name.clone())
            .collect();
        for n in names {
            if !self.active(&n) && !self.pending.contains(&n) {
                self.pending.push(n);
            }
        }
    }

    /// Remember the commit `folder` is at without triggering anything (a run's own commits, a fresh baseline).
    pub(super) fn note_head(&mut self, folder: &Path) {
        let folder = ccx_history::canonical(folder);
        let head = ccx_git::head_sha(&folder);
        self.heads.insert(folder, head);
    }

    /// Fire `git_commit` workflows when the commit `folder` is at moved since it was last seen. Commits made by Claude,
    /// by ccx's commit button, or from a terminal all show up here the next time this is asked (after a turn ends or
    /// a ccx commit). The first look only records a baseline.
    pub(super) fn check_commit(&mut self, folder: &Path) {
        let key = ccx_history::canonical(folder);
        let now = ccx_git::head_sha(&key);
        let moved = commit_moved(self.heads.get(&key), now.as_deref());
        self.heads.insert(key, now);
        if moved {
            self.fire_event(WfEvent::GitCommit, folder);
        }
    }

    /// Earliest next run among the scheduled definitions, in local seconds.
    fn next_run(&self, after: i64) -> Option<i64> {
        self.defs.iter().filter_map(|d| d.wf.trigger.schedule.as_deref()).filter_map(|s| Cron::parse(s).ok()).filter_map(|c| c.next_after(after)).min()
    }
}

/// A commit happened: there was a baseline with a commit, and the commit now differs from it (a first commit in an
/// empty repository counts; losing the head, or a folder never seen, does not).
fn commit_moved(before: Option<&Option<String>>, now: Option<&str>) -> bool {
    match (before, now) {
        (Some(Some(b)), Some(n)) => b != n,
        (Some(None), Some(_)) => true,
        _ => false,
    }
}

impl ChatView {
    /// The session on screen carries a workflow run.
    pub(super) fn is_job(&self) -> bool {
        self.workflows.cfgs.contains_key(&self.uid)
    }

    /// Run `f` with session `uid` swapped in (it may be parked). `None` when there is no such session.
    pub(super) fn with_live<R>(&mut self, uid: u64, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if uid == self.uid {
            return Some(f(self));
        }
        let ix = self.parked.iter().position(|p| p.uid == uid)?;
        let mut other = self.parked.remove(ix);
        swap_live!(self, other);
        let r = f(self);
        swap_live!(self, other);
        self.parked.insert(ix.min(self.parked.len()), other);
        Some(r)
    }

    /// Read the workflow files for the folder on screen and re-arm the schedule timer.
    pub(super) fn workflows_reload(&mut self, cx: &mut Context<Self>) {
        let (defs, errors) = Workflows::load(&self.cwd);
        self.workflows.defs = defs;
        self.workflows.errors = errors;
        self.workflows.loaded_for = Some(self.cwd.clone());
        let cwd = self.cwd.clone();
        let key = ccx_history::canonical(&cwd);
        if !self.workflows.heads.contains_key(&key) {
            if cfg!(test) {
                self.workflows.note_head(&cwd);
            } else {
                // `git rev-parse` is a process spawn: never on the UI thread, which a session switch or close runs on.
                cx.spawn(async move |this, cx| {
                    let head = cx.background_executor().spawn({ let key = key.clone(); async move { ccx_git::head_sha(&key) } }).await;
                    let _ = this.update(cx, |t, _| {
                        t.workflows.heads.entry(key).or_insert(head);
                    });
                })
                .detach();
            }
        }
        self.arm_schedules(cx);
    }

    /// Once at startup: load, and start a missed scheduled run for workflows that ask for `catch_up`.
    pub(super) fn workflows_init(&mut self, cx: &mut Context<Self>) {
        self.workflows_reload(cx);
        let off = cron::local_offset_secs();
        let now = cron::unix_now() + off;
        self.workflows.sched_from = now;
        let Some(root) = RunRecord::default_root().filter(|_| !cfg!(test)) else { return };
        let due: Vec<String> = self
            .workflows
            .defs
            .iter()
            .filter(|d| d.wf.catch_up)
            .filter_map(|d| {
                let cron = Cron::parse(d.wf.trigger.schedule.as_deref()?).ok()?;
                let last = RunRecord::list(&root, &d.wf.name).first()?.started_unix_ms as i64 / 1000 + off;
                cron.next_after(last).filter(|n| *n <= now).map(|_| d.wf.name.clone())
            })
            .collect();
        for n in due {
            ccx_log::info!("workflow {n}: catching up a missed scheduled run");
            self.workflows.pending.push(n);
        }
    }

    /// One timer, armed to the next scheduled run. Re-armed whenever the definitions change.
    fn arm_schedules(&mut self, cx: &mut Context<Self>) {
        self.workflows.timer_gen += 1;
        let generation = self.workflows.timer_gen;
        let now = cron::unix_now() + cron::local_offset_secs();
        if self.workflows.sched_from == 0 {
            self.workflows.sched_from = now;
        }
        let Some(next) = self.workflows.next_run(self.workflows.sched_from) else { return };
        let wait = Duration::from_secs((next - now).max(1) as u64).min(MAX_SLEEP);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |t, cx| {
                if t.workflows.timer_gen == generation {
                    t.schedules_fire(cx);
                }
            });
        })
        .detach();
    }

    /// The timer elapsed: every schedule with a slot between the last look and now fires once.
    fn schedules_fire(&mut self, cx: &mut Context<Self>) {
        let now = cron::unix_now() + cron::local_offset_secs();
        let from = self.workflows.sched_from;
        let due: Vec<String> = self
            .workflows
            .defs
            .iter()
            .filter_map(|d| {
                let c = Cron::parse(d.wf.trigger.schedule.as_deref()?).ok()?;
                c.next_after(from).filter(|n| *n <= now).map(|_| d.wf.name.clone())
            })
            .collect();
        self.workflows.sched_from = now;
        for n in due {
            if !self.workflows.active(&n) && !self.workflows.pending.contains(&n) {
                self.workflows.pending.push(n);
            }
        }
        self.arm_schedules(cx);
        cx.notify();
    }

    /// Every frame (from `pump`): start requested runs, deliver finished checks, drop runs whose session was closed.
    pub(super) fn workflows_tick(&mut self, cx: &mut Context<Self>) {
        if self.workflows.jobs.is_empty() && self.workflows.pending.is_empty() {
            return;
        }
        for name in std::mem::take(&mut self.workflows.pending) {
            self.start_workflow(&name, cx);
        }
        let ready = std::mem::take(&mut *self.workflows.checks.lock().unwrap_or_else(|e| e.into_inner()));
        for (uid, r) in ready {
            self.with_live(uid, |this| {
                let Some(ix) = this.workflows.job_of(uid) else { return };
                this.workflows.jobs[ix].checking = false;
                let b = this.budget_input(ix);
                // A passed ccx build leaves a new exe in place: restart into it once nothing blocks that
                // (the same hand-over `--hot` uses, which carries these sessions along).
                let built = {
                    let runner = &this.workflows.jobs[ix].runner;
                    let check = runner.workflow().steps.get(runner.step()).and_then(|s| s.check.as_deref());
                    (check == Some(builtin::CHECK_REBUILD_CCX) && r.passed()).then_some(r.duration)
                };
                if let Some(took) = built {
                    this.hot.built = Some(took);
                }
                let a = this.workflows.jobs[ix].runner.check_done(r, &b);
                this.job_apply(ix, a, cx);
            });
        }
        // A closed session ends its run.
        let gone: Vec<usize> = (0..self.workflows.jobs.len())
            .filter(|&i| {
                let j = &self.workflows.jobs[i];
                j.done.is_none() && j.uid != self.uid && !self.parked.iter().any(|p| p.uid == j.uid)
            })
            .collect();
        for ix in gone {
            let a = self.workflows.jobs[ix].runner.stop();
            self.job_apply(ix, a, cx);
        }
    }

    fn budget_input(&self, ix: usize) -> BudgetInput {
        BudgetInput {
            elapsed: self.workflows.jobs[ix].started.elapsed(),
            usage_5h_percent: self.accounts.limit(self.uid, accounts::FIVE_HOUR).map(|l| l.pct as f32),
        }
    }

    /// Start the workflow `name` in a new, parked session (the one on screen stays where it is).
    pub(super) fn start_workflow(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(d) = self.workflows.defs.iter().find(|d| d.wf.name == name) else { return };
        let (wf, source) = (d.wf.clone(), d.source.clone());
        let fail = |this: &mut Self, cx: &mut Context<Self>, why: String| {
            ccx_log::warn!("workflow {name}: not started: {why}");
            this.workflows.message = Some(format!("{name}: {why}"));
            if let Some(t) = &this.shell.tray {
                t.notify("Workflow not started", &format!("{name}: {why}"));
            }
            cx.notify();
        };
        if self.workflows.active(name) {
            return fail(self, cx, "it is already running.".into());
        }
        let env = match wf.resolve_env(&source) {
            Ok(e) if e.is_dir() => ccx_history::canonical(&e),
            Ok(e) => return fail(self, cx, format!("the folder {} does not exist.", e.display())),
            Err(e) => return fail(self, cx, e),
        };
        if !wf.worktree {
            let busy_here = |c: &PathBuf, s: LiveStatus| *c == env && matches!(s, LiveStatus::Working | LiveStatus::NeedsPermission);
            let others = self.live_rows().into_iter().any(|r| busy_here(&r.3, r.1));
            if others {
                return fail(self, cx, "another session is working in that folder. Finish it first, or set `worktree = true` in the workflow.".into());
            }
        }
        let mut fresh = self.blank_live(env.clone());
        fresh.mode = PermissionMode::from_str(wf.permission_mode.cli()).unwrap_or(PermissionMode::Default);
        fresh.worktree = wf.worktree;
        // The workflow's own `agent`, else the setting. Codex takes neither Claude's model names nor its allow rules.
        let agent = wf.agent.as_deref().and_then(ccx_session::Agent::from_key).unwrap_or(self.settings.workflow_agent);
        fresh.agent = agent;
        let claude = agent == ccx_session::Agent::Claude;
        let uid = fresh.uid;
        self.workflows.cfgs.insert(uid, JobCfg { model: wf.model.clone().filter(|_| claude), allowed_tools: if claude { wf.allowed_tools.clone() } else { Vec::new() }, worktree: wf.worktree });
        let mut runner = Runner::new(wf, env.clone());
        runner.set_context(&env.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), &past_runs_summary(&env, &runner.workflow().name));
        let b = BudgetInput { elapsed: Duration::ZERO, usage_5h_percent: self.accounts.limit(self.uid, accounts::FIVE_HOUR).map(|l| l.pct as f32) };
        let first = runner.start(&b);
        self.workflows.jobs.push(Job { uid, runner, started: Instant::now(), paused: None, checking: false, interrupted: false, done: None });
        let ix = self.workflows.jobs.len() - 1;
        swap_live!(self, fresh);
        self.job_apply(ix, first, cx);
        swap_live!(self, fresh);
        self.parked.push(fresh);
        self.workflows.message = None;
        let n = self.workflows.jobs.len();
        if n > 40 {
            // Long-lived app with many scheduled runs: forget the oldest finished ones.
            if let Some(old) = self.workflows.jobs.iter().position(|j| j.done.is_some()) {
                self.workflows.jobs.remove(old);
            }
        }
        cx.notify();
    }

    /// The folder the swapped-in job's check runs in: its worktree when the run has one, else its own folder. A
    /// `check_first` check comes before any session exists, so it looks at the folder the worktree will be made from.
    fn job_check_dir(&self) -> Result<PathBuf, String> {
        let wants_tree = self.workflows.cfgs.get(&self.uid).is_some_and(|c| c.worktree) && in_git_repo(&self.cwd);
        match self.transcript.init.as_ref() {
            Some(init) if wants_tree => worktree_check_dir(&self.cwd, &init.cwd),
            _ => Ok(self.cwd.clone()),
        }
    }

    /// Do what the runner asked. The job's session must be the one swapped in.
    fn job_apply(&mut self, ix: usize, action: Action, cx: &mut Context<Self>) {
        let name = self.workflows.jobs[ix].runner.workflow().name.clone();
        match action {
            Action::Send(prompt) => {
                self.attachments.clear();
                self.turn_active = false;
                self.submit(prompt, cx);
                if !self.turn_active {
                    // Could not start (cap reached, spawn failed): hold the run for the user.
                    let b = self.budget_input(ix);
                    let a = self.workflows.jobs[ix].runner.turn_ended(TurnEnd::NoResult, &b);
                    return self.job_apply(ix, a, cx);
                }
                self.workflows.jobs[ix].paused = None;
            }
            Action::RunCheck { command, timeout } => {
                let uid = self.uid;
                let cwd = self.job_check_dir();
                let sink = self.workflows.checks.clone();
                let waker = self.waker.clone();
                self.workflows.jobs[ix].checking = true;
                std::thread::spawn(move || {
                    let r = match cwd {
                        _ if command == builtin::CHECK_REBUILD_CCX => rebuild_check(),
                        Ok(cwd) => ccx_workflow::run_check(&command, &cwd, timeout),
                        Err(why) => CheckResult { exit_code: None, timed_out: false, duration: Duration::ZERO, output_tail: why },
                    };
                    sink.lock().unwrap_or_else(|e| e.into_inner()).push((uid, r));
                    waker.wake();
                });
            }
            Action::Pause(reason) => {
                ccx_log::info!("workflow {name}: {}", pause_text(&reason));
                if let Some(t) = &self.shell.tray {
                    t.notify(&format!("Workflow {name} is waiting"), &pause_text(&reason));
                }
                self.workflows.jobs[ix].paused = Some(reason);
            }
            Action::Finished(outcome) => {
                ccx_log::info!("workflow {name}: finished: {}", outcome_text(&outcome));
                if let Some(t) = &self.shell.tray {
                    t.notify(&format!("Workflow {name}"), &outcome_text(&outcome));
                }
                let id = self.current_session_id();
                let j = &mut self.workflows.jobs[ix];
                j.runner.record_mut().session_id = id;
                j.paused = None;
                j.checking = false;
                j.done = Some(outcome);
            }
            Action::Wait => {}
        }
        self.save_run(ix);
        cx.notify();
    }

    fn save_run(&self, ix: usize) {
        if cfg!(test) {
            return;
        }
        let Some(root) = RunRecord::default_root() else { return };
        if let Err(e) = self.workflows.jobs[ix].runner.record().save(&root) {
            ccx_log::warn!("could not save the workflow run record: {e}");
        }
    }

    /// A job session's turn ended (called from the outbox drain with that session swapped in).
    pub(super) fn job_turn_ended(&mut self, ok: Option<bool>, cx: &mut Context<Self>) {
        let Some(ix) = self.workflows.job_of(self.uid) else { return };
        let interrupted = std::mem::take(&mut self.workflows.jobs[ix].interrupted);
        let end = if interrupted {
            TurnEnd::Interrupted
        } else if self.transcript.limit_hit.is_some() {
            TurnEnd::UsageLimit
        } else {
            match ok {
                Some(true) => TurnEnd::Success,
                Some(false) => TurnEnd::Error(self.transcript.last_result.as_ref().map(|r| r.subtype.clone()).unwrap_or_default()),
                None => TurnEnd::NoResult,
            }
        };
        if ok.is_some() {
            if let Some(r) = &self.transcript.last_result {
                self.workflows.jobs[ix].runner.record_mut().add_cost(r.total_cost_usd);
            }
        }
        let b = self.budget_input(ix);
        let a = self.workflows.jobs[ix].runner.turn_ended(end, &b);
        self.job_apply(ix, a, cx);
    }

    /// The user pressed Stop on the turn of the session on screen (flags it so the result is not read as an error).
    pub(super) fn job_note_interrupt(&mut self) {
        if let Some(ix) = self.workflows.job_of(self.uid) {
            if self.busy() {
                self.workflows.jobs[ix].interrupted = true;
            }
        }
    }

    fn job_resume(&mut self, uid: u64, cx: &mut Context<Self>) {
        self.with_live(uid, |this| {
            let Some(ix) = this.workflows.job_of(uid) else { return };
            let b = this.budget_input(ix);
            let a = this.workflows.jobs[ix].runner.resume(&b);
            this.job_apply(ix, a, cx);
        });
    }

    fn job_stop(&mut self, uid: u64, cx: &mut Context<Self>) {
        self.with_live(uid, |this| {
            let Some(ix) = this.workflows.job_of(uid) else { return };
            if this.busy() {
                this.interrupt(cx);
            }
            let a = this.workflows.jobs[ix].runner.stop();
            this.job_apply(ix, a, cx);
        });
    }

    /// Write a built-in template to `%APPDATA%\ccx\workflows` so it can be edited (never overwrites a file).
    fn copy_template(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(text) = builtin::template_text(&self.cwd, name) else { return };
        let Some(dir) = global_dir() else { return };
        let path = dir.join(format!("{name}.toml"));
        self.workflows.message = Some(if path.exists() {
            format!("{} already exists.", path.display())
        } else {
            match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, text)) {
                Ok(()) => format!("Copied to {}. A global workflow needs an absolute `env` folder; edit it there.", path.display()),
                Err(e) => format!("Could not write {}: {e}", path.display()),
            }
        });
        self.workflows_reload(cx);
        cx.notify();
    }

    /// The Workflows card in the context panel.
    pub(super) fn workflows_section(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Option<Div> {
        let mut card = head("Workflows");
        let agent_opts = ccx_session::Agent::ALL.iter().map(|a| DropOpt::new(a.name().to_owned(), Some(a.product()), self.settings.workflow_agent == *a)).collect();
        let agent_drop = self.dropdown("wf-agent", self.settings.workflow_agent.name().to_owned(), agent_opts, cx, |t, i, cx| {
            if let Some(a) = ccx_session::Agent::ALL.get(i) {
                t.settings.workflow_agent = *a;
                t.settings.save();
            }
            cx.notify();
        });
        card = card.child(div().flex().items_start().gap_2().child(
            div().id("wf-agent-label").py_1().text_color(theme::dim()).child("Run workflows with").tooltip(ui::tip("The agent that runs a workflow's job, unless the workflow file sets `agent = \"claude\"` or `\"codex\"`. ChatGPT ignores the workflow's `model` and `allowed_tools` (Claude names and rules).")),
        ).child(agent_drop));
        for (i, d) in self.workflows.defs.iter().enumerate() {
            let name = d.wf.name.clone();
            let active = self.workflows.active(&name);
            let run = {
                let name = name.clone();
                ui::button(("wf-run", i), "Run", if active { Kind::Ghost } else { Kind::Secondary }).on_click(cx.listener(move |this, _, _, cx| this.start_workflow(&name, cx)))
            };
            // A built-in one can be copied into an editable file.
            let copy = d.file.is_none().then(|| {
                let n = name.clone();
                ui::button(("wf-copy", i), "Copy to my workflows", Kind::Ghost).text_xs().tooltip(ui::tip("Write an editable copy to %APPDATA%\\ccx\\workflows")).on_click(cx.listener(move |this, _, _, cx| this.copy_template(&n, cx)))
            });
            let row = div()
                .flex()
                .flex_col()
                .gap_1()
                .px_4()
                .py_3()
                .rounded(ui::radius(12.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel())
                .child(div().flex().items_center().gap_2().child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(name.clone()))).children(copy).child(run))
                .children(d.wf.description.clone().map(|t| div().text_xs().text_color(theme::dim()).child(t)))
                // One without a trigger only ever runs from the button beside it, which needs no saying.
                .children((d.wf.trigger.schedule.is_some() || d.wf.trigger.on.is_some()).then(|| div().text_xs().text_color(theme::dim()).child(format!("Runs: {}", trigger_label(&d.wf)))));
            card = card.child(row);
        }
        for e in &self.workflows.errors {
            card = card.child(div().text_color(theme::warn()).child(e.clone()));
        }
        if let Some(m) = &self.workflows.message {
            card = card.child(div().text_color(theme::warn()).child(m.clone()));
        }
        let mut jobs: Vec<&Job> = self.workflows.jobs.iter().collect();
        jobs.reverse();
        for (i, j) in jobs.into_iter().take(SHOWN_JOBS).enumerate() {
            let uid = j.uid;
            let wf = j.runner.workflow();
            let step = format!("step {}/{}{}", (j.runner.step() + 1).min(wf.steps.len()), wf.steps.len(), if j.runner.round() > 1 { format!(", try {}", j.runner.round()) } else { String::new() });
            let status = match (&j.done, &j.paused) {
                (Some(o), _) => outcome_text(o),
                (None, Some(p)) => pause_text(p),
                (None, None) if j.checking => format!("running the check ({step})"),
                (None, None) => format!("working ({step})"),
            };
            let rec = j.runner.record();
            let mut actions = div().flex().gap_2().child(ui::button(("wf-open", i), "Open", Kind::Ghost).on_click(cx.listener(move |this, _, _, cx| this.switch_to(uid, cx))));
            if j.paused.is_some() && j.done.is_none() {
                actions = actions.child(ui::button(("wf-resume", i), "Resume", Kind::Primary).on_click(cx.listener(move |this, _, _, cx| this.job_resume(uid, cx))));
            }
            if j.done.is_none() {
                actions = actions.child(ui::button(("wf-stop", i), "Stop", Kind::Ghost).on_click(cx.listener(move |this, _, _, cx| this.job_stop(uid, cx))));
            }
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().flex().gap_2().child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(wf.name.clone()))).child(div().flex_none().text_color(theme::dim()).child(format!("{} turn{}{}", rec.turns, if rec.turns == 1 { "" } else { "s" }, improve::dollars(rec.cost_usd, 2).map(|c| format!(" · {c}")).unwrap_or_default()))))
                    .child(div().text_color(if j.paused.is_some() && j.done.is_none() { theme::warn() } else { theme::dim() }).child(status))
                    .child(actions),
            );
        }
        card = card.child(div().text_color(theme::dim()).child("Your own: %APPDATA%\\ccx\\workflows or <repo>\\.ccx\\workflows"));
        Some(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_load_for_any_folder_and_files_win() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Cargo.toml"), "").unwrap();
        let (defs, errors) = Workflows::load(d.path());
        assert!(errors.is_empty());
        assert!(defs.iter().any(|d| d.wf.name == "test-until-green"), "a cargo folder gets the cargo templates");
        assert_eq!(defs.len(), builtin::names_for(d.path()).len());
        let wdir = d.path().join(".ccx").join("workflows");
        std::fs::create_dir_all(&wdir).unwrap();
        std::fs::write(wdir.join("test-until-green.toml"), "name = \"test-until-green\"\n[[step]]\nprompt = \"mine\"\n").unwrap();
        std::fs::write(wdir.join("bad.toml"), "name = \"bad\"").unwrap();
        let (defs, errors) = Workflows::load(d.path());
        assert_eq!(errors.len(), 1);
        let mine = defs.iter().find(|d| d.wf.name == "test-until-green").unwrap();
        assert!(mine.file.is_some() && mine.wf.steps[0].prompt == "mine");
        assert_eq!(defs.len(), builtin::names_for(d.path()).len());
    }

    #[test]
    fn events_fire_only_for_matching_workflows_and_folders() {
        let d = tempfile::tempdir().unwrap();
        let wdir = d.path().join(".ccx").join("workflows");
        std::fs::create_dir_all(&wdir).unwrap();
        std::fs::write(wdir.join("a.toml"), "name = \"a\"\ntrigger = { on = \"session_end\" }\n[[step]]\nprompt = \"x\"\n").unwrap();
        let (defs, _) = Workflows::load(d.path());
        let mut w = Workflows { defs, ..Default::default() };
        let other = tempfile::tempdir().unwrap();
        w.fire_event(WfEvent::SessionEnd, other.path());
        w.fire_event(WfEvent::TurnEnd, d.path());
        assert!(w.pending.is_empty());
        w.fire_event(WfEvent::SessionEnd, d.path());
        w.fire_event(WfEvent::SessionEnd, d.path());
        assert_eq!(w.pending, ["a"]);
    }

    #[test]
    fn schedule_picks_the_earliest_and_ignores_manual() {
        let d = tempfile::tempdir().unwrap();
        let wdir = d.path().join(".ccx").join("workflows");
        std::fs::create_dir_all(&wdir).unwrap();
        std::fs::write(wdir.join("s.toml"), "name = \"s\"\ntrigger = { schedule = \"30 6 * * *\" }\n[[step]]\nprompt = \"x\"\n").unwrap();
        let (defs, _) = Workflows::load(d.path());
        let w = Workflows { defs, ..Default::default() };
        let t = w.next_run(0).unwrap();
        assert_eq!(cron::tm_of(t).hour, 6);
        assert_eq!(cron::tm_of(t).minute, 30);
    }

    #[test]
    fn only_a_changed_head_after_a_baseline_is_a_commit() {
        let a = Some("a".to_owned());
        assert!(!commit_moved(None, Some("a")), "never seen: baseline only");
        assert!(!commit_moved(Some(&a), Some("a")));
        assert!(commit_moved(Some(&a), Some("b")));
        assert!(commit_moved(Some(&None), Some("a")), "first commit of a new repository");
        assert!(!commit_moved(Some(&a), None));
    }

    #[test]
    fn git_commit_workflows_fire_when_head_moves() {
        let d = tempfile::tempdir().unwrap();
        let g = d.path().join(".git");
        std::fs::create_dir_all(g.join("refs/heads")).unwrap();
        std::fs::write(g.join("HEAD"), "ref: refs/heads/main
").unwrap();
        let sha = |c: char| c.to_string().repeat(40);
        std::fs::write(g.join("refs/heads/main"), sha('a')).unwrap();
        let wdir = d.path().join(".ccx/workflows");
        std::fs::create_dir_all(&wdir).unwrap();
        std::fs::write(wdir.join("c.toml"), "name = \"c\"
env = \".\"
trigger = { on = \"git_commit\" }
[[step]]
prompt = \"x\"
").unwrap();
        let (defs, errors) = Workflows::load(d.path());
        assert!(errors.is_empty(), "{errors:?}");
        let mut w = Workflows { defs, ..Default::default() };
        w.check_commit(d.path());
        assert!(w.pending.is_empty(), "the first look is a baseline");
        std::fs::write(g.join("refs/heads/main"), sha('b')).unwrap();
        w.check_commit(d.path());
        assert_eq!(w.pending, ["c"]);
        w.pending.clear();
        w.check_commit(d.path());
        assert!(w.pending.is_empty(), "the same commit fires once");
        std::fs::write(g.join("refs/heads/main"), sha('c')).unwrap();
        w.note_head(d.path());
        w.check_commit(d.path());
        assert!(w.pending.is_empty(), "a run's own commit is absorbed by note_head");
    }

    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts(scenario: &str) -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn wait(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
            if view.read_with(cx, |v, _| done(v)) {
                return;
            }
            assert!(Instant::now() < end, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn add(v: &mut ChatView, dir: &Path, text: &str) {
        let wf = Workflow::parse(text).unwrap();
        v.workflows.defs.push(Def { wf, source: Source::Project(dir.to_path_buf()), file: None });
    }

    /// The documented mock test: a check that fails twice loops twice, then passes and the run completes.
    #[gpui::test]
    fn failing_check_loops_twice_then_passes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        // Fails until it has been run three times.
        std::fs::write(dir.path().join("check.cmd"), "@echo off
if exist b.flag exit /b 0
if exist a.flag (type nul > b.flag & echo second & exit /b 1)
type nul > a.flag & echo first & exit /b 1
").unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, cx| {
            add(v, dir.path(), "name = \"loop\"
env = \".\"
[[step]]
prompt = \"go\"
check = \".\\\\check.cmd\"
max_iterations = 3
");
            v.start_workflow("loop", cx);
        });
        wait(&view, cx, "run finished", |v| v.workflows.jobs.first().is_some_and(|j| j.done.is_some()));
        view.read_with(cx, |v, _| {
            let j = &v.workflows.jobs[0];
            assert_eq!(j.done, Some(Outcome::Completed), "{:?}", j.runner.record().steps);
            assert_eq!(j.runner.record().turns, 3, "first try plus two fixes");
            assert_eq!(j.runner.record().steps[0].checks.len(), 3);
            assert!(v.workflows.cfgs.contains_key(&j.uid));
            assert!(v.parked.iter().any(|p| p.uid == j.uid), "the run is a normal session, parked");
        });
    }

    /// A workflow's own `agent` (else the setting) decides the job session's agent, and a Codex job drops Claude's
    /// model name and allow rules.
    #[gpui::test]
    fn a_workflow_runs_on_its_own_agent_or_the_setting(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, cx| {
            add(v, dir.path(), "name = \"own\"\nagent = \"codex\"\nmodel = \"sonnet\"\nallowed_tools = [\"Bash(cargo test:*)\"]\nenv = \".\"\n[[step]]\nprompt = \"go\"\n");
            add(v, dir.path(), "name = \"setting\"\nmodel = \"sonnet\"\nallowed_tools = [\"Bash(cargo test:*)\"]\nenv = \".\"\n[[step]]\nprompt = \"go\"\n");
            v.start_workflow("own", cx);
        });
        wait(&view, cx, "first run finished", |v| v.workflows.jobs.first().is_some_and(|j| j.done.is_some()));
        view.update(cx, |v, cx| {
            v.settings.workflow_agent = ccx_session::Agent::Claude;
            v.start_workflow("setting", cx);
        });
        wait(&view, cx, "second run finished", |v| v.workflows.jobs.get(1).is_some_and(|j| j.done.is_some()));
        view.read_with(cx, |v, _| {
            let (a, b) = (v.workflows.jobs[0].uid, v.workflows.jobs[1].uid);
            assert_eq!(v.live_agent(a), ccx_session::Agent::Codex);
            assert_eq!(v.live_agent(b), ccx_session::Agent::Claude);
            let (ca, cb) = (&v.workflows.cfgs[&a], &v.workflows.cfgs[&b]);
            assert!(ca.model.is_none() && ca.allowed_tools.is_empty(), "Codex takes neither");
            assert_eq!(cb.model.as_deref(), Some("sonnet"));
            assert_eq!(cb.allowed_tools.len(), 1);
        });
    }

    /// A `worktree = true` run's check runs where Claude worked (the worktree `init` reports), not in the main folder:
    /// the check passes only if it can see the file written in the worktree. A workflow whose folder is a subfolder of
    /// the repository is checked in that subfolder of the worktree.
    #[gpui::test]
    fn a_worktree_runs_check_sees_the_worktree(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, cx| {
            add(v, dir.path(), "name = \"wt\"
env = \".\"
worktree = true
[[step]]
prompt = \"go\"
check = \"if exist mock-worktree.txt (exit /b 0) else (cd & exit /b 1)\"
max_iterations = 1
");
            v.start_workflow("wt", cx);
        });
        wait(&view, cx, "run finished", |v| v.workflows.jobs.first().is_some_and(|j| j.done.is_some()));
        view.read_with(cx, |v, _| {
            let j = &v.workflows.jobs[0];
            assert_eq!(j.done, Some(Outcome::Completed), "{:?}", j.runner.record().steps);
        });
        assert!(!dir.path().join("mock-worktree.txt").exists(), "the work is in the worktree, not the main folder");
    }

    #[test]
    fn check_folder_follows_the_worktree_and_keeps_the_subfolder() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        let tree = repo.join(".claude").join("worktrees").join("w1");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let t = tree.to_string_lossy();
        assert_eq!(worktree_check_dir(&repo, &t), Ok(tree.clone()));
        assert_eq!(worktree_check_dir(&repo.join("sub"), &t), Ok(tree.join("sub")), "init reported the worktree root");
        assert_eq!(worktree_check_dir(&repo.join("sub"), &tree.join("sub").to_string_lossy()), Ok(tree.join("sub")), "init reported the subfolder");
        // Never fall back to the main folder: a check there says nothing about the work.
        assert!(worktree_check_dir(&repo, "").is_err());
        assert!(worktree_check_dir(&repo, &d.path().join("gone").to_string_lossy()).is_err());
        assert!(worktree_check_dir(&repo, &repo.to_string_lossy()).is_err());
    }

    /// A turn that ends in an error pauses the run; nothing is sent until Resume.
    #[gpui::test]
    fn error_pauses_a_run_until_resume(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("error,simple")));
        view.update(cx, |v, cx| {
            add(v, dir.path(), "name = \"p\"
env = \".\"
[[step]]
prompt = \"go\"
");
            v.start_workflow("p", cx);
        });
        wait(&view, cx, "run paused", |v| v.workflows.jobs.first().is_some_and(|j| j.paused.is_some()));
        view.read_with(cx, |v, _| assert_eq!(v.workflows.jobs[0].runner.record().turns, 1));
        let uid = view.read_with(cx, |v, _| v.workflows.jobs[0].uid);
        view.update(cx, |v, cx| v.job_resume(uid, cx));
        wait(&view, cx, "run finished", |v| v.workflows.jobs[0].done.is_some());
        view.read_with(cx, |v, _| assert_eq!(v.workflows.jobs[0].done, Some(Outcome::Completed)));
    }
}
