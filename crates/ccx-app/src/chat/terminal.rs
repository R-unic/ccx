//! M8: the side terminal. One shell per session, started on first use in the session's folder; the panel sits on the
//! right between the chat column and the context panel. A Run button on shell code blocks types the block into the
//! shell and, when it ends, sends Claude the command, exit code and filtered output as the next message
//! (`term_msg.rs`). Design: `docs/roadmap/terminal.md`.

use super::*;
use crate::term_msg;
use crate::term_view::{RunStrip, TermEvent, TerminalView};
use ccx_term::{Lang, RunReport, Shell};

/// A command started from a code block whose result has not been sent yet.
struct ActiveRun {
    id: u64,
    lang: Lang,
}

/// A session's shell (swapped with the rest of `LiveSession`).
pub(super) struct TermSlot {
    pub(super) view: Entity<TerminalView>,
    run: Option<ActiveRun>,
    /// Exit code of the last command that ended with a tracked run (Run button or Claude's own), for `terminal_read`.
    pub(super) last_exit: Option<i32>,
    /// Claude's tool calls waiting on this shell (`terminal_mcp.rs`). Dropped with the shell, which answers them.
    pub(super) calls: Vec<super::terminal_mcp::Pending>,
    _sub: Subscription,
}

/// How often a run in progress is checked for its end. Nothing runs while no command was started from a block.
const POLL: Duration = Duration::from_millis(100);

impl ChatView {
    fn shell_for(&self) -> Shell {
        match ccx_proc::wsl::distro_of(&self.cwd) {
            Some(d) => Shell::Wsl(d),
            None => Shell::from_name(&self.settings.terminal_shell),
        }
    }

    /// The shell of the session on screen, started if it was not yet.
    fn ensure_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<TerminalView>> {
        if let Some(t) = &self.term {
            return Some(t.view.clone());
        }
        let view = match TerminalView::start(self.shell_for(), self.cwd.clone(), self.settings.env.clone(), cx) {
            Ok(v) => v,
            Err(e) => {
                self.toast(Notice::Error(format!("The terminal could not start: {e}")));
                cx.notify();
                return None;
            }
        };
        let uid = self.uid;
        let sub = cx.subscribe_in(&view, window, move |this, _, ev: &TermEvent, window, cx| this.term_event(uid, ev, window, cx));
        self.term = Some(TermSlot { view: view.clone(), run: None, last_exit: None, calls: Vec::new(), _sub: sub });
        Some(view)
    }

    /// Run `f` as session `uid` (the one on screen, or a parked one swapped in for the call).
    pub(super) fn with_session<R>(&mut self, uid: u64, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if self.uid == uid {
            return Some(f(self));
        }
        let mut parked = std::mem::take(&mut self.parked);
        let Some(i) = parked.iter().position(|p| p.uid == uid) else {
            self.parked = parked;
            return None;
        };
        let p = &mut parked[i];
        swap_live!(self, p);
        let r = f(self);
        let p = &mut parked[i];
        swap_live!(self, p);
        // The call may have parked something itself: keep it.
        parked.append(&mut self.parked);
        self.parked = parked;
        Some(r)
    }

