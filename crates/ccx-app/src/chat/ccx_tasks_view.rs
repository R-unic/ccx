//! Tasks for ccx itself in the app (`ccx_workflow::ccx_tasks`): the panel in the Self-improvement view, "ccx should do
//! this" on a rejected proposal, and the self-audit (`ccx_workflow::self_audit`). Only where ccx's source is here
//! to work on ([`crate::hot::workspace_root`]). A task is never started without the user, who sends the prompt.

use super::improve_view::{empty, is_cut, panel, show_more};
use super::*;
use ccx_workflow::ccx_tasks::{NewTask, Source, State, Task, Tasks};
use ccx_workflow::self_audit;

/// First self-audit, once startup is over, and the time between them.
const AUDIT_FIRST: Duration = Duration::from_secs(90);
const AUDIT_LOOK: Duration = Duration::from_secs(6 * 3600);

#[derive(Default)]
pub(super) struct CcxTasks {
    pub(super) tasks: Tasks,
    /// Tasks (by id) showing their reason and quotes.
    expanded: HashSet<u64>,
    auditing: bool,
}

/// Where the tasks are kept; `None` in tests, which must not touch the user's.
fn path() -> Option<PathBuf> {
    Tasks::default_path().filter(|_| !cfg!(test))
}

/// Where a retro files tasks for ccx: `None` without ccx's source, so it is not asked for any.
pub(super) fn retro_target() -> Option<PathBuf> {
    path().filter(|_| here())
}

/// Whether ccx's source is on this machine, so a task can be worked on.
fn here() -> bool {
    static HERE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HERE.get_or_init(|| cfg!(test) || crate::hot::workspace_root().is_some())
}

fn source_label(s: Source) -> &'static str {
    match s {
        Source::Retro => "From a retro",
        Source::Rejected => "From a rejected proposal",
        Source::Audit => "From ccx's own records",
    }
}

/// "today", "1 day ago", "12 days ago".
fn days_ago(at_ms: u64) -> String {
    match ccx_workflow::spend::now_ms().saturating_sub(at_ms) / 86_400_000 {
        0 => "today".into(),
        1 => "1 day ago".into(),
        n => format!("{n} days ago"),
    }
}

impl CcxTasks {
    pub(super) fn load() -> CcxTasks {
        let mut t = CcxTasks::default();
        t.reload();
        t
    }

    /// How many wait, for the card in the context panel.
    pub(super) fn waiting(&self) -> usize {
        if here() { self.tasks.open().count() } else { 0 }
    }

    /// Read the file again: a retro or another ccx window may have changed it.
    pub(super) fn reload(&mut self) {
        if let Some(p) = path() {
            self.tasks = Tasks::load(&p);
        }
    }

    fn save(&self) {
        if let Some(Err(e)) = path().map(|p| self.tasks.save(&p)) {
            ccx_log::error!("could not save the tasks for ccx: {e}");
        }
    }

    /// Change the tasks as they are on disk now, and save them.
    fn change<R>(&mut self, f: impl FnOnce(&mut Tasks) -> R) -> R {
        self.reload();
        let r = f(&mut self.tasks);
        self.save();
        r
    }
}

