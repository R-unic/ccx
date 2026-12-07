//! Remote Control state of one session (continue it from claude.ai or the phone app).

use serde_json::Value;

/// Remote Control state of one session. `wanted` is the user's choice and outlives the process: a respawned process
/// (account switch, model change, idle exit) is asked to turn it back on.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemoteControl {
    pub wanted: bool,
    /// Request id of the `remote_control` request awaiting its answer.
    pub pending: Option<String>,
    /// Last `bridge_state` (`connecting`, `connected`, `reconnecting`, `failed`, ...); empty while off.
    pub state: String,
    /// Where to continue the session (claude.ai / phone app).
    pub url: Option<String>,
    pub error: Option<String>,
}

impl RemoteControl {
    /// The request was sent to a live process.
    pub fn requested(&mut self, id: String, enabled: bool) {
        self.wanted = enabled;
        self.pending = Some(id);
        self.error = None;
        if enabled {
            if self.state.is_empty() {
                self.state = "connecting".into();
            }
        } else {
            self.state.clear();
            self.url = None;
        }
    }

    pub(super) fn answered(&mut self, success: bool, response: &Value) {
        self.pending = None;
        if !success {
            let msg = response["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("Remote Control request failed.");
            ccx_log::warn!("remote control failed: {}", ccx_log::clip(msg, 300));
            self.error = Some(msg.to_owned());
            self.wanted = false;
            self.state.clear();
            self.url = None;
            return;
        }
        if !self.wanted {
            return;
        }
        if let Some(u) = response["session_url"].as_str().filter(|u| !u.is_empty()) {
            self.url = Some(u.to_owned());
        }
        if self.state.is_empty() || self.state == "connecting" {
            self.state = if self.url.is_some() { "connected".into() } else { "connecting".into() };
        }
        ccx_log::info!("remote control on url={:?}", self.url);
    }

    pub(super) fn bridge_state(&mut self, state: &str, detail: Option<&str>) {
        ccx_log::info!("remote control bridge state={state} detail={detail:?}");
        if !self.wanted {
            return;
        }
        self.state = state.to_owned();
        if state == "failed" {
            self.error = Some(detail.unwrap_or("Remote Control disconnected.").to_owned());
        } else if state == "connected" {
            self.error = None;
        }
    }

    pub(super) fn process_ended(&mut self) {
        self.pending = None;
        self.state.clear();
        self.url = None;
    }

    /// Short status for the panel.
    pub fn label(&self) -> &'static str {
        match self.state.as_str() {
            _ if !self.wanted => "Off",
            "" => "On when the session starts",
            "connected" => "Connected",
            "failed" => "Failed",
            "reconnecting" => "Reconnecting…",
            "disconnected" => "Disconnected",
            _ => "Connecting…",
        }
    }
}
