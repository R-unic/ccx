//! Minimal UTC date maths (no date crate): ISO-8601 timestamps and `YYYY-MM-DD` to epoch seconds and back.

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `2026-12-05` or `2026-12-05T06:48:13.586Z` (a `+hh:mm` or `-hh:mm` offset is ignored) to epoch seconds. `None` for
/// anything out of range: the text may be typed into the search box.
pub fn parse_ts(s: &str) -> Option<i64> {
    let s = s.trim();
    let (date, time) = s.split_once('T').unwrap_or((s, ""));
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    if !(0..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut secs = 0;
    if !time.is_empty() {
        let t = time.split(['Z', '+', '-']).next().unwrap_or("");
        let mut p = t.split(':');
        let h: u8 = p.next()?.parse().ok().filter(|h| *h < 24)?;
        let mi: u8 = p.next().unwrap_or("0").parse().ok().filter(|m| *m < 60)?;
        // 60 is a leap second.
        let sec: f64 = p.next().unwrap_or("0").parse().ok().filter(|s| (0.0..61.0).contains(s))?;
        secs = i64::from(h) * 3600 + i64::from(mi) * 60 + sec as i64;
    }
    Some(days_from_civil(y, m, day) * 86_400 + secs)
}

/// Epoch seconds to `YYYY-MM-DD` (UTC).
pub fn day_string(ts: i64) -> String {
    let (y, m, d) = civil_from_days(ts.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}
