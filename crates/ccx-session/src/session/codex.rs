//! The Codex half of a [`Session`]: the JSON-RPC connection state of `codex app-server` (handshake, thread, turns, approvals)
//! and the methods that write to it. The reader threads, the process and the event queue are the parent module's.

use super::*;

/// What a request we sent to `codex app-server` is waiting for.
pub(super) enum Wait {
    Initialize,
    Thread,
    Turn,
    /// `account/rateLimits/read`, asked once the thread is ready so the meter shows before the first turn.
    Limits,
    /// `model/list`, asked before `thread/start` when no model was chosen: without one Codex takes the model named in
    /// the user's own `config.toml`, which the login may not be allowed to use.
    Models,
}

/// A Codex session's connection state. Lock order: this, then `Shared::stdin`.
pub(super) struct CodexState {
    pub(super) tr: ccx_proto::codex::Translator,
    /// `thread/start` or `thread/resume` was answered: turns can start.
    ready: bool,
    /// Texts sent before the thread was ready, in order.
    queued: Vec<(String, Vec<(String, String)>)>,
    /// The permission mode changed after `thread/start`: the next turn carries the new policy.
    pub(super) policy_dirty: bool,
    waiting: std::collections::HashMap<u64, Wait>,
    /// `availableDecisions` of each open approval request, by request id.
    decisions: std::collections::HashMap<String, Vec<serde_json::Value>>,
    /// Open requests that are MCP tool approvals (`mcpServer/elicitation/request`), answered with `action`.
    elicitations: std::collections::HashSet<String>,
    cwd: String,
    model: Option<String>,
    /// Reasoning effort sent with every turn; `None` = the model's own default.
    effort: Option<String>,
    pub(super) policy: (&'static str, &'static str),
    resume: Option<String>,
    /// ccx's own guidance (`SessionConfig::append_system_prompt`), sent as the thread's `developerInstructions`.
    instructions: Option<String>,
}

impl CodexState {
    pub(super) fn new(c: &SessionConfig) -> Self {
        CodexState { tr: Default::default(), ready: false, queued: Vec::new(), policy_dirty: false, waiting: Default::default(), decisions: Default::default(), elicitations: Default::default(), cwd: c.cwd.display().to_string(), model: c.model.clone(), effort: c.effort.clone(), policy: c.codex_policy(), resume: c.resume.clone(), instructions: c.append_system_prompt.clone().filter(|p| !p.trim().is_empty()) }
    }

    /// Write one line and remember what its answer is for.
    pub(super) fn send(&mut self, sh: &Shared, pid: u32, id: u64, wait: Option<Wait>, line: &str) -> std::io::Result<()> {
        if let Some(w) = wait {
            self.waiting.insert(id, w);
        }
        sh.write_raw(pid, line).inspect_err(|_| {
            self.waiting.remove(&id);
        })
    }

    /// `thread/start` (or `thread/resume`) with request id `id`.
    fn start_thread(&mut self, sh: &Shared, pid: u32, id: u64) -> std::io::Result<()> {
        use ccx_proto::codex::out;
        let start = match &self.resume {
            Some(t) => out::thread_resume(id, t, self.instructions.as_deref()),
            None => out::thread_start(id, &self.cwd, self.model.as_deref(), self.policy.0, self.policy.1, self.instructions.as_deref()),
        };
        self.send(sh, pid, id, Some(Wait::Thread), &start)
    }

