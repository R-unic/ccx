use serde_json::Value;

/// Usage older than this is shown as stale (cswap polls rarely and can be rate limited).
pub const STALE_AFTER_SECS: f64 = 600.0;

#[derive(Debug, Clone, PartialEq)]
pub struct UsageWindow {
    /// Percent used, 0..=100.
    pub pct: f64,
    /// `"1h 37m"` as cswap formats it; empty when the window has not started.
    pub countdown: String,
    /// RFC 3339 reset time, when known.
    pub resets_at: Option<String>,
    pub will_last_to_reset: Option<bool>,
}

impl UsageWindow {
    /// `resets_at` as Unix seconds. cswap's `countdown` is frozen at fetch time, so live countdowns use this instead.
    pub fn resets_epoch(&self) -> Option<u64> {
        self.resets_at.as_deref().and_then(rfc3339_epoch)
    }
}

/// `2026-12-05T06:49:59.757417+00:00` / `...Z` -> Unix seconds (fraction dropped). `None` if malformed.
pub fn rfc3339_epoch(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d, h, mi, se) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    let offset = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        c @ (b'+' | b'-') if b.len() == i + 6 && b[i + 3] == b':' => {
            let o = num(i + 1..i + 3)? * 3600 + num(i + 4..i + 6)? * 60;
            if *c == b'+' { o } else { -o }
        }
        _ => return None,
    };
    // Days from civil (Howard Hinnant's algorithm).
    let (y, m) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se - offset).ok()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub number: u32,
    pub email: String,
    pub active: bool,
    pub plan: String,
    pub five_hour: Option<UsageWindow>,
    pub seven_day: Option<UsageWindow>,
    /// `ok`, `unavailable`, ...
    pub usage_status: String,
    /// Age of the numbers above in seconds (`usageAgeSeconds`, or `lastGoodAgeSeconds` for last-known-good data).
    pub usage_age_secs: Option<f64>,
    /// The numbers come from `lastGoodUsage` because the live fetch failed.
    pub last_known: bool,
    /// `http-429` etc.
    pub usage_error: Option<String>,
    pub login_expires_at: Option<String>,
    /// Set by the app, never by cswap: a turn on this account failed to authenticate and nothing has proven it since.
    pub login_rejected: bool,
    /// `plan.subscriptionStatus` (`active`, `canceled`, ...). cswap reports no renewal or end date.
    pub subscription: String,
    /// `plan.expired`.
    pub plan_expired: bool,
}

