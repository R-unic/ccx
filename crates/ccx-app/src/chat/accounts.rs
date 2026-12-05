//! M5 in the window: the Accounts card in the context panel (list, usage, manual switch, auto-switch) and the
//! "restart sessions after a switch" rule. A child module of `chat` so it can reach `ChatView`'s private fields.
//!
//! Safety rules (docs/00-milestones.md hard rules 2 and 4):
//! * nothing here reads credentials; everything goes through `ccx-accounts` (cswap's JSON output only);
//! * a real switch only happens after the user pressed the confirm button, and auto-switch is off at start and is never
//!   remembered across runs; it has its own confirmation, plus a "watch only" dry-run option;
//! * after a switch no message is ever resent: a failed turn only gets a **Continue** button the user must press.

use super::*;
use ccx_accounts::{Account, AccountList, AutoKind, AutoMsg, AutoOptions, AutoRun, Cswap, Strategy, Target};
use std::sync::mpsc::{channel, Receiver, Sender};

enum Msg {
    List(Result<AccountList, String>),
    Switched(u32, Result<(), String>),
}

/// What the confirmation box under the account list is asking.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Switch(u32),
    Auto,
}

/// The two plan windows, as the CLI names them in `rate_limit_event.unifiedWindows`.
pub(super) const FIVE_HOUR: &str = "five_hour";
pub(super) const SEVEN_DAY: &str = "seven_day";

/// One plan-limit window of the active account, as shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Limit {
    /// Percent used, 0-100.
    pub pct: f64,
    /// Unix seconds.
    pub resets_at: Option<u64>,
    /// When this figure was true (for picking the freshest source and showing its age).
    pub seen: SystemTime,
    /// From a running session's `rate_limit_event` (live) rather than cswap's cache.
    pub live: bool,
}

impl Limit {
    /// The window has rolled over since the figure was taken: the old percentage no longer applies.
    pub fn has_reset(&self, now: SystemTime) -> bool {
        self.resets_at.is_some_and(|r| epoch(now) >= r)
    }
}

