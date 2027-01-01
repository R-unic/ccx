//! First run: which agents do you use, and sign in to the first account.
//!
//! A card on the start screen until it is answered or skipped (`Settings::onboarded`; a settings file from before this
//! existed counts as answered). It asks each CLI whether it is installed and signed in, and runs the CLI's own sign-in
//! command (`claude auth login`, `codex login`) when asked: ccx never reads a token or credential file, and only the
//! "signed in" yes/no of `auth status` is kept (hard rules 2 and 4: more accounts are added later through cswap, by the
//! user). Local models only need Ollama running, which the model picker probes the same way. A missing `claude` or
//! `cswap` can be installed from here and from the Accounts page (`installer.rs`).

use super::*;
use crate::installer::{self, Target};
use crate::local_models::{self, Probe};
use ccx_proc::SpawnSpec;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// What one agent's CLI looked like when asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Tool {
    pub installed: bool,
    pub signed_in: bool,
}

#[derive(Debug, Clone)]
pub(super) struct Detected {
    pub claude: Tool,
    pub codex: Tool,
    /// Whether `codex` was asked who is signed in: only once ChatGPT is in use, so `codex.signed_in` means nothing
    /// until then.
    pub codex_asked: bool,
    pub local: Probe,
}

impl Detected {
    /// Codex is installed but was not started, so its sign-in is unknown.
    pub(super) fn codex_unchecked(&self) -> bool {
        self.codex.installed && !self.codex_asked
    }
}

/// `claude auth status` prints JSON with `"loggedIn": true`. Nothing else in it is read.
pub(super) fn claude_signed_in(stdout: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(stdout).ok().and_then(|v| v.get("loggedIn").and_then(|b| b.as_bool())).unwrap_or(false)
}

fn ask(spec: SpawnSpec) -> Option<(bool, String)> {
    let mut c = spec.command();
    c.stdin(std::process::Stdio::null());
    let o = c.output().ok()?;
    Some((o.status.success(), String::from_utf8_lossy(&o.stdout).into_owned()))
}

fn detect(claude: std::path::PathBuf, ask_codex: bool) -> Detected {
    let claude_tool = if claude.as_os_str().is_empty() {
        Tool { installed: false, signed_in: false }
    } else {
        match ask(SpawnSpec::new(&claude).args(["auth", "status"])) {
            Some((_, out)) => Tool { installed: true, signed_in: claude_signed_in(&out) },
            None => Tool { installed: false, signed_in: false },
        }
    };
    let codex_tool = match ccx_proc::resolve_program("codex") {
        Some(p) => Tool { installed: true, signed_in: ask_codex && ask(SpawnSpec::new(p).args(["login", "status"])).is_some_and(|(ok, _)| ok) },
        None => Tool { installed: false, signed_in: false },
    };
    Detected { claude: claude_tool, codex: codex_tool, codex_asked: ask_codex, local: local_models::probe() }
}

