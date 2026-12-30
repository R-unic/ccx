//! The commit check in the app (`commit_check`, off by default; `ccx_workflow::claims` does the work). After a turn that
//! committed, a small one-shot run compares what was asked with the diffs. It speaks up only when something is missing:
//! a card above the composer offers to send it back, or `send` does so once. The turn that answers is not checked again.

use super::*;
use ccx_session::{Item, ToolStatus};
use ccx_workflow::claims::{self, Checker, ClaudeCheck, Event as Record, What};
use ccx_workflow::retro::CodexRetroRun;

const TIMEOUT: Duration = Duration::from_secs(120);

/// Per-session state (swapped with the rest of `LiveSession`).
#[derive(Default)]
pub(super) struct CheckState {
    /// What a check found that nobody has answered yet.
    pub found: Option<Found>,
    /// The check the turn in flight answers: its end is recorded against it and not checked again.
    answering: Option<u64>,
    /// Transcript items already looked at, and the commits found in them.
    scanned: usize,
    seen: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    pub id: u64,
    pub commits: Vec<String>,
    pub missing: Vec<String>,
}

/// The commits the shell calls of `items` made, by their output.
fn commits_in(items: &[Item]) -> Vec<String> {
    let mut out = Vec::new();
    for i in items {
        let Item::Tool(t) = i else { continue };
        if t.status != ToolStatus::Done || !matches!(t.name.as_str(), "Bash" | "PowerShell") {
            continue;
        }
        if !t.input.as_ref().and_then(|v| v["command"].as_str()).is_some_and(crate::handoff::commits) {
            continue;
        }
        out.extend(t.result.as_deref().map(claims::hashes).unwrap_or_default());
    }
    out
}

/// What the person typed, oldest first: not what ccx sent for them.
fn asked(items: &[Item]) -> Vec<&str> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::User { text } => Some(text.as_str()),
            _ => None,
        })
        .filter(|t| !t.starts_with(claims::MARKER) && !t.starts_with("ccx could not merge `") && *t != crate::handoff::NOTE_PROMPT)
        .collect()
}

/// Where checks are recorded; nowhere in tests unless one sets it.
pub(super) fn default_log() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    claims::default_log()
}

