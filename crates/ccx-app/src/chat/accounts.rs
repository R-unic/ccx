//! M5 in the window: the Accounts card in the context panel (list, usage, manual switch, auto-switch) and the
//! "restart sessions after a switch" rule. A child module of `chat` so it can reach `ChatView`'s private fields.
//!
//! Safety rules (docs/handoff.md hard rules 2 and 4):
//! * nothing here reads credentials; everything goes through `ccx-accounts` (cswap's JSON output only);
//! * a real switch only happens after the user pressed the confirm button, and auto-switch is off at start and is never
//!   remembered across runs; it has its own confirmation, plus a "watch only" dry-run option;
//! * after a switch no message is ever resent: a failed turn only gets a **Continue** button the user must press.

use super::*;
use ccx_accounts::{Account, AccountList, AutoKind, AutoMsg, AutoOptions, AutoRun, Cswap, Series, Strategy, Target};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver, Sender};

enum Msg {
    List(Result<AccountList, String>),
    Switched(u32, Result<(), String>),
    Removed(u32, Result<(), String>),
    LoggedIn(Result<(), String>),
}

/// What the confirmation box under the account list is asking.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Switch(u32),
    /// Remove a stored (non-active) account from cswap.
    Remove(u32),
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

/// A fall within one window smaller than this (in points) is a lagging reading; a larger one is taken as real (the
/// limit was raised).
const LAG_PCT: f64 = 10.0;

