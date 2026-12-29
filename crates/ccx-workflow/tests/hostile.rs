//! Hostile tests: schedules that overflow, `CLAUDE.md` text that resembles what ccx adds, rules the user already had
//! and several writers at once.

use ccx_workflow::cron::{tm_of, Cron};
use ccx_workflow::inbox::{append_claude_md, remove_claude_md, Inbox, SECTION};
use ccx_workflow::retro::{Draft, ProposalKind};
use ccx_workflow::signals::SessionSignals;
use ccx_workflow::spend::SpendLog;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[test]
fn huge_steps_and_numbers_are_handled_not_overflowed() {
    for expr in ["*/4294967295 * * * *", "5/4294967295 * * * *", "0-59/4294967290 * * * *"] {
        let c = Cron::parse(expr).unwrap();
        assert!(c.next_after(0).is_some(), "{expr}");
    }
    for bad in ["*/4294967296 * * * *", "4294967296 * * * *", "- * * * *", "1- * * * *", ",, * * * *", "1//2 * * * *"] {
        assert!(Cron::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_leap_day_is_found_across_a_century_that_skips_one() {
    let c = Cron::parse("0 0 29 2 *").unwrap();
    // 2096-03-01: 2100 is not a leap year, so the next is eight years on.
    let from = 3_981_398_400;
    let t = tm_of(c.next_after(from).expect("found"));
    assert_eq!((t.year, t.month, t.day), (2104, 2, 29));
    assert_eq!(Cron::parse("0 0 31 2 *").unwrap().next_after(0), None);
}

#[test]
fn only_whole_lines_that_were_added_are_removed() {
    let d = tempfile::tempdir().unwrap();
    let md = d.path().join("CLAUDE.md");
    let own = format!("# Rules\n\nAlways Use rtk.\nSee the `{SECTION}` part.\n### Learned from retros last year\n\nold\n");
    fs::write(&md, &own).unwrap();
    append_claude_md(&md, "Use rtk.").unwrap();
    let after = fs::read_to_string(&md).unwrap();
    assert_eq!(after, format!("{own}\n{SECTION}\n\nUse rtk.\n"));
    remove_claude_md(&md, "Use rtk.").unwrap();
    assert_eq!(fs::read_to_string(&md).unwrap(), own);
    // The user's own line merely ends with the text: nothing of ccx's is left to remove.
    assert!(remove_claude_md(&md, "Use rtk.").is_err());
    assert_eq!(fs::read_to_string(&md).unwrap(), own);
}

fn accept_rule(d: &Path, rule: &str) -> (Inbox, u64) {
    let mut inbox = Inbox::default();
    let draft = Draft { kind: ProposalKind::PermissionRule, text: rule.into(), why: "w".into(), evidence: vec![], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None };
    inbox.add_from_retro(d, &SessionSignals::default(), &[], vec![draft]);
    let id = inbox.items[0].id;
    inbox.accept(id, None, &d.join("bk"), None).unwrap();
    (inbox, id)
}

#[test]
fn reverting_never_removes_a_rule_the_user_already_had() {
    let d = tempfile::tempdir().unwrap();
    let settings = d.path().join(".claude").join("settings.local.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    // As Windows editors save it, with a byte-order mark.
    let own = "\u{feff}{\"permissions\":{\"allow\":[\"Bash(cargo test:*)\"]}}";
    fs::write(&settings, own).unwrap();
    let (mut inbox, id) = accept_rule(d.path(), "Bash(cargo test:*)");
    inbox.revert(id).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), own);
}

#[test]
fn proposal_ids_stay_unique_when_retros_land_together() {
    let d = tempfile::tempdir().unwrap();
    let mut inbox = Inbox::default();
    for round in 0..20 {
        let drafts = (0..150).map(|n| Draft { kind: ProposalKind::Note, text: format!("{round} {n}"), why: String::new(), evidence: vec![0, usize::MAX], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None }).collect();
        inbox.add_from_retro(d.path(), &SessionSignals::default(), &[], drafts);
    }
    let ids: HashSet<u64> = inbox.items.iter().map(|p| p.id).collect();
    assert_eq!(ids.len(), inbox.items.len());
}

#[test]
fn writers_that_overlap_never_leave_a_torn_file() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("spend.json");
    let failed: usize = std::thread::scope(|s| {
        let all: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    let mut log = SpendLog::default();
                    (0..300).for_each(|i| log.record(1_000, 0.01 * f64::from(i), "retro"));
                    (0..30).filter(|_| log.save(&path).is_err()).count()
                })
            })
            .collect();
        all.into_iter().map(|h| h.join().unwrap()).sum()
    });
    assert_eq!(failed, 0);
    assert_eq!(SpendLog::load(&path).entries.len(), 299);
    assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1, "no temporary files left");
}
