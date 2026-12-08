//! X8: a session pinned to a stored account other than the active one runs through `cswap run`, so parallel sessions
//! draw from separate plan limits and a switch leaves pinned sessions (and their prompt caches) alone.
//!
//! Nothing pins without a click. A pin is saved per session id (number only) and applies on resume. A pinned launch that
//! fails shows cswap's own message and never falls back to another account by itself.

use super::*;
use ccx_session::Pin;

impl ChatView {
    /// The session's pin: as chosen in this window, else as saved for its session id. `None` follows the active account.
    pub(in crate::chat) fn session_pin(&self) -> Option<u32> {
        if self.accounts.has_pin_entry(self.uid) {
            return self.accounts.pin(self.uid);
        }
        self.current_session_id().and_then(|id| self.state.account_pin(&id))
    }

    /// Pinning is offered: cswap is there with more than one account, the folder is not in WSL (cswap's profiles do not
    /// reach a distro), and the session is not on an API key.
    pub(in crate::chat) fn can_pin(&self) -> bool {
        self.accounts.cswap_program().is_some()
            && self.accounts.account_count() > 1
            && ccx_proc::wsl::distro_of(&self.cwd).is_none()
            && self.transcript.init.as_ref().is_none_or(|i| matches!(i.api_key_source.as_str(), "" | "none"))
    }

    /// Titles of the live sessions running through `cswap run` on account `n`, in sidebar order.
    pub(in crate::chat) fn pinned_titles(&self, n: u32) -> Vec<String> {
        let uids = self.accounts.isolated_on(n);
        self.live_rows().into_iter().filter(|r| uids.contains(&r.0)).map(|r| r.2).collect()
    }

    /// Where "Move this session" goes: the account with the most room, when it is not the one this session is on.
    pub(in crate::chat) fn move_target(&self) -> Option<u32> {
        let mine = self.accounts.session_number(self.uid);
        self.accounts.best().map(|b| b.number).filter(|n| self.can_pin() && Some(*n) != mine)
    }

    /// Pin this session to account `pin`, or with `None` let it follow the active account. A live process moves at its
    /// next quiet moment (`restart_if_due`), with the cold-cache note.
    pub(in crate::chat) fn set_session_pin(&mut self, pin: Option<u32>) {
        ccx_log::info!("accounts: session uid={} pinned to {pin:?}", self.uid);
        self.accounts.set_pin(self.uid, pin);
        self.accounts.pin_failed.remove(&self.uid);
        self.save_pin();
    }

    /// Save the pin under the session id (a new session has none until its first `init`; `tag_session_account` calls
    /// this again then).
    pub(in crate::chat) fn save_pin(&mut self) {
        if !self.accounts.has_pin_entry(self.uid) {
            return;
        }
        let Some(id) = self.current_session_id() else { return };
        if self.state.set_account_pin(&id, self.accounts.pin(self.uid)) {
            self.save_state();
        }
    }

    /// Just before a spawn: route the process through `cswap run` when the session is pinned to an account that is not
    /// the active one. Returns what the process will run on (`None` before the first account list).
    pub(in crate::chat) fn pin_spawn(&mut self, cfg: &mut SessionConfig) -> Option<Run> {
        let mut pin = self.session_pin();
        if let Some(n) = pin {
            let why = if cfg.wsl_distro().is_some() {
                Some("its folder is in WSL")
            } else if self.accounts.cswap_program().is_none() {
                Some("cswap was not found")
            } else {
                None
            };
            if let Some(why) = why {
                // Said, not silent. Pinning is not offered there, so the pin is dropped rather than kept failing.
                self.transcript.push_notice(Notice::Info(format!("This session was pinned to account #{n}, but {why}: it now follows the active account.")));
                pin = None;
            }
        }
        self.accounts.set_pin(self.uid, pin);
        self.save_pin();
        let run = self.accounts.wanted(self.uid);
        if let (Some(r), Some(cswap)) = (run.filter(|r| r.isolated), self.accounts.cswap_program()) {
            cfg.pin = Some(Pin { cswap: cswap.to_owned(), account: r.account });
        }
        run
    }

    /// The process ended. One that ran through `cswap run` and failed shows cswap's last words and offers "Follow active"
    /// (the account chip); it never moves to another account by itself.
    pub(in crate::chat) fn pinned_exit(&mut self, code: Option<i32>) {
        let Some(r) = self.accounts.running(self.uid).filter(|r| r.isolated) else { return };
        self.accounts.set_running(self.uid, None);
        if matches!(code, Some(0) | None) {
            return;
        }
        let said: Vec<&str> = self.transcript.stderr_tail.iter().rev().map(|l| l.trim()).filter(|l| !l.is_empty()).take(3).collect();
        let said = said.into_iter().rev().collect::<Vec<_>>().join(" / ");
        let msg = if said.is_empty() { "no message".to_owned() } else { ccx_log::clip(&said, 300).to_string() };
        self.accounts.pin_failed.insert(self.uid, r.account);
        self.transcript.push_notice(Notice::Error(format!(
            "The session pinned to account #{} stopped ({msg}). It stays pinned; choose \"Follow active\" under the account chip to run it on the active account instead.",
            r.account
        )));
    }
}