/// Freshest of two readings of a window (live stream, cswap); `None` when neither has one. Usage only grows until the
/// window resets, but a reading that arrives later can be older (parallel sessions, cswap behind the stream), so a
/// slightly lower figure for the same reset time does not pull the percentage back down.
pub(super) fn freshest(a: Option<Limit>, b: Option<Limit>) -> Option<Limit> {
    let (Some(a), Some(b)) = (a, b) else { return a.or(b) };
    let (old, new) = if b.seen > a.seen { (a, b) } else { (b, a) };
    let same_window = old.resets_at.zip(new.resets_at).is_some_and(|(x, y)| x.abs_diff(y) < 300);
    let lagging = same_window && old.pct > new.pct && old.pct - new.pct < LAG_PCT;
    Some(if lagging { Limit { pct: old.pct, ..new } } else { new })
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
    /// A switch to this account waits until no live session is mid-turn (`pump_accounts` starts it). Every running
    /// `claude` moves to the new login at its next request, so a switch mid-turn makes that turn rewrite its whole
    /// context on the new account's cold cache and drop Claude's earlier thinking.
    queued_switch: Option<u32>,
    /// A `cswap remove` is running for this account.
    removing: Option<u32>,
    /// A `cswap login` (adding another account) is running.
    logging_in: bool,
    /// Set to abandon the running `cswap login`.
    login_cancel: Arc<AtomicBool>,
    last_switch: Option<String>,
    auto: Option<AutoRun>,
    auto_dry_run: bool,
    auto_last: Option<String>,
    /// Live sessions (by uid) that still run under the previous account and are restarted when they are quiet.
    /// Maps each to the account number its process actually runs under (kept across further switches).
    needs_restart: HashMap<u64, u32>,
    /// Set by `drain` when the active account changed; `pump_accounts` turns it into restarts.
    active_changed: bool,
    /// Messages for the transcript (window resets, threshold crossings), taken by `pump_accounts`.
    notes: Vec<String>,
    /// The account that was active before the last switch: what sessions in `needs_restart` still run under.
    previous: Option<u32>,
    need_refresh: bool,
    /// X10.3: recorded usage figures per account and window, for the burn forecast.
    series: Series,
    series_saved: Option<Instant>,
    /// Sessions (by uid) whose routing/pre-flight banner was dismissed; cleared when that session sends a message.
    pub(super) route_dismissed: HashSet<u64>,
    /// The Accounts page is showing.
    pub(super) open: bool,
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
            open: false,
            list: None,
            error: None,
            loading: false,
            fetched: None,
            fetched_at: None,
            live: HashMap::new(),
            confirm: None,
            switching: None,
            queued_switch: None,
            removing: None,
            logging_in: false,
            login_cancel: Arc::new(AtomicBool::new(false)),
            last_switch: None,
            auto: None,
            auto_dry_run: false,
            auto_last: None,
            needs_restart: HashMap::new(),
            active_changed: false,
            notes: Vec::new(),
            previous: None,
            need_refresh: false,
            series: Self::load_series(),
            series_saved: None,
            route_dismissed: HashSet::new(),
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
        self.queued_switch = None;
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

    /// Remove stored account `n` from cswap. Only offered for an account that is not active, after the user confirmed.
    fn start_remove(&mut self, n: u32) {
        let Some(c) = self.cswap.clone() else { return };
        self.confirm = None;
        if self.removing.is_some() || self.active_number() == Some(n) {
            return;
        }
        self.removing = Some(n);
        self.error = None;
        let (tx, w) = (self.tx.clone(), self.waker.clone());
        std::thread::Builder::new()
            .name("ccx-cswap-remove".into())
            .spawn(move || {
                let _ = tx.send(Msg::Removed(n, c.remove(Target::Number(n))));
                w.wake();
            })
            .ok();
    }

    /// Switch to `n` once no live session is mid-turn (see `queued_switch`).
    fn queue_switch(&mut self, n: u32) {
        self.confirm = None;
        self.queued_switch = Some(n);
        self.notes.push(format!("Switching to account #{n} once the running turns finish."));
    }

    /// Sign in to another account (`cswap login`); the active account is unchanged.
    fn start_login(&mut self) {
        let Some(c) = self.cswap.clone() else { return };
        if self.logging_in {
            return;
        }
        self.logging_in = true;
        self.error = None;
        self.login_cancel = Arc::new(AtomicBool::new(false));
        let (tx, w, cancel) = (self.tx.clone(), self.waker.clone(), self.login_cancel.clone());
        std::thread::Builder::new()
            .name("ccx-cswap-login".into())
            .spawn(move || {
                let _ = tx.send(Msg::LoggedIn(c.login(&cancel)));
                w.wake();
            })
            .ok();
    }

    /// Stop waiting for the sign-in; the login process is killed on its worker thread.
    fn cancel_login(&mut self) {
        self.login_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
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
                            self.previous = Some(b);
                            self.live.clear();
                        }
                    }
                    if let Some(p) = self.list.as_ref() {
                        let n = ccx_accounts::changes(p, &l, ccx_accounts::DEFAULT_PREFLIGHT_PCT, epoch(SystemTime::now()));
                        self.notes.extend(n);
                    }
                    self.list = Some(l);
                    self.record_series();
                }
                Msg::List(Err(e)) => {
                    self.loading = false;
                    ccx_log::warn!("accounts: list failed: {e}");
                    self.error = Some(e);
                }
                Msg::LoggedIn(r) => {
                    self.logging_in = false;
                    match r {
                        Ok(()) => {
                            self.last_switch = Some(format!("Added an account at {}", clock()));
                            self.refresh_force();
                        }
                        Err(e) if e == "cancelled" => self.last_switch = Some(format!("Sign-in cancelled at {}", clock())),
                        Err(e) => self.error = Some(e),
                    }
                }
                Msg::Removed(n, r) => {
                    self.removing = None;
                    match r {
                        Ok(()) => {
                            self.last_switch = Some(format!("Removed account #{n} at {}", clock()));
                            if self.queued_switch == Some(n) {
                                self.queued_switch = None;
                            }
                        }
                        Err(e) => self.error = Some(e),
                    }
                    self.refresh_force();
                }
                Msg::Switched(n, r) => {
                    self.switching = None;
                    match r {
                        Ok(()) => {
                            ccx_log::info!("accounts: switch to #{n} finished");
                            self.active_changed = true;
                            if let Some(b) = self.active_number().filter(|b| *b != n) {
                                self.previous = Some(b);
                            }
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
                let new = Limit { pct: (u * 100.0).clamp(0.0, 100.0), resets_at: w.resets_at, seen: now, live: true };
                let held = freshest(self.live.get(&w.kind).copied(), Some(new)).unwrap_or(new);
                self.live.insert(w.kind.clone(), held);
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
        self.needs_restart.contains_key(&uid)
    }

    /// The account `uid`'s process still runs under, if not the active one.
    pub(super) fn old_account(&self, uid: u64) -> Option<u32> {
        self.needs_restart.get(&uid).copied()
    }

    /// A process taken over from the previous build that was still waiting to restart under the new account.
    pub(super) fn set_old_account(&mut self, uid: u64, account: u32) {
        self.needs_restart.insert(uid, account);
    }

    /// Accounts cswap manages (0 until the first list arrives).
    pub(super) fn account_count(&self) -> usize {
        self.list.as_ref().map_or(0, |l| l.accounts.len())
    }

    pub(super) fn active_number(&self) -> Option<u32> {
        self.list.as_ref().and_then(|l| l.active_account()).map(|a| a.number)
    }

    /// The account a session runs under: the previous one while it waits to restart after a switch, else the active one.
    pub(super) fn session_account(&self, uid: u64) -> Option<&Account> {
        let l = self.list.as_ref()?;
        match self.needs_restart.get(&uid) {
            Some(p) => l.accounts.iter().find(|a| a.number == *p),
            None => l.active_account(),
        }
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

mod chip;
mod route_ui;
mod view;

#[cfg(test)]
mod tests;
