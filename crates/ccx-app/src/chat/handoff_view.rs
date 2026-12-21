//! Hand off to a fresh session (X9.4), offered when a task ends in a long one (M10.1).
//!
//! The card above the message box moves through: offered, writing the note (a turn in the old session), note ready.
//! Every step waits for the user; nothing is sent in the new session until they send it.
//!
//! The exception is a follow-up session the user asked Claude for (`ccx-next`): it is started and sent its task when
//! the turn ends. It runs on the account the user named, else on the pin of the session it follows (X8).

use super::*;
use super::tips_view::tool_what;
use crate::handoff::{asks_follow_up, Boundary, FollowUp, Stage, AUTO_CHAIN, NOTE_PROMPT};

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
        if let Some(next) = self.offer.next.take().filter(|_| ok) {
            let t = &self.transcript;
            let asked = t.items.iter().any(|i| matches!(i, Item::User { text } if text != NOTE_PROMPT && asks_follow_up(text, next.account.is_some())));
            let quiet = !self.busy() && t.permissions.is_empty() && t.background.is_empty() && t.limit_hit.is_none();
            if asked && quiet && self.offer.chain < AUTO_CHAIN {
                self.offer.start = Some(next);
            } else {
                self.offer.stage = Stage::Suggested(next);
            }
            cx.notify();
            return false;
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

    /// Start the follow-ups that are due, from the session on screen or a parked one.
    pub(super) fn start_follow_ups(&mut self, cx: &mut Context<Self>) {
        let mut due: Vec<(u64, FollowUp)> = self.parked.iter_mut().filter_map(|p| p.offer.start.take().map(|t| (p.uid, t))).collect();
        due.extend(self.offer.start.take().map(|t| (self.uid, t)));
        for (from, next) in due {
            self.start_follow_up(from, next, cx);
        }
    }

    /// The pin for a follow-up of the session on screen: the account named for it, else this session's own pin. A named
    /// account that cannot be used is an error, never another account.
    fn follow_up_pin(&self, account: Option<&str>) -> Result<Option<u32>, String> {
        let Some(spec) = account else { return Ok(self.session_pin()) };
        let n = self.accounts.find(spec)?;
        if self.can_pin() {
            Ok(Some(n))
        } else if Some(n) == self.accounts.active_number() {
            Ok(None)
        } else {
            Err(format!("this session cannot run on account #{n} while another one is active"))
        }
    }

    /// A new session like session `from` (agent, folder, model, effort, mode), sent the task. It starts in the background; the
    /// window moves to it only when `from` is on screen with an empty message box.
    fn start_follow_up(&mut self, from: u64, next: FollowUp, cx: &mut Context<Self>) {
        let watching = from == self.uid && self.composer.read(cx).text().trim().is_empty() && self.attachments.is_empty();
        // A parked `from` is swapped in, so its title and settings are read the usual way.
        let at = self.parked.iter().position(|p| p.uid == from);
        let mut origin = at.map(|i| self.parked.remove(i));
        if let Some(o) = &mut origin {
            swap_live!(self, *o);
        }
        let title = self.title_for(&self.transcript, self.current_session_id());
        // A separate copy's work is in its worktree: the follow-up continues there, not in a second copy.
        let copy = self.worktree.then(|| self.transcript.init.as_ref().map(|i| PathBuf::from(&i.cwd))).flatten();
        let (copied, cwd) = (copy.is_some(), copy.unwrap_or_else(|| self.cwd.clone()));
        let (model, effort, ultracode, fast, mode, chain, worktree) = (self.model, self.effort, self.ultracode, self.fast, self.mode, self.offer.chain, self.worktree && !copied);
        // An account named for a ChatGPT session is one of its logins; it has no cswap pin.
        let chatgpt = self.agent == ccx_session::Agent::Codex;
        let (pin, login) = match next.account.as_deref() {
            Some(spec) if chatgpt => (Ok(None), self.find_login(spec)),
            _ if chatgpt => (Ok(None), Ok(self.codex_login)),
            account => (self.follow_up_pin(account), Ok(self.codex_login)),
        };
        let pin = login.and_then(|login| Ok((pin?, login)));
        let (agent, codex_model, codex_effort) = (self.agent, self.codex_model.clone(), self.codex_effort.clone());
        if let (Some(i), Some(mut o)) = (at, origin) {
            swap_live!(self, o);
            self.parked.insert(i, o);
        }
        let (pin, login) = match pin {
            Ok(p) => p,
            Err(why) => {
                ccx_log::info!("follow-up from uid={from} not started: its account cannot be used");
                self.follow_up_note(from, Notice::Error(format!("The follow-up session was not started: {why}.")), Some(next), cx);
                return;
            }
        };

        let mut fresh = self.blank_live(cwd);
        (fresh.model, fresh.effort, fresh.ultracode, fresh.fast, fresh.mode) = (model, effort, ultracode, fast, mode);
        (fresh.agent, fresh.codex_model, fresh.codex_effort, fresh.codex_login) = (agent, codex_model, codex_effort, login);
        // It continues where `from` worked, even if another session is busy in that folder.
        (fresh.worktree, fresh.copy_picked) = (worktree, true);
        fresh.offer.chain = chain + 1;
        // Outside the numbers the message box uses, so sending cannot drop the draft of a session the user is writing.
        fresh.outbox.new_slot = u32::MAX - fresh.uid as u32;
        let uid = fresh.uid;
        if pin.is_some() {
            self.accounts.set_pin(uid, pin);
        }
        let on = if chatgpt && next.account.is_some() { format!(" on {}", self.login_label(login)) } else { pin.map(|n| format!(" on account #{n}")).unwrap_or_default() };
        swap_live!(self, fresh);
        self.transcript.push_notice(Notice::Info(format!("Follow-up to \"{title}\"{on}, with the task {} wrote there.", self.agent.name())));
        let sent = self.submit(next.task.clone(), cx);
        swap_live!(self, fresh);

        if sent {
            self.parked.push(fresh);
        }
        let (note, retry) = if sent {
            (Notice::Info(format!("Started a follow-up session{on} with that task.")), None)
        } else {
            (Notice::Error("The follow-up session could not start.".into()), Some(next))
        };
        self.follow_up_note(from, note, retry, cx);
        ccx_log::info!("follow-up from uid={from} to uid={uid} sent={sent} pin={pin:?}");
        if sent && watching {
            self.switch_to(uid, cx);
        }
    }

    /// Tell session `from`, on screen or parked, how its follow-up went; `retry` puts the card back.
    fn follow_up_note(&mut self, from: u64, note: Notice, retry: Option<FollowUp>, cx: &mut Context<Self>) {
        let (transcript, offer) = if from == self.uid {
            (&mut self.transcript, &mut self.offer)
        } else if let Some(p) = self.parked.iter_mut().find(|p| p.uid == from) {
            (&mut p.transcript, &mut p.offer)
        } else {
            return;
        };
        transcript.push_notice(note);
        if let Some(next) = retry {
            offer.stage = Stage::Suggested(next);
        }
        cx.notify();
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
        let like = (self.agent, self.codex_model.clone(), self.codex_effort.clone(), self.codex_login);
        self.new_session(cwd, cx);
        // The same agent goes on, whatever agent new sessions use.
        (self.agent, self.codex_model, self.codex_effort, self.codex_login) = like;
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
            Stage::Suggested(next) => {
                if self.busy() {
                    return None;
                }
                let on = next.account.as_ref().map(|a| format!(" on account {a}")).unwrap_or_default();
                let text = format!("{} suggests a follow-up session{on}: {}", self.agent.name(),crate::handoff::excerpt(next.task.lines().next().unwrap_or_default(), 100));
                let no = ui::button("handoff-no", "Not now", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                    this.offer.stage = Stage::Idle;
                    cx.notify();
                }));
                let go = ui::button("handoff-follow", "Start it", Kind::Primary)
                    .tooltip(ui::tip_owned(crate::handoff::excerpt(&next.task, 600)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Stage::Suggested(next) = std::mem::take(&mut this.offer.stage) {
                            this.start_follow_up(this.uid, next, cx);
                        }
                    }));
                (text, vec![no, go])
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
    use crate::handoff::{Boundary, FollowUp, Stage};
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

    fn end_turn(v: &mut ChatView, asked: &str, cx: &mut Context<ChatView>) {
        v.transcript.push_user(asked);
        v.offer.observe_reply(Some("Done.\n\n````ccx-next\nwrite the docs\n````"));
        v.offer_turn_ended(Some(true), cx);
        v.start_follow_ups(cx);
    }

    /// Asked for by the user, the follow-up starts and is sent; otherwise it is only suggested.
    #[gpui::test]
    fn a_follow_up_the_user_asked_for_starts_itself(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, cx| {
            let old = v.uid;
            v.turns = 1;
            end_turn(v, "add the parser", cx);
            assert_eq!((v.uid, v.offer.stage == Stage::Suggested(FollowUp { task: "write the docs".into(), account: None })), (old, true));
            v.mode = PermissionMode::Plan;
            end_turn(v, "add the parser, then hand off the docs", cx);
            assert_ne!(v.uid, old, "the window follows");
            assert_eq!((v.turns, v.offer.chain, v.mode), (1, 1, PermissionMode::Plan));
            assert!(v.transcript.items.iter().any(|i| matches!(i, Item::User { text } if text == "write the docs")));

            // From a session that is not on screen: it starts without moving the window or touching the draft.
            let follow = v.uid;
            v.switch_to(old, cx);
            v.composer.update(cx, |c, cx| c.set_text("typing", cx));
            v.parked.iter_mut().find(|p| p.uid == follow).unwrap().offer.start = Some(FollowUp { task: "more".into(), account: None });
            v.start_follow_ups(cx);
            assert_eq!(v.uid, old);
            assert_eq!(v.composer.read(cx).text(), "typing");
            assert!(v.parked.iter().any(|p| p.offer.chain == 2 && p.turns == 1));

            v.composer.update(cx, |c, cx| c.set_text("", cx));
            v.offer.chain = crate::handoff::AUTO_CHAIN;
            end_turn(v, "hand off again", cx);
            assert_eq!((v.uid, matches!(v.offer.stage, Stage::Suggested(_))), (old, true), "a long chain waits");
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
