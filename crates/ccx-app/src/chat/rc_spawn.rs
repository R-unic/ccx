//! M7: answering "start a new session" requests that the `UserPromptSubmit` hook forwards (see `new_session.rs`).

use super::*;
use crate::new_session::{Incoming, Reply};

impl ChatView {
    /// Listen for hook requests (real sessions only: mock runs and tests have no endpoint unless asked for).
    pub(super) fn start_new_session_server(&mut self, dir: &std::path::Path) {
        let w = self.waker.clone();
        match crate::new_session::serve(dir, move || w.wake()) {
            Ok(rx) => self.rc_new.rx = Some(rx),
            Err(e) => ccx_log::warn!("new-session listener: {e}"),
        }
    }

    /// Once per frame: answer sessions whose URL arrived, then start what was asked for since.
    pub(super) fn pump_new_sessions(&mut self, cx: &mut Context<Self>) {
        let mut waiting = std::mem::take(&mut self.rc_new.waiting);
        waiting.retain(|(uid, tx)| {
            let remote = if *uid == self.uid { Some(&self.transcript.remote) } else { self.parked.iter().find(|p| p.uid == *uid).map(|p| &p.transcript.remote) };
            match remote {
                None => {
                    let _ = tx.send(Reply::Refused("The new session was closed before it connected.".into()));
                    false
                }
                Some(r) if r.url.is_some() => {
                    let _ = tx.send(Reply::Started { url: r.url.clone() });
                    false
                }
                // Remote Control failed to come up: the session still exists, there is just no link.
                Some(r) if r.error.is_some() => {
                    let _ = tx.send(Reply::Started { url: None });
                    false
                }
                Some(_) => true,
            }
        });
        self.rc_new.waiting = waiting;
        while let Some(inc) = self.rc_new.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.start_from_remote(inc, cx);
        }
    }

    fn start_from_remote(&mut self, inc: Incoming, cx: &mut Context<Self>) {
        let Incoming { req, reply } = inc;
        let id = req.session_id.as_str();
        // The parent is a live session of ours; anything else (a CLI started elsewhere) is none of our business.
        let parent = if id.is_empty() {
            None
        } else if self.current_session_id().as_deref() == Some(id) {
            Some((self.mode, self.cwd.clone()))
        } else {
            self.parked.iter().find(|p| p.session_id().as_deref() == Some(id)).map(|p| (p.mode, p.cwd.clone()))
        };
        if !self.settings.rc_new_session {
            let _ = reply.send(Reply::Passthrough);
            return;
        }
        let Some((mode, cwd)) = parent else {
            let _ = reply.send(Reply::Passthrough);
            return;
        };
        // At the cap nothing is stopped for this: the user is away from the desk and must not lose a running session.
        let alive = self.parked.iter().filter(|p| p.alive()).count() + usize::from(self.session.as_ref().is_some_and(|s| s.is_alive()));
        if alive >= self.max_live {
            let kept = if req.prompt.is_empty() { String::new() } else { format!("\n\nNot sent:\n{}", req.prompt) };
            let _ = reply.send(Reply::Refused(format!("{} sessions are already running on the PC. Close one there (or raise the limit in Settings > Code) and try again.{kept}", self.max_live)));
            return;
        }
        ccx_log::info!("new session from remote: parent={id} mode={} chars={}", mode.as_str(), req.prompt.chars().count());
        let back = self.uid;
        self.new_session(cwd, cx);
        // The phone reaches Claude sessions only, whatever agent new sessions use here.
        self.agent = ccx_session::Agent::Claude;
        let uid = self.uid;
        // Never wider than the parent; never a skip-permissions mode (there is none to inherit).
        self.mode = mode;
        self.transcript.remote.wanted = true;
        let started = if req.prompt.is_empty() { self.ensure_session() } else { self.send_typed(req.prompt, cx); self.session.is_some() };
        // Park it: the window stays on what the user was looking at.
        self.switch_to(back, cx);
        if started {
            self.rc_new.waiting.push((uid, reply));
        } else {
            let _ = reply.send(Reply::Refused("The new session could not start. Look at the ccx window on the PC.".into()));
        }
        cx.notify();
    }
}
