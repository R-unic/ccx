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
    LoggedIn(Option<u32>, Result<(), String>),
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

/// [`when`] as the end of a sentence: `at 15:00`, but `tomorrow 09:00` and `Thu 15:00` stand on their own.
pub(super) fn at_when(at: u64, now: u64) -> String {
    let w = when(at, now);
    if w.starts_with(|c: char| c.is_ascii_digit()) { format!("at {w}") } else { w }
}

/// Two reset times are the same window when they differ by under five minutes (the CLI rounds them).
fn same_window(a: Option<u64>, b: Option<u64>) -> bool {
    a.zip(b).is_some_and(|(x, y)| x.abs_diff(y) < 300)
}

/// What one session has drawn from one plan window of the account it runs on.
#[derive(Clone, Copy, Debug)]
pub(super) struct SessionUse {
    pub account: u32,
    /// Points of the window credited to this session: each rise of the account's figure is credited to the session
    /// whose reading showed it, so sessions on one account never add up to more than the account's rise.
    points: f64,
    /// Latest reading of the window.
    last: Limit,
}

impl SessionUse {
    /// A newer reading of the same account's window, `gained` points above the previous figure known for the account.
    /// A new window starts from zero.
    fn advance(&mut self, now: Limit, gained: f64) {
        if !same_window(self.last.resets_at, now.resets_at) {
            self.points = 0.0;
        }
        self.points += gained;
        self.last = now;
    }

    /// Percentage points used by the session; zero once the window it was measured in has reset.
    fn points(&self, at: SystemTime) -> f64 {
        if self.last.has_reset(at) {
            return 0.0;
        }
        self.points
    }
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
    /// Latest per-window figures from the sessions' `rate_limit_event`s, by the account number each process runs on.
    /// Account-level, so it is not swapped with the visible session.
    live: HashMap<u32, HashMap<String, Limit>>,
    /// What each session (by uid) has used of each plan window since it started on its account.
    used: HashMap<(u64, String), SessionUse>,
    confirm: Option<Confirm>,
    /// A `cswap switch` is running for this account.
    switching: Option<u32>,
    /// A switch to this account waits until no live session has unfinished work, a turn or background tasks
    /// (`pump_accounts` starts it). Every running `claude` moves to the new login at its next request, so a switch
    /// mid-turn makes that turn (or background agent) rewrite its whole context on the new account's cold cache and
    /// drop Claude's earlier thinking.
    queued_switch: Option<u32>,
    /// A `cswap remove` is running for this account.
    removing: Option<u32>,
    /// A `cswap login` (adding another account) is running.
    logging_in: bool,
    /// A switch to this account was asked for while its login had expired: the confirmation opens once the sign-in works.
    switch_after_login: Option<u32>,
    /// Accounts whose last turn failed to authenticate (`Account::login_rejected`): cswap can report `ok` for a while
    /// after the CLI has been refused. Cleared by a turn that works or a new sign-in.
    rejected: HashSet<u32>,
    /// Set to abandon the running `cswap login`.
    login_cancel: Arc<AtomicBool>,
    /// Sends a pasted authentication code to the running sign-in's stdin.
    login_code: Option<std::sync::mpsc::Sender<String>>,
    last_switch: Option<String>,
    auto: Option<AutoRun>,
    auto_dry_run: bool,
    auto_last: Option<String>,
    /// X8: what each live process (by session uid) runs on, set at spawn. A restart is due when it differs from what
    /// the session wants (`wanted`): after a switch, or when its pin changed.
    running: HashMap<u64, Run>,
    /// X8: each session's pin as last chosen or loaded (`None` = follow the active account). Sessions not in the map
    /// follow the active account.
    pins: HashMap<u64, Option<u32>>,
    /// A queued switch to this account waits for its pinned processes to stop: two copies of one login can invalidate
    /// each other's token. Each such session stops at its next quiet moment.
    evicting: Option<u32>,
    /// Sessions whose pinned launch failed, with the account: the account chip offers "Follow active".
    pin_failed: HashMap<u64, u32>,
    /// Messages for the transcript (window resets, threshold crossings), taken by `pump_accounts`.
    notes: Vec<String>,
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
            used: HashMap::new(),
            confirm: None,
            switching: None,
            queued_switch: None,
            removing: None,
            logging_in: false,
            switch_after_login: None,
            rejected: HashSet::new(),
            login_cancel: Arc::new(AtomicBool::new(false)),
            login_code: None,
            last_switch: None,
            auto: None,
            auto_dry_run: false,
            auto_last: None,
            running: HashMap::new(),
            pins: HashMap::new(),
            evicting: None,
            pin_failed: HashMap::new(),
            notes: Vec::new(),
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

