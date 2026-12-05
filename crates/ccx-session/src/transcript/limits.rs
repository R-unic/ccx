//! Turns that failed on a plan usage limit.

use ccx_proto::{RateLimit, TurnResult};
use std::collections::HashMap;

/// A turn that failed because a plan usage window ran out.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitHit {
    /// Window id as the CLI names it (`five_hour`, `seven_day`, `seven_day_opus`, ...); empty when only the text said so.
    pub kind: String,
    /// Unix seconds when the window resets, when known.
    pub resets_at: Option<u64>,
    /// The CLI's own line, e.g. "You've hit your session limit · resets 3pm (Europe/London)".
    pub message: String,
}

impl LimitHit {
    /// "5-hour limit", "weekly limit", ... for headings.
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "five_hour" => "5-hour limit".into(),
            "seven_day" => "weekly limit".into(),
            "" => "usage limit".into(),
            k if k.starts_with("seven_day_") => format!("weekly {} limit", title_case(&k["seven_day_".len()..])),
            k => format!("{} limit", k.replace('_', " ")),
        }
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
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
    let says_limit = lower.contains("you've hit your") || lower.contains("usage limit reached") || lower.contains("rate_limit_error");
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
    })
}
