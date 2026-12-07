//! Hand off to a fresh session (X9.4), offered when a task ends in a long one (M10.1).
//!
//! The card above the message box moves through: offered, writing the note (a turn in the old session), note ready.
//! Every step waits for the user; nothing is sent in the new session until they send it.

use super::*;
use super::tips_view::tool_what;
use crate::handoff::{Boundary, Stage, NOTE_PROMPT};

impl ChatView {
    /// A turn of this session (visible or parked) ended. Returns `true` when it was the note turn and the note arrived:
    /// queued messages then wait, so that they do not make the note stale.
    pub(super) fn offer_turn_ended(&mut self, ok: Option<bool>, cx: &mut Context<Self>) -> bool {
        let ok = ok == Some(true);
        if let Some(ready) = self.offer.note_turn_ended(ok) {
            if !ready {
                self.transcript.push_notice(Notice::Info("The handoff note was not written. This session is unchanged.".into()));
            } else if !self.outbox.items.is_empty() {
                self.outbox.paused = Some("A handoff note is ready");
            }
            cx.notify();
            return ready;
        }
        let t = &self.transcript;
        let quiet = ok && self.outbox.items.is_empty() && !self.busy() && t.permissions.is_empty() && t.background.is_empty() && t.limit_hit.is_none();
        let tokens = t.context_tokens;
        if quiet && crate::handoff::is_long(tokens, self.context_window()) {
            if let Some(at) = crate::handoff::boundary(&self.transcript.items) {
                ccx_log::info!("handoff offered uid={} at={at:?} context={tokens}", self.uid);
                self.offer.offer(at, tokens);
                cx.notify();
            }
        }
        false
    }

    /// Ask this session for the note.
    pub(super) fn request_note(&mut self, cx: &mut Context<Self>) {
        // Files staged for the user's next message are not part of the note request.
        let staged = std::mem::take(&mut self.attachments);
        let sent = self.submit(NOTE_PROMPT.into(), cx);
        self.attachments = staged;
        if sent {
            self.offer.stage = Stage::Writing(None);
        }
        cx.notify();
    }

