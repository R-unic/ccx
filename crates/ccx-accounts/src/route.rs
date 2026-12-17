//! X8 and X10: advice about which account to use. Everything here is a pure function over data from `cswap list --json`
//! (and ccx's own recorded samples); nothing runs `cswap`, nothing switches, nothing changes a model or effort.
//! Accounts are keyed by number, never by email. Stale or missing data is "unknown" and never treated as zero.

use crate::model::{Account, AccountList, UsageWindow, STALE_AFTER_SECS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Default pre-flight threshold (percent of the tighter window already used) when no forecast is available.
pub const DEFAULT_PREFLIGHT_PCT: f64 = 70.0;
/// An account with less room than this in its tighter window is not offered as a destination.
pub const MIN_HEADROOM_PCT: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Window {
    FiveHour,
    SevenDay,
}

impl Window {
    pub fn label(self) -> &'static str {
        match self {
            Window::FiveHour => "5-hour",
            Window::SevenDay => "weekly",
        }
    }
    pub fn secs(self) -> u64 {
        match self {
            Window::FiveHour => 5 * 3600,
            Window::SevenDay => 7 * 86_400,
        }
    }
    fn of(self, a: &Account) -> Option<&UsageWindow> {
        match self {
            Window::FiveHour => a.five_hour.as_ref(),
            Window::SevenDay => a.seven_day.as_ref(),
        }
    }
}

/// Percent used in `w` right now: a window that has rolled over since the figure was taken counts as 0.
pub fn effective_pct(w: &UsageWindow, now: u64) -> f64 {
    if w.resets_epoch().is_some_and(|r| now >= r) {
        0.0
    } else {
        w.pct
    }
}

/// One account's standing: its tighter window and how much room is left in it. `None` when the data cannot be trusted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Standing {
    pub number: u32,
    pub window: Window,
    pub used: f64,
    pub active: bool,
}

impl Standing {
    pub fn headroom(&self) -> f64 {
        (100.0 - self.used).max(0.0)
    }
}

/// `None` for stale data, an expired plan or login, or no figures at all.
pub fn standing(a: &Account, now: u64) -> Option<Standing> {
    if a.stale() || a.plan_expired || a.login_expired(now) {
        return None;
    }
    [Window::FiveHour, Window::SevenDay]
        .into_iter()
        .filter_map(|w| w.of(a).map(|u| (w, effective_pct(u, now))))
        .max_by(|x, y| x.1.total_cmp(&y.1))
        .map(|(window, used)| Standing { number: a.number, window, used, active: a.active })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Best {
    pub number: u32,
    /// "most room left: 5-hour window 12% used".
    pub reason: String,
    /// The best one is already the active account.
    pub is_active: bool,
}

/// Notable moves between two lists, as one-line messages keyed by account number: a window that was well used has
/// reset, or the active account's tighter window crossed `threshold`. Stale or missing figures never produce one.
pub fn changes(prev: &AccountList, cur: &AccountList, threshold: f64, now: u64) -> Vec<String> {
    let mut out = Vec::new();
    for c in &cur.accounts {
        let Some(p) = prev.accounts.iter().find(|p| p.number == c.number) else { continue };
        if c.stale() || p.stale() {
            continue;
        }
        for w in [Window::FiveHour, Window::SevenDay] {
            let (Some(a), Some(b)) = (w.of(p), w.of(c)) else { continue };
            let (before, after) = (effective_pct(a, now), effective_pct(b, now));
            if before >= 50.0 && after <= 10.0 {
                out.push(format!("Account #{}: the {} window reset ({before:.0}% -> {after:.0}% used).", c.number, w.label()));
            }
        }
        if c.active {
            if let (Some(a), Some(b)) = (standing(p, now), standing(c, now)) {
                if a.used < threshold && b.used >= threshold {
                    out.push(format!("Account #{} is now {:.0}% through its {} window.", c.number, b.used, b.window.label()));
                }
            }
        }
    }
    out
}

/// The account with the most headroom in its tighter window, among accounts whose data is fresh. A tie goes to the
/// active account (no pointless switch), then the lower number. `None` when no account has trustworthy figures.
pub fn best_account(list: &AccountList, now: u64) -> Option<Best> {
    let s = list.accounts.iter().filter_map(|a| standing(a, now)).max_by(|a, b| {
        a.headroom().total_cmp(&b.headroom()).then(a.active.cmp(&b.active)).then(b.number.cmp(&a.number))
    })?;
    Some(Best { number: s.number, reason: format!("most room left: {} window {:.0}% used", s.window.label(), s.used), is_active: s.active })
}

/// How the dashboard row for one account reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub number: u32,
    pub five: Option<f64>,
    pub seven: Option<f64>,
    /// Seconds until each window resets (`None` when unknown or already reset).
    pub five_resets_in: Option<u64>,
    pub seven_resets_in: Option<u64>,
    /// Stale, failed or missing: the figures are shown as unknown.
    pub unknown: bool,
    pub best: bool,
    pub active: bool,
}

