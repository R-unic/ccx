//! W1 message queue and W2 drafts (`docs/design/automation.md`).
//!
//! * Enter while a turn runs queues the message. When the turn ends the next one is sent, but only after a clean
//!   `success` result: an error, an interrupt, a usage limit or a pending permission **pauses** the queue instead, so a
//!   failed turn is never followed by an automatic send. A turn that only wrapped up past a limit pauses it too.
//! * Unsent composer text, attached files and the queue are kept per session in `%APPDATA%\ccx\drafts.json`
//!   (`ccx_history::Drafts`), keyed by session id, or `new:<folder>` before a session exists. Pasted images are never
//!   written to disk.

use super::*;
use super::accounts::{countdown, epoch};
use ccx_history::{Draft, QueuedDraft};

/// One message waiting for the current turn to end.
#[derive(Clone)]
pub(super) struct Queued {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

/// Per-session queue state (swapped with the rest of `LiveSession`).
#[derive(Default)]
pub(super) struct Outbox {
    pub items: Vec<Queued>,
    /// Why the queue is not sending (shown on its banner with Resume).
    pub paused: Option<&'static str>,
    /// Outcome of the turn in flight, from its `result` event: `Some(true)` = success.
    pub result_ok: Option<bool>,
    /// A turn ended since the last check.
    pub ended: bool,
    /// "Send now" interrupted the turn: send the first item even though the turn ends as interrupted.
    pub force: bool,
    /// The saved queue has been loaded into this session once (it is not loaded again on later switches).
    pub restored: bool,
    /// X8.2 "Queue until reset": the queue is held until this Unix time (the usage window's reset plus a short grace).
    /// The user chose it for one message; it is not an automatic resend.
    pub hold_until: Option<u64>,
    /// V3.1: `prewarm` has looked at this session once (it never retries on its own).
    pub prewarm_seen: bool,
    /// `prewarm` handed a Codex hook-trust lookup to a worker and retries when it ends.
    pub trust_wait: bool,
    /// A message is being written here, so its process may start ahead of it (`start_while_writing`).
    pub writing: bool,
    /// That start was tried for the session as it is set up now (`stop_session` allows another).
    pub early_tried: bool,
    /// When it was last checked whether a process started now would begin from something newer.
    pub early_checked: Option<Instant>,
    /// Auto-merge has asked Claude to resolve the current conflict (cleared by the next merge that works).
    pub merge_conflict_sent: bool,
    /// Why the last auto-merge was skipped, so the same notice is not repeated after every turn.
    pub merge_skip: Option<String>,
    /// A merge waiting for the user's answer (`confirm_auto_merge`): branch, base, commit count.
    pub merge_ask: Option<(String, String, usize)>,
    /// Tells apart the drafts of several sessions in one folder that have no session id yet (see `draft_key_for`).
    pub new_slot: u32,
    /// The row Alt+Up/Down moves (set by a click, a drag or a move; the newest row when `None`).
    pub sel: Option<usize>,
}

/// Drag payload for reordering a queue row.
#[derive(Clone)]
struct QueueDrag(usize);

/// The ghost shown under the pointer while a queue row is dragged.
struct QueueGhost(String);

impl Render for QueueGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().rounded_md().bg(theme::panel()).border_1().border_color(theme::accent()).text_sm().max_w(px(360.)).truncate().child(self.0.clone())
    }
}

/// The id a session's draft is filed under. None until something was sent or resumed: a pre-warmed process reports an
/// id before then, and the key must not change under the text already typed.
fn draft_id(id: Option<String>, turns: u64, resumed: bool) -> Option<String> {
    id.filter(|_| turns > 0 || resumed)
}

/// Drafts key of a session: its [`draft_id`], else `new:<folder>`, with `#n` for the second and later unsent session
/// there.
fn draft_key_for(id: Option<String>, cwd: &std::path::Path, new_slot: u32) -> String {
    id.unwrap_or_else(|| {
        let key = ccx_history::new_session_key(cwd);
        if new_slot == 0 {
            key
        } else {
            format!("{key}#{new_slot}")
        }
    })
}

/// Seconds between the last change and writing `drafts.json`.
const FLUSH_AFTER: Duration = Duration::from_secs(1);

fn paths_of(a: &[Attachment]) -> (Vec<PathBuf>, usize) {
    let files = a.iter().filter_map(|a| if let Attachment::Path(p) = a { Some(p.clone()) } else { None }).collect();
    let pasted = a.iter().filter(|a| matches!(a, Attachment::Pasted { .. })).count();
    (files, pasted)
}

