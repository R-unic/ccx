//! ChatGPT logins: Codex's own (`~/.codex`) and any number of extra ones ccx keeps, each a `CODEX_HOME` folder
//! `%APPDATA%\ccx\codex\<n>` that Codex fills when the person signs in there. A ChatGPT session runs on the login picked
//! before its first message; Codex keeps each login's history apart, so a conversation stays on the login it began on.
//! ccx stores only labels and numbers (`State::codex_logins`), asks Codex who is signed in (`account/read`) and never
//! reads the folders.

use super::*;
use ccx_proto::codex::AccountInfo;
use ccx_proto::RateLimit;
use ccx_session::codex_history::{self, Codex};
use std::sync::Mutex;

/// What Codex said about one login when last asked.
#[derive(Debug, Clone, Default)]
pub(super) struct LoginStatus {
    pub account: Option<AccountInfo>,
    pub limits: Option<RateLimit>,
    pub error: Option<String>,
    pub asking: bool,
}

#[derive(Default)]
pub(super) struct Logins {
    /// Login number to its last answer, filled by worker threads.
    pub status: Arc<Mutex<HashMap<u32, LoginStatus>>>,
    /// The extra login whose Remove was clicked once: the second click removes it.
    pub remove_armed: Option<u32>,
}

/// A row of a composer popover: (glyph, glyph colour, label, second line, selected, action).
pub(super) type PopRow = (&'static str, Hsla, String, Option<String>, bool, Option<Box<dyn Fn(&mut ChatView, &mut Context<ChatView>)>>);

/// `%APPDATA%\ccx\codex`, where extra logins live. Tests get a folder of their own.
pub(super) fn logins_base() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("ccx-test-codex-logins-{}", std::process::id())));
    }
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("codex"))
}

/// The folder of extra login `id`, named by its number only (`None` for 0, Codex's own).
pub(super) fn login_dir(id: u32) -> Option<PathBuf> {
    logins_base().filter(|_| id > 0).map(|b| b.join(id.to_string()))
}

