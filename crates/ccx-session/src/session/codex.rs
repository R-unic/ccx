//! The Codex half of a [`Session`]: the JSON-RPC connection state of `codex app-server` (handshake, thread, turns, approvals)
//! and the methods that write to it. The reader threads, the process and the event queue are the parent module's.

use super::*;
use ccx_proto::codex::{out as cout, Answer, Skill};

/// What a request we sent to `codex app-server` is waiting for.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) enum Wait {
    Initialize,
    Thread,
    Turn,
    /// A `turn/steer` with this text. The turn can end before it arrives: the text then starts a turn of its own.
    Steer(String),
    /// `account/rateLimits/read`, asked once the thread is ready so the meter shows before the first turn.
    Limits,
    /// `model/list`. Asked before `thread/start` when no model was chosen: without one Codex takes the model named in the
    /// user's own `config.toml`, which the login may not be allowed to use. Else once the thread is ready.
    Models,
    /// `skills/list`, for the `/` menu and for turns that start with a skill's name.
    Skills,
    /// `mcpServerStatus/list`, for the server list in the context panel and the settings.
    Mcp,
}

/// Something typed in the message box, as the request it becomes.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
enum Send {
    Turn(String, Vec<(String, String)>),
    /// `/compact`
    Compact,
    /// `/review`, with what to look at (empty: the uncommitted changes).
    Review(String),
}

/// The commands ccx runs itself for a Codex session, with their menu text. Codex's own terminal app has the same two.
pub const COMMANDS: [(&str, &str); 2] = [("compact", "Summarize the conversation to free up context"), ("review", "Review the uncommitted changes, or what you describe after it")];

impl Send {
    fn of(text: &str, images: &[(String, String)]) -> Send {
        let t = text.trim();
        let (cmd, rest) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        match cmd {
            "/compact" if images.is_empty() && rest.trim().is_empty() => Send::Compact,
            "/review" if images.is_empty() => Send::Review(rest.trim().to_owned()),
            _ => Send::Turn(text.to_owned(), images.to_vec()),
        }
    }
}

/// A Codex session's connection state. Lock order: this, then `Shared::stdin`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct CodexState {
    pub(super) tr: ccx_proto::codex::Translator,
    /// `thread/start`, `thread/resume` or `thread/fork` was answered: turns can start.
    ready: bool,
    /// Sent before the thread was ready, in order.
    queued: Vec<Send>,
    waiting: std::collections::HashMap<u64, Wait>,
    cwd: String,
    /// The model picked in ccx; `None` = the thread's own.
    model: Option<String>,
    /// Reasoning effort sent with every turn; `None` = the model's own default.
    effort: Option<String>,
    mode: PermissionMode,
    /// Changed since the last turn, which then carries the new value. It holds for the turns after it as well.
    model_dirty: bool,
    policy_dirty: bool,
    /// Plan mode is a setting of its own beside the policy (`collaborationMode`), off in a new thread.
    plan_sent: bool,
    resume: Option<String>,
    /// Continue `resume` as a copy that ends after this turn (`thread/fork`).
    resume_at: Option<String>,
    /// ccx's own guidance (`SessionConfig::append_system_prompt`), sent as the thread's `developerInstructions`.
    instructions: Option<String>,
    skills: Vec<Skill>,
    models_known: bool,
    /// The thread runs in a git worktree.
    in_copy: bool,
    /// Its worktree is still being made ([`make_copy`]); true once the thread waits for it.
    #[serde(skip)]
    copying: Option<bool>,
    /// The thread's folder is gone: open it in `cwd`.
    moved: bool,
}

impl CodexState {
    pub(super) fn new(c: &SessionConfig) -> Self {
        CodexState {
            tr: Default::default(),
            ready: false,
            queued: Vec::new(),
            waiting: Default::default(),
            cwd: c.cwd.display().to_string(),
            model: c.model.clone(),
            effort: c.effort.clone(),
            mode: c.permission_mode,
            model_dirty: false,
            policy_dirty: false,
            plan_sent: false,
            resume: c.resume.clone(),
            resume_at: c.resume_at.clone().filter(|_| c.resume.is_some()),
            instructions: c.append_system_prompt.clone().filter(|p| !p.trim().is_empty()),
            skills: Vec::new(),
            models_known: false,
            in_copy: c.worktree,
            copying: (c.worktree && c.resume.is_none()).then_some(false),
            moved: c.moved,
        }
    }

