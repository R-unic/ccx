//! M8.3: answering Claude's `terminal_read` and `terminal_write` calls (`term_mcp.rs` carries them here). Each call is
//! for one session's own shell; it never starts a shell, and the CLI's permission card has already shown the exact
//! command or keys before the call arrives. A command goes through the same tracked run as the Run button, so its exit
//! code and output are exact; keys are typed and the answer is the screen once the output has been quiet for a moment.
//! Design: `docs/roadmap/terminal.md`.

use super::*;
use crate::term_mcp::{Call, Incoming};
use ccx_term::{Lang, Shell};
use std::sync::mpsc::Sender;

type Reply = Sender<Result<String, String>>;

/// What a call is waiting for.
pub(super) enum Wait {
    /// A tracked run with this id.
    Command { id: u64, command: String },
    /// Keys typed at this moment; done when the output has gone quiet.
    Keys { sent: Instant },
}

/// A call whose answer is not known yet. Dropping it (the shell ended) tells the caller so.
pub(super) struct Pending {
    cid: u64,
    wait: Wait,
    deadline: Instant,
    reply: Reply,
}

const POLL: Duration = Duration::from_millis(100);
/// Typed keys get at least this long to show an effect, then the output must have been quiet this long.
const KEYS_MIN: Duration = Duration::from_millis(300);
const KEYS_QUIET: Duration = Duration::from_millis(500);
/// Typed keys that produced no output at all are answered after this long.
const KEYS_SILENT: Duration = Duration::from_secs(2);
/// Lines of screen returned after typed keys.
const KEYS_SCREEN: usize = 40;

/// Filtered like the Run button's message, with the unfiltered text saved when something with information was dropped.
fn fitted(text: &str, command: &str, exit: i32) -> String {
    let f = ccx_filter::filter(crate::term_msg::filter_for(command), text, exit);
    let mut out = f.text.trim_end().to_owned();
    if f.lossy {
        if let Some(p) = crate::filter_cmd::tee(text.as_bytes()) {
            out.push_str(&format!("\n[full output: {}]", p.to_string_lossy().replace('\\', "/")));
        }
    }
    out
}

fn or_nothing(s: String) -> String {
    if s.is_empty() { "(nothing)".to_owned() } else { s }
}

impl ChatView {
    /// The inline `--mcp-config` for session `uid`, with the listener started on first use. `None` while the tools or
    /// the terminal are off, or if no listener could start.
    pub(super) fn term_mcp_config(&mut self, uid: u64) -> Option<String> {
        if !self.settings.terminal || !self.settings.terminal_tools {
            return None;
        }
        if self.term_mcp.is_none() {
            let w = self.waker.clone();
            match crate::term_mcp::serve(move || w.wake()) {
                Ok(s) => self.term_mcp = Some(s),
                Err(e) => {
                    ccx_log::warn!("terminal tools listener: {e}");
                    return None;
                }
            }
        }
        let exe = crate::hot::exe_path()?;
        Some(self.term_mcp.as_ref()?.config(&exe.to_string_lossy(), uid))
    }

    /// Once per frame: take the calls that arrived.
    pub(super) fn pump_term_calls(&mut self, cx: &mut Context<Self>) {
        while let Some(inc) = self.term_mcp.as_ref().and_then(|s| s.rx.try_recv().ok()) {
            self.term_call(inc, cx);
        }
    }

    fn term_call(&mut self, inc: Incoming, cx: &mut Context<Self>) {
        let Incoming { uid, call, reply } = inc;
        // Checked per call, not only at spawn: the switch also stops a session that already has the tools.
        if !self.settings.terminal || !self.settings.terminal_tools {
            let _ = reply.send(Err("Claude's terminal tools are turned off in ccx (Settings > Code).".into()));
            return;
        }
        // What Claude types appears where the user can see it.
        if !matches!(call, Call::Read { .. }) && self.uid == uid {
            self.terminal_open = true;
        }
        self.term_call_seq += 1;
        let seq = self.term_call_seq;
        let mut reply = Some(reply);
        let ran = self.with_session(uid, |this| match reply.take() {
            Some(r) => this.term_call_in(seq, call, r, cx),
            None => {}
        });
        if let (None, Some(r)) = (ran, reply) {
            let _ = r.send(Err("That session has been closed.".into()));
        }
        cx.notify();
    }

