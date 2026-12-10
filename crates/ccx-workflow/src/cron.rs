//! Five-field cron (`minute hour day-of-month month day-of-week`, local time) for workflow schedules.
//!
//! Pure and clock-free: the caller passes "local seconds" (Unix seconds shifted by the local UTC offset) and gets the
//! next matching minute back, so the app arms **one** timer to the next run instead of polling. Supports `*`, lists
//! (`1,15`), ranges (`1-5`) and steps (`*/10`, `0-30/5`). Like classic cron, when both day-of-month and day-of-week
//! are restricted a day matches if *either* does. Day-of-week is 0-6 (Sunday = 0; 7 also means Sunday).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minute: u64,
    hour: u32,
    dom: u32,
    month: u16,
    dow: u8,
    dom_any: bool,
    dow_any: bool,
}

/// Broken-down local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tm {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    /// 0 = Sunday.
    pub weekday: u32,
}

fn field(text: &str, lo: u32, hi: u32, what: &str) -> Result<(u64, bool), String> {
    let mut bits = 0u64;
    let mut any = false;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|s| *s > 0).ok_or_else(|| format!("bad step in {what}: `{part}`"))?),
            None => (part, 1),
        };
        let (a, b) = if range == "*" {
            if step == 1 {
                any = true;
            }
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (num(a, lo, hi, what)?, num(b, lo, hi, what)?)
        } else {
            let n = num(range, lo, hi, what)?;
            // `5/10` means "from 5 every 10"; a plain `5` is just 5.
            (n, if part.contains('/') { hi } else { n })
        };
        if a > b {
            return Err(format!("empty range in {what}: `{part}`"));
        }
        let mut next = Some(a);
        while let Some(v) = next.filter(|v| *v <= b) {
            bits |= 1 << v;
            next = v.checked_add(step);
        }
    }
    Ok((bits, any))
}

fn num(s: &str, lo: u32, hi: u32, what: &str) -> Result<u32, String> {
    let n: u32 = s.parse().map_err(|_| format!("`{s}` is not a number in {what}"))?;
    if n < lo || n > hi {
        return Err(format!("{n} is outside {lo}-{hi} in {what}"));
    }
    Ok(n)
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Cron, String> {
        let f: Vec<&str> = expr.split_whitespace().collect();
        if f.len() != 5 {
            return Err(format!("a schedule needs five fields (minute hour day month weekday), found {}", f.len()));
        }
        let (minute, _) = field(f[0], 0, 59, "minute")?;
        let (hour, _) = field(f[1], 0, 23, "hour")?;
        let (dom, dom_any) = field(f[2], 1, 31, "day of month")?;
        let (month, _) = field(f[3], 1, 12, "month")?;
        let (mut dow, dow_any) = field(f[4], 0, 7, "weekday")?;
        if dow & (1 << 7) != 0 {
            dow |= 1;
        }
        Ok(Cron { minute, hour: hour as u32, dom: dom as u32, month: month as u16, dow: (dow & 0x7f) as u8, dom_any, dow_any })
    }

    pub fn matches(&self, t: &Tm) -> bool {
        if self.minute & (1 << t.minute) == 0 || self.hour & (1 << t.hour) == 0 || self.month & (1 << t.month) == 0 {
            return false;
        }
        let dom = self.dom & (1 << t.day) != 0;
        let dow = self.dow & (1 << t.weekday) != 0;
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            (false, false) => dom || dow,
        }
    }

    /// The first matching minute strictly after `local_secs`, as local seconds (a multiple of 60). Looks nine years
    /// ahead (`0 0 29 2 *` can wait eight, across a year such as 2100), so `None` means it can never fire.
    pub fn next_after(&self, local_secs: i64) -> Option<i64> {
        let mut t = (local_secs.div_euclid(60) + 1) * 60;
        let end = t + 9 * 366 * 86_400;
        while t < end {
            let tm = tm_of(t);
            if self.month & (1 << tm.month) == 0 {
                t = next_month_start(tm);
            } else if !self.day_ok(&tm) {
                t = (t.div_euclid(86_400) + 1) * 86_400;
            } else if self.hour & (1 << tm.hour) == 0 {
                t = (t.div_euclid(3600) + 1) * 3600;
            } else if self.minute & (1 << tm.minute) == 0 {
                t += 60;
            } else {
                return Some(t);
            }
        }
        None
    }

    fn day_ok(&self, t: &Tm) -> bool {
        let dom = self.dom & (1 << t.day) != 0;
        let dow = self.dow & (1 << t.weekday) != 0;
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            (false, false) => dom || dow,
        }
    }
}

