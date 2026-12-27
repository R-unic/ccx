//! What a transcript knows about its running process that the session's history file does not say. It travels with
//! the process when another ccx build takes it over.

use super::{peers::Waiting, ContextUsage, Grace, RemoteControl, Speed, Transcript};
use ccx_proto::{BackgroundTask, InitInfo, NamedItem, RateLimit, TurnResult};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Every field has a default, so builds that differ in what they carry can still hand over.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Carried {
    init: Option<InitInfo>,
    rate_limits: HashMap<String, RateLimit>,
    grace: Option<Grace>,
    last_result: Option<TurnResult>,
    ledger: ccx_usage::SessionLedger,
    /// Seconds since `last_result` arrived (an `Instant` means nothing in another process).
    result_age: Option<u64>,
    speed: Speed,
    context_tokens: u64,
    baseline_context: u64,
    context_window: u64,
    context_usage: Option<ContextUsage>,
    background: Vec<BackgroundTask>,
    background_since: HashMap<String, std::time::SystemTime>,
    task_outputs: HashMap<String, String>,
    commands: Vec<String>,
    ai_title: Option<String>,
    title_requested: bool,
    remote: RemoteControl,
    mcp_status: Option<Vec<NamedItem>>,
    held: Vec<ccx_proto::peer::PeerHold>,
    /// Idle subscriptions: the call, the session waited for and the seconds since.
    idle_waits: Vec<(String, String, u64)>,
    /// Messages awaiting an answer, in the same form.
    reply_waits: Vec<(String, String, u64)>,
}

impl Carried {
    /// The id the process reported, if it has reported one.
    pub fn session_id(&self) -> Option<&str> {
        self.init.as_ref().map(|i| i.session_id.as_str()).filter(|s| !s.is_empty())
    }
}

impl Transcript {
    /// The MCP servers as last reported: the `mcp_status` answer, else what `system/init` listed.
    pub fn mcp_servers(&self) -> &[NamedItem] {
        self.mcp_status.as_deref().or_else(|| self.init.as_ref().map(|i| i.mcp_servers.as_slice())).unwrap_or_default()
    }

    pub fn carry(&self) -> Carried {
        Carried {
            init: self.init.clone(),
            rate_limits: self.rate_limits.clone(),
            grace: self.grace.clone(),
            last_result: self.last_result.clone(),
            ledger: self.ledger.clone(),
            result_age: self.last_result_at.map(|at| at.elapsed().as_secs()),
            speed: self.speed,
            context_tokens: self.context_tokens,
            baseline_context: self.baseline_context,
            context_window: self.context_window,
            context_usage: self.context_usage.clone(),
            background: self.background.clone(),
            background_since: self.background_since.clone(),
            task_outputs: self.task_outputs.clone(),
            commands: self.commands.clone(),
            ai_title: self.ai_title.clone(),
            title_requested: self.title_requested,
            remote: self.remote.clone(),
            mcp_status: self.mcp_status.clone(),
            held: self.held.clone(),
            idle_waits: self.carried_waits(false),
            reply_waits: self.carried_waits(true),
        }
    }

    /// Apply on top of the rows loaded from history. The carried task list is the process's own, so it replaces the
    /// one guessed from the history file.
    pub fn restore(&mut self, c: Carried) {
        self.init = c.init;
        self.rate_limits = c.rate_limits;
        self.grace = c.grace;
        self.last_result = c.last_result;
        self.ledger = c.ledger;
        self.last_result_at = c.result_age.and_then(|s| Instant::now().checked_sub(Duration::from_secs(s)));
        self.speed = c.speed;
        self.context_tokens = c.context_tokens;
        self.baseline_context = c.baseline_context;
        self.context_window = c.context_window;
        self.context_usage = c.context_usage;
        self.background = c.background;
        self.background_from_file.clear();
        self.background_since.extend(c.background_since);
        self.background_since.retain(|id, _| self.background.iter().any(|t| t.task_id == *id));
        self.task_outputs.extend(c.task_outputs);
        self.commands = c.commands;
        self.ai_title = c.ai_title;
        self.title_requested = c.title_requested;
        self.remote = c.remote;
        self.mcp_status = c.mcp_status;
        self.held = c.held;
        let waits = c.idle_waits.into_iter().map(|w| (w, false)).chain(c.reply_waits.into_iter().map(|w| (w, true)));
        self.waiting = waits.filter_map(|((call, name, age), reply)| Some(Waiting { call, name, since: Instant::now().checked_sub(Duration::from_secs(age))?, reply, broker: false })).collect();
    }

    fn carried_waits(&self, reply: bool) -> Vec<(String, String, u64)> {
        // ccx's broker starts empty in the new build, so its waits do not travel.
        self.waiting.iter().filter(|w| w.reply == reply && !w.broker).map(|w| (w.call.clone(), w.name.clone(), w.since.elapsed().as_secs())).collect()
    }
}