    /// `self` is the session the call is for.
    fn term_call_in(&mut self, seq: u64, call: Call, reply: Reply, cx: &mut Context<Self>) {
        let Some(slot) = &mut self.term else {
            let _ = reply.send(Err("This session has no shell yet. Ask the user to open the terminal panel (Ctrl+`) and start one; these tools never start a shell themselves.".into()));
            return;
        };
        let term = slot.view.read(cx).term.clone();
        if term.exited().is_some() {
            let _ = reply.send(Err("The shell has ended. Ask the user to start a new one with New shell in the terminal panel.".into()));
            return;
        }
        let (wait, timeout) = match call {
            Call::Read { lines } => {
                let running = if term.running().is_some() { "yes" } else { "no" };
                let code = slot.last_exit.map_or("none yet".to_owned(), |c| c.to_string());
                let text = or_nothing(fitted(&term.tail_text(lines), "", 0));
                let _ = reply.send(Ok(format!("running: {running}\nlast exit code: {code}\n---\n{text}")));
                return;
            }
            Call::Command { command, timeout } => {
                let lang = match term.shell() {
                    Shell::PowerShell => Lang::PowerShell,
                    Shell::GitBash => Lang::Bash,
                    Shell::Wsl(_) => {
                        let _ = reply.send(Err("This shell runs in WSL, where a command's end cannot be tracked. Use `keys` with `enter` instead.".into()));
                        return;
                    }
                };
                match term.run(lang, &command) {
                    Ok(id) => (Wait::Command { id, command }, timeout),
                    Err(e) => {
                        let _ = reply.send(Err(format!("Could not run it: {e}. If a command is still running, wait for it, or interrupt it with `interrupt: true`.")));
                        return;
                    }
                }
            }
            Call::Keys { keys, timeout } => {
                term.write(keys.into_bytes());
                (Wait::Keys { sent: Instant::now() }, timeout)
            }
        };
        slot.calls.push(Pending { cid: seq, wait, deadline: Instant::now() + timeout, reply });
        let uid = self.uid;
        self.poll_term_call_later(uid, seq, cx);
    }