    fn start_turn(&mut self, sh: &Shared, pid: u32, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        let Some(thread) = self.tr.thread_id.clone() else { return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "no Codex thread yet")) };
        let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
        let policy = self.policy_dirty.then_some(self.policy);
        let line = ccx_proto::codex::out::turn_start_with(id, &thread, text, images, policy, self.effort.as_deref());
        self.send(sh, pid, id, Some(Wait::Turn), &line)?;
        self.policy_dirty = false;
        Ok(())
    }

    /// The answer to one of our requests.
    fn on_response(&mut self, sh: &Shared, pid: u32, r: ccx_proto::codex::Response) {
        use ccx_proto::codex::out;
        let wait = self.waiting.remove(&r.id);
        let result = match r.result {
            Ok(v) => v,
            Err(message) => {
                ccx_log::warn!("pid={pid} codex request {} failed: {message}", r.id);
                if matches!(wait, Some(Wait::Limits)) {
                    // Only the meter is missing: the session goes on without a notice.
                    return;
                }
                if matches!(wait, Some(Wait::Models)) {
                    // No list: start the thread and let Codex choose.
                    let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                    if let Err(e) = self.start_thread(sh, pid, id) {
                        ccx_log::warn!("pid={pid} codex thread start failed: {e}");
                    }
                    return;
                }
                if wait.is_some() {
                    // The turn (or the whole start) cannot go on: free the composer.
                    self.queued.clear();
                    sh.busy.store(false, Ordering::SeqCst);
                }
                sh.queue.push(SessionEvent::Proto(Parsed { parent_tool_use_id: None, uuid: None, event: Event::Status(format!("error: {message}")) }));
                return;
            }
        };
        match wait {
            Some(Wait::Initialize) => {
                let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                let sent = sh.write_raw(pid, &out::initialized()).and_then(|_| {
                    if self.resume.is_none() && self.model.is_none() {
                        return self.send(sh, pid, id, Some(Wait::Models), &out::model_list(id));
                    }
                    self.start_thread(sh, pid, id)
                });
                if let Err(e) = sent {
                    ccx_log::warn!("pid={pid} codex handshake write failed: {e}");
                }
            }
            Some(Wait::Models) => {
                // The login's own default; none listed leaves the choice to Codex.
                let models = ccx_proto::codex::parse_model_list(&result);
                self.model = models.iter().find(|m| m.is_default).or(models.first()).map(|m| m.id.clone());
                let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = self.start_thread(sh, pid, id) {
                    ccx_log::warn!("pid={pid} codex thread start failed: {e}");
                }
            }
            Some(Wait::Thread) => {
                // The `thread/started` notification normally sets this first; the response is the fallback.
                if self.tr.thread_id.is_none() {
                    self.tr.thread_id = result["thread"]["id"].as_str().map(str::to_owned);
                }
                self.ready = true;
                let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = self.send(sh, pid, id, Some(Wait::Limits), &out::rate_limits(id)) {
                    ccx_log::warn!("pid={pid} codex rate-limit read failed: {e}");
                }
                for (text, images) in std::mem::take(&mut self.queued) {
                    if let Err(e) = self.start_turn(sh, pid, &text, &images) {
                        ccx_log::warn!("pid={pid} queued codex turn failed: {e}");
                        sh.busy.store(false, Ordering::SeqCst);
                    }
                }
            }
            Some(Wait::Limits) => {
                if let Some(limit) = ccx_proto::codex::rate_limits_result(&result) {
                    sh.queue.push(SessionEvent::Proto(Parsed { parent_tool_use_id: None, uuid: None, event: Event::RateLimit(limit) }));
                }
            }
            Some(Wait::Turn) | None => {}
        }
    }
}