fn to_draft(q: &Queued) -> QueuedDraft {
    let (files, lost_images) = paths_of(&q.attachments);
    QueuedDraft { text: q.text.clone(), files, lost_images }
}

/// The queue's pause after a wrap-up. Continuing after the limit lifts it (`ChatView::limit_continue`).
pub(super) const WRAPPED_PAUSE: &str = "Claude wrapped up past your usage limit";

/// Why the queue must not send after this turn, if anything.
pub(super) fn pause_reason(result_ok: Option<bool>, limit_hit: bool, permission_pending: bool, force: bool) -> Option<&'static str> {
    if limit_hit {
        Some("The last turn hit a usage limit")
    } else if permission_pending {
        Some("A permission is waiting")
    } else if force {
        None
    } else {
        match result_ok {
            Some(true) => None,
            Some(false) => Some("The last turn ended with an error"),
            None => Some("The session stopped before the turn finished"),
        }
    }
}

impl ChatView {
    // ---- queue ---------------------------------------------------------------------------------------------------

    /// Enter while busy: queue the text with the attachments staged for it.
    pub(super) fn enqueue(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() && self.attachments.is_empty() {
            return;
        }
        let text = text.trim().to_owned();
        let attachments = std::mem::take(&mut self.attachments);
        self.outbox.items.push(Queued { text, attachments });
        ccx_log::info!("queued message uid={} queue={}", self.uid, self.outbox.items.len());
        self.schedule_flush(cx);
        cx.notify();
    }

    /// Record a turn's `result` (called for every event while draining).
    pub(super) fn outbox_observe(&mut self, ev: &SessionEvent) {
        if let SessionEvent::Proto(p) = ev {
            if let Event::Result(r) = &p.event {
                self.outbox.result_ok = Some(!r.is_error);
                self.offer.observe_reply(r.result.as_deref());
            }
        }
    }

    /// The user stopped the turn: the queue waits for them.
    pub(super) fn outbox_on_interrupt(&mut self) {
        self.job_note_interrupt();
        if matches!(self.offer.stage, crate::handoff::Stage::Writing(_)) {
            self.offer.stage = crate::handoff::Stage::Idle;
        }
        if !self.outbox.items.is_empty() && !self.outbox.force {
            self.outbox.paused = Some("You stopped the last turn");
        }
    }

    /// After every pump: send the next queued message of every session whose turn just ended cleanly.
    pub(super) fn drain_outboxes(&mut self, cx: &mut Context<Self>) {
        self.hold_tick(cx);
        if self.parked.iter().any(|p| p.outbox.hold_until.is_some()) {
            let mut parked = std::mem::take(&mut self.parked);
            for p in parked.iter_mut().filter(|p| p.outbox.hold_until.is_some()) {
                swap_live!(self, p);
                self.hold_tick(cx);
                swap_live!(self, p);
            }
            parked.append(&mut self.parked);
            self.parked = parked;
        }
        self.drain_outbox(cx);
        if self.parked.iter().any(|p| p.outbox.ended) {
            let mut parked = std::mem::take(&mut self.parked);
            for p in parked.iter_mut().filter(|p| p.outbox.ended) {
                swap_live!(self, p);
                self.drain_outbox(cx);
                swap_live!(self, p);
            }
            // `submit` may have parked nothing new, but keep anything that was added meanwhile.
            parked.append(&mut self.parked);
            self.parked = parked;
        }
        if std::mem::take(&mut self.merge_retry) {
            self.retry_waiting_merges(cx);
        }
        self.start_follow_ups(cx);
    }

    /// X8.2: when a held queue's time has come, release it and send its first message.
    fn hold_tick(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.outbox.hold_until else { return };
        if self.outbox.items.is_empty() {
            self.outbox.hold_until = None;
        } else if self.busy() {
            // The turn in flight finishes first; the hold stays.
        } else if epoch(SystemTime::now()) >= t {
            ccx_log::info!("queue hold released uid={}", self.uid);
            self.outbox.hold_until = None;
            self.outbox.paused = None;
            self.send_next_queued(cx);
        }
    }

    #[cfg(test)]
    pub(super) fn hold_tick_for_test(&mut self, cx: &mut Context<Self>) {
        self.hold_tick(cx)
    }

    /// X8.2: queue the draft and hold it until `reset` (Unix seconds).
    pub(super) fn queue_until_reset(&mut self, text: String, reset: u64, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        self.enqueue(text, cx);
        self.outbox.hold_until = Some(reset + 30);
        self.outbox.paused = Some("Waiting for the usage window to reset");
        cx.notify();
    }