    fn poll_term_call_later(&mut self, uid: u64, seq: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(POLL).await;
            match this.update(cx, |this, cx| this.poll_term_call(uid, seq, cx)) {
                Ok(true) => continue,
                _ => break,
            }
        })
        .detach();
    }

    /// One check of a waiting call; false once it is answered (or its shell, which answers it, is gone).
    pub(super) fn poll_term_call(&mut self, uid: u64, seq: u64, cx: &mut Context<Self>) -> bool {
        self.with_session(uid, |this| {
            let Some(slot) = &mut this.term else { return false };
            let Some(i) = slot.calls.iter().position(|c| c.cid == seq) else { return false };
            let term = slot.view.read(cx).term.clone();
            let expired = Instant::now() >= slot.calls[i].deadline;
            let answer: Option<Result<String, String>> = match &slot.calls[i].wait {
                Wait::Command { id, command } => {
                    if term.running() == Some(*id) {
                        match term.poll_run() {
                            Some(r) => {
                                slot.last_exit = r.exit;
                                let code = r.exit.unwrap_or(-1);
                                let head = if code == 0 { "exit code: 0".to_owned() } else { format!("exit code: {code} (failed)") };
                                Some(Ok(format!("{head}\n---\n{}", or_nothing(fitted(&r.output, command, code)))))
                            }
                            None if expired => {
                                let out = term.snapshot_run().map(|r| r.output).unwrap_or_default();
                                // Not tracked any more: it keeps running, and the next run may start.
                                term.forget_run();
                                Some(Ok(format!("still running when the wait ended; it keeps running in the terminal and its exit code will not be reported. Check it with terminal_read, or interrupt it with terminal_write `interrupt: true`.\noutput so far:\n---\n{}", or_nothing(fitted(&out, command, 0)))))
                            }
                            None => None,
                        }
                    } else {
                        Some(Err("The command is no longer tracked (the user may have dropped it). Use terminal_read to see the terminal.".into()))
                    }
                }
                Wait::Keys { sent } => {
                    // Quiet means it printed something and then stopped; a program that prints nothing at all
                    // (a silent read, a shell still starting) gets `KEYS_SILENT` before the screen is returned as is.
                    let (since, idle) = (sent.elapsed(), term.idle_for());
                    let quiet = since >= KEYS_MIN && idle >= KEYS_QUIET && (idle < since || since >= KEYS_SILENT);
                    (quiet || expired).then(|| Ok(format!("typed. the terminal now shows:\n---\n{}", or_nothing(fitted(&term.tail_text(KEYS_SCREEN), "", 0)))))
                }
            };
            match answer {
                Some(a) => {
                    let c = slot.calls.remove(i);
                    let _ = c.reply.send(a);
                    false
                }
                None => true,
            }
        })
        .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use core::prelude::v1::test;
    use gpui::{TestAppContext, VisualTestContext};
    use serde_json::{json, Value};
    use std::thread::JoinHandle;

    type Answer = Result<String, String>;

    fn opts() -> Arc<Options> {
        let exe = crate::test_mock::exe("mock-claude");
        Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None })
    }

    /// A window with the tools on, a shell started, and the listener's port and this session's secret.
    fn setup(cx: &mut TestAppContext) -> (Entity<ChatView>, &mut VisualTestContext, u16, String) {
        // A test runner may have disabled Ctrl+C for this process, and the shell inherits that (see `ccx-term` tests).
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleCtrlHandler(handler: *const core::ffi::c_void, add: i32) -> i32;
        }
        // SAFETY: a null handler with `add` false only restores the default Ctrl+C handling of this process.
        unsafe { SetConsoleCtrlHandler(std::ptr::null(), 0) };
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        let (port, secret) = view.update_in(cx, |v, window, cx| {
            v.settings.terminal = true;
            v.settings.terminal_tools = true;
            let cfg = v.term_mcp_config(v.uid).expect("the tools are on");
            let c: Value = serde_json::from_str(&cfg).unwrap();
            let env = &c["mcpServers"][crate::term_mcp::SERVER]["env"];
            v.toggle_terminal(window, cx);
            (env[crate::term_mcp::PORT_ENV].as_str().unwrap().parse::<u16>().unwrap(), env[crate::term_mcp::SECRET_ENV].as_str().unwrap().to_owned())
        });
        // The first command waits for PowerShell to start (seconds on a cold machine); the tests measure what follows.
        let h = call(port, &secret, "terminal_write", json!({ "command": "Write-Output 'ready'", "timeout_secs": 60 }));
        assert_eq!(answered(&view, cx, h), Ok("exit code: 0\n---\nready".to_owned()));
        (view, cx, port, secret)
    }

    /// What the CLI's `ccx mcp` does for one tool call, on its own thread.
    fn call(port: u16, secret: &str, tool: &'static str, args: Value) -> JoinHandle<Answer> {
        let secret = secret.to_owned();
        std::thread::spawn(move || crate::term_mcp::ask(port, &secret, tool, &args))
    }

    /// Drive the window until the call is answered. The test clock does not run the 100 ms timers, so poll here.
    fn answered(view: &Entity<ChatView>, cx: &mut VisualTestContext, h: JoinHandle<Answer>) -> Answer {
        let end = Instant::now() + Duration::from_secs(40);
        while !h.is_finished() {
            cx.run_until_parked();
            view.update(cx, |v, cx| {
                v.pump(cx);
                let uid = v.uid;
                let ids: Vec<u64> = v.term.as_ref().map(|t| t.calls.iter().map(|c| c.cid).collect()).unwrap_or_default();
                for id in ids {
                    v.poll_term_call(uid, id, cx);
                }
            });
            assert!(Instant::now() < end, "timed out waiting for the answer");
            std::thread::sleep(Duration::from_millis(20));
        }
        h.join().unwrap()
    }

    #[gpui::test]
    fn a_command_returns_its_exit_code_and_output_and_opens_the_panel(cx: &mut TestAppContext) {
        let (view, cx, port, secret) = setup(cx);
        view.update(cx, |v, _| v.terminal_open = false);
        let h = call(port, &secret, "terminal_write", json!({ "command": "Write-Output 'hi there'" }));
        assert_eq!(answered(&view, cx, h), Ok("exit code: 0\n---\nhi there".to_owned()));
        view.read_with(cx, |v, _| assert!(v.terminal_open, "what Claude types is shown"));
        let h = call(port, &secret, "terminal_write", json!({ "command": "cmd /c exit 4" }));
        assert_eq!(answered(&view, cx, h), Ok("exit code: 4 (failed)\n---\n(nothing)".to_owned()));
    }

    #[gpui::test]
    fn read_shows_the_screen_whether_a_command_runs_and_the_last_exit_code(cx: &mut TestAppContext) {
        let (view, cx, port, secret) = setup(cx);
        let h = call(port, &secret, "terminal_write", json!({ "command": "Write-Output 'marker-xyz'; cmd /c exit 3" }));
        answered(&view, cx, h).unwrap();
        let h = call(port, &secret, "terminal_read", json!({ "lines": 20 }));
        let text = answered(&view, cx, h).unwrap();
        assert!(text.starts_with("running: no\nlast exit code: 3\n---\n"), "{text}");
        assert!(text.contains("marker-xyz"), "{text}");
    }

    #[gpui::test]
    fn keys_answer_a_prompt_and_the_reply_is_the_screen(cx: &mut TestAppContext) {
        let (view, cx, port, secret) = setup(cx);
        let h = call(port, &secret, "terminal_write", json!({ "keys": "Write-Output ('ke' + 'yed')", "enter": true, "timeout_secs": 20 }));
        let text = answered(&view, cx, h).unwrap();
        assert!(text.starts_with("typed. the terminal now shows:\n---\n") && text.contains("keyed"), "{text}");
    }

    /// A command that outlives the wait is reported as still running, keeps running, and the terminal is free again.
    #[gpui::test]
    fn a_command_that_outlives_the_wait_keeps_running_and_frees_the_terminal(cx: &mut TestAppContext) {
        let (view, cx, port, secret) = setup(cx);
        let h = call(port, &secret, "terminal_write", json!({ "command": "Write-Output 'listening'; Start-Sleep 60", "timeout_secs": 8 }));
        let text = answered(&view, cx, h).unwrap();
        assert!(text.starts_with("still running when the wait ended") && text.contains("listening"), "{text}");
        let term = view.read_with(cx, |v, cx| v.term.as_ref().unwrap().view.read(cx).term.clone());
        assert!(term.running().is_none(), "no longer tracked");
        // `interrupt` ends it; the next command runs.
        let h = call(port, &secret, "terminal_write", json!({ "interrupt": true, "timeout_secs": 10 }));
        answered(&view, cx, h).unwrap();
        let h = call(port, &secret, "terminal_write", json!({ "command": "Write-Output 'free'" }));
        assert_eq!(answered(&view, cx, h), Ok("exit code: 0\n---\nfree".to_owned()));
    }

    /// A second command while one runs is refused with what to do, and the first is untouched.
    #[gpui::test]
    fn a_command_while_another_runs_is_refused(cx: &mut TestAppContext) {
        let (view, cx, port, secret) = setup(cx);
        let first = call(port, &secret, "terminal_write", json!({ "command": "Start-Sleep 60", "timeout_secs": 30 }));
        let end = Instant::now() + Duration::from_secs(20);
        while view.read_with(cx, |v, cx| v.term.as_ref().is_none_or(|t| t.view.read(cx).term.running().is_none())) {
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
            assert!(Instant::now() < end, "the first command never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        let second = call(port, &secret, "terminal_write", json!({ "command": "Write-Output 2" }));
        let err = answered(&view, cx, second).unwrap_err();
        assert!(err.starts_with("Could not run it: a command is already running"), "{err}");
        view.update(cx, |v, _| v.term = None);
        assert!(first.join().unwrap().is_err(), "closing the shell answers the waiting call");
    }

    #[gpui::test]
    fn off_no_shell_and_other_sessions_are_refused(cx: &mut TestAppContext) {
        let (view, cx, port, secret) = setup(cx);
        // Another session's secret reaches only that session: there is none with this uid.
        let stranger = secret.rsplit_once('.').map(|(t, _)| format!("{t}.9999")).unwrap();
        let h = call(port, &stranger, "terminal_read", json!({}));
        assert_eq!(answered(&view, cx, h), Err("That session has been closed.".to_owned()));
        // No shell: it is not started for Claude.
        view.update(cx, |v, _| v.term = None);
        let h = call(port, &secret, "terminal_read", json!({}));
        assert!(answered(&view, cx, h).unwrap_err().starts_with("This session has no shell yet"));
        // The switch also stops a session that already has the tools.
        view.update(cx, |v, _| v.settings.terminal_tools = false);
        let h = call(port, &secret, "terminal_read", json!({}));
        assert_eq!(answered(&view, cx, h), Err("Claude's terminal tools are turned off in ccx (Settings > Code).".to_owned()));
    }

    #[gpui::test]
    fn no_config_is_made_while_the_tools_or_the_terminal_are_off(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts()));
        view.update(cx, |v, _| {
            assert_eq!(v.term_mcp_config(v.uid), None, "off by default");
            v.settings.terminal_tools = true;
            v.settings.terminal = false;
            assert_eq!(v.term_mcp_config(v.uid), None, "needs the terminal");
            assert!(v.term_mcp.is_none(), "and starts no listener");
        });
    }
}