/// State of the card. Everything is behind `Arc`/atomics so the card can start work from `&self` while drawing.
#[derive(Default)]
pub(super) struct Onboard {
    asked: AtomicBool,
    detected: Arc<Mutex<Option<Detected>>>,
    /// Which sign-in is running (`claude` / `codex`) and its cancel flag.
    signing: Mutex<Option<(&'static str, Arc<AtomicBool>)>>,
    /// Sends a pasted authentication code to the running sign-in.
    code: Mutex<Option<std::sync::mpsc::Sender<String>>>,
    outcome: Arc<Mutex<Option<(&'static str, Result<(), String>)>>>,
    error: Mutex<Option<String>>,
    /// The page and device code the running sign-in printed.
    hint: Arc<Mutex<ccx_accounts::SignInHint>>,
    /// `codex logout` is running.
    signing_out: Arc<AtomicBool>,
    /// The ChatGPT login the running Codex sign-in or sign-out is for (0: Codex's own).
    login: Mutex<u32>,
    /// The toggles once touched; before that the installed agents are on.
    picks: Mutex<Option<Vec<&'static str>>>,
    install: Arc<Mutex<Installing>>,
}

/// The installers ccx is running for the user.
#[derive(Default)]
struct Installing {
    now: Option<Target>,
    /// They ended, and the window has not looked again yet.
    finished: bool,
    error: Option<String>,
}

/// What is missing and can be installed. `claude` counts only when ccx looks it up by name: a `--claude` path that
/// does not work is not something an installer fixes.
fn installable(claude: &std::path::Path, claude_installed: bool, cswap_found: bool) -> Vec<Target> {
    let claude_missing = !claude_installed && claude.components().count() == 1;
    [claude_missing.then_some(Target::Claude), (!cswap_found).then_some(Target::Cswap)].into_iter().flatten().collect()
}

const AGENTS: [(&str, &str); 3] = [("claude", "Claude Code"), ("codex", "ChatGPT (Codex)"), ("local", "Local models (Ollama)")];

impl ChatView {
    /// Whether the first-run card is showing.
    pub(super) fn onboarding_open(&self) -> bool {
        !self.settings.onboarded
    }

    fn onboard_detect(&self) {
        if self.onboard.asked.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.onboard.detected.lock().unwrap() = None;
        let (slot, w, claude, ask_codex) = (self.onboard.detected.clone(), self.waker.clone(), self.opts.claude.clone(), self.codex_used);
        std::thread::Builder::new()
            .name("ccx-onboard-detect".into())
            .spawn(move || {
                let d = detect(claude, ask_codex);
                *slot.lock().unwrap() = Some(d);
                w.wake();
            })
            .ok();
    }

    /// `device`: Codex's device-code sign-in (`--device-auth`), for when the browser cannot reach this machine.
    /// `login`: the ChatGPT login a Codex sign-in is for (0: Codex's own).
    fn onboard_sign_in(&self, which: &'static str, device: bool, login: u32) {
        let mut signing = self.onboard.signing.lock().unwrap();
        if signing.is_some() {
            return;
        }
        if which == "codex" {
            *self.onboard.login.lock().unwrap() = login;
        }
        let spec = match which {
            "claude" => SpawnSpec::new(&self.opts.claude).args(["auth", "login"]),
            _ => match ccx_proc::resolve_program("codex") {
                Some(p) if device => SpawnSpec::new(p).args(["login", "--device-auth"]),
                Some(p) => SpawnSpec::new(p).arg("login"),
                None => return,
            },
        };
        // An extra ChatGPT login signs in inside its own folder.
        let home = if which == "codex" { self.login_home(*self.onboard.login.lock().unwrap()) } else { None };
        let spec = match home {
            Some(h) => spec.env("CODEX_HOME", h),
            None => spec,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        *signing = Some((which, cancel.clone()));
        *self.onboard.error.lock().unwrap() = None;
        *self.onboard.hint.lock().unwrap() = Default::default();
        let (out, w) = (self.onboard.outcome.clone(), self.waker.clone());
        let hint_sink: ccx_accounts::HintSink = {
            let w = w.clone();
            (self.onboard.hint.clone(), Arc::new(move || w.wake()), !device)
        };
        let (code_tx, code_rx) = std::sync::mpsc::channel();
        *self.onboard.code.lock().unwrap() = Some(code_tx);
        std::thread::Builder::new()
            .name("ccx-onboard-login".into())
            .spawn(move || {
                let what = if which == "claude" { "claude auth login" } else { "codex login" };
                let r = ccx_accounts::sign_in_hinted(spec, what, &cancel, &code_rx, Some(hint_sink));
                *out.lock().unwrap() = Some((which, r));
                w.wake();
            })
            .ok();
    }

    /// Runs the official installer of each of `targets` in turn, stopping at the first that fails.
    fn install_tools(&self, targets: Vec<Target>) {
        let state = self.onboard.install.clone();
        {
            let mut s = state.lock().unwrap();
            if s.now.is_some() {
                return;
            }
            *s = Installing { now: targets.first().copied(), ..Default::default() };
        }
        let w = self.waker.clone();
        std::thread::Builder::new()
            .name("ccx-install".into())
            .spawn(move || {
                let r = targets.iter().try_for_each(|&t| {
                    state.lock().unwrap().now = Some(t);
                    w.wake();
                    installer::install(t).map_err(|e| format!("Could not install {}: {e}", t.label()))
                });
                *state.lock().unwrap() = Installing { now: None, finished: true, error: r.err() };
                w.wake();
            })
            .ok();
    }

    /// Takes up what the installers put in place, without a restart.
    pub(super) fn pump_install(&mut self) {
        if !std::mem::take(&mut self.onboard.install.lock().unwrap().finished) {
            return;
        }
        self.provider_recheck();
        self.accounts.rediscover();
        // A new chat that found no `claude` to start warms one now.
        self.outbox.prewarm_seen = false;
    }

    /// The offer to install what is missing, for the first-run card and the Accounts page. `None` when nothing is, or
    /// while the CLIs are still being asked.
    pub(super) fn install_offer(&self, tools: Option<&Detected>, cx: &mut Context<Self>) -> Option<Div> {
        let (now, error) = {
            let s = self.onboard.install.lock().unwrap();
            (s.now, s.error.clone())
        };
        let targets = tools.map(|d| installable(&self.opts.claude, d.claude.installed, self.accounts.cswap_program().is_some())).unwrap_or_default();
        if now.is_none() && error.is_none() && targets.is_empty() {
            return None;
        }
        let text = match now {
            Some(t) => format!("Installing {}… this can take a few minutes.", t.label()),
            None => {
                let what = targets.iter().map(|t| t.label()).collect::<Vec<_>>().join(" and ");
                let why = if targets.contains(&Target::Cswap) { " cswap lets you use several Claude accounts." } else { "" };
                format!("ccx can install {what} for you with the official installers, without admin rights.{why}")
            }
        };
        let button = (now.is_none() && !targets.is_empty()).then(|| {
            let tip = format!("Runs, hidden, in this order as needed: `{}` (Claude Code); `{}` and `uv tool install claude-swap` (cswap).", installer::CLAUDE_SCRIPT, installer::UV_SCRIPT);
            ui::button("install-missing", "Install for me", ui::Kind::Secondary).text_xs().tooltip(ui::tip_owned(tip)).on_click(cx.listener(move |this, _, _, cx| {
                this.install_tools(targets.clone());
                cx.notify();
            }))
        });
        let row = div().flex().items_center().gap_3().child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(text)).children(button);
        Some(div().flex().flex_col().gap_2().child(row).children(error.map(|e| div().text_xs().text_color(theme::warn()).child(ccx_log::clip(&e, 240).to_string()))))
    }

    /// Fold a finished sign-in into the card: a success asks the CLIs again.
    fn onboard_settle(&self) {
        let Some((which, r)) = self.onboard.outcome.lock().unwrap().take() else { return };
        *self.onboard.signing.lock().unwrap() = None;
        if which == "codex" {
            // Its kept app-server read the folder before the change: ask a fresh one.
            if let Some(c) = self.codex_for(*self.onboard.login.lock().unwrap()) {
                ccx_session::codex_history::forget(&c);
            }
            self.refresh_logins();
        }
        match r {
            Ok(()) => self.onboard.asked.store(false, Ordering::SeqCst),
            Err(e) if e == "cancelled" => {}
            Err(e) => *self.onboard.error.lock().unwrap() = Some(e),
        }
    }

    /// What the CLIs said when last asked (starting the question once), for the Accounts page. `None` while asking.
    pub(super) fn provider_tools(&self) -> Option<Detected> {
        self.onboard_detect();
        self.onboard_settle();
        self.onboard.detected.lock().unwrap().clone()
    }

    /// Signs ChatGPT login `login` out through `codex logout` (the CLI removes its own login; ccx touches no file), then
    /// asks again.
    pub(super) fn provider_sign_out(&self, login: u32) {
        if self.onboard.signing_out.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(p) = ccx_proc::resolve_program("codex") else {
            self.onboard.signing_out.store(false, Ordering::SeqCst);
            return;
        };
        *self.onboard.login.lock().unwrap() = login;
        let spec = match self.login_home(login) {
            Some(h) => SpawnSpec::new(p).arg("logout").env("CODEX_HOME", h),
            None => SpawnSpec::new(p).arg("logout"),
        };
        *self.onboard.error.lock().unwrap() = None;
        let (flag, w, outcome) = (self.onboard.signing_out.clone(), self.waker.clone(), self.onboard.outcome.clone());
        std::thread::Builder::new()
            .name("ccx-codex-logout".into())
            .spawn(move || {
                let ok = ask(spec).is_some_and(|(ok, _)| ok);
                // A failure is reported through the same slot a failed sign-in uses.
                *outcome.lock().unwrap() = Some(("codex", if ok { Ok(()) } else { Err("codex logout failed. Run it in a terminal to see why.".to_owned()) }));
                flag.store(false, Ordering::SeqCst);
                w.wake();
            })
            .ok();
    }

    /// Starts Codex's own sign-in for ChatGPT login `login`.
    pub(super) fn provider_sign_in_login(&self, login: u32, device: bool) {
        if self.provider_signing_out() || self.onboard.signing.lock().unwrap().is_some() {
            return;
        }
        self.onboard_sign_in("codex", device, login);
    }

    /// The ChatGPT login whose sign-in is running.
    pub(super) fn provider_signing_login(&self) -> Option<u32> {
        self.provider_signing("codex").then(|| *self.onboard.login.lock().unwrap())
    }

    /// The ChatGPT login the last Codex sign-in or sign-out was for.
    pub(super) fn provider_login(&self) -> u32 {
        *self.onboard.login.lock().unwrap()
    }

    /// The cancel flag of the running sign-in.
    pub(super) fn provider_cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.onboard.signing.lock().unwrap().as_ref().map(|(_, c)| c.clone())
    }

    /// Whether `codex logout` is running.
    pub(super) fn provider_signing_out(&self) -> bool {
        self.onboard.signing_out.load(Ordering::SeqCst)
    }

    /// The page and device code the running sign-in printed.
    pub(super) fn provider_hint(&self) -> ccx_accounts::SignInHint {
        self.onboard.hint.lock().unwrap().clone()
    }

    /// Asks the CLIs again the next time they are read (a page was opened, or a sign-in ended).
    pub(super) fn provider_recheck(&self) {
        self.onboard.asked.store(false, Ordering::SeqCst);
    }

    /// The last sign-in failure, if any.
    pub(super) fn provider_error(&self) -> Option<String> {
        self.onboard.error.lock().unwrap().clone()
    }

    /// Sign in / Cancel (and Paste code while waiting) buttons for one CLI's own login, shared by the first-run card
    /// and the Accounts page. `which` is `claude` or `codex`.
    pub(super) fn provider_sign_in_buttons(&self, which: &'static str, label: &'static str, id: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let signing = self.onboard.signing.lock().unwrap().as_ref().map(|(w, c)| (*w, c.clone()));
        let busy_here = signing.as_ref().is_some_and(|(w, _)| *w == which);
        if busy_here {
            let cancel = signing.map(|(_, c)| c);
            return vec![
                ui::button(("prov-paste", id), "Paste code", ui::Kind::Secondary)
                    .tooltip(ui::tip("If the sign-in page shows an authentication code, copy it and click here to send it to the sign-in."))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(code) = cx.read_from_clipboard().and_then(|i| i.text()).filter(|t| !t.trim().is_empty()) {
                            if let Some(tx) = this.onboard.code.lock().unwrap().as_ref() {
                                let _ = tx.send(code);
                            }
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
                ui::button(("prov-cancel", id), "Cancel", ui::Kind::Ghost)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(c) = &cancel {
                            c.store(true, Ordering::SeqCst);
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            ];
        }
        // Another provider's sign-in is running: one at a time.
        let other = signing.is_some();
        vec![ui::button(("prov-signin", id), label, ui::Kind::Secondary)
            .when(other, |b| b.opacity(0.5))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.onboard_sign_in(which, false, 0);
                cx.notify();
            }))
            .into_any_element()]
    }

