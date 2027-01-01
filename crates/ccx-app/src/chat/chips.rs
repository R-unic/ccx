//! Composer status chips (model, effort, mode, worktree) and their popovers.

use super::*;
use std::path::Path;

/// Estimated width in unzoomed px of one chip's text, per character, and of the rest of a chip (padding, glyph, gap).
/// Only used to pick the compact form early: a chip that still does not fit is cut with "…".
const CHIP_CHAR_W: f32 = 5.8;
const CHIP_FRAME_W: f32 = 38.0;
const CHEVRON_W: f32 = 14.0;
/// How much wider a toggle chip's switch is than a chevron.
const SWITCH_EXTRA_W: f32 = 12.0;

/// Whether chips with these labels are wider than `room` in their full form (chevrons, `gap_1` between them).
fn too_wide(labels: &[&str], room: f32) -> bool {
    labels.iter().map(|l| CHIP_FRAME_W + CHEVRON_W + 4.0 + l.chars().count() as f32 * CHIP_CHAR_W).sum::<f32>() > room
}

fn worktree_label(on: bool) -> &'static str {
    if on { "Separate copy" } else { "Work on a separate copy" }
}

/// Whether `dir` is in a session's worktree (`<repo>/.claude/worktrees/<name>`, made by `claude --worktree`, or by ccx for
/// ChatGPT). Reads only the path, as this runs on every render.
pub(super) fn is_session_worktree(dir: &Path) -> bool {
    let parts: Vec<_> = dir.components().map(|c| c.as_os_str()).collect();
    parts.windows(3).any(|w| w[0] == ".claude" && w[1] == "worktrees")
}

