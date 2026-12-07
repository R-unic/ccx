//! Finds what blocks the window. After a session is closed, a watcher thread checks for a while that the UI thread
//! still answers and logs the last step it reached when it does not. It costs nothing the rest of the time.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long one arming lasts.
const WATCH: Duration = Duration::from_secs(20);
const BEAT_EVERY: Duration = Duration::from_millis(100);
/// A silence this long is a freeze the user can see.
const STALL_MS: u64 = 700;

static STEP: Mutex<&'static str> = Mutex::new("-");
static BEAT_MS: AtomicU64 = AtomicU64::new(0);
static UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// What the UI thread is about to do.
pub fn step(name: &'static str) {
    if RUNNING.load(Ordering::Relaxed) {
        if let Ok(mut s) = STEP.lock() {
            *s = name;
        }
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
    fn only_a_long_silence_is_a_stall() {
        assert!(!is_stall(1_000, 900));
        assert!(!is_stall(900, 1_000), "a beat after the clock was read");
        assert!(is_stall(1_000 + STALL_MS, 1_000));
    }
}
