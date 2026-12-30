//! The Self-improvement view: one overlay for everything the improvement loop knows about this folder (W6).
//!
//! * a trend of friction and wasted context over the folder's recent sessions, with a marker where each accepted
//!   change landed, so "did it help" is visible rather than a single number;
//! * the proposals waiting for review (Accept / Edit / Reject), the lines on trial, the changes in use (Revert,
//!   friction before and after), and what was rejected (fed to later retros so it is not proposed again);
//! * how each workflow has been doing (runs, completion, turns, cost), with Run.
//!
//! The context panel keeps only a one-line summary and a button that opens this. Numbers are computed off the UI
//! thread from the saved history and run records (nothing is sent anywhere).

use super::dropdown::DropOpt;
use super::improve::{dollars, label_of};
use super::search_view::fmt_n;
use super::*;
use ccx_workflow::checks::{Replay, Tally};
use ccx_workflow::inbox::{Proposal, Status as PStatus};
use ccx_workflow::models::Use;
use ccx_workflow::promote::Candidate;
use ccx_workflow::record::{RunRecord, RunStats};
use ccx_workflow::signals;
use ccx_workflow::targets::{self, Hits, Seen};
use ccx_workflow::trial;

/// Sessions drawn in the trend (newest), and averaged for the headline figures.
const TREND_SESSIONS: usize = 24;
/// Newest sessions the figures by model are made from: more than the trend, since they are split.
const MODEL_SESSIONS: usize = 80;
const AVERAGED: usize = ccx_workflow::inbox::METRIC_SESSIONS;
/// Rejected or reverted ideas listed.
const SHOWN_REJECTED: usize = 5;
/// Lines learnt in several projects offered at once.
const SHOWN_PROMOTIONS: usize = 3;
/// Audit findings listed (warnings come first).
const SHOWN_FINDINGS: usize = 8;
/// Runs per workflow that feed its stats.
const RUNS_PER_WORKFLOW: usize = 20;

/// One saved session's numbers.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Point {
    pub modified_ms: u64,
    pub friction: u32,
    pub waste: u32,
    pub corrections: u32,
    pub denials: u32,
    pub tool_errors: u32,
    pub big_outputs: u32,
    pub rereads: u32,
    pub clashes: u32,
    pub recoveries: u32,
}

/// A session's trend point and signatures, kept while its file does not change: measuring accepted changes reads
/// hundreds of sessions (about 4 s for 228 of them in a release build, measured 2026-12-12), and the view reloads after
/// every decision.
fn score(path: &std::path::Path, modified_ms: u64) -> (Point, Seen, Use) {
    static SCORED: std::sync::LazyLock<std::sync::Mutex<HashMap<PathBuf, (Point, Seen, Use)>>> = std::sync::LazyLock::new(Default::default);
    if let Some(hit) = SCORED.lock().ok().and_then(|c| c.get(path).filter(|(p, ..)| p.modified_ms == modified_ms).cloned()) {
        return hit;
    }
    let g = signals::from_file(path);
    let point = Point {
        modified_ms,
        friction: g.friction(),
        waste: g.waste(),
        corrections: g.count(signals::Kind::Correction) + g.count(signals::Kind::Interrupt),
        denials: g.count(signals::Kind::Denial),
        tool_errors: g.count(signals::Kind::ToolError) + g.count(signals::Kind::RepeatedFailure),
        big_outputs: g.count(signals::Kind::BigOutput),
        rereads: g.count(signals::Kind::RepeatedRead),
        clashes: g.count(signals::Kind::OtherSession),
        recoveries: g.count(signals::Kind::FilterRecovery),
    };
    let used = Use::of(ccx_workflow::models::model_of(path).unwrap_or_default(), modified_ms, &g);
    let scored = (point, Seen { id: g.session_id, modified_ms, signatures: g.signatures }, used);
    if let Ok(mut c) = SCORED.lock() {
        c.insert(path.to_path_buf(), scored.clone());
    }
    scored
}

#[derive(Clone, Default)]
pub(super) struct ImproveData {
    /// Oldest first.
    pub sessions: Vec<Point>,
    pub runs: Vec<(String, RunStats)>,
    /// The loop's audit of itself for this folder (`ccx_workflow::audit`), computed with the sessions.
    pub audit: Option<ccx_workflow::audit::Audit>,
    /// Accepted proposals (by id) with how often what they target happened before and since.
    pub hits: HashMap<u64, Hits>,
    /// Lines on trial (by proposal id) with how the sessions given them and the others have gone.
    pub trials: HashMap<u64, trial::Tally>,
    /// Lines two or more projects learnt, to offer for all of them.
    pub promotions: Vec<Candidate>,
    /// Checks pending or in use (by proposal id): what they would have done to past calls, and what they have done.
    pub checks: HashMap<u64, (Replay, Tally)>,
    /// The commit check's record of this folder ([`ccx_workflow::claims`]).
    pub claims: Vec<ccx_workflow::claims::Event>,
    /// The same figures for each model used here ([`ccx_workflow::models`]).
    pub models: Vec<ccx_workflow::models::Row>,
}

/// The events of the checks made in folders `here` takes: a check names its folder, what became of it only its id.
fn claims_of(log: Vec<ccx_workflow::claims::Event>, here: impl Fn(&std::path::Path) -> bool) -> Vec<ccx_workflow::claims::Event> {
    let ids: HashSet<u64> = log.iter().filter(|e| e.what == ccx_workflow::claims::What::Checked && here(&e.folder)).map(|e| e.id).collect();
    log.into_iter().filter(|e| ids.contains(&e.id)).collect()
}

/// One line of the figures by model.
fn model_line(r: &ccx_workflow::models::Row) -> String {
    let few = if r.sessions < ccx_workflow::models::ENOUGH { " (too few to compare)" } else { "" };
    let checks = if r.checked == 0 { String::new() } else { format!(" · commit check flagged {} of {}", r.flagged, r.checked) };
    format!("{} session{}{few} · {:.1} corrections or interrupts per 10 messages · {:.1} failed calls per 100{checks}", r.sessions, if r.sessions == 1 { "" } else { "s" }, r.pushbacks_per_10, r.failed_per_100)
}

/// Whether the models used here do better or worse than each other, and so whether the next one helps.
fn models_panel(rows: &[ccx_workflow::models::Row]) -> Option<Div> {
    if rows.is_empty() {
        return None;
    }
    let lines = rows.iter().map(|r| div().flex().flex_col().child(div().text_sm().child(r.model.clone())).child(div().text_xs().text_color(theme::dim()).child(model_line(r))));
    Some(panel("By model").child(empty(&format!("The newest {MODEL_SESSIONS} sessions of this folder. They did different work, so read a difference as a hint, not proof."))).children(lines))
}

