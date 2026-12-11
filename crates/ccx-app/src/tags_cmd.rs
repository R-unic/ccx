//! `ccx tags [TAG]`: which sessions carried which tags (terse replies, Remote Control, retro suggested) and for how
//! long, read from the token ledger.

use ccx_usage::{Entry, TagSpan};
use std::collections::BTreeMap;

/// Print the report and return the exit code.
pub fn run(args: Vec<String>) -> i32 {
    let Some(path) = ccx_usage::default_path() else { return 2 };
    print!("{}", report(&ccx_usage::read(&path), args.first().map(String::as_str)));
    0
}

fn clock(ts: u64) -> String {
    let (days, rem) = (ts / 86_400, ts % 86_400);
    // Civil date from days since 1970-01-01 (proleptic Gregorian).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

fn span_text(s: &TagSpan) -> String {
    match s.end {
        _ if s.tag == ccx_usage::TAG_RETRO => format!("{} at {}", s.tag, clock(s.start)),
        Some(e) => format!("{} {} to {} UTC", s.tag, clock(s.start), clock(e)),
        None => format!("{} since {} UTC", s.tag, clock(s.start)),
    }
}

/// Per session: tags with their times, turns and output tokens. `only` keeps sessions that carried that tag. Ends
/// with output tokens per turn for tagged against untagged sessions (sessions differ in work, so this is a lead, not a
/// measurement of the tag).
pub fn report(entries: &[Entry], only: Option<&str>) -> String {
    let spans = ccx_usage::tag_spans(entries);
    let mut turns: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for e in entries {
        if let Entry::Turn { session, usage, .. } = e {
            let t = turns.entry(session).or_default();
            t.0 += 1;
            t.1 = t.1.saturating_add(usage.output);
        }
    }
    let mut out = String::new();
    let mut shown = 0;
    for (id, list) in &spans {
        if only.is_some_and(|t| !list.iter().any(|s| s.tag == t)) {
            continue;
        }
        let (n, o) = turns.get(id.as_str()).copied().unwrap_or_default();
        out += &format!("{id}  {n} turns, {o} output tokens\n");
        for s in list {
            out += &format!("    {}\n", span_text(s));
        }
        shown += 1;
    }
    if shown == 0 {
        out += "No tagged sessions in the ledger.\n";
    }
    let tags: Vec<&str> = [ccx_usage::TAG_TERSE, ccx_usage::TAG_REMOTE, ccx_usage::TAG_RETRO].into();
    for tag in tags.into_iter().filter(|t| only.is_none_or(|o| o == *t)) {
        let (mut with, mut without) = ((0u64, 0u64), (0u64, 0u64));
        for (id, &(n, o)) in &turns {
            let side = if spans.get(*id).is_some_and(|l| l.iter().any(|s| s.tag == tag)) { &mut with } else { &mut without };
            side.0 += n;
            side.1 = side.1.saturating_add(o);
        }
        let mean = |(n, o): (u64, u64)| if n == 0 { "-".to_owned() } else { (o / n).to_string() };
        out += &format!("{tag}: {} output tokens per turn over {} turns with it, {} over {} without\n", mean(with), with.0, mean(without), without.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_usage::TurnUsage;

    #[test]
    fn lists_spans_and_compares_turn_output() {
        let tag = |ts, s: &str, t: &str, on| Entry::Tag { ts, session: s.into(), tag: t.into(), on };
        let turn = |s: &str, out| Entry::Turn { ts: 1, session: s.into(), model: "m".into(), usage: TurnUsage { output: out, ..Default::default() } };
        let all = [tag(0, "a", "rc", true), tag(3600, "a", "rc", false), tag(5, "b", "terse", true), turn("a", 100), turn("a", 300), turn("b", 50), turn("c", 400)];
        let r = report(&all, None);
        assert!(r.contains("a  2 turns, 400 output tokens\n    rc 1970-01-01 00:00 to 1970-01-01 01:00 UTC\n"), "{r}");
        assert!(r.contains("rc: 200 output tokens per turn over 2 turns with it, 225 over 2 without"), "{r}");
        let only = report(&all, Some("terse"));
        assert!(only.contains("b  1 turns") && !only.contains("a  2 turns") && !only.contains("rc:"), "{only}");
    }
}