    fn drain_outbox(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.outbox.ended) {
            return;
        }
        let ok = self.outbox.result_ok.take();
        let force = std::mem::take(&mut self.outbox.force);
        // A workflow run is driven by its runner, not by a queue; any other session's turn can trigger workflows.
        if self.is_job() {
            // A run's own commits must not start `git_commit` workflows.
            self.workflows.note_head(&self.cwd.clone());
            return self.job_turn_ended(ok, cx);
        }
        if ok.is_some() {
            let cwd = self.cwd.clone();
            self.workflows.fire_event(ccx_workflow::spec::Event::TurnEnd, &cwd);
            self.workflows.check_commit(&cwd);
        }
        // Its next merge is decided by this turn, not by an earlier refusal; another session's may be possible now.
        self.forget_waiting_merge();
        self.merge_retry = true;
        if ok == Some(true) {
            self.auto_merge_after_turn(cx);
        }
        self.check_after_turn(ok == Some(true), cx);
        if self.offer_turn_ended(ok, cx) || self.outbox.items.is_empty() || self.outbox.paused.is_some() || self.busy() {
            return;
        }
        if let Some(r) = pause_reason(ok, self.transcript.limit_hit.is_some(), !self.transcript.permissions.is_empty(), force) {
            let r = if self.transcript.limit_hit.as_ref().is_some_and(|l| l.wrapped_up) { WRAPPED_PAUSE } else { r };
            ccx_log::info!("queue paused uid={}: {r}", self.uid);
            self.outbox.paused = Some(r);
            cx.notify();
            return;
        }
        self.send_next_queued(cx);
    }

    /// Send the first queued message now (the session must not be busy).
    pub(super) fn send_next_queued(&mut self, cx: &mut Context<Self>) {
        if self.busy() || self.outbox.items.is_empty() {
            return;
        }
        let q = self.outbox.items.remove(0);
        // The composer's own staged attachments belong to the next typed message, not to this one.
        let staged = std::mem::replace(&mut self.attachments, q.attachments.clone());
        self.turn_active = false;
        self.submit(q.text.clone(), cx);
        if !self.turn_active {
            // Could not start (cap reached or spawn failed): keep the message and wait for the user.
            self.attachments = staged;
            self.outbox.items.insert(0, q);
            self.outbox.paused = Some("The session could not start");
        } else {
            self.attachments = staged;
        }
        self.schedule_flush(cx);
        cx.notify();
    }

    pub(super) fn resume_queue(&mut self, cx: &mut Context<Self>) {
        self.outbox.paused = None;
        self.outbox.hold_until = None;
        if !self.busy() {
            self.send_next_queued(cx);
        }
        cx.notify();
    }

    /// Put item `i` first and send it now, stopping the current turn if one is running.
    pub(super) fn send_now(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.outbox.items.len() {
            return;
        }
        let q = self.outbox.items.remove(i);
        if self.steer(&q) {
            self.schedule_flush(cx);
            return cx.notify();
        }
        self.outbox.items.insert(0, q);
        self.outbox.paused = None;
        if self.busy() {
            self.outbox.force = true;
            self.interrupt(cx);
        } else {
            self.send_next_queued(cx);
        }
    }

    /// Hand a queued message to the turn in progress, which goes on with it. Only ChatGPT takes one, and only text: `false`
    /// when it was not taken.
    fn steer(&mut self, q: &Queued) -> bool {
        if !self.steers() || !self.busy() || !q.attachments.is_empty() {
            return false;
        }
        let taken = self.session.as_ref().is_some_and(|s| s.steer_text(&q.text).unwrap_or(false));
        if taken {
            ccx_log::info!("queued message joined the turn uid={}", self.uid);
            self.transcript.push_user(&q.text);
        }
        taken
    }

    /// Whether this session's agent takes a message in the middle of a turn.
    fn steers(&self) -> bool {
        self.agent == ccx_session::Agent::Codex
    }

    /// Say no to the waiting permission and what to do instead. A Codex refusal carries no text and ends the turn, so there
    /// the words are the next message.
    pub(super) fn deny_with_message(&mut self, text: String, cx: &mut Context<Self>) {
        if self.agent != ccx_session::Agent::Codex || text.is_empty() || self.transcript.permissions.is_empty() {
            return self.answer_permission(Decision::Deny(text), cx);
        }
        self.outbox.items.insert(0, Queued { text, attachments: Vec::new() });
        self.outbox.paused = None;
        self.answer_permission(Decision::Deny(String::new()), cx);
    }

    /// Cancel item `i`: it goes back into the composer (any text already there stays, below it).
    fn cancel_queued(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.outbox.items.len() {
            return;
        }
        let q = self.outbox.items.remove(i);
        if self.outbox.items.is_empty() {
            self.outbox.paused = None;
        }
        let cur = self.composer.read(cx).text().to_owned();
        let text = if cur.trim().is_empty() { q.text } else { format!("{}\n\n{cur}", q.text) };
        self.composer.update(cx, |c, cx| c.set_text(&text, cx));
        for a in q.attachments {
            if !self.attachments.contains(&a) {
                self.attachments.push(a);
            }
        }
        self.schedule_flush(cx);
        cx.notify();
    }

    fn move_queued_up(&mut self, i: usize, cx: &mut Context<Self>) {
        self.move_queued(i, i.wrapping_sub(1), cx);
    }

    /// Move item `from` to position `to` (the others shift) and select it. Out-of-range moves do nothing.
    pub(super) fn move_queued(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let n = self.outbox.items.len();
        if from >= n || to >= n || from == to {
            return;
        }
        let q = self.outbox.items.remove(from);
        self.outbox.items.insert(to, q);
        self.outbox.sel = Some(to);
        self.schedule_flush(cx);
        cx.notify();
    }

    /// Alt+Up / Alt+Down: move the selected queued message (the newest if none is selected) one place.
    pub(super) fn queue_step(&mut self, dir: i8, cx: &mut Context<Self>) {
        let n = self.outbox.items.len();
        if n == 0 {
            return;
        }
        let i = self.outbox.sel.filter(|&s| s < n).unwrap_or(n - 1);
        let to = i as i64 + dir as i64;
        if to < 0 {
            self.outbox.sel = Some(i);
            cx.notify();
            return;
        }
        self.move_queued(i, to as usize, cx);
    }

    /// The queue card above the composer: one row per message, with a pause banner when it is held.
    pub(super) fn outbox_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let n = self.outbox.items.len();
        if n == 0 {
            return None;
        }
        let paused = self.outbox.paused;
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(if n == 1 { "1 queued message".to_owned() } else { format!("{n} queued messages") }))
            .child(div().flex_1().min_w_0().text_xs().text_color(if paused.is_some() { theme::warn() } else { theme::dim() }).child(match paused {
                Some(r) => match self.outbox.hold_until {
                    Some(t) => format!("Paused: {r}, sends in {}.", countdown(t.saturating_sub(epoch(SystemTime::now())))),
                    None => format!("Paused: {r}."),
                },
                None if self.busy() => "Sends when this turn ends.".to_owned(),
                None => "Sending…".to_owned(),
            }))
            .children(paused.map(|_| ui::button("queue-resume", "Resume", Kind::Primary).on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx)))));
        let rows = self.outbox.items.iter().enumerate().map(|(i, q)| {
            let first = q.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_owned();
            let extra = if q.attachments.is_empty() { String::new() } else { format!("  📎 {}", q.attachments.len()) };
            let ghost = first.clone();
            let selected = self.outbox.sel == Some(i);
            div()
                .id(("queue-row", i))
                .flex()
                .items_center()
                .gap_1()
                .py(px(2.))
                .rounded_md()
                .when(selected, |d| d.bg(theme::surface()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.outbox.sel = Some(i);
                    cx.notify();
                }))
                .on_drag(QueueDrag(i), move |_, _, _, cx| cx.new(|_| QueueGhost(ghost.clone())))
                .drag_over::<QueueDrag>(|d, _, _, _| d.border_t_2().border_color(theme::accent()))
                .on_drop(cx.listener(move |this, d: &QueueDrag, _, cx| this.move_queued(d.0, i, cx)))
                .child(div().w(px(18.)).flex_none().text_xs().text_color(theme::dim()).child(format!("{}.", i + 1)))
                .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(format!("{first}{extra}"))))
                .child(ui::icon_button(("queue-up", i), "↑", false).tooltip(ui::tip("Move up")).on_click(cx.listener(move |this, _, _, cx| this.move_queued_up(i, cx))))
                .child(ui::icon_button(("queue-now", i), "➤", false).tooltip(ui::tip(if self.steers() && q.attachments.is_empty() { "Send now (joins the current turn)" } else { "Send now (stops the current turn)" })).on_click(cx.listener(move |this, _, _, cx| this.send_now(i, cx))))
                .child(ui::icon_button(("queue-rm", i), "×", false).tooltip(ui::tip("Cancel (back into the message box)")).on_click(cx.listener(move |this, _, _, cx| this.cancel_queued(i, cx))))
        });
        let fit = self.queue_fit_note();
        let fit_warn = fit.as_ref().is_some_and(|f| !f.contains("should fit"));
        Some(bottom_card(
            self.settings.width.px(),
            "queue-in",
            if paused.is_some() || fit_warn { theme::warn() } else { theme::accent() },
            div().flex().flex_col().gap_1().text_sm().child(head).children(rows).children(fit.map(|f| div().text_xs().text_color(if fit_warn { theme::warn() } else { theme::dim() }).child(f))),
        ))
    }

    /// Up on an empty message box walks back through this session's sent prompts (from the transcript, nothing is
    /// stored); Down walks forward and ends on an empty box.
    pub(super) fn recall_prompt(&mut self, dir: i8, cx: &mut Context<Self>) {
        let prompts: Vec<String> = self
            .transcript
            .items
            .iter()
            .filter_map(|i| if let Item::User { text } = i { Some(text.split("\n📎 ").next().unwrap_or(text).to_owned()) } else { None })
            .filter(|t| !t.trim().is_empty())
            .collect();
        let empty = self.composer.read(cx).text().is_empty();
        let next = match (self.recall, dir < 0) {
            _ if prompts.is_empty() => None,
            (Some(i), true) if !empty => Some(i.saturating_sub(1)),
            (_, true) => Some(prompts.len() - 1),
            (Some(i), false) if i + 1 < prompts.len() => Some(i + 1),
            _ => None,
        };
        self.recall = next;
        let text = next.map(|i| prompts[i].clone()).unwrap_or_default();
        self.composer.update(cx, |c, cx| {
            c.set_text(&text, cx);
            c.recalling = next.is_some();
        });
        cx.notify();
    }

    // ---- drafts --------------------------------------------------------------------------------------------------

    /// Drafts key of the session on screen.
    pub(super) fn draft_key(&self) -> String {
        draft_key_for(self.current_draft_id(), &self.cwd, self.outbox.new_slot)
    }

    fn current_draft_id(&self) -> Option<String> {
        draft_id(self.current_session_id(), self.turns, self.resume.is_some())
    }

    /// The lowest `new_slot` in `cwd` that no live session is using. The session on screen only counts when it stays
    /// live; one about to be dropped hands its draft on to the new session.
    pub(super) fn free_new_slot(&self, cwd: &std::path::Path) -> u32 {
        let current_stays = self.session.as_ref().is_some_and(|s| s.is_alive()) || self.turns > 0;
        let current = (current_stays && self.current_draft_id().is_none() && self.cwd == cwd).then_some(self.outbox.new_slot);
        let parked = self.parked.iter().filter(|p| draft_id(p.session_id(), p.turns, p.resume.is_some()).is_none() && p.cwd == cwd && !self.workflows.cfgs.contains_key(&p.uid));
        let used: HashSet<u32> = parked.map(|p| p.outbox.new_slot).chain(current).collect();
        (0..).find(|n| !used.contains(n)).unwrap_or(0)
    }

    /// The draft of the session on screen, read from the composer and its staged attachments.
    fn current_draft(&self, cx: &App) -> Draft {
        let c = self.composer.read(cx);
        let (files, lost_images) = paths_of(&self.attachments);
        Draft { text: c.text().to_owned(), cursor: c.cursor_index(), files, queued: self.outbox.items.iter().map(to_draft).collect(), lost_images }
    }

    /// Before the session on screen is swapped out: write its draft to the store.
    pub(super) fn stash_draft(&mut self, cx: &mut Context<Self>) {
        let d = self.current_draft(cx);
        let key = self.draft_key();
        if self.drafts.put(&key, d) {
            self.schedule_flush(cx);
        }
    }

    /// After a session came on screen: fill the composer from its draft (empty if none). A fresh session also gets
    /// the draft's files and, once, its saved queue (paused, since it was not sent before the restart).
    pub(super) fn load_draft(&mut self, cx: &mut Context<Self>) {
        let d = self.drafts.get(&self.draft_key()).cloned().unwrap_or_default();
        let (text, cursor) = (d.text.clone(), d.cursor.min(d.text.len()));
        self.composer.update(cx, |c, cx| {
            let cursor = if text.is_char_boundary(cursor) { cursor } else { text.len() };
            c.apply_edit(&text, cursor, cx)
        });
        if self.attachments.is_empty() && !d.files.is_empty() {
            self.attachments = d.files.iter().filter(|p| p.exists()).cloned().map(Attachment::Path).collect();
        }
        if !self.outbox.restored {
            self.outbox.restored = true;
            if self.outbox.items.is_empty() && !d.queued.is_empty() {
                self.outbox.items = d.queued.iter().map(|q| Queued { text: q.text.clone(), attachments: q.files.iter().cloned().map(Attachment::Path).collect() }).collect();
                self.outbox.paused = Some("Restored from your last run");
            }
            let lost = d.lost_images + d.queued.iter().map(|q| q.lost_images).sum::<usize>();
            if lost > 0 {
                self.transcript.push_notice(Notice::Info(format!("{lost} pasted image{} in your unsent draft could not be kept (pasted images are never saved to disk).", if lost == 1 { "" } else { "s" })));
            }
        }
    }

    /// The first message of a new session was sent: its `new:<folder>` draft is used up.
    pub(super) fn drafts_on_send(&mut self) {
        if self.is_job() {
            return; // a workflow run is not the user's new-session draft
        }
        if self.turns == 0 && self.resume.is_none() {
            let key = self.draft_key();
            self.drafts.take(&key);
        }
    }

    /// Write `drafts.json` about a second after the last change (one pending write at a time).
    pub(super) fn schedule_flush(&mut self, cx: &mut Context<Self>) {
        if self.drafts_flush_pending {
            return;
        }
        self.drafts_flush_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLUSH_AFTER).await;
            let _ = this.update(cx, |this, cx| this.flush_drafts(cx));
        })
        .detach();
    }

    /// Bring the store up to date with every live session and write it.
    pub(super) fn flush_drafts(&mut self, cx: &mut Context<Self>) {
        self.drafts_flush_pending = false;
        let d = self.current_draft(cx);
        let key = self.draft_key();
        self.drafts.put(&key, d);
        // A workflow run is not the user's session: it must not overwrite a draft of its folder.
        for p in self.parked.iter().filter(|p| !self.workflows.cfgs.contains_key(&p.uid)) {
            let key = draft_key_for(draft_id(p.session_id(), p.turns, p.resume.is_some()), &p.cwd, p.outbox.new_slot);
            let mut d = self.drafts.get(&key).cloned().unwrap_or_default();
            d.queued = p.outbox.items.iter().map(to_draft).collect();
            self.drafts.put(&key, d);
        }
        if cfg!(test) {
            return; // tests must never touch the real %APPDATA%
        }
        if let Some(path) = ccx_history::Drafts::default_path() {
            if let Err(e) = self.drafts.save(&path) {
                ccx_log::warn!("could not save drafts: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::pause_reason;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts(scenario: &str) -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn wait(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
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

    fn users(v: &ChatView) -> Vec<String> {
        v.transcript.items.iter().filter_map(|i| if let Item::User { text } = i { Some(text.clone()) } else { None }).collect()
    }

    /// A message queued behind a turn that succeeds is sent by itself when the turn ends. Both are trimmed.
    #[gpui::test]
    fn queued_message_follows_a_successful_turn(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("stream:40,simple")));
        view.update(cx, |v, cx| {
            v.enqueue("  second

".into(), cx);
            v.submit("
 first  ".into(), cx);
        });
        wait(&view, cx, "both turns done", |v| v.turns == 2 && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| {
            assert_eq!(users(v), ["first", "second"]);
            assert!(v.outbox.items.is_empty() && v.outbox.paused.is_none());
        });
    }

    /// An error result pauses the queue; nothing is sent until Resume.
    #[gpui::test]
    fn error_pauses_the_queue_until_resume(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("error,simple")));
        view.update(cx, |v, cx| {
            v.enqueue("second".into(), cx);
            v.submit("first".into(), cx);
        });
        wait(&view, cx, "queue paused", |v| v.outbox.paused.is_some());
        view.read_with(cx, |v, _| {
            assert_eq!(v.turns, 1, "nothing sent after the error");
            assert_eq!(v.outbox.items.len(), 1);
        });
        view.update(cx, |v, cx| v.resume_queue(cx));
        wait(&view, cx, "second turn done", |v| v.turns == 2 && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| assert!(v.outbox.items.is_empty()));
    }

    /// The tray's "Pause all queues" holds every queue with messages; "Resume all queues" releases them.
    #[gpui::test]
    fn tray_pause_and_resume_hold_every_queue(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, cx| {
            assert_eq!(v.queue_counts(), (0, 0), "empty queues are not counted");
            v.outbox.items.push(crate::chat::outbox::Queued { text: "a".into(), attachments: vec![] });
            assert_eq!(v.queue_counts(), (1, 0));
            v.pause_all_queues();
            assert_eq!(v.queue_counts(), (0, 1));
            v.resume_all_queues(cx);
            assert!(v.outbox.paused.is_none());
        });
    }

    /// Alt+Up/Down and dragging reorder queued messages; the moved row stays selected.
    #[gpui::test]
    fn queue_rows_can_be_reordered(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("stream:40,simple")));
        view.update(cx, |v, cx| {
            v.submit("run".into(), cx);
            for t in ["a", "b", "c"] {
                v.enqueue(t.into(), cx);
            }
            let texts = |v: &ChatView| v.outbox.items.iter().map(|q| q.text.clone()).collect::<Vec<_>>();
            v.queue_step(-1, cx); // newest ("c") moves up
            assert_eq!(texts(v), ["a", "c", "b"]);
            v.queue_step(-1, cx);
            v.queue_step(-1, cx); // already first: stays
            assert_eq!(texts(v), ["c", "a", "b"]);
            v.queue_step(1, cx);
            assert_eq!(texts(v), ["a", "c", "b"]);
            v.move_queued(0, 2, cx); // drag the first row onto the last
            assert_eq!(texts(v), ["c", "b", "a"]);
            assert_eq!(v.outbox.sel, Some(2));
        });
    }

    /// A turn refused by a usage limit pauses the queue (a failed-on-limit turn is never followed automatically).
    #[gpui::test]
    fn usage_limit_pauses_the_queue(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("limit,simple")));
        view.update(cx, |v, cx| {
            v.enqueue("second".into(), cx);
            v.submit("first".into(), cx);
        });
        wait(&view, cx, "queue paused", |v| v.outbox.paused.is_some());
        view.read_with(cx, |v, _| {
            assert_eq!(v.turns, 1);
            assert_eq!(v.outbox.paused, Some("The last turn hit a usage limit"));
        });
    }

    /// Text typed before a session exists is kept per folder across switching folders.
    #[gpui::test]
    fn new_session_drafts_are_kept_per_folder(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, _| v.settings.prewarm = false); // a left, unsent session is dropped and hands its draft on
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        view.update(cx, |v, cx| v.new_session(a.path().to_path_buf(), cx));
        composer.update(cx, |c, cx| c.set_text("draft for A", cx));
        view.update(cx, |v, cx| v.new_session(b.path().to_path_buf(), cx));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "", "folder B starts empty");
        composer.update(cx, |c, cx| c.set_text("draft for B", cx));
        view.update(cx, |v, cx| v.new_session(a.path().to_path_buf(), cx));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "draft for A");
        view.update(cx, |v, cx| v.new_session(b.path().to_path_buf(), cx));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "draft for B");
        // Sending uses the draft up.
        composer.update(cx, |c, cx| c.clear(cx));
        view.update(cx, |v, cx| v.submit("draft for B".into(), cx));
        let key = ccx_history::new_session_key(b.path());
        view.read_with(cx, |v, _| assert!(v.drafts.get(&key).is_none()));
    }

    /// A message sent in a saved session that was opened here is not the one being written for a new session.
    #[gpui::test]
    fn sending_in_a_reopened_session_keeps_the_folders_draft(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        let dir = tempfile::tempdir().unwrap();
        let key = ccx_history::new_session_key(dir.path());
        view.update(cx, |v, cx| {
            v.settings.prewarm = false;
            v.new_session(dir.path().to_path_buf(), cx);
            v.drafts.put(&key, ccx_history::Draft { text: "for a new session".into(), ..Default::default() });
            v.resume = Some("old".into());
            assert!(v.submit("go on".into(), cx));
            assert_eq!(v.drafts.get(&key).map(|d| d.text.as_str()), Some("for a new session"));
        });
    }

    /// Two unsent sessions in the same folder each have their own message box.
    #[gpui::test]
    fn new_sessions_in_one_folder_do_not_share_a_draft(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, _| v.max_live = 8);
        let dir = tempfile::tempdir().unwrap();
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        let text = |cx: &mut VisualTestContext| composer.read_with(cx, |c, _| c.text().to_owned());
        view.update(cx, |v, cx| v.new_session(dir.path().to_path_buf(), cx));
        composer.update(cx, |c, cx| c.set_text("first box", cx));
        view.update(cx, |v, _| v.prewarm()); // a running process keeps the session when it is left
        let first = view.read_with(cx, |v, _| v.uid);
        view.update(cx, |v, cx| v.new_session(dir.path().to_path_buf(), cx));
        assert_eq!(text(cx), "", "the second session starts empty");
        composer.update(cx, |c, cx| c.set_text("second box", cx));
        view.update(cx, |v, _| v.prewarm());
        let second = view.read_with(cx, |v, _| v.uid);
        view.update(cx, |v, cx| v.switch_to(first, cx));
        assert_eq!(text(cx), "first box");
        view.update(cx, |v, cx| v.switch_to(second, cx));
        assert_eq!(text(cx), "second box");
        // Sending from one leaves the other's draft alone.
        composer.update(cx, |c, cx| c.clear(cx));
        view.update(cx, |v, cx| v.submit("second box".into(), cx));
        view.update(cx, |v, cx| v.switch_to(first, cx));
        assert_eq!(text(cx), "first box");
    }

    /// Moving to another folder closes a new session with nothing sent, process and all; its draft stays with the folder.
    #[gpui::test]
    fn switching_folders_closes_an_unsent_session(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        view.update(cx, |v, cx| v.new_session(a.path().to_path_buf(), cx));
        composer.update(cx, |c, cx| c.set_text("draft for A", cx));
        view.update(cx, |v, _| v.prewarm());
        let first = view.read_with(cx, |v, _| {
            assert!(v.session.is_some(), "prewarmed");
            v.uid
        });
        view.update(cx, |v, cx| v.new_session(b.path().to_path_buf(), cx));
        view.read_with(cx, |v, _| assert!(v.parked.iter().all(|p| p.uid != first), "closed, not parked"));
        view.update(cx, |v, cx| v.new_session(a.path().to_path_buf(), cx));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "draft for A");
        // With Remote Control on it may be in use from a phone, so it stays.
        view.update(cx, |v, _| {
            v.transcript.remote.wanted = true;
            v.prewarm();
        });
        let remote = view.read_with(cx, |v, _| v.uid);
        view.update(cx, |v, cx| v.new_session(b.path().to_path_buf(), cx));
        view.read_with(cx, |v, _| assert!(v.parked.iter().any(|p| p.uid == remote)));
    }

    /// A live session's draft survives switching to another live session and back.
    #[gpui::test]
    fn live_session_draft_survives_a_switch(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        view.update(cx, |v, cx| v.submit("hello".into(), cx));
        wait(&view, cx, "first session has an id", |v| v.current_session_id().is_some() && !v.busy());
        let first = view.read_with(cx, |v, _| v.uid);
        composer.update(cx, |c, cx| c.set_text("unfinished thought", cx));
        let other = tempfile::tempdir().unwrap();
        view.update(cx, |v, cx| v.new_session(other.path().to_path_buf(), cx));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "");
        view.update(cx, |v, cx| v.switch_to(first, cx));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "unfinished thought");
    }

    #[test]
    fn queue_sends_only_after_a_clean_success() {
        assert_eq!(pause_reason(Some(true), false, false, false), None);
        assert!(pause_reason(Some(false), false, false, false).is_some(), "error pauses");
        assert!(pause_reason(None, false, false, false).is_some(), "no result (crash) pauses");
        assert!(pause_reason(Some(true), true, false, false).is_some(), "usage limit pauses");
        assert!(pause_reason(Some(true), false, true, false).is_some(), "pending permission pauses");
        assert_eq!(pause_reason(Some(false), false, false, true), None, "send now overrides the interrupt's error");
        assert!(pause_reason(Some(false), true, false, true).is_some(), "but never a usage limit");
    }

    /// Up on an empty box walks back through the session's sent prompts; Down walks forward and ends empty.
    #[gpui::test]
    fn up_arrow_walks_back_through_sent_prompts(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        view.update(cx, |v, cx| v.submit("first".into(), cx));
        wait(&view, cx, "first done", |v| v.turns == 1 && !v.busy() && !v.turn_active);
        view.update(cx, |v, cx| v.submit("second".into(), cx));
        wait(&view, cx, "second done", |v| v.turns == 2 && !v.busy() && !v.turn_active);
        let text = |view: &Entity<ChatView>, cx: &mut VisualTestContext| view.read_with(cx, |v, cx| v.composer.read(cx).text().to_owned());
        view.update(cx, |v, cx| v.recall_prompt(-1, cx));
        assert_eq!(text(&view, cx), "second");
        view.update(cx, |v, cx| v.recall_prompt(-1, cx));
        assert_eq!(text(&view, cx), "first");
        view.update(cx, |v, cx| v.recall_prompt(-1, cx));
        assert_eq!(text(&view, cx), "first", "stops at the oldest");
        view.update(cx, |v, cx| v.recall_prompt(1, cx));
        assert_eq!(text(&view, cx), "second");
        view.update(cx, |v, cx| v.recall_prompt(1, cx));
        assert_eq!(text(&view, cx), "", "past the newest is an empty box again");
    }
}
