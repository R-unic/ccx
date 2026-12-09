//! X6: the MCP servers a session disconnected are remembered per session (by name, under its id in `state.json`), and
//! turned off again whenever that session's process restarts or the session is resumed.
//!
//! Claude Code also saves a disconnect for the folder, and another session in the folder can reconnect the server, so
//! a restart alone does not bring this session's choice back. Nothing here connects a server: it only repeats the
//! user's own disconnects, once per process, and says so.

use super::*;

impl ChatView {
    /// A process is about to start: a resumed session takes its saved list back, and the new process is asked afresh.
    /// A session with no id yet keeps what was chosen so far (a server turned off before the first message).
    pub(super) fn load_mcp_off(&mut self, resume: Option<&str>) {
        self.mcp_off_sent.clear();
        if let Some(id) = resume {
            self.mcp_off = self.state.mcp_off(id);
        }
    }

    /// The user disconnected (`enabled == false`) or reconnected a server of this session.
    pub(super) fn note_mcp_toggle(&mut self, server: &str, enabled: bool) {
        if enabled {
            self.mcp_off.remove(server);
            self.mcp_off_sent.remove(server);
        } else {
            self.mcp_off.insert(server.to_owned());
            self.mcp_off_sent.insert(server.to_owned()); // the user's own request is already on its way
        }
        self.save_mcp_off();
    }

    /// Write the list under the session id; a session with no id yet is saved once its first `init` names it.
    pub(super) fn save_mcp_off(&mut self) {
        let Some(id) = self.current_session_id() else { return };
        if self.state.set_mcp_off(&id, &self.mcp_off) {
            self.save_state();
        }
    }

    /// Servers of this session's list that the running process still reports as connected and has not been asked about.
    fn mcp_to_disconnect(&self) -> Vec<String> {
        self.transcript.mcp_servers().iter().filter(|m| m.status == "connected" && self.mcp_off.contains(&m.name) && !self.mcp_off_sent.contains(&m.name)).map(|m| m.name.clone()).collect()
    }

    /// After the process reported its servers (at start, and after each turn): disconnect the ones this session had
    /// turned off. Free when the list is empty. A refusal shows in the transcript like any other toggle.
    pub(super) fn apply_mcp_off(&mut self) {
        if self.mcp_off.is_empty() || !self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return;
        }
        let todo = self.mcp_to_disconnect();
        if todo.is_empty() {
            return;
        }
        let mut done = Vec::new();
        for name in todo {
            if self.session.as_ref().is_some_and(|s| s.set_mcp_server(&name, false).is_ok()) {
                self.mcp_off_sent.insert(name.clone());
                done.push(name);
            }
        }
        if !done.is_empty() {
            self.transcript.push_notice(Notice::Info(format!("Disconnected again for this session, as you had it: {}.", done.join(", "))));
        }
    }
}
