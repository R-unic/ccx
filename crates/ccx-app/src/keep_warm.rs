//! X9.3: the break-even decision for keeping the prompt cache warm (`docs/design/features.md`).
//!
//! A pure function plus the cost guard. This module only decides and explains; it sends nothing. Sending a keep-alive
//! needs a mechanism that adds no turn to the conversation, which has not been verified (it needs a real, token-spending
//! trial with the owner's go-ahead), so the app shows this as advice and never pings on its own.

use std::time::Duration;

/// Cold resume cost over one warm read, in input-token price units: a 1 h cache write is 2x the base input price and a
/// cache read is 0.1x, so a cold resume costs about 20 warm reads. Shown as an estimate.
pub const PRICE_RATIO: f64 = 20.0;
/// Start offering a ping this long before the cache expires.
pub const LEAD: Duration = Duration::from_secs(5 * 60);
/// Below this the context is cheap to re-read and a ping is not worth it.
pub const MIN_TOKENS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq)]
pub enum Advice {
    /// Nothing to do: the cache is warm for a while yet, or the context is small.
    Wait,
    /// Ping now: it costs `ping` units, a cold resume would cost `cold`. `left` is the time before the cache expires.
    KeepWarm { ping: f64, cold: f64, left: Duration },
    /// Already expired: the next message pays `cold` units whatever happens.
    Cold { cold: f64 },
}

/// `ping` is one warm read of the whole context (0.1 x tokens); `cold` is `ping x price_ratio`.
pub fn advise(context_tokens: u64, ttl: Duration, idle: Duration, price_ratio: f64) -> Advice {
    if context_tokens < MIN_TOKENS {
        return Advice::Wait;
    }
    let ping = context_tokens as f64 * 0.1;
    let cold = ping * price_ratio;
    if idle >= ttl {
        return Advice::Cold { cold };
    }
    let left = ttl - idle;
    // One ping is worth it only when it is cheaper than the cold resume it may prevent.
    if left <= LEAD && ping < cold { Advice::KeepWarm { ping, cold, left } } else { Advice::Wait }
}

/// One line of maths for the UI, in thousands of token-price units.
pub fn explain(a: &Advice) -> Option<String> {
    let k = |x: f64| format!("{:.0}K", x / 1000.0);
    match a {
        Advice::Wait => None,
        Advice::KeepWarm { ping, cold, left } => Some(format!("Cache expires in about {} min. Keeping it warm costs about {} per ping; a cold resume costs about {} (estimates, in input-token units).", left.as_secs().div_ceil(60), k(*ping), k(*cold))),
        Advice::Cold { cold } => Some(format!("Cache expired: the next message costs about {} (estimate, in input-token units).", k(*cold))),
    }
}

/// Limits that stop pings: per session, per day, an away user and a nearly spent 5-hour window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Guard {
    pub per_session: u32,
    pub per_day: u32,
    /// Idle longer than this means the user is away: stop.
    pub away_after: Duration,
    /// Stop when the 5-hour window is at or above this percent.
    pub window_pct: f64,
}

impl Default for Guard {
    fn default() -> Self {
        Guard { per_session: 3, per_day: 10, away_after: Duration::from_secs(4 * 3600), window_pct: 80.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    SessionCap,
    DayCap,
    Away,
    Window,
}

impl Guard {
    /// `None` = a ping is allowed.
    pub fn check(&self, sent_session: u32, sent_today: u32, idle: Duration, window_pct: Option<f64>) -> Option<Block> {
        if sent_session >= self.per_session {
            Some(Block::SessionCap)
        } else if sent_today >= self.per_day {
            Some(Block::DayCap)
        } else if idle >= self.away_after {
            Some(Block::Away)
        } else if window_pct.is_some_and(|p| p >= self.window_pct) {
            Some(Block::Window)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TTL: Duration = Duration::from_secs(3600);
    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn break_even_boundaries() {
        assert_eq!(advise(MIN_TOKENS - 1, TTL, TTL - MIN, PRICE_RATIO), Advice::Wait);
        assert_eq!(advise(200_000, TTL, MIN * 10, PRICE_RATIO), Advice::Wait);
        assert_eq!(advise(200_000, TTL, TTL - LEAD - Duration::from_secs(1), PRICE_RATIO), Advice::Wait);
        assert!(matches!(advise(200_000, TTL, TTL - LEAD, PRICE_RATIO), Advice::KeepWarm { .. }));
        assert!(matches!(advise(200_000, TTL, TTL - Duration::from_secs(1), PRICE_RATIO), Advice::KeepWarm { .. }));
        assert_eq!(advise(200_000, TTL, TTL, PRICE_RATIO), Advice::Cold { cold: 400_000.0 });
        // A ping dearer than the cold resume is never offered.
        assert_eq!(advise(200_000, TTL, TTL - MIN, 1.0), Advice::Wait);
    }

    #[test]
    fn explanation_shows_the_maths() {
        let a = advise(200_000, TTL, TTL - MIN * 2, PRICE_RATIO);
        let s = explain(&a).unwrap();
        assert!(s.contains("2 min") && s.contains("20K per ping") && s.contains("400K"));
        assert!(explain(&Advice::Wait).is_none());
    }

    #[test]
    fn guard_stops_at_each_limit() {
        let g = Guard::default();
        let ok = Duration::from_secs(3500);
        assert_eq!(g.check(0, 0, ok, Some(10.0)), None);
        assert_eq!(g.check(3, 0, ok, None), Some(Block::SessionCap));
        assert_eq!(g.check(2, 10, ok, None), Some(Block::DayCap));
        assert_eq!(g.check(0, 0, g.away_after, None), Some(Block::Away));
        assert_eq!(g.check(0, 0, ok, Some(80.0)), Some(Block::Window));
        assert_eq!(g.check(0, 0, ok, None), None);
    }
}
