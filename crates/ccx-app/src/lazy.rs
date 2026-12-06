//! Stale-while-revalidate for disk work that a frame must never wait on.
//!
//! `get` returns the last finished value at once (or `None` the first time) and, when the value is older than `ttl` or
//! was made for a different key, runs `make` on a worker thread. The window is woken only when the new value differs.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A value that is cheap to clone and has no `PartialEq`: two are equal only when they are the same allocation, so
/// every recompute counts as a change.
pub struct Shared<T>(pub Arc<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T> PartialEq for Shared<T> {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}

struct Inner<K, T> {
    done: Option<(K, T, Instant)>,
    /// Something changed on disk: the value is still returned, but the next `get` recomputes it.
    dirty: bool,
    running: bool,
    /// Bumped by `forget`: a job started before it is dropped when it finishes.
    gen: u64,
}

pub struct Lazy<K, T> {
    inner: Arc<Mutex<Inner<K, T>>>,
}

impl<K, T> Default for Lazy<K, T> {
    fn default() -> Self {
        Lazy { inner: Arc::new(Mutex::new(Inner { done: None, dirty: false, running: false, gen: 0 })) }
    }
}

impl<K: Clone + PartialEq + Send + 'static, T: Clone + PartialEq + Send + 'static> Lazy<K, T> {
    /// The last value, without starting any work.
    pub fn peek(&self) -> Option<T> {
        self.inner.lock().ok()?.done.as_ref().map(|d| d.1.clone())
    }

    /// The last value now; starts `make` in the background when it is missing, stale or made for another key.
    pub fn get(&self, key: &K, ttl: Duration, wake: impl Fn() + Send + 'static, make: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let Ok(mut g) = self.inner.lock() else { return None };
        let out = g.done.as_ref().map(|d| d.1.clone());
        let fresh = !g.dirty && g.done.as_ref().is_some_and(|(k, _, at)| k == key && at.elapsed() < ttl);
        if fresh || g.running {
            return out;
        }
        g.running = true;
        let gen = g.gen;
        drop(g);
        let (inner, key) = (self.inner.clone(), key.clone());
        std::thread::spawn(move || {
            let made = catch_unwind(AssertUnwindSafe(make));
            let Ok(mut g) = inner.lock() else { return };
            g.running = false;
            let Ok(v) = made else { return };
            if g.gen != gen {
                drop(g);
                wake(); // the next frame starts the recompute
                return;
            }
            g.dirty = false;
            let changed = g.done.as_ref().is_none_or(|(k, old, _)| *k != key || *old != v);
            g.done = Some((key, v, Instant::now()));
            drop(g);
            if changed {
                wake();
            }
        });
        out
    }

    /// Keep showing the value but recompute it on the next `get`, ignoring any job in flight.
    pub fn invalidate(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.dirty = true;
            g.gen += 1;
        }
    }

    /// Drop the value and ignore any job in flight (something on disk just changed under it).
    pub fn forget(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.done = None;
            g.gen += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_get_is_empty_then_filled_without_blocking() {
        let l: Lazy<u8, u32> = Lazy::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let t0 = Instant::now();
        let first = l.get(&1, Duration::from_secs(60), move || tx.send(()).unwrap(), || {
            std::thread::sleep(Duration::from_millis(150));
            7
        });
        assert_eq!(first, None);
        assert!(t0.elapsed() < Duration::from_millis(100), "get must not wait for the work");
        rx.recv_timeout(Duration::from_secs(5)).expect("woken when the value arrived");
        assert_eq!(l.peek(), Some(7));
        assert_eq!(l.get(&1, Duration::from_secs(60), || {}, || 9), Some(7), "fresh: no rerun");
    }

    #[test]
    fn forget_discards_a_job_in_flight() {
        let l: Lazy<u8, u32> = Lazy::default();
        l.get(&1, Duration::ZERO, || {}, || {
            std::thread::sleep(Duration::from_millis(100));
            1
        });
        l.forget();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(l.peek(), None);
    }
}