    /// Write one line and remember what its answer is for.
    pub(super) fn send(&mut self, sh: &Shared, pid: u32, wait: Option<Wait>, line: impl FnOnce(u64) -> String) -> std::io::Result<()> {
        let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
        if let Some(w) = wait {
            self.waiting.insert(id, w);
        }
        sh.write_raw(pid, &line(id)).inspect_err(|_| {
            self.waiting.remove(&id);
        })
    }

    /// [`Self::send`] for a request the session can do without: a failed write is only logged.
    fn ask(&mut self, sh: &Shared, pid: u32, wait: Wait, line: impl FnOnce(u64) -> String) {
        if let Err(e) = self.send(sh, pid, Some(wait), line) {
            ccx_log::warn!("pid={pid} codex request failed: {e}");
        }
    }

    /// Start, resume or copy the thread. All three carry the current permission mode and instructions, so a thread
    /// opened again follows today's settings and not the ones it was made with.
    fn start_thread(&mut self, sh: &Shared, pid: u32) {
        if let Some(wanted) = &mut self.copying {
            *wanted = true;
            return;
        }
        let policy = self.mode.codex_policy();
        let (model, instructions) = (self.model.clone(), self.instructions.clone());
        let (resume, at, cwd) = (self.resume.clone(), self.resume_at.clone(), self.cwd.clone());
        // A worktree has only committed files: not an AGENTS.md that ccx made from CLAUDE.md in the main checkout.
        let o = cout::ThreadOptions { model: model.as_deref(), approval_policy: policy.0, sandbox: policy.1, instructions: instructions.as_deref(), claude_md: self.in_copy, cwd: self.moved.then_some(cwd.as_str()) };
        self.ask(sh, pid, Wait::Thread, |id| match (resume, at) {
            (Some(t), Some(turn)) => cout::thread_fork(id, &t, &turn, &o),
            (Some(t), None) => cout::thread_resume(id, &t, &o),
            (None, _) => cout::thread_start(id, &cwd, &o),
        });
    }