    /// Whether the sign-in of `which` is waiting for the browser.
    pub(super) fn provider_signing(&self, which: &str) -> bool {
        self.onboard.signing.lock().unwrap().as_ref().is_some_and(|(w, _)| *w == which)
    }

    fn onboard_picked(&self, d: Option<&Detected>) -> Vec<&'static str> {
        if let Some(p) = self.onboard.picks.lock().unwrap().clone() {
            return p;
        }
        let Some(d) = d else { return vec![] };
        let mut v = vec![];
        if d.claude.installed {
            v.push("claude");
        }
        if d.codex.installed {
            v.push("codex");
        }
        // Ticked only when at least one installed model can run Claude Code.
        if matches!(&d.local, Probe::Installed(m) if m.iter().any(|m| m.unfit.is_none())) {
            v.push("local");
        }
        v
    }

    fn onboard_finish(&mut self, picks: Vec<&'static str>, cx: &mut Context<Self>) {
        self.settings.onboarded = true;
        self.settings.agents_used = picks.into_iter().map(str::to_owned).collect();
        self.settings.save();
        cx.notify();
    }

    /// The card, or `None` once answered.
    pub(super) fn onboarding_card(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.onboarding_open() {
            return None;
        }
        self.onboard_detect();
        self.onboard_settle();
        let detected = self.onboard.detected.lock().unwrap().clone();
        let picks = self.onboard_picked(detected.as_ref());
        let signing = self.onboard.signing.lock().unwrap().as_ref().map(|(w, c)| (*w, c.clone()));
        let error = self.onboard.error.lock().unwrap().clone();
        let rows = AGENTS.iter().enumerate().map(|(i, (key, name))| {
            let key: &'static str = key;
            let (status, tool) = match (&detected, key) {
                (None, _) => ("Checking…".to_owned(), None),
                (Some(d), "claude") => (tool_status(d.claude, "Install Claude Code to use it here"), Some(d.claude)),
                (Some(d), "codex") if d.codex_unchecked() => ("Installed".to_owned(), None),
                (Some(d), "codex") => (tool_status(d.codex, "Install Codex to use ChatGPT here"), Some(d.codex)),
                (Some(d), _) => (
                    match &d.local {
                        Probe::NotRunning => "Ollama is not running. Start it with `ollama serve`".to_owned(),
                        Probe::Installed(m) if m.is_empty() => "Ollama is running, with no models. Install one with `ollama pull <model>`".to_owned(),
                        Probe::Installed(m) => {
                            let fit = m.iter().filter(|m| m.unfit.is_none()).count();
                            let what = match fit {
                                _ if fit == m.len() => String::new(),
                                0 => ", none usable with Claude Code".to_owned(),
                                n => format!(", {n} usable with Claude Code"),
                            };
                            format!("{} model{} installed{what}", m.len(), if m.len() == 1 { "" } else { "s" })
                        }
                    },
                    None,
                ),
            };
            let on = picks.contains(&key);
            let busy_here = signing.as_ref().is_some_and(|(w, _)| *w == key);
            let sign_in = tool.filter(|t| t.installed && !t.signed_in && key != "local").map(|_| {
                if busy_here {
                    let cancel = signing.as_ref().map(|(_, c)| c.clone());
                    ui::button(("onb-cancel", i), "Cancel", ui::Kind::Ghost).text_xs().on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(c) = &cancel {
                            c.store(true, Ordering::SeqCst);
                        }
                        cx.notify();
                    }))
                } else {
                    ui::button(("onb-signin", i), "Sign in", ui::Kind::Secondary).text_xs().on_click(cx.listener(move |this, _, _, cx| {
                        this.onboard_sign_in(key, false, 0);
                        cx.notify();
                    }))
                }
            });
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(ui::toggle(("onb-pick", i), on).on_click(cx.listener(move |this, _, _, cx| {
                    let mut p = this.onboard_picked(this.onboard.detected.lock().unwrap().clone().as_ref());
                    match p.iter().position(|k| *k == key) {
                        Some(at) => {
                            p.remove(at);
                        }
                        None => p.push(key),
                    }
                    *this.onboard.picks.lock().unwrap() = Some(p);
                    cx.notify();
                })))
                .child(div().flex_1().min_w_0().flex().flex_col().child(*name).child(div().text_xs().text_color(theme::dim()).child(if busy_here { "Finish signing in in your browser. If it shows a code, copy it and click Paste code.".to_owned() } else { status })))
                .children(busy_here.then(|| {
                    ui::button(("onb-paste", i), "Paste code", ui::Kind::Secondary).text_xs().on_click(cx.listener(|this, _, _, cx| {
                        if let Some(code) = cx.read_from_clipboard().and_then(|i| i.text()).filter(|t| !t.trim().is_empty()) {
                            if let Some(tx) = this.onboard.code.lock().unwrap().as_ref() {
                                let _ = tx.send(code);
                            }
                        }
                        cx.notify();
                    }))
                }))
                .children(sign_in)
                .children((key == "codex" && detected.as_ref().is_some_and(Detected::codex_unchecked)).then(|| {
                    ui::button(("onb-check", i), "Check sign-in", ui::Kind::Secondary).text_xs().tooltip(ui::tip("Asks Codex who is signed in, which starts it")).on_click(cx.listener(|this, _, _, cx| this.use_codex(cx)))
                }))
        });
        let finish_picks = picks.clone();
        Some(
            div()
                .id("onboarding")
                .flex_none()
                // A definite width: with `w_full().max_w()` the height was measured for wider text than is drawn, and the
                // buttons spilled over the card's bottom edge.
                .w(px(520.))
                .max_w_full()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded(ui::radius(12.))
                .bg(theme::panel())
                .border_1()
                .border_color(theme::accent().opacity(0.5))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Welcome. Which agents do you use?"))
                .child(div().text_xs().text_color(theme::dim()).child("ccx is a window for coding agents. Pick the ones you have, and sign in to your first account if you are not already. You can change this any time in the model list."))
                .children(rows)
                .children(self.install_offer(detected.as_ref(), cx))
                .children(error.map(|e| div().text_xs().text_color(theme::warn()).child(ccx_log::clip(&e, 240).to_string())))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(ui::button("onb-skip", "Skip", ui::Kind::Ghost).on_click(cx.listener(|this, _, _, cx| this.onboard_finish(vec![], cx))))
                        .child(ui::button("onb-done", "Done", ui::Kind::Primary).on_click(cx.listener(move |this, _, _, cx| this.onboard_finish(finish_picks.clone(), cx)))),
                ),
        )
    }
}

