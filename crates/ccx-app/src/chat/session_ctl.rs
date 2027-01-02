//! Session control: spawn, send, interrupt, composer choices (model, effort, mode), permission answers,
//! and the per-frame pump that applies the CLI's events.

use super::*;
use ccx_session::early::Early;

/// How often a process started ahead of its message is compared with what has happened since.
const EARLY_CHECK: Duration = Duration::from_secs(2);

/// Where the separate copies made ahead of their message are noted until it comes.
fn early_notes() -> Option<PathBuf> {
    ccx_history::State::default_path().map(|p| p.with_file_name("early-copies"))
}

impl ChatView {
    pub(super) fn busy(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_busy())
    }

    /// Stopping this session's process now would cut something off: a turn, a permission card or held message, a
    /// background task (or the turn its end is about to start), or a wait for another session.
    pub(super) fn holds_work(&self) -> bool {
        self.busy() || self.turn_active || has_running_work(&self.transcript) || self.transcript.background_busy() || self.transcript.waiting_for().next().is_some()
    }

    /// Something is queued behind running work (an account switch or a restart), or a background task ended so
    /// recently that its settle time has yet to run out.
    pub(super) fn waiting_to_act(&self) -> bool {
        let recent = |t: &Transcript| t.background_ended.is_some_and(|at| at.elapsed() < ccx_session::transcript::BACKGROUND_SETTLE + Duration::from_secs(2));
        self.accounts.switch_queued() || !self.restart_pending.is_empty() || recent(&self.transcript) || self.parked.iter().any(|p| recent(&p.transcript))
    }

    /// Stop the process on purpose (drop kills its tree). The queue is replaced too, so the exit and anything else the
    /// old process still reports never reaches the transcript as a crash.
    pub(super) fn stop_session(&mut self) -> bool {
        self.restart_pending.remove(&self.uid); // the next spawn picks the settings up
        self.outbox.early_tried = false;
        if self.session.take().is_none() {
            return false;
        }
        self.fresh_queue();
        self.transcript.process_stopped();
        true
    }

    fn fresh_queue(&mut self) {
        let w = self.waker.clone();
        let uid = self.uid;
        self.queue = EventQueue::new(move || w.wake_for(uid));
    }

    pub(super) fn ensure_session(&mut self) -> bool {
        self.start_session(false)
    }

    /// `warming`: no message waits for this process, so a Codex hook-trust lookup (a hidden process run of about 3 s)
    /// goes to a worker instead of freezing the window; the start is then retried once it has finished. A saved session
    /// keeps its `resume` until a message is sent, since nothing else says which session this is before the first turn.
    fn start_session(&mut self, warming: bool) -> bool {
        self.avoid_busy_folder();
        if self.session.as_ref().is_some_and(|s| s.is_alive()) {
            if !warming {
                self.resume = None; // the process started early has taken it over
            }
            return true;
        }
        match self.make_room() {
            Room::Ready => {}
            Room::Asked => return false,
            Room::Full => {
                self.toast(Notice::Error(format!("{} sessions are already running and none is idle. Wait for one to finish or close it, then try again.", self.max_live)));
                return false;
            }
        }
        // Resuming a session another app is writing to would put two processes on one transcript: warn once, then allow.
        if let Some(id) = self.resume.clone().filter(|_| !warming) {
            if self.elsewhere_warned.as_deref() != Some(id.as_str()) && Self::elsewhere_active(&id) {
                self.elsewhere_warned = Some(id);
                self.transcript.push_notice(Notice::Info("This session was just written to by another app (the Claude Code desktop app or a terminal). Sending from here starts a second copy on the same transcript. Close it there first, or send again to continue anyway.".into()));
                return false;
            }
        }
        let resume = if warming { self.resume.clone() } else { self.resume.take() };
        let resume = resume.or_else(|| self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()));
        self.load_mcp_off(resume.as_deref());
        let mock = self.opts.claude.file_stem().is_some_and(|s| s == "mock-claude");
        // Codex runs `codex app-server` found on PATH; the mock stands in for either agent.
        let program = if self.agent == ccx_session::Agent::Codex && !mock { ccx_proc::resolve_program(self.agent.cli()).unwrap_or_else(|| self.agent.cli().into()) } else { self.opts.claude.clone() };
        let mut cfg = SessionConfig::new(&program, &self.cwd);
        cfg.agent = self.agent;
        // A local model: `--model` takes Ollama's own name, and the process is pointed at Ollama below.
        let local = self.agent == ccx_session::Agent::Claude && self.model.and_then(crate::local_models::local_name).is_some();
        cfg.model = self.model.map(|m| crate::local_models::local_name(m).unwrap_or(m).to_owned());
        cfg.effort = self.effort.map(str::to_owned);
        cfg.ultracode = self.ultracode;
        cfg.fast = self.fast;
        if self.agent != ccx_session::Agent::Claude {
            // The Claude model, effort and fast picks do not apply. A ChatGPT pick does; without one the session asks
            // Codex for the login's default (the user's own config.toml may name a model the login cannot use).
            // Effort is the Codex pick, sent only if the model lists it.
            (cfg.model, cfg.effort, cfg.ultracode, cfg.fast) = (self.codex_model_for_spawn(), self.codex_effort_for_spawn(), false, None);
        }
        cfg.thinking_display = self.settings.thinking_summaries.then(|| "summarized".to_owned());
        cfg.append_system_prompt = crate::customize::system_prompt(self.agent, self.settings.efficiency, self.settings.terse_output, self.settings.claude_customize, self.agent == ccx_session::Agent::Claude && crate::filter_cmd::rtk_hook_present(), &self.settings.system_prompt);
        if self.settings.auto_merge_worktree {
            let rest = cfg.append_system_prompt.take().unwrap_or_default();
            cfg.append_system_prompt = Some(format!("{}\n{rest}", crate::customize::AUTO_MERGE));
        }
        if self.agent == ccx_session::Agent::Codex {
            let rest = cfg.append_system_prompt.take().unwrap_or_default();
            cfg.append_system_prompt = Some(format!("{}\n{rest}", super::ask::CODEX_PROMPT));
        }
        // Lines several projects learnt, which this one has not had to.
        if self.agent == ccx_session::Agent::Claude && !self.settings.learned_lines.is_empty() {
            let md = std::fs::read_to_string(ccx_history::project_of(&self.cwd).join("CLAUDE.md")).ok();
            if let Some(lines) = crate::customize::learned(&self.settings.learned_lines, md.as_deref()) {
                let rest = cfg.append_system_prompt.take().unwrap_or_default();
                cfg.append_system_prompt = Some(format!("{lines}\n{rest}"));
            }
        }
        // Lines of CLAUDE.md being tried in every other session before they are written there.
        if let Some(lines) = self.trial_prompt(resume.as_deref()) {
            let rest = cfg.append_system_prompt.take().unwrap_or_default();
            cfg.append_system_prompt = Some(format!("{lines}\n{rest}"));
        }
        if crate::no_folder::is(&self.cwd) {
            // The CLI cannot start in a folder that was deleted.
            let _ = std::fs::create_dir_all(&self.cwd);
            let rest = cfg.append_system_prompt.take().unwrap_or_default();
            cfg.append_system_prompt = Some(format!("{}\n{rest}", crate::no_folder::PROMPT));
        }
        // What the test note's facts mean; the note itself gives no orders.
        let test_note = crate::test_note::hook_command(&self.settings).filter(|_| self.agent == ccx_session::Agent::Claude);
        if test_note.is_some() {
            let rest = cfg.append_system_prompt.take().unwrap_or_default();
            cfg.append_system_prompt = Some(format!("{}\n{rest}", crate::test_note::PROMPT));
        }
        cfg.terse = self.settings.terse_output;
        cfg.bash_hook = crate::filter_cmd::hook_command(&self.settings);
        cfg.read_hook = crate::read_dedup::hook_command(&self.settings);
        // Conflict guard and build lock.
        cfg.hooks = crate::guard::hook_groups(crate::guard::hook_command(&self.settings).as_deref(), crate::build_lock::hook_command(&self.settings).as_deref());
        // A message to a session on another project is refused once.
        cfg.hooks.extend(crate::guard_msg::hook_command(&self.settings).map(|c| crate::guard_msg::hook_groups(&c)).unwrap_or_default());
        // Failed tests are run again alone after the call.
        cfg.hooks.extend(test_note.map(|c| crate::test_note::hook_groups(&c)).unwrap_or_default());
        // Refuses once a Bash call that would print a big file bundle or a transcript whole.
        cfg.hooks.extend(crate::bulk_output::hook_command(&self.settings).map(|c| crate::bulk_output::hook_groups(&c)).unwrap_or_default());
        // Rules written down and still broken: refused by ccx, only in a project with such a check in use.
        if self.agent == ccx_session::Agent::Claude {
            cfg.hooks.extend(crate::rule_check::hook_groups(&self.improve.inbox, &self.cwd));
        }
        // Edits made through Bash or PowerShell: async hooks on every call, so none of them waits.
        cfg.hooks.extend(crate::guard_bash::hook_command(&self.settings).map(|c| crate::guard_bash::hook_groups(&c)).unwrap_or_default());
        // Only where a phone prompt can arrive: the hook starts a process (about 90 ms) before every prompt reaches the
        // model. Turning Remote Control on later restarts the process to add it: at once if idle (`toggle_remote`),
        // else once it is (`add_prompt_hook_when_idle`).
        cfg.prompt_hook = crate::new_session::hook_command(&self.settings).filter(|_| self.transcript.remote.wanted);
        // Real sessions only: mock runs and tests must not add lines to the user's ledger.
        cfg.ledger = ccx_usage::default_path().filter(|_| !cfg!(test) && !mock);
        cfg.permission_mode = self.mode;
        cfg.messaging = Some(self.settings.session_messaging);
        // A new session has no title yet; `sync_peer_names` names it once the CLI has generated one.
        cfg.name = resume.clone().and_then(|id| self.peer_name_for(&self.transcript, Some(id)));
        cfg.resume = resume;
        cfg.worktree = self.worktree && cfg.resume.is_none() && in_git_repo(&self.cwd);
        // A workflow run: its model, its pre-approved tools, and an isolated worktree if it asked for one.
        if let Some(j) = self.workflows.cfgs.get(&self.uid) {
            cfg.model = j.model.clone().or(cfg.model);
            cfg.allowed_tools = j.allowed_tools.clone();
            cfg.worktree = j.worktree && cfg.resume.is_none() && in_git_repo(&self.cwd);
        }
        // A ChatGPT thread in a separate copy goes on there; once the copy is gone, in the project's folder.
        let copy = cfg.resume.as_ref().filter(|_| self.agent == ccx_session::Agent::Codex).and_then(|id| self.state.codex_copy_of.get(id));
        if let Some(there) = copy.map(|c| c.is_dir()) {
            (cfg.worktree, cfg.moved) = (there, !there);
            if !there && self.transcript.init.as_ref().is_none_or(|i| chips::is_session_worktree(std::path::Path::new(&i.cwd))) {
                self.transcript.push_notice(Notice::Info(format!("The separate copy this conversation worked in was removed, so it goes on in {}.", self.cwd.display())));
            }
        }
        if warming && self.agent == ccx_session::Agent::Claude && (cfg.worktree || cfg.resume.is_some()) {
            // Tests never write to the real %APPDATA%.
            let notes = if cfg!(test) { Some(self.cwd.join(".git").join("early-copies")) } else { early_notes() };
            cfg.early = match &cfg.resume {
                Some(id) => self.history_file(id).and_then(Early::reopened),
                None => notes.filter(|_| cfg.wsl_distro().is_none()).and_then(|notes| Early::copy(&self.cwd, &notes)),
            };
            if cfg.early.is_none() {
                return false; // could not be undone, so it waits for the message
            }
        }
        cfg.resume_at = self.resume_at.take().filter(|_| cfg.resume.is_some());
        if self.agent == ccx_session::Agent::Codex && cfg.resume_at.is_some() && cfg.model.is_none() {
            // A copied thread does not take over its model by itself.
            cfg.model = self.transcript.init.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty());
        }
        // After the workflow block, which replaces the allowed tools.
        crate::task_list::enable(&mut cfg);
        // settings.json, then this folder's own variables, then `--env` and mock options (later ones override).
        let env = self.spawn_env();
        // `~/.claude`, only while nothing moves it: what a pinned profile's history links into is then known.
        let claude_home = crate::lean::config_dir(&env).filter(|_| std::env::var_os("CLAUDE_CONFIG_DIR").is_none() && !env.iter().any(|(k, _)| k.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR")));
        if self.settings.short_skill_list {
            cfg.short_skills = crate::lean::config_dir(&env).map(|d| crate::lean::short_skills(&d, &self.cwd)).unwrap_or_default();
        }
        cfg.no_connectors = !self.settings.claude_connectors;
        cfg.mcp_config = self.mcp_config_for(self.uid, cfg.agent);
        // Before the hook trust lookup, which must run with the same environment as the process.
        cfg.env = env.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        // So the agent's shell finds `ccx check`.
        if let Some(path) = crate::hot::exe_path().and_then(|exe| crate::check_cmd::path_with_ccx(&cfg.env, &exe, std::env::var_os("PATH"))) {
            cfg.env.push(("PATH".into(), path));
        }
        // An extra ChatGPT login: Codex reads that login, and keeps this session's history, in the login's folder.
        if let Some(home) = self.login_home(self.codex_login).filter(|_| self.agent == ccx_session::Agent::Codex) {
            let _ = std::fs::create_dir_all(&home);
            cfg.env.push(("CODEX_HOME".into(), home.into_os_string()));
        }
        // Real Codex processes only: a mock stands in for the program and has no hooks to trust.
        if self.agent == ccx_session::Agent::Codex && !mock {
            cfg.codex_hooks = crate::filter_cmd::codex_hook_groups(&self.settings);
            if warming && cfg.needs_codex_trust_lookup() {
                let (w, uid) = (self.waker.clone(), self.uid);
                cfg.lookup_codex_trust_in_background(move || w.wake_for(uid));
                self.outbox.trust_wait = true;
                self.outbox.prewarm_seen = false;
                return false;
            }
        }
        if cfg.prompt_hook.is_some() {
            cfg.env.push((crate::new_session::PREFIX_ENV.into(), self.settings.rc_prefix.clone().into()));
        }
        if local {
            // Last, so nothing from settings or the folder can send a local session to the real API. No account, no ledger.
            cfg.env.extend(crate::local_models::spawn_env().into_iter().map(|(k, v)| (k.into(), v.into())));
            cfg.ledger = None;
        }
        // Accounts are cswap's, so Claude's: a ChatGPT process runs on its own login and is never wrapped or filed.
        let run = if local || self.agent != ccx_session::Agent::Claude { None } else { self.pin_spawn(&mut cfg) };
        // Writes to memory through a pinned profile's linked history would stop on a prompt.
        if cfg.effective_pin().is_some() {
            cfg.memory_dir = claude_home.and_then(|home| crate::memory_dir::shared(&home, &cfg.cwd));
        }
        // A fresh queue per process: late events from a replaced process can never reach the new transcript.
        self.fresh_queue();
        match Session::start(cfg, self.queue.clone()) {
            Ok(s) => {
                self.accounts.set_running(self.uid, run);
                let _ = s.initialize(); // slash command list for the `/` menu
                let _ = s.request_context_usage(); // the context panel's breakdown, before the first turn
                let _ = s.request_mcp_status(); // Settings > Plugins
                // Remote Control was on for this session (or turned on before it started): turn it on in the new process.
                if self.transcript.remote.wanted {
                    match s.set_remote_control(true) {
                        Ok(id) => self.transcript.remote.requested(id, true),
                        Err(e) => self.transcript.remote.error = Some(format!("Could not turn on Remote Control: {e}")),
                    }
                }
                self.session = Some(s);
                true
            }
            Err(e) => {
                let missing = self.agent == ccx_session::Agent::Claude && program.to_str().is_some_and(|p| ccx_proc::resolve_program(p).is_none());
                // No `claude` to warm is not worth a notice, which would also take the first-run card off the screen. While
                // a message is being written, sending it says what is wrong.
                if warming && (missing || self.outbox.early_tried) {
                    ccx_log::info!("prewarm skipped: `{}` did not start: {e}", program.display());
                    return false;
                }
                let hint = if missing { ". Claude Code is not installed: the Accounts page can install it for you." } else { "" };
                self.transcript.push_notice(Notice::Error(format!("Could not start `{}`: {e}{hint}", program.display())));
                false
            }
        }
    }

    /// V3.1: start an idle `claude` for a new, empty session so the first message does not wait for the spawn (measured
    /// 1.46 s sooner to the first token). The process sits idle: no prompt is sent, so it spends no tokens. Once per
    /// session; skipped when the cap is reached (a guess never stops another session). A separate copy and a saved
    /// session wait until a message is being written ([`Self::start_while_writing`]).
    pub(super) fn prewarm(&mut self) {
        // Every frame, so the toggle shows as soon as another session here starts working, and before a process is warmed.
        self.avoid_busy_folder();
        // A hook-trust lookup is running on a worker: look again once it has ended (it wakes the window).
        if self.outbox.trust_wait && ccx_session::codex_hooks::lookups_running() {
            return;
        }
        self.outbox.trust_wait = false;
        let seen = std::mem::replace(&mut self.outbox.prewarm_seen, true);
        let fresh = self.session.is_none() && self.turns == 0 && self.resume.is_none() && !(self.worktree && in_git_repo(&self.cwd)) && !self.preparing && self.transcript.items.is_empty() && self.outbox.items.is_empty();
        if seen || !fresh {
            return self.start_while_writing();
        }
        if !self.settings.prewarm || self.at_cap() {
            return;
        }
        ccx_log::info!("prewarm uid={}", self.uid);
        self.start_session(true);
    }

    /// No process may be added without stopping another.
    fn at_cap(&self) -> bool {
        self.parked.iter().filter(|p| p.alive()).count() >= self.max_live
    }

    /// The same head start for every session whose process is not running. Starting one of these leaves something behind:
    /// for a separate copy the CLI makes the copy at once, and a saved session's file gets a new time. So it waits for a
    /// sign that a message is coming, and `Session` undoes it when none does.
    fn start_while_writing(&mut self) {
        let wanted = self.outbox.writing && self.settings.prewarm && self.agent == ccx_session::Agent::Claude;
        // "Merge and remove" stops the process to get the folder free.
        if !wanted || self.preparing || self.is_job() || self.git.running.contains_key(&self.cwd) {
            return;
        }
        if let Some(s) = self.session.as_ref().filter(|s| s.is_alive()) {
            if !s.is_waiting_for_first_use() || self.outbox.early_checked.is_some_and(|at| at.elapsed() < EARLY_CHECK) {
                return;
            }
            self.outbox.early_checked = Some(Instant::now());
            if !s.is_early_and_outdated() {
                return;
            }
            ccx_log::info!("early start uid={} again: it would begin from something newer now", self.uid);
            self.stop_session();
        }
        // Once: a process that ended by itself would only end again. After a rewind the start itself takes the place to go
        // on from, so that one waits for the message.
        if self.outbox.early_tried || self.resume_at.is_some() || self.pending_fork.is_some() || self.at_cap() {
            return;
        }
        self.outbox.early_tried = true;
        if self.resume.as_deref().is_some_and(Self::elsewhere_active) {
            return; // another app is writing to it: sending asks first
        }
        let began = Instant::now();
        (self.last_active, self.outbox.early_checked) = (began, Some(began));
        let started = self.start_session(true);
        self.outbox.early_tried = true;
        ccx_log::info!("early start uid={} started={started} worktree={} in {} ms", self.uid, self.worktree, began.elapsed().as_millis());
    }

    /// The message box changed. Text put there by hand says that a message is coming; the draft a session was opened with
    /// does not, and a lone `/word` may only be a command of ccx's.
    pub(super) fn note_writing(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text();
        if text.trim().is_empty() {
            self.outbox.writing = false;
        } else if !(text.starts_with('/') && !text.contains(char::is_whitespace)) && self.drafts.get(&self.draft_key()).is_none_or(|d| d.text != text) {
            self.expect_message(cx);
        }
    }

    /// The next frame starts this session's process if it has none ([`Self::start_while_writing`]).
    pub(super) fn expect_message(&mut self, cx: &mut Context<Self>) {
        self.outbox.writing = true;
        self.last_active = Instant::now();
        cx.notify();
    }

    /// The file of saved session `id`.
    fn history_file(&self, id: &str) -> Option<PathBuf> {
        let listed = self.saved.iter().find(|s| s.id == id).map(|s| s.path.clone());
        listed.or_else(|| ccx_history::session_path(&ccx_history::LocalBackend::default_dir()?, id))
    }

    /// Once at start: take away the separate copies that a crash or a closed window left waiting for their first message.
    pub(super) fn clear_early_copies() {
        if let Some(notes) = early_notes().filter(|n| !cfg!(test) && n.is_dir()) {
            let clear = move || ccx_session::early::clear_leftovers(&notes);
            if let Err(e) = std::thread::Builder::new().name("ccx-early".into()).spawn(clear) {
                ccx_log::warn!("unused separate copies were not looked for: {e}");
            }
        }
    }

    /// Look Codex's hook trust up once ChatGPT is in use, for each of its logins. A cold Codex takes about 8 s to answer,
    /// and a message sent before the answer is known runs a lookup of its own with the window frozen.
    pub(super) fn warm_codex_trust(&self) {
        let env = self.spawn_env();
        for (login, codex) in self.codex_programs() {
            if codex.program.file_stem().is_some_and(|s| s == "mock-claude") {
                continue;
            }
            let mut cfg = SessionConfig::new(&codex.program, &self.cwd);
            cfg.agent = ccx_session::Agent::Codex;
            cfg.codex_hooks = crate::filter_cmd::codex_hook_groups(&self.settings);
            cfg.env = env.iter().map(|(k, v)| (k.into(), v.into())).collect();
            if let Some(home) = self.login_home(login) {
                cfg.env.push(("CODEX_HOME".into(), home.into_os_string()));
            }
            if cfg.needs_codex_trust_lookup() {
                let w = self.waker.clone();
                cfg.lookup_codex_trust_in_background(move || w.wake());
            }
        }
    }

    /// Send what the user typed. If it is not taken (session cap reached, spawn failed, ...) it goes back into the
    /// message box instead of being lost.
    pub(super) fn send_typed(&mut self, text: String, cx: &mut Context<Self>) {
        if !self.submit(text.clone(), cx) {
            self.give_back(&text, cx);
        }
    }

    /// Put an unsent message back into the message box, above anything typed there since.
    pub(super) fn give_back(&mut self, text: &str, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, cx| {
            let text = if c.text().trim().is_empty() { text.to_owned() } else { format!("{text}\n\n{}", c.text()) };
            c.set_text(&text, cx);
        });
        self.schedule_flush(cx);
        cx.notify();
    }

    /// `false` when the message was not taken; the caller still owns it.
    pub(super) fn submit(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        if self.busy() || self.preparing {
            return false;
        }
        let text = text.trim().to_owned();
        // Sending is the user's say-so: a restart still waiting for background tasks happens now.
        if self.restart_pending.contains(&self.uid) {
            self.restart_process();
        }
        self.restart_before_send();
        // Started while this was being written, it lacks what came since: a commit in the main checkout, or what another app
        // did in this session. Start over from there.
        if self.session.as_ref().is_some_and(|s| s.is_early_and_outdated()) {
            self.stop_session();
        }
        // Asked before the start, which takes `resume` over.
        let new = self.turns == 0 && self.resume.is_none();
        let began = Instant::now();
        let started = self.ensure_session();
        // The window is frozen for this long: a process start on the UI thread shows up here. Windows takes 50-250 ms to
        // start `claude.exe`, so only a longer wait is a fault for the weekly check of ccx's log to report.
        let waited = began.elapsed();
        if waited > Duration::from_millis(250) {
            ccx_log::warn!("submit uid={} waited {} ms for the session to start", self.uid, waited.as_millis());
        } else if waited > Duration::from_millis(50) {
            ccx_log::info!("submit uid={} waited {} ms for the session to start", self.uid, waited.as_millis());
        }
        if !started {
            cx.notify();
            return false;
        }
        // A plan or question nobody waits for is overtaken by this message (or answered by it).
        self.transcript.close_offers(None);
        self.last_active = Instant::now();
        self.accounts.route_dismissed.remove(&self.uid);
        self.heavy_prompt = false;
        // Carrying on makes an offer or a written note out of date.
        self.offer.stage = crate::handoff::Stage::Idle;
        self.outbox.writing = false;
        if new {
            self.drafts_on_send();
        }
        // Sending empties the composer without a `Changed` event, so a stored draft of an existing session would
        // linger (and show as a draft in the sidebar) until the next edit: refresh the store.
        self.schedule_flush(cx);
        self.outbox.result_ok = None;
        ccx_log::info!("submit uid={} chars={} attachments={} turn={}", self.uid, text.chars().count(), self.attachments.len(), self.turns + 1);
        self.turns += 1;
        self.turn_active = true;
        self.turn_started = Some(Instant::now());
        let anchor = format!("u{}", self.turns);
        if let Some(cp) = self.checkpoints_mut() {
            if let Err(e) = cp.begin(&anchor) {
                ccx_log::warn!("checkpoint begin failed: {e}");
            }
        }
        self.snapshot_dirty();
        let paths = std::mem::take(&mut self.attachments);
        if paths.is_empty() {
            let prepared = crate::attach::prepare(&text, &paths);
            self.finish_submit(text, paths, prepared, cx);
            return true;
        }
        // Reading, decoding and downscaling images can take long: do it on a worker so the window keeps drawing.
        let (turn, uid) = (self.turns, self.uid);
        self.preparing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let t = text.clone();
            let p = paths.clone();
            let prepared = cx.background_executor().spawn(async move { crate::attach::prepare(&t, &p) }).await;
            let _ = this.update(cx, |this, cx| {
                // Interrupted or replaced while preparing: do not send a stale message.
                if this.uid != uid || this.turns != turn || !this.preparing {
                    ccx_log::warn!("dropped a message that was still being prepared (session switched or interrupted)");
                    return;
                }
                this.preparing = false;
                if this.turn_active {
                    this.finish_submit(text, paths, prepared, cx);
                }
            });
        })
        .detach();
        true
    }

    fn finish_submit(&mut self, text: String, paths: Vec<Attachment>, prepared: crate::attach::Prepared, cx: &mut Context<Self>) {
        // Pasted images are drawn as thumbnails above the message, so they are not also listed as text.
        let listed: Vec<String> = paths.iter().filter(|a| !matches!(a, Attachment::Pasted { .. })).map(Attachment::name).collect();
        let shown = if listed.is_empty() { text.clone() } else { format!("{text}\n📎 {}", listed.join(", ")) };
        self.user_anchors.insert(self.transcript.items.len(), format!("u{}", self.turns));
        let thumbs: Vec<_> = prepared.previews.iter().zip(&prepared.preview_labels).filter_map(|((m, b), l)| super::images::attached(m, b.clone(), Some(l.clone()))).collect();
        if !thumbs.is_empty() {
            self.user_images.insert(self.transcript.items.len(), Rc::new(thumbs));
        }
        self.transcript.push_user(&shown);
        for s in &prepared.skipped {
            self.transcript.push_notice(Notice::Error(format!("Not attached: {s}")));
        }
        if self.settings.turn_timing {
            self.transcript.clock.start(Instant::now());
        }
        if let Some(s) = &self.session {
            if let Err(e) = s.send_user_with_images(&prepared.text, &prepared.images) {
                self.transcript.push_notice(Notice::Error(format!("Send failed: {e}")));
            }
        }
        self.request_title(&text);
        cx.notify();
    }

    /// Stop the turn. Every pending permission card is denied first, so nothing can run after the stop.
    pub(super) fn interrupt(&mut self, cx: &mut Context<Self>) {
        ccx_log::info!("interrupt requested (busy={}, pending permissions={})", self.busy(), self.transcript.permissions.len());
        self.outbox_on_interrupt();
        if std::mem::take(&mut self.preparing) {
            self.turn_active = false; // the message was never sent
        }
        let pending = self.transcript.take_all_permissions();
        self.deny_open = false;
        if let Some(s) = self.session.as_ref().filter(|s| s.is_busy()) {
            for p in &pending {
                let _ = s.deny_tool(&p.request_id, "Interrupted by the user.");
            }
            let _ = s.interrupt();
        }
        cx.notify();
    }

    /// A mode picked for a session (not in Settings) becomes the default for new ones.
    fn remember_mode(&mut self, m: PermissionMode) {
        self.settings.mode = m;
        self.launch.mode = None;
        self.settings.save();
    }

    /// Model and permission mode are spawn-time flags: change them by restarting with `--resume` on the next send.
    /// A process with unfinished work is left running until it is done, or until the user sends.
    pub(super) fn restart_for_settings(&mut self, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(|s| s.is_alive()) && self.holds_work() {
            if self.restart_pending.insert(self.uid) {
                self.transcript.push_notice(Notice::Info("The change applies when this session's running work finishes, so nothing is cut off. Sending a message applies it at once and stops any background tasks.".into()));
            }
        } else {
            self.restart_process();
        }
        cx.notify();
    }

    /// A restart put off by [`Self::restart_for_settings`] runs once nothing would be lost. Runs after each pump of a
    /// session, visible or parked.
    fn restart_if_pending(&mut self) {
        if self.restart_pending.contains(&self.uid) && !self.holds_work() {
            self.restart_process();
        }
    }

    /// Stop the process so the next spawn takes the current settings. Never mid-turn. `resume` stays as it is: the
    /// spawn resumes the transcript's session id, and setting it would take our own writes for another app's.
    fn restart_process(&mut self) {
        if !self.busy() && self.stop_session() {
            self.outbox.prewarm_seen = false; // a new chat's warm process was spawned with the old settings: warm a new one
        }
    }

    pub(super) fn set_model(&mut self, m: Option<&'static str>, cx: &mut Context<Self>) {
        if self.busy() || self.model == m {
            return;
        }
        let local_change = [self.model, m].iter().any(|x| x.and_then(crate::local_models::local_name).is_some());
        self.model = m;
        self.settings.model = m.map(str::to_owned);
        self.launch.model = None;
        self.settings.save();
        // Live change when possible (no restart); "default" has no alias to send, so that one respawns. A local model
        // runs against Ollama's address, which only a new process can be given.
        let live = match (m, self.session.as_ref().filter(|s| s.is_alive())) {
            _ if local_change && self.session.as_ref().is_some_and(|s| s.is_alive()) => false,
            (Some(name), Some(s)) => s.set_model(name).is_ok(),
            (_, None) => true, // nothing running: the next spawn picks it up
            _ => false,
        };
        if live {
            cx.notify();
        } else {
            self.restart_for_settings(cx);
        }
    }

    /// Effort and Ultracode are spawn-time settings: change them by restarting with `--resume` on the next send.
    pub(super) fn set_effort(&mut self, e: Option<&'static str>, cx: &mut Context<Self>) {
        if self.busy() || self.effort == e {
            return;
        }
        self.effort = e;
        self.settings.effort = e.map(str::to_owned);
        self.settings.save();
        self.restart_for_settings(cx);
    }

    /// Whether fast mode is on for this session: the pick, else what the CLI last reported.
    pub(super) fn fast_on(&self) -> bool {
        if self.fast_blocked().is_some() {
            return false;
        }
        self.fast.unwrap_or_else(|| self.transcript.last_result.as_ref().and_then(|r| r.fast_mode_state.as_deref()) == Some("on"))
    }

    /// Why the CLI says fast mode cannot serve right now (for example `extra_usage_disabled`), from the last turn.
    pub(super) fn fast_blocked(&self) -> Option<&str> {
        self.transcript.last_result.as_ref().and_then(|r| r.fast_mode_disabled_reason.as_deref())
    }

    /// Fast mode applies live (control request, next request onward); with no process yet the pick goes in the spawn settings.
    /// Allowed mid-turn: it only changes the next API request.
    pub(super) fn toggle_fast(&mut self, cx: &mut Context<Self>) {
        let on = !self.fast_on();
        self.fast = Some(on);
        ccx_log::info!("fast mode -> {on}");
        if let Some(s) = self.session.as_ref().filter(|s| s.is_alive()) {
            let _ = s.set_fast_mode(on);
        }
        cx.notify();
    }

    pub(super) fn toggle_ultracode(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.ultracode = !self.ultracode;
        self.settings.ultracode = self.ultracode;
        self.settings.save();
        self.restart_for_settings(cx);
    }

    /// Allowed mid-turn, like Claude Code's Shift+Tab: the control request applies to the running process. A failed
    /// write mid-turn keeps the old mode instead of respawning, which would kill the turn.
    pub(super) fn set_mode(&mut self, m: PermissionMode, cx: &mut Context<Self>) {
        if self.mode == m {
            return;
        }
        let busy = self.busy();
        let live = self.session.as_ref().filter(|s| s.is_alive()).is_none_or(|s| s.set_permission_mode(m).is_ok());
        ccx_log::info!("permission mode -> {} (busy={busy}, live={live})", m.as_str());
        if !live && busy {
            self.transcript.push_notice(Notice::Error(format!("Could not change the permission mode while {} is working. Try again when the turn ends.", self.agent.name())));
            cx.notify();
            return;
        }
        self.mode = m;
        self.remember_mode(m);
        if live {
            cx.notify();
        } else {
            self.restart_for_settings(cx);
        }
    }

    pub(super) fn answer_permission(&mut self, d: Decision, cx: &mut Context<Self>) {
        let Some(p) = self.transcript.permissions.first().cloned() else { return };
        ccx_log::info!("permission answered tool={} request={} decision={}", p.tool_name, p.request_id, match &d { Decision::Allow => "allow", Decision::AllowWith(_) => "allow-with", Decision::AllowForSession => "allow-session", Decision::AllowAlways => "allow-always", Decision::AllowSetMode(_) => "allow-set-mode", Decision::Deny(_) => "deny" });
        if p.is_offer() {
            // Its card sends a message when there is something to say; here it is only put away.
            self.transcript.close_offers(Some(&p.request_id));
            return cx.notify();
        }
        // Snapshot before the allow goes out: after it the tool may run at once.
        if !matches!(d, Decision::Deny(_)) {
            self.track_edit(&p.tool_use_id, &p.tool_name, &p.input);
        }
        self.transcript.resolve_permission(&p.request_id);
        self.deny_open = false;
        if let Some(s) = &self.session {
            let r = match &d {
                Decision::Allow => s.allow_tool(&p.request_id, &p.input),
                Decision::AllowWith(v) => s.allow_tool(&p.request_id, v),
                Decision::AllowForSession => s.allow_tool_for_session(&p.request_id, &p.input, cards::for_session(&p.suggestions)),
                Decision::AllowAlways => s.allow_tool_for_session(&p.request_id, &p.input, codex_choice(&p.suggestions, "always").map_or(&[], std::slice::from_ref)),
                Decision::AllowSetMode(m) => s.allow_tool_for_session(&p.request_id, &p.input, &[plan::set_mode_update(*m)]),
                Decision::Deny(m) => s.deny_tool(&p.request_id, if m.is_empty() { DENY_DEFAULT } else { m }),
            };
            if let Err(e) = r {
                self.transcript.push_notice(Notice::Error(format!("Could not send the decision: {e}")));
            }
        }
        if let Decision::AllowSetMode(m) = d {
            // Plan approved: the CLI leaves plan mode for the chosen one; keep the picker (and the remembered choice) in step.
            self.mode = m;
            self.remember_mode(m);
        }
        if matches!(d, Decision::AllowForSession) {
            // The CLI now runs in the mode the user just chose; show it rather than let the picker disagree.
            for m in p.suggestions.iter().filter_map(suggestion_mode).filter_map(PermissionMode::from_str) {
                self.mode = m;
            }
        }
        self.deny_composer.update(cx, |c, cx| c.clear(cx));
        cx.notify();
    }

    /// Once per frame: take everything the reader threads queued, apply it, and sync the list with one `splice`.
    pub(super) fn pump(&mut self, cx: &mut Context<Self>) {
        use crate::stall::step;
        step("pump: accounts");
        let _span = crate::frame_stats::time(crate::frame_stats::Span::Pump);
        self.pump_accounts();
        self.pump_install();
        if let Some(p) = self.pending_auto.take() {
            self.submit(p.clone(), cx);
            // Measurement aid (tools/measure.ps1): `CCX_BENCH_SESSIONS=N` starts N-1 more live sessions with the same prompt.
            let more = std::env::var("CCX_BENCH_SESSIONS").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).saturating_sub(1);
            for _ in 0..more {
                let cwd = self.cwd.clone();
                self.new_session(cwd, cx);
                self.copy_picked = true; // measured in the folder itself
                self.submit(p.clone(), cx);
            }
        }
        step("pump: prewarm");
        self.note_codex_use(cx);
        self.prewarm();
        let was_active = self.turn_active;
        step("pump: shown session");
        self.pump_session();
        let ended = was_active && !self.turn_active;
        if ended {
            // The session just went idle: a list the reply left open leaves its spot above the composer.
            self.sync_task_lists();
        }
        self.add_prompt_hook_when_idle();
        step("pump: other sessions");
        self.pump_parked();
        self.sync_peer_names();
        step("pump: queues");
        self.drain_outboxes(cx);
        step("pump: workflows");
        self.workflows_tick(cx);
        step("pump: calls from sessions");
        self.pump_new_sessions(cx);
        self.pump_term_calls(cx);
        self.pump_peer_calls(cx);
        self.watch_peer_waits(Instant::now(), cx);
        step("pump: tray and limits");
        self.shell_tick();
        self.limit_tick(cx);
        step("pump: saved sessions");
        if std::mem::take(&mut self.saved_new) {
            self.saved_stale = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let _ = this.update(cx, |t, cx| t.refresh_saved(cx));
            })
            .detach();
        }
        if std::mem::take(&mut self.saved_stale) {
            self.refresh_saved(cx);
        }
        step("pump: after a turn");
        if ended {
            // A turn spent usage: re-read cswap too (live figures already arrived via `rate_limit_event`).
            self.accounts.refresh_if_older(Duration::from_secs(30));
            self.hot_check(cx);
            self.git_refresh(cx);
            self.index_update(cx);
        }
        // Not in the pump any more: a stall from here on is somebody else's.
        step("after pump");
    }

    /// Drain the parked sessions too: events must not pile up, and a background turn keeps going. Each one is swapped
    /// in for the duration of the call, so it runs exactly the code the visible session runs.
    pub(super) fn pump_parked(&mut self) {
        if self.parked.is_empty() {
            return;
        }
        let _span = crate::frame_stats::time(crate::frame_stats::Span::Parked);
        let mut parked = std::mem::take(&mut self.parked);
        for p in parked.iter_mut() {
            swap_live!(self, p);
            let (was, rows) = (self.turn_active, self.transcript.items.len());
            self.pump_apply();
            // A background turn ended, or another session wrote: the sidebar shows an unread dot until it is opened.
            if was && !self.turn_active {
                self.sync_task_lists();
            }
            if (was && !self.turn_active) || self.transcript.items.iter().skip(rows).any(|i| matches!(i, Item::Peer { .. })) {
                self.unread = true;
                if !cfg!(test) && !self.is_job() {
                    if let Some(id) = self.current_session_id() {
                        let w = self.waker.clone();
                        self.improve.score_in_background(id, move || w.wake());
                    }
                }
            }
            self.add_prompt_hook_when_idle();
            swap_live!(self, p);
        }
        self.parked = parked;
    }

    /// The per-session half of `pump`: apply queued events, sync checkpoints, finish the turn, splice the list.
    pub(super) fn pump_session(&mut self) {
        self.pump_apply();
        self.splice_list();
    }

    /// Everything `pump_session` does except syncing the list. A parked session runs only this: its markdown refresh and
    /// row measuring wait (the transcript keeps its dirty mark) until the session is shown again and `splice_list` runs.
    pub(super) fn pump_apply(&mut self) {
        let had_id = self.transcript.init.as_ref().is_some_and(|i| !i.session_id.is_empty());
        // Read before draining and kept in step with what is drained. The session clears busy only after queueing the
        // result, so a turn never ends on "not busy" before its result has been applied.
        let mut busy = self.busy();
        for (at, ev) in self.queue.drain_timed() {
            // Started early, it ended by itself before the message came. Nobody was waiting for it, and sending starts
            // another, which then says what is wrong.
            if let (SessionEvent::Exited { code }, true) = (&ev, self.session.as_ref().is_some_and(|s| s.is_waiting_for_first_use())) {
                ccx_log::warn!("early start uid={} ended with code {code:?} before its message", self.uid);
                self.stop_session();
                self.outbox.early_tried = true;
                break;
            }
            if let Some(turn) = self.transcript.clock.observe(&ev, at) {
                crate::turn_log::record(&turn);
            }
            self.last_active = Instant::now();
            if let SessionEvent::Proto(p) = &ev {
                // Where going back to the end of this turn continues from: Claude's last message, Codex's turn.
                if let (Event::Assistant(_) | Event::Result(_), None, Some(u)) = (&p.event, &p.parent_tool_use_id, &p.uuid) {
                    if self.agent == ccx_session::Agent::Codex || matches!(p.event, Event::Assistant(_)) {
                        self.turn_end.insert(self.turns, u.clone());
                    }
                }
                if let Event::Init(i) = &p.event {
                    self.resume = None; // from now on `init` says which session this is
                    self.record_trial(&i.session_id);
                }
                if let Event::Models(l) = &p.event {
                    self.codex_models = Some(l.clone());
                }
                // Plan usage is per account: the figures go to the account this session's process runs on.
                // ChatGPT's windows are another plan's: filing them under the active Claude account would overwrite its meter.
                if let (Event::RateLimit(r), true) = (&p.event, self.agent.capabilities().cswap_accounts) {
                    self.accounts.observe(self.uid, r);
                }
            }
            match &ev {
                // Claude's `init` opens every turn; some turns the CLI starts by itself announce nothing else. Codex's only
                // says that the thread is open.
                SessionEvent::Proto(p) if p.event == Event::CommandStarted || (matches!(p.event, Event::Init(_)) && self.agent == ccx_session::Agent::Claude) => {
                    busy = true;
                    if !self.turn_active && !self.preparing {
                        self.begin_outside_turn();
                    }
                }
                SessionEvent::Proto(p) if matches!(p.event, Event::Result(_)) => busy = false,
                SessionEvent::Exited { .. } => busy = false,
                _ => {}
            }
            self.outbox_observe(&ev);
            self.release_finished_builds(&ev);
            self.transcript.apply(&ev);
            // After the transcript, so the advice lands below the CLI's own error.
            if let SessionEvent::Proto(p) = &ev {
                if let Event::Result(r) = &p.event {
                    let failed = ccx_session::transcript::auth_failure(r);
                    if failed || !r.is_error {
                        if let Some(n) = self.accounts.turn_login(self.uid, failed) {
                            self.transcript.push_notice(Notice::Info(format!("The login of account #{n} has expired. Choose \"Sign in again\" in the account menu below, then send your message again.")));
                        }
                    }
                }
            }
            if let SessionEvent::Exited { code } = &ev {
                self.pinned_exit(*code);
            }
            // The reply is starting, so the prompt it answers is saved: a notice there goes above the reply.
            if matches!(&ev, SessionEvent::Proto(p) if matches!(p.event, Event::MessageStart { .. })) {
                self.read_idle_notices();
            }
        }
        if !had_id && self.transcript.init.as_ref().is_some_and(|i| !i.session_id.is_empty()) {
            self.saved_new = true;
            self.save_mcp_off(); // servers turned off before the session had an id
        }
        self.apply_mcp_off();
        self.sync_checkpoints();
        if self.turn_active && !self.preparing && !busy {
            self.read_idle_notices();
            self.finalize_turn();
            self.outbox.ended = true;
            self.release_build_locks();
            if let Some(s) = &self.session {
                let _ = s.request_context_usage(); // refresh the context panel's breakdown
                let _ = s.request_mcp_status(); // servers that finished connecting during the turn
            }
        }
        self.limit_observe();
        self.restart_if_pending();
        self.restart_if_due();
        self.tag_session_account();
        self.record_pending_fork();
        self.record_session_agent();
    }

    /// Refresh the markdown of the dirty tail and splice the list to match. A no-op when nothing changed, so it is also
    /// what runs after a session is switched in.
    pub(super) fn splice_list(&mut self) {
        if let Some(s) = self.transcript.end_frame() {
            let mut d = s.old.start;
            // A new tool row can add the run caption to the tool row before it: re-measure that one too.
            if d < self.transcript.items.len() && matches!(self.transcript.items[d], Item::Tool(_)) {
                while d > 0 && matches!(self.transcript.items[d - 1], Item::Tool(_) | Item::Thinking { .. }) {
                    d -= 1;
                }
            }
            let old_total = *self.starts.last().unwrap();
            // Committed blocks of the first dirty text item never change; keep their measured rows.
            let keep = match (self.snap.get(d), self.transcript.items.get(d)) {
                (Some(&(rows, committed)), Some(Item::Text { .. })) => committed.min(rows),
                _ => 0,
            };
            // The old last row carried the tail padding; re-measure it too.
            let from = (self.starts.get(d).copied().unwrap_or(old_total) + keep).min(old_total.saturating_sub(1));
            self.snap.truncate(d);
            self.starts.truncate(d + 1);
            for it in &self.transcript.items[d..] {
                let r = rows_for(it);
                self.snap.push(r);
                self.starts.push(self.starts.last().unwrap() + r.0);
            }
            let new_total = *self.starts.last().unwrap();
            // Top-aligned lists don't follow the tail by themselves: keep following if we were at the bottom.
            let at_end = self.at_bottom();
            rows::splice_keeping_top(&self.list, from..old_total, new_total - from);
            self.sync_task_lists();
            if at_end {
                self.list.scroll_to(ListOffset { item_ix: usize::MAX, offset_in_item: px(0.) });
            }
        }
    }

    pub(super) fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        let all = PermissionMode::modes_for(self.agent);
        let now = self.mode.effective_for(self.agent);
        let i = all.iter().position(|m| *m == now).unwrap_or(0);
        self.set_mode(all[(i + 1) % all.len()], cx);
    }
}