/// One stdout line of `codex app-server`: translated into the same events the Claude stream makes.
pub(super) fn on_codex_line(sh: &Shared, cx: &Mutex<CodexState>, pid: u32, ledger: Option<&PathBuf>, buf: &[u8]) {
    let line = String::from_utf8_lossy(buf);
    ccx_log::trace!("pid={pid} <- {}", ccx_log::clip(line.trim_end(), 300));
    let mut g = cx.lock().unwrap();
    let inbound = match g.tr.feed(&line) {
        Ok(None) => return,
        Ok(Some(i)) => i,
        Err(e) => {
            ccx_log::warn!("pid={pid} bad stdout line: {e}; head={}", ccx_log::clip(line.trim_end(), 200));
            sh.queue.push(SessionEvent::BadLine { head: line.chars().take(200).collect(), error: e.to_string() });
            return;
        }
    };
    if let Some(r) = inbound.response {
        g.on_response(sh, pid, r);
    }
    for p in inbound.events {
        match &p.event {
            Event::Init(i) => *sh.identity.lock().unwrap() = (i.session_id.clone(), i.model.clone()),
            Event::ControlRequest(ccx_proto::ControlRequest { request_id, kind: ccx_proto::ControlKind::CanUseTool(t) }) => {
                g.decisions.insert(request_id.clone(), t.permission_suggestions.clone());
                // An MCP tool approval is an elicitation: it is answered with `action`, not `decision`.
                if t.tool_name.starts_with("mcp__") {
                    g.elicitations.insert(request_id.clone());
                }
            }
            Event::ControlRequest(ccx_proto::ControlRequest { request_id, kind: ccx_proto::ControlKind::Other(m) }) if m == "mcpServer/elicitation/request" => {
                // A form we have no card for: cancel it so the turn is not left waiting.
                let line = serde_json::json!({"id": request_id.parse::<u64>().map_or_else(|_| serde_json::json!(request_id), |n| serde_json::json!(n)), "result": {"action": "cancel"}}).to_string();
                if let Err(e) = sh.write_raw(pid, &line) {
                    ccx_log::warn!("pid={pid} codex elicitation cancel failed: {e}");
                }
            }
            Event::Result(r) => {
                if let Some(path) = ledger {
                    let (session, model) = sh.identity.lock().unwrap().clone();
                    let turn = ccx_usage::Entry::Turn { ts: ccx_usage::now(), session, model, usage: crate::turn_usage(r) };
                    if let Err(err) = ccx_usage::append(path, &turn) {
                        ccx_log::warn!("ledger append failed path={} err={err}", path.display());
                    }
                }
            }
            _ => {}
        }
        let ended = matches!(p.event, Event::Result(_));
        sh.queue.push(SessionEvent::Proto(p));
        if ended {
            sh.busy.store(false, Ordering::SeqCst);
            // The windows moved during the turn: read them again so the meter is right while the session idles.
            let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
            if let Err(e) = g.send(sh, pid, id, Some(Wait::Limits), &ccx_proto::codex::out::rate_limits(id)) {
                ccx_log::warn!("pid={pid} codex rate-limit read failed: {e}");
            }
        }
    }
}

impl Session {
    /// A Codex turn now, or queued until the thread is ready.
    pub(super) fn codex_turn(&self, cx: &Mutex<CodexState>, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        let mut g = cx.lock().unwrap();
        if g.ready {
            g.start_turn(&self.shared, self.pid, text, images)
        } else {
            g.queued.push((text.to_owned(), images.to_vec()));
            Ok(())
        }
    }

    /// Add `text` to the turn in progress without ending it (`turn/steer`). Returns `false` when there is nothing to
    /// steer (Claude, or no Codex turn running): the caller sends a normal turn instead. A refused steer only adds a
    /// status line; the turn goes on.
    pub fn steer_text(&self, text: &str) -> std::io::Result<bool> {
        let Some(cx) = &self.shared.codex else { return Ok(false) };
        let mut g = cx.lock().unwrap();
        let (Some(thread), Some(turn)) = (g.tr.thread_id.clone(), g.tr.turn_id.clone()) else { return Ok(false) };
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        g.send(&self.shared, self.pid, id, None, &ccx_proto::codex::out::turn_steer(id, &thread, &turn, text))?;
        Ok(true)
    }

    /// Answer a Codex approval request. `false`: decline, so the turn goes on and the model sees the refusal.
    pub(super) fn codex_decide(&self, cx: &Mutex<CodexState>, request_id: &str, allow: bool, for_session: bool) -> std::io::Result<()> {
        use ccx_proto::codex::out as cout;
        let (available, elicitation) = {
            let mut g = cx.lock().unwrap();
            (g.decisions.remove(request_id).unwrap_or_default(), g.elicitations.remove(request_id))
        };
        if elicitation {
            return self.shared.write_raw(self.pid, &cout::elicitation_response(request_id, allow, for_session && available.iter().any(|d| d == "acceptForSession")));
        }
        self.shared.write_raw(self.pid, &cout::approval_response(request_id, cout::decision(allow, for_session, &available)))
    }
}
