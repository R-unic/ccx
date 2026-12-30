//! W6 self-improvement loop in the app (`docs/design/automation.md`): "Run retro" on a session (session menu)
//! and the Improvements card in the context panel (Accept / Reject / Revert). The work lives in `ccx_workflow`
//! (`signals`, `retro`, `inbox`, `improve`); this file only starts it off the UI thread and shows the inbox.

use super::improve_view::{is_cut, proposal_detail, proposal_meta, proposal_title, show_more};
use super::*;
use std::path::Path;
use ccx_workflow::inbox::{FollowUp, Inbox, Proposal, Status as PStatus};
use ccx_workflow::retro::{CodexRetroRun, ProposalKind, RetroRun, RetroRunner};
use ccx_workflow::failures;
use ccx_workflow::signals::{Kind as Signal, SessionSignals};
use ccx_workflow::targets::Verdict;
use ccx_workflow::trial;

/// Caps of a retro (`--max-budget-usd`): a short structured answer. A mid-size model needs little; a larger one, chosen
/// in the view (`retro_model`), would be cut off by the same cap.
const RETRO_BUDGET_USD: f64 = 0.25;
const RETRO_BUDGET_LARGE_USD: f64 = 1.0;
/// The models the view offers for retros, by the CLI's aliases.
pub(super) const RETRO_MODELS: [(&str, &str); 3] = [("sonnet", "Sonnet"), ("opus", "Opus"), ("fable", "Fable")];

fn budget_for(model: &str) -> f64 {
    if model.contains("sonnet") || model.contains("haiku") { RETRO_BUDGET_USD } else { RETRO_BUDGET_LARGE_USD }
}
const RETRO_TIMEOUT: Duration = Duration::from_secs(180);
/// Accepted proposals listed (newest first) with a Revert button.
/// Least time between automatic retros in one folder.
const AUTO_RETRO_GAP: Duration = Duration::from_secs(3600);
/// A skill evaluation is three short runs (old, new, judge) on this model, each capped.
const EVAL_MODEL: &str = "sonnet";
const EVAL_RUN_BUDGET_USD: f64 = 0.30;
const EVAL_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Improve {
    pub(super) inbox: Inbox,
    /// Session ids with a retro running.
    pub(super) running: HashSet<String>,
    /// A permission rule waiting for its second click.
    pub(super) confirm: Option<u64>,
    /// Files a decision's change is being committed for, each with the messages of the changes made meanwhile.
    committing: HashMap<PathBuf, Vec<String>>,
    /// Session whose "Retro suggested" chip was clicked and is asking before it runs.
    pub(super) retro_confirm: Option<String>,
    /// Skill edits (by proposal id) being tried against the current skill, and the one asking before it runs.
    pub(super) evaluating: HashSet<u64>,
    eval_confirm: Option<u64>,
    /// The proposal being edited and its editor (Enter saves, Cancel drops the change).
    editing: Option<(u64, Entity<Composer>)>,
    /// The proposal being rejected and its one-line reason box (Enter or Reject confirms; an empty reason is fine).
    rejecting: Option<(u64, Entity<Composer>)>,
    /// Whether a proposal's folder is the folder on screen, by folder, kept for [`COUNTS_TTL`]: the Self-improvement
    /// view draws every frame and each answer touches the file system ([`same_folder`]).
    here: std::cell::RefCell<(PathBuf, HashMap<PathBuf, (Instant, bool)>)>,
    /// The week's retro spend and when it was read (the view draws every frame; the ledger is a file).
    spent: std::cell::Cell<Option<(Instant, f64)>>,
    /// When an automatic retro last started per folder (the spacing rule).
    auto_last: HashMap<PathBuf, Instant>,
    /// Signals of the session on screen and whether the inbox on disk says it had a retro, read off the UI thread;
    /// keyed by (session id, time of its last result).
    friction: crate::lazy::Lazy<(String, Option<Instant>), (SessionSignals, bool)>,
    /// The card's counts for the folder on screen (see [`Improve::counts`]).
    counts: std::cell::RefCell<Option<CountsCache>>,
    /// Sessions that ended a turn in the background with enough friction for a retro and have not been opened since:
    /// the sidebar marks them. Filled by a worker thread, so shared.
    suggested: std::sync::Arc<std::sync::Mutex<HashSet<String>>>,
    /// Where each session's trial groups are written ([`ccx_workflow::trial`]); none in tests unless one sets it.
    pub(super) trial_log: Option<PathBuf>,
    /// The trial groups of each running process (by live session), and the session id they were last written under.
    arms: HashMap<u64, (trial::Arms, String)>,
}

/// How many proposals wait, are on trial or were accepted in one folder, and how many wait in other folders.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Counts {
    /// Waiting for review; a line on trial is counted in `on_trial` instead.
    pub(super) pending: usize,
    pub(super) on_trial: usize,
    pub(super) accepted: usize,
    pub(super) elsewhere: usize,
}

struct CountsCache {
    cwd: PathBuf,
    /// Hash of what the counts depend on in the inbox: each proposal's folder and whether it is pending, on trial or
    /// accepted.
    sig: u64,
    at: Instant,
    counts: Counts,
}

/// A cached count is recomputed after this long even if nothing changed: matching folders reads `.git` files, and a
/// worktree can appear or go.
const COUNTS_TTL: Duration = Duration::from_secs(30);

/// What the "retro suggested" chip says, or `None` if the session already had a retro or has too little friction to
/// pay for one.
fn retro_hint(signals: &SessionSignals, reviewed: bool) -> Option<String> {
    (!reviewed && signals.worth_a_retro()).then(|| signals.summary())
}

/// A run's cost, when there is one: ChatGPT reports none, so its runs show no figure.
pub(super) fn dollars(usd: f64, places: usize) -> Option<String> {
    (usd > 0.0).then(|| format!("${usd:.places$}"))
}

/// "2 tasks for ccx".
fn tasks_filed(n: usize) -> String {
    format!("{n} task{} for ccx", if n == 1 { "" } else { "s" })
}

/// The weekly spend log retro and skill eval runs add their cost to (not in tests).
fn spend_log() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    ccx_workflow::spend::SpendLog::default_path()
}

/// The token ledger retro and skill eval runs add their usage to (not in tests).
fn usage_ledger() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    ccx_usage::default_path()
}

/// Whether the inbox on disk records a retro of this session (another ccx window may have run it). Reads a file.
fn reviewed_on_disk(id: &str) -> bool {
    Inbox::default_path().is_some_and(|p| Inbox::load(&p).was_reviewed(id))
}

impl Improve {
    pub(super) fn load() -> Improve {
        if cfg!(test) {
            return Improve::default();
        }
        Improve { inbox: Inbox::default_path().map(|p| Inbox::load(&p)).unwrap_or_default(), trial_log: trial::Log::default_path(), ..Default::default() }
    }

    pub(super) fn is_running(&self, id: &str) -> bool {
        self.running.contains(id)
    }

    /// Whether the sidebar should mark session `id` as having a retro suggested that was not seen yet.
    pub(super) fn is_suggested(&self, id: &str) -> bool {
        self.suggested.lock().is_ok_and(|s| s.contains(id))
    }

    /// The session was opened (the suggestion is seen) or got its retro: drop the mark.
    pub(super) fn clear_suggested(&self, id: &str) {
        if let Ok(mut s) = self.suggested.lock() {
            s.remove(id);
        }
    }

    /// Score a session that just ended a turn in the background and mark it when a retro looks worth it. Reads the
    /// saved history on a worker thread (no tokens).
    pub(super) fn score_in_background(&self, id: String, wake: impl Fn() + Send + 'static) {
        let set = self.suggested.clone();
        let reviewed = self.inbox.was_reviewed(&id);
        std::thread::spawn(move || {
            let Some(file) = ccx_history::LocalBackend::default_dir().and_then(|d| ccx_history::session_path(&d, &id)) else { return };
            let signals = ccx_workflow::signals::from_file(&file);
            if retro_hint(&signals, reviewed || reviewed_on_disk(&id)).is_some() {
                let new = set.lock().is_ok_and(|mut s| s.insert(id.clone()));
                if let (true, Some(p)) = (new, ccx_usage::default_path().filter(|_| !cfg!(test))) {
                    let e = ccx_usage::Entry::Tag { ts: ccx_usage::now(), session: id, tag: ccx_usage::TAG_RETRO.into(), on: true };
                    let _ = ccx_usage::append(&p, &e);
                }
                wake();
            }
        });
    }