impl Account {
    pub fn stale(&self) -> bool {
        self.last_known || self.usage_status != "ok" || self.usage_age_secs.is_some_and(|a| a > STALE_AFTER_SECS)
    }
    /// Only signing in again makes this account work: cswap found its refresh token dead (`relogin_required`) or
    /// missing (`no_credentials`), the login's own end date has passed, or the CLI refused it. `token_expired` is not
    /// one of these: that access token is renewed by itself.
    pub fn login_expired(&self, now: u64) -> bool {
        self.login_rejected
            || matches!(self.usage_status.as_str(), "relogin_required" | "no_credentials")
            || self.login_expires_at.as_deref().and_then(rfc3339_epoch).is_some_and(|end| now >= end)
    }
    /// Highest of the two windows, for sorting and the "near limit" colour.
    pub fn worst_pct(&self) -> Option<f64> {
        [self.five_hour.as_ref(), self.seven_day.as_ref()].into_iter().flatten().map(|w| w.pct).reduce(f64::max)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AccountList {
    pub accounts: Vec<Account>,
    pub active: Option<u32>,
}

impl AccountList {
    pub fn active_account(&self) -> Option<&Account> {
        self.accounts.iter().find(|a| Some(a.number) == self.active || a.active)
    }
    pub fn get(&self, number: u32) -> Option<&Account> {
        self.accounts.iter().find(|a| a.number == number)
    }
    /// The account a user named: its slot number (`2`, `#2`), its email, or a part of one email only.
    pub fn find(&self, spec: &str) -> Result<u32, String> {
        let want = spec.trim().trim_start_matches('#').to_lowercase();
        if let Ok(n) = want.parse::<u32>() {
            return self.get(n).map(|a| a.number).ok_or_else(|| format!("there is no account #{n}"));
        }
        if let Some(a) = self.accounts.iter().find(|a| a.email.to_lowercase() == want) {
            return Ok(a.number);
        }
        let mut hits = self.accounts.iter().filter(|a| !want.is_empty() && a.email.to_lowercase().contains(&want));
        match (hits.next(), hits.next()) {
            (Some(a), None) => Ok(a.number),
            (Some(_), Some(_)) => Err(format!("more than one account matches \"{}\"", spec.trim())),
            _ => Err(format!("no account matches \"{}\"", spec.trim())),
        }
    }
}

fn window(v: &Value) -> Option<UsageWindow> {
    Some(UsageWindow {
        pct: v.get("pct")?.as_f64()?,
        countdown: v.get("countdown").and_then(Value::as_str).unwrap_or("").to_string(),
        resets_at: v.get("resetsAt").and_then(Value::as_str).map(str::to_string),
        will_last_to_reset: v.get("willLastToReset").and_then(Value::as_bool),
    })
}

fn account(v: &Value, active_hint: Option<u32>) -> Option<Account> {
    let number = u32::try_from(v.get("number")?.as_u64()?).ok()?;
    let live = v.get("usage").filter(|u| !u.is_null());
    let (usage, last_known) = match live {
        Some(u) => (Some(u), false),
        None => (v.get("lastGoodUsage").filter(|u| !u.is_null()), true),
    };
    let age_key = if last_known { "lastGoodAgeSeconds" } else { "usageAgeSeconds" };
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Some(Account {
        number,
        email: s("email").unwrap_or_default(),
        active: v.get("active").and_then(Value::as_bool).unwrap_or(active_hint == Some(number)),
        plan: v.pointer("/plan/label").and_then(Value::as_str).unwrap_or("").to_string(),
        five_hour: usage.and_then(|u| u.get("fiveHour")).and_then(window),
        seven_day: usage.and_then(|u| u.get("sevenDay")).and_then(window),
        usage_status: s("usageStatus").unwrap_or_default(),
        usage_age_secs: v.get(age_key).and_then(Value::as_f64),
        last_known: last_known && usage.is_some(),
        usage_error: s("usageError"),
        login_expires_at: s("loginExpiresAt"),
        login_rejected: false,
        subscription: v.pointer("/plan/subscriptionStatus").and_then(Value::as_str).unwrap_or("").to_string(),
        plan_expired: v.pointer("/plan/expired").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// `cswap list --json` (schemaVersion 1). Unknown fields are ignored; a malformed account is skipped.
pub fn parse_list(json: &str) -> Result<AccountList, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("cswap list: invalid JSON: {e}"))?;
    check_schema(&v)?;
    let active = v.get("activeAccountNumber").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    let accounts = v.get("accounts").and_then(Value::as_array).ok_or("cswap list: no `accounts` array")?.iter().filter_map(|a| account(a, active)).collect();
    Ok(AccountList { accounts, active })
}

/// `cswap status --json`: just the active account.
pub fn parse_status(json: &str) -> Result<Option<Account>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("cswap status: invalid JSON: {e}"))?;
    check_schema(&v)?;
    Ok(v.get("active").filter(|a| !a.is_null()).and_then(|a| {
        let n = a.get("number").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
        account(a, n).map(|mut acc| {
            acc.active = true;
            acc
        })
    }))
}

fn check_schema(v: &Value) -> Result<(), String> {
    match v.get("schemaVersion").and_then(Value::as_u64) {
        Some(1) => Ok(()),
        other => Err(format!("unsupported cswap schemaVersion {other:?} (ccx understands 1)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = include_str!("../../../fixtures/cswap/list.json");
    const STATUS: &str = include_str!("../../../fixtures/cswap/status.json");

    #[test]
    fn parses_the_recorded_list() {
        let l = parse_list(LIST).unwrap();
        assert_eq!(l.accounts.len(), 3);
        assert_eq!(l.active, Some(1));
        let a1 = l.get(1).unwrap();
        // Live usage failed (429): numbers come from lastGoodUsage and are flagged.
        assert!(a1.active && a1.last_known && a1.stale());
        assert_eq!(a1.usage_error.as_deref(), Some("http-429"));
        assert_eq!(a1.seven_day.as_ref().unwrap().pct, 94.0);
        assert_eq!(a1.plan, "Pro");
        let a2 = l.get(2).unwrap();
        assert!(!a2.active && !a2.last_known && !a2.stale());
        assert_eq!(a2.five_hour.as_ref().unwrap().countdown, "1h 37m");
        assert_eq!(a2.worst_pct(), Some(55.0));
        // A window with only `pct` (not started) still parses.
        assert_eq!(l.get(3).unwrap().five_hour.as_ref().unwrap().pct, 0.0);
        assert_eq!(l.active_account().unwrap().number, 1);
    }

    #[test]
    fn parses_status() {
        let a = parse_status(STATUS).unwrap().unwrap();
        assert_eq!((a.number, a.active), (1, true));
        assert!(a.stale());
    }

    #[test]
    fn rejects_other_schema_versions_and_garbage() {
        assert!(parse_list(r#"{"schemaVersion":2,"accounts":[]}"#).unwrap_err().contains("schemaVersion"));
        assert!(parse_list("not json").is_err());
        assert!(parse_list(r#"{"schemaVersion":1}"#).is_err());
        // A bad account entry is skipped, not fatal.
        let l = parse_list(r#"{"schemaVersion":1,"accounts":[{"email":"x"},{"number":4,"usageStatus":"ok","usage":{"fiveHour":{"pct":1.0}}}]}"#).unwrap();
        assert_eq!(l.accounts.len(), 1);
        assert_eq!(l.accounts[0].number, 4);
    }

    #[test]
    fn rfc3339_to_epoch() {
        assert_eq!(rfc3339_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(rfc3339_epoch("2026-12-05T06:49:59.757417+00:00"), Some(1_796_453_399));
        assert_eq!(rfc3339_epoch("2026-12-05T08:49:59+02:00"), Some(1_796_453_399));
        assert_eq!(rfc3339_epoch("2024-02-29T12:00:00Z"), Some(1_709_208_000)); // leap day
        for bad in ["", "2026-12-05", "2026-13-05T00:00:00Z", "2026-12-05T00:00:00", "2026-12-05T00:00:00+0000", "xxxx-12-05T00:00:00Z"] {
            assert_eq!(rfc3339_epoch(bad), None, "{bad}");
        }
        let w = parse_list(LIST).unwrap().get(1).unwrap().seven_day.clone().unwrap();
        assert_eq!(w.resets_epoch(), rfc3339_epoch("2026-12-05T13:59:59Z"));
    }

    #[test]
    fn old_usage_is_stale() {
        let mut a = parse_list(LIST).unwrap().accounts.remove(1);
        assert!(!a.stale());
        a.usage_age_secs = Some(STALE_AFTER_SECS + 1.0);
        assert!(a.stale());
    }

    #[test]
    fn a_dead_login_is_told_apart_from_a_token_that_renews_itself() {
        let acc = |status: &str, end: &str| parse_list(&format!(r#"{{"schemaVersion":1,"accounts":[{{"number":1,"usageStatus":"{status}","loginExpiresAt":"{end}"}}]}}"#)).unwrap().accounts.remove(0);
        let now = rfc3339_epoch("2026-12-17T00:00:00Z").unwrap();
        for status in ["relogin_required", "no_credentials"] {
            assert!(acc(status, "2027-01-01T00:00:00Z").login_expired(now), "{status}");
        }
        for status in ["ok", "token_expired", "unavailable", "api_key"] {
            assert!(!acc(status, "2027-01-01T00:00:00Z").login_expired(now), "{status}");
        }
        assert!(acc("ok", "2026-12-16T23:59:59Z").login_expired(now), "past its end date");
        let mut rejected = acc("ok", "2027-01-01T00:00:00Z");
        rejected.login_rejected = true;
        assert!(rejected.login_expired(now));
    }

    #[test]
    fn an_account_is_found_by_number_email_or_a_part_of_one() {
        let l = parse_list(r#"{"schemaVersion":1,"accounts":[{"number":1,"email":"ann@home.test"},{"number":2,"email":"ann@work.test"}]}"#).unwrap();
        for (spec, want) in [("2", 2), ("#1", 1), ("Ann@Work.test", 2), ("work", 2), ("@home", 1)] {
            assert_eq!(l.find(spec), Ok(want), "{spec}");
        }
        for spec in ["3", "ann", "bob", "", "#"] {
            assert!(l.find(spec).is_err(), "{spec:?}");
        }
    }
}