/// What the commit check has been worth here, and a word when that is mostly nothing.
fn claims_panel(log: &[ccx_workflow::claims::Event]) -> Option<Div> {
    let t = ccx_workflow::claims::tally(log, |_| true);
    if t.checked == 0 {
        return None;
    }
    let cost = dollars(t.cost_usd, 3).map(|c| format!(" · {c}")).unwrap_or_default();
    let line = format!("{} turn{} checked, {} flagged · {} sent back, {} followed by a commit · {} marked not a gap{cost}", t.checked, if t.checked == 1 { "" } else { "s" }, t.flagged, t.sent, t.fixed, t.dismissed);
    Some(panel("Commit check").child(div().text_sm().child(line)).children(t.warning().map(|w| div().text_xs().text_color(theme::warn()).child(w))))
}

/// Mean friction over the newest [`AVERAGED`] sessions written after `since_ms` (`sessions` oldest first), with how
/// many there were; `None` until [`ccx_workflow::improve::MIN_AFTER_SESSIONS`] exist. Same rule as
/// `ccx_workflow::improve::friction_since`, on the sessions already loaded.
pub(super) fn friction_after_points(sessions: &[Point], since_ms: u64) -> Option<(f32, usize)> {
    let s: Vec<&Point> = sessions.iter().rev().filter(|p| p.modified_ms > since_ms).take(AVERAGED).collect();
    (s.len() >= ccx_workflow::improve::MIN_AFTER_SESSIONS).then(|| (s.iter().map(|p| p.friction).sum::<u32>() as f32 / s.len() as f32, s.len()))
}

impl ImproveData {
    /// Mean of `f` over the newest [`AVERAGED`] sessions.
    pub fn mean(&self, f: impl Fn(&Point) -> u32) -> Option<f32> {
        let s: Vec<&Point> = self.sessions.iter().rev().take(AVERAGED).collect();
        (!s.is_empty()).then(|| s.iter().map(|p| f(p)).sum::<u32>() as f32 / s.len() as f32)
    }
}

#[derive(Default)]
pub(super) struct ImproveUi {
    pub open: bool,
    pub data: Option<ImproveData>,
    pub loading: bool,
    /// Accepted / rejected proposals (by id) whose full text, reason and evidence are showing.
    pub expanded: std::collections::HashSet<u64>,
    /// Bugs that got through, traced from git.
    pub(super) escapes: super::escaped_view::Escapes,
    /// Failures that keep coming back.
    pub(super) failures: super::failures_view::Recurrences,
}

/// Index of the first session written at or after `at_ms`: where a change accepted then starts to count.
pub(super) fn first_after(sessions: &[Point], at_ms: u64) -> Option<usize> {
    sessions.iter().position(|p| p.modified_ms >= at_ms)
}

pub(super) fn panel(title: &str) -> Div {
    div().flex().flex_col().gap_2().p_3().rounded(ui::radius(8.)).bg(theme::surface()).border_1().border_color(theme::border()).child(ui::label(title))
}

pub(super) fn tile(caption: &str, value: String, sub: Option<String>, accent: Option<Hsla>) -> Div {
    div()
        .flex_1()
        .min_w(px(120.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .p_3()
        .rounded(ui::radius(8.))
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
        .child(div().text_xs().text_color(theme::dim()).child(caption.to_owned()))
        .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(accent.unwrap_or_else(theme::text)).child(value))
        .children(sub.map(|s| div().text_xs().text_color(theme::dim()).child(s)))
}

/// Lines of a proposal's text (and of its status line) a closed row shows.
const CLOSED_LINES: usize = 2;
/// Characters that roughly fill the closed lines; longer text is cut off.
const CLOSED_CHARS: usize = 150;

/// Whether a closed row cuts `text` off (too many lines or too long), so it needs a "Show more".
pub(super) fn is_cut(text: &str) -> bool {
    text.lines().count() > CLOSED_LINES || text.chars().count() > CLOSED_CHARS
}

/// A proposal's text in a list row: capped to a couple of lines until the row is opened.
pub(super) fn proposal_title(p: &Proposal, open: bool) -> Div {
    // `w_full` + `min_w_0`: a long unbroken line wraps at the row's width instead of running past the panel.
    let d = div().w_full().min_w_0();
    if open { d.child(p.text.clone()) } else { d.line_clamp(CLOSED_LINES).child(p.text.clone()) }
}

/// The dim status line under a row's text, capped like the text while the row is closed.
pub(super) fn proposal_meta(line: String, open: bool) -> Div {
    let d = div().w_full().min_w_0().text_xs().text_color(theme::dim());
    if open { d.child(line) } else { d.line_clamp(CLOSED_LINES).child(line) }
}

/// "Show more" / "Show less" under a row whose text or status line is cut off while closed.
pub(super) fn show_more(cut: bool, open: bool) -> Option<Div> {
    (cut || open).then(|| div().text_xs().text_color(theme::link()).child(if open { "Show less" } else { "Show more" }))
}

/// Why a proposal was made and the evidence it cited, shown when its row is expanded.
pub(super) fn proposal_detail(p: &Proposal) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .ml_4()
        .p_2()
        .rounded(ui::radius(8.))
        .bg(theme::panel())
        .border_1()
        .border_color(theme::border())
        .text_xs()
        .child(div().child(p.why.clone()))
        .children(super::improve::replaced(p))
        .children(p.evidence.iter().take(5).map(|e| div().text_color(theme::dim()).child(format!("“{}”", e.excerpt))))
}

pub(super) fn empty(text: &str) -> Div {
    div().text_xs().text_color(theme::dim()).child(text.to_owned())
}

impl ChatView {
    pub(super) fn toggle_improve(&mut self, cx: &mut Context<Self>) {
        self.improve_ui.open = !self.improve_ui.open;
        if self.improve_ui.open {
            self.only_dialog(pages::Dialog::Improve, cx);
            if let Some(path) = ccx_workflow::inbox::Inbox::default_path().filter(|_| !cfg!(test)) {
                // Another window or a retro may have changed it.
                if !self.improve.running.is_empty() {
                    // A running retro saves on its own; keep what is on screen until it reports.
                } else {
                    self.improve.inbox = ccx_workflow::inbox::Inbox::load(&path);
                }
            }
            self.ccx_tasks.reload();
            self.improve_load(cx);
            self.escapes_load(cx);
            self.failures_load(cx);
        }
        cx.notify();
    }