    /// [`same_folder`] of `folder` and `cwd`, kept so a per-frame caller does not touch the file system each time.
    pub(super) fn is_here(&self, folder: &Path, cwd: &Path) -> bool {
        let mut cache = self.here.borrow_mut();
        if cache.0 != cwd {
            *cache = (cwd.to_path_buf(), HashMap::new());
        }
        if let Some((at, v)) = cache.1.get(folder).filter(|(at, _)| at.elapsed() < COUNTS_TTL) {
            let _ = at;
            return *v;
        }
        let v = same_folder(folder, cwd);
        cache.1.insert(folder.to_path_buf(), (Instant::now(), v));
        v
    }

    /// Counts for the card in the context panel, which draws every frame. Matching a proposal's folder to `cwd`
    /// ([`same_folder`]) touches the file system (`.git`, canonical paths), which made the card cost most of a frame
    /// (about 11 ms of 14 to 17 ms with 25 proposals, measured 2026-12-09), so the answer is kept until the inbox
    /// or the folder changes.
    pub(super) fn counts(&self, cwd: &Path) -> Counts {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in &self.inbox.items {
            p.folder.hash(&mut h);
            (p.status == PStatus::Pending, p.on_trial(), p.in_use()).hash(&mut h);
        }
        let sig = h.finish();
        if let Some(c) = self.counts.borrow().as_ref().filter(|c| c.sig == sig && c.cwd == cwd && c.at.elapsed() < COUNTS_TTL) {
            return c.counts;
        }
        let here = ccx_history::project_of(cwd);
        let mut counts = Counts::default();
        for p in &self.inbox.items {
            let mine = ccx_history::project_of(&p.folder) == here;
            match (&p.status, mine) {
                (PStatus::Pending, true) if p.on_trial() => counts.on_trial += 1,
                (PStatus::Pending, true) => counts.pending += 1,
                (PStatus::Pending, false) => counts.elsewhere += 1,
                (PStatus::Accepted { .. }, true) if p.in_use() => counts.accepted += 1,
                _ => {}
            }
        }
        *self.counts.borrow_mut() = Some(CountsCache { cwd: cwd.to_path_buf(), sig, at: Instant::now(), counts });
        counts
    }
}

/// Whether two folders are the same project (a git worktree is part of its main checkout).
pub(super) fn same_folder(a: &Path, b: &Path) -> bool {
    ccx_history::project_of(a) == ccx_history::project_of(b)
}

/// The `auto_retro` settings entry for a folder: its project's path.
fn auto_retro_key(folder: &Path) -> String {
    ccx_history::project_of(folder).to_string_lossy().into_owned()
}

/// Cap choices the Improvements view's dropdown offers, in dollars a week (0 = no cap).
pub(super) const CAP_CHOICES: [f64; 5] = [0.0, 1.0, 2.0, 5.0, 10.0];