fn next_month_start(t: Tm) -> i64 {
    let (y, m) = if t.month == 12 { (t.year + 1, 1) } else { (t.year, t.month + 1) };
    days_from_civil(y, m, 1) * 86_400
}

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Broken-down time of local seconds.
pub fn tm_of(local_secs: i64) -> Tm {
    let days = local_secs.div_euclid(86_400);
    let rem = local_secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    Tm { year, month, day, hour: (rem / 3600) as u32, minute: (rem % 3600 / 60) as u32, weekday: (days + 4).rem_euclid(7) as u32 }
}

/// Seconds to add to Unix time to get local wall-clock time (Windows: the current UTC offset incl. DST; elsewhere 0).
pub fn local_offset_secs() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTimeW([u16; 8]);
        #[repr(C)]
        struct TimeZoneInformation {
            bias: i32,
            standard_name: [u16; 32],
            standard_date: SystemTimeW,
            standard_bias: i32,
            daylight_name: [u16; 32],
            daylight_date: SystemTimeW,
            daylight_bias: i32,
        }
        extern "system" {
            fn GetTimeZoneInformation(tz: *mut TimeZoneInformation) -> u32;
        }
        // SAFETY: plain struct of integers filled in by the call.
        let mut tz: TimeZoneInformation = unsafe { std::mem::zeroed() };
        let id = unsafe { GetTimeZoneInformation(&mut tz) };
        let bias = tz.bias + if id == 2 { tz.daylight_bias } else { tz.standard_bias };
        -i64::from(bias) * 60
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Unix seconds now.
pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i64, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        days_from_civil(y, mo, d) * 86_400 + i64::from(h) * 3600 + i64::from(mi) * 60
    }

    #[test]
    fn civil_round_trip() {
        let t = tm_of(at(2026, 12, 6, 9, 30));
        assert_eq!((t.year, t.month, t.day, t.hour, t.minute, t.weekday), (2026, 12, 6, 9, 30, 0)); // a Sunday
        assert_eq!(tm_of(0).weekday, 4); // 1970-01-01 was a Thursday
    }

    #[test]
    fn weekday_nine_am() {
        let c = Cron::parse("0 9 * * 1-5").unwrap();
        // Sunday 2026-12-06 10:00 → Monday 09:00
        assert_eq!(c.next_after(at(2026, 12, 6, 10, 0)), Some(at(2026, 12, 7, 9, 0)));
        // Friday 09:00 exactly → strictly after → Monday
        assert_eq!(c.next_after(at(2026, 12, 4, 9, 0)), Some(at(2026, 12, 7, 9, 0)));
    }

    #[test]
    fn fires_once_per_slot() {
        let c = Cron::parse("*/15 * * * *").unwrap();
        let mut t = at(2026, 1, 1, 0, 0);
        let mut fired = Vec::new();
        for _ in 0..5 {
            t = c.next_after(t).unwrap();
            fired.push(tm_of(t).minute);
        }
        assert_eq!(fired, [15, 30, 45, 0, 15]);
    }

    #[test]
    fn rejects_bad_expressions() {
        for bad in ["", "* * * *", "61 * * * *", "* 24 * * *", "*/0 * * * *", "5-1 * * * *", "a * * * *", "* * * 13 *"] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dom_or_dow_when_both_restricted() {
        let c = Cron::parse("0 0 13 * 5").unwrap(); // the 13th, or any Friday
        let t = c.next_after(at(2026, 12, 6, 0, 0)).unwrap(); // next Friday is the 11th
        assert_eq!(tm_of(t).day, 11);
    }

    #[test]
    fn leap_day_is_found() {
        let c = Cron::parse("0 0 29 2 *").unwrap();
        assert_eq!(c.next_after(at(2026, 3, 1, 0, 0)), Some(at(2028, 2, 29, 0, 0)));
    }
}