/// Dashboard rows for every account, with the best-account marker.
pub fn dashboard(list: &AccountList, now: u64) -> Vec<Row> {
    let best = best_account(list, now).map(|b| b.number);
    list.accounts
        .iter()
        .map(|a| {
            let unknown = a.stale();
            let pct = |w: Option<&UsageWindow>| w.filter(|_| !unknown).map(|w| effective_pct(w, now));
            let left = |w: Option<&UsageWindow>| w.and_then(UsageWindow::resets_epoch).filter(|r| *r > now && !unknown).map(|r| r - now);
            Row {
                number: a.number,
                five: pct(a.five_hour.as_ref()),
                seven: pct(a.seven_day.as_ref()),
                five_resets_in: left(a.five_hour.as_ref()),
                seven_resets_in: left(a.seven_day.as_ref()),
                unknown,
                best: best == Some(a.number),
                active: a.active,
            }
        })
        .collect()
}

// ----- X8.2 pre-flight ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Warning {
    pub window: Window,
    pub used: f64,
    /// Reset time (Unix seconds), when known: the "queue until reset" option counts down to it.
    pub resets_at: Option<u64>,
    /// The forecast said the window runs out before it resets (rather than a fixed percentage being crossed).
    pub by_forecast: bool,
}

const PREFLIGHT_HORIZON_MIN: f64 = 5.0 * 60.0;

/// Before sending a heavy prompt: is the active account close enough to a limit to say so? Hidden (`None`) for light
/// prompts, stale data, and accounts with room. A forecast, where there is one, replaces the fixed threshold.
pub fn preflight(active: &Account, heavy: bool, threshold: f64, forecasts: &[(Window, Forecast)], now: u64) -> Option<Warning> {
    if !heavy {
        return None;
    }
    let s = standing(active, now)?;
    let w = s.window.of(active)?;
    let resets_at = w.resets_epoch().filter(|r| *r > now);
    // The forecast for a window decides for that window when it has an answer.
    for (win, f) in forecasts {
        // A week that runs out days from now is no reason to stop at this prompt.
        if let Forecast::RunsOut { in_min, spare_min: Some(_) } = f {
            if let Some(uw) = win.of(active).filter(|_| *in_min <= PREFLIGHT_HORIZON_MIN) {
                return Some(Warning { window: *win, used: effective_pct(uw, now), resets_at: uw.resets_epoch().filter(|r| *r > now), by_forecast: true });
            }
        }
    }
    let answered = |win: Window| forecasts.iter().any(|(w, f)| *w == win && matches!(f, Forecast::RunsOut { .. } | Forecast::Lasts { .. } | Forecast::Idle));
    if answered(s.window) {
        return None;
    }
    (s.used >= threshold).then_some(Warning { window: s.window, used: s.used, resets_at, by_forecast: false })
}

// ----- X10.2 policy routing ----------------------------------------------------------------------------------------

/// Which account a rule names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    Account(u32),
    /// The account with the most room in the weekly window.
    MostWeeklyHeadroom,
}

/// A routing rule. Empty conditions match anything; all given conditions must match. It names an account, never a model.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    /// Folder: matches when the session folder's path ends with this (case-insensitive, either slash).
    pub folder: String,
    /// Substring of the model id (`opus`).
    pub model: String,
    /// Exact effort name (`high`).
    pub effort: String,
    /// A prompt tag the sender gave (`heavy`).
    pub tag: String,
    pub pick: Option<Pick>,
}

#[derive(Debug, Clone, Default)]
pub struct Ctx<'a> {
    pub folder: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub tags: &'a [String],
    /// Preferred account of the folder (X8.3). Acts as a rule below all explicit ones.
    pub folder_preference: Option<u32>,
}

