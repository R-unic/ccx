//! Tiny dependency-free file logger.
//!
//! * File: `%APPDATA%\ccx\logs\ccx.log` (rotated to `ccx.log.1` at 2 MB). Override the directory with `CCX_LOG_DIR`.
//! * Level: `CCX_LOG=error|warn|info|debug|trace` (default `info`). `CCX_LOG=debug,ccx_session=trace` sets per-target levels.
//! * `CCX_LOG_STDERR=1` also echoes to stderr.
//! * Never log secrets: callers pass paths, ids, counts and exit codes only (hard rule 2: no tokens, no credential files).
//!
//! Lines look like `2026-12-05T09:41:02.123Z INFO  ccx_session: spawn pid=123 cwd=...`.

pub mod health;

use std::fmt::Arguments;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 1,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    fn parse(s: &str) -> Option<Level> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "error" => Level::Error,
            "warn" | "warning" => Level::Warn,
            "info" => Level::Info,
            "debug" => Level::Debug,
            "trace" => Level::Trace,
            _ => return None,
        })
    }
    fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN ",
            Level::Info => "INFO ",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        }
    }
}

const ROTATE_AT: u64 = 2 * 1024 * 1024;

struct Logger {
    default: Level,
    targets: Vec<(String, Level)>,
    stderr: bool,
    path: Option<PathBuf>,
    file: Mutex<Option<(File, u64)>>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// `"info"`, `"debug,ccx_session=trace"`. Unknown pieces are ignored.
fn parse_spec(spec: &str) -> (Level, Vec<(String, Level)>) {
    let (mut default, mut targets) = (Level::Info, vec![]);
    for part in spec.split(',').filter(|p| !p.trim().is_empty()) {
        match part.split_once('=') {
            Some((t, l)) => {
                if let Some(l) = Level::parse(l) {
                    targets.push((t.trim().to_string(), l));
                }
            }
            None => {
                if let Some(l) = Level::parse(part) {
                    default = l;
                }
            }
        }
    }
    (default, targets)
}

pub fn default_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CCX_LOG_DIR") {
        return Some(d.into());
    }
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("ccx").join("logs"))
}

/// Idempotent. Call once at startup; logging before `init` is dropped silently (so library tests stay quiet).
/// Returns the log file path when a file could be opened.
pub fn init() -> Option<PathBuf> {
    let (default, targets) = parse_spec(&std::env::var("CCX_LOG").unwrap_or_default());
    let stderr = std::env::var_os("CCX_LOG_STDERR").is_some();
    let path = default_dir().map(|d| d.join("ccx.log"));
    let logger = LOGGER.get_or_init(|| {
        let file = path.as_ref().and_then(|p| open(p));
        Logger { default, targets, stderr, path: path.clone(), file: Mutex::new(file) }
    });
    logger.path.clone()
}

fn open(p: &PathBuf) -> Option<(File, u64)> {
    fs::create_dir_all(p.parent()?).ok()?;
    if fs::metadata(p).map(|m| m.len() >= ROTATE_AT).unwrap_or(false) {
        let _ = fs::rename(p, p.with_extension("log.1"));
    }
    let f = OpenOptions::new().create(true).append(true).open(p).ok()?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    Some((f, len))
}

fn enabled_for(l: &Logger, level: Level, target: &str) -> bool {
    let want = l.targets.iter().filter(|(t, _)| target == t || target.starts_with(&format!("{t}::"))).map(|(_, lv)| *lv).last().unwrap_or(l.default);
    level <= want
}

pub fn enabled(level: Level, target: &str) -> bool {
    LOGGER.get().is_some_and(|l| enabled_for(l, level, target))
}