impl ChatView {
    /// May a retro, eval or commit check that could cost up to `next` dollars start under the weekly cap? (Not checked
    /// in tests, which must not read the user's ledger.)
    pub(super) fn spend_gate(&self, next: f64) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        ccx_workflow::spend::check_path(ccx_workflow::spend::SpendLog::default_path().as_deref(), self.settings.retro_weekly_cap_usd, next)
    }

    /// The most one Claude retro may cost with the chosen model.
    pub(super) fn retro_budget(&self) -> f64 {
        budget_for(&self.settings.retro_model)
    }

    /// Dollars spent on retros, skill evals and commit checks in the last 7 days.
    pub(super) fn retro_week_spent(&self) -> f64 {
        if cfg!(test) {
            return 0.0;
        }
        if let Some((at, v)) = self.improve.spent.get().filter(|(at, _)| at.elapsed() < Duration::from_secs(5)) {
            let _ = at;
            return v;
        }
        let v = ccx_workflow::spend::SpendLog::default_path().map_or(0.0, |p| ccx_workflow::spend::SpendLog::load(&p).week_spent(ccx_workflow::spend::now_ms()));
        self.improve.spent.set(Some((Instant::now(), v)));
        v
    }

    /// The agent that runs retros and its runner: `claude -p` (on the pinned account, capped, costed), or `codex exec`
    /// (ChatGPT login: no cap, no cost figure). The mock stands in for either.
    pub(super) fn retro_runner(&self) -> (Box<dyn RetroRunner + Send>, ccx_session::Agent) {
        let agent = self.settings.retro_agent;
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        if agent == ccx_session::Agent::Codex {
            let program = if mock { self.opts.claude.clone() } else { ccx_proc::resolve_program(agent.cli()).unwrap_or_else(|| agent.cli().into()) };
            let model = Some(self.settings.retro_codex_model.clone()).filter(|m| !m.is_empty());
            return (Box::new(CodexRetroRun { program, model, timeout: RETRO_TIMEOUT, cwd: std::env::temp_dir().join("ccx-retro") }), agent);
        }
        let run = RetroRun {
            program: self.opts.claude.clone(),
            model: self.settings.retro_model.clone(),
            max_budget_usd: self.retro_budget(),
            timeout: RETRO_TIMEOUT,
            cwd: std::env::temp_dir().join("ccx-retro"),
            account: self.accounts.one_shot_pin(self.settings.retro_account),
            ledger: usage_ledger(),
            spend: spend_log(),
        };
        (Box::new(run), agent)
    }

    /// Session menu → "Run retro": signals from the saved history (a Claude file, or a Codex thread read through
    /// `thread/read`), one tool-less run on the retro agent, proposals to the inbox.
    pub(super) fn run_retro(&mut self, id: String, cx: &mut Context<Self>) {
        if self.improve.running.contains(&id) {
            return;
        }
        self.improve.clear_suggested(&id);
        let reviewed_codex = self.is_chatgpt(&id);
        let file = ccx_history::LocalBackend::default_dir().and_then(|dir| ccx_history::session_path(&dir, &id));
        if file.is_none() && !reviewed_codex {
            self.transcript.push_notice(Notice::Info("This session has no history yet, so there is nothing to review.".into()));
            return cx.notify();
        }
        let Some(inbox_path) = Inbox::default_path() else { return };
        let (run, agent) = self.retro_runner();
        if agent == ccx_session::Agent::Claude {
            if let Err(e) = self.spend_gate(self.retro_budget()) {
                self.transcript.push_notice(Notice::Error(format!("Retro not started: {e}")));
                return cx.notify();
            }
        }
        let codex = self.codex_for(self.state.codex_login_of(&id));
        let fallback = self.cwd.clone();
        let thread = id.clone();
        let tasks = super::ccx_tasks_view::retro_target();
        self.improve.running.insert(id.clone());
        self.transcript.push_notice(Notice::Info(format!("Retro started: reviewing this session's friction (one short {} run).", agent.name())));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    if reviewed_codex {
                        let codex = codex.ok_or("`codex` was not found")?;
                        let entries = ccx_session::codex_history::read_thread(&codex, &thread).map_err(|e| format!("could not read the ChatGPT thread: {e}"))?;
                        // The thread's own folder (so its proposals are filed under the right project), else the one on screen.
                        let folder = ccx_session::codex_history::list_threads(&codex, None, 200)
                            .ok()
                            .and_then(|l| l.into_iter().find(|t| t.id == thread))
                            .map(|t| PathBuf::from(t.cwd))
                            .filter(|p| p.is_dir())
                            .unwrap_or(fallback);
                        return ccx_workflow::improve::retro_thread(&thread, &entries, &folder, &inbox_path, tasks.as_deref(), &*run).map(|r| (r, Inbox::load(&inbox_path)));
                    }
                    let file = file.ok_or("no history file")?;
                    let folder = ccx_workflow::improve::session_cwd(&file).unwrap_or(fallback);
                    ccx_workflow::improve::retro_session(&file, &folder, &inbox_path, tasks.as_deref(), &*run).map(|r| (r, Inbox::load(&inbox_path)))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.improve.running.remove(&id);
                match r {
                    Ok((rep, inbox)) => {
                        this.improve.inbox = inbox;
                        this.ccx_tasks.reload();
                        let cost = dollars(rep.cost_usd, 3).map(|c| format!(" ({c})")).unwrap_or_default();
                        let msg = if rep.signals.evidence.is_empty() {
                            "Retro: no friction found in this session; nothing to propose.".to_owned()
                        } else if rep.added + rep.tasks == 0 {
                            format!("Retro: nothing new to propose{cost}.")
                        } else if rep.added == 0 {
                            format!("Retro: {} in the Self-improvement view{cost}.", tasks_filed(rep.tasks))
                        } else {
                            {
                                let also = if rep.tasks > 0 { format!(" and {}", tasks_filed(rep.tasks)) } else { String::new() };
                                format!("Retro: {} proposal{}{also} in the Self-improvement view (context panel → Improvements → Review){cost}.", rep.added, if rep.added == 1 { "" } else { "s" })
                            }
                        };
                        ccx_log::info!("retro for {id}: {msg}");
                        this.transcript.push_notice(Notice::Info(msg));
                        if rep.added > 0 {
                            this.settings.context_open = true;
                        }
                    }
                    Err(e) => {
                        ccx_log::warn!("retro for {id} failed: {e}");
                        this.transcript.push_notice(Notice::Error(format!("Retro failed: {e}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Composer chip that appears once the session on screen has enough friction for a retro to be worth its cost;
    /// clicking it runs one. Scoring reads the saved history locally (no tokens).
    pub(super) fn friction_chip(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.is_job() {
            return None;
        }
        let id = self.current_session_id()?;
        let running = self.improve.running.contains(&id);
        let key = (id.clone(), self.transcript.last_result_at);
        let w = self.waker.clone();
        let file_of = id.clone();
        let scored = self.improve.friction.get(&key, Duration::from_secs(60), move || w.wake(), move || {
            let file = ccx_history::LocalBackend::default_dir().and_then(|d| ccx_history::session_path(&d, &file_of));
            let reviewed = reviewed_on_disk(&file_of);
            // No history yet: empty signals under this id, so another session's value is not shown for it.
            (file.map_or_else(|| SessionSignals { session_id: file_of, ..Default::default() }, |f| ccx_workflow::signals::from_file(&f)), reviewed)
        });
        // The value may still be the previous session's while this one is being scored.
        let hint = scored.filter(|(s, _)| s.session_id == id).and_then(|(s, on_disk)| retro_hint(&s, on_disk || self.improve.inbox.was_reviewed(&id)));
        if hint.is_none() && !running {
            return None;
        }
        let busy = self.busy();
        let tip = match &hint {
            _ if running => "A retro of this session is running".to_owned(),
            Some(h) if busy => format!("Friction in this session: {h}. Run a retro once this turn ends."),
            Some(h) => format!("Friction in this session: {h}. Click to run a retro; it asks first (one short {}); proposals wait for your review.", if self.settings.retro_agent == ccx_session::Agent::Codex { "ChatGPT run".to_owned() } else { format!("Claude run, capped at ${:.2}", self.retro_budget()) }),
            None => String::new(),
        };
        let armed = !running && !busy && self.improve.retro_confirm.as_deref() == Some(id.as_str());
        let chip = div()
            .id("chip-retro")
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .px_2()
            .py(px(3.))
            .rounded(ui::radius(8.))
            .text_xs()
            .text_color(theme::warn())
            .child(ui::glyph("↻", 13., theme::warn()));
        if armed {
            let run_id = id.clone();
            let action = |label: &'static str, key: &'static str| {
                div().id(key).px_1p5().rounded(ui::radius(6.)).cursor_pointer().hover(|s| s.bg(theme::hover_bg())).active(|s| s.opacity(0.7)).child(label)
            };
            let ask = if self.chips_compact.get() { "Retro?" } else { "Run a retro?" };
            return Some(
                chip.child(format!("{ask} (≤${:.2})", self.retro_budget()))
                    .child(action("Run", "chip-retro-yes").font_weight(FontWeight::SEMIBOLD).on_click(cx.listener(move |this, _, _, cx| {
                        this.improve.retro_confirm = None;
                        this.run_retro(run_id.clone(), cx);
                    })))
                    .child(action("Cancel", "chip-retro-no").text_color(theme::dim()).on_click(cx.listener(|this, _, _, cx| {
                        this.improve.retro_confirm = None;
                        cx.notify();
                    }))),
            );
        }
        let text = match (running, self.chips_compact.get()) {
            (true, false) => "Retro running…",
            (true, true) => "Retro…",
            (false, false) => "Retro suggested",
            (false, true) => "Retro",
        };
        let chip = chip.child(text).tooltip(ui::tip_owned(tip));
        Some(if running || busy {
            chip.opacity(0.5)
        } else {
            chip.cursor_pointer().hover(|s| s.bg(theme::hover_bg())).active(|s| s.opacity(0.7)).on_click(cx.listener(move |this, _, _, cx| {
                this.improve.retro_confirm = Some(id.clone());
                cx.notify();
            }))
        })
    }

    pub(super) fn auto_retro_enabled(&self, folder: &Path) -> bool {
        let key = auto_retro_key(folder);
        self.settings.auto_retro.iter().any(|f| auto_retro_key(Path::new(f)) == key)
    }

    pub(super) fn toggle_auto_retro(&mut self, folder: &Path) {
        let key = auto_retro_key(folder);
        if self.auto_retro_enabled(folder) {
            self.settings.auto_retro.retain(|f| auto_retro_key(Path::new(f)) != key);
        } else {
            self.settings.auto_retro.push(key);
        }
        self.settings.save();
    }

    /// A session just closed in a folder that opted in: if it never had a retro and its saved history shows enough
    /// friction, run one in the background (one short claude run, capped). Quiet otherwise; proposals only reach the inbox, nothing is applied.
    /// At most one automatic retro per folder per [`AUTO_RETRO_GAP`], so a busy day cannot run up the cost.
    pub(super) fn auto_retro_on_end(&mut self, id: String, folder: PathBuf, cx: &mut Context<Self>) {
        if cfg!(test) || !self.auto_retro_enabled(&folder) || self.improve.running.contains(&id) {
            return;
        }
        let now = Instant::now();
        let key = ccx_history::project_of(&folder);
        if self.improve.auto_last.get(&key).is_some_and(|t| now.duration_since(*t) < AUTO_RETRO_GAP) {
            return;
        }
        let Some(dir) = ccx_history::LocalBackend::default_dir() else { return };
        let Some(file) = ccx_history::session_path(&dir, &id) else { return };
        let Some(inbox_path) = Inbox::default_path() else { return };
        let (run, agent) = self.retro_runner();
        if agent == ccx_session::Agent::Claude {
            if let Err(e) = self.spend_gate(self.retro_budget()) {
                ccx_log::info!("auto retro for {id} skipped: {e}");
                return;
            }
        }
        self.improve.auto_last.insert(key.clone(), now);
        self.improve.running.insert(id.clone());
        let session = id.clone();
        let tasks = super::ccx_tasks_view::retro_target();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let signals = ccx_workflow::signals::from_file(&file);
                    let due = !reviewed_on_disk(&session) && signals.worth_a_retro();
                    // What the person said or stopped is this session's to explain; a failure that keeps coming back
                    // is better explained by all its examples at once.
                    let felt = signals.count(Signal::Correction) + signals.count(Signal::Interrupt) >= 2;
                    if !(due && felt) {
                        let inbox = Inbox::load(&inbox_path);
                        let found = failures::in_folder(&dir, &folder);
                        if let Some(f) = failures::open(found, &inbox, &folder).into_iter().find(|f| f.hit_by.contains(&session)) {
                            return failures::retro_failure(&folder, &f, &inbox_path, tasks.as_deref(), &*run).map(|r| Some((r.added, r.tasks, r.cost_usd, Inbox::load(&inbox_path))));
                        }
                    }
                    if !due {
                        return Ok(None);
                    }
                    ccx_workflow::improve::retro_session(&file, &folder, &inbox_path, tasks.as_deref(), &*run).map(|r| Some((r.added, r.tasks, r.cost_usd, Inbox::load(&inbox_path))))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.improve.running.remove(&id);
                match r {
                    Ok(Some((added, filed, cost, inbox))) => {
                        this.improve.inbox = inbox;
                        this.ccx_tasks.reload();
                        ccx_log::info!("auto retro after {id}: {added} proposals, {} (${cost:.3})", tasks_filed(filed));
                        // A task for ccx alone waits in the view without a toast: it is not about this folder.
                        if added > 0 {
                            this.toast(Notice::Info(format!("Automatic retro of a session that just ended: {added} proposal{} waiting in the Self-improvement view (context panel → Improvements → Review).", if added == 1 { "" } else { "s" })));
                        }
                    }
                    // Nothing was run, so the next session to end need not wait.
                    Ok(None) => {
                        this.improve.auto_last.remove(&key);
                    }
                    Err(e) => ccx_log::warn!("auto retro for {id} failed: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Evaluate" on a pending skill edit: run the old and the new SKILL.md on the proposal's task in throwaway worktrees
    /// and have a judge compare the answers (`ccx_workflow::skill_eval`). Three capped claude runs, counted against the
    /// weekly cap; the first click only asks.
    fn eval_proposal(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.improve.evaluating.contains(&id) {
            return;
        }
        let Some(p) = self.improve.inbox.get(id).cloned() else { return };
        let (Some(skill), Some(task)) = (p.skill.clone(), p.eval_task.clone()) else { return };
        if p.kind != ProposalKind::SkillEdit || p.status != PStatus::Pending {
            return;
        }
        if self.improve.eval_confirm != Some(id) {
            self.improve.eval_confirm = Some(id);
            return cx.notify();
        }
        self.improve.eval_confirm = None;
        let run = ccx_workflow::skill_eval::EvalRun { program: self.opts.claude.clone(), model: EVAL_MODEL.into(), budget_usd: EVAL_RUN_BUDGET_USD, timeout: EVAL_TIMEOUT, scratch: std::env::temp_dir().join("ccx-skill-eval"), account: self.accounts.one_shot_pin(self.settings.retro_account), ledger: usage_ledger(), spend: spend_log() };
        if let Err(e) = self.spend_gate(run.worst_case_usd()) {
            self.toast(Notice::Error(format!("Evaluation not started: {e}")));
            return cx.notify();
        }
        let Ok(old_text) = std::fs::read_to_string(ccx_workflow::skills::skill_path(&p.folder, &skill)) else {
            self.toast(Notice::Error(format!("The skill `{skill}` is not in {} any more.", p.folder.display())));
            return cx.notify();
        };
        let Some(inbox_path) = Inbox::default_path() else { return };
        self.improve.evaluating.insert(id);
        self.toast(Notice::Info("Evaluating the skill edit: three short claude runs (old, new, judge)…".into()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let res = ccx_workflow::skill_eval::evaluate(&p.folder, &skill, &old_text, &p.text, &task, id, &run)?;
                    // Re-read the inbox so decisions made meanwhile are kept.
                    let mut inbox = Inbox::load(&inbox_path);
                    let _ = inbox.set_eval(id, res.clone());
                    inbox.save(&inbox_path).map_err(|e| format!("could not save the inbox: {e}"))?;
                    Ok::<_, String>((res, inbox))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.improve.evaluating.remove(&id);
                match r {
                    Ok((res, inbox)) => {
                        this.improve.inbox = inbox;
                        this.toast(Notice::Info(res.summary()));
                    }
                    Err(e) => {
                        ccx_log::warn!("skill evaluation {id} failed: {e}");
                        this.toast(Notice::Error(format!("Skill evaluation failed: {e}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The lines on trial that the process about to start for this session is to be told. A new session is put in a
    /// group of each running trial; a resumed one keeps what it started with, and one from before the trial is in none.
    /// Claude only: Codex reads no `CLAUDE.md`.
    pub(super) fn trial_prompt(&mut self, resume: Option<&str>) -> Option<String> {
        self.improve.arms.remove(&self.uid);
        if self.agent != ccx_session::Agent::Claude {
            return None;
        }
        // A mock run has the real inbox but no sessions worth counting.
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        let path = self.improve.trial_log.as_deref().filter(|_| cfg!(test) || !mock)?;
        let running: Vec<(u64, u64)> = self.improve.inbox.trials(&self.cwd).filter_map(|p| Some((p.id, p.trial_since?))).collect();
        if running.is_empty() {
            return None;
        }
        let log = trial::Log::load(path);
        let arms = match resume {
            Some(id) => log.get(id)?.arms.clone(),
            None => log.assign(&running),
        };
        let prompt = trial::prompt(&self.improve.inbox, &self.cwd, &arms);
        self.improve.arms.insert(self.uid, (arms, String::new()));
        prompt
    }

    /// The process on screen (or being drained) reported its session id: write down which groups it is in.
    pub(super) fn record_trial(&mut self, session: &str) {
        let Some(path) = self.improve.trial_log.as_deref() else { return };
        let Some((arms, written)) = self.improve.arms.get_mut(&self.uid) else { return };
        if session.is_empty() || arms.is_empty() || written == session {
            return;
        }
        let entry = trial::Entry { session: session.to_owned(), at_ms: ccx_workflow::spend::now_ms(), arms: arms.clone() };
        match trial::Log::append(path, &entry) {
            Ok(()) => *written = session.to_owned(),
            Err(e) => ccx_log::warn!("could not write the trial log: {e}"),
        }
    }

    /// "Try it first" on a pending CLAUDE.md line, and "Stop trial".
    pub(super) fn set_trial(&mut self, id: u64, on: bool, cx: &mut Context<Self>) {
        self.reload_inbox();
        let done = if on { self.improve.inbox.start_trial(id) } else { self.improve.inbox.stop_trial(id) };
        match done {
            Ok(()) => {
                if self.improve.editing.as_ref().is_some_and(|(e, _)| *e == id) {
                    self.improve.editing = None;
                }
                self.save_inbox();
                if on {
                    self.toast(Notice::Info("On trial: every other new Claude session in this folder is given this line. CLAUDE.md is not changed.".into()));
                }
            }
            Err(e) => self.toast(Notice::Error(format!("Could not {} the trial: {e}", if on { "start" } else { "stop" }))),
        }
        self.refresh_audit(cx);
        cx.notify();
    }

    pub(super) fn save_inbox(&mut self) {
        if cfg!(test) {
            return;
        }
        if let Some(p) = Inbox::default_path() {
            if let Err(e) = self.improve.inbox.save(&p) {
                ccx_log::error!("could not save the improvements inbox: {e}");
            }
        }
    }

    /// Read the inbox again before changing it: a retro or another ccx window may have added to it or decided something,
    /// and saving the copy in memory would drop that.
    pub(super) fn reload_inbox(&mut self) {
        if let Some(path) = Inbox::default_path().filter(|_| !cfg!(test)) {
            self.improve.inbox = Inbox::load(&path);
        }
    }

    pub(super) fn accept_proposal(&mut self, id: u64, cx: &mut Context<Self>) {
        self.reload_inbox();
        let Some(p) = self.improve.inbox.get(id).cloned() else { return };
        if p.kind == ProposalKind::PermissionRule && self.improve.confirm != Some(id) {
            self.improve.confirm = Some(id);
            return cx.notify();
        }
        self.improve.confirm = None;
        // Accept while editing: save the edit first (and stop if it is not valid).
        if let Some((eid, ed)) = self.improve.editing.clone().filter(|(e, _)| *e == id) {
            let text = ed.read(cx).text().to_owned();
            if let Err(e) = self.improve.inbox.edit(eid, &text) {
                self.toast(Notice::Error(format!("Could not save the edit: {e}")));
                return cx.notify();
            }
            self.improve.editing = None;
            self.save_inbox();
        }
        let baseline = ccx_history::LocalBackend::default_dir()
            .and_then(|d| ccx_history::session_path(&d, &p.session_id))
            .and_then(|f| ccx_workflow::improve::folder_friction(&f));
        let backups = Inbox::default_backups().unwrap_or_else(|| std::env::temp_dir().join("ccx-backups"));
        let versioned = self.before_change(id);
        // The text as it is now: it may have just been edited.
        let message = self.improve.inbox.get(id).map(|p| match p.kind {
            ProposalKind::SkillEdit => format!("docs(retro): update the {} skill from a session review", p.skill.as_deref().unwrap_or("")),
            ProposalKind::Retire => format!("docs(retro): remove a CLAUDE.md note that did nothing\n\n{}", p.text),
            _ if p.is_merge() => format!("docs(retro): merge CLAUDE.md notes that said the same\n\n{}", p.text),
            _ => format!("docs(retro): add a CLAUDE.md note from a session review\n\n{}", p.text),
        });
        match self.improve.inbox.accept(id, None, &backups, baseline) {
            Ok(target) => {
                let what = match (&p.kind, &target) {
                    (ProposalKind::Retire, Some(t)) => format!("Removed the line from {}.", t.display()),
                    (_, Some(t)) if p.is_merge() => format!("Merged the lines in {}.", t.display()),
                    (_, Some(t)) => format!("Added to {}.", t.display()),
                    _ => "Noted.".into(),
                };
                self.report_change(format!("Improvement accepted. {what}"), versioned.filter(|_| target.is_some()), message.unwrap_or_default(), cx);
            }
            Err(e) => self.toast(Notice::Error(format!("Could not apply the improvement: {e}"))),
        }
        self.save_inbox();
        self.refresh_audit(cx);
        cx.notify();
    }

    /// Edit → the proposal's text in an editor; Enter or Save stores it (still pending), Cancel drops the change.
    fn start_edit_proposal(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.improve.inbox.get(id).map(|p| p.text.clone()) else { return };
        self.improve.confirm = None;
        let editor = cx.new(|cx| Composer::new(cx, "Proposal text"));
        editor.update(cx, |c, cx| c.set_text(&text, cx));
        cx.subscribe(&editor, move |this, _, ev: &ComposerEvent, cx| {
            if let ComposerEvent::Submit(t) = ev {
                this.save_edit_proposal(id, t.clone(), cx);
            }
        })
        .detach();
        w.focus(&editor.focus_handle(cx));
        self.improve.editing = Some((id, editor));
        cx.notify();
    }

    fn save_edit_proposal(&mut self, id: u64, text: String, cx: &mut Context<Self>) {
        self.reload_inbox();
        match self.improve.inbox.edit(id, &text) {
            Ok(()) => {
                self.improve.editing = None;
                self.save_inbox();
            }
            // Keep the editor open with the text (Enter emptied it), and say what is wrong.
            Err(e) => {
                if let Some((_, ed)) = self.improve.editing.clone().filter(|(e, _)| *e == id) {
                    ed.update(cx, |c, cx| c.set_text(&text, cx));
                }
                self.toast(Notice::Error(format!("Could not save the edit: {e}")));
            }
        }
        cx.notify();
    }

    /// First click opens a reason box (the reason is fed to later retros so the idea is not proposed again).
    fn start_reject_proposal(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.improve.confirm = None;
        let editor = cx.new(|cx| Composer::new(cx, "Why? (optional, helps later retros)"));
        cx.subscribe(&editor, move |this, _, ev: &ComposerEvent, cx| {
            if let ComposerEvent::Submit(t) = ev {
                this.reject_proposal(id, t.clone(), cx);
            }
        })
        .detach();
        w.focus(&editor.focus_handle(cx));
        self.improve.rejecting = Some((id, editor));
        cx.notify();
    }

    pub(super) fn reject_proposal(&mut self, id: u64, reason: String, cx: &mut Context<Self>) {
        self.improve.confirm = None;
        if self.improve.editing.as_ref().is_some_and(|(e, _)| *e == id) {
            self.improve.editing = None;
        }
        self.improve.rejecting = None;
        self.reload_inbox();
        if let Err(e) = self.improve.inbox.reject(id, &reason) {
            ccx_log::warn!("reject {id}: {e}");
        }
        self.save_inbox();
        self.refresh_audit(cx);
        cx.notify();
    }

    /// What is typed in the reason box of a proposal being rejected.
    pub(super) fn rejection_text(&self, id: u64, cx: &Context<Self>) -> String {
        self.improve.rejecting.as_ref().filter(|(e, _)| *e == id).map(|(_, ed)| ed.read(cx).text().to_owned()).unwrap_or_default()
    }

    pub(super) fn revert_proposal(&mut self, id: u64, cx: &mut Context<Self>) {
        self.reload_inbox();
        let versioned = self.before_change(id);
        let message = versioned.as_ref().zip(self.improve.inbox.get(id)).map(|((file, _), p)| {
            let subject = format!("docs(retro): take back an accepted change to {}", file.file_name().unwrap_or_default().to_string_lossy());
            // A skill's text is the whole file: the diff says it.
            if p.kind == ProposalKind::SkillEdit { subject } else { format!("{subject}\n\n{}", p.text) }
        });
        match self.improve.inbox.revert(id) {
            Ok(()) => self.report_change("Improvement reverted.".into(), versioned, message.unwrap_or_default(), cx),
            Err(e) => self.toast(Notice::Error(format!("Could not revert: {e}"))),
        }
        self.save_inbox();
        self.refresh_audit(cx);
        cx.notify();
    }

    /// The project file a decision on proposal `id` is about to change, when the change should be committed: the file is
    /// tracked. `true` when it has nothing uncommitted now, so a commit takes the change and nothing else.
    fn before_change(&self, id: u64) -> Option<(PathBuf, bool)> {
        let file = self.improve.inbox.versioned_target(id).filter(|_| self.settings.commit_retro_changes)?;
        let clean = self.improve.committing.contains_key(&file) || ccx_git::tracked_clean(&file)?;
        Some((file, clean))
    }

    /// Say what a decision did (`done`), committing the file it changed first where [`Self::before_change`] allows. Left
    /// uncommitted, the line reads as another session's edit to every session in the folder, and a separate copy made
    /// from the last commit does not have it.
    fn report_change(&mut self, done: String, versioned: Option<(PathBuf, bool)>, message: String, cx: &mut Context<Self>) {
        let (file, clean) = match versioned {
            Some(v) => v,
            None => return self.toast(Notice::Info(done)),
        };
        if !clean {
            return self.toast(Notice::Info(format!("{done} Not committed: the file already had uncommitted changes.")));
        }
        self.toast(Notice::Info(done));
        if let Some(queue) = self.improve.committing.get_mut(&file) {
            return queue.push(message);
        }
        self.improve.committing.insert(file.clone(), Vec::new());
        cx.spawn(async move |this, cx| {
            let mut message = message;
            loop {
                let (f, m) = (file.clone(), message);
                // Off the UI thread: a commit hook may take a while. An earlier commit may have taken this change already.
                let r = cx.background_executor().spawn(async move { if ccx_git::tracked_clean(&f) == Some(false) { ccx_git::commit_one(&f, &m) } else { Ok(()) } }).await;
                let next = this.update(cx, |this, cx| {
                    if let Err(e) = r {
                        ccx_log::warn!("retro commit of {}: {e}", file.display());
                        this.toast(Notice::Error(format!("{} was changed but could not be committed: {e}", file.display())));
                        cx.notify();
                    }
                    let queued = this.improve.committing.get_mut(&file).and_then(|q| (!q.is_empty()).then(|| q.remove(0)));
                    if queued.is_none() {
                        this.improve.committing.remove(&file);
                    }
                    queued
                });
                match next {
                    Ok(Some(n)) => message = n,
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// The Self-improvement view's audit goes stale when a proposal is decided: recompute it while the view is open.
    fn refresh_audit(&mut self, cx: &mut Context<Self>) {
        if self.improve_ui.open {
            self.improve_ui.loading = false;
            self.improve_load(cx);
        }
    }

    /// Friction since an accepted change, from the sessions the view already read in the background (no file reads
    /// on the UI thread; `None` until they are loaded or there are too few).
    pub(super) fn friction_after(&self, since_ms: u64) -> Option<(f32, usize)> {
        let d = self.improve_ui.data.as_ref()?;
        super::improve_view::friction_after_points(&d.sessions, since_ms)
    }

    /// What a check does and, once the view has read the sessions, what it would have done to them.
    fn check_line(&self, p: &Proposal) -> Option<String> {
        let c = p.check.as_ref()?;
        let does = if c.warn { "Says this beside" } else { "Refuses once a session" };
        let past = self.improve_ui.data.as_ref().and_then(|d| d.checks.get(&p.id)).filter(|(r, _)| r.calls > 0).map(|(r, _)| format!(" In recent sessions it matches {} of {} {} calls, {} of which failed.", r.matched, r.calls, c.tool, r.failed));
        let which = if c.whole { " of a whole file (a ranged one runs)" } else { "" };
        Some(format!("{does} a {} call{which} matching `{}`. Sessions started after you turn it on.{}", c.tool, c.pattern, past.unwrap_or_default()))
    }

    /// What was done about an accepted note, for its row.
    fn note_state(p: &Proposal) -> &'static str {
        match p.follow_up {
            _ if !p.is_advice() => "",
            Some(FollowUp::Done) => " · done",
            Some(FollowUp::Started) => " · a session was opened for it",
            None => " · nothing done yet",
        }
    }

    /// What a check in use has done, for its row.
    fn check_tally(&self, p: &Proposal) -> String {
        let Some((_, t)) = self.improve_ui.data.as_ref().and_then(|d| d.checks.get(&p.id)) else { return String::new() };
        match (t.refused, t.warned) {
            (0, 0) => " · has not matched a call yet".to_owned(),
            (0, w) => format!(" · warned {w} times"),
            (r, _) => format!(" · refused {r} times, run anyway {} times", t.again),
        }
    }

    pub(super) fn set_check_warn(&mut self, id: u64, warn: bool, cx: &mut Context<Self>) {
        self.reload_inbox();
        match self.improve.inbox.set_warn(id, warn) {
            Ok(()) => self.save_inbox(),
            Err(e) => self.toast(Notice::Error(e)),
        }
        cx.notify();
    }

    fn set_note_follow_up(&mut self, id: u64, what: FollowUp, cx: &mut Context<Self>) {
        self.reload_inbox();
        match self.improve.inbox.follow_up(id, what) {
            Ok(()) => self.save_inbox(),
            Err(e) => self.toast(Notice::Error(e)),
        }
        cx.notify();
    }

    /// Open a new session in the note's folder with the note in the message box. Nothing is sent.
    pub(super) fn start_note(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.improve.inbox.get(id).filter(|p| p.is_advice() && p.in_use()).cloned() else { return };
        if !p.folder.is_dir() {
            return self.toast(Notice::Error(format!("{} is not there any more.", p.folder.display())));
        }
        if self.improve_ui.open {
            self.toggle_improve(cx);
        }
        self.new_session(p.folder.clone(), cx);
        self.composer.update(cx, |c, cx| c.set_text(&p.follow_up_prompt(), cx));
        w.focus(&self.composer.focus_handle(cx));
        self.set_note_follow_up(id, FollowUp::Started, cx);
    }

    /// One pending proposal: kind, text (or its editor), why, a few evidence quotes, and Accept / Edit / Reject.
    pub(super) fn proposal_card(&self, p: &Proposal, cx: &mut Context<Self>) -> Div {
        let id = p.id;
        let confirm = self.improve.confirm == Some(id);
        let editor = self.improve.editing.as_ref().filter(|(e, _)| *e == id).map(|(_, ed)| ed.clone());
        let editing = editor.is_some();
        let rejecting = self.improve.rejecting.as_ref().filter(|(e, _)| *e == id).map(|(_, ed)| ed.clone());
        let text: AnyElement = match editor {
            Some(ed) => div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().p_1().rounded(ui::radius(6.)).bg(theme::surface()).border_1().border_color(theme::accent()).font_family(ui::MONO).child(ed))
                .child(div().text_color(theme::dim()).child("Enter saves, Shift+Enter adds a line"))
                .into_any_element(),
            None => div().font_family(ui::MONO).whitespace_normal().child(p.text.clone()).into_any_element(),
        };
        let on_trial = p.on_trial();
        // How the two groups have gone, once the view has read the sessions.
        let tally = self.improve_ui.data.as_ref().and_then(|d| d.trials.get(&id));
        let verdict = tally.filter(|_| on_trial).and_then(trial::Tally::verdict);
        let trial_line = on_trial.then(|| trial_line(tally));
        let accept_label = match p.kind {
            _ if p.check.is_some() => "Turn on",
            ProposalKind::ClaudeMd if p.is_merge() => "Merge the lines",
            ProposalKind::ClaudeMd => "Add to CLAUDE.md",
            ProposalKind::PermissionRule if confirm => "Click again to allow",
            ProposalKind::PermissionRule => "Allow",
            ProposalKind::Workflow => "Add workflow",
            ProposalKind::SkillEdit => "Replace skill",
            ProposalKind::Note | ProposalKind::CcxFeature | ProposalKind::Check => "Got it",
            ProposalKind::Retire => "Remove line",
        };
        let evaluating = self.improve.evaluating.contains(&id);
        let eval_ask = self.improve.eval_confirm == Some(id);
        let eval_line = (p.kind == ProposalKind::SkillEdit).then(|| match (&p.eval, evaluating) {
            (_, true) => "Evaluating…".to_owned(),
            (Some(e), _) => e.summary(),
            (None, _) => format!("Not tried yet. Evaluate runs the old and new text on: “{}”", p.eval_task.as_deref().unwrap_or("")),
        });
        let evidence = p.evidence.iter().take(3).map(|e| div().text_color(theme::dim()).child(format!("“{}”", e.excerpt)));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(ui::radius(8.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(div().text_color(theme::dim()).child(format!("{}{}{}", label_of(p), merging(p), from_escape(p))))
            .child(text)
            .child(div().child(p.why.clone()))
            .children(replaced(p))
            .children(self.check_line(p).map(|l| div().text_color(theme::dim()).whitespace_normal().child(l)))
            .children(evidence)
            .children(eval_line.map(|l| div().text_color(if p.eval.as_ref().is_some_and(|e| e.verdict == ccx_workflow::skill_eval::Verdict::Worse) { theme::warn() } else { theme::dim() }).child(l)))
            .children(trial_line.map(|l| div().text_color(match verdict {
                Some(Verdict::Helped) => theme::ok(),
                Some(Verdict::Hurt) => theme::warn(),
                _ => theme::dim(),
            }).child(l)))
            .children(rejecting.clone().map(|ed| div().p_1().rounded(ui::radius(6.)).bg(theme::surface()).border_1().border_color(theme::accent()).child(ed)))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_1()
                    .child(
                        ui::button(("imp-accept", id as usize), accept_label, if confirm || verdict == Some(Verdict::Helped) { Kind::Primary } else { Kind::Secondary })
                            .on_click(cx.listener(move |this, _, _, cx| this.accept_proposal(id, cx))),
                    )
                    .map(|d| {
                        if editing {
                            d.child(ui::button(("imp-save", id as usize), "Save", Kind::Ghost).tooltip(ui::tip("Keep the edited text; accept later  ·  Enter")).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some((_, ed)) = this.improve.editing.clone() {
                                    let t = ed.read(cx).text().to_owned();
                                    this.save_edit_proposal(id, t, cx);
                                }
                            })))
                            .child(ui::button(("imp-cancel", id as usize), "Cancel", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                                this.improve.editing = None;
                                cx.notify();
                            })))
                        } else if p.kind == ProposalKind::Retire || on_trial {
                            d
                        } else {
                            d.child(ui::button(("imp-edit", id as usize), "Edit", Kind::Ghost).tooltip(ui::tip("Change the text before accepting it")).on_click(cx.listener(move |this, _, w, cx| this.start_edit_proposal(id, w, cx))))
                        }
                    })
                    .children(p.check.as_ref().map(|c| {
                        let warn = c.warn;
                        let (label, tip) = if warn { ("Warns only", "A matching call runs, with the rule said beside it. Click to refuse it instead.") } else { ("Refuses once", "A matching call is refused once a session. Click to only say the rule and let it run.") };
                        ui::button(("imp-warn", id as usize), label, Kind::Ghost).tooltip(ui::tip(tip)).on_click(cx.listener(move |this, _, _, cx| this.set_check_warn(id, !warn, cx)))
                    }))
                    .children((p.is_advice() && !editing).then(|| {
                        ui::button(("imp-start", id as usize), "Start a session for this", Kind::Ghost)
                            .tooltip(ui::tip("Accept it and open a new session in its folder with the note in the message box. Nothing is sent."))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.accept_proposal(id, cx);
                                this.start_note(id, w, cx);
                            }))
                    }))
                    .children(((p.can_try() || on_trial) && !editing).then(|| {
                        let (label, tip) = if on_trial {
                            ("Stop trial", "Sessions started from now on are not given this line")
                        } else {
                            ("Try it first", "Give this line to every other new Claude session in this folder, and count the failure it targets in the sessions with and without it, before it goes into CLAUDE.md")
                        };
                        ui::button(("imp-trial", id as usize), label, Kind::Ghost).tooltip(ui::tip(tip)).on_click(cx.listener(move |this, _, _, cx| this.set_trial(id, !on_trial, cx)))
                    }))
                    .children((p.kind == ProposalKind::SkillEdit && p.eval_task.is_some() && !editing).then(|| {
                        let cap = EVAL_RUN_BUDGET_USD * 3.0;
                        let label = if evaluating { "Evaluating…".to_owned() } else if eval_ask { format!("Click again (≤${cap:.2})") } else if p.eval.is_some() { "Evaluate again".to_owned() } else { "Evaluate".to_owned() };
                        ui::button(("imp-eval", id as usize), label, if eval_ask { Kind::Primary } else { Kind::Ghost })
                            .tooltip(ui::tip("Runs the current and the new skill on the proposal's task in two throwaway worktrees, then has a judge compare the answers. Three capped claude runs; counts toward the weekly spend cap."))
                            .on_click(cx.listener(move |this, _, _, cx| this.eval_proposal(id, cx)))
                    }))
                    .child(ui::button(("imp-reject", id as usize), "Reject", Kind::Ghost).on_click(cx.listener(move |this, _, w, cx| match this.improve.rejecting.clone().filter(|(e, _)| *e == id) {
                        Some((_, ed)) => {
                            let t = ed.read(cx).text().to_owned();
                            this.reject_proposal(id, t, cx);
                        }
                        None => this.start_reject_proposal(id, w, cx),
                    })))
                    .children(rejecting.is_some().then(|| self.ccx_task_button(id, cx)).flatten()),
            )
    }

    /// An accepted proposal: its text, the friction before and after, and Revert.
    pub(super) fn accepted_row(&self, p: &Proposal, cx: &mut Context<Self>) -> Div {
        let id = p.id;
        let hits = self.improve_ui.data.as_ref().and_then(|d| d.hits.get(&id)).filter(|h| h.after_n > 0);
        let baseline = match &p.status {
            _ if hits.is_some() => hits.map(|h| format!(" · {}", h.summary())).unwrap_or_default(),
            PStatus::Accepted { baseline: Some(b), at_unix_ms, .. } => match self.friction_after(*at_unix_ms) {
                Some((a, n)) => format!(" · friction {b:.1} → {a:.1}/session ({n} since)"),
                None => format!(" · friction before: {b:.1}/session (after: too few sessions yet)"),
            },
            _ => String::new(),
        };
        // A change made for work left out of commits has no failure to count: the commit check's flags do that.
        let baseline = baseline + &self.flags_around(p);
        let open = self.improve_ui.expanded.contains(&id);
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .id(("imp-acc", id as usize))
                    .cursor_pointer()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_start()
                    .gap_1()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_proposal_expanded(id, cx)))
                    .child(div().flex_none().h(rems(1.25)).flex().items_center().child(ui::glyph(if open { "▾" } else { "▸" }, 10., theme::dim())))
                    .child(div().min_w_0().flex_1().flex().flex_col().child(proposal_title(p, open)).child(proposal_meta(format!("{}{}, accepted{}{baseline}{}", label_of(p), merging(p), from_escape(p), self.check_tally(p) + Self::note_state(p)), open)).children(show_more(is_cut(&p.text) || is_cut(&baseline), open))),
            )
            .when(p.needs_follow_up(), |d| {
                d.child(ui::button(("imp-start", id as usize), "Start a session", Kind::Ghost).tooltip(ui::tip("A new session in its folder with the note in the message box. Nothing is sent.")).on_click(cx.listener(move |this, _, w, cx| this.start_note(id, w, cx))))
                    .child(ui::button(("imp-done", id as usize), "Done", Kind::Ghost).on_click(cx.listener(move |this, _, _, cx| {
                        this.set_note_follow_up(id, FollowUp::Done, cx);
                    })))
            })
            // A check is a note that is in force, so it can be switched off.
            .when(p.kind != ProposalKind::Note || p.check.is_some(), |d| {
                d.child(ui::button(("imp-revert", id as usize), "Revert", Kind::Ghost).on_click(cx.listener(move |this, _, _, cx| this.revert_proposal(id, cx))))
            });
        div().flex().flex_col().gap_1().child(head).when(open, |d| d.child(proposal_detail(p)))
    }

    /// " · commit check flagged 3 of 10 before, 1 of 12 since" for an accepted change made for work that was left out.
    fn flags_around(&self, p: &Proposal) -> String {
        let PStatus::Accepted { at_unix_ms, .. } = p.status else { return String::new() };
        let Some(data) = self.improve_ui.data.as_ref().filter(|_| p.evidence.iter().any(|e| e.kind == Signal::Missed)) else { return String::new() };
        let ((before, of_before), (after, of_after)) = ccx_workflow::claims::around(&data.claims, |_| true, at_unix_ms);
        if of_before + of_after == 0 {
            return String::new();
        }
        format!(" · commit check flagged {before} of {of_before} before, {after} of {of_after} since")
    }

    /// Improvements card in the context panel: a short summary and the way into the Self-improvement view, where
    /// proposals are reviewed. Hidden until there is something to say.
    pub(super) fn improvements_section(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Option<Div> {
        let counts = self.improve.counts(&self.cwd);
        let Counts { pending, on_trial, accepted, elsewhere } = counts;
        let running = !self.improve.running.is_empty();
        let for_ccx = self.ccx_tasks.waiting();
        if pending == 0 && on_trial == 0 && accepted == 0 && elsewhere == 0 && for_ccx == 0 && !running {
            return None;
        }
        let mut card = head("Improvements");
        if running {
            card = card.child(div().text_color(theme::dim()).child("A retro is running…"));
        }
        card = card.child(div().text_color(if pending > 0 { theme::warn() } else { theme::dim() }).child(card_line(counts)));
        if elsewhere > 0 {
            card = card.child(div().text_color(theme::dim()).child(format!("{elsewhere} more waiting in other folders.")));
        }
        if for_ccx > 0 {
            card = card.child(div().text_color(theme::dim()).child(format!("{}.", tasks_filed(for_ccx))));
        }
        Some(card.child(div().flex().child(ui::button("imp-open", if pending > 0 { "Review" } else { "Open Self-improvement" }, if pending > 0 { Kind::Secondary } else { Kind::Ghost }).on_click(cx.listener(|this, _, _, cx| this.toggle_improve(cx))))))
    }
}

/// The Improvements card's line for this folder.
fn card_line(c: Counts) -> String {
    match c {
        Counts { pending: 0, on_trial: 0, accepted: 0, .. } => "Nothing to review here.".to_owned(),
        Counts { pending: 0, on_trial: 0, accepted: a, .. } => format!("{a} accepted so far."),
        Counts { pending, on_trial, accepted, .. } => {
            let parts = [(pending, "waiting for review"), (on_trial, "on trial"), (accepted, "accepted")];
            let said: Vec<String> = parts.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
            format!("{}.", said.join(" · "))
        }
    }
}

/// A trial's figures and what they say so far; `None` until the view has read the sessions.
fn trial_line(tally: Option<&trial::Tally>) -> String {
    let Some(t) = tally else { return "On trial: reading the sessions…".into() };
    if t.with_n + t.without_n == 0 {
        return "On trial: no sessions yet. New Claude sessions in this folder count; ones already running do not.".into();
    }
    let says = match t.verdict() {
        Some(Verdict::Helped) => "It helps.".to_owned(),
        Some(Verdict::Hurt) => "Sessions with it fail more.".to_owned(),
        Some(Verdict::Flat) => "No clear difference.".to_owned(),
        None => format!("No verdict yet: that takes {} sessions each way , the failure in {} of one group, and a gap too wide for chance. A failure too rare for that is your call.", trial::MIN_GROUP, trial::MIN_HITS),
    };
    format!("On trial: {}. {says}", t.summary())
}

/// What a proposal's kind adds when it merges lines.
pub(super) fn merging(p: &Proposal) -> String {
    if p.is_merge() {
        format!(", {} lines into one", p.replaces.len())
    } else {
        String::new()
    }
}

/// The lines a merge takes out, and what they name that the new one does not.
pub(super) fn replaced(p: &Proposal) -> Option<Div> {
    p.is_merge().then(|| {
        let dropped = ccx_workflow::merge::dropped_names(&p.replaces, &p.text);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_color(theme::dim()).child("Replaces:"))
            .children(p.replaces.iter().map(|l| div().text_color(theme::dim()).font_family(ui::MONO).whitespace_normal().child(l.clone())))
            .children((!dropped.is_empty()).then(|| div().text_color(theme::warn()).child(format!("Not named in the new line: {}", dropped.join(", ")))))
    })
}

/// What a proposal's status line adds when it did not come from one session's friction.
fn from_escape(p: &Proposal) -> String {
    if p.from_failure.is_some() {
        return ", from a failure that keeps coming back".to_owned();
    }
    p.from_fix.as_deref().map(|f| format!(", from the bug fixed in {}", f.get(..7).unwrap_or(f))).unwrap_or_default()
}

/// What a proposal is called: its kind, except that a check is kept as a note.
pub(super) fn label_of(p: &Proposal) -> &'static str {
    if p.check.is_some() {
        "Check"
    } else {
        kind_label(p.kind)
    }
}

pub(super) fn kind_label(k: ProposalKind) -> &'static str {
    match k {
        ProposalKind::ClaudeMd => "CLAUDE.md",
        ProposalKind::PermissionRule => "Allow rule",
        ProposalKind::Workflow => "Workflow",
        ProposalKind::SkillEdit => "Skill edit",
        ProposalKind::Note => "Note",
        ProposalKind::Retire => "Remove from CLAUDE.md",
        ProposalKind::CcxFeature => "Task for ccx",
        ProposalKind::Check => "Check",
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::PStatus;
    use ccx_workflow::retro::ProposalKind;
    use core::prelude::v1::test;
    use gpui::TestAppContext;

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }
    use ccx_workflow::retro::Draft;
    use ccx_workflow::signals::SessionSignals;

    #[test]
    fn a_larger_retro_model_gets_a_larger_cap() {
        assert_eq!((super::budget_for("sonnet"), super::budget_for("claude-haiku-5-5")), (0.25, 0.25));
        assert_eq!((super::budget_for("opus"), super::budget_for("claude-fable-5-2")), (1.0, 1.0));
    }

    #[test]
    fn a_run_without_a_cost_shows_no_figure() {
        assert_eq!(super::dollars(0.0, 2), None);
        assert_eq!(super::dollars(0.0123, 3).as_deref(), Some("$0.012"));
    }

    fn proposal(id: u64, folder: &std::path::Path, status: PStatus) -> ccx_workflow::inbox::Proposal {
        ccx_workflow::inbox::Proposal { id, folder: folder.to_path_buf(), session_id: String::new(), created_unix_ms: 0, kind: ProposalKind::Note, text: String::new(), why: String::new(), evidence: vec![], status, skill: None, eval_task: None, eval: None, removes: None, retired_by: None, from_fix: None, from_failure: None, check: None, follow_up: None, trial_since: None, replaces: vec![] }
    }

    /// The card draws every frame, so its counts are kept; they must still follow the inbox and the folder.
    #[test]
    fn card_counts_are_kept_but_follow_the_inbox_and_the_folder() {
        let (a, b) = (std::env::temp_dir(), std::env::current_dir().unwrap());
        let accepted = || PStatus::Accepted { at_unix_ms: 1, target: None, backup: None, baseline: None };
        let mut imp = super::Improve::default();
        imp.inbox.items = vec![proposal(1, &a, PStatus::Pending), proposal(2, &a, accepted()), proposal(3, &b, PStatus::Pending), proposal(4, &a, PStatus::Rejected { reason: String::new() })];
        let c = imp.counts(&a);
        assert_eq!((c.pending, c.accepted, c.elsewhere), (1, 1, 1));
        assert_eq!(imp.counts(&a), c, "same inbox and folder: the kept answer");
        let c = imp.counts(&b);
        assert_eq!((c.pending, c.accepted, c.elsewhere), (1, 0, 1), "another folder is another answer");
        imp.inbox.items[0].status = accepted();
        let c = imp.counts(&b);
        assert_eq!((c.pending, c.accepted, c.elsewhere), (1, 0, 0), "an accepted proposal no longer waits");
        let c = imp.counts(&a);
        assert_eq!((c.pending, c.accepted, c.elsewhere), (0, 2, 1));
        imp.inbox.items.push(proposal(5, &a, PStatus::Pending));
        let c = imp.counts(&a);
        assert_eq!((c.pending, c.on_trial), (1, 0));
        imp.inbox.items[4].trial_since = Some(1);
        let c = imp.counts(&a);
        assert_eq!((c.pending, c.on_trial), (0, 1), "a trial is not waiting for review");
    }

    #[test]
    fn the_card_line_names_trials_apart() {
        let line = |pending, on_trial, accepted| super::card_line(super::Counts { pending, on_trial, accepted, elsewhere: 0 });
        assert_eq!(line(0, 0, 0), "Nothing to review here.");
        assert_eq!(line(0, 0, 2), "2 accepted so far.");
        assert_eq!(line(0, 1, 0), "1 on trial.");
        assert_eq!(line(1, 1, 2), "1 waiting for review · 1 on trial · 2 accepted.");
    }

    #[test]
    fn retro_hint_needs_friction_and_no_earlier_retro() {
        let mut s = SessionSignals::default();
        assert_eq!(super::retro_hint(&s, false), None);
        s.counts.insert(ccx_workflow::signals::Kind::Denial, 3);
        assert_eq!(super::retro_hint(&s, false).as_deref(), Some("3 denied tool calls"));
        s.counts.insert(ccx_workflow::signals::Kind::Denial, 30);
        assert_eq!(super::retro_hint(&s, true), None, "new friction does not bring the suggestion back");
    }

    /// Usage guidance reaches the tip list, and Dismiss hides exactly that tip (the cold-cache rule, driven by the
    /// time of the last result and the context size).
    #[gpui::test]
    fn cold_cache_tip_shows_and_dismisses(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| {
            assert!(!v.current_tips(cx).iter().any(|t| t.key.starts_with("cache-cold")));
            v.transcript.context_tokens = 200_000;
            v.transcript.last_result_at = Instant::now().checked_sub(Duration::from_secs(2 * 3600));
            let tips = v.current_tips(cx);
            let t = tips.iter().find(|t| t.key.starts_with("cache-cold")).expect("cold-cache tip");
            assert!(t.warn && t.text.contains("~200.0K tokens"), "{}", t.text);
            let key = t.key.clone();
            v.dismiss_tip(key.clone(), cx);
            assert!(!v.current_tips(cx).iter().any(|t| t.key == key));
            // The next turn makes a new key, so the tip can come back after another idle spell.
            v.turns += 1;
            assert!(v.current_tips(cx).iter().any(|t| t.key.starts_with("cache-cold")));
            // The context chip's badge opens the panel with the tips card unfolded.
            v.settings.context_open = false;
            v.collapsed_cards.insert("Usage tips");
            v.show_tips(cx);
            assert!(v.settings.context_open && !v.collapsed_cards.contains("Usage tips"));
        });
    }

    /// Reject opens a reason box; Enter stores the reason, which later retros are told about.
    #[gpui::test]
    fn reject_a_proposal_with_a_reason(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let id = view.update(cx, |v, _| {
            v.improve_ui.open = true;
            let folder = v.cwd.clone();
            let d = Draft { kind: ProposalKind::ClaudeMd, text: "Use rtk.".into(), why: "w".into(), evidence: vec![] , skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            v.improve.inbox.add_from_retro(&folder, &SessionSignals::default(), &[], vec![d]);
            v.improve.inbox.items[0].id
        });
        view.update_in(cx, |v, w, cx| v.start_reject_proposal(id, w, cx));
        let ed = view.read_with(cx, |v, _| v.improve.rejecting.clone().unwrap().1);
        ed.update(cx, |c, cx| c.set_text("too slow", cx));
        cx.dispatch_action(crate::composer::Send);
        view.read_with(cx, |v, _| {
            assert!(v.improve.rejecting.is_none());
            assert_eq!(v.improve.inbox.get(id).unwrap().status, PStatus::Rejected { reason: "too slow".into() });
        });
    }

    /// A line on trial reaches the sessions put on it, which are written down once they have an id, and a resumed one
    /// keeps its group.
    #[gpui::test]
    fn a_line_on_trial_reaches_every_other_session(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("trials.jsonl");
        view.update(cx, |v, cx| {
            v.cwd = d.path().to_path_buf();
            v.improve.trial_log = Some(path.clone());
            assert_eq!(v.trial_prompt(None), None, "nothing on trial");
            let signals = SessionSignals { evidence: vec![ccx_workflow::signals::Evidence { kind: ccx_workflow::signals::Kind::Denial, excerpt: "denied".into(), context: "Bash rm x".into() }], ..Default::default() };
            let draft = Draft { kind: ProposalKind::ClaudeMd, text: "Never delete with rm.".into(), why: "w".into(), evidence: vec![1], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            v.improve.inbox.add_from_retro(&v.cwd.clone(), &signals, &[], vec![draft]);
            let id = v.improve.inbox.items[0].id;
            v.set_trial(id, true, cx);
            assert!(v.improve.inbox.items[0].on_trial());

            let mut told = Vec::new();
            for session in ["one", "two"] {
                let prompt = v.trial_prompt(None);
                v.record_trial(session);
                told.push(prompt.is_some_and(|p| p.contains("Never delete with rm.")));
            }
            assert_ne!(told[0], told[1], "one of two is given the line");
            for (session, was) in ["one", "two"].into_iter().zip(&told) {
                assert_eq!(v.trial_prompt(Some(session)).is_some(), *was, "resumed with the same group");
            }
            assert_eq!(v.trial_prompt(Some("from before")), None);
            v.record_trial("from before");
            assert!(ccx_workflow::trial::Log::load(&path).get("from before").is_none(), "in neither group");
            v.set_trial(id, false, cx);
            assert_eq!(v.trial_prompt(Some("one")), None);
        });
    }

    /// Edit → type → Enter keeps the proposal pending with the new text; a too-broad rule is refused and the editor
    /// keeps the typed text.
    #[gpui::test]
    fn edit_a_proposal_before_accepting(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let (md, rule) = view.update(cx, |v, _| {
            // The editor is drawn by the Self-improvement view.
            v.improve_ui.open = true;
            let folder = v.cwd.clone();
            let d = |kind, text: &str| Draft { kind, text: text.into(), why: "w".into(), evidence: vec![] , skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            v.improve.inbox.add_from_retro(&folder, &SessionSignals::default(), &[], vec![d(ProposalKind::ClaudeMd, "Use rtk."), d(ProposalKind::PermissionRule, "Bash(cargo test:*)")]);
            (v.improve.inbox.items[0].id, v.improve.inbox.items[1].id)
        });
        view.update_in(cx, |v, w, cx| v.start_edit_proposal(md, w, cx));
        let ed = view.read_with(cx, |v, _| v.improve.editing.clone().unwrap().1);
        ed.update(cx, |c, cx| c.set_text("Run cargo through `rtk`.", cx));
        cx.dispatch_action(crate::composer::Send);
        view.read_with(cx, |v, _| {
            assert!(v.improve.editing.is_none(), "Enter saved and closed the editor");
            let p = v.improve.inbox.get(md).unwrap();
            assert_eq!(p.text, "Run cargo through `rtk`.");
            assert_eq!(p.status, PStatus::Pending);
        });
        view.update_in(cx, |v, w, cx| v.start_edit_proposal(rule, w, cx));
        let ed = view.read_with(cx, |v, _| v.improve.editing.clone().unwrap().1);
        ed.update(cx, |c, cx| c.set_text("Bash(*)", cx));
        cx.dispatch_action(crate::composer::Send);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.improve.inbox.get(rule).unwrap().text, "Bash(cargo test:*)", "too broad: not saved");
            let (_, ed) = v.improve.editing.clone().expect("editor stays open");
            assert_eq!(ed.read(cx).text(), "Bash(*)", "typed text is kept");
        });
    }
}