    /// Looks for `cswap` again, after it was installed while ccx ran.
    pub(super) fn rediscover(&mut self) {
        if self.cswap.is_none() {
            self.cswap = discover();
            self.refresh();
        }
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

    /// A switch is waiting for sessions to finish.
    pub(super) fn switch_queued(&self) -> bool {
        self.queued_switch.is_some()
    }

    /// Switch to `n` once no live session has unfinished work (see `queued_switch`).
    fn queue_switch(&mut self, n: u32) {
        self.confirm = None;
        self.queued_switch = Some(n);
        self.notes.push(format!("Switching to account #{n} once running turns and background tasks finish."));
    }

    /// The user asked to switch to `n`: opens the confirmation, except that an account whose login expired is signed in
    /// to first (the confirmation follows a successful sign-in), because switching to it would only fail its turns.
    fn request_switch(&mut self, n: u32) {
        if self.login_expired(n) && self.cswap.is_some() {
            if self.logging_in {
                return;
            }
            self.switch_after_login = Some(n);
            self.start_login(Some(n));
        } else {
            self.confirm = Some(Confirm::Switch(n));
        }
    }

    /// Sign in to another account (`cswap login`), or again as account `n` whose login expired (`cswap login n`); the
    /// active account is unchanged.
    fn start_login(&mut self, n: Option<u32>) {
        let Some(c) = self.cswap.clone() else { return };
        if self.logging_in {
            return;
        }
        self.logging_in = true;
        self.error = None;
        self.login_cancel = Arc::new(AtomicBool::new(false));
        let (tx, w, cancel) = (self.tx.clone(), self.waker.clone(), self.login_cancel.clone());
        let (code_tx, code_rx) = std::sync::mpsc::channel();
        self.login_code = Some(code_tx);
        std::thread::Builder::new()
            .name("ccx-cswap-login".into())
            .spawn(move || {
                let _ = tx.send(Msg::LoggedIn(n, c.login(n, &cancel, &code_rx)));
                w.wake();
            })
            .ok();
    }

    /// Hand the running sign-in the authentication code the browser page showed (taken from the clipboard).
    fn send_login_code(&self, code: String) {
        if let Some(tx) = &self.login_code {
            let _ = tx.send(code);
        }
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
                Msg::List(Ok(mut l)) => {
                    for a in &mut l.accounts {
                        // A changed end date means someone signed in again (perhaps in a terminal).
                        let before = self.list.as_ref().and_then(|p| p.get(a.number));
                        if before.is_some_and(|b| b.login_expires_at != a.login_expires_at) {
                            self.rejected.remove(&a.number);
                        }
                        a.login_rejected = self.rejected.contains(&a.number);
                    }
                    self.loading = false;
                    self.error = None;
                    self.fetched = Some(Instant::now());
                    self.fetched_at = Some(SystemTime::now());
                    let before = self.list.as_ref().and_then(|p| p.active);
                    if let (Some(b), Some(a)) = (before, l.active) {
                        if a != b {
                            ccx_log::info!("accounts: active account changed {b} -> {a}");
                            self.last_switch = Some(format!("Switched from #{b} to #{a} at {}", clock()));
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
                Msg::LoggedIn(n, r) => {
                    self.logging_in = false;
                    let after = self.switch_after_login.take();
                    match r {
                        Ok(()) => {
                            match n {
                                Some(n) => {
                                    self.set_rejected(n, false);
                                    self.last_switch = Some(format!("Signed in to #{n} again at {}", clock()));
                                    if after == Some(n) {
                                        self.confirm = Some(Confirm::Switch(n));
                                    }
                                }
                                None => self.last_switch = Some(format!("Added an account at {}", clock())),
                            }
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
                            // Until the list confirms it, the new active number comes from here, so restarts start now.
                            if let Some(l) = self.list.as_mut() {
                                l.active = Some(n);
                                for a in l.accounts.iter_mut() {
                                    a.active = a.number == n;
                                }
                            }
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

    /// A turn of session `uid` ended: `failed_auth` marks its account's login as refused, a success clears that.
    /// Returns the account's number when its login newly stopped working.
    pub(super) fn turn_login(&mut self, uid: u64, failed_auth: bool) -> Option<u32> {
        let n = self.session_number(uid)?;
        let was = self.rejected.contains(&n);
        self.set_rejected(n, failed_auth);
        if !failed_auth {
            return None;
        }
        self.refresh_force(); // cswap may have found out by now
        (!was).then_some(n)
    }

    fn set_rejected(&mut self, n: u32, rejected: bool) {
        if rejected {
            self.rejected.insert(n);
        } else {
            self.rejected.remove(&n);
        }
        if let Some(a) = self.list.as_mut().and_then(|l| l.accounts.iter_mut().find(|a| a.number == n)) {
            a.login_rejected = rejected;
        }
    }

    /// Account `n` cannot be used until someone signs in to it again.
    pub(super) fn login_expired(&self, n: u32) -> bool {
        self.list.as_ref().and_then(|l| l.get(n)).is_some_and(|a| a.login_expired(epoch(SystemTime::now())))
    }

    /// A `rate_limit_event` from the process of session `uid`, filed under the account that process runs on.
    pub(super) fn observe(&mut self, uid: u64, r: &ccx_proto::RateLimit) {
        let Some(n) = self.session_number(uid) else { return };
        let now = SystemTime::now();
        for w in &r.windows {
            if let Some(u) = w.utilization {
                let new = Limit { pct: (u * 100.0).clamp(0.0, 100.0), resets_at: w.resets_at, seen: now, live: true };
                // Where the window stood before this session's first reading of it: the best figure known so far.
                let before = self.limit_of(n, &w.kind);
                let live = self.live.entry(n).or_default();
                let held = freshest(live.get(&w.kind).copied(), Some(new)).unwrap_or(new);
                live.insert(w.kind.clone(), held);
                let key = (uid, w.kind.clone());
                // The rise over the account's previous figure (from any session) goes to this session alone.
                let gained = match before {
                    Some(b) if same_window(b.resets_at, held.resets_at) => (held.pct - b.pct).max(0.0),
                    Some(_) => held.pct,
                    None => 0.0,
                };
                match self.used.get_mut(&key).filter(|s| s.account == n) {
                    Some(s) => s.advance(held, gained),
                    None => {
                        self.used.insert(key, SessionUse { account: n, points: gained, last: held });
                    }
                }
            }
        }
    }

    /// Points of the account's window `kind` that session `uid` has used since it started on this account, and the
    /// window's reset time. Each rise of the account's figure is credited to the session that reported it, so
    /// sessions sharing an account split the rise instead of each showing all of it (a rise another session caused
    /// that this one reads first is credited to this one). `None` before the session's first reading.
    pub(super) fn session_used(&self, uid: u64, kind: &str) -> Option<(f64, Option<u64>)> {
        let s = self.used.get(&(uid, kind.to_owned()))?;
        (self.session_number(uid) == Some(s.account)).then(|| (s.points(SystemTime::now()), s.last.resets_at))
    }

    /// cswap's figure for account `n`'s window `kind`, dated by `usageAgeSeconds`.
    fn cached(&self, n: u32, kind: &str) -> Option<Limit> {
        let acc = self.list.as_ref()?.get(n)?;
        let w = match kind {
            FIVE_HOUR => acc.five_hour.as_ref(),
            SEVEN_DAY => acc.seven_day.as_ref(),
            _ => None,
        }?;
        let at = self.fetched_at? - Duration::from_secs_f64(acc.usage_age_secs.unwrap_or(0.0).max(0.0));
        Some(Limit { pct: w.pct, resets_at: w.resets_epoch(), seen: at, live: false })
    }

    /// The best current figure for account `n`'s window `kind` (`FIVE_HOUR` / `SEVEN_DAY`): a live one from a session
    /// running on it, or cswap's.
    pub(super) fn limit_of(&self, n: u32, kind: &str) -> Option<Limit> {
        freshest(self.live.get(&n).and_then(|l| l.get(kind)).copied(), self.cached(n, kind))
    }

    /// The best current figure for the account session `uid` runs on (or will run on at its next message).
    pub(super) fn limit(&self, uid: u64, kind: &str) -> Option<Limit> {
        self.limit_of(self.session_number(uid)?, kind)
    }

    /// The account the session wants its process on: its pin, else the active account. A pin to the active account
    /// runs plain `claude` (cswap refuses a second copy of the default login).
    pub(super) fn wanted(&self, uid: u64) -> Option<Run> {
        let active = self.active_number();
        match self.pin(uid) {
            // While the switch to its pin runs, a respawn must not start a second copy of that login.
            Some(p) => Some(Run { account: p, isolated: active != Some(p) && self.switching != Some(p) }),
            None => active.map(|a| Run { account: a, isolated: false }),
        }
    }

    /// Session `uid`'s pin; `None` follows the active account.
    pub(super) fn pin(&self, uid: u64) -> Option<u32> {
        self.pins.get(&uid).copied().flatten()
    }

    /// The pin is known for `uid` (chosen, or loaded from state).
    pub(super) fn has_pin_entry(&self, uid: u64) -> bool {
        self.pins.contains_key(&uid)
    }

    pub(super) fn set_pin(&mut self, uid: u64, pin: Option<u32>) {
        self.pins.insert(uid, pin);
    }

    /// What `uid`'s process runs on, recorded at spawn; `None` forgets it (the process ended).
    pub(super) fn set_running(&mut self, uid: u64, run: Option<Run>) {
        match run {
            Some(r) => self.running.insert(uid, r),
            None => self.running.remove(&uid),
        };
    }

    pub(super) fn running(&self, uid: u64) -> Option<Run> {
        self.running.get(&uid).copied()
    }

    /// The process of `uid` runs somewhere other than where the session wants it: it restarts at its next quiet moment.
    pub(super) fn restart_due(&self, uid: u64) -> bool {
        self.running(uid).zip(self.wanted(uid)).is_some_and(|(r, w)| r != w)
    }

    /// Sessions whose process runs through `cswap run` on account `n`.
    pub(super) fn isolated_on(&self, n: u32) -> Vec<u64> {
        let mut v: Vec<u64> = self.running.iter().filter(|(_, r)| r.isolated && r.account == n).map(|(u, _)| *u).collect();
        v.sort_unstable();
        v
    }

    /// The account number session `uid` runs on: its process's, else the one it will start on.
    pub(super) fn session_number(&self, uid: u64) -> Option<u32> {
        self.running(uid).or_else(|| self.wanted(uid)).map(|r| r.account)
    }

    /// Accounts cswap manages (0 until the first list arrives).
    pub(super) fn account_count(&self) -> usize {
        self.list.as_ref().map_or(0, |l| l.accounts.len())
    }

    pub(super) fn active_number(&self) -> Option<u32> {
        self.list.as_ref().and_then(|l| l.active_account()).map(|a| a.number)
    }

    /// The account a session runs under (see `session_number`).
    pub(super) fn session_account(&self, uid: u64) -> Option<&Account> {
        self.list.as_ref()?.get(self.session_number(uid)?)
    }

    /// The number of the account a user named (`AccountList::find`).
    pub(super) fn find(&self, spec: &str) -> Result<u32, String> {
        self.list.as_ref().ok_or("cswap's account list is not available")?.find(spec)
    }

    /// Stored accounts as (number, email, is the active one), in cswap's order.
    pub(super) fn choices(&self) -> Vec<(u32, String, bool)> {
        self.list.as_ref().map(|l| l.accounts.iter().map(|a| (a.number, a.email.clone(), a.active)).collect()).unwrap_or_default()
    }

    /// How a one-shot run (retro, skill eval) gets onto account `n`: through `cswap run`, unless `n` is the active
    /// account (then plain `claude` is already on it) or cswap or the account is missing (then the active account runs it).
    pub(super) fn one_shot_pin(&self, n: Option<u32>) -> Option<ccx_workflow::retro::AccountPin> {
        let n = n.filter(|n| Some(*n) != self.active_number() && self.list.as_ref().is_some_and(|l| l.get(*n).is_some()))?;
        Some(ccx_workflow::retro::AccountPin { cswap: self.cswap_program()?.to_owned(), number: n })
    }

    /// cswap is there to pin with.
    pub(super) fn cswap_program(&self) -> Option<&std::path::Path> {
        self.cswap.as_ref().map(|c| c.program.as_path())
    }
}

/// X8: what a `claude` process runs on: an account number, and whether it runs isolated through `cswap run` (a pin to
/// an account that is not the active one) or as plain `claude` on the default login.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Run {
    pub account: u32,
    pub isolated: bool,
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
mod pin;
mod providers;
mod route_ui;
mod view;

#[cfg(test)]
mod tests;