/// "30-day 12%"-style figures of a login's plan windows, shortest window first.
fn windows_line(l: &RateLimit) -> String {
    let mins = |kind: &str| match kind {
        "five_hour" => 300,
        "seven_day" => 10_080,
        k => k.strip_suffix('m').and_then(|m| m.parse().ok()).unwrap_or(u64::MAX),
    };
    let mut ws: Vec<&RateLimit> = l.windows.iter().filter(|w| w.utilization.is_some()).collect();
    ws.sort_by_key(|w| mins(&w.kind));
    ws.iter()
        .map(|w| {
            let name = match mins(&w.kind) {
                300 => "5-hour".to_owned(),
                10_080 => "weekly".to_owned(),
                u64::MAX => w.kind.clone(),
                m if m % 1440 == 0 => format!("{}-day", m / 1440),
                m if m % 60 == 0 => format!("{}-hour", m / 60),
                m => format!("{m}-minute"),
            };
            format!("{name} {:.0}%", (w.utilization.unwrap_or(0.0) * 100.0).clamp(0.0, 100.0))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One line about a login: who, plan and usage; or why that is not known.
pub(super) fn status_line(s: Option<&LoginStatus>) -> String {
    let Some(s) = s else { return "Not asked yet".into() };
    if let Some(e) = &s.error {
        return format!("Could not ask Codex: {}", ccx_log::clip(e, 120));
    }
    match &s.account {
        None => "Checking…".into(),
        Some(a) if !a.signed_in => "Not signed in".into(),
        Some(a) => {
            let plan = a.plan.as_deref().map(|p| {
                let mut c = p.chars();
                c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            });
            let kind = (a.kind.as_deref() == Some("apiKey")).then(|| "API key".to_owned());
            [a.email.clone(), plan.or(kind), s.limits.as_ref().map(windows_line).filter(|w| !w.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(" · ")
        }
    }
}

impl ChatView {
    /// Login numbers in the order they are offered: Codex's own (0) first.
    pub(super) fn chatgpt_login_ids(&self) -> Vec<u32> {
        std::iter::once(0).chain(self.state.codex_logins.iter().map(|l| l.id)).collect()
    }

    /// The login's name: "Login 1" for Codex's own (0), so the ones added after it read "Login 2", "Login 3"…
    pub(super) fn login_label(&self, id: u32) -> String {
        match self.state.codex_login(id) {
            Some(l) => l.label.clone(),
            None => "Login 1".to_owned(),
        }
    }

    /// The login a user named: by its number as shown ("2" or "Login 2" is [`login_label`](Self::login_label)'s), or by the
    /// email Codex says it is signed in with.
    pub(super) fn find_login(&self, spec: &str) -> Result<u32, String> {
        let want = spec.trim().trim_start_matches('#').to_lowercase();
        let named = |id: &u32| {
            let label = self.login_label(*id).to_lowercase();
            let email = self.login_status(*id).and_then(|s| s.account).and_then(|a| a.email);
            label == want || label.strip_prefix("login ") == Some(want.as_str()) || email.is_some_and(|e| e.to_lowercase() == want)
        };
        self.chatgpt_login_ids().into_iter().find(named).ok_or_else(|| format!("no ChatGPT login matches \"{}\"", spec.trim()))
    }

    /// The `CODEX_HOME` of login `id`: `None` for Codex's own, and for a login removed since.
    pub(super) fn login_home(&self, id: u32) -> Option<PathBuf> {
        self.state.codex_login(id).and_then(|_| login_dir(id))
    }

    /// Codex as login `id` sees it (its program, with that login's folder).
    pub(super) fn codex_for(&self, id: u32) -> Option<Codex> {
        self.codex_bin().map(|c| Codex { home: self.login_home(id), ..c })
    }

    /// Ask Codex about every login on worker threads: who is signed in, the plan and its windows.
    pub(super) fn refresh_logins(&self) {
        for id in self.chatgpt_login_ids() {
            let Some(codex) = self.codex_for(id) else { continue };
            let (status, w) = (self.logins.status.clone(), self.waker.clone());
            status.lock().unwrap().entry(id).or_default().asking = true;
            std::thread::Builder::new()
                .name("ccx-codex-login".into())
                .spawn(move || {
                    let r = codex_history::account(&codex);
                    let mut all = status.lock().unwrap();
                    let s = all.entry(id).or_default();
                    s.asking = false;
                    match r {
                        Ok((a, l)) => (s.account, s.limits, s.error) = (Some(a), l, None),
                        Err(e) => s.error = Some(e.to_string()),
                    }
                    drop(all);
                    w.wake();
                })
                .ok();
        }
    }

    /// What Codex last said about login `id`.
    pub(super) fn login_status(&self, id: u32) -> Option<LoginStatus> {
        self.logins.status.lock().unwrap().get(&id).cloned()
    }

    /// Whether Codex last said login `id` is signed in.
    pub(super) fn login_signed_in(&self, id: u32) -> Option<bool> {
        self.login_status(id).and_then(|s| s.account).map(|a| a.signed_in)
    }

    /// Make a new extra login and start its sign-in. Its folder is created empty; Codex fills it.
    pub(super) fn add_chatgpt_login(&mut self, cx: &mut Context<Self>) {
        let id = self.state.add_codex_login();
        let Some(dir) = login_dir(id) else { return };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.state.remove_codex_login(id);
            self.toast(Notice::Error(format!("Could not make a folder for the new login: {e}")));
            return cx.notify();
        }
        self.save_state();
        self.use_codex(cx);
        self.provider_sign_in_login(id, false);
        cx.notify();
    }

    /// Live sessions running on login `id`.
    fn sessions_on_login(&self, id: u32) -> usize {
        let here = (self.agent == ccx_session::Agent::Codex && self.codex_login == id && self.session.is_some()) as usize;
        here + self.parked.iter().filter(|p| p.agent == ccx_session::Agent::Codex && p.codex_login == id && p.session.is_some()).count()
    }

    /// The first click arms Remove; the second moves the login's folder (its login and conversations) to the Recycle
    /// Bin and forgets it. Codex's own login is never removed here.
    pub(super) fn remove_chatgpt_login(&mut self, id: u32, cx: &mut Context<Self>) {
        if id == 0 || self.state.codex_login(id).is_none() {
            return;
        }
        if self.logins.remove_armed != Some(id) {
            self.logins.remove_armed = Some(id);
            return cx.notify();
        }
        self.logins.remove_armed = None;
        if self.sessions_on_login(id) > 0 {
            self.toast(Notice::Warn("Close the ChatGPT sessions on this login first.".into()));
            return cx.notify();
        }
        if let Some(c) = self.codex_for(id) {
            codex_history::forget(&c);
        }
        let dir = login_dir(id);
        self.state.remove_codex_login(id);
        self.save_state();
        self.logins.status.lock().unwrap().remove(&id);
        if let Some(dir) = dir.filter(|d| d.exists()) {
            if let Err(e) = ccx_tray::files::recycle(&[dir.as_path()]) {
                self.toast(Notice::Error(format!("The login is gone from ccx, but its folder could not be moved to the Recycle Bin: {e}. It is {}.", dir.display())));
            }
        }
        cx.notify();
    }

    /// New ChatGPT sessions start on login `id`.
    pub(super) fn set_default_login(&mut self, id: u32, cx: &mut Context<Self>) {
        self.state.codex_login_default = id;
        self.save_state();
        cx.notify();
    }

    /// Put this session on login `id`. Only before its first message: Codex keeps each login's history apart.
    pub(super) fn set_session_login(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.agent != ccx_session::Agent::Codex || !self.blank_session() || id == self.codex_login {
            return;
        }
        self.codex_login = id;
        self.state.codex_login_default = id;
        self.save_state();
        // A process warmed on the old login would answer from it.
        self.drop_warm_process();
        cx.notify();
    }

    /// The login chip of a ChatGPT session, once there is more than one login to choose from.
    pub(super) fn login_chip(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.agent != ccx_session::Agent::Codex || self.state.codex_logins.is_empty() {
            return None;
        }
        let label = self.login_label(self.codex_login);
        let fresh = self.blank_session();
        let tip = if fresh {
            "The ChatGPT login this session runs on; Codex keeps each login's conversations apart  ·  click to pick another".to_owned()
        } else {
            format!("This conversation runs on {label}. Codex keeps each login's history apart, so it stays there; pick a login before the first message of a new session.")
        };
        let chip = self.chip("chip-login", "◉", theme::dim(), label, self.pop == Some(Pop::Login), fresh).tooltip(ui::tip_owned(tip));
        Some(if fresh {
            chip.on_click(cx.listener(|this, _, _, cx| {
                this.pop = if this.pop == Some(Pop::Login) { None } else { Some(Pop::Login) };
                if this.pop.is_some() {
                    this.refresh_logins();
                }
                cx.notify();
            }))
        } else {
            chip
        })
    }

    /// The login popover ("ChatGPT login"): each login with who is signed in there.
    pub(super) fn login_rows(&self) -> Vec<PopRow> {
        self.chatgpt_login_ids()
            .into_iter()
            .map(|id| {
                let sub = status_line(self.login_status(id).as_ref());
                let pick: Box<dyn Fn(&mut ChatView, &mut Context<ChatView>)> = Box::new(move |t, cx| t.set_session_login(id, cx));
                ("◉", if self.login_signed_in(id) == Some(false) { theme::warn() } else { theme::dim() }, self.login_label(id), Some(sub), id == self.codex_login, Some(pick))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn win(kind: &str, used: f64) -> RateLimit {
        RateLimit { kind: kind.into(), utilization: Some(used), ..Default::default() }
    }

    #[test]
    fn a_login_line_says_who_plan_and_usage_or_why_not() {
        let who = |signed_in: bool| Some(AccountInfo { signed_in, kind: Some("chatgpt".into()), email: Some("<email>".into()), plan: Some("plus".into()) });
        let limits = RateLimit { windows: vec![win("seven_day", 0.4), win("five_hour", 0.12)], ..Default::default() };
        let s = LoginStatus { account: who(true), limits: Some(limits), ..Default::default() };
        assert_eq!(status_line(Some(&s)), "<email> · Plus · 5-hour 12% · weekly 40%");
        let free = LoginStatus { account: who(true), limits: Some(RateLimit { windows: vec![win("43200m", 0.05)], ..Default::default() }), ..Default::default() };
        assert!(status_line(Some(&free)).ends_with("30-day 5%"));
        assert_eq!(status_line(Some(&LoginStatus { account: who(false), ..Default::default() })), "Not signed in");
        assert_eq!(status_line(Some(&LoginStatus { asking: true, ..Default::default() })), "Checking…");
        assert!(status_line(Some(&LoginStatus { error: Some("boom".into()), ..Default::default() })).contains("boom"));
        assert_eq!(status_line(None), "Not asked yet");
    }

    #[test]
    fn a_login_folder_is_named_by_its_number_under_ccxs_own_folder() {
        assert_eq!(login_dir(0), None, "Codex's own login has no ccx folder");
        let d = login_dir(3).unwrap();
        assert_eq!((d.parent(), d.file_name().and_then(|n| n.to_str())), (logins_base().as_deref(), Some("3")));
    }
}
