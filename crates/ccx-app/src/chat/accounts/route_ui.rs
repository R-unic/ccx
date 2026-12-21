//! X8 and X10 in the window: tagging sessions with their account, the banner above the composer (routing question and
//! pre-flight warning), and the dashboard extras (best-account marker, burn forecast).
//!
//! Advice only: nothing here switches an account, resends a message, or changes the model. The banner's "Switch" opens
//! the same confirmation box as every other switch. No email is written anywhere: tags hold account numbers.

use super::*;
use ccx_accounts::{Ctx, Decision, Forecast, Series, Window, DEFAULT_PREFLIGHT_PCT};

/// A prompt this long, this many attachments, or this long a queue counts as heavy for the pre-flight check.
pub(super) const HEAVY_CHARS: usize = 4000;
const HEAVY_FILES: usize = 3;
const HEAVY_QUEUE: usize = 3;

pub(super) fn series_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None; // tests must never touch the real %APPDATA%
    }
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("usage-series.json"))
}

impl AccountsState {
    pub(super) fn load_series() -> Series {
        series_path().map(|p| Series::load(&p)).unwrap_or_default()
    }

    /// Record the figures of a fresh list and write the series now and then (at most every two minutes).
    pub(super) fn record_series(&mut self) {
        let (Some(l), Some(at)) = (self.list.as_ref(), self.fetched_at) else { return };
        let changed = self.series.observe(l, epoch(at));
        if changed && self.series_saved.is_none_or(|t| t.elapsed() >= Duration::from_secs(120)) {
            self.series_saved = Some(Instant::now());
            if let Some(p) = series_path() {
                if let Err(e) = self.series.save(&p) {
                    ccx_log::warn!("accounts: could not save the usage series: {e}");
                }
            }
        }
    }

    /// X10.1: the account with the most room, with the reason. `None` without trustworthy figures.
    pub(super) fn best(&self) -> Option<ccx_accounts::Best> {
        ccx_accounts::best_account(self.list.as_ref()?, epoch(SystemTime::now()))
    }

    /// X10.3: one line per window that has something to say ("5-hour: runs out in about 35m, ..."), or `None`.
    pub(super) fn forecast_line(&self, acc: &Account) -> Option<String> {
        let now = epoch(SystemTime::now());
        let lines: Vec<String> = [Window::FiveHour, Window::SevenDay]
            .into_iter()
            .filter_map(|w| ccx_accounts::describe_forecast(&self.series.forecast(acc, w, now)).map(|t| format!("{}: {t}", w.label())))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

impl ChatView {
    /// Live `claude` processes a switch will restart (each on its next quiet moment).
    pub(in crate::chat) fn live_session_count(&self) -> usize {
        self.parked.iter().filter(|p| p.alive()).count() + usize::from(self.session.as_ref().is_some_and(|s| s.is_alive()))
    }

    /// Live sessions with unfinished work (mid-turn, waiting for a permission, or running background tasks): a switch
    /// now moves them to the new account before it is done.
    pub(in crate::chat) fn unfinished_count(&self) -> usize {
        let unfinished = |t: &Transcript, s: &Option<Session>, turn_active: bool| match LiveStatus::of(t, s, turn_active) {
            LiveStatus::Stopped => false,
            // A task that just ended still has its notification turn to come.
            LiveStatus::Idle => t.background_busy(),
            _ => true,
        };
        self.parked.iter().filter(|p| unfinished(&p.transcript, &p.session, p.turn_active)).count() + usize::from(unfinished(&self.transcript, &self.session, self.turn_active))
    }

    /// Context held by the live sessions: what a switch makes them write again on the new account's cold cache.
    pub(in crate::chat) fn live_context_tokens(&self) -> u64 {
        let parked: u64 = self.parked.iter().filter(|p| p.alive()).map(|p| p.transcript.context_tokens).sum();
        parked + if self.session.as_ref().is_some_and(|s| s.is_alive()) { self.transcript.context_tokens } else { 0 }
    }

    /// X8.1: record the account this session runs under (numbers only, and only for a live process, so a history view
    /// is never tagged with an account it did not use).
    pub(in crate::chat) fn tag_session_account(&mut self) {
        self.save_pin();
        // cswap's accounts are Claude's: a ChatGPT session runs on none of them.
        if self.agent != ccx_session::Agent::Claude || !self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return;
        }
        let Some(id) = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()) else { return };
        let Some(n) = self.accounts.session_account(self.uid).map(|a| a.number) else { return };
        if self.state.tag_account(&id, n, epoch(SystemTime::now())) {
            self.save_state();
        }
    }