#[doc(hidden)]
pub fn write(level: Level, target: &str, args: Arguments) {
    let Some(l) = LOGGER.get() else { return };
    if !enabled_for(l, level, target) {
        return;
    }
    let thread = std::thread::current();
    let line = format!("{} {} {} [{}]: {}\n", timestamp(SystemTime::now()), level.tag(), target, thread.name().unwrap_or("?"), args);
    if l.stderr {
        eprint!("{line}");
    }
    let mut g = l.file.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some((f, len)), Some(p)) = (g.as_mut(), l.path.as_ref()) {
        if *len >= ROTATE_AT {
            let _ = f.flush();
            let _ = fs::rename(p, p.with_extension("log.1"));
            if let Some(n) = open(p) {
                *g = Some(n);
            }
        }
        if let Some((f, len)) = g.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                *len += line.len() as u64;
            }
        }
    }
}

/// `2026-12-05T09:41:02.123Z` (UTC), no external time crate.
pub fn timestamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (secs, ms) = (d.as_secs() as i64, d.subsec_millis());
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{ms:03}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

static TWELVE_HOUR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Show local times as `9:41 PM` (true) or `21:41` (false, the default).
pub fn set_twelve_hour(on: bool) {
    TWELVE_HOUR.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// `hour:minute` of a day as `21:41`, or `9:41 PM` when `twelve` is set.
pub fn format_hm(hour: i64, min: i64, twelve: bool) -> String {
    if !twelve {
        return format!("{hour:02}:{min:02}");
    }
    let h = match hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h}:{min:02} {}", if hour < 12 { "AM" } else { "PM" })
}

/// The local calendar day of `t`, counted from 1970-01-01.
pub fn local_day(t: SystemTime) -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    let off = *OFFSET.get_or_init(local_offset_secs);
    (t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64 + off).div_euclid(86_400)
}

/// `09:41` (or `9:41 AM`, see [`set_twelve_hour`]) in the machine's local time (offset sampled once at first use;
/// DST changes mid-run are ignored).
pub fn local_hm(t: SystemTime) -> String {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    let off = *OFFSET.get_or_init(local_offset_secs);
    let secs = t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64 + off;
    let rem = secs.rem_euclid(86_400);
    format_hm(rem / 3600, rem % 3600 / 60, TWELVE_HOUR.load(std::sync::atomic::Ordering::Relaxed))
}

/// A future moment as a local wall-clock label relative to `now`: `15:00` today, `tomorrow 09:00`, `Thu 15:00`
/// within the week, else `Dec 12, 15:00`.
pub fn local_when(t: SystemTime, now: SystemTime) -> String {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    let off = *OFFSET.get_or_init(local_offset_secs);
    let local = |t: SystemTime| t.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64 + off;
    let (s, n) = (local(t), local(now));
    let (day, today) = (s.div_euclid(86_400), n.div_euclid(86_400));
    let hm = local_hm(t);
    match day - today {
        d if d <= 0 => hm,
        1 => format!("tomorrow {hm}"),
        2..=6 => {
            // 1970-01-01 was a Thursday.
            const DOW: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
            format!("{} {hm}", DOW[day.rem_euclid(7) as usize])
        }
        _ => format!("{}, {hm}", month_day(day)),
    }
}

/// When a message was written, relative to `now`: `15:00` today, `Yesterday 15:00`, else `Dec 12, 15:00`.
pub fn local_past(t: SystemTime, now: SystemTime) -> String {
    let (day, hm) = (local_day(t), local_hm(t));
    match local_day(now) - day {
        d if d <= 0 => hm,
        1 => format!("Yesterday {hm}"),
        _ => format!("{}, {hm}", month_day(day)),
    }
}

/// `Dec 12` for a day number since 1970-01-01.
fn month_day(day: i64) -> String {
    let doe = (day + 719_468).rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dom = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {dom}", MON[(month - 1) as usize])
}

#[cfg(windows)]
fn local_offset_secs() -> i64 {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeW {
        year: u16,
        month: u16,
        dow: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(st: *mut SystemTimeW);
    }
    let mut st = SystemTimeW::default();
    // SAFETY: `st` is a valid, correctly laid out SYSTEMTIME for the call to fill.
    unsafe { GetLocalTime(&mut st) };
    let local = i64::from(st.hour) * 3600 + i64::from(st.minute) * 60 + i64::from(st.second);
    let utc = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64 % 86_400;
    // Fold into (-12h, +14h].
    let mut d = (local - utc).rem_euclid(86_400);
    if d > 14 * 3600 {
        d -= 86_400;
    }
    d
}