    /// Ctrl+` and the header button: show or hide the panel. Showing starts the session's shell if needed.
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.terminal {
            return;
        }
        if self.terminal_open {
            self.terminal_open = false;
            window.focus(&self.composer.focus_handle(cx));
        } else if let Some(v) = self.ensure_terminal(window, cx) {
            self.terminal_open = true;
            let h = v.read(cx).focus_handle().clone();
            window.focus(&h);
        }
        cx.notify();
    }

    fn term_event(&mut self, uid: u64, ev: &TermEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            TermEvent::Close => {
                if self.uid == uid {
                    self.terminal_open = false;
                    window.focus(&self.composer.focus_handle(cx));
                }
            }
            TermEvent::Restart => {
                if self.uid == uid {
                    // Dropping the slot ends the old shell and its tree.
                    self.term = None;
                    if let Some(v) = self.ensure_terminal(window, cx) {
                        let h = v.read(cx).focus_handle().clone();
                        window.focus(&h);
                    }
                }
            }
            TermEvent::SendNow => {
                self.with_session(uid, |this| this.send_run_now(cx));
            }
            TermEvent::DontSend => {
                self.with_session(uid, |this| this.drop_run(cx));
            }
        }
        cx.notify();
    }

    /// Run button on a shell code block (`md_view::RunHandler`): open the panel, run the block, send the result
    /// when it ends.
    pub(super) fn run_in_terminal(&mut self, info: &str, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lang) = Lang::from_fence(info) else { return };
        if !self.settings.terminal {
            return;
        }
        if self.term.as_ref().is_some_and(|t| t.run.is_some()) {
            self.toast(Notice::Warn("A command from a code block is still running in the terminal. Send its output or choose Don't send first.".into()));
            self.terminal_open = true;
            cx.notify();
            return;
        }
        let Some(view) = self.ensure_terminal(window, cx) else { return };
        self.terminal_open = true;
        let term = view.read(cx).term.clone();
        match term.run(lang, code) {
            Ok(id) => {
                if let Some(t) = &mut self.term {
                    t.run = Some(ActiveRun { id, lang });
                }
                let command = code.to_owned();
                view.update(cx, |v, cx| v.set_strip(Some(RunStrip { command }), cx));
                let h = view.read(cx).focus_handle().clone();
                window.focus(&h);
                self.poll_run_later(self.uid, id, cx);
            }
            Err(e) => self.toast(Notice::Error(format!("Could not run it in the terminal: {e}"))),
        }
        cx.notify();
    }

    fn poll_run_later(&mut self, uid: u64, id: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            match this.update(cx, |this, cx| this.poll_run(uid, id, cx)) {
                Ok(true) => continue,
                _ => break,
            }
        })
        .detach();
    }

    /// One check of a run; false once it is over (sent, dropped or its session gone).
    fn poll_run(&mut self, uid: u64, id: u64, cx: &mut Context<Self>) -> bool {
        self.with_session(uid, |this| {
            let Some(slot) = &this.term else { return false };
            let Some(run) = slot.run.as_ref().filter(|r| r.id == id) else { return false };
            let (lang, term) = (run.lang, slot.view.read(cx).term.clone());
            match term.poll_run() {
                Some(report) => {
                    this.finish_run(report, lang, cx);
                    false
                }
                None => true,
            }
        })
        .unwrap_or(false)
    }

    fn send_run_now(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = &self.term else { return };
        let Some(lang) = slot.run.as_ref().map(|r| r.lang) else { return };
        let term = slot.view.read(cx).term.clone();
        if let Some(report) = term.snapshot_run() {
            self.finish_run(report, lang, cx);
        }
    }

    fn drop_run(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = &mut self.term else { return };
        slot.run = None;
        let view = slot.view.clone();
        view.read(cx).term.forget_run();
        view.update(cx, |v, cx| v.set_strip(None, cx));
    }

    /// The command ended (or "Send output now"): the message to Claude, and the run is over.
    fn finish_run(&mut self, report: RunReport, lang: Lang, cx: &mut Context<Self>) {
        if let (Some(slot), Some(code)) = (&mut self.term, report.exit) {
            slot.last_exit = Some(code);
        }
        let msg = term_msg::build(&term_msg::Run { lang, command: &report.command, exit: report.exit, output: &report.output });
        let text = if msg.lossy {
            match crate::filter_cmd::tee(report.output.as_bytes()) {
                Some(p) => msg.with_full_output(&p.to_string_lossy().replace('\\', "/")).text,
                None => msg.text,
            }
        } else {
            msg.text
        };
        self.drop_run(cx);
        self.deliver_text(text, cx);
    }

    /// Send `text` as the next message: at once when the session is idle and nothing is queued, otherwise behind
    /// what is already waiting (a running turn, a paused queue).
    pub(super) fn deliver_text(&mut self, text: String, cx: &mut Context<Self>) {
        let idle = !self.busy() && !self.preparing && self.outbox.items.is_empty() && self.outbox.paused.is_none();
        self.outbox.items.push(outbox::Queued { text, attachments: Vec::new() });
        if idle {
            self.send_next_queued(cx);
        } else {
            self.schedule_flush(cx);
        }
        cx.notify();
    }

    /// The terminal panel is on screen.
    pub(super) fn terminal_shown(&self) -> bool {
        self.terminal_open && self.settings.terminal
    }

    /// The panel, or a start button when this session has no shell yet.
    pub(super) fn terminal_panel(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.terminal_shown() {
            return None;
        }
        let body = match &self.term {
            Some(t) => AnyView::from(t.view.clone()).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(theme::dim())
                .child("No shell in this session yet")
                .child(ui::button("term-start", "Start a shell", ui::Kind::Secondary).on_click(cx.listener(|this, _, w, cx| {
                    this.terminal_open = false;
                    this.toggle_terminal(w, cx);
                })))
                .into_any_element(),
        };
        Some(div().flex_none().w(ui::px(width)).h_full().border_l_1().border_color(theme::divider()).bg(theme::panel()).font_family(ui::SANS).child(body).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};

    fn opts(scenario: &str) -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    fn wait(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            cx.run_until_parked();
            view.update(cx, |v, cx| {
                v.pump(cx);
                // The test clock does not run the 100 ms timer that checks a run, so check it here.
                if let Some(id) = v.term.as_ref().and_then(|t| t.run.as_ref()).map(|r| r.id) {
                    v.poll_run(v.uid, id, cx);
                }
            });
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

    fn run(view: &Entity<ChatView>, cx: &mut VisualTestContext, info: &'static str, code: &'static str) {
        view.update_in(cx, |v, window, cx| v.run_in_terminal(info, code, window, cx));
    }

    /// The whole round trip, started the moment the shell is created: the block runs, and when it ends Claude gets the
    /// command, exit code and output as the next message.
    #[gpui::test]
    fn finished_block_sends_command_exit_code_and_output(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        run(&view, cx, "powershell", "Write-Output 'hi there'");
        wait(&view, cx, "the output message", |v| !users(v).is_empty());
        view.read_with(cx, |v, _| {
            assert_eq!(users(v), ["I ran this in the terminal. It finished with exit code 0:\n\n```powershell\nWrite-Output 'hi there'\n```\n\nOutput:\n\n```\nhi there\n```"]);
            assert!(v.terminal_open && v.term.as_ref().is_some_and(|t| t.run.is_none()), "the run is over, the panel stays");
        });
    }

    #[gpui::test]
    fn failed_block_reports_its_exit_code(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        run(&view, cx, "ps1", "cmd /c exit 4");
        wait(&view, cx, "the failure message", |v| !users(v).is_empty());
        view.read_with(cx, |v, _| {
            assert_eq!(users(v), ["I ran this in the terminal. It failed with exit code 4:\n\n```powershell\ncmd /c exit 4\n```\n\nIt printed nothing."]);
        });
    }

    /// "Send output now" on a command that never ends sends what it printed so far, says it is still running, and
    /// frees the terminal for the next block.
    #[gpui::test]
    fn send_now_sends_the_output_so_far(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        run(&view, cx, "powershell", "Write-Output 'listening'; Start-Sleep 60");
        let term = view.read_with(cx, |v, cx| v.term.as_ref().unwrap().view.read(cx).term.clone());
        let t2 = term.clone();
        wait(&view, cx, "the first output", move |_| t2.snapshot_run().is_some_and(|r| r.output.contains("listening")));
        view.update(cx, |v, cx| v.send_run_now(cx));
        wait(&view, cx, "the message", |v| !users(v).is_empty());
        view.read_with(cx, |v, _| {
            assert_eq!(users(v), ["I ran this in the terminal and it is still running. The output so far:\n\n```powershell\nWrite-Output 'listening'; Start-Sleep 60\n```\n\nOutput:\n\n```\nlistening\n```"]);
            assert!(v.term.as_ref().is_some_and(|t| t.run.is_none()));
        });
        assert!(term.snapshot_run().is_none());
    }

    #[gpui::test]
    fn dont_send_drops_the_run_and_sends_nothing(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        run(&view, cx, "powershell", "Start-Sleep 60");
        view.update(cx, |v, cx| v.drop_run(cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(users(v).is_empty() && v.outbox.items.is_empty());
            assert!(v.term.as_ref().is_some_and(|t| t.run.is_none()));
        });
    }

    /// While a turn runs the result waits in the queue, behind what is already there, and goes out after the turn.
    #[gpui::test]
    fn result_is_queued_behind_a_running_turn(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("stream:40,simple")));
        view.update(cx, |v, cx| {
            v.submit("first".into(), cx);
            assert!(v.busy());
            v.deliver_text("from the terminal".into(), cx);
            assert_eq!(v.outbox.items.len(), 1, "queued, not sent");
        });
        wait(&view, cx, "both turns done", |v| v.turns == 2 && !v.busy() && !v.turn_active);
        view.read_with(cx, |v, _| assert_eq!(users(v), ["first", "from the terminal"]));
    }

    #[gpui::test]
    fn a_second_run_is_refused_while_one_is_pending(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        run(&view, cx, "powershell", "Start-Sleep 60");
        let id = view.read_with(cx, |v, _| v.term.as_ref().unwrap().run.as_ref().unwrap().id);
        run(&view, cx, "powershell", "Write-Output 2");
        view.read_with(cx, |v, _| assert_eq!(v.term.as_ref().unwrap().run.as_ref().unwrap().id, id));
    }

    #[gpui::test]
    fn other_languages_and_the_off_switch_do_nothing(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts("simple")));
        run(&view, cx, "rust", "fn main() {}");
        view.read_with(cx, |v, _| assert!(v.term.is_none() && !v.terminal_open));
        view.update(cx, |v, _| v.settings.terminal = false);
        run(&view, cx, "bash", "ls");
        view.read_with(cx, |v, _| assert!(v.term.is_none() && !v.terminal_open));
    }
}
