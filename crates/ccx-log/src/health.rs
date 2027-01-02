//! What ccx measures about itself for the self-audit: one JSON line per event in `health.jsonl` beside the log. Local
//! only, never sent. Nothing is written until the app calls [`allow`], so tests, `--mock` runs and hook processes
//! leave no records.
//!
//! A row is `{"t":<unix ms>,"k":<kind>,"n":<name>,"v":<number>}`; each kind below says what its name and number are.
//! Only rare events are recorded (a freeze, a wasted process), so a normal turn writes nothing.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// The records' file name in the log folder; the older half is the same with `.1` after it.
pub const FILE: &str = "health.jsonl";
const ROTATE_AT: u64 = 512 * 1024;
const NAME_CHARS: usize = 200;

/// The window did not draw: name = what the UI thread was doing, value = milliseconds.
pub const STALL: &str = "stall";
/// A `claude` or `codex` process ended before any message reached it: name = agent, value = milliseconds it lived.
pub const UNUSED_PROCESS: &str = "unused_process";
/// The agent sent a kind of message ccx does not read (once a run per kind): name = `agent:kind`, value = 1.
pub const UNKNOWN_MESSAGE: &str = "unknown_message";
/// ccx showed the user an error: name = its text, value = 1.
pub const ERROR_SHOWN: &str = "error_shown";
/// A start of ccx drew its first frame: name empty, value = milliseconds since the process started.
pub const STARTUP: &str = "startup";

static ALLOWED: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(true);
static WRITING: Mutex<()> = Mutex::new(());

/// This process is the app itself, on real sessions: it may record.
pub fn allow() {
    ALLOWED.store(true, Ordering::Relaxed);
}

/// The user's switch (the `self_audit` setting).
pub fn set_enabled(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// Append one event. A no-op unless allowed and on; a failed write is dropped, since nothing here may disturb the app.
pub fn record(kind: &str, name: &str, value: u64) {
    if !ALLOWED.load(Ordering::Relaxed) || !ON.load(Ordering::Relaxed) {
        return;
    }
    let Some(dir) = crate::default_dir() else { return };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let _ = append(&dir, &line(now, kind, name, value));
}

fn append(dir: &Path, line: &str) -> std::io::Result<()> {
    let path = dir.join(FILE);
    if fs::metadata(&path).is_ok_and(|m| m.len() >= ROTATE_AT) {
        let _ = fs::rename(&path, dir.join(format!("{FILE}.1")));
    }
    fs::create_dir_all(dir)?;
    OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
}

fn line(t: u64, kind: &str, name: &str, value: u64) -> String {
    let mut n = String::new();
    for c in name.chars().take(NAME_CHARS) {
        match c {
            '"' => n.push_str("\\\""),
            '\\' => n.push_str("\\\\"),
            c if c.is_control() => n.push(' '),
            c => n.push(c),
        }
    }
    format!("{{\"t\":{t},\"k\":\"{kind}\",\"n\":\"{n}\",\"v\":{value}}}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_one_line_of_json_whatever_the_name_holds() {
        assert_eq!(line(5, STALL, "pump: queues", 812), "{\"t\":5,\"k\":\"stall\",\"n\":\"pump: queues\",\"v\":812}\n");
        assert_eq!(line(5, ERROR_SHOWN, "a \"b\"\nc:\\d\t", 1), "{\"t\":5,\"k\":\"error_shown\",\"n\":\"a \\\"b\\\" c:\\\\d \",\"v\":1}\n");
        assert_eq!(line(0, STALL, &"é".repeat(500), 0).matches('é').count(), NAME_CHARS);
    }

    #[test]
    fn a_full_file_is_set_aside_once() {
        let dir = std::env::temp_dir().join(format!("ccx-health-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FILE), vec![b'x'; ROTATE_AT as usize]).unwrap();
        append(&dir, "new\n").unwrap();
        assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), "new\n");
        assert_eq!(fs::metadata(dir.join(format!("{FILE}.1"))).unwrap().len(), ROTATE_AT);
        fs::remove_dir_all(&dir).unwrap();
    }
}