pub(super) fn epoch(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Seconds -> "2d 3h" / "1h 37m" / "12m" / "<1m".
pub(super) fn countdown(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => "<1m".into(),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// Local reset label: `15:00`, `tomorrow 09:00`, `Thu 15:00`.
pub(super) fn when(at: u64, now: u64) -> String {
    let t = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
    ccx_log::local_when(t(at), t(now))
}

/// Freshest of the live stream figure and cswap's; `None` when neither has one.
pub(super) fn freshest(live: Option<Limit>, cached: Option<Limit>) -> Option<Limit> {
    match (live, cached) {
        (Some(a), Some(b)) => Some(if b.seen > a.seen { b } else { a }),
        (a, b) => a.or(b),
    }
}

pub struct AccountsState {
    cswap: Option<Cswap>,
    list: Option<AccountList>,
    error: Option<String>,
    loading: bool,
    fetched: Option<Instant>,
    /// Wall-clock time of the last successful list (cswap's ages are relative to it).
    fetched_at: Option<SystemTime>,
    /// Latest per-window figures from any session's `rate_limit_event` on the active account. Account-level, so it is
    /// not swapped with the visible session; cleared when the active account changes.
    live: HashMap<String, Limit>,
    confirm: Option<Confirm>,
    /// A `cswap switch` is running for this account.
    switching: Option<u32>,
    last_switch: Option<String>,
    auto: Option<AutoRun>,
    auto_dry_run: bool,
    auto_last: Option<String>,
    /// Live sessions (by uid) that still run under the previous account and are restarted when they are quiet.
    needs_restart: HashSet<u64>,
    /// Set by `drain` when the active account changed; `pump_accounts` turns it into restarts.
    active_changed: bool,
    need_refresh: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    waker: Arc<Waker>,
}

/// `CCX_CSWAP` (the mock, in `--mock` mode) wins; otherwise `cswap` on PATH. Unit tests never find a real one.
fn discover() -> Option<Cswap> {
    if let Some(p) = std::env::var_os("CCX_CSWAP") {
        return Some(Cswap::new(p));
    }
    if cfg!(test) {
        return None;
    }
    Cswap::discover()
}

impl AccountsState {
    pub(super) fn new(waker: Arc<Waker>) -> Self {
        Self::with_cswap(discover(), waker)
    }

    pub(super) fn with_cswap(cswap: Option<Cswap>, waker: Arc<Waker>) -> Self {
        let (tx, rx) = channel();
        let mut s = Self {
            cswap,
            list: None,
            error: None,
            loading: false,
            fetched: None,
            fetched_at: None,
            live: HashMap::new(),
            confirm: None,
            switching: None,
            last_switch: None,
            auto: None,
            auto_dry_run: false,
            auto_last: None,
            needs_restart: HashSet::new(),
            active_changed: false,
            need_refresh: false,
            tx,
            rx,
            waker,
        };
        match &s.cswap {
            Some(c) => ccx_log::info!("accounts: using {}", c.program.display()),
            None => ccx_log::info!("accounts: cswap not found, account features off"),
        }
        s.refresh();
        s
    }

    /// `cswap list --json` on a worker thread (read-only; cswap caches usage, so this is cheap to repeat).
    fn refresh(&mut self) {
        let Some(c) = self.cswap.clone() else { return };
        if self.loading {
            return;
        }
        self.loading = true;
        let (tx, w) = (self.tx.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-cswap-list".into())
            .spawn(move || {
                let _ = tx.send(Msg::List(c.list()));
                w.wake();
            })
            .ok();
    }

    fn start_switch(&mut self, n: u32) {
        let Some(c) = self.cswap.clone() else { return };
        if self.switching.is_some() {
            return;
        }
        self.confirm = None;
        self.switching = Some(n);
        let (tx, w) = (self.tx.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-cswap-switch".into())
            .spawn(move || {
                let _ = tx.send(Msg::Switched(n, c.switch(Target::Number(n))));
                w.wake();
            })
            .ok();
    }

    fn start_auto(&mut self, dry_run: bool, base: &AutoOptions) {
        let Some(c) = self.cswap.clone() else { return };
        self.confirm = None;
        let w = self.waker.clone();
        let opts = AutoOptions { dry_run, ..base.clone() };
        match AutoRun::start(&c, &opts, move || w.wake()) {
            Ok(run) => {
                self.auto = Some(run);
                self.auto_dry_run = dry_run;
                self.auto_last = Some("Started.".into());
            }
            Err(e) => {
                ccx_log::error!("accounts: could not start cswap auto: {e}");
                self.error = Some(format!("Could not start auto-switch: {e}"));
            }
        }
    }

    fn stop_auto(&mut self) {
        if let Some(a) = self.auto.take() {
            a.stop();
        }
        self.auto_last = Some("Stopped.".into());
    }

    /// Apply finished background work and auto events. Returns true when something changed (redraw).
    fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(m) = self.rx.try_recv() {
            changed = true;
            match m {
                Msg::List(Ok(l)) => {
                    self.loading = false;
                    self.error = None;
                    self.fetched = Some(Instant::now());
                    self.fetched_at = Some(SystemTime::now());
                    let before = self.list.as_ref().and_then(|p| p.active);
                    if let (Some(b), Some(a)) = (before, l.active) {
                        if a != b {
                            ccx_log::info!("accounts: active account changed {b} -> {a}");
                            self.last_switch = Some(format!("Switched from #{b} to #{a} at {}", clock()));
                            self.active_changed = true;
                            self.live.clear();
                        }
                    }
                    self.list = Some(l);
                }
                Msg::List(Err(e)) => {
                    self.loading = false;
                    ccx_log::warn!("accounts: list failed: {e}");
                    self.error = Some(e);
                }
                Msg::Switched(n, r) => {
                    self.switching = None;
                    match r {
                        Ok(()) => {
                            ccx_log::info!("accounts: switch to #{n} finished");
                            self.active_changed = true;
                            self.live.clear();
                            self.last_switch = Some(format!("Switched to #{n} at {}", clock()));
                            self.refresh_force();
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
            }
        }
        if let Some(run) = &self.auto {
            let mut exited = None;
            for m in run.drain() {
                changed = true;
                match m {
                    AutoMsg::Event(ev) => {
                        self.auto_last = Some(match (&ev.kind, ev.reason()) {
                            (AutoKind::NoSwitch, Some(r)) => format!("No switch: {r}"),
                            (AutoKind::Poll, _) => format!("Polled at {}", clock()),
                            (_, _) => format!("{} at {}", ev.name(), clock()),
                        });
                        // A switch is detected from the list (the real switch event name is unverified).
                        if ev.is_noteworthy() && !matches!(ev.kind, AutoKind::NoSwitch) {
                            self.loading = false;
                            self.need_refresh = true;
                        }
                        if let (AutoKind::Poll, Some(a)) = (&ev.kind, ev.active_number()) {
                            if self.list.as_ref().and_then(|l| l.active).is_some_and(|k| k != a) {
                                self.need_refresh = true;
                            }
                        }
                    }
                    AutoMsg::BadLine(_) => {}
                    AutoMsg::Exited(code) => exited = Some(code),
                }
            }
            if let Some(code) = exited {
                self.auto = None;
                self.auto_last = Some(format!("Auto-switch stopped (exit {})", code.map_or("?".into(), |c| c.to_string())));
            }
        }
        if std::mem::take(&mut self.need_refresh) {
            self.refresh_force();
        }
        changed
    }

    fn refresh_force(&mut self) {
        self.loading = false;
        self.refresh();
    }

    /// Re-read cswap if the last list is older than `max_age` (turn end, periodic tick). cswap honours its own usage
    /// cache and retry-after, so this does not hammer the usage endpoint.
    pub(super) fn refresh_if_older(&mut self, max_age: Duration) {
        if self.fetched.is_none_or(|t| t.elapsed() >= max_age) {
            self.refresh();
        }
    }

    /// A `rate_limit_event` from a session running on the active account.
    pub(super) fn observe(&mut self, r: &ccx_proto::RateLimit) {
        let now = SystemTime::now();
        for w in &r.windows {
            if let Some(u) = w.utilization {
                self.live.insert(w.kind.clone(), Limit { pct: (u * 100.0).clamp(0.0, 100.0), resets_at: w.resets_at, seen: now, live: true });
            }
        }
    }

    /// cswap's figure for the active account's window `kind`, dated by `usageAgeSeconds`.
    fn cached(&self, kind: &str) -> Option<Limit> {
        let acc = self.list.as_ref()?.active_account()?;
        let w = match kind {
            FIVE_HOUR => acc.five_hour.as_ref(),
            SEVEN_DAY => acc.seven_day.as_ref(),
            _ => None,
        }?;
        let at = self.fetched_at? - Duration::from_secs_f64(acc.usage_age_secs.unwrap_or(0.0).max(0.0));
        Some(Limit { pct: w.pct, resets_at: w.resets_epoch(), seen: at, live: false })
    }

    /// The best current figure for the active account's window `kind` (`FIVE_HOUR` / `SEVEN_DAY`).
    pub(super) fn limit(&self, kind: &str) -> Option<Limit> {
        freshest(self.live.get(kind).copied(), self.cached(kind))
    }

    /// This session's process still runs under the account that was active before a switch.
    pub(super) fn on_old_account(&self, uid: u64) -> bool {
        self.needs_restart.contains(&uid)
    }

    /// Accounts cswap manages (0 until the first list arrives).
    pub(super) fn account_count(&self) -> usize {
        self.list.as_ref().map_or(0, |l| l.accounts.len())
    }

    pub(super) fn active_number(&self) -> Option<u32> {
        self.list.as_ref().and_then(|l| l.active_account()).map(|a| a.number)
    }
}

fn clock() -> String {
    let t = ccx_log::timestamp(std::time::SystemTime::now());
    t.get(11..16).unwrap_or("").to_string() + " UTC"
}

fn age_label(secs: f64) -> String {
    match secs {
        s if s < 90.0 => "just now".into(),
        s if s < 5400.0 => format!("{:.0}m ago", s / 60.0),
        s => format!("{:.0}h ago", s / 3600.0),
    }
}

impl ChatView {
    /// Called from `pump`: applies results and, for every live session that ran under the old account, restarts the
    /// process once it is quiet.
    pub(super) fn pump_accounts(&mut self) {
        self.accounts.drain();
        if std::mem::take(&mut self.accounts.active_changed) {
            self.mark_all_for_restart();
        }
    }

    fn mark_all_for_restart(&mut self) {
        let mut uids: Vec<u64> = self.parked.iter().filter(|p| p.alive()).map(|p| p.uid).collect();
        if self.session.as_ref().is_some_and(|s| s.is_alive()) {
            uids.push(self.uid);
        }
        ccx_log::info!("accounts: {} live session(s) will restart under the new account when quiet", uids.len());
        self.accounts.needs_restart.extend(uids);
    }

    /// Per-session half (runs for the visible session and, swapped in, for each parked one). A busy session finishes
    /// its turn first; a permission card is never auto-resolved.
    pub(super) fn restart_if_due(&mut self) {
        if !self.accounts.needs_restart.contains(&self.uid) {
            return;
        }
        let Some(s) = self.session.as_ref().filter(|s| s.is_alive()) else {
            self.accounts.needs_restart.remove(&self.uid);
            return;
        };
        if s.is_busy() || !self.transcript.permissions.is_empty() {
            return;
        }
        ccx_log::info!("accounts: restarting session uid={} under the new account", self.uid);
        self.accounts.needs_restart.remove(&self.uid);
        self.session = None; // Drop kills the tree; the next message respawns with --resume
        self.transcript.push_notice(Notice::Info("The account changed. This session restarts on your next message and keeps its history.".into()));
    }

    /// Plan usage of the active account for the Context card: the 5-hour and weekly windows side by side, each with
    /// its live countdown, plus where the figures came from and how old they are.
    pub(super) fn plan_usage(&self) -> Div {
        let now = SystemTime::now();
        let (five, week) = (self.accounts.limit(FIVE_HOUR), self.accounts.limit(SEVEN_DAY));
        if five.is_none() && week.is_none() {
            return div().text_xs().text_color(theme::dim()).child("Plan usage appears after the first reply.");
        }
        let col = |label: &'static str, l: Option<Limit>| {
            let (pct, sub) = match l {
                None => (None, "no data yet".to_string()),
                Some(l) if l.has_reset(now) => (Some(0.0), "reset".to_string()),
                Some(l) => (Some(l.pct), l.resets_at.map_or(String::new(), |r| {
                    let n = epoch(now);
                    format!("resets {} · in {}", when(r, n), countdown(r.saturating_sub(n)))
                })),
            };
            let c = match pct {
                Some(p) if p >= 90.0 => theme::danger(),
                Some(p) if p >= 75.0 => theme::warn(),
                _ => theme::text(),
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap_1()
                        .child(div().min_w_0().truncate().text_color(theme::dim()).child(label))
                        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(c).child(pct.map_or("–".into(), |p| format!("{p:.0}%")))),
                )
                .child(ui::bar(pct.map_or(0.0, |p| (p / 100.0) as f32), 6.))
                .child(div().min_w_0().truncate().text_color(theme::dim()).child(sub))
        };
        // Age of the older of the two figures shown; "live" when both came from a session in the last minute or so.
        let oldest = [five, week].into_iter().flatten().map(|l| now.duration_since(l.seen).map_or(0.0, |d| d.as_secs_f64())).fold(0.0, f64::max);
        let all_live = [five, week].into_iter().flatten().all(|l| l.live);
        let source = match (all_live, oldest) {
            (true, s) if s < 90.0 => "live".to_string(),
            (_, s) => format!("updated {}", age_label(s)),
        };
        let who = self.accounts.active_number().map(|n| format!("Account #{n} · ")).unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(div().text_color(theme::dim()).child("Plan usage"))
                    .child(div().min_w_0().truncate().text_color(if oldest > ccx_accounts::STALE_AFTER_SECS { theme::warn() } else { theme::dim() }).child(format!("{who}{source}"))),
            )
            .child(div().flex().gap_3().child(col("5-hour", five)).child(col("Weekly", week)))
    }

    /// Compact "5h 12% · 7d 95%" for the status-row chip; `None` without data.
    pub(super) fn plan_usage_short(&self) -> Option<(String, f64)> {
        let now = SystemTime::now();
        let pct = |l: Option<Limit>| l.map(|l| if l.has_reset(now) { 0.0 } else { l.pct });
        let (f, w) = (pct(self.accounts.limit(FIVE_HOUR)), pct(self.accounts.limit(SEVEN_DAY)));
        let worst = f.into_iter().chain(w).reduce(f64::max)?;
        let part = |k: &str, p: Option<f64>| p.map(|p| format!("{k} {p:.0}%"));
        Some((part("5h", f).into_iter().chain(part("7d", w)).collect::<Vec<_>>().join(" · "), worst))
    }

    /// The Accounts section of the context panel.
    pub(super) fn accounts_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let a = &self.accounts;
        a.cswap.as_ref()?;
        let head = div()
            .flex()
            .items_center()
            .justify_between()
            .child(ui::label("Accounts"))
            .child(ui::icon_button("acc-refresh", "↻", a.loading).tooltip(ui::tip("Refresh (cswap caches usage; it can be a few minutes old)")).on_click(cx.listener(|this, _, _, cx| {
                this.accounts.refresh_force();
                cx.notify();
            })));
        let mut card = div().flex().flex_col().gap_2().pb_4().border_b_1().border_color(theme::border()).child(head);
        if let Some(e) = &a.error {
            card = card.child(div().text_color(theme::danger()).child(ccx_log::clip(e, 160)));
        }
        match &a.list {
            None if a.error.is_none() => card = card.child(div().text_color(theme::dim()).child("Loading accounts…")),
            None => {}
            Some(l) if l.accounts.is_empty() => card = card.child(div().text_color(theme::dim()).child("No accounts are managed by cswap yet.")),
            Some(l) => {
                for acc in &l.accounts {
                    card = card.child(self.account_row(acc, cx));
                }
            }
        }
        if let Some(n) = a.switching {
            card = card.child(div().text_color(theme::accent()).child(format!("Switching to #{n}…")));
        }
        if let Some(s) = &a.last_switch {
            card = card.child(div().text_color(theme::dim()).child(s.clone()));
        }
        if !a.needs_restart.is_empty() {
            card = card.child(div().text_color(theme::warn()).child("Running sessions restart on their next message (a working one finishes first)."));
        }
        if let Some(c) = a.confirm {
            card = card.child(self.confirm_box(c, cx));
        }
        card = card.child(self.auto_row(cx));
        // After a failed turn the user decides: nothing is ever resent automatically.
        if self.transcript.last_result.as_ref().is_some_and(|r| r.is_error) && !self.busy() {
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(theme::dim()).child("The last turn ended with an error. After switching account you can pick up where it stopped."))
                    .child(ui::button("acc-continue", "Continue", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| this.submit("Continue".into(), cx)))),
            );
        }
        Some(card)
    }

    fn account_row(&self, acc: &Account, cx: &mut Context<Self>) -> impl IntoElement {
        let n = acc.number;
        let now = SystemTime::now();
        // The active account shows the freshest figure (a running session's live one beats cswap's cache).
        let pick = |kind: &str, w: Option<&ccx_accounts::UsageWindow>| {
            if acc.active {
                self.accounts.limit(kind)
            } else {
                w.map(|w| Limit { pct: w.pct, resets_at: w.resets_epoch(), seen: now, live: false })
            }
        };
        let bar = |label: &'static str, l: Option<Limit>| {
            l.map(|l| {
                let reset = l.has_reset(now);
                let pct = if reset { 0.0 } else { l.pct };
                let left = if reset { "reset".to_string() } else { l.resets_at.map(|r| when(r, epoch(now))).unwrap_or_default() };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(22.)).flex_none().text_color(theme::dim()).child(label))
                    .child(div().flex_1().child(ui::bar((pct / 100.0) as f32, 4.)))
                    .child(div().w(px(34.)).flex_none().text_right().child(format!("{pct:.0}%")))
                    .child(div().w(px(96.)).flex_none().truncate().text_right().text_color(theme::dim()).child(left))
            })
        };
        let mut meta = acc.plan.clone();
        let stale = acc.stale() && !(acc.active && !self.accounts.live.is_empty()); // live session figures replace a stale cache
        if stale {
            meta = format!("{meta}{}stale{}", if meta.is_empty() { "" } else { " · " }, acc.usage_age_secs.map(|s| format!(" ({})", age_label(s))).unwrap_or_default());
            if let Some(e) = &acc.usage_error {
                meta = format!("{meta} · {e}");
            }
        }
        div()
            .id(("acc", n as usize))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_lg()
            .border_1()
            .border_color(if acc.active { theme::accent().opacity(0.6) } else { theme::border() })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(ui::dot(("acc-dot", n as usize), if acc.active { theme::ok() } else { theme::dim() }, false))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(format!("#{n}  {}", acc.email))),
                    )
                    .child(if acc.active {
                        div().flex_none().text_color(theme::ok()).child("Active").into_any_element()
                    } else {
                        ui::button(("acc-switch", n as usize), "Switch", Kind::Ghost)
                            .py(px(1.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.accounts.confirm = Some(Confirm::Switch(n));
                                cx.notify();
                            }))
                            .into_any_element()
                    }),
            )
            .children(bar("5h", pick(FIVE_HOUR, acc.five_hour.as_ref())))
            .children(bar("7d", pick(SEVEN_DAY, acc.seven_day.as_ref())))
            .child(div().text_color(if stale { theme::warn() } else { theme::dim() }).child(meta))
    }

    fn confirm_box(&self, c: Confirm, cx: &mut Context<Self>) -> impl IntoElement {
        let (text, yes): (String, Box<dyn Fn(&mut ChatView)>) = match c {
            Confirm::Switch(n) => (
                format!("Switch the active account to #{n}? This runs `cswap switch {n}` and changes the login for every terminal and every ccx session, not just this window."),
                Box::new(move |this: &mut ChatView| this.accounts.start_switch(n)),
            ),
            Confirm::Auto => (
                "Auto-switch runs `cswap auto --json` and can change your active account by itself when one nears its limit. Rotating accounts around usage limits may put the accounts at risk under Anthropic's terms. \"Watch only\" evaluates and reports but never switches.".into(),
                Box::new(|this: &mut ChatView| {
                    let o = this.settings.auto.clone();
                    this.accounts.start_auto(false, &o)
                }),
            ),
        };
        let opts = matches!(c, Confirm::Auto).then(|| div().text_color(theme::dim()).child(format!("Options: {}  (change them in Settings > Accounts)", describe(&self.settings.auto))));
        let mut row = div().flex().gap_2().child(ui::button("acc-confirm", if matches!(c, Confirm::Auto) { "Turn on" } else { "Switch" }, Kind::Danger).on_click(cx.listener(move |this, _, _, cx| {
            yes(this);
            cx.notify();
        })));
        if matches!(c, Confirm::Auto) {
            row = row.child(ui::button("acc-watch", "Watch only", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                let o = this.settings.auto.clone();
                this.accounts.start_auto(true, &o);
                cx.notify();
            })));
        }
        row = row.child(ui::button("acc-cancel", "Cancel", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
            this.accounts.confirm = None;
            cx.notify();
        })));
        div().flex().flex_col().gap_2().p_2().rounded_lg().bg(theme::panel()).border_1().border_color(theme::warn().opacity(0.6)).child(div().child(text)).children(opts).child(row)
    }

    fn auto_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.accounts.auto.is_some();
        let label = match (on, self.accounts.auto_dry_run) {
            (true, true) => "Auto-switch: watching only",
            (true, false) => "Auto-switch: on",
            _ => "Auto-switch: off",
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id("acc-auto")
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .child(div().text_color(if on { theme::accent() } else { theme::text() }).child(label))
                    .child(div().text_color(theme::dim()).child(if on { "Turn off" } else { "Turn on…" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.accounts.auto.is_some() {
                            this.accounts.stop_auto();
                        } else {
                            this.accounts.confirm = Some(Confirm::Auto);
                        }
                        cx.notify();
                    })),
            )
            .children(self.accounts.auto_last.as_ref().map(|s| div().text_color(theme::dim()).child(s.clone())))
    }
}