    /// X7: once the CLI reports the id of a session that was forked, remember where it came from.
    pub(in crate::chat) fn record_pending_fork(&mut self) {
        let Some(id) = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()) else { return };
        if self.pending_fork.as_ref().is_some_and(|(parent, _)| *parent != id) {
            if let Some((parent, at)) = self.pending_fork.take() {
                self.state.record_fork(&id, &parent, &at, epoch(SystemTime::now()));
                self.save_state();
            }
        }
    }

    /// M15: remember which agent a live session runs on, so its recent row carries the right mark after it ends. Only
    /// a live process counts, so a saved Codex thread opened for reading is never relabelled.
    pub(in crate::chat) fn record_session_agent(&mut self) {
        if !self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return;
        }
        let Some(id) = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()) else { return };
        let codex = self.agent == ccx_session::Agent::Codex;
        let login = codex && self.state.set_codex_login_of(&id, self.codex_login);
        let copy = self.transcript.init.as_ref().map(|i| PathBuf::from(&i.cwd)).filter(|c| codex && super::super::chips::is_session_worktree(c));
        let copy = copy.is_some_and(|c| self.state.set_codex_copy_of(&id, &c));
        if self.state.set_agent_key(&id, self.agent.key()) | login | copy {
            self.save_state();
        }
    }

    /// One step down from the current model (opus/fable -> Sonnet, Sonnet -> Haiku); `None` when there is none.
    pub(super) fn smaller_model(&self) -> Option<(&'static str, &'static str)> {
        let m = self.effective_model()?.to_lowercase();
        if m.contains("opus") || m.contains("fable") {
            Some(("Sonnet 5.5", "claude-sonnet-5-5"))
        } else if m.contains("sonnet") {
            Some(("Haiku 5.5", "claude-haiku-5-5"))
        } else {
            None
        }
    }

    /// X10.3: whether the queued messages fit in this session's account's windows at the current pace. Advisory text for
    /// the queue card; `None` without a forecast, a turn-length estimate (the last turn) or a queue. A warning from
    /// either window wins over a "fits".
    pub(in crate::chat) fn queue_fit_note(&self) -> Option<String> {
        let a = &self.accounts;
        let active = a.session_account(self.uid)?;
        let turn_min = self.transcript.last_result.as_ref()?.duration_ms as f64 / 60_000.0;
        let now = epoch(SystemTime::now());
        let notes: Vec<String> = [Window::FiveHour, Window::SevenDay].into_iter().filter_map(|w| ccx_accounts::queue_fit(&a.series.forecast(active, w, now), self.outbox.items.len(), turn_min)).collect();
        notes.iter().find(|n| !n.contains("should fit")).or(notes.first()).cloned()
    }

    pub(super) fn is_heavy(&self, draft_chars: usize) -> bool {
        draft_chars >= HEAVY_CHARS || (self.heavy_prompt && draft_chars > 0) || self.attachments.len() >= HEAVY_FILES || self.outbox.items.len() >= HEAVY_QUEUE
    }

    /// What the banner says, if anything: (message, switch target, tint). Pure over the current data.
    pub(in crate::chat) fn route_advice(&self, draft_chars: usize) -> Option<(String, Option<u32>, Hsla, Option<u64>)> {
        let a = &self.accounts;
        let list = a.list.as_ref()?;
        // The account this session runs on (its pin, else the active one): pre-flight and forecasts are about it.
        let active = a.session_account(self.uid)?;
        if list.accounts.len() < 2 {
            return None; // nowhere to go: a warning with no option is just noise
        }
        let now = epoch(SystemTime::now());
        let heavy = self.is_heavy(draft_chars);
        let model = self.effective_model().unwrap_or_default();
        let effort = self.effective_effort().0.unwrap_or_default();
        let tags: Vec<String> = if heavy { vec!["heavy".to_owned()] } else { vec![] };
        let pref = self.state.preferred_account(&ccx_history::Environment::from_path(&self.cwd));
        // Routing rules run when a session starts and before heavy prompts; they only ask.
        if self.turns == 0 || heavy {
            let ctx = Ctx { folder: &self.cwd.to_string_lossy(), model: &model, effort: &effort, tags: &tags, folder_preference: pref };
            let ask = match ccx_accounts::evaluate(&self.settings.route_rules, &ctx, list, now) {
                Decision::Ask { account, .. } if account == active.number => None, // pinned there already
                d => Some(d),
            };
            if let Some(Decision::Ask { account, rule }) = ask {
                let why = match rule {
                    Some(i) => format!("your routing rule {}", i + 1),
                    None => "this folder's preferred account".to_owned(),
                };
                let mut m = format!("By {why}, account #{account} is the one to use here (this session is on #{}).", active.number);
                if self.can_pin() {
                    m = format!("{m} Moving this session leaves the others alone.");
                } else {
                    let live = self.live_session_count();
                    m = format!("{m} Switching restarts {live} running session{}.", if live == 1 { "" } else { "s" });
                }
                if let Some(c) = ccx_accounts::cold_cache_note((self.turns > 0).then_some(self.transcript.context_tokens)) {
                    m = format!("{m} {c}");
                }
                return Some((m, Some(account), theme::accent(), None));
            }
        }
        let forecasts: Vec<(Window, Forecast)> = [Window::FiveHour, Window::SevenDay].into_iter().map(|w| (w, a.series.forecast(active, w, now))).collect();
        let w = ccx_accounts::preflight(active, heavy, DEFAULT_PREFLIGHT_PCT, &forecasts, now)?;
        let mut m = format!("Heavy prompt: this account's {} window is {:.0}% used", w.window.label(), w.used);
        if let Some(r) = w.resets_at {
            m = format!("{m}, resets {} (in {})", when(r, now), countdown(r.saturating_sub(now)));
        }
        if let Some((_, f)) = forecasts.iter().find(|(win, _)| *win == w.window) {
            if let Some(t) = ccx_accounts::describe_forecast(f) {
                m = format!("{m}. {t}");
            }
        }
        let best = a.best().filter(|b| b.number != active.number);
        if let Some(b) = &best {
            m = format!("{m}. Account #{} has {}.", b.number, b.reason.replace("most room left: ", "room: "));
        }
        Some((m, best.map(|b| b.number), theme::warn(), w.resets_at))
    }

    /// The non-blocking banner above the composer. "Switch" opens the usual confirmation; "Continue" just hides it until
    /// the next message. Never blocks sending.
    pub(in crate::chat) fn route_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.accounts.cswap.is_none() || self.accounts.route_dismissed.contains(&self.uid) || self.busy() || self.accounts.confirm.is_some() || self.pop == Some(Pop::Account) {
            return None;
        }
        let chars = self.composer.read(cx).text().chars().count();
        let (msg, target, color, reset) = self.route_advice(chars)?;
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        // X8: moving only this session comes first; switching moves every session.
        if let Some(n) = target.filter(|_| self.can_pin()) {
            row = row.child(ui::button("route-move", format!("Move this session to #{n}"), Kind::Secondary).tooltip(ui::tip("Pins this session to that account (it runs through `cswap run`); other sessions and the active account stay")).on_click(cx.listener(move |this, _, _, cx| {
                this.set_session_pin(Some(n));
                this.accounts.route_dismissed.insert(this.uid);
                cx.notify();
            })));
        }
        if let Some(n) = target {
            row = row.child(ui::button("route-switch", format!("Switch everything to #{n}"), Kind::Ghost).on_click(cx.listener(move |this, _, _, cx| {
                // Opens the account popover with the confirmation box already asking; nothing switches until it is confirmed.
                this.pop = Some(Pop::Account);
                this.accounts.request_switch(n);
                cx.notify();
            })));
        }
        // Hold this message until the window resets: only for a typed message, and only when the reset time is known.
        if let (Some(r), true) = (reset, chars > 0) {
            row = row.child(ui::button("route-hold", format!("Queue until reset ({})", countdown(r.saturating_sub(epoch(SystemTime::now())))), Kind::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                let t = this.composer.read(cx).text().trim().to_owned();
                this.composer.update(cx, |c, cx| c.clear(cx));
                this.queue_until_reset(t, r, cx);
            })));
        }
        // A cheaper model is offered, never applied: the person picks it, and the model chip shows the change.
        if reset.is_some() {
            if let Some((label, id)) = self.smaller_model() {
                row = row.child(ui::button("route-smaller", format!("Use {label}"), Kind::Ghost).tooltip(ui::tip("Changes this session's model; switch back in the model menu")).on_click(cx.listener(move |this, _, _, cx| this.set_model(Some(id), cx))));
            }
        }
        row = row.child(ui::button("route-dismiss", "Continue", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
            this.accounts.route_dismissed.insert(this.uid);
            cx.notify();
        })));
        Some(bottom_card(self.settings.width.px(), "route-in", color, div().flex().flex_col().gap_2().child(div().text_sm().child(msg)).child(row)))
    }
}