    fn start(&mut self, sh: &Shared, pid: u32, what: Send) -> std::io::Result<()> {
        let Some(thread) = self.tr.thread_id.clone() else { return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "no Codex thread yet")) };
        let (text, images) = match what {
            Send::Compact => {
                self.tr.manual_compact = true;
                return self.send(sh, pid, Some(Wait::Turn), |id| cout::compact_start(id, &thread));
            }
            Send::Review(about) => return self.send(sh, pid, Some(Wait::Turn), |id| cout::review_start(id, &thread, &about)),
            Send::Turn(t, i) => (t, i),
        };
        let plan = self.mode == PermissionMode::Plan;
        let model = self.model.clone().unwrap_or_else(|| self.tr.model().to_owned());
        let skill = ccx_proto::codex::skill_call(&text, &self.skills);
        let o = cout::TurnOptions {
            images: &images,
            policy: self.policy_dirty.then(|| self.mode.codex_policy()),
            model: self.model.as_deref().filter(|_| self.model_dirty),
            effort: self.effort.as_deref(),
            // Its settings win over the model and effort above, so a plan turn always repeats them.
            plan: (plan || self.plan_sent).then_some((plan, model.as_str())),
            skill: skill.as_ref().map(|(s, _)| s),
        };
        let text = skill.as_ref().map_or(text.as_str(), |(_, t)| t.as_str());
        let line = |id| cout::turn_start_with(id, &thread, text, &o);
        let id = sh.next_id.fetch_add(1, Ordering::SeqCst);
        let line = line(id);
        self.waiting.insert(id, Wait::Turn);
        sh.write_raw(pid, &line).inspect_err(|_| {
            self.waiting.remove(&id);
        })?;
        (self.policy_dirty, self.model_dirty, self.plan_sent) = (false, false, plan);
        Ok(())
    }

    /// Start `what`, or keep it until the thread is ready.
    fn start_or_queue(&mut self, sh: &Shared, pid: u32, what: Send) -> std::io::Result<()> {
        if self.ready {
            return self.start(sh, pid, what);
        }
        self.queued.push(what);
        // The thread could not be opened before (another program had it open): sending is a new try.
        if self.copying.is_none() && !self.waiting.values().any(|w| matches!(w, Wait::Initialize | Wait::Models | Wait::Thread)) {
            self.start_thread(sh, pid);
        }
        Ok(())
    }

    fn failed(&mut self, sh: &Shared, pid: u32, wait: Option<Wait>, message: String) {
        match wait {
            // Only a list or the meter is missing: the session goes on without a notice.
            Some(Wait::Limits | Wait::Skills | Wait::Mcp) => return,
            Some(Wait::Models) if self.ready => return,
            // No list: start the thread and let Codex choose.
            Some(Wait::Models) => return self.start_thread(sh, pid),
            Some(Wait::Steer(text)) => {
                sh.busy.store(true, Ordering::SeqCst);
                if self.start(sh, pid, Send::Turn(text, Vec::new())).is_ok() {
                    return;
                }
                sh.busy.store(false, Ordering::SeqCst);
            }
            // The turn (or the whole start) cannot go on: free the composer.
            Some(_) => {
                self.queued.clear();
                if sh.busy.load(Ordering::SeqCst) {
                    sh.emit(Event::Result(ccx_proto::codex::failed_start(&message)));
                    sh.busy.store(false, Ordering::SeqCst);
                    return;
                }
            }
            None => {}
        }
        sh.emit(Event::Status(format!("error: {message}")));
    }

    /// The answer to one of our requests.
    fn on_response(&mut self, sh: &Shared, pid: u32, r: ccx_proto::codex::Response) {
        let wait = self.waiting.remove(&r.id);
        let result = match r.result {
            Ok(v) => v,
            Err(message) => {
                ccx_log::warn!("pid={pid} codex request {} failed: {message}", r.id);
                return self.failed(sh, pid, wait, message);
            }
        };
        match wait {
            Some(Wait::Initialize) => {
                if let Err(e) = sh.write_raw(pid, &cout::initialized()) {
                    ccx_log::warn!("pid={pid} codex handshake write failed: {e}");
                }
                // A resumed thread knows its model; a new one or a copy would take the one in the user's config.toml.
                if self.model.is_none() && (self.resume.is_none() || self.resume_at.is_some()) {
                    return self.ask(sh, pid, Wait::Models, cout::model_list);
                }
                self.start_thread(sh, pid);
            }
            Some(Wait::Models) => {
                // The login's own default; none listed leaves the choice to Codex.
                let models = ccx_proto::codex::parse_model_list(&result);
                if !self.ready {
                    self.model = models.iter().find(|m| m.is_default).or(models.first()).map(|m| m.id.clone());
                    self.start_thread(sh, pid);
                }
                self.models_known = true;
                sh.emit(Event::Models(models));
            }
            Some(Wait::Thread) => {
                if let Some(init) = self.tr.thread_ready(&result) {
                    if !init.cwd.is_empty() {
                        self.cwd = init.cwd.clone();
                    }
                    sh.identify(&init);
                    sh.emit(Event::Init(init));
                }
                self.ready = true;
                self.ask(sh, pid, Wait::Limits, cout::rate_limits);
                let cwd = self.cwd.clone();
                self.ask(sh, pid, Wait::Skills, |id| cout::skills_list(id, &cwd));
                self.ask(sh, pid, Wait::Mcp, cout::mcp_status_list);
                if !self.models_known {
                    self.ask(sh, pid, Wait::Models, cout::model_list);
                }
                for what in std::mem::take(&mut self.queued) {
                    if let Err(e) = self.start(sh, pid, what) {
                        ccx_log::warn!("pid={pid} queued codex turn failed: {e}");
                        sh.busy.store(false, Ordering::SeqCst);
                    }
                }
            }
            Some(Wait::Limits) => {
                if let Some(limit) = ccx_proto::codex::rate_limits_result(&result) {
                    sh.emit(Event::RateLimit(limit));
                }
            }
            Some(Wait::Skills) => {
                self.skills = ccx_proto::codex::parse_skills(&result);
                let own = COMMANDS.iter().map(|(n, d)| serde_json::json!({"name": n, "description": d}));
                let commands: Vec<_> = own.chain(self.skills.iter().map(|s| serde_json::json!({"name": s.name, "description": s.description}))).collect();
                sh.emit(Event::ControlResponse { request_id: "codex-skills".into(), success: true, response: serde_json::json!({"commands": commands}) });
            }
            Some(Wait::Mcp) => {
                sh.emit(Event::ControlResponse { request_id: "codex-mcp".into(), success: true, response: ccx_proto::codex::mcp_servers(&result) });
            }
            Some(Wait::Turn | Wait::Steer(_)) | None => {}
        }
    }
}