/// Stepper helpers for Settings > Accounts. The first press starts from cswap's own default, then moves within its range.
pub(super) fn step_interval(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::INTERVAL;
    let c = o.interval.unwrap_or(60);
    o.interval = Some(if up { (c + 15).min(hi) } else { c.saturating_sub(15).max(lo) });
}
pub(super) fn step_threshold(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::THRESHOLD;
    let c = o.threshold.unwrap_or(90.0);
    o.threshold = Some(if up { (c + 5.0).min(hi) } else { (c - 5.0).max(lo) });
}
pub(super) fn step_weekly(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::WEEKLY;
    let c = o.weekly_threshold.or(o.threshold).unwrap_or(90.0);
    o.weekly_threshold = Some(if up { (c + 5.0).min(hi) } else { (c - 5.0).max(lo) });
}
pub(super) fn step_cooldown(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::COOLDOWN;
    let c = o.cooldown.unwrap_or(300);
    o.cooldown = Some(if up { (c + 60).min(hi) } else { c.saturating_sub(60).max(lo) });
}
pub(super) fn cycle_strategy(o: &mut AutoOptions) {
    o.strategy = Some(o.strategy.map_or(Strategy::Best, Strategy::next));
}

/// One line for the confirmation box.
fn describe(o: &AutoOptions) -> String {
    let mut p = vec![];
    if let Some(i) = o.interval {
        p.push(format!("every {i} s"));
    }
    if let Some(t) = o.threshold {
        p.push(format!("5h at {t:.0}%"));
    }
    if let Some(t) = o.weekly_threshold {
        p.push(format!("7d at {t:.0}%"));
    }
    if let Some(c) = o.cooldown {
        p.push(format!("cooldown {c} s"));
    }
    if let Some(s) = o.strategy {
        p.push(format!("strategy {}", s.flag()));
    }
    if p.is_empty() { "cswap defaults".into() } else { p.join(", ") }
}