#[cfg(not(windows))]
fn local_offset_secs() -> i64 {
    0
}

/// Shortens `s` to at most `n` chars for logging (never logs whole protocol lines).
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…(+{} chars)", s.chars().take(n).collect::<String>(), s.chars().count() - n)
    }
}

#[macro_export]
macro_rules! log_at {
    ($lvl:expr, $($arg:tt)+) => {
        if $crate::enabled($lvl, module_path!()) {
            $crate::write($lvl, module_path!(), format_args!($($arg)+));
        }
    };
}
#[macro_export]
macro_rules! error { ($($arg:tt)+) => { $crate::log_at!($crate::Level::Error, $($arg)+) }; }
#[macro_export]
macro_rules! warn { ($($arg:tt)+) => { $crate::log_at!($crate::Level::Warn, $($arg)+) }; }
#[macro_export]
macro_rules! info { ($($arg:tt)+) => { $crate::log_at!($crate::Level::Info, $($arg)+) }; }
#[macro_export]
macro_rules! debug { ($($arg:tt)+) => { $crate::log_at!($crate::Level::Debug, $($arg)+) }; }
#[macro_export]
macro_rules! trace { ($($arg:tt)+) => { $crate::log_at!($crate::Level::Trace, $($arg)+) }; }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_parsing() {
        let (d, t) = parse_spec("debug,ccx_session=trace,bogus,x=nope");
        assert_eq!(d, Level::Debug);
        assert_eq!(t, vec![("ccx_session".to_string(), Level::Trace)]);
        assert_eq!(parse_spec("").0, Level::Info);
    }

    #[test]
    fn past_moments_carry_a_date_once_they_are_not_today() {
        let at = |days: u64| UNIX_EPOCH + std::time::Duration::from_secs(20_000 * 86_400 + days * 86_400 + 43_200);
        assert_eq!(local_past(at(3), at(3)), local_hm(at(3)));
        assert_eq!(local_past(at(2), at(3)), format!("Yesterday {}", local_hm(at(2))));
        assert_eq!(local_past(at(0), at(3)), format!("{}, {}", month_day(local_day(at(0))), local_hm(at(0))));
        assert_eq!((month_day(0), month_day(20_000)), ("Jan 1".into(), "Oct 4".into()));
    }

    #[test]
    fn hm_formats_24_and_12_hour() {
        assert_eq!(format_hm(0, 5, false), "00:05");
        assert_eq!(format_hm(21, 41, false), "21:41");
        assert_eq!(format_hm(0, 5, true), "12:05 AM");
        assert_eq!(format_hm(9, 41, true), "9:41 AM");
        assert_eq!(format_hm(12, 0, true), "12:00 PM");
        assert_eq!(format_hm(21, 41, true), "9:41 PM");
    }

    #[test]
    fn timestamp_known_values() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 2026-12-05T07:02:12Z
        assert_eq!(timestamp(UNIX_EPOCH + std::time::Duration::from_millis(1_796_454_132_123)), "2026-12-05T07:02:12.123Z");
        // leap day
        assert_eq!(timestamp(UNIX_EPOCH + std::time::Duration::from_secs(951_782_400)), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn clip_is_char_safe() {
        assert_eq!(clip("héllo", 10), "héllo");
        assert!(clip("héllo wörld", 3).starts_with("hél…"));
    }

    #[test]
    fn target_levels() {
        let l = Logger { default: Level::Info, targets: vec![("a".into(), Level::Trace)], stderr: false, path: None, file: Mutex::new(None) };
        assert!(enabled_for(&l, Level::Trace, "a::b"));
        assert!(!enabled_for(&l, Level::Debug, "other"));
        assert!(enabled_for(&l, Level::Info, "other"));
    }
}