impl ChatView {
    /// The session on screen's turn ended: check what it committed.
    pub(super) fn check_after_turn(&mut self, ok: bool, cx: &mut Context<Self>) {
        let len = self.transcript.items.len();
        // Since the last look; a session seen for the first time (or rewound) starts at its latest message, so that
        // resumed history is not checked.
        let from = if self.check.scanned == 0 || self.check.scanned > len {
            self.transcript.items.iter().rposition(|i| matches!(i, Item::User { .. })).unwrap_or(0)
        } else {
            self.check.scanned
        };
        self.check.scanned = len;
        let commits: Vec<String> = commits_in(&self.transcript.items[from..]).into_iter().filter(|h| self.check.seen.insert(h.clone())).collect();
        if let Some(id) = self.check.answering.take() {
            if !commits.is_empty() {
                self.record(Record::about(What::Fixed, id, ccx_workflow::spend::now_ms()));
            }
            return;
        }
        if commits.is_empty() {
            return;
        }
        // Whatever an earlier check found is about older work.
        self.check.found = None;
        if !ok || self.settings.commit_check == "off" {
            return;
        }
        let Some(checker) = self.checker() else { return };
        let request = claims::request(&asked(&self.transcript.items));
        let model = match self.agent {
            ccx_session::Agent::Codex => self.codex_model.clone().unwrap_or_default(),
            ccx_session::Agent::Claude => self.transcript.init.as_ref().map(|i| i.model.clone()).unwrap_or_default(),
        };
        let event = Record { at_ms: ccx_workflow::spend::now_ms(), id: ccx_workflow::spend::now_ms(), session: self.current_session_id().unwrap_or_default(), folder: ccx_history::project_of(&self.cwd).into(), model, commits: commits.clone(), ..Default::default() };
        let (uid, dir, log, turns) = (self.uid, self.cwd.clone(), self.check_log.clone(), self.turns);
        ccx_log::info!("commit check uid={uid} commits={}", commits.len());
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let shown = claims::show(&dir, &commits);
                    if shown.is_empty() {
                        return Ok(None);
                    }
                    let answer = checker.run(&claims::prompt(&request, &shown))?;
                    let event = Record { missing: answer.missing, cost_usd: answer.cost_usd, ..event };
                    if let Some(p) = log {
                        if let Err(e) = claims::append(&p, &event) {
                            ccx_log::warn!("commit check not recorded: {e}");
                        }
                    }
                    Ok::<_, String>(Some(event))
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.with_live(uid, |t| t.check_done(r, turns, cx));
            });
        })
        .detach();
    }

    /// The run that checks: the session's own agent, on the account retros run on.
    fn checker(&mut self) -> Option<Checker> {
        let cwd = std::env::temp_dir().join("ccx-check");
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        if self.agent == ccx_session::Agent::Codex {
            let program = if mock { self.opts.claude.clone() } else { ccx_proc::resolve_program(self.agent.cli()).unwrap_or_else(|| self.agent.cli().into()) };
            let model = Some(self.settings.retro_codex_model.clone()).filter(|m| !m.is_empty());
            return Some(Checker::Codex(CodexRetroRun { program, model, timeout: TIMEOUT, cwd }));
        }
        if let Err(e) = self.spend_gate(claims::BUDGET_USD) {
            ccx_log::info!("commit check not started: {e}");
            return None;
        }
        Some(Checker::Claude(ClaudeCheck {
            program: self.opts.claude.clone(),
            model: self.settings.commit_check_model.clone(),
            timeout: TIMEOUT,
            cwd,
            account: self.accounts.one_shot_pin(self.settings.retro_account),
            ledger: (!cfg!(test)).then(ccx_usage::default_path).flatten(),
            spend: (!cfg!(test)).then(ccx_workflow::spend::SpendLog::default_path).flatten(),
        }))
    }

    /// A check of this session came back. `turns` is how many it had when the check started.
    fn check_done(&mut self, r: Result<Option<Record>, String>, turns: u64, cx: &mut Context<Self>) {
        let event = match r {
            Ok(Some(e)) if !e.missing.is_empty() => e,
            Ok(_) => return,
            Err(e) => {
                ccx_log::warn!("commit check uid={} failed: {e}", self.uid);
                return;
            }
        };
        self.check.found = Some(Found { id: event.id, commits: event.commits, missing: event.missing });
        // By itself only when nothing has happened since: no new message, nothing queued or half typed.
        let typing = !self.composer.read(cx).text().trim().is_empty() || !self.attachments.is_empty();
        if self.settings.commit_check == "send" && self.turns == turns && !self.busy() && !self.turn_active && self.outbox.items.is_empty() && self.transcript.permissions.is_empty() && self.transcript.limit_hit.is_none() && !typing {
            self.send_found(cx);
        }
        cx.notify();
    }

    /// Send what the check found back to the session.
    pub(super) fn send_found(&mut self, cx: &mut Context<Self>) {
        let Some(found) = self.check.found.clone() else { return };
        let text = claims::send_back(&found.commits, &found.missing);
        // What is staged in the composer belongs to the next typed message.
        let staged = std::mem::take(&mut self.attachments);
        self.check.answering = Some(found.id);
        if self.submit(text, cx) {
            self.check.found = None;
            self.record(Record::about(What::Sent, found.id, ccx_workflow::spend::now_ms()));
        } else {
            self.check.answering = None;
        }
        self.attachments = staged;
        cx.notify();
    }

    fn dismiss_found(&mut self, cx: &mut Context<Self>) {
        if let Some(found) = self.check.found.take() {
            self.record(Record::about(What::Dismissed, found.id, ccx_workflow::spend::now_ms()));
        }
        cx.notify();
    }

    fn record(&self, event: Record) {
        if let Some(p) = &self.check_log {
            if let Err(e) = claims::append(p, &event) {
                ccx_log::warn!("commit check not recorded: {e}");
            }
        }
    }

    /// The card above the composer while what a check found waits for an answer.
    pub(super) fn check_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let found = self.check.found.as_ref().filter(|_| !self.busy())?;
        let n = found.missing.len();
        let short: Vec<&str> = found.commits.iter().map(|c| &c[..c.len().min(8)]).collect();
        let head = format!("Commit check of {}: {n} thing{} asked for {} not in the diff.", short.join(", "), if n == 1 { "" } else { "s" }, if n == 1 { "is" } else { "are" });
        let no = ui::button("check-no", "Not a gap", Kind::Ghost)
            .tooltip(ui::tip("Drop this. It is counted as a wrong flag, so you can see whether the check is worth keeping."))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_found(cx)));
        let go = ui::button("check-send", format!("Send to {}", self.agent.name()), Kind::Primary)
            .tooltip(ui::tip_owned(claims::send_back(&found.commits, &found.missing)))
            .on_click(cx.listener(|this, _, _, cx| this.send_found(cx)));
        let row = div()
            .flex()
            .items_start()
            .gap_2()
            .child(div().flex_1().min_w_0().flex().flex_col().gap_1().child(head).children(found.missing.iter().map(|m| div().text_sm().text_color(theme::dim()).child(format!("• {m}")))))
            .child(div().flex().flex_none().gap_1p5().child(no).child(go));
        Some(bottom_card(self.settings.width.px(), "check-in", theme::warn(), row))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::json;

    fn opts(cwd: PathBuf) -> Arc<Options> {
        opts_for(cwd, "simple")
    }

    fn opts_for(cwd: PathBuf, scenario: &str) -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd, env: vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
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

    /// A repository with one commit, and that commit's short hash.
    fn repo() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| assert!(ccx_git::run(dir.path(), args).unwrap().ok, "{args:?}");
        git(&["init", "-q"]);
        std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "feat: say hello"]);
        let head = ccx_git::run(dir.path(), &["rev-parse", "--short", "HEAD"]).unwrap().stdout.trim().to_owned();
        (dir, head)
    }

    fn committed(v: &mut ChatView, asked: &str, hash: &str) {
        v.transcript.push_user(asked);
        v.transcript.push_history_tool("c1", "Bash", json!({"command": "git commit -m 'feat: say hello'"}), Some(format!("[master {hash}] feat: say hello")), false);
    }

    #[test]
    fn only_commits_that_were_made_are_taken() {
        let mut t = ccx_session::Transcript::new(None);
        t.push_history_tool("1", "Bash", json!({"command": "git log --oneline"}), Some("[x abc1234] old".into()), false);
        t.push_history_tool("2", "Bash", json!({"command": "git commit -m x"}), Some("[master abc1234] x".into()), true);
        t.push_history_tool("3", "PowerShell", json!({"command": "rtk git commit -m y"}), Some("ok def5678".into()), false);
        assert_eq!(commits_in(&t.items), ["def5678"]);
    }

    /// A commit that misses something brings up the card; sending it back asks the session, records what happened, and
    /// the turn that answers is not checked again.
    #[gpui::test]
    fn gaps_are_shown_sent_back_and_recorded(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (dir, hash) = repo();
        let store = tempfile::tempdir().unwrap();
        let log = store.path().join("claims.jsonl");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(dir.path().to_owned())));
        view.update(cx, |v, cx| {
            v.check_log = Some(log.clone());
            committed(v, "say hello and goodbye", &hash);
            v.check_after_turn(true, cx);
            assert_eq!(v.check.found, None, "off unless turned on");
            v.check = CheckState::default();
            v.settings.commit_check = "show".into();
            committed(v, "say hello and goodbye", &hash);
            v.check_after_turn(true, cx);
        });
        wait(&view, cx, "gaps", |v| v.check.found.is_some());
        view.update(cx, |v, cx| {
            let found = v.check.found.clone().unwrap();
            assert_eq!((found.commits, found.missing), (vec![hash.clone()], vec!["Mock: something asked for is not in the diff.".to_owned()]));
            v.send_found(cx);
            assert_eq!(v.check.found, None);
            assert!(asked(&v.transcript.items).iter().all(|t| !t.starts_with(claims::MARKER)), "what ccx sent is not the request");
        });
        wait(&view, cx, "answered", |v| !v.busy() && v.check.answering.is_none());
        let events = claims::load(&log);
        assert_eq!(events.iter().map(|e| e.what).collect::<Vec<_>>(), [What::Checked, What::Sent], "no commit followed, so nothing was fixed");
        assert_eq!(events[0].commits, [hash]);
    }

    #[gpui::test]
    fn send_mode_sends_by_itself_and_a_commit_after_it_counts_as_fixed(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (dir, hash) = repo();
        let store = tempfile::tempdir().unwrap();
        let log = store.path().join("claims.jsonl");
        // A turn that waits for a permission, so the answer is still in flight when it is looked at.
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts_for(dir.path().to_owned(), "perm_allow")));
        view.update(cx, |v, cx| {
            v.check_log = Some(log.clone());
            v.settings.commit_check = "send".into();
            committed(v, "say hello and goodbye", &hash);
            v.check_after_turn(true, cx);
        });
        wait(&view, cx, "sent", |v| v.check.answering.is_some());
        view.update(cx, |v, cx| {
            v.transcript.push_history_tool("c2", "Bash", json!({"command": "git commit -m 'feat: bye'"}), Some("[master 1234567] feat: bye".into()), false);
            v.check_after_turn(true, cx);
            assert_eq!(v.check.answering, None);
        });
        cx.run_until_parked();
        let events = claims::load(&log);
        assert_eq!(events.iter().map(|e| e.what).collect::<Vec<_>>(), [What::Checked, What::Sent, What::Fixed], "one check, no second for the answer");
    }

    #[gpui::test]
    fn a_dismissed_flag_is_recorded_as_wrong(cx: &mut TestAppContext) {
        let store = tempfile::tempdir().unwrap();
        let log = store.path().join("claims.jsonl");
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts(std::env::temp_dir())));
        view.update(cx, |v, cx| {
            v.check_log = Some(log.clone());
            v.check.found = Some(Found { id: 7, commits: vec!["abc1234".into()], missing: vec!["x".into()] });
            v.dismiss_found(cx);
            assert_eq!(v.check.found, None);
        });
        assert_eq!(claims::load(&log).iter().map(|e| (e.what, e.id)).collect::<Vec<_>>(), [(What::Dismissed, 7)]);
    }
}