pub(super) fn tool_status(t: Tool, missing: &str) -> String {
    match (t.installed, t.signed_in) {
        (false, _) => missing.to_owned(),
        (true, true) => "Installed and signed in".to_owned(),
        (true, false) => "Installed, not signed in".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{claude_signed_in, installable, tool_status, ChatView, Options, Target, Tool};
    use ccx_session::PermissionMode;
    use gpui::TestAppContext;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn only_what_is_missing_is_offered() {
        let bare = Path::new("claude");
        assert_eq!(installable(bare, false, false), [Target::Claude, Target::Cswap]);
        assert_eq!(installable(bare, true, false), [Target::Cswap]);
        assert_eq!(installable(bare, false, true), [Target::Claude]);
        assert!(installable(bare, true, true).is_empty());
        // A `--claude` path that does not work is not fixed by installing.
        assert!(installable(Path::new(r"D:\x\claude.exe"), false, true).is_empty());
    }

    /// Without `claude`, the idle start leaves the chat empty (so the first-run card stays up); a message says why.
    #[gpui::test]
    fn a_missing_claude_is_quiet_until_a_message_needs_it(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let opts = Arc::new(Options { claude: "ccx-no-such-claude".into(), cwd: dir.path().to_path_buf(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, _| {
            v.settings.prewarm = true;
            v.outbox.prewarm_seen = false;
            v.prewarm();
            assert!(v.session.is_none() && v.transcript.items.is_empty());
            assert!(!v.ensure_session());
            assert!(matches!(v.transcript.items.last(), Some(ccx_session::Item::Notice(ccx_session::Notice::Error(e))) if e.contains("is not installed")));
        });
    }

    #[test]
    fn signed_in_flag_and_status_wording() {
        assert!(claude_signed_in(r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "x@y.z"}"#));
        assert!(!claude_signed_in(r#"{"loggedIn": false}"#));
        assert!(!claude_signed_in("not json"));
        assert!(!claude_signed_in("{}"));
        assert_eq!(tool_status(Tool { installed: false, signed_in: false }, "Not installed"), "Not installed");
        assert_eq!(tool_status(Tool { installed: true, signed_in: false }, ""), "Installed, not signed in");
    }
}