/// Make the git worktree a new session asked for, off the caller's thread and beside the handshake, and start the thread
/// in it once both are done. When it cannot be made the session ends, as `claude --worktree` does: it must not fall back
/// to the main checkout, where the user did not want it to work.
pub(super) fn make_copy(sh: Arc<Shared>, pid: u32, dir: PathBuf) -> std::io::Result<()> {
    std::thread::Builder::new().name("ccx-copy".into()).spawn(move || {
        let made = ccx_git::add_session_worktree(&dir, "chatgpt");
        let Some(cx) = &sh.codex else { return };
        let mut g = cx.lock().unwrap();
        let wanted = g.copying.take() == Some(true);
        match made {
            Ok(copy) => {
                ccx_log::info!("pid={pid} made worktree {}", copy.display());
                g.cwd = copy.display().to_string();
                if wanted {
                    g.start_thread(&sh, pid);
                }
            }
            Err(e) => {
                ccx_log::warn!("pid={pid} no worktree: {e}");
                g.failed(&sh, pid, Some(Wait::Thread), format!("Could not make a separate copy: {e}"));
                drop(g);
                Session::shutdown_shared(&sh);
            }
        }
    })?;
    Ok(())
}

impl Shared {
    fn emit(&self, event: Event) {
        self.queue.push(SessionEvent::Proto(Parsed { parent_tool_use_id: None, uuid: None, event }));
    }

    fn identify(&self, i: &ccx_proto::InitInfo) {
        *self.identity.lock().unwrap() = (i.session_id.clone(), i.model.clone());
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
            Event::Init(i) => sh.identify(i),
            Event::ControlRequest(ccx_proto::ControlRequest { request_id, kind: ccx_proto::ControlKind::Other(m) }) => {
                // Nothing here can serve it: say so, or the turn waits for an answer for ever.
                let line = if m == "mcpServer/elicitation/request" { cout::response(request_id, serde_json::json!({"action": "cancel"})) } else { cout::unsupported(request_id, m) };
                ccx_log::warn!("pid={pid} codex asked for {m}, which has no card");
                if let Err(e) = sh.write_raw(pid, &line) {
                    ccx_log::warn!("pid={pid} codex refusal write failed: {e}");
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
            Event::Other { kind } if kind == "skills/changed" => {
                if g.ready {
                    let cwd = g.cwd.clone();
                    g.ask(sh, pid, Wait::Skills, |id| cout::skills_list(id, &cwd));
                }
            }
            _ => {}
        }
        let ended = matches!(p.event, Event::Result(_));
        super::note_unread(crate::agent::Agent::Codex, &p.event);
        sh.queue.push(SessionEvent::Proto(p));
        if ended {
            // After the result is queued: "not busy" without one would read as a session that stopped mid-turn.
            sh.busy.store(false, Ordering::SeqCst);
            // The windows moved during the turn: read them again so the meter is right while the session idles.
            g.ask(sh, pid, Wait::Limits, cout::rate_limits);
        }
    }
}

impl Session {
    /// A Codex turn now, or queued until the thread is ready. `/compact` and `/review` are requests of their own.
    pub(super) fn codex_turn(&self, cx: &Mutex<CodexState>, text: &str, images: &[(String, String)]) -> std::io::Result<()> {
        cx.lock().unwrap().start_or_queue(&self.shared, self.pid, Send::of(text, images))
    }