impl ChatView {
    /// Check ccx's own records now and then: the log, measurements and guard records each time (cheap), and once a week
    /// also what each saver did in the saved sessions. Off with `self_audit`, without ccx's source, and with the mock.
    pub(super) fn watch_self_audit(&self, cx: &mut Context<Self>) {
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        if cfg!(test) || mock || !here() {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AUDIT_FIRST).await;
            loop {
                let r = this.update(cx, |this, cx| {
                    this.ccx_tasks.reload();
                    let last = this.ccx_tasks.tasks.audited_unix_ms;
                    if this.settings.self_audit {
                        let full = ccx_workflow::spend::now_ms().saturating_sub(last) >= self_audit::EVERY_MS;
                        this.run_self_audit(false, full, cx);
                    }
                });
                if r.is_err() {
                    break;
                }
                cx.background_executor().timer(AUDIT_LOOK).await;
            }
        })
        .detach();
    }

    /// Check ccx's own records off the UI thread and file what is unusual. `asked`: the user pressed the button, so say
    /// so when nothing was found. `full`: read the saved sessions too, which takes most of a minute.
    fn run_self_audit(&mut self, asked: bool, full: bool, cx: &mut Context<Self>) {
        if self.ccx_tasks.auditing {
            return;
        }
        let (Some(logs), Some(guard)) = (ccx_log::default_dir(), crate::guard::Store::default_dir()) else { return };
        self.ccx_tasks.auditing = true;
        cx.notify();
        let sessions = ccx_history::LocalBackend::default_dir();
        self.ccx_tasks.reload();
        let keys: Vec<String> = self.ccx_tasks.tasks.open().filter(|t| t.source == Source::Audit).map(|t| t.key.clone()).collect();
        cx.spawn(async move |this, cx| {
            let now = ccx_workflow::spend::now_ms();
            let (found, logged) = cx
                .background_executor()
                .spawn(async move {
                    if cfg!(test) {
                        return Default::default();
                    }
                    let (mut found, mut logged) = self_audit::check_files(&logs, &guard, &keys, now);
                    // And whether each saver still pays, from the sessions themselves.
                    if let Some(tallies) = sessions.filter(|_| full).map(|d| ccx_workflow::earned::tally_files(&d, now)) {
                        found.extend(tallies.findings());
                        logged.extend(tallies.last_undone(&keys));
                    }
                    (found, logged)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.ccx_tasks.auditing = false;
                let added = this.ccx_tasks.change(|t| {
                    let last_full = t.audited_unix_ms;
                    let added = t.file_findings(found, now);
                    t.saw(&logged);
                    if !full {
                        t.audited_unix_ms = last_full; // the weekly part is still as due as it was
                    }
                    added
                });
                ccx_log::info!("self-audit: {added} new task(s) for ccx");
                match added {
                    0 if asked => this.toast(Notice::Info("Nothing new in ccx's own records.".into())),
                    0 => {}
                    n => this.toast(Notice::Info(format!("ccx's check of its own records found {n} new thing{} to look at: Self-improvement view, Tasks for ccx.", if n == 1 { "" } else { "s" }))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Make a rejected proposal a task for ccx, with its evidence. Rejects it first when it is still waiting.
    pub(super) fn proposal_to_ccx_task(&mut self, id: u64, reason: String, cx: &mut Context<Self>) {
        let Some(p) = self.improve.inbox.get(id).cloned() else { return };
        if p.status == ccx_workflow::inbox::Status::Pending {
            let said = if reason.trim().is_empty() { "should be a ccx feature".to_owned() } else { reason.clone() };
            self.reject_proposal(id, said, cx);
        }
        let added = self.ccx_tasks.change(|t| t.file(NewTask::from_rejected(&p, &reason)));
        self.toast(Notice::Info(if added { "Added to Tasks for ccx.".into() } else { "Tasks for ccx already has this.".into() }));
        cx.notify();
    }

    /// The button that does it, on a proposal being rejected and on rejected ones.
    pub(super) fn ccx_task_button(&self, id: u64, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        here().then(|| {
            ui::button(("imp-ccx", id as usize), "ccx should do this", Kind::Ghost)
                .tooltip(ui::tip("Reject it and add it, with its evidence, to Tasks for ccx in this view"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let reason = this.rejection_text(id, cx);
                    this.proposal_to_ccx_task(id, reason, cx);
                }))
        })
    }

    /// Open a new session in ccx's checkout with the task in the message box. Nothing is sent.
    fn start_ccx_task(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.ccx_tasks.tasks.get(id).map(Task::prompt) else { return };
        let Some(root) = (if cfg!(test) { Some(self.cwd.clone()) } else { crate::hot::workspace_root() }) else {
            return self.toast(Notice::Error("ccx's source was not found, so there is no folder to work on this in.".into()));
        };
        if self.improve_ui.open {
            self.toggle_improve(cx);
        }
        self.new_session(root, cx);
        self.composer.update(cx, |c, cx| c.set_text(&prompt, cx));
        w.focus(&self.composer.focus_handle(cx));
        self.ccx_tasks.change(|t| t.set_state(id, State::Started));
        cx.notify();
    }

    fn end_ccx_task(&mut self, id: u64, state: State, cx: &mut Context<Self>) {
        self.ccx_tasks.change(|t| t.set_state(id, state));
        cx.notify();
    }

    fn ccx_task_row(&self, t: &Task, cx: &mut Context<Self>) -> Div {
        let id = t.id;
        let open = self.ccx_tasks.expanded.contains(&id);
        let started = t.state == State::Started;
        let meta = format!("{}, {}{}", source_label(t.source), days_ago(t.created_unix_ms), if started { ", session opened" } else { "" });
        let quiet = t.quiet_days(self.ccx_tasks.tasks.audited_unix_ms);
        let title = div().w_full().min_w_0();
        let head = div()
            .id(("ccx-task", id as usize))
            .cursor_pointer()
            .min_w_0()
            .flex()
            .items_start()
            .gap_1()
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.ccx_tasks.expanded.remove(&id) {
                    this.ccx_tasks.expanded.insert(id);
                }
                cx.notify();
            }))
            .child(div().flex_none().h(rems(1.25)).flex().items_center().child(ui::glyph(if open { "▾" } else { "▸" }, 10., theme::dim())))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(if open { title.child(t.text.clone()) } else { title.line_clamp(2).child(t.text.clone()) })
                    .child(div().text_xs().text_color(theme::dim()).child(meta))
                    .children(quiet.map(|n| div().text_xs().text_color(theme::accent()).child(format!("Not seen for {n} days at the last check: it may be fixed."))))
                    .children(show_more(is_cut(&t.text), open)),
            );
        let detail = || {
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
                .child(t.why.clone())
                .children(t.evidence.iter().map(|e| div().text_color(theme::dim()).child(format!("“{e}”"))))
        };
        let buttons = div()
            .flex()
            .gap_2()
            .ml_4()
            .child(
                ui::button(("ccx-task-start", id as usize), if started { "Open another session" } else { "Start a session" }, Kind::Secondary)
                    .tooltip(ui::tip("Opens a new session in ccx's source folder with this task in the message box. Nothing is sent until you send it."))
                    .on_click(cx.listener(move |this, _, w, cx| this.start_ccx_task(id, w, cx))),
            )
            .child(ui::button(("ccx-task-done", id as usize), "Done", Kind::Ghost).tooltip(ui::tip("Filed again only if it comes back")).on_click(cx.listener(move |this, _, _, cx| this.end_ccx_task(id, State::Done, cx))))
            .child(ui::button(("ccx-task-drop", id as usize), "Dismiss", Kind::Ghost).tooltip(ui::tip("Not worth doing: never filed again")).on_click(cx.listener(move |this, _, _, cx| this.end_ccx_task(id, State::Dismissed, cx))));
        div().flex().flex_col().gap_1().child(head).when(open, |d| d.child(detail())).child(buttons)
    }

    /// The panel in the Self-improvement view. The tasks are about ccx, so they show whatever folder is open.
    pub(super) fn ccx_tasks_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !here() {
            return None;
        }
        let t = &self.ccx_tasks;
        let mut p = panel("Tasks for ccx");
        let mut open: Vec<&Task> = t.tasks.open().collect();
        open.sort_by_key(|t| std::cmp::Reverse(t.created_unix_ms));
        if open.is_empty() {
            p = p.child(empty("Nothing to do. What a retro, a rejected proposal or the check of ccx's own records says ccx should handle itself is listed here, whatever folder it came from."));
        }
        for t in open {
            p = p.child(self.ccx_task_row(t, cx));
        }
        let last = match (t.auditing, t.tasks.audited_unix_ms) {
            (true, _) => "Checking ccx's own records…".to_owned(),
            (_, 0) => "ccx's own records were not checked yet.".to_owned(),
            (_, at) => format!("The last full check of ccx's own records was {}.", days_ago(at)),
        };
        Some(p.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    ui::button("ccx-audit", "Check now", Kind::Ghost)
                        .tooltip(ui::tip("Looks through the last 7 days of ccx's log, guard records and measurements: warnings that are new or keep coming back, separate copies that were not merged, guards that refuse more or got slow, freezes, restart loops, errors shown and slow starts. Local, no tokens."))
                        .on_click(cx.listener(|this, _, _, cx| this.run_self_audit(true, true, cx))),
                )
                .child(empty(&last)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_workflow::inbox::Status;
    use ccx_workflow::retro::{Draft, ProposalKind};
    use ccx_workflow::signals::{Evidence, Kind as Signal, SessionSignals};
    use core::prelude::v1::test;
    use gpui::TestAppContext;

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    /// "ccx should do this" while rejecting: the proposal is rejected with what was typed, and the task has its text and
    /// evidence. Starting it opens a session with the prompt in the box and sends nothing.
    #[gpui::test]
    fn a_rejected_proposal_becomes_a_task_and_then_a_draft(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let id = view.update(cx, |v, cx| {
            let folder = v.cwd.clone();
            let mut s = SessionSignals { session_id: "s1".into(), ..Default::default() };
            s.evidence.push(Evidence { kind: Signal::ToolError, excerpt: "grep: src: Is a directory".into(), context: "Bash rtk grep x src".into() });
            let d = Draft { kind: ProposalKind::ClaudeMd, text: "`rtk grep` over a folder needs `-r`.".into(), why: "It failed twice.".into(), evidence: vec![1], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
            v.improve.inbox.add_from_retro(&folder, &s, &[], vec![d]);
            let id = v.improve.inbox.items[0].id;
            v.improve_ui.open = true;
            v.proposal_to_ccx_task(id, "rtk's quirk".into(), cx);
            id
        });
        cx.run_until_parked();
        view.update_in(cx, |v, w, cx| {
            // The card in the context panel leads to them, also when no proposal waits.
            assert_eq!(v.ccx_tasks.waiting(), 1);
            assert_eq!(v.improve.inbox.get(id).unwrap().status, Status::Rejected { reason: "rtk's quirk".into() });
            let t = v.ccx_tasks.tasks.items[0].clone();
            assert_eq!((t.source, t.why.as_str(), t.evidence[0].as_str()), (Source::Rejected, "It failed twice. Rejected with: rtk's quirk", "grep: src: Is a directory"));
            // The same one again, now from the list of rejected ones, adds nothing.
            v.proposal_to_ccx_task(id, String::new(), cx);
            assert_eq!(v.ccx_tasks.tasks.items.len(), 1);
            v.start_ccx_task(t.id, w, cx);
            assert!(!v.improve_ui.open);
            assert!(v.composer.read(cx).text().starts_with("Task for ccx, from a proposed CLAUDE.md change"));
            assert_eq!((v.transcript.items.iter().filter(|i| matches!(i, Item::User { .. })).count(), v.ccx_tasks.tasks.items[0].state), (0, State::Started));
            v.end_ccx_task(t.id, State::Done, cx);
            assert_eq!(v.ccx_tasks.tasks.open().count(), 0);
        });
    }
}