impl ChatView {
    /// Rows of the Settings > Accounts page: label, description, control.
    pub(super) fn accounts_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let o = self.settings.auto.clone();
        let stepper = |id: &'static str, value: String, step: fn(&mut AutoOptions, bool), cx: &mut Context<Self>| {
            let mut row = div().flex().items_center().gap_2();
            for (i, glyph) in ["-", "+"].into_iter().enumerate() {
                let up = i == 1;
                if up {
                    row = row.child(div().min_w(px(64.)).flex().justify_center().child(value.clone()));
                }
                row = row.child(ui::button((id, i), glyph, Kind::Ghost).py(px(1.)).on_click(cx.listener(move |this, _, _, cx| {
                    step(&mut this.settings.auto, up);
                    this.settings.save();
                    cx.notify();
                })));
            }
            row.into_any_element()
        };
        let dflt = || "default".to_string();
        vec![
            ("Check every", "How often auto-switch polls (15-600 s). cswap's default is 60.", stepper("set-acc-int", o.interval.map_or_else(dflt, |v| format!("{v} s")), step_interval, cx)),
            ("5h switch threshold", "Switch when the active account's 5-hour window reaches this (40-99%). Default 90.", stepper("set-acc-thr", o.threshold.map_or_else(dflt, |v| format!("{v:.0}%")), step_threshold, cx)),
            ("7d switch threshold", "Separate line for the weekly windows (50-99%). Default: the 5h threshold.", stepper("set-acc-wk", o.weekly_threshold.map_or_else(dflt, |v| format!("{v:.0}%")), step_weekly, cx)),
            ("Cooldown", "Minimum time between automatic switches (60-3600 s). Default 300.", stepper("set-acc-cd", o.cooldown.map_or_else(dflt, |v| format!("{v} s")), step_cooldown, cx)),
            (
                "Strategy",
                "How the next account is chosen. Click to cycle: best, weekly-first, consume-first, priority-consume-first.",
                ui::button("set-acc-strat", o.strategy.map_or("default (best)", Strategy::flag), Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                    cycle_strategy(&mut this.settings.auto);
                    this.settings.save();
                    cx.notify();
                })).into_any_element(),
            ),
            (
                "Reset to cswap defaults",
                "Auto-switch itself is always off at start. These only apply when you turn it on.",
                ui::button("set-acc-reset", "Reset", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.auto = AutoOptions::default();
                    this.settings.save();
                    cx.notify();
                })).into_any_element(),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn plan_usage_helpers() {
        assert_eq!(countdown(30), "<1m");
        assert_eq!(countdown(12 * 60), "12m");
        assert_eq!(countdown(97 * 60), "1h 37m");
        assert_eq!(countdown(2 * 86_400 + 3 * 3600 + 59), "2d 3h");
        let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let l = |pct: f64, secs: u64, live: bool| Limit { pct, resets_at: Some(5_000), seen: t0 + Duration::from_secs(secs), live };
        // The newer figure wins, whichever source it comes from.
        assert_eq!(freshest(Some(l(10., 5, true)), Some(l(20., 9, false))).unwrap().pct, 20.);
        assert_eq!(freshest(Some(l(10., 9, true)), Some(l(20., 5, false))).unwrap().pct, 10.);
        assert_eq!(freshest(None, Some(l(20., 5, false))).unwrap().pct, 20.);
        assert_eq!(freshest(None, None), None);
        // A window whose reset time has passed no longer counts.
        assert!(!l(50., 0, true).has_reset(SystemTime::UNIX_EPOCH + Duration::from_secs(4_999)));
        assert!(l(50., 0, true).has_reset(SystemTime::UNIX_EPOCH + Duration::from_secs(5_000)));
    }

    #[test]
    fn live_rate_limits_beat_a_stale_cswap_figure() {
        let w = Arc::new(Waker { tx: async_channel::unbounded().0, pending: AtomicBool::new(false) });
        let mut a = AccountsState::with_cswap(None, w);
        assert_eq!(a.limit(FIVE_HOUR), None);
        let ev = ccx_proto::parse_line(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"seven_day","utilization":0.95,"resetsAt":20,"unifiedWindows":{"five_hour":{"utilization":0.12,"resetsAt":10},"seven_day":{"utilization":0.95,"resetsAt":20}}}}"#).unwrap().unwrap();
        let ccx_proto::Event::RateLimit(r) = ev.event else { panic!() };
        a.observe(&r);
        let five = a.limit(FIVE_HOUR).unwrap();
        assert!((five.pct - 12.0).abs() < 1e-9 && five.live && five.resets_at == Some(10));
        assert!((a.limit(SEVEN_DAY).unwrap().pct - 95.0).abs() < 1e-9);
    }

    use super::*;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
    use std::time::Duration;

    fn mock_cswap(dir: &std::path::Path) -> Cswap {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-cswap.exe");
        assert!(exe.exists(), "build mock-cswap first: cargo build -p mock-cswap ({exe:?})");
        let mut c = Cswap::new(exe);
        c.env.push(("MOCK_CSWAP_STATE".into(), dir.join("state.json").into()));
        c.env.push(("MOCK_CSWAP_LOG".into(), dir.join("calls.jsonl").into()));
        c
    }

    fn waker() -> Arc<Waker> {
        let (tx, _rx) = async_channel::unbounded();
        Arc::new(Waker { tx, pending: AtomicBool::new(false) })
    }

    fn wait(a: &mut AccountsState, done: impl Fn(&AccountsState) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done(a) {
            assert!(Instant::now() < end, "timed out waiting for the accounts worker");
            std::thread::sleep(Duration::from_millis(10));
            a.drain();
        }
    }

    #[test]
    fn lists_then_switches_and_flags_the_change() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = AccountsState::with_cswap(Some(mock_cswap(dir.path())), waker());
        wait(&mut a, |a| a.list.is_some());
        assert_eq!(a.list.as_ref().unwrap().active, Some(1));
        assert!(!a.active_changed);
        a.start_switch(2);
        assert_eq!(a.switching, Some(2));
        wait(&mut a, |a| a.list.as_ref().is_some_and(|l| l.active == Some(2)));
        assert!(a.active_changed, "a changed active account must trigger session restarts");
        assert!(a.last_switch.as_deref().is_some_and(|s| s.contains("#2")));
        // Only the commands we mean to run (never add/remove/purge/...).
        let calls = std::fs::read_to_string(dir.path().join("calls.jsonl")).unwrap();
        for l in calls.lines() {
            let v: Vec<String> = serde_json::from_str(l).unwrap();
            assert!(["list", "switch"].contains(&v[0].as_str()), "{v:?}");
        }
    }

    #[test]
    fn a_failed_switch_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = mock_cswap(dir.path());
        c.env.push(("MOCK_CSWAP_FAIL".into(), "switch".into()));
        let mut a = AccountsState::with_cswap(Some(c), waker());
        wait(&mut a, |a| a.list.is_some());
        a.start_switch(2);
        wait(&mut a, |a| a.switching.is_none());
        assert!(a.error.is_some() && !a.active_changed);
        assert_eq!(a.list.as_ref().unwrap().active, Some(1));
    }

    #[test]
    fn no_cswap_means_no_features() {
        let a = AccountsState::with_cswap(None, waker());
        assert!(a.list.is_none() && !a.loading);
    }

    #[test]
    fn auto_watch_only_never_switches() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = mock_cswap(dir.path());
        c.env.push(("MOCK_CSWAP_AUTO_SWITCH_TO".into(), "3".into()));
        let mut a = AccountsState::with_cswap(Some(c), waker());
        wait(&mut a, |a| a.list.is_some());
        a.start_auto(true, &AutoOptions::default());
        wait(&mut a, |a| a.auto_last.as_deref().is_some_and(|s| s.starts_with("No switch")));
        a.stop_auto();
        assert!(a.auto.is_none());
        assert_eq!(a.list.as_ref().unwrap().active, Some(1));
    }

    #[test]
    fn steppers_stay_in_range_and_describe() {
        let mut o = AutoOptions::default();
        for _ in 0..60 {
            step_interval(&mut o, false);
            step_threshold(&mut o, true);
            step_cooldown(&mut o, true);
        }
        assert_eq!((o.interval, o.threshold, o.cooldown), (Some(15), Some(99.0), Some(3600)));
        step_weekly(&mut o, false);
        assert_eq!(o.weekly_threshold, Some(94.0)); // starts from the 5h threshold (99) when unset
        cycle_strategy(&mut o);
        assert_eq!(o.strategy, Some(Strategy::Best));
        assert_eq!(describe(&AutoOptions::default()), "cswap defaults");
        assert!(describe(&o).contains("every 15 s") && describe(&o).contains("best"));
    }

    #[gpui::test]
    fn sessions_restart_when_quiet_after_a_switch(cx: &mut gpui::TestAppContext) {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        cx.executor().allow_parking();
        let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![("MOCK_CLAUDE_SCENARIO".into(), "stream:200".into()), ("MOCK_CLAUDE_DELAY_MS".into(), "5".into())], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| v.submit("go".into(), cx));
        // Mid-turn: the account changes, but the working session is left alone.
        view.update(cx, |v, _| {
            assert!(v.busy());
            v.accounts.active_changed = true;
            v.pump_accounts();
            v.restart_if_due();
            assert!(v.session.is_some(), "a working session must finish its turn first");
            assert!(v.accounts.needs_restart.contains(&v.uid));
        });
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < end, "never restarted");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            let done = view.update(cx, |v, cx| {
                v.pump(cx);
                v.session.is_none()
            });
            if done {
                break;
            }
        }
        view.read_with(cx, |v, _| {
            assert!(v.accounts.needs_restart.is_empty());
            assert!(v.transcript.init.is_some(), "history and session id stay, so the next message resumes");
            assert!(v.transcript.items.iter().any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s.contains("account changed"))));
        });
    }
}
