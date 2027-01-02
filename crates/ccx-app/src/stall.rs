//! Finds what blocks the window. Each named step of the UI thread is timed, and a slow one is recorded for the
//! self-audit. After a session is closed, a watcher thread also checks for a while that the UI thread still answers and
//! logs the last step it reached when it does not, which covers layout and paint; it costs nothing the rest of the time.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long one arming lasts.
const WATCH: Duration = Duration::from_secs(20);
const BEAT_EVERY: Duration = Duration::from_millis(100);
/// A silence this long is a freeze the user can see.
const STALL_MS: u64 = 700;
/// A single step this long is a hitch worth recording.
const SLOW: Duration = Duration::from_millis(250);

thread_local! {
    /// The step this thread is in, and since when.
    static CURRENT: Cell<Option<(&'static str, Instant)>> = const { Cell::new(None) };
}

static STEP: Mutex<&'static str> = Mutex::new("-");
static BEAT_MS: AtomicU64 = AtomicU64::new(0);
static UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// After these the thread waits for the next event, so the time up to the next step is not work.
fn is_idle(name: &str) -> bool {
    matches!(name, "-" | "after pump" | "after draw" | "close: handled")
}

/// What the UI thread is about to do.
pub fn step(name: &'static str) {
    if let Some((slow, took)) = lap(name, Instant::now()) {
        ccx_log::health::record(ccx_log::health::STALL, slow, took.as_millis() as u64);
    }
    if RUNNING.load(Ordering::Relaxed) {
        if let Ok(mut s) = STEP.lock() {
            *s = name;
        }
    }
}

/// Start timing `name` at `now`; the step that ends here, when it was a slow one.
fn lap(name: &'static str, now: Instant) -> Option<(&'static str, Duration)> {
    let last = CURRENT.replace((!is_idle(name)).then_some((name, now)));
    last.map(|(step, since)| (step, now.saturating_duration_since(since))).filter(|(_, took)| *took >= SLOW)
}

/// A step that ends when this is dropped.
pub struct Work;

pub fn work(name: &'static str) -> Work {
    step(name);
    Work
}

impl Drop for Work {
    fn drop(&mut self) {
        step("after draw");
    }
}

/// The UI thread is alive.
fn beat() {
    BEAT_MS.store(now_ms(), Ordering::Relaxed);
}

/// Watch for the next [`WATCH`]. `ticker` must start a UI-thread loop that calls the given function every
/// [`BEAT_EVERY`] until it returns `false`; it is only called when no watch is running yet.
pub fn arm(ticker: impl FnOnce(fn() -> Option<Duration>)) {
    UNTIL_MS.store(now_ms() + WATCH.as_millis() as u64, Ordering::SeqCst);
    beat();
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let watcher = std::thread::Builder::new().name("ccx-stall".into()).spawn(|| {
        let mut stalled: Option<u64> = None;
        loop {
            std::thread::sleep(BEAT_EVERY);
            let (now, last) = (now_ms(), BEAT_MS.load(Ordering::Relaxed));
            match stalled {
                None if is_stall(now, last) => {
                    stalled = Some(last);
                    let step = STEP.lock().map_or("?", |s| *s);
                    ccx_log::warn!("UI thread stalled; last step: {step}");
                }
                Some(since) if !is_stall(now, last) => {
                    stalled = None;
                    ccx_log::warn!("UI thread back after {} ms", last.saturating_sub(since));
                    // A freeze inside a named step was recorded by `step`; one between them is gpui's own work.
                    if STEP.lock().is_ok_and(|s| is_idle(&s)) {
                        ccx_log::health::record(ccx_log::health::STALL, "layout or paint", last.saturating_sub(since));
                    }
                }
                None if now >= UNTIL_MS.load(Ordering::SeqCst) => break,
                _ => {}
            }
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
    if watcher.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
        return;
    }
    ticker(|| {
        beat();
        RUNNING.load(Ordering::SeqCst).then_some(BEAT_EVERY)
    });
}

fn is_stall(now: u64, last_beat: u64) -> bool {
    now.saturating_sub(last_beat) >= STALL_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_step_is_told_when_the_next_one_starts_and_waiting_is_not_work() {
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        assert_eq!(lap("pump: queues", at(0)), None);
        assert_eq!(lap("pump: workflows", at(10)), None, "a quick step");
        assert_eq!(lap("after pump", at(900)), Some(("pump: workflows", Duration::from_millis(890))));
        assert_eq!(lap("draw", at(60_000)), None, "a minute between frames");
        assert_eq!(lap("pump: accounts", at(60_300)), Some(("draw", Duration::from_millis(300))));
        lap("after pump", at(60_300));
    }

    #[test]
    fn only_a_long_silence_is_a_stall() {
        assert!(!is_stall(1_000, 900));
        assert!(!is_stall(900, 1_000), "a beat after the clock was read");
        assert!(is_stall(1_000 + STALL_MS, 1_000));
    }
}
