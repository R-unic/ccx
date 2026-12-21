//! Plan usage limits: turns that failed on one, and the wrap-up the CLI allows past one.

use ccx_proto::{RateLimit, TurnResult};
use std::collections::HashMap;

/// A turn that stopped on a used-up plan window: refused by it, or wrapped up past it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitHit {
    /// Window id as the CLI names it (`five_hour`, `seven_day`, `seven_day_opus`, ...); empty when only the text said so.
    pub kind: String,
    /// Unix seconds when the window resets, when known.
    pub resets_at: Option<u64>,
    /// The CLI's own line, e.g. "You've hit your session limit · resets 3pm (Europe/London)".
    pub message: String,
    /// The turn succeeded, but only as the wrap-up past the limit (see [`Grace`]), so work may be left.
    pub wrapped_up: bool,
}

impl LimitHit {
    /// "5-hour limit", "weekly limit", ... for headings.
    pub fn label(&self) -> String {
        window_label(&self.kind)
    }
}

/// A window named by its length in minutes, as Codex's are when they are neither 5 hours nor a week: "30-day", "2-hour".
fn window_length(kind: &str) -> Option<String> {
    let min: u64 = kind.strip_suffix('m')?.parse().ok()?;
    Some(match min {
        m if m > 0 && m % 1440 == 0 => format!("{}-day", m / 1440),
        m if m > 0 && m % 60 == 0 => format!("{}-hour", m / 60),
        m => format!("{m}-minute"),
    })
}

/// "5-hour", "Weekly", "30-day", ... for a meter.
pub fn window_name(kind: &str) -> String {
    match kind {
        "five_hour" => "5-hour".into(),
        "seven_day" => "Weekly".into(),
        k if k.starts_with("seven_day_") => format!("Weekly {}", title_case(&k["seven_day_".len()..])),
        k => window_length(k).unwrap_or_else(|| title_case(&k.replace('_', " "))),
    }
}

fn window_label(kind: &str) -> String {
    match kind {
        "five_hour" => "5-hour limit".into(),
        "seven_day" => "weekly limit".into(),
        "" => "usage limit".into(),
        k if window_length(k).is_some() => format!("{} limit", window_length(k).unwrap_or_default()),
        k if k.starts_with("seven_day_") => format!("weekly {} limit", title_case(&k["seven_day_".len()..])),
        k => format!("{} limit", k.replace('_', " ")),
    }
}

/// A plan limit is reached but the CLI is still serving requests so Claude can finish or checkpoint its work.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Grace {
    /// The window that ran out (`five_hour`, `seven_day`); empty when the event does not say.
    pub kind: String,
    /// Unix seconds when that window resets, when known.
    pub resets_at: Option<u64>,
    /// Usage credits take over after the wrap-up.
    pub credits: bool,
}

impl Grace {
    /// The wrap-up a `rate_limit_event` reports, if it reports one (CLI 2.1.337 `rateLimitGraceActive`).
    pub fn from_event(r: &RateLimit) -> Option<Grace> {
        if !r.grace {
            return None;
        }
        // The flag names no window: take the used-up one that resets last, else the event's own.
        let spent = r.windows.iter().filter(|w| w.status == "rejected" || w.utilization.is_some_and(|u| u >= 1.0)).max_by_key(|w| w.resets_at);
        let (kind, resets_at) = match spent {
            Some(w) => (w.kind.clone(), w.resets_at),
            None if r.kind == "overage" => (String::new(), None),
            None => (r.kind.clone(), r.resets_at),
        };
        Some(Grace { kind, resets_at, credits: matches!(r.overage_status.as_str(), "allowed" | "allowed_warning") })
    }

    pub fn label(&self) -> String {
        window_label(&self.kind)
    }

    /// The stop a turn that succeeded during this wrap-up amounts to: more work waits for the reset. `None` when usage
    /// credits carry on, or the window has reset since.
    pub(super) fn stop(&self, now: u64) -> Option<LimitHit> {
        if self.credits || self.resets_at.is_some_and(|r| r <= now) {
            return None;
        }
        Some(LimitHit { kind: self.kind.clone(), resets_at: self.resets_at, message: String::new(), wrapped_up: true })
    }

    /// The row left in the conversation where the wrap-up began.
    pub(super) fn notice(&self) -> String {
        let then = if self.credits { "a short included wrap-up, then usage credits" } else { "from here it is working past the limit" };
        format!("You've reached your {}. Claude is wrapping up: {then}.", self.label())
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Did this turn fail because the login no longer works? CLI 2.1.317 and 2.1.351 record "Failed to authenticate: OAuth
/// session expired and could not be refreshed"; Codex names the cause (`codexErrorInfo`).
pub fn auth_failure(r: &TurnResult) -> bool {
    r.is_error && (r.result.as_deref().is_some_and(|t| t.trim_start().starts_with("Failed to authenticate")) || r.error_detail.as_deref().is_some_and(|d| d.contains("api_error_status=401") || d == "unauthorized"))
}

/// Did this turn fail on a usage limit? Verified against CLI 2.1.336: the failure text is the CLI's own
/// "You've hit your <limit> · resets <time>" line (older builds: "… usage limit reached …"), and the stream carries a
/// `rate_limit_event` whose window has status `rejected` and a `resetsAt`.
pub fn limit_failure(r: &TurnResult, rejected: Option<&RateLimit>, windows: &HashMap<String, RateLimit>) -> Option<LimitHit> {
    if !r.is_error {
        return None;
    }
    let text = r.result.clone().unwrap_or_default();
    let lower = text.to_lowercase();
    let says_limit = r.error_detail.as_deref() == Some("usageLimitExceeded") || lower.contains("you've hit your") || lower.contains("usage limit reached") || lower.contains("rate_limit_error");
    if rejected.is_none() && !says_limit {
        return None;
    }
    // The rejected window, else the exhausted one that resets last (the turn can only continue once all have reset).
    let w = rejected.cloned().or_else(|| {
        windows.values().filter(|w| w.status == "rejected" || w.utilization.is_some_and(|u| u >= 1.0)).max_by_key(|w| w.resets_at).cloned()
    });
    // Old builds put the epoch after a bar: "Claude AI usage limit reached|1733432400".
    let from_text = text.rsplit_once('|').and_then(|(_, t)| t.trim().parse::<u64>().ok());
    Some(LimitHit {
        kind: w.as_ref().map(|w| w.kind.clone()).unwrap_or_default(),
        resets_at: w.as_ref().and_then(|w| w.resets_at).or(from_text),
        message: if text.trim().is_empty() { "Usage limit reached.".into() } else { text.split('|').next().unwrap_or("").trim().to_owned() },
        wrapped_up: false,
    })
}
