//! Frame timing for `--stats` (M9.0): how long `render`, `pump` and `pump_parked` take on the UI thread and how often
//! the reader threads wake it. Off unless `--stats` turns it on, so a normal run pays one relaxed load per call.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static WAKES: AtomicU64 = AtomicU64::new(0);

/// What a timed span measures.
#[derive(Clone, Copy)]
pub enum Span {
    Render,
    Pump,
    Parked,
}

#[derive(Default)]
struct Samples {
    render: Vec<u32>,
    pump: Vec<u32>,
    parked: Vec<u32>,
}

thread_local! {
    static SAMPLES: RefCell<Samples> = RefCell::new(Samples::default());
}

/// Start recording (the `--stats` flag).
pub fn enable() {
    ON.store(true, Ordering::Relaxed);
}

/// A wake that reached the UI (not one coalesced into a pending wake).
pub fn wake() {
    if ON.load(Ordering::Relaxed) {
        WAKES.fetch_add(1, Ordering::Relaxed);
    }
}

/// Times a span until dropped. Call on the UI thread.
pub struct Timed(Option<(Span, Instant)>);

pub fn time(span: Span) -> Timed {
    Timed(ON.load(Ordering::Relaxed).then(|| (span, Instant::now())))
}

impl Drop for Timed {
    fn drop(&mut self) {
        let Some((span, t0)) = self.0 else { return };
        let us = u32::try_from(t0.elapsed().as_micros()).unwrap_or(u32::MAX);
        SAMPLES.with(|s| {
            let mut s = s.borrow_mut();
            match span {
                Span::Render => s.render.push(us),
                Span::Pump => s.pump.push(us),
                Span::Parked => s.parked.push(us),
            }
        });
    }
}

/// Count, median and longest of a set of spans, in microseconds.
#[derive(Debug, PartialEq, Eq)]
pub struct Summary {
    pub n: usize,
    pub p50: u32,
    pub max: u32,
}

fn summarize(v: &mut Vec<u32>) -> Summary {
    v.sort_unstable();
    let s = Summary { n: v.len(), p50: v.get(v.len() / 2).copied().unwrap_or(0), max: v.last().copied().unwrap_or(0) };
    v.clear();
    s
}

/// One `--stats` line's worth since the last call: `frames=N render p50/max ms, pump ..., parked ..., wakes/s`.
pub fn take_line(secs: f32) -> String {
    let (r, p, k) = SAMPLES.with(|s| {
        let mut s = s.borrow_mut();
        (summarize(&mut s.render), summarize(&mut s.pump), summarize(&mut s.parked))
    });
    let wakes = WAKES.swap(0, Ordering::Relaxed) as f32 / secs.max(0.001);
    let ms = |us: u32| us as f32 / 1000.0;
    format!(
        "render_ms p50={:.2} max={:.2} pump_ms p50={:.2} max={:.2} parked_ms p50={:.2} max={:.2} wakes/s={:.1}",
        ms(r.p50),
        ms(r.max),
        ms(p.p50),
        ms(p.max),
        ms(k.p50),
        ms(k.max),
        wakes
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_gives_median_and_longest_then_resets() {
        let mut v = vec![900, 100, 500, 300, 700];
        assert_eq!(summarize(&mut v), Summary { n: 5, p50: 500, max: 900 });
        assert!(v.is_empty());
        assert_eq!(summarize(&mut v), Summary { n: 0, p50: 0, max: 0 });
    }

    #[test]
    fn spans_record_only_when_on() {
        drop(time(Span::Pump));
        assert!(SAMPLES.with(|s| s.borrow().pump.is_empty()), "off by default");
        enable();
        drop(time(Span::Pump));
        assert_eq!(SAMPLES.with(|s| s.borrow().pump.len()), 1);
        assert!(take_line(1.0).contains("pump_ms"));
        ON.store(false, Ordering::Relaxed);
    }
}