impl ChatView {
    /// Keep `local_probe` fresh while the model list is open: probe on a worker thread (a probe can block for
    /// seconds), start `ollama serve` once if it is installed but down, and repeat until the list closes.
    fn poll_local_models(&mut self, cx: &mut Context<Self>) {
        if self.local_polling {
            return;
        }
        self.local_polling = true;
        cx.spawn(async move |this, cx| {
            let mut started = false;
            loop {
                let (p, s) = cx
                    .background_executor()
                    .spawn(async move {
                        let mut p = crate::local_models::probe();
                        let mut s = false;
                        if p == crate::local_models::Probe::NotRunning && !started {
                            s = crate::local_models::start_server();
                        }
                        if s {
                            // Give the server a moment so the list fills in on this pass.
                            std::thread::sleep(Duration::from_millis(1200));
                            p = crate::local_models::probe();
                        }
                        (p, s)
                    })
                    .await;
                started |= s;
                let open = this
                    .update(cx, |t, cx| {
                        let open = t.pop == Some(Pop::Model);
                        if !open {
                            t.local_polling = false;
                        } else if t.local_probe.as_ref() != Some(&p) {
                            t.local_probe = Some(p);
                            cx.notify();
                        }
                        open
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        })
        .detach();
    }

    /// Read the models the Codex login can use, once, on a worker thread (it starts `codex` for a moment), and only
    /// once ChatGPT is in use: opening the model list in a Claude-only run starts nothing. Never in tests (they would
    /// start a real `codex`); the mock stands in under `--mock`.
    fn load_codex_models(&mut self, cx: &mut Context<Self>) {
        if self.codex_models.is_some() || self.codex_listing || !self.codex_used || cfg!(test) {
            return;
        }
        let Some(codex) = self.codex_for(self.codex_login) else { return };
        self.codex_listing = true;
        cx.spawn(async move |this, cx| {
            let list = cx.background_executor().spawn(async move { ccx_session::codex_history::list_models(&codex) }).await;
            let _ = this.update(cx, |t, cx| {
                t.codex_listing = false;
                match list {
                    Ok(l) => t.codex_models = Some(l),
                    Err(e) => ccx_log::warn!("could not list ChatGPT models: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The ChatGPT model a Codex session starts on: the pick if the login lists it, else `None` (the session then
    /// takes the login's own default).
    pub(super) fn codex_model_for_spawn(&self) -> Option<String> {
        let pick = self.codex_model.as_ref()?;
        match &self.codex_models {
            Some(l) if !l.iter().any(|m| &m.id == pick) => None,
            _ => Some(pick.clone()),
        }
    }

    /// The ChatGPT model this session runs: the pick, else what its thread reports, else the login's default (once the
    /// list is known).
    fn codex_model_info(&self) -> Option<&ccx_proto::codex::CodexModel> {
        let list = self.codex_models.as_ref()?;
        let id = self.codex_model_for_spawn().or_else(|| self.transcript.init.as_ref().map(|i| i.model.clone()));
        id.and_then(|id| list.iter().find(|m| m.id == id)).or_else(|| list.iter().find(|m| m.is_default))
    }

    /// Model and effort for a one-off run beside this session (a commit draft): the session's model at its lowest effort.
    pub(super) fn codex_draft_model(&self) -> (Option<String>, Option<String>) {
        let known = self.codex_model_info();
        let model = known.map(|m| m.id.clone()).or_else(|| self.transcript.init.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty()));
        (model, known.and_then(|m| m.efforts.iter().find(|(l, _)| l == "low")).map(|(l, _)| l.clone()))
    }

    /// Its name for the chip: the list's, else the id the thread reports.
    pub(super) fn codex_model_name(&self) -> Option<String> {
        self.codex_model_info().map(|m| m.name.clone()).or_else(|| self.codex_model.clone()).or_else(|| self.transcript.init.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty()))
    }

    /// The reasoning efforts the session's ChatGPT model accepts, as (level, description); empty until the list is read.
    pub(super) fn codex_efforts(&self) -> &[(String, String)] {
        self.codex_model_info().map_or(&[], |m| m.efforts.as_slice())
    }

    /// The effort sent to Codex: the pick, only while the model lists it (a level of another model would be rejected);
    /// before the list is read, the pick as it was last made. `None` leaves the model's default.
    pub(super) fn codex_effort_for_spawn(&self) -> Option<String> {
        let pick = self.codex_effort.as_ref()?;
        (self.codex_models.is_none() || self.codex_efforts().iter().any(|(l, _)| l == pick)).then(|| pick.clone())
    }

    /// The effort a ChatGPT session runs at: the valid pick, else the model's own default.
    fn codex_effort_now(&self) -> Option<String> {
        self.codex_effort_for_spawn().or_else(|| self.codex_model_info().and_then(|m| m.default_effort.clone()))
    }

    /// Pick a Codex reasoning effort (`None`: the model's default) for this session and new ones.
    pub(super) fn set_codex_effort(&mut self, e: Option<String>, cx: &mut Context<Self>) {
        if self.busy() || self.codex_effort == e {
            return;
        }
        self.settings.codex_effort = e.clone();
        self.settings.save();
        self.codex_effort = e;
        self.apply_codex_pick(cx);
    }

    /// Pick a ChatGPT model for this session (or a new one in the same folder, if this one is Claude's) and new ones.
    pub(super) fn pick_codex_model(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.settings.codex_model = Some(id.to_owned());
        self.settings.save();
        self.use_agent_here(ccx_session::Agent::Codex, cx);
        self.codex_model = Some(id.to_owned());
        self.apply_codex_pick(cx);
    }

    /// The next turn takes the picks: no restart, and the thread goes on. "Auto" is sent as the model's own level, since a
    /// thread keeps the last one it was told.
    fn apply_codex_pick(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.session.as_ref().filter(|s| s.is_alive()) {
            s.set_codex_model(self.codex_model_for_spawn().as_deref(), self.codex_effort_now().as_deref());
        }
        cx.notify();
    }

    /// A toolbar pill that opens a popover; `on` highlights it while its popover is open.
    pub(super) fn chip(&self, id: &'static str, glyph: &'static str, glyph_color: Hsla, label: String, on: bool, enabled: bool) -> Stateful<Div> {
        self.pill(id, glyph, glyph_color, label, on, enabled).children((!self.chips_compact.get()).then(|| ui::glyph(if on { "▴" } else { "▾" }, 12., theme::dim())))
    }

    /// A toolbar pill that flips a setting on click: a switch where `chip` has its chevron.
    fn toggle_chip(&self, id: &'static str, glyph: &'static str, label: String, on: bool, enabled: bool) -> Stateful<Div> {
        let color = if on { theme::accent() } else { theme::dim() };
        self.pill(id, glyph, color, label, on, enabled).children((!self.chips_compact.get()).then(|| ui::switch(on)))
    }

    fn pill(&self, id: &'static str, glyph: &'static str, glyph_color: Hsla, label: String, on: bool, enabled: bool) -> Stateful<Div> {
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .px_2()
            .py(px(3.))
            .rounded(ui::radius(8.))
            .text_xs()
            .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
            .when(!on, |d| d.text_color(theme::dim()))
            .child(ui::glyph(glyph, 13., glyph_color))
            // A label as short as "#1" fits even then.
            .children((!self.chips_bare.get() || label.chars().count() <= 3).then(|| div().min_w_0().truncate().child(ui::ellipsis(label))));
        if enabled { d.cursor_pointer().hover(|s| s.bg(theme::hover_bg()).text_color(theme::text())).active(|s| s.opacity(0.7)) } else { d.opacity(0.5) }
    }

    /// Chips for the composer toolbar: model, effort and permission mode (never skip-permissions, hard rule 5).
    /// Each opens a popover (`pop_view`) instead of cycling.
    /// Calls `f` with what the CLI picks when ccx passes no `--model` / `--effort` (settings files are re-read at most
    /// every 3 seconds, or when the working folder changes).
    pub(super) fn with_cli_defaults<R>(&self, f: impl FnOnce(&crate::cli_defaults::CliDefaults) -> R) -> R {
        let mut c = self.cli_defaults.borrow_mut();
        if !c.as_ref().is_some_and(|(at, cwd, _)| at.elapsed() < Duration::from_secs(3) && *cwd == self.cwd) {
            let extra = self.spawn_env();
            let d = crate::cli_defaults::CliDefaults::load(&self.cwd, &crate::cli_defaults::Env { extra: &extra });
            *c = Some((Instant::now(), self.cwd.clone(), d));
        }
        f(&c.as_ref().unwrap().2)
    }

    /// The model the CLI runs: the pick, else what the running CLI reported, else env / settings (None: the account
    /// default, not known until the CLI starts).
    pub(super) fn effective_model(&self) -> Option<String> {
        self.model.map(str::to_owned).or_else(|| self.transcript.init.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty())).or_else(|| self.with_cli_defaults(|d| d.model.clone()))
    }

    /// What "Default" in the Claude list resolves to: a running Claude session's report, else env / settings. A ChatGPT
    /// session reports its own model, which says nothing about it.
    pub(super) fn claude_default_now(&self) -> Option<String> {
        let running = self.transcript.init.as_ref().filter(|_| self.agent == ccx_session::Agent::Claude && self.model.is_none());
        running.map(|i| i.model.clone()).filter(|m| !m.is_empty()).or_else(|| self.with_cli_defaults(|d| d.model.clone()))
    }

    /// (effort the CLI runs at, forced by `CLAUDE_CODE_EFFORT_LEVEL`). None when it depends on a model not known yet.
    pub(super) fn effective_effort(&self) -> (Option<String>, bool) {
        if self.agent == ccx_session::Agent::Codex {
            return (self.codex_effort_now(), false);
        }
        let model = self.effective_model();
        self.with_cli_defaults(|d| match (&d.effort_env, self.effort) {
            (Some(e), _) => (Some(e.clone()), true),
            (None, Some(e)) => (Some(e.to_owned()), false),
            (None, None) => (d.effort(model.as_deref()), false),
        })
    }

    /// `room` is the width of the chips' row in unzoomed px; they stay on one line in it.
    pub(super) fn status_chips(&self, room: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy();
        let (model_label, model_short) = match MODELS.iter().find(|(_, m)| *m == self.model) {
            // A ChatGPT session ignores the Claude / local pick: name the agent, not the leftover model.
            _ if self.agent == ccx_session::Agent::Codex => {
                self.codex_model_name().map_or(("ChatGPT".to_owned(), "ChatGPT".to_owned()), |n| (format!("ChatGPT · {n}"), n))
            }
            Some((l, Some(_))) => (l.to_string(), l.to_string()),
            _ if self.model.and_then(crate::local_models::local_name).is_some() => {
                let n = self.model.and_then(crate::local_models::local_name).unwrap_or_default();
                (format!("Local · {n}"), n.to_owned())
            }
            _ => self.effective_model().map_or_else(|| ("Default".to_owned(), "Default".to_owned()), |m| {
                let name = crate::cli_defaults::model_name(&m);
                (format!("Default · {name}"), name)
            }),
        };
        let codex = self.agent == ccx_session::Agent::Codex;
        // The level picked on this agent: Claude's own, or the Codex one (a Claude pick means nothing to Codex).
        let picked: Option<String> = if codex { self.codex_effort_for_spawn() } else { self.effort.map(str::to_owned) };
        let effort_short = match (self.effective_effort().0, &picked) {
            (Some(e), _) => effort_name(&e),
            (None, Some(e)) => effort_name(e),
            (None, None) => "Auto".into(),
        };
        let effort_label = match (self.effective_effort(), &picked) {
            ((Some(e), true), _) => format!("{} · env", effort_name(&e)),
            (_, Some(e)) => effort_name(e),
            ((Some(e), false), None) => format!("Auto · {}", effort_name(&e)),
            ((None, _), None) => "Auto".into(),
        };
        let effort_label = if self.ultracode && !codex { format!("{effort_label} · Ultracode") } else { effort_label };
        let (mg, mc) = mode_glyph(self.mode.effective_for(self.agent));
        let mode_label = self.mode.label_for(self.agent);
        let toggle = |p: Pop| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                // Model and effort are grayed out mid-turn: a click must not arm a popover that pops up later.
                if p != Pop::Mode && this.busy() {
                    return;
                }
                this.pop = if this.pop == Some(p) { None } else { Some(p) };
                // Asked off the UI thread while the list is open, and refreshed until it closes.
                if this.pop == Some(Pop::Model) {
                    this.poll_local_models(cx);
                    this.load_codex_models(cx);
                } else if this.pop == Some(Pop::Effort) && this.agent == ccx_session::Agent::Codex {
                    // The levels come with the model list.
                    this.load_codex_models(cx);
                }
                cx.notify();
            }
        };
        // Would the full labels fit? Fast, separate copy, account and retro chips count only when they will be drawn.
        self.chips_compact.set(false);
        self.chips_bare.set(false);
        let fast = self.fast_label();
        let retro = self.friction_chip(cx);
        let mut labels = vec![model_label.as_str(), effort_label.as_str(), mode_label];
        labels.extend(fast.as_deref());
        let worktree = in_git_repo(&self.cwd) && self.worktree_chip_wanted();
        labels.extend(worktree.then(|| worktree_label(self.worktree_chip_on())));
        let switches = usize::from(fast.is_some()) + usize::from(worktree);
        labels.extend(self.account_chip(cx).is_some().then_some("#1"));
        let login = self.login_chip(cx).is_some().then(|| self.login_label(self.codex_login));
        labels.extend(login.as_deref());
        labels.extend(retro.is_some().then_some("Retro suggested"));
        let compact = too_wide(&labels, room - switches as f32 * SWITCH_EXTRA_W);
        self.chips_compact.set(compact);
        let retro = if compact { retro.and_then(|_| self.friction_chip(cx)) } else { retro };
        let model_tip = ui::tip_owned(format!("Model and version: {model_label}"));
        let effort_tip = ui::tip_owned(format!("Effort and Ultracode: {effort_label}"));
        let (model_label, effort_label) = if compact { (model_short, effort_short) } else { (model_label, effort_label) };
        // Below about six letters a chip, a cut label says nothing ("..").
        let chips = 3 + usize::from(fast.is_some()) + usize::from(worktree);
        self.chips_bare.set(compact && room < chips as f32 * (CHIP_FRAME_W + 6.0 * CHIP_CHAR_W) + if self.account_chip(cx).is_some() { 60.0 } else { 0.0 });
        // One line: chips that still do not fit shrink and are cut with "…".
        let shrink = |c: Stateful<Div>| c.flex_shrink().min_w(px(if self.chips_bare.get() { 30. } else { 40. }));
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap_1()
            .child(shrink(self.chip("chip-model", "◈", theme::dim(), model_label, self.pop == Some(Pop::Model), !busy)).when(self.pop != Some(Pop::Model), |c| c.tooltip(model_tip)).on_click(cx.listener(toggle(Pop::Model))))
            .child(shrink(self.chip("chip-effort", "◔", if self.ultracode && !codex { theme::accent() } else { theme::dim() }, effort_label, self.pop == Some(Pop::Effort), !busy)).when(self.pop != Some(Pop::Effort), |c| c.tooltip(effort_tip)).on_click(cx.listener(toggle(Pop::Effort))))
            .child(shrink(self.chip("chip-mode", mg, mc, mode_label.to_owned(), self.pop == Some(Pop::Mode), true)).when(self.pop != Some(Pop::Mode), |c| c.tooltip(ui::tip("Permission mode  ·  Shift+Tab"))).on_click(cx.listener(toggle(Pop::Mode))))
            .children(self.fast_chip(cx).map(shrink))
            .children(self.worktree_chip(cx).map(shrink))
            .children(self.account_chip(cx))
            .children(self.login_chip(cx).map(shrink))
            .children(retro)
    }

    /// The Fast chip's text, or `None` when it is switched off in Settings. Compact: without speeds or the reason.
    fn fast_label(&self) -> Option<String> {
        // Fast mode is Claude Code's; the Codex speed tiers belong to plans this build has not seen.
        if !self.settings.fast_chip || self.agent != ccx_session::Agent::Claude {
            return None;
        }
        let compact = self.chips_compact.get();
        if let Some(why) = self.fast_blocked() {
            return Some(if compact { "Fast unavailable".to_owned() } else { format!("Fast unavailable · {}", why.replace('_', " ")) });
        }
        let sp = self.transcript.speed;
        Some(match (self.fast_on(), sp.fast, sp.standard) {
            (true, _, _) if compact => "Fast".to_owned(),
            (false, _, _) if compact => "Fast off".to_owned(),
            (true, Some(f), Some(s)) if s > 0.0 => format!("Fast · {f:.0} tok/s ({:.1}x)", f / s),
            (true, Some(f), _) => format!("Fast · {f:.0} tok/s"),
            (true, None, _) => "Fast".to_owned(),
            (false, _, Some(s)) => format!("Fast off · {s:.0} tok/s"),
            (false, _, None) => "Fast off".to_owned(),
        })
    }

    /// The Fast chip: a one-click toggle for fast mode with the measured output speed of each mode.
    pub(super) fn fast_chip(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let label = self.fast_label()?;
        if let Some(why) = self.fast_blocked() {
            let tip = format!("Claude Code reports that fast mode cannot serve on this account right now ({})", why.replace('_', " "));
            return Some(self.toggle_chip("chip-fast", "⚡", label, false, false).tooltip(ui::tip_owned(tip)));
        }
        let on = self.fast_on();
        let cooling = self.transcript.last_result.as_ref().and_then(|r| r.fast_mode_state.as_deref()) == Some("cooldown");
        let tip = if cooling { "Fast mode is paused after a rate limit; requests run at standard speed for now" } else { "Fast mode: faster output on the same model, at a higher price per token. Speeds are measured on this session's replies of 100+ tokens. Applies from the next request." };
        Some(self.toggle_chip("chip-fast", "⚡", label, on, true).tooltip(ui::tip(tip)).on_click(cx.listener(|this, _, _, cx| this.toggle_fast(cx))))
    }

    /// The "Separate copy" (git worktree) chip. The start screen holds the switch, so before the first
    /// message the chip shows only while it is on, or once the chat has left the start screen (a notice is showing).
    /// After that it stays, greyed out, for as long as the session works in a worktree.
    pub(super) fn worktree_chip(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let fresh = self.worktree_choosable();
        if !in_git_repo(&self.cwd) || !self.worktree_chip_wanted() {
            return None;
        }
        let on = self.worktree_chip_on();
        let tip = match (fresh, self.copy_for_busy && self.worktree) {
            (true, true) => start::SEPARATE_COPY_BUSY,
            (true, false) => "Work on a separate copy: a git worktree (.claude/worktrees). Applies when the first message is sent.",
            (false, _) => "This session works on a separate copy, in its own git worktree",
        };
        let chip = self.toggle_chip("chip-worktree", "⎇", worktree_label(on).into(), on, fresh).tooltip(ui::tip(tip));
        Some(if fresh { chip.on_click(cx.listener(|this, _, _, cx| this.toggle_worktree(cx))) } else { chip })
    }

    fn worktree_chip_wanted(&self) -> bool {
        self.worktree_chip_on() || (self.worktree_choosable() && !self.transcript.items.is_empty())
    }

    /// The choice, or where the session really is: `worktree` is cleared on a resumed or taken-over session, and
    /// a new session's `cwd` stays at the main checkout, so `init` is what says the agent moved.
    fn worktree_chip_on(&self) -> bool {
        self.worktree || is_session_worktree(&self.cwd) || self.transcript.init.as_ref().is_some_and(|i| is_session_worktree(Path::new(&i.cwd)))
    }

    /// Nothing has been sent or loaded, so the worktree choice can still change. A pre-warmed idle process does not
    /// count as started, nor do ccx's own notices (a dropped pin, a launch that failed).
    pub(super) fn worktree_choosable(&self) -> bool {
        self.turns == 0 && self.resume.is_none() && !self.preparing && self.transcript.items.iter().all(|i| matches!(i, Item::Notice(_)))
    }

    pub(super) fn toggle_worktree(&mut self, cx: &mut Context<Self>) {
        self.worktree = !self.worktree;
        self.copy_picked = true;
        self.copy_for_busy = false;
        if self.settings.remember_worktree {
            self.settings.worktree = self.worktree;
            self.settings.save();
        }
        self.drop_warm_process();
        ccx_log::info!("worktree toggle -> {}", self.worktree);
        cx.notify();
    }

    /// A warm process was started for the other worktree choice: drop it, and warm again when the worktree is off.
    pub(super) fn drop_warm_process(&mut self) {
        self.stop_session();
        self.outbox.prewarm_seen = false;
    }

    /// The session that is mid-turn in this folder's own checkout, if any. With `background`, one whose background
    /// tasks are still running counts too: their end starts a turn.
    fn folder_busy(&self, background: bool) -> Option<u64> {
        let busy = |p: &&LiveSession| {
            let status = p.status();
            (matches!(status, LiveStatus::Working | LiveStatus::NeedsPermission) || (background && (status == LiveStatus::Background || p.transcript.background_busy())))
                && !(p.worktree || is_session_worktree(&p.cwd) || p.transcript.init.as_ref().is_some_and(|i| is_session_worktree(Path::new(&i.cwd))))
                && (p.cwd == self.cwd || ccx_history::canonical(&p.cwd) == ccx_history::canonical(&self.cwd))
        };
        self.parked.iter().find(busy).map(|p| p.uid)
    }

    /// Turns the separate copy on for a new session while another works in this folder, so the two do not edit and
    /// commit in one checkout, and off again if that one finishes before anything is sent.
    pub(super) fn avoid_busy_folder(&mut self) {
        let eligible = self.settings.auto_separate_copy
            && !self.copy_picked
            // On by choice (or remembered) is not ccx's to change.
            && (!self.worktree || self.copy_for_busy)
            && self.worktree_choosable()
            // A phone is already talking to this process.
            && !(self.session.is_some() && self.transcript.remote.wanted)
            // A workflow says for itself whether it wants a worktree.
            && !self.workflows.cfgs.contains_key(&self.uid);
        if !eligible {
            return;
        }
        if self.worktree {
            if self.folder_busy(true).is_some() {
                return;
            }
            ccx_log::info!("separate copy off uid={}: the folder is free again", self.uid);
        } else {
            let Some(other) = self.folder_busy(false).filter(|_| in_git_repo(&self.cwd)) else { return };
            ccx_log::info!("separate copy on uid={}: session uid={other} is working in this folder", self.uid);
        }
        self.worktree = !self.worktree;
        self.copy_for_busy = self.worktree;
        self.drop_warm_process();
    }

    /// The open model / effort / mode popover, shown just above the composer.
    pub(super) fn pop_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // The mode picker stays usable mid-turn; model and effort wait for the turn to end.
        let which = self.pop.filter(|p| *p == Pop::Mode || !self.busy()).filter(|p| *p != Pop::Account)?;
        type Act = Box<dyn Fn(&mut ChatView, &mut Context<ChatView>)>;
        // (glyph, glyph colour, label, second line, selected, action)
        // No action and no glyph: a group heading. No action with a glyph: a row that cannot be picked.
        let rows: Vec<(&'static str, Hsla, String, Option<String>, bool, Option<Act>)> = match which {
            Pop::Model => {
                let switch_cost = crate::tips::model_switch_cost(self.transcript.context_tokens);
                let default_now = self.claude_default_now();
                let head = |t: &str, note: Option<&str>| ("", theme::dim(), t.to_owned(), note.map(str::to_owned), false, None::<Act>);
                // A different model starts from a cold cache, and the other agent from an empty conversation: said once, on
                // the heading, not on every row.
                let note = |a: ccx_session::Agent| {
                    if a == self.agent {
                        switch_cost.clone()
                    } else {
                        (!self.blank_session()).then(|| format!("Opens a new {} session in this folder", a.name()))
                    }
                };
                let mut rows = vec![head("Claude", note(ccx_session::Agent::Claude).as_deref())];
                rows.extend(MODELS
                    .iter()
                    .map(|(l, m)| {
                        let m = *m;
                        let sub = match m {
                            None => Some(default_now.as_deref().map_or("Your account's default (shown once the CLI starts)".to_owned(), |d| format!("The CLI picks {}", crate::cli_defaults::model_name(d)))),
                            Some(id) if !id.starts_with("claude-") => Some("Always the newest version".to_owned()),
                            _ => None,
                        };
                        let on = self.model == m && self.agent == ccx_session::Agent::Claude;
                        ("◈", theme::dim(), l.to_string(), sub, on, Some(Box::new(move |t: &mut Self, cx: &mut Context<Self>| {
                            t.pick_claude(cx);
                            t.set_model(m, cx)
                        }) as Act))
                    }));
                let claude = std::mem::take(&mut rows);
                rows.push(head("ChatGPT", note(ccx_session::Agent::Codex).as_deref()));
                let codex_sub = match ccx_session::Agent::Codex.unavailable() {
                    Some(why) => why,
                    None if self.agent == ccx_session::Agent::Codex => "This session runs on ChatGPT; the model is the one your Codex login picks".to_owned(),
                    None if self.blank_session() => "Start this session on ChatGPT through the Codex CLI".to_owned(),
                    None => "This session keeps its agent; picking this opens a new ChatGPT session in the same folder".to_owned(),
                };
                match self.codex_models.as_ref().filter(|l| !l.is_empty()).filter(|_| ccx_session::Agent::Codex.unavailable().is_none()) {
                    Some(list) => {
                        let now = self.codex_model_info().map(|m| m.id.clone());
                        for m in list {
                            let id = m.id.clone();
                            let on = self.agent == ccx_session::Agent::Codex && now.as_deref() == Some(m.id.as_str());
                            let sub = if m.description.is_empty() { None } else { Some(m.description.clone()) };
                            rows.push(("◈", theme::dim(), m.name.clone(), sub, on, Some(Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.pick_codex_model(&id, cx)) as Act)));
                        }
                    }
                    None => {
                        let loading = self.codex_listing;
                        let sub = if loading { "Reading the models your ChatGPT login can use…".to_owned() } else { codex_sub };
                        rows.push(("◈", theme::dim(), "ChatGPT (Codex)".to_owned(), Some(sub), self.agent == ccx_session::Agent::Codex, Some(Box::new(|t: &mut Self, cx: &mut Context<Self>| t.use_agent_here(ccx_session::Agent::Codex, cx)) as Act)));
                    }
                }
                // The session's own agent comes first, so the model it runs is in view when the list opens.
                if self.agent == ccx_session::Agent::Codex {
                    rows.extend(claude);
                } else {
                    rows.splice(0..0, claude);
                }
                rows.push(head("Local", Some("Run on this computer through Ollama: no account, no usage cost")));
                match &self.local_probe {
                    None => rows.push(("◈", theme::dim(), "Looking for Ollama…".to_owned(), None, false, None)),
                    Some(crate::local_models::Probe::NotRunning) if crate::local_models::installed() => rows.push(("◈", theme::dim(), "Starting Ollama…".to_owned(), Some("The list fills in when it is up".to_owned()), false, None)),
                    Some(crate::local_models::Probe::NotRunning) => rows.push(("◈", theme::dim(), "Ollama is not installed".to_owned(), Some("Install it from ollama.com; models appear here on their own".to_owned()), false, None)),
                    Some(crate::local_models::Probe::Installed(list)) if list.is_empty() => rows.push(("◈", theme::dim(), "No models installed".to_owned(), Some("Install one with `ollama pull <model>`".to_owned()), false, None)),
                    Some(crate::local_models::Probe::Installed(list)) => {
                        for lm in list {
                            let id = super::defaults::intern(&lm.id());
                            // A model Ollama says Claude Code cannot run on is shown greyed with the reason, not offered:
                            // its first send would only fail after Claude Code's retries.
                            let pick = lm.unfit.is_none().then(|| {
                                Box::new(move |t: &mut Self, cx: &mut Context<Self>| {
                                    t.pick_claude(cx);
                                    t.set_model(Some(id), cx)
                                }) as Act
                            });
                            rows.push(("◈", theme::dim(), lm.name.clone(), Some(lm.detail()).filter(|d| !d.is_empty()), self.model == Some(id) && self.agent == ccx_session::Agent::Claude, pick));
                        }
                    }
                }
                rows
            }
            Pop::Effort if self.agent == ccx_session::Agent::Codex => {
                // ChatGPT's own levels for the model in use, as the login lists them.
                let levels = self.codex_efforts();
                if levels.is_empty() {
                    let why = match &self.codex_models {
                        _ if self.codex_listing => "Reading the levels your ChatGPT login offers…",
                        Some(l) if !l.is_empty() => "This model has no other levels",
                        _ => "The levels appear once the model list is read",
                    };
                    vec![("◔", theme::dim(), "Auto".to_owned(), Some(why.to_owned()), true, None::<Act>)]
                } else {
                    let default = self.codex_model_info().and_then(|m| m.default_effort.clone());
                    let picked = self.codex_effort_for_spawn();
                    let auto_sub = default.as_deref().map_or("The model's default".to_owned(), |d| format!("The model picks {}", effort_name(d)));
                    let mut rows = vec![("◔", theme::dim(), "Auto".to_owned(), Some(auto_sub), picked.is_none(), Some(Box::new(|t: &mut Self, cx: &mut Context<Self>| t.set_codex_effort(None, cx)) as Act))];
                    rows.extend(levels.iter().map(|(l, d)| {
                        let level = l.clone();
                        ("◔", theme::dim(), effort_name(l), Some(d.clone()).filter(|d| !d.is_empty()), picked.as_deref() == Some(l.as_str()), Some(Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.set_codex_effort(Some(level.clone()), cx)) as Act))
                    }));
                    rows
                }
            }
            Pop::Effort => {
                let model = self.effective_model();
                let auto_now = self.with_cli_defaults(|d| d.effort(model.as_deref()));
                EFFORTS
                    .iter()
                    .map(|(l, e, d)| {
                        let e = *e;
                        let sub = match (e, &auto_now) {
                            (None, Some(a)) => format!("The CLI picks {} for this model", effort_name(a)),
                            (None, None) => "The model's default (shown once the CLI starts)".to_owned(),
                            _ => d.to_string(),
                        };
                        ("◔", theme::dim(), l.to_string(), Some(sub), self.effort == e, Some(Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.set_effort(e, cx)) as Act))
                    })
                    .collect()
            }
            Pop::Mode => PermissionMode::modes_for(self.agent)
                .iter()
                .map(|mm| {
                    let mm = *mm;
                    let agent = self.agent;
                    let (g, c) = mode_glyph(mm);
                    (g, c, mm.label_for(agent).to_string(), Some(mm.hint_for(agent).to_string()), self.mode.effective_for(agent) == mm, Some(Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.set_mode(mm, cx)) as Act))
                })
                .collect(),
            Pop::Account => return None, // `account_pop`
            Pop::Login => self.login_rows(),
        };
        let title = match which {
            Pop::Model => "Model",
            Pop::Effort => "Effort",
            Pop::Mode => "Permission mode",
            Pop::Account => "Account",
            Pop::Login => "ChatGPT login",
        };
        let mut skipping = false;
        let items = rows.into_iter().enumerate().filter_map(|(i, (g, c, label, sub, on, act))| {
            let Some(act) = act else {
                // Heading, or a row that cannot be picked.
                let head = g.is_empty();
                if !head && skipping {
                    return None;
                }
                let folded = head && self.model_folded.contains(&label);
                if head {
                    skipping = folded;
                }
                let key = label.clone();
                let el = div()
                    .id(("pop", i))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .px_2()
                    .when(head, |d| d.pt_2().pb(px(2.)).border_t_1().border_color(theme::border()).cursor_pointer().hover(|s| s.text_color(theme::text())))
                    .when(!head, |d| d.py(px(6.)).opacity(0.6))
                    .text_color(theme::dim())
                    .child(div().flex().items_center().gap_1().when(head, |d| d.text_xs().font_weight(FontWeight::SEMIBOLD)).children(head.then(|| ui::glyph(if folded { "▸" } else { "▾" }, 10., theme::dim()))).child(label))
                    .children(sub.filter(|_| !folded).map(|t| div().text_xs().child(t)))
                    .when(head, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            match this.model_folded.iter().position(|f| *f == key) {
                                Some(p) => drop(this.model_folded.remove(p)),
                                None => this.model_folded.push(key.clone()),
                            }
                            cx.notify();
                        }))
                    })
                    .into_any_element();
                return Some(el);
            };
            if skipping {
                return None;
            }
            Some(div()
                .id(("pop", i))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(6.))
                .rounded(ui::radius(8.))
                .cursor_pointer()
                .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
                .when(!on, |d| d.text_color(theme::text()))
                .hover(|s| s.bg(theme::accent_bg()))
                .active(|s| s.opacity(0.7))
                .child(div().w(px(16.)).flex_none().child(ui::glyph(g, 14., c)))
                .child(div().flex_1().min_w_0().flex().flex_col().child(label).children(sub.map(|t| div().text_xs().text_color(theme::dim()).child(t))))
                .child(div().flex_none().w(px(14.)).children(on.then(|| ui::glyph("✓", 14., theme::accent()))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    act(this, cx);
                    this.pop = None;
                    cx.notify();
                }))
                .into_any_element())
        });
        // Ultracode is a switch next to the effort levels, not one of them (it stays on at any level).
        // Env override, hint, cache cost and Ultracode are Claude Code's; a ChatGPT session shows only its levels.
        let claude_effort = which == Pop::Effort && self.agent != ccx_session::Agent::Codex;
        let ultracode = claude_effort.then(|| {
            div()
                .id("pop-ultracode")
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .mt_1()
                .px_2()
                .py(px(6.))
                .rounded(ui::radius(8.))
                .border_t_1()
                .border_color(theme::border())
                .cursor_pointer()
                .hover(|s| s.bg(theme::accent_bg()))
                .active(|s| s.opacity(0.7))
                .child(div().w(px(16.)).flex_none().child(ui::glyph("✦", 14., theme::accent())))
                .child(div().flex_1().min_w_0().flex().flex_col().child("Ultracode").child(div().text_xs().text_color(theme::dim()).child("Applies at the next message")))
                .child(ui::switch(self.ultracode))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_ultracode(cx)))
        });
        let card = div()
                        .id("pop-card")
                        .occlude()
                        .w(px(290.))
                        .max_h(px(380.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .p_1p5()
                        .rounded(ui::radius(12.))
                        .bg(theme::surface())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(2))
                        .child(div().flex_none().flex().items_center().justify_between().px_2().pb_1().child(ui::label(title)).children((which == Pop::Mode).then(|| ui::kbd("Shift+Tab"))))
                        .children(claude_effort.then(|| self.with_cli_defaults(|d| d.effort_env.clone())).flatten().map(|e| {
                            div().flex_none().px_2().pb_1().text_xs().text_color(theme::warn()).child(format!("CLAUDE_CODE_EFFORT_LEVEL={e} is set and overrides the level picked here."))
                        }))
                        .children((claude_effort && !self.busy()).then(|| self.effective_effort().0.and_then(|e| crate::effort_hint::suggest(&self.transcript.items, &e))).flatten().map(|h| div().flex_none().px_2().pb_1().text_xs().text_color(theme::dim()).child(h)))
                        .children(claude_effort.then(|| crate::tips::cache_change_cost(crate::tips::CacheChange::Effort, self.transcript.context_tokens, self.idle_for())).flatten().map(|c| div().flex_none().px_2().pb_1().text_xs().text_color(theme::warn()).child(c)))
                        .child(div().relative().flex().flex_col().min_h_0().child(div().id("pop-scroll").track_scroll(&self.scrolls.pop).flex().flex_col().gap(px(2.)).min_h_0().overflow_y_scroll().children(items)).child(ui::scrollbar("pop", self.scrolls.pop.clone())))
                        .children(ultracode);
        let card = self.click_away(card, |t| t.pop, |t, _| t.pop = None, cx).with_animation(
            match which {
                Pop::Model => "pop-model",
                Pop::Effort => "pop-effort",
                Pop::Mode | Pop::Account | Pop::Login => "pop-mode",
            },
            Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
            |el, d| el.opacity(d).relative().top(px((1.0 - d) * 6.0)),
        );
        // A zero-height anchor just above the composer: the popover floats over the transcript (absolute, growing
        // upwards) instead of taking layout space, so opening it never pushes the chat up.
        Some(
            div().w_full().h_0().relative().child(div().absolute().bottom_0().left_0().right_0().flex().justify_center().px_6().pb_1().child(
                div().w_full().max_w(px(self.settings.width.px())).flex().child(card),
            )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use core::prelude::v1::test;
    use gpui::TestAppContext;

    #[test]
    fn chips_turn_compact_only_when_the_full_labels_do_not_fit() {
        // The labels of a running session; 520 px is the row beside the usage meter in a 1040 px window.
        let labels = ["Default · claude-mock", "Auto · High", "Ask before edits", "Fast off", "#1"];
        assert!(super::too_wide(&labels, 520.0));
        assert!(!super::too_wide(&labels, 700.0));
    }

    /// The choice stays open on a new chat whose idle process is already running, and can be switched both ways.
    #[gpui::test]
    fn worktree_chip_survives_prewarm(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let exe = crate::test_mock::exe("mock-claude");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let opts = Arc::new(Options { claude: exe, cwd: dir.path().to_path_buf(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            v.settings.prewarm = true;
            v.outbox.prewarm_seen = false;
            v.prewarm();
            assert!(v.session.is_some());
            assert!(v.worktree_choosable());
            assert!(v.worktree_chip(cx).is_none(), "off, the switch lives on the start screen");
            v.toggle_worktree(cx);
            // The killed process still reports its exit from its reader thread: that must not reach the chat.
            std::thread::sleep(Duration::from_secs(1));
            v.pump_apply();
            assert!(v.transcript.items.is_empty(), "stopping the warm process is not an error");
            v.prewarm();
            assert!(v.worktree && v.session.is_none(), "a worktree chat is not pre-warmed");
            assert!(v.worktree_chip(cx).is_some());
            v.toggle_worktree(cx);
            v.prewarm();
            assert!(!v.worktree && v.session.is_some(), "warm again once the worktree is off");
        });
    }

    /// A resumed or taken-over session has `worktree` cleared: where it works still keeps the chip up.
    #[gpui::test]
    fn worktree_chip_stays_on_a_session_in_a_worktree(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let exe = crate::test_mock::exe("mock-claude");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let tree = dir.path().join(".claude").join("worktrees").join("a-b-c");
        std::fs::create_dir_all(&tree).unwrap();
        let opts = Arc::new(Options { claude: exe, cwd: dir.path().to_path_buf(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            v.settings.prewarm = false;
            v.worktree = false;
            v.turns = 1;
            assert!(v.worktree_chip(cx).is_none(), "a session in the main checkout");
            v.cwd = tree.clone();
            assert!(v.worktree_chip(cx).is_some(), "a saved session opened in its worktree");
        });
        assert!(super::is_session_worktree(&tree.join("crates")));
        assert!(!super::is_session_worktree(&dir.path().join(".claude").join("worktrees")));
        assert!(!super::is_session_worktree(dir.path()));
    }

    #[gpui::test]
    fn new_sessions_start_with_the_last_worktree_choice(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let exe = crate::test_mock::exe("mock-claude");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let cwd = dir.path().to_path_buf();
        let opts = Arc::new(Options { claude: exe, cwd: cwd.clone(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            v.settings.prewarm = false;
            assert!(!v.worktree);
            v.toggle_worktree(cx);
            v.new_session(cwd.clone(), cx);
            assert!(v.worktree, "on is remembered");
            v.toggle_worktree(cx);
            v.new_session(cwd.clone(), cx);
            assert!(!v.worktree, "so is off");
            v.toggle_worktree(cx);
            v.settings.remember_worktree = false;
            v.new_session(cwd.clone(), cx);
            assert!(!v.worktree, "not carried over once remembering is off");
            v.toggle_worktree(cx);
            v.toggle_worktree(cx);
            assert!(v.settings.worktree, "and the stored choice is left alone");
        });
    }

    /// A second session stacked on a working one gets its own copy, unless the user says otherwise.
    #[gpui::test]
    fn a_busy_folder_turns_the_separate_copy_on(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let exe = crate::test_mock::exe("mock-claude");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let cwd = ccx_history::canonical(dir.path());
        let opts = Arc::new(Options { claude: exe, cwd: cwd.clone(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "perm_allow".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            v.settings.prewarm = true;
            v.settings.worktree = false;
            v.worktree = false;
            v.new_session(cwd.clone(), cx);
            v.avoid_busy_folder();
            assert!(!v.worktree, "nothing else is working here");
            assert!(v.submit("go".into(), cx));
            let busy = v.uid;
            v.new_session(cwd.clone(), cx);
            v.prewarm();
            assert!(v.worktree && v.session.is_none(), "on before anything is warmed");

            // The other session starts working after this one was warmed.
            v.new_session(cwd.clone(), cx);
            v.settings.auto_separate_copy = false;
            v.outbox.prewarm_seen = false;
            v.prewarm();
            assert!(v.session.is_some(), "a warm process in the shared folder");
            v.settings.auto_separate_copy = true;
            v.avoid_busy_folder();
            assert!(v.worktree && v.copy_for_busy, "on while the first session works");
            assert!(v.session.is_none(), "the warm process was for the shared folder");

            let at = v.parked.iter().position(|p| p.uid == busy).unwrap();
            let first = v.parked.remove(at);
            v.avoid_busy_folder();
            assert!(!v.worktree && !v.copy_for_busy, "off again once the other session is done");
            v.parked.push(first);
            v.avoid_busy_folder();
            assert!(v.worktree && v.copy_for_busy, "and on again when it is back at work");
            v.toggle_worktree(cx);
            v.avoid_busy_folder();
            assert!(!v.worktree && !v.copy_for_busy, "switched off by hand, it stays off");

            v.new_session(cwd.clone(), cx);
            v.settings.auto_separate_copy = false;
            v.avoid_busy_folder();
            assert!(!v.worktree, "the setting turns it off");
            v.settings.auto_separate_copy = true;

            v.parked.iter_mut().find(|p| p.uid == busy).unwrap().worktree = true;
            v.avoid_busy_folder();
            assert!(!v.worktree, "a session on its own copy is not in the way");
        });
    }
}