impl Rule {
    pub fn matches(&self, c: &Ctx) -> bool {
        let norm = |s: &str| s.to_lowercase().replace('\\', "/").trim_end_matches('/').to_owned();
        (self.folder.is_empty() || norm(c.folder).ends_with(&norm(&self.folder)))
            && (self.model.is_empty() || c.model.to_lowercase().contains(&self.model.to_lowercase()))
            && (self.effort.is_empty() || c.effort.eq_ignore_ascii_case(&self.effort))
            && (self.tag.is_empty() || c.tags.iter().any(|t| t.eq_ignore_ascii_case(&self.tag)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// No rule applies, or the account it names is the active one: say nothing.
    Quiet,
    /// Ask "switch to `account`?" (never an action). `rule` is the index of the rule, or `None` for the folder preference.
    Ask { account: u32, rule: Option<usize> },
    /// The named account has no room (or no trustworthy figures): fall back to the usual pre-flight banner.
    NoHeadroom { account: u32, rule: Option<usize> },
}

/// Rules are checked top to bottom and the **first match wins**; the folder preference comes last. A rule with no
/// `pick` is skipped. The decision is only ever a question for the user.
pub fn evaluate(rules: &[Rule], ctx: &Ctx, list: &AccountList, now: u64) -> Decision {
    let named = rules
        .iter()
        .enumerate()
        .filter(|(_, r)| r.pick.is_some() && r.matches(ctx))
        .map(|(i, r)| (Some(i), r.pick))
        .next()
        .or(ctx.folder_preference.map(|n| (None, Some(Pick::Account(n)))));
    let Some((rule, Some(pick))) = named else { return Decision::Quiet };
    let account = match pick {
        Pick::Account(n) => n,
        Pick::MostWeeklyHeadroom => {
            let best = list
                .accounts
                .iter()
                .filter_map(|a| standing(a, now).and_then(|_| a.seven_day.as_ref().map(|w| (a, effective_pct(w, now)))))
                .min_by(|x, y| x.1.total_cmp(&y.1).then(y.0.active.cmp(&x.0.active)).then(x.0.number.cmp(&y.0.number)));
            match best {
                Some((a, _)) => a.number,
                None => return Decision::Quiet, // no trustworthy figures: do not guess
            }
        }
    };
    if list.active_account().is_some_and(|a| a.number == account) {
        return Decision::Quiet;
    }
    match list.get(account).and_then(|a| standing(a, now)) {
        Some(s) if s.headroom() >= MIN_HEADROOM_PCT => Decision::Ask { account, rule },
        _ => Decision::NoHeadroom { account, rule },
    }
}

/// X10.2: the cost of a switch that is not about limits. The new account starts with a cold prompt cache.
pub fn cold_cache_note(context_tokens: Option<u64>) -> Option<String> {
    let t = context_tokens.filter(|t| *t >= 20_000)?;
    Some(format!("The other account starts with a cold prompt cache: about {}k tokens of context are read again at the full rate on the next message.", (t + 500) / 1000))
}

// ----- X10.3 burn forecast -----------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Unix seconds when the figure was true.
    pub t: u64,
    pub pct: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Forecast {
    /// Too few samples (or too early in the week) to say anything.
    NotEnough,
    /// The newest figure is old: the pace may have changed.
    Stale,
    /// Nothing has been used lately.
    Idle,
    /// The window does not run out before it resets, and will be about this full when it does.
    Lasts { pct_at_reset: f64 },
    /// 100% used in `in_min` minutes. `spare_min` is how long before the reset that is, when the reset is known.
    RunsOut { in_min: f64, spare_min: Option<f64> },
}

/// Only this much history sets the 5-hour pace: older use (or older idle time) says nothing about the work going on now.
const LOOKBACK_SECS: u64 = 45 * 60;
const MIN_SPAN_SECS: u64 = 10 * 60;
const MIN_RISE_PCT: f64 = 2.0;
const WEEK_SECS: u64 = 7 * 86_400;
/// A weekly average needs this much of the week behind it.
const MIN_WEEK_ELAPSED_SECS: u64 = 12 * 3600;

/// The last run of non-decreasing samples (a drop means the window reset in between).
fn since_reset(s: &[Sample]) -> &[Sample] {
    let mut start = 0;
    for i in 1..s.len() {
        if s[i].pct + 0.5 < s[i - 1].pct {
            start = i;
        }
    }
    &s[start..]
}

/// Where a window at `pct`, filling at `per_min` percent per minute, ends up.
fn project(pct: f64, per_min: f64, resets_at: Option<u64>, now: u64) -> Forecast {
    let in_min = (100.0 - pct).max(0.0) / per_min;
    let to_reset = resets_at.map(|r| r.saturating_sub(now) as f64 / 60.0);
    match to_reset {
        Some(r) if in_min > r => Forecast::Lasts { pct_at_reset: pct + per_min * r },
        _ => Forecast::RunsOut { in_min, spare_min: to_reset.map(|r| r - in_min) },
    }
}

/// The short window: when will it hit 100% at the pace of the current burst of work? `samples` are oldest first.
pub fn forecast(samples: &[Sample], resets_at: Option<u64>, now: u64) -> Forecast {
    let s = since_reset(samples);
    let Some(last) = s.last() else { return Forecast::NotEnough };
    if now.saturating_sub(last.t) as f64 > STALE_AFTER_SECS {
        return Forecast::Stale;
    }
    let s = &s[s.partition_point(|x| now.saturating_sub(x.t) > LOOKBACK_SECS)..];
    let Some(first) = s.first() else { return Forecast::NotEnough };
    let rise = last.pct - first.pct;
    // The burst starts at the last sample still at the opening figure, so idle time before it does not dilute the pace.
    let start = s.iter().rev().find(|x| x.pct <= first.pct).unwrap_or(first);
    if rise < MIN_RISE_PCT {
        return if last.t - first.t >= MIN_SPAN_SECS { Forecast::Idle } else { Forecast::NotEnough };
    }
    if last.t - start.t < MIN_SPAN_SECS {
        return Forecast::NotEnough;
    }
    project(last.pct, (last.pct - start.pct) / ((last.t - start.t) as f64 / 60.0), resets_at, now)
}

/// The weekly window: the average since the week began, which already includes nights and breaks. The pace of one
/// afternoon, stretched over days, would not.
pub fn week_forecast(pct: f64, resets_at: Option<u64>, now: u64) -> Forecast {
    let Some(reset) = resets_at.filter(|r| *r > now) else { return Forecast::NotEnough };
    let elapsed = WEEK_SECS.saturating_sub(reset - now);
    if elapsed < MIN_WEEK_ELAPSED_SECS {
        return Forecast::NotEnough;
    }
    if pct <= 0.0 {
        return Forecast::Lasts { pct_at_reset: 0.0 };
    }
    project(pct, pct / (elapsed as f64 / 60.0), Some(reset), now)
}

/// Minutes -> "35m" / "1h 20m" / "2d 3h", rounded to what the estimate can bear.
fn span_label(min: f64) -> String {
    let m = (min / 5.0).round().max(1.0) as u64 * 5;
    match (m / 1440, m % 1440 / 60, m % 60) {
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// "runs out in about 35m, 1h 20m before the reset", or `None` when there is nothing worth saying.
pub fn describe_forecast(f: &Forecast) -> Option<String> {
    Some(match f {
        Forecast::NotEnough | Forecast::Stale => return None,
        Forecast::Idle => "no recent use".to_owned(),
        Forecast::Lasts { pct_at_reset } => format!("lasts, about {:.0}% used at the reset", pct_at_reset.min(100.0)),
        Forecast::RunsOut { in_min, spare_min } => {
            let early = spare_min.map(|s| format!(", {} before the reset", span_label(s))).unwrap_or_default();
            format!("runs out in about {}{early}", span_label(*in_min))
        }
    })
}

/// Does the queued work fit in the window at the current pace? `turn_min` is the typical length of one turn in minutes
/// (from recent turns); advisory, and silent when there is no forecast or no turn estimate.
pub fn queue_fit(f: &Forecast, queued: usize, turn_min: f64) -> Option<String> {
    if queued == 0 || !(turn_min > 0.0) {
        return None;
    }
    let work = queued as f64 * turn_min;
    let mins = work.round().max(1.0);
    let n = if queued == 1 { "1 queued message".to_owned() } else { format!("{queued} queued messages") };
    match f {
        Forecast::Idle | Forecast::Lasts { .. } => Some(format!("{n} should fit in this window at the current pace")),
        Forecast::RunsOut { in_min, .. } if work <= *in_min => Some(format!("{n} (about {mins} min of work) should fit in this window")),
        Forecast::RunsOut { .. } => Some(format!("{n} (about {mins} min of work) will probably not fit: this window may run out first")),
        Forecast::NotEnough | Forecast::Stale => None,
    }
}

/// Recorded usage figures per account and window, so the forecast has a series to work with. Kept small: a sample is
/// stored only when the figure changed or a few minutes passed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Series {
    /// `"<account>:<5h|7d>"` -> samples, oldest first.
    pub by_key: BTreeMap<String, Vec<Sample>>,
}

const MAX_SAMPLES: usize = 400;
const MAX_AGE_SECS: u64 = 8 * 86_400;

impl Series {
    fn key(number: u32, w: Window) -> String {
        format!("{number}:{}", if w == Window::FiveHour { "5h" } else { "7d" })
    }

    /// Record every fresh figure of every account. `t` is when the list was fetched.
    pub fn observe(&mut self, list: &AccountList, t: u64) -> bool {
        let mut changed = false;
        for a in list.accounts.iter().filter(|a| !a.stale()) {
            let at = t.saturating_sub(a.usage_age_secs.unwrap_or(0.0).max(0.0) as u64);
            for w in [Window::FiveHour, Window::SevenDay] {
                if let Some(u) = w.of(a) {
                    changed |= self.push(a.number, w, Sample { t: at, pct: u.pct });
                }
            }
        }
        for v in self.by_key.values_mut() {
            v.retain(|s| t.saturating_sub(s.t) <= MAX_AGE_SECS);
        }
        self.by_key.retain(|_, v| !v.is_empty());
        changed
    }

    pub fn push(&mut self, number: u32, w: Window, s: Sample) -> bool {
        let v = self.by_key.entry(Self::key(number, w)).or_default();
        if let Some(l) = v.last() {
            if s.t <= l.t || (s.t - l.t < 120) || (s.pct == l.pct && s.t - l.t < 600) {
                return false;
            }
        }
        v.push(s);
        if v.len() > MAX_SAMPLES {
            v.remove(0);
        }
        true
    }

    pub fn samples(&self, number: u32, w: Window) -> &[Sample] {
        self.by_key.get(&Self::key(number, w)).map_or(&[], Vec::as_slice)
    }

    /// Forecast for one account's window from its recorded series.
    pub fn forecast(&self, a: &Account, w: Window, now: u64) -> Forecast {
        let resets_at = w.of(a).and_then(UsageWindow::resets_epoch);
        match (w, w.of(a)) {
            (Window::FiveHour, _) => forecast(self.samples(a.number, w), resets_at, now),
            (Window::SevenDay, Some(u)) if !a.stale() => week_forecast(u.pct, resets_at, now),
            (Window::SevenDay, Some(_)) => Forecast::Stale,
            (Window::SevenDay, None) => Forecast::NotEnough,
        }
    }

    pub fn load(path: &std::path::Path) -> Series {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_list;

    const NOW: u64 = 1_796_450_000; // 2026-12-05T06:13:20Z, before the fixture's reset times

    fn acct(n: u32, five: f64, seven: f64, active: bool) -> serde_json::Value {
        serde_json::json!({
            "number": n, "email": format!("x{n}@example.com"), "active": active, "usageStatus": "ok", "usageAgeSeconds": 30.0,
            "plan": {"label": "Pro"},
            "usage": {"fiveHour": {"pct": five, "resetsAt": "2026-12-05T08:00:00Z"}, "sevenDay": {"pct": seven, "resetsAt": "2026-12-09T00:00:00Z"}}
        })
    }
    fn list(accts: Vec<serde_json::Value>) -> AccountList {
        parse_list(&serde_json::json!({"schemaVersion": 1, "activeAccountNumber": 1, "accounts": accts}).to_string()).unwrap()
    }

    #[test]
    fn best_account_has_the_most_room_in_its_tighter_window() {
        let l = list(vec![acct(1, 20.0, 80.0, true), acct(2, 50.0, 30.0, false), acct(3, 10.0, 60.0, false)]);
        let b = best_account(&l, NOW).unwrap();
        assert_eq!(b.number, 2, "worst windows: 80, 50, 60");
        assert!(!b.is_active && b.reason.contains("5-hour") && b.reason.contains("50%"));
        let rows = dashboard(&l, NOW);
        assert_eq!(rows.iter().filter(|r| r.best).count(), 1);
        assert!(rows[1].best && rows[0].active);
        assert_eq!(rows[0].five_resets_in, Some(2 * 3600 + 6 * 60 + 40));
    }

    #[test]
    fn a_tie_stays_on_the_active_account_and_stale_data_is_unknown_not_zero() {
        let l = list(vec![acct(1, 40.0, 10.0, true), acct(2, 40.0, 10.0, false)]);
        assert_eq!(best_account(&l, NOW).unwrap().number, 1);
        // Account 2 has stale figures: it is shown as unknown and can never be best, even at "0%".
        let mut stale = acct(2, 0.0, 0.0, false);
        stale["usageAgeSeconds"] = 5000.0.into();
        let l = list(vec![acct(1, 90.0, 10.0, true), stale]);
        let rows = dashboard(&l, NOW);
        assert!(rows[1].unknown && rows[1].five.is_none() && !rows[1].best);
        assert_eq!(best_account(&l, NOW).unwrap().number, 1);
        // No trustworthy figures at all: no marker.
        let mut s1 = acct(1, 1.0, 1.0, true);
        s1["usageStatus"] = "unavailable".into();
        assert!(best_account(&list(vec![s1]), NOW).is_none());
    }

    #[test]
    fn changes_report_resets_and_threshold_crossings_but_never_stale_data() {
        let now = rfc("2026-12-05T01:00:00Z");
        let prev = list(vec![acct(1, 60.0, 20.0, true), acct(2, 80.0, 30.0, false)]);
        let cur = list(vec![acct(1, 75.0, 20.0, true), acct(2, 4.0, 30.0, false)]);
        let c = changes(&prev, &cur, 70.0, now);
        assert_eq!(c.len(), 2, "{c:?}");
        assert!(c.iter().any(|m| m.contains("#1") && m.contains("70%") || m.contains("#1") && m.contains("75%")));
        assert!(c.iter().any(|m| m.contains("#2") && m.contains("reset")));
        assert!(changes(&cur, &cur, 70.0, now).is_empty());
    }

    #[test]
    fn a_window_that_has_reset_counts_as_empty() {
        let l = list(vec![acct(1, 95.0, 10.0, true), acct(2, 60.0, 10.0, false)]);
        let late = rfc("2026-12-05T08:00:01Z");
        assert_eq!(best_account(&l, NOW).unwrap().number, 2);
        assert_eq!(best_account(&l, late).unwrap().number, 1, "both 5-hour windows have rolled over");
    }
    fn rfc(s: &str) -> u64 {
        crate::model::rfc3339_epoch(s).unwrap()
    }

    #[test]
    fn preflight_only_for_heavy_prompts_over_the_threshold_with_fresh_data() {
        let l = list(vec![acct(1, 75.0, 10.0, true)]);
        let a = l.active_account().unwrap();
        assert!(preflight(a, false, 70.0, &[], NOW).is_none(), "a light prompt never warns");
        let w = preflight(a, true, 70.0, &[], NOW).unwrap();
        assert_eq!((w.window, w.used, w.by_forecast), (Window::FiveHour, 75.0, false));
        assert_eq!(w.resets_at, Some(rfc("2026-12-05T08:00:00Z")));
        assert!(preflight(a, true, 80.0, &[], NOW).is_none());
        let mut stale = acct(1, 99.0, 10.0, true);
        stale["usageAgeSeconds"] = 9999.0.into();
        let l = list(vec![stale]);
        assert!(preflight(l.active_account().unwrap(), true, 70.0, &[], NOW).is_none(), "stale data hides the banner");
    }

    #[test]
    fn a_forecast_replaces_the_fixed_threshold() {
        let l = list(vec![acct(1, 75.0, 10.0, true)]);
        let a = l.active_account().unwrap();
        // Running out in 20 minutes, reset in 106: warn even though a high threshold would not.
        let runs_out = Forecast::RunsOut { in_min: 20.0, spare_min: Some(86.0) };
        let w = preflight(a, true, 99.0, &[(Window::FiveHour, runs_out)], NOW).unwrap();
        assert!(w.by_forecast);
        // Lasts to the reset: no warning although 75% is over the default threshold.
        assert!(preflight(a, true, 70.0, &[(Window::FiveHour, Forecast::Lasts { pct_at_reset: 90.0 })], NOW).is_none());
        // Not enough samples: fall back to the threshold.
        assert!(preflight(a, true, 70.0, &[(Window::FiveHour, Forecast::NotEnough)], NOW).is_some());
    }

    fn rule(folder: &str, model: &str, effort: &str, tag: &str, pick: Pick) -> Rule {
        Rule { folder: folder.into(), model: model.into(), effort: effort.into(), tag: tag.into(), pick: Some(pick) }
    }

    #[test]
    fn rules_match_on_all_conditions_and_the_first_match_wins() {
        let l = list(vec![acct(1, 20.0, 80.0, true), acct(2, 20.0, 20.0, false), acct(3, 20.0, 50.0, false)]);
        let rules = vec![
            rule("work/api", "", "", "", Pick::Account(3)),
            rule("", "opus", "high", "", Pick::MostWeeklyHeadroom),
            rule("", "opus", "", "", Pick::Account(1)),
        ];
        let ctx = |folder, model, effort| Ctx { folder, model, effort, tags: &[], folder_preference: None };
        assert_eq!(evaluate(&rules, &ctx("C:\\Dev\\Work\\API", "claude-opus-5-5", "high"), &l, NOW), Decision::Ask { account: 3, rule: Some(0) }, "folder rule is first and slashes/case do not matter");
        assert_eq!(evaluate(&rules, &ctx("C:\\Dev\\other", "claude-opus-5-5", "high"), &l, NOW), Decision::Ask { account: 2, rule: Some(1) });
        // Rule 2 names the account that is already active: nothing to ask.
        assert_eq!(evaluate(&rules, &ctx("C:\\Dev\\other", "claude-opus-5-5", "low"), &l, NOW), Decision::Quiet);
        assert_eq!(evaluate(&rules, &ctx("C:\\Dev\\other", "claude-haiku-5-5", "high"), &l, NOW), Decision::Quiet, "no rule matches");
        let tagged = [Rule { tag: "heavy".into(), pick: Some(Pick::Account(2)), ..Rule::default() }];
        let tags = vec!["Heavy".to_owned()];
        assert_eq!(evaluate(&tagged, &Ctx { tags: &tags, ..Ctx::default() }, &l, NOW), Decision::Ask { account: 2, rule: Some(0) });
        assert_eq!(evaluate(&tagged, &Ctx::default(), &l, NOW), Decision::Quiet);
    }

    #[test]
    fn folder_preference_is_the_last_rule_and_a_full_account_falls_back() {
        let l = list(vec![acct(1, 20.0, 20.0, true), acct(2, 95.0, 20.0, false)]);
        let c = Ctx { folder_preference: Some(2), ..Ctx::default() };
        assert_eq!(evaluate(&[], &c, &l, NOW), Decision::NoHeadroom { account: 2, rule: None }, "5% left is under the minimum");
        let l = list(vec![acct(1, 20.0, 20.0, true), acct(2, 30.0, 20.0, false)]);
        assert_eq!(evaluate(&[], &c, &l, NOW), Decision::Ask { account: 2, rule: None });
        let explicit = [rule("", "", "", "", Pick::Account(1))];
        assert_eq!(evaluate(&explicit, &c, &l, NOW), Decision::Quiet, "an explicit rule beats the preference");
        // A named account that is not in the list at all is "no headroom", not a crash.
        let c = Ctx { folder_preference: Some(9), ..Ctx::default() };
        assert_eq!(evaluate(&[], &c, &l, NOW), Decision::NoHeadroom { account: 9, rule: None });
    }

    #[test]
    fn rules_never_carry_a_model_change() {
        // The rule type has no model target: the JSON a settings file could hold names only an account.
        let r: Rule = serde_json::from_str(r#"{"model":"opus","pick":{"Account":2},"switch_model":"haiku"}"#).unwrap();
        assert_eq!(r.pick, Some(Pick::Account(2)));
        assert_eq!(cold_cache_note(Some(500)), None);
        assert!(cold_cache_note(Some(120_000)).unwrap().contains("120k"));
    }

    #[test]
    fn queued_work_is_compared_with_the_forecast() {
        let r = Forecast::RunsOut { in_min: 40.0, spare_min: None };
        assert!(queue_fit(&r, 3, 5.0).unwrap().contains("should fit"));
        assert!(queue_fit(&r, 10, 5.0).unwrap().contains("probably not fit"));
        assert!(queue_fit(&Forecast::Lasts { pct_at_reset: 50.0 }, 20, 5.0).unwrap().contains("should fit"));
        assert_eq!(queue_fit(&Forecast::NotEnough, 3, 5.0), None);
        assert_eq!(queue_fit(&Forecast::Stale, 3, 5.0), None);
        assert_eq!(queue_fit(&r, 0, 5.0), None);
        assert_eq!(queue_fit(&r, 3, 0.0), None);
    }

    fn steady(n: usize, per_min: f64, start_pct: f64, every: u64) -> Vec<Sample> {
        (0..n).map(|i| Sample { t: 1000 + i as u64 * every, pct: start_pct + per_min * (i as u64 * every) as f64 / 60.0 }).collect()
    }

    #[test]
    fn hours_of_idle_time_do_not_hide_a_burst() {
        // Flat at 0 for four hours, then 0 -> 48% in 30 minutes: about half an hour left, not "lasts until reset".
        let mut s = steady(25, 0.0, 0.0, 600);
        let base = s.last().unwrap().t;
        s.extend((1..=6).map(|i| Sample { t: base + i * 300, pct: 8.0 * i as f64 }));
        let now = s.last().unwrap().t + 60;
        let f = forecast(&s, Some(now + 4 * 3600), now);
        let Forecast::RunsOut { in_min, spare_min: Some(spare) } = f else { panic!("{f:?}") };
        assert!((in_min - 32.5).abs() < 0.1, "{in_min}");
        assert!((spare - (240.0 - in_min)).abs() < 0.1);
        assert_eq!(describe_forecast(&f).unwrap(), "runs out in about 35m, 3h 30m before the reset");
    }

    #[test]
    fn the_week_is_judged_by_its_average_pace() {
        let now = 10 * WEEK_SECS;
        // Two of seven days gone.
        let reset = Some(now + 5 * 86_400);
        assert_eq!(week_forecast(20.0, reset, now), Forecast::Lasts { pct_at_reset: 70.0 });
        assert_eq!(describe_forecast(&week_forecast(50.0, reset, now)).unwrap(), "runs out in about 2d, 3d before the reset");
        assert_eq!(week_forecast(5.0, Some(now + WEEK_SECS - 3600), now), Forecast::NotEnough, "the week just began");
        assert_eq!(week_forecast(50.0, None, now), Forecast::NotEnough);
    }

    #[test]
    fn too_little_data_stale_idle_and_lasting_are_reported_as_such() {
        assert_eq!(forecast(&[], None, 0), Forecast::NotEnough);
        let short = steady(5, 1.0, 10.0, 60);
        assert_eq!(forecast(&short, None, short[4].t), Forecast::NotEnough, "span under 10 minutes");
        let s = steady(8, 0.5, 10.0, 300);
        let end = s.last().unwrap().t;
        assert_eq!(forecast(&s, None, end + 3600), Forecast::Stale);
        let flat = steady(8, 0.01, 10.0, 300);
        assert_eq!(forecast(&flat, None, flat[7].t + 10), Forecast::Idle);
        // Reset in 30 minutes, over an hour of room: lasts.
        assert!(matches!(forecast(&s, Some(end + 1800), end), Forecast::Lasts { .. }));
        assert!(describe_forecast(&Forecast::NotEnough).is_none(), "hidden until there are enough samples");
    }

    #[test]
    fn a_reset_in_the_series_starts_a_new_run() {
        let mut s = steady(8, 1.0, 50.0, 300); // climbs to ~85
        let base = s.last().unwrap().t;
        s.extend((1..=5).map(|i| Sample { t: base + i * 300, pct: 1.0 + i as f64 * 0.2 })); // reset, then slow
        let now = s.last().unwrap().t + 10;
        // Only the post-reset run counts: 5 samples spanning 20 minutes, rising 0.8%: idle, not a doom forecast.
        assert_eq!(forecast(&s, None, now), Forecast::Idle);
    }

    #[test]
    fn series_records_fresh_figures_only_and_stays_bounded() {
        let l = list(vec![acct(1, 20.0, 80.0, true)]);
        let mut sr = Series::default();
        assert!(sr.observe(&l, NOW));
        assert!(!sr.observe(&l, NOW + 60), "same figures a minute later are not stored again");
        assert_eq!(sr.samples(1, Window::FiveHour).len(), 1);
        assert_eq!(sr.samples(1, Window::FiveHour)[0].t, NOW - 30, "dated by usageAgeSeconds");
        let mut stale = acct(1, 20.0, 80.0, true);
        stale["usageAgeSeconds"] = 5000.0.into();
        assert!(!Series::default().observe(&list(vec![stale]), NOW), "stale figures are not recorded");
        for i in 0..1000u64 {
            sr.push(1, Window::SevenDay, Sample { t: NOW + 1000 + i * 700, pct: i as f64 * 0.25 });
        }
        assert!(sr.samples(1, Window::SevenDay).len() <= MAX_SAMPLES);
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        sr.save(&p).unwrap();
        assert_eq!(Series::load(&p), sr);
        assert_eq!(Series::load(&dir.path().join("none.json")), Series::default());
        assert!(!std::fs::read_to_string(&p).unwrap().contains('@'), "no emails in the series file");
    }
}