    /// Add `text` to the turn in progress without ending it (`turn/steer`). Returns `false` when there is nothing to
    /// steer (Claude, or no Codex turn running): the caller sends a normal turn instead. If the turn ends just before
    /// the text reaches it, the text becomes the next turn.
    pub fn steer_text(&self, text: &str) -> std::io::Result<bool> {
        let Some(cx) = &self.shared.codex else { return Ok(false) };
        let mut g = cx.lock().unwrap();
        let (Some(thread), Some(turn)) = (g.tr.thread_id.clone(), g.tr.turn_id.clone()) else { return Ok(false) };
        g.send(&self.shared, self.pid, Some(Wait::Steer(text.to_owned())), |id| cout::turn_steer(id, &thread, &turn, text))?;
        Ok(true)
    }

    /// Use this model (and effort) from the next turn on, without a restart. Returns `false` for a Claude session.
    pub fn set_codex_model(&self, model: Option<&str>, effort: Option<&str>) -> bool {
        let Some(cx) = &self.shared.codex else { return false };
        let mut g = cx.lock().unwrap();
        if let Some(m) = model.filter(|m| g.model.as_deref().unwrap_or(g.tr.model()) != *m) {
            g.model = Some(m.to_owned());
            g.model_dirty = true;
        }
        g.effort = effort.map(str::to_owned);
        true
    }

    /// Answer a Codex request. Nothing is written for one that is no longer open.
    pub(super) fn codex_answer(&self, cx: &Mutex<CodexState>, request_id: &str, a: Answer) -> std::io::Result<()> {
        let line = cx.lock().unwrap().tr.answer(request_id, a);
        line.map_or(Ok(()), |l| self.shared.write_raw(self.pid, &l))
    }

    pub(super) fn codex_interrupt(&self, cx: &Mutex<CodexState>) -> std::io::Result<()> {
        let mut g = cx.lock().unwrap();
        // No turn in progress (or its start not announced yet): nothing to interrupt.
        let (Some(thread), Some(turn)) = (g.tr.thread_id.clone(), g.tr.turn_id.clone()) else { return Ok(()) };
        g.send(&self.shared, self.pid, None, |id| cout::interrupt(id, &thread, &turn))
    }

    /// Codex names no thread itself: take a short title from the prompt, show it and save it as the thread's name.
    pub(super) fn codex_title(&self, cx: &Mutex<CodexState>, prompt: &str) -> std::io::Result<()> {
        let title = ccx_proto::codex::tidy_title(prompt);
        let mut g = cx.lock().unwrap();
        let Some(thread) = g.tr.thread_id.clone() else { return Err(std::io::Error::new(std::io::ErrorKind::NotConnected, "no Codex thread yet")) };
        if title.is_empty() {
            return Ok(());
        }
        g.send(&self.shared, self.pid, None, |id| cout::thread_name_set(id, &thread, &title))?;
        self.shared.emit(Event::ControlResponse { request_id: "thread-name".into(), success: true, response: serde_json::json!({"title": title}) });
        Ok(())
    }

    pub(super) fn codex_mode(&self, cx: &Mutex<CodexState>, mode: PermissionMode) {
        // Codex takes the policy with the next `turn/start`, so a change is remembered until then.
        let mut g = cx.lock().unwrap();
        g.policy_dirty |= mode.codex_policy() != g.mode.codex_policy();
        g.mode = mode;
    }

    pub(super) fn codex_refresh(&self, cx: &Mutex<CodexState>) {
        let mut g = cx.lock().unwrap();
        if g.ready {
            g.ask(&self.shared, self.pid, Wait::Mcp, cout::mcp_status_list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_commands_become_their_own_requests() {
        assert_eq!(Send::of(" /compact ", &[]), Send::Compact);
        assert_eq!(Send::of("/review", &[]), Send::Review(String::new()));
        assert_eq!(Send::of("/review the parser\nonly", &[]), Send::Review("the parser\nonly".into()));
        for text in ["/compact now please", "compact", "/reviewer", "fix /review"] {
            assert_eq!(Send::of(text, &[]), Send::Turn(text.into(), vec![]), "{text}");
        }
    }
}