    /// X9.4: open a new session in this folder with a seed built from this one's records (and the note, when one was
    /// written), put in the message box for the user to read and edit (never sent automatically). This session is parked
    /// untouched and stays resumable.
    pub(super) fn handoff(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let users: Vec<&str> = self.transcript.items.iter().filter_map(|i| match i { Item::User { text } if text != NOTE_PROMPT => Some(text.as_str()), _ => None }).collect();
        let (Some(task), Some(latest)) = (users.first().copied(), users.last().copied()) else { return };
        let mut files: Vec<String> = self.edited.values().flat_map(|c| c.files.iter().map(|f| f.0.display().to_string())).collect();
        files.sort();
        files.dedup();
        let todos = crate::task_list::Checklist::read(&self.transcript.items).items;
        let failed = self.transcript.items.iter().rev().find_map(|i| match i {
            Item::Tool(t) if t.status == ToolStatus::Error => Some((t.name.clone(), t.input.as_ref().map(tool_what).unwrap_or_default(), t.result.clone().unwrap_or_default())),
            _ => None,
        });
        let original = self.current_session_id();
        let title = self.title_for(&self.transcript, original.clone());
        let text = crate::handoff::seed(&crate::handoff::Input { task, latest, note: self.offer.note(), files: &files, todos: &todos, failure: failed.as_ref().map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str())), original: original.as_deref() });
        self.offer.stage = Stage::Idle;
        let cwd = self.cwd.clone();
        self.new_session(cwd, cx);
        self.transcript.push_notice(Notice::Info(format!("Handed off from \"{title}\". The summary below is in the message box: edit it, then send. The original session is untouched in the sidebar.")));
        self.composer.update(cx, |c, cx| c.set_text(&text, cx));
        w.focus(&self.composer.focus_handle(cx));
        cx.notify();
    }

    pub(super) fn handoff_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (text, buttons) = match &self.offer.stage {
            Stage::Idle => return None,
            Stage::Offered(at) => {
                if self.busy() {
                    return None;
                }
                let what = match at {
                    Boundary::Commit => "Committed",
                    Boundary::TasksDone => "Task list done",
                };
                let k = self.transcript.context_tokens / 1000;
                let no = ui::button("handoff-no", "Not now", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                    this.offer.decline(this.transcript.context_tokens);
                    cx.notify();
                }));
                if crate::handoff::note_is_cheap(self.idle_for()) {
                    let text = format!("{what}, with {k}K of context. A fresh session would be cheaper for the next task.");
                    let go = ui::button("handoff-note", "Write note and hand off", Kind::Primary)
                        .tooltip(ui::tip("Experimental. This session first writes a short note (one turn): decisions, rejected approaches, your constraints, next step. You then get a new session with it in the message box."))
                        .on_click(cx.listener(|this, _, _, cx| this.request_note(cx)));
                    (text, vec![no, go])
                } else {
                    // The cache expired: the note turn would re-read the whole context at full price, so the summary
                    // built from the records alone comes first.
                    let text = format!("{what}, with {k}K of context. A fresh session would be cheaper for the next task. The prompt cache has expired, so a note from this session would re-read all {k}K at full price.");
                    let note = ui::button("handoff-note", "Write note first", Kind::Secondary)
                        .tooltip(ui::tip_owned(format!("One turn in this session that re-reads about {k}K tokens of context at the cache-write rate, for a note of a few hundred words.")))
                        .on_click(cx.listener(|this, _, _, cx| this.request_note(cx)));
                    let go = ui::button("handoff-go", "Hand off", Kind::Primary)
                        .tooltip(ui::tip("A new session with a summary built from this session's records (task, latest request, files, open todos, last failure) in the message box. Nothing is sent to this session."))
                        .on_click(cx.listener(|this, _, w, cx| this.handoff(w, cx)));
                    (text, vec![no, note, go])
                }
            }
            Stage::Writing(_) => {
                let stop = ui::button("handoff-stop", "Cancel", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)));
                ("Writing the handoff note…".to_owned(), vec![stop])
            }
            Stage::Ready(_) => {
                let drop = ui::button("handoff-drop", "Discard", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                    this.offer.decline(this.transcript.context_tokens);
                    cx.notify();
                }));
                let open = ui::button("handoff-open", "Open new session", Kind::Primary)
                    .tooltip(ui::tip("The new message is not sent until you send it. This session stays in the sidebar."))
                    .on_click(cx.listener(|this, _, w, cx| this.handoff(w, cx)));
                ("The handoff note is ready.".to_owned(), vec![drop, open])
            }
        };
        let row = div().flex().items_center().gap_2().child(div().flex_1().min_w_0().child(text)).child(div().flex().flex_none().gap_1p5().children(buttons));
        Some(bottom_card(self.settings.width.px(), "handoff-in", theme::accent(), row))
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::handoff::{Boundary, Stage};
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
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

    /// A commit in a long session brings up the offer; accepting asks the old session for the note, and the new session
    /// starts with it in the message box, unsent.
    #[gpui::test]
    fn offer_note_and_new_session(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| {
            v.transcript.push_user("add the parser");
            v.transcript.push_history_tool("c1", "Bash", serde_json::json!({"command": "git commit -m 'feat: parser'"}), Some("ok".into()), false);
            v.transcript.context_tokens = 210_000;
            assert!(!v.offer_turn_ended(Some(false), cx), "a failed turn offers nothing");
            assert_eq!(v.offer.stage, Stage::Idle);
            v.offer_turn_ended(Some(true), cx);
            assert_eq!(v.offer.stage, Stage::Offered(Boundary::Commit));
            v.request_note(cx);
            assert_eq!(v.offer.stage, Stage::Writing(None));
        });
        wait(&view, cx, "note ready", |v| v.offer.note().is_some() && !v.busy());
        let (old, note) = view.read_with(cx, |v, _| (v.uid, v.offer.note().unwrap().to_owned()));
        view.update_in(cx, |v, w, cx| v.handoff(w, cx));
        view.read_with(cx, |v, cx| {
            assert_ne!(v.uid, old);
            assert_eq!(v.turns, 0, "nothing is sent by itself");
            let text = v.composer.read(cx).text().to_string();
            assert!(text.contains("## Task\nadd the parser") && text.contains(note.trim()), "{text}");
            assert!(!text.contains("Latest request"), "the note request is not the user's request: {text}");
            assert!(v.parked.iter().any(|p| p.uid == old && p.offer.stage == Stage::Idle));
        });
    }

    /// Past the cache lifetime the offer leads with a plain handoff: the old session gets no note turn, and the new one
    /// starts from the records alone.
    #[gpui::test]
    fn cold_cache_hands_off_without_a_note(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let old = view.update(cx, |v, cx| {
            v.transcript.push_user("add the parser");
            v.transcript.push_history_tool("c1", "Bash", serde_json::json!({"command": "git commit -m 'feat: parser'"}), Some("ok".into()), false);
            v.transcript.context_tokens = 210_000;
            v.offer_turn_ended(Some(true), cx);
            assert_eq!(v.offer.stage, Stage::Offered(Boundary::Commit));
            v.transcript.last_result_at = Instant::now().checked_sub(Duration::from_secs(2 * 3600));
            assert!(!crate::handoff::note_is_cheap(v.idle_for()));
            (v.uid, v.turns)
        });
        view.update_in(cx, |v, w, cx| v.handoff(w, cx));
        view.read_with(cx, |v, cx| {
            assert_ne!(v.uid, old.0);
            let text = v.composer.read(cx).text().to_string();
            assert!(text.contains("## Task\nadd the parser") && !text.contains("Note from the previous session"), "{text}");
            let parked = v.parked.iter().find(|p| p.uid == old.0).expect("old session parked");
            assert_eq!(parked.turns, old.1, "nothing was sent to the old session");
        });
    }

    /// Stopping the note turn drops the offer.
    #[gpui::test]
    fn stopping_the_note_turn_cancels(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| {
            v.request_note(cx);
            v.interrupt(cx);
            assert_eq!(v.offer.stage, Stage::Idle);
        });
    }
}
