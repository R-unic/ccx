//! The comparison printed from the records of a run folder.

use std::collections::BTreeSet;
use std::fmt::Write;

use crate::run::Record;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

fn thousands(n: f64) -> String {
    if n >= 1000.0 {
        format!("{:.0}K", n / 1000.0)
    } else {
        format!("{n:.0}")
    }
}

/// One column per arm, in the order they first appear. Runs that read the source repository are left out and named.
pub fn render(records: &[Record]) -> String {
    let mut arms: Vec<&str> = Vec::new();
    for r in records {
        if !arms.contains(&r.arm.as_str()) {
            arms.push(&r.arm);
        }
    }
    let clean = |arm: &str| records.iter().filter(|r| r.arm == arm && !r.peeked).collect::<Vec<_>>();
    let mut out = String::new();
    let mut row = |label: &str, cell: &dyn Fn(&[&Record]) -> String| {
        let _ = write!(out, "| {label} |");
        for a in &arms {
            let _ = write!(out, " {} |", cell(&clean(a)));
        }
        out.push('\n');
    };
    let sum = |f: fn(&Record) -> u64| move |r: &[&Record]| r.iter().map(|r| f(r)).sum::<u64>().to_string();
    let mid = |f: fn(&Record) -> f64| move |r: &[&Record]| thousands(median(r.iter().map(|r| f(r)).collect()));
    row("", &|r| r.first().map(|r| r.arm.clone()).unwrap_or_default());
    row("---", &|_| "---".into());
    row("passed", &|r| format!("{}/{}", r.iter().filter(|r| r.passed).count(), r.len()));
    row("input tokens (median)", &mid(|r| r.tokens.input as f64));
    row("output tokens (median)", &mid(|r| r.tokens.output as f64));
    row("cache read tokens (median)", &mid(|r| r.tokens.cache_read as f64));
    row("cache write tokens (median)", &mid(|r| r.tokens.cache_write as f64));
    row("cost, USD at list price (total)", &|r| format!("{:.2}", r.iter().map(|r| r.cost_usd).sum::<f64>()));
    row("seconds (median)", &mid(|r| r.seconds));
    row("turns (median)", &mid(|r| r.turns as f64));
    row("largest context (median)", &mid(|r| r.max_context as f64));
    row("compactions or handoffs", &sum(|r| r.resets));
    row("laziness marks", &sum(|r| r.scores.laziness()));
    row("rules broken", &sum(|r| r.scores.rules_broken()));
    row("constraint forgotten", &|r| {
        let seen: Vec<u64> = r.iter().filter_map(|r| r.scores.forgot).collect();
        if seen.is_empty() {
            "not tested".into()
        } else {
            format!("{} of {} runs", seen.iter().filter(|n| **n > 0).count(), seen.len())
        }
    });
    row("timed out", &sum(|r| u64::from(r.timed_out)));
    row("calls refused", &sum(|r| r.denials));

    out.push_str("\nEach quality mark, summed:\n");
    for a in &arms {
        let r = clean(a);
        let total = |f: fn(&Record) -> u64| r.iter().map(|r| f(r)).sum::<u64>();
        let _ = writeln!(
            out,
            "- {a}: stubs {}, TODOs {}, elisions {}, weakened tests {}, unchecked edits {}, missing parts {}; uncommitted {}, bad subjects {}, broad staging {}, committed untested {}, docs left out {}",
            total(|r| r.scores.stubs), total(|r| r.scores.todos), total(|r| r.scores.elisions), total(|r| r.scores.weakened), total(|r| u64::from(r.scores.unchecked)), total(|r| r.scores.missing.unwrap_or(0)),
            total(|r| u64::from(r.scores.uncommitted)), total(|r| r.scores.bad_subjects), total(|r| r.scores.broad_stages), total(|r| u64::from(r.scores.commit_untested)), total(|r| u64::from(r.scores.no_docs)),
        );
    }

    out.push_str("\nPasses per task:\n");
    let tasks: BTreeSet<&str> = records.iter().map(|r| r.task.as_str()).collect();
    for t in &tasks {
        let cells: Vec<String> = arms
            .iter()
            .map(|a| {
                let r: Vec<_> = clean(a).into_iter().filter(|r| r.task == *t).collect();
                format!("{a} {}/{}", r.iter().filter(|r| r.passed).count(), r.len())
            })
            .collect();
        let _ = writeln!(out, "- {t}: {}", cells.join(", "));
    }
    for r in records.iter().filter(|r| r.peeked) {
        let _ = writeln!(out, "Left out, read the source repository: {} {} run {}", r.task, r.arm, r.run);
    }
    let _ = writeln!(out, "\n{} tasks. This few show only large differences; a close result needs more runs.", tasks.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_arms_and_leaves_out_runs_that_peeked() {
        let r = |arm: &str, passed, peeked, read| {
            let mut r = Record { task: "t".into(), arm: arm.into(), passed, peeked, ..Record::default() };
            r.tokens.cache_read = read;
            r
        };
        let text = render(&[r("a", true, false, 1000), r("a", false, false, 3000), r("b", true, true, 0), r("b", true, false, 5000)]);
        assert!(text.contains("| passed | 1/2 | 1/1 |"), "{text}");
        assert!(text.contains("| cache read tokens (median) | 2K | 5K |"), "{text}");
        assert!(text.contains("Left out, read the source repository: t b"));
    }
}