    /// Read this folder's recent sessions and workflow runs in the background.
    pub(super) fn improve_load(&mut self, cx: &mut Context<Self>) {
        if self.improve_ui.loading {
            return;
        }
        self.improve_ui.loading = true;
        let folder = self.cwd.clone();
        let names = self.workflows.names();
        let inbox = self.improve.inbox.clone();
        let trial_log = self.improve.trial_log.clone();
        let claims_log = self.check_log.clone();
        cx.spawn(async move |this, cx| {
            let data = cx
                .background_executor()
                .spawn(async move {
                    if cfg!(test) {
                        return ImproveData::default();
                    }
                    let want = ccx_history::project_of(&folder);
                    let all: Vec<_> = ccx_history::LocalBackend::default_dir()
                        .map(|d| ccx_history::scan_dir(&d))
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|s| ccx_history::project_of(&s.env.id) == want)
                        .collect();
                    let ms_of = |t: std::time::SystemTime| t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
                    let times: Vec<u64> = all.iter().map(|s| ms_of(s.modified)).collect();
                    // And where each trial began: after it, that is where "before" ends.
                    let accepted: Vec<u64> = inbox.items.iter().filter(|p| ccx_history::project_of(&p.folder) == want).flat_map(|p| match p.status {
                        PStatus::Accepted { at_unix_ms, .. } => [Some(at_unix_ms), p.trial_since],
                        _ => [None, None],
                    }).flatten().collect();
                    // The trend's newest sessions (`scan_dir` lists newest first), and those around each accepted change.
                    let measured = targets::wanted(&times, &accepted);
                    let trying: Vec<u64> = inbox.trials(&folder).map(|p| p.id).collect();
                    let log = trial_log.filter(|_| !trying.is_empty()).map(|p| trial::Log::load(&p)).unwrap_or_default();
                    let in_trial: HashSet<&str> = log.sessions_of(&trying).collect();
                    let mut seen: Vec<Seen> = Vec::new();
                    let mut sessions: Vec<Point> = Vec::new();
                    let mut uses: Vec<Use> = Vec::new();
                    for (i, s) in all.iter().enumerate().filter(|(i, s)| *i < MODEL_SESSIONS || measured.contains(i) || in_trial.contains(s.id.as_str())) {
                        let (point, one, used) = score(&s.path, times[i]);
                        seen.push(one);
                        if i < TREND_SESSIONS {
                            sessions.push(point);
                        }
                        if i < MODEL_SESSIONS {
                            uses.push(used);
                        }
                    }
                    sessions.reverse();
                    let hits: HashMap<u64, Hits> = inbox.items.iter().filter(|p| ccx_history::project_of(&p.folder) == want).filter_map(|p| Some((p.id, targets::measure(p, &seen)?))).collect();
                    let trials: HashMap<u64, trial::Tally> = inbox.trials(&folder).filter_map(|p| Some((p.id, trial::measure(p, &log, &seen)?))).collect();
                    let root = RunRecord::default_root();
                    let runs = names
                        .into_iter()
                        .map(|n| {
                            let recs: Vec<RunRecord> = root
                                .as_deref()
                                .map(|r| RunRecord::list(r, &n).into_iter().filter(|x| ccx_history::project_of(&x.env) == want).take(RUNS_PER_WORKFLOW).collect())
                                .unwrap_or_default();
                            (n, RunStats::of(&recs))
                        })
                        .collect();
                    let spend = ccx_workflow::spend::SpendLog::default_path().map(|p| ccx_workflow::spend::SpendLog::load(&p)).unwrap_or_default();
                    // What each check of this folder did, and what it would have done to the trend's sessions.
                    let check_log = ccx_workflow::checks::default_log().map(|p| ccx_workflow::checks::load_log(&p)).unwrap_or_default();
                    let checked: Vec<&Proposal> = inbox.items.iter().filter(|p| ccx_history::project_of(&p.folder) == want && p.check.is_some() && (p.status == PStatus::Pending || p.in_use())).collect();
                    let replayed = if checked.is_empty() {
                        Vec::new()
                    } else {
                        let paths: Vec<PathBuf> = all.iter().take(TREND_SESSIONS).map(|s| s.path.clone()).collect();
                        ccx_workflow::checks::replay(&checked.iter().filter_map(|p| p.check.as_ref()).collect::<Vec<_>>(), &paths)
                    };
                    let checks: HashMap<u64, (Replay, Tally)> = checked.iter().zip(replayed).map(|(p, r)| (p.id, (r, ccx_workflow::checks::tally(&check_log, p.id)))).collect();
                    let after = |p: &Proposal| match &p.status {
                        PStatus::Accepted { at_unix_ms, .. } => friction_after_points(&sessions, *at_unix_ms),
                        _ => None,
                    };
                    let audit = ccx_workflow::audit::audit(&ccx_workflow::audit::AuditInput { inbox: &inbox, folder: Some(&want), spend: &spend, now_ms: ccx_workflow::spend::now_ms(), after: &after, hits: &|p| hits.get(&p.id).copied(), check_files: true, check_log: &check_log });
                    let claims = claims_log.map(|p| claims_of(ccx_workflow::claims::load(&p), |f| ccx_history::project_of(f) == want)).unwrap_or_default();
                    let models = ccx_workflow::models::rows(&uses, &ccx_workflow::claims::by_model(&claims, |_| true));
                    ImproveData { sessions, runs, audit: Some(audit), hits, trials, checks, claims, models, promotions: ccx_workflow::promote::candidates(&inbox) }
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.improve_ui.loading = false;
                t.file_retirements(&data.hits);
                t.improve_ui.data = Some(data);
                cx.notify();
            });
        })
        .detach();
    }

    /// Put a removal in the inbox for each accepted CLAUDE.md line that has had its chance and does nothing. Skipped
    /// while a retro runs, which saves the inbox itself; the next look at the view catches up.
    pub(super) fn file_retirements(&mut self, hits: &HashMap<u64, Hits>) {
        if !self.settings.retire_proposals || !self.improve.running.is_empty() {
            return;
        }
        let mut candidates: Vec<(u64, String)> = hits.iter().filter_map(|(id, h)| Some((*id, h.retire_reason()?))).collect();
        if candidates.is_empty() {
            return;
        }
        candidates.sort_by_key(|c| c.0);
        // Re-read first: another ccx window may have decided something.
        if let Some(path) = ccx_workflow::inbox::Inbox::default_path().filter(|_| !cfg!(test)) {
            self.improve.inbox = ccx_workflow::inbox::Inbox::load(&path);
        }
        if self.improve.inbox.propose_retirements(&candidates) > 0 {
            self.save_inbox();
        }
    }

    /// "Learnt in several projects": lines to take for every one of them.
    fn promotions_panel(&self, found: &[Candidate], cx: &mut Context<Self>) -> Option<Div> {
        let open: Vec<&Candidate> = found.iter().filter(|c| !c.signatures.iter().any(|s| self.improve.inbox.promoted.contains(s))).collect();
        if open.is_empty() {
            return None;
        }
        let full = self.settings.learned_lines.len() >= crate::settings::LEARNED_MAX;
        let mut p = panel("Learnt in several projects");
        for (i, c) in open.into_iter().take(SHOWN_PROMOTIONS).enumerate() {
            let from = c.folders.iter().filter_map(|f| Some(f.file_name()?.to_string_lossy().into_owned())).collect::<Vec<_>>().join(", ");
            let (take, leave) = (c.clone(), c.clone());
            p = p.child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(div().min_w_0().flex_1().flex().flex_col().child(div().w_full().min_w_0().line_clamp(3).child(c.text.clone())).child(div().text_xs().text_color(theme::dim()).child(format!("Proposed in {from}"))))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap_1()
                            .children((!full).then(|| {
                                ui::button(("imp-promote", i), "Use everywhere", Kind::Secondary)
                                    .tooltip(ui::tip("Add this line to the prompt of every new Claude session, in any folder. Listed and removable in Settings. CLAUDE.md files are not changed."))
                                    .on_click(cx.listener(move |t, _, _, cx| t.decide_promotion(&take, true, cx)))
                            }))
                            .child(ui::button(("imp-promote-no", i), "Dismiss", Kind::Ghost).on_click(cx.listener(move |t, _, _, cx| t.decide_promotion(&leave, false, cx)))),
                    ),
            );
        }
        let note = if full { "There are as many such lines as ccx sends; remove one in Settings to add another." } else { "Each line is sent with every request of every new session, so take the ones that are true anywhere." };
        Some(p.child(empty(note)))
    }

    /// Take a line for every project, or turn the offer down; either way it is not offered again.
    pub(super) fn decide_promotion(&mut self, c: &Candidate, take: bool, cx: &mut Context<Self>) {
        if take && self.settings.learned_lines.len() < crate::settings::LEARNED_MAX {
            let line = c.text.trim().chars().take(crate::settings::LEARNED_CHARS).collect::<String>();
            if !self.settings.learned_lines.contains(&line) {
                self.settings.learned_lines.push(line);
                self.settings.save();
            }
        }
        self.reload_inbox();
        self.improve.inbox.promoted.extend(c.signatures.iter().cloned());
        self.save_inbox();
        cx.notify();
    }

    fn improve_trend(&self, d: &ImproveData, accepted: &[&Proposal]) -> Div {
        let h = 90.0_f32;
        let max = d.sessions.iter().map(|p| p.friction + p.waste).max().unwrap_or(1).max(1) as f32;
        // Session index → the changes that start to count there.
        let mut marks: HashMap<usize, Vec<String>> = HashMap::new();
        for p in accepted {
            if let PStatus::Accepted { at_unix_ms, .. } = &p.status {
                if let Some(i) = first_after(&d.sessions, *at_unix_ms) {
                    marks.entry(i).or_default().push(p.text.lines().next().unwrap_or("").to_owned());
                }
            }
        }
        let n = d.sessions.len();
        let bars = d.sessions.iter().enumerate().map(|(i, p)| {
            let tip = format!(
                "friction {}  ·  waste {}\ncorrections/interrupts {}, denials {}, tool errors {}\nhuge outputs {}, repeated reads {}, filtered output fetched again {}\nclashes with other sessions {}",
                p.friction, p.waste, p.corrections, p.denials, p.tool_errors, p.big_outputs, p.rereads, p.recoveries, p.clashes
            );
            div()
                .id(("imp-bar", i))
                .flex_1()
                .min_w(px(3.))
                .h(px(h))
                .flex()
                .flex_col()
                .justify_end()
                .tooltip(ui::tip_owned(tip))
                .child(div().w_full().h(px(p.waste as f32 / max * h)).bg(theme::warn().opacity(0.8)))
                .child(div().w_full().h(px(p.friction as f32 / max * h)).bg(theme::danger().opacity(0.85)))
        });
        let markers = (0..n).map(|i| {
            let m = div().id(("imp-mark", i)).flex_1().min_w(px(3.)).h(px(12.)).flex().justify_center();
            match marks.get(&i) {
                Some(texts) => m.text_xs().text_color(theme::ok()).tooltip(ui::tip_owned(format!("Accepted: {}", texts.join("\n")))).child(ui::glyph("▲", 8., theme::ok())),
                None => m,
            }
        });
        panel("Friction and wasted context per session")
            .child(div().flex().flex_wrap().gap_3().text_xs().children([("Friction (corrections, denials, repeated failures)", theme::danger()), ("Waste (huge outputs, repeated reads, re-fetches)", theme::warn()), ("▲ change accepted", theme::ok())].map(|(t, c)| div().flex().items_center().gap_1().child(div().size(px(8.)).rounded(ui::radius(4.)).bg(c)).child(t))))
            .child(div().w_full().h(px(h)).flex().items_end().gap(px(if n > 30 { 1. } else { 3. })).border_b_1().border_color(theme::border()).children(bars))
            .child(div().w_full().flex().gap(px(if n > 30 { 1. } else { 3. })).children(markers))
            .child(div().flex().justify_between().text_xs().text_color(theme::dim()).child("older").child("newer"))
    }

    fn improve_workflows(&self, d: &ImproveData, cx: &mut Context<Self>) -> Div {
        let mut p = panel("Workflows in this folder");
        if self.improve_ui.loading && self.improve_ui.data.is_none() {
            return p.child(ui::skeleton_lines(&[0.45, 0.7, 0.35, 0.6]));
        }
        if d.runs.is_empty() {
            return p.child(empty("No workflows here."));
        }
        for (i, (name, st)) in d.runs.iter().enumerate() {
            let n = name.clone();
            let stats = if st.runs == 0 {
                "never run".to_owned()
            } else {
                format!("{} run{} · {}% done · {:.1} turns{}{}", st.runs, if st.runs == 1 { "" } else { "s" }, st.completed * 100 / st.runs, st.mean_turns, dollars(st.cost_usd, 2).map(|c| format!(" · {c}")).unwrap_or_default(), if st.check_failed > 0 { format!(" · stuck {}×", st.check_failed) } else { String::new() })
            };
            p = p.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(name.clone()))).child(div().text_xs().text_color(if st.check_failed > 0 { theme::warn() } else { theme::dim() }).child(stats)))
                    .child(ui::button(("imp-wf-run", i), "Run", Kind::Ghost).on_click(cx.listener(move |t, _, _, cx| t.start_workflow(&n, cx)))),
            );
        }
        p.child(empty("Runs that end stuck leave a note and show up in the next run's prompt ({{past_runs}})."))
    }

    /// The loop checking itself: what it has achieved and cost, and where it is drifting or doing harm.
    fn improve_audit(&self, d: &ImproveData) -> Div {
        use ccx_workflow::audit::Severity;
        let mut p = panel("Audit of the loop itself");
        let Some(a) = &d.audit else {
            return p.child(if self.improve_ui.loading { ui::skeleton_lines(&[0.6, 0.4]).into_any_element() } else { empty("Not run yet.").into_any_element() });
        };
        let s = &a.stats;
        let helped = if s.helped + s.flat + s.hurt > 0 { format!(" · {} helped, {} flat, {} worse", s.helped, s.flat, s.hurt) } else { String::new() };
        p = p.child(div().text_xs().text_color(theme::dim()).child(format!("{} proposals: {} accepted, {} rejected, {} reverted, {} waiting{helped} · ${:.2} spent in 5 weeks", s.proposals, s.accepted, s.rejected, s.reverted, s.pending, s.spent_usd)));
        for f in a.findings.iter().take(SHOWN_FINDINGS) {
            let (mark, color) = match f.severity {
                Severity::Warn => ("!", theme::warn()),
                Severity::Info => ("i", theme::dim()),
                Severity::Good => ("✓", theme::ok()),
            };
            p = p.child(div().flex().items_start().gap_2().text_xs().child(div().w(px(10.)).flex_none().text_color(color).child(mark)).child(div().min_w_0().flex_1().child(f.text.clone())));
        }
        if a.findings.len() > SHOWN_FINDINGS {
            p = p.child(empty(&format!("{} more not shown.", a.findings.len() - SHOWN_FINDINGS)));
        }
        p.child(empty("Checked from your files and history only; no tokens. It re-reads each applied change, re-applies today's guardrails and compares friction before and after."))
    }

    pub(super) fn toggle_proposal_expanded(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.improve_ui.expanded.remove(&id) {
            self.improve_ui.expanded.insert(id);
        }
        cx.notify();
    }

    pub(super) fn improve_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.improve_ui.open {
            return None;
        }
        let items = &self.improve.inbox.items;
        let here = |p: &&Proposal| self.improve.is_here(&p.folder, &self.cwd);
        let (trying, pending): (Vec<&Proposal>, Vec<&Proposal>) = items.iter().filter(here).filter(|p| p.status == PStatus::Pending).partition(|p| p.on_trial());
        let mut accepted: Vec<&Proposal> = items.iter().filter(here).filter(|p| p.in_use()).collect();
        accepted.sort_by_key(|p| std::cmp::Reverse(p.created_unix_ms));
        let mut dropped: Vec<&Proposal> = items.iter().filter(here).filter(|p| matches!(p.status, PStatus::Rejected { .. } | PStatus::Reverted { .. })).collect();
        dropped.sort_by_key(|p| std::cmp::Reverse(p.created_unix_ms));
        let elsewhere = items.iter().filter(|p| p.status == PStatus::Pending && !self.improve.is_here(&p.folder, &self.cwd)).count();

        let data = self.improve_ui.data.clone().unwrap_or_default();
        let f = data.mean(|p| p.friction);
        let w = data.mean(|p| p.waste);
        let fmt = |v: Option<f32>| v.map_or("n/a".to_owned(), |v| format!("{v:.1}"));
        let tiles = div().flex().flex_wrap().gap_3().children([
            tile("Friction / session", fmt(f), Some(format!("last {} sessions", data.sessions.len().min(AVERAGED))), f.filter(|v| *v >= 2.0).map(|_| theme::danger())),
            tile("Wasted context / session", fmt(w), Some("huge outputs, repeated reads, re-fetches".into()), w.filter(|v| *v >= 2.0).map(|_| theme::warn())),
            tile("To review", pending.len().to_string(), (elsewhere > 0).then(|| format!("{elsewhere} in other folders")), (!pending.is_empty()).then(theme::warn)),
            tile("In use", accepted.len().to_string(), Some("accepted changes".into()), None),
            {
                let w = data.audit.as_ref().map(|a| a.warnings());
                tile("Audit warnings", w.map_or("n/a".to_owned(), |w| w.to_string()), Some("the loop checking itself".into()), w.filter(|w| *w > 0).map(|_| theme::warn()))
            },
        ]).children((!trying.is_empty()).then(|| tile("On trial", trying.len().to_string(), Some("not in CLAUDE.md yet".into()), None))).children(self.escapes_tile());

        let trend: Div = if self.improve_ui.loading && data.sessions.is_empty() {
            let bars = (0..30).map(|i| div().flex_1().child(ui::skeleton(i).w_full().h(px(18. + ((i * 29) % 19) as f32 * 4.))));
            panel("Friction and wasted context per session")
                .child(ui::loading("Reading this folder's sessions").text_xs())
                .child(div().w_full().h(px(90.)).flex().items_end().gap(px(3.)).border_b_1().border_color(theme::border()).children(bars))
        } else if data.sessions.is_empty() {
            panel("Friction and wasted context per session").child(empty("No saved sessions for this folder yet."))
        } else {
            self.improve_trend(&data, &accepted)
        };

        let mut review = panel("Waiting for review");
        if self.improve.running.is_empty() && pending.is_empty() {
            review = review.child(empty("Nothing waiting. Run a retro from a session's menu (⋯ → Run retro); sessions with corrections, denials, repeated failures, huge outputs, repeated reads, filtered output fetched again or clashes with other sessions are worth one."));
        }
        if !self.improve.running.is_empty() {
            review = review.child(empty("A retro is running…"));
        }
        for p in &pending {
            review = review.child(self.proposal_card(p, cx));
        }
        let can_retro = self.current_session_id().is_some_and(|id| !self.improve.is_running(&id)) && !self.busy();
        let auto_on = self.auto_retro_enabled(&self.cwd);
        review = review.child(
            div().flex().items_center().gap_2().child(ui::button("imp-auto", if auto_on { "Automatic retros: on for this folder" } else { "Automatic retros: off" }, if auto_on { Kind::Primary } else { Kind::Ghost })
                .tooltip(ui::tip_owned(format!("When a session in this folder ends with corrections, denials, repeated failures or wasted context, run one short {} retro (at most one an hour) and put the proposals here. Nothing is applied without you.", self.settings.retro_agent.name())))
                .on_click(cx.listener(|t, _, _, cx| {
                    let cwd = t.cwd.clone();
                    t.toggle_auto_retro(&cwd);
                    cx.notify();
                }))),
        );
        let cap = self.settings.retro_weekly_cap_usd;
        let spent = self.retro_week_spent();
        let cap_label = |c: f64| if c > 0.0 { format!("${c:.0}") } else { "Off".to_owned() };
        let cap_options = super::improve::CAP_CHOICES.iter().map(|c| DropOpt::new(cap_label(*c), None, (*c - cap).abs() < 1e-9)).collect();
        let cap_drop = self.dropdown("imp-cap", cap_label(cap), cap_options, cx, |t, i, cx| {
            t.settings.retro_weekly_cap_usd = super::improve::CAP_CHOICES[i];
            t.settings.save();
            cx.notify();
        });
        review = review.child(div().flex().items_start().gap_2().child(
            div().id("imp-cap-label").py_1().text_color(theme::dim()).child("Weekly spend cap").tooltip(ui::tip("The most retros, skill evals and commit checks may cost in any 7 days. A run that could go past it does not start.")),
        ).child(cap_drop).child(div().text_xs().text_color(if cap > 0.0 && spent >= cap { theme::warn() } else { theme::dim() }).child(format!("${spent:.2} used in the last 7 days"))));
        // Which account retros and evals run on: index 0 = the active one, then the stored accounts in cswap's order.
        let agent_opts = ccx_session::Agent::ALL.iter().map(|a| DropOpt::new(a.name().to_owned(), Some(a.product()), self.settings.retro_agent == *a)).collect();
        let agent_drop = self.dropdown("imp-agent", self.settings.retro_agent.name().to_owned(), agent_opts, cx, |t, i, cx| {
            if let Some(a) = ccx_session::Agent::ALL.get(i) {
                t.settings.retro_agent = *a;
                t.settings.save();
            }
            cx.notify();
        });
        review = review.child(div().flex().items_start().gap_2().child(
            div().id("imp-agent-label").py_1().text_color(theme::dim()).child("Run retros with").tooltip(ui::tip("The agent that reviews a session's friction. ChatGPT runs `codex exec` read-only on your ChatGPT login: no weekly cap applies and no cost is shown. Set `retro_codex_model` in settings.json if Codex's default model is rejected by your plan.")),
        ).child(agent_drop));
        if self.settings.retro_agent == ccx_session::Agent::Claude {
            let chosen = self.settings.retro_model.clone();
            let label = super::improve::RETRO_MODELS.iter().find(|m| m.0 == chosen).map_or_else(|| chosen.clone(), |m| m.1.to_owned());
            let opts = super::improve::RETRO_MODELS.iter().map(|m| DropOpt::new(m.1.to_owned(), None, m.0 == chosen)).collect();
            let model_drop = self.dropdown("imp-model", label, opts, cx, |t, i, cx| {
                if let Some(m) = super::improve::RETRO_MODELS.get(i) {
                    t.settings.retro_model = m.0.to_owned();
                    t.settings.save();
                }
                cx.notify();
            });
            review = review.child(div().flex().items_start().gap_2().child(
                div().id("imp-model-label").py_1().text_color(theme::dim()).child("Retro model").tooltip(ui::tip("The model that reviews your sessions and writes the proposals. A better model finds better changes than the one that did the work. Sonnet costs about $0.10 a retro; larger models cost more, capped at $1.00.")),
            ).child(model_drop).child(div().text_xs().text_color(theme::dim()).child(format!("≤${:.2} a run", self.retro_budget()))));
        }
        let accts = self.accounts.choices();
        if accts.len() > 1 && self.settings.retro_agent == ccx_session::Agent::Claude {
            let chosen = self.settings.retro_account.filter(|n| accts.iter().any(|a| a.0 == *n));
            let label = |n: Option<u32>| n.and_then(|n| accts.iter().find(|a| a.0 == n)).map_or("Active account".to_owned(), |a| format!("#{} {}", a.0, a.1));
            let mut opts = vec![DropOpt::new("Active account".to_owned(), None, chosen.is_none())];
            opts.extend(accts.iter().map(|a| DropOpt::new(format!("#{} {}", a.0, a.1), None, chosen == Some(a.0))));
            let acct_drop = self.dropdown("imp-account", label(chosen), opts, cx, |t, i, cx| {
                t.settings.retro_account = i.checked_sub(1).and_then(|i| t.accounts.choices().get(i).map(|a| a.0));
                t.settings.save();
                cx.notify();
            });
            review = review.child(div().flex().items_start().gap_2().child(
                div().id("imp-account-label").py_1().text_color(theme::dim()).child("Run on account").tooltip(ui::tip("Retros and skill evals run through `cswap run` on this account, so they draw from its plan limits instead of the active account's. The active account and your sessions stay as they are. If the account is gone or cswap is missing, the active account runs them.")),
            ).child(acct_drop));
        }
        review = review.child(div().flex().child(
            ui::button("imp-retro", "Run retro on this session", if can_retro { Kind::Secondary } else { Kind::Ghost }).tooltip(ui::tip_owned(format!("One short {} run over this session's friction.", self.settings.retro_agent.name()) + " Nothing is applied until you accept it.")).on_click(cx.listener(move |t, _, _, cx| {
                if let Some(id) = t.current_session_id().filter(|id| !t.improve.is_running(id)).filter(|_| !t.busy()) {
                    t.run_retro(id, cx);
                }
            })),
        ));

        let trials = (!trying.is_empty()).then(|| {
            let p = panel("On trial").child(empty("Given to every other new Claude session in this folder. Each stays out of CLAUDE.md until you add it."));
            trying.iter().fold(p, |d, t| d.child(self.proposal_card(t, cx)))
        });

        let mut in_use = panel("In use");
        if accepted.is_empty() {
            in_use = in_use.child(empty("Accepted proposals appear here with the friction before and after, and a Revert."));
        }
        for p in &accepted {
            in_use = in_use.child(self.accepted_row(p, cx));
        }

        let mut rejected = panel("Rejected and reverted");
        if dropped.is_empty() {
            rejected = rejected.child(empty("Nothing yet. What you reject is passed to later retros so it is not proposed again."));
        }
        for p in dropped.iter().take(SHOWN_REJECTED) {
            let id = p.id;
            let open = self.improve_ui.expanded.contains(&id);
            let how = match &p.status {
                PStatus::Rejected { reason } if !reason.is_empty() => format!("rejected: {reason}"),
                PStatus::Rejected { .. } => "rejected".to_owned(),
                _ => "accepted, then reverted".to_owned(),
            };
            let head = div()
                .id(("imp-drop", id as usize))
                .cursor_pointer()
                .min_w_0()
                .flex()
                .items_start()
                .gap_1()
                .on_click(cx.listener(move |t, _, _, cx| t.toggle_proposal_expanded(id, cx)))
                .child(div().flex_none().h(rems(1.25)).flex().items_center().child(ui::glyph(if open { "▾" } else { "▸" }, 10., theme::dim())))
                .child(div().min_w_0().flex_1().flex().flex_col().child(proposal_title(p, open)).child(proposal_meta(format!("{}, {how}", label_of(p)), open)).children(show_more(is_cut(&p.text) || is_cut(&how), open)));
            rejected = rejected.child(div().flex().flex_col().gap_1().child(head).when(open, |d| d.child(proposal_detail(p)).child(div().flex().ml_4().children(self.ccx_task_button(id, cx)))));
        }
        if dropped.len() > SHOWN_REJECTED {
            rejected = rejected.child(div().text_xs().text_color(theme::dim()).child(format!("{} older not shown.", dropped.len() - SHOWN_REJECTED)));
        }

        let about = div().text_sm().text_color(theme::dim()).child("Retros read your saved sessions for friction (corrections, denials, repeated failures) and wasted context (huge outputs, repeated reads, re-fetches), then propose small changes: a CLAUDE.md rule, a permission to allow, or a workflow. You review each one; accepted changes show whether friction fell afterwards and can be reverted, and rejected ones are fed to later retros so they are not proposed again. Click an accepted or rejected item to see its full text and evidence.");
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(about)
            .child(tiles)
            .child(trend)
            .children(models_panel(&data.models))
            .child(review)
            .children(trials)
            .children(self.failures_panel(cx))
            .children(self.promotions_panel(&data.promotions, cx))
            .children(self.escapes_panel(cx))
            .children(claims_panel(&data.claims))
            .child(div().flex().gap_4().items_start().child(div().flex_1().min_w_0().child(in_use)).child(div().flex_1().min_w_0().child(rejected)))
            .children(self.ccx_tasks_panel(cx))
            .child(self.improve_audit(&data))
            .child(self.improve_workflows(&data, cx));
        let folder = crate::no_folder::label(&self.cwd);
        let sessions = data.sessions.len();
        Some(
            div()
                .id("improve-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(theme::scrim())
                .on_click(cx.listener(|t, _, _, cx| t.toggle_improve(cx)))
                .child(ui::enter(
                    div()
                        .id("improve-card")
                        .w(px(860.))
                        .max_w_full()
                        .h(px(640.))
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .rounded(ui::radius(16.))
                        .overflow_hidden()
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(3))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .px_5()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::border())
                                .child(div().min_w_0().flex().items_center().gap_2().child(div().flex_none().text_lg().font_weight(FontWeight::SEMIBOLD).child("Self-improvement")).child(div().min_w_0().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(folder))))
                                .child(ui::icon_button("imp-close", "✕", false).on_click(cx.listener(|t, _, _, cx| t.toggle_improve(cx)))),
                        )
                        .child(div().id("improve-body").flex_1().min_h_0().overflow_y_scroll().p_5().child(body))
                        .child(div().px_5().py_2().border_t_1().border_color(theme::border()).text_xs().text_color(theme::dim()).child(format!("{} saved sessions read. Local only; nothing changes until you accept it, and every accepted change can be reverted.", fmt_n(sessions as u64)))),
                    "improve-in",
                    160,
                    6.,
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_workflow::retro::{Draft, ProposalKind};
    use ccx_workflow::signals::SessionSignals;
    use core::prelude::v1::test;
    use gpui::TestAppContext;

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    /// The overlay opens from the card, lists this folder's pending proposals (a workflow among them) and the accepted
    /// ones, and closes again; the context card shrinks to a summary with a Review button.
    #[gpui::test]
    fn the_view_opens_with_proposals_and_closes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| {
            v.settings.context_open = true;
            let folder = v.cwd.clone();
            let d = |kind, text: &str| Draft { kind, text: text.into(), why: "w".into(), evidence: vec![] , skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            let wf = "name = \"fix-clippy\"
[[step]]
prompt = \"fix it\"
check = \"cargo clippy\"
";
            v.improve.inbox.add_from_retro(&folder, &SessionSignals::default(), &[], vec![d(ProposalKind::Workflow, wf), d(ProposalKind::Note, "Try plan mode first.")]);
            let note = v.improve.inbox.items[1].id;
            v.improve.inbox.accept(note, None, &std::env::temp_dir(), Some(3.0)).unwrap();
            assert!(!v.improve_ui.open);
            v.toggle_improve(cx);
            assert!(v.improve_ui.open);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v.improve_ui.data.is_some(), "loaded in the background");
            assert!(!v.improve_ui.loading);
            assert_eq!(v.improve.inbox.pending().count(), 1);
        });
        // With a traced bug, the panel draws it; "What would have caught it?" only asks on the first click.
        let commit = |at_s, subject: &str| ccx_workflow::escaped::Commit { hash: format!("{at_s:040}"), at_s, subject: subject.into() };
        let escape = ccx_workflow::escaped::Escape { fix: commit(7_200, "fix: a total"), origin: commit(100, "feat: totals"), lines: 1, files: vec!["a.rs".into()] };
        let mut weeks = [ccx_workflow::escaped::Week::default(); ccx_workflow::escaped::WEEKS];
        weeks[0] = ccx_workflow::escaped::Week { work: 4, fixed: 1 };
        view.update(cx, |v, cx| {
            v.improve_ui.escapes.found = Some((v.cwd.clone(), Some(ccx_workflow::escaped::Report { escapes: vec![escape.clone()], weeks, fixes: 1 })));
            v.run_escape_retro(escape.clone(), cx);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.improve.running.is_empty(), "nothing runs before the second click"));
        // A recurring failure is drawn the same way, and also only asks on the first click.
        let example = ccx_workflow::signals::Evidence { kind: ccx_workflow::signals::Kind::ToolError, excerpt: "Exit code 1".into(), context: "Bash cargo nxtest".into() };
        let failure = ccx_workflow::failures::Failure { key: "fail|cargo nxtest|".into(), kind: example.kind, sessions: 3, scanned: 40, hit_by: Default::default(), hit_ms: vec![], broken_rule: Some("Use nextest.".into()), examples: vec![example] };
        view.update(cx, |v, cx| {
            v.improve_ui.failures.found = Some((v.cwd.clone(), vec![failure.clone()]));
            v.run_failure_retro(failure.clone(), cx);
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.improve.running.is_empty(), "nothing runs before the second click"));
        // A check's card draws with what it does, and can be made to only warn before it is turned on.
        view.update(cx, |v, cx| {
            let p = v.improve.inbox.items.iter_mut().find(|p| p.status == PStatus::Pending).unwrap();
            p.check = Some(ccx_workflow::checks::Check { tool: "Bash".into(), pattern: "nxtest".into(), warn: false, whole: false });
            let id = p.id;
            v.set_check_warn(id, true, cx);
            assert!(v.improve.inbox.get(id).unwrap().check.as_ref().unwrap().warn);
        });
        cx.run_until_parked();
        // A line on trial is drawn in its own panel, and the card counts it apart from those waiting.
        view.update(cx, |v, cx| {
            let p = v.improve.inbox.items.iter_mut().find(|p| p.status == PStatus::Pending).unwrap();
            p.trial_since = Some(1);
            let counts = v.improve.counts(&v.cwd);
            assert_eq!((counts.pending, counts.on_trial), (0, 1));
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| v.toggle_improve(cx));
        view.read_with(cx, |v, _| assert!(!v.improve_ui.open));
    }


    /// An accepted note's session opens with the note in the message box, unsent, and the note waits until marked done.
    #[gpui::test]
    fn a_note_can_be_worked_on(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let id = view.update(cx, |v, _| {
            let d = Draft { kind: ProposalKind::Note, text: "Add a test harness.".into(), why: "w".into(), evidence: vec![], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            let folder = v.cwd.clone();
            v.improve.inbox.add_from_retro(&folder, &SessionSignals::default(), &[], vec![d]);
            let id = v.improve.inbox.items[0].id;
            v.improve.inbox.accept(id, None, &std::env::temp_dir(), None).unwrap();
            id
        });
        view.update_in(cx, |v, w, cx| v.start_note(id, w, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(v.composer.read(cx).text().contains("Add a test harness."));
            let p = v.improve.inbox.get(id).unwrap();
            assert_eq!(p.follow_up, Some(ccx_workflow::inbox::FollowUp::Started));
            assert!(p.needs_follow_up());
        });
    }

    /// Taking a line learnt in two projects adds it to the settings once; either answer stops the offer.
    #[gpui::test]
    fn a_line_two_projects_learnt_can_be_taken(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let found = ccx_workflow::promote::Candidate { text: "Pass test flags after `--`.".into(), signatures: vec!["fail|Bash|unexpected argument".into()], folders: vec!["/a".into(), "/b".into()] };
        view.update(cx, |v, cx| {
            v.settings.learned_lines.clear();
            v.improve_ui.open = true;
            v.improve_ui.data = Some(ImproveData { promotions: vec![found.clone()], ..Default::default() });
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.decide_promotion(&found, true, cx);
            v.decide_promotion(&found, true, cx);
            assert_eq!(v.settings.learned_lines, ["Pass test flags after `--`."]);
            assert!(v.improve.inbox.promoted.contains(&found.signatures[0]));
        });
    }

    /// A rule for something that never happened again, before or after is offered for removal; accepting it shortens the
    /// CLAUDE.md and takes the rule out of the list in use. With the setting off nothing is filed.
    #[gpui::test]
    fn a_quiet_rule_is_offered_for_removal(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, _| {
            let d = Draft { kind: ProposalKind::ClaudeMd, text: "Use rtk.".into(), why: "w".into(), evidence: vec![], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            v.improve.inbox.add_from_retro(dir.path(), &SessionSignals::default(), &[], vec![d]);
            let id = v.improve.inbox.items[0].id;
            v.improve.inbox.accept(id, None, &dir.path().join("bk"), None).unwrap();
            let hits = HashMap::from([(id, Hits { before_n: 10, after_n: 30, ..Hits::default() })]);
            v.settings.retire_proposals = false;
            v.file_retirements(&hits);
            assert_eq!(v.improve.inbox.pending().count(), 0);
            v.settings.retire_proposals = true;
            v.file_retirements(&hits);
            let removal = v.improve.inbox.pending().next().expect("filed").id;
            v.improve.inbox.accept(removal, None, &dir.path().join("bk"), None).unwrap();
            assert!(!v.improve.inbox.get(id).unwrap().in_use());
            assert!(!std::fs::read_to_string(dir.path().join("CLAUDE.md")).unwrap().contains("Use rtk."));
        });
    }

    /// Accepting a note commits it, so no session finds an edit nobody owns and a separate copy gets the line. A file
    /// that already had changes is left for its owner, and the setting turns it off.
    #[gpui::test]
    fn an_accepted_note_is_committed_alone(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let o = ccx_git::run(dir.path(), args).unwrap();
            assert!(o.ok, "git {args:?}: {}", o.stderr);
            o.stdout
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.path().join("CLAUDE.md"), "# Rules\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let accept = |cx: &mut gpui::VisualTestContext, text: &str| {
            view.update(cx, |v, cx| {
                let d = Draft { kind: ProposalKind::ClaudeMd, text: text.into(), why: "w".into(), evidence: vec![], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
                v.improve.inbox.add_from_retro(dir.path(), &SessionSignals::default(), &[], vec![d]);
                let id = v.improve.inbox.pending().next().unwrap().id;
                v.accept_proposal(id, cx);
                id
            })
        };
        let first = accept(cx, "Use rtk.");
        cx.run_until_parked();
        assert_eq!(git(&["status", "--porcelain"]), "");
        assert!(git(&["log", "-1", "--format=%B"]).starts_with("docs(retro): add a CLAUDE.md note from a session review\n\nUse rtk."));
        view.update(cx, |v, cx| v.revert_proposal(first, cx));
        cx.run_until_parked();
        assert_eq!(git(&["status", "--porcelain"]), "");
        assert!(git(&["log", "-1", "--format=%s"]).starts_with("docs(retro): take back an accepted change to CLAUDE.md"));
        // Someone's own change is in the file: nothing is committed.
        std::fs::write(dir.path().join("CLAUDE.md"), "# Rules\nmine\n").unwrap();
        accept(cx, "Run one test.");
        cx.run_until_parked();
        assert_eq!(git(&["rev-list", "--count", "HEAD"]).trim(), "3");
        git(&["checkout", "-q", "--", "CLAUDE.md"]);
        view.update(cx, |v, _| v.settings.commit_retro_changes = false);
        accept(cx, "Read less.");
        cx.run_until_parked();
        assert_eq!(git(&["status", "--porcelain"]), " M CLAUDE.md\n");
    }

    fn p(ms: u64, friction: u32, waste: u32) -> Point {
        Point { modified_ms: ms, friction, waste, corrections: 0, denials: 0, tool_errors: 0, big_outputs: 0, rereads: 0, clashes: 0, recoveries: 0 }
    }

    #[test]
    fn means_use_the_newest_sessions_and_markers_land_on_the_first_later_one() {
        let mut d = ImproveData::default();
        assert_eq!(d.mean(|p| p.friction), None);
        // Oldest first: 12 sessions, the two oldest are outside the averaged ten.
        for i in 0..12u64 {
            d.sessions.push(p(i * 100, if i < 2 { 50 } else { 2 }, 1));
        }
        assert_eq!(d.mean(|p| p.friction), Some(2.0));
        assert_eq!(d.mean(|p| p.waste), Some(1.0));
        assert_eq!(first_after(&d.sessions, 250), Some(3));
        assert_eq!(first_after(&d.sessions, 300), Some(3));
        assert_eq!(first_after(&d.sessions, 10_000), None);
    }

    #[test]
    fn only_this_folders_checks_and_what_became_of_them_are_kept() {
        use ccx_workflow::claims::{Event, What};
        let checked = |id, folder: &str| Event { id, folder: folder.into(), ..Default::default() };
        let log = vec![checked(1, "C:/here"), checked(2, "C:/other"), Event::about(What::Sent, 2, 5), Event::about(What::Dismissed, 1, 6)];
        let kept = claims_of(log, |f| f == std::path::Path::new("C:/here"));
        assert_eq!(kept.iter().map(|e| (e.id, e.what)).collect::<Vec<_>>(), [(1, What::Checked), (1, What::Dismissed)]);
        assert!(claims_panel(&[]).is_none());
        assert!(claims_panel(&kept).is_some());
    }

    #[test]
    fn a_model_with_few_sessions_says_so() {
        let row = ccx_workflow::models::Row { model: "claude-opus-5-6".into(), sessions: 2, pushbacks_per_10: 1.5, failed_per_100: 3.0, checked: 4, flagged: 1 };
        assert_eq!(model_line(&row), "2 sessions (too few to compare) · 1.5 corrections or interrupts per 10 messages · 3.0 failed calls per 100 · commit check flagged 1 of 4");
        assert!(models_panel(&[]).is_none());
    }

    #[test]
    fn friction_after_needs_three_later_sessions_and_matches_the_workflow_rule() {
        let s = [p(100, 9, 0), p(200, 4, 0), p(300, 2, 0), p(400, 0, 0)];
        assert_eq!(friction_after_points(&s, 100), Some((2.0, 3)), "strictly later than the accept time");
        assert_eq!(friction_after_points(&s, 200), None, "only two later sessions");
        assert_eq!(friction_after_points(&[], 0), None);
    }
}
