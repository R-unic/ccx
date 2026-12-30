//! The self-improvement loop audits itself (W6.A, no tokens). It reads the inbox, the spend ledger and the files the
//! accepted proposals touched, and reports where the loop is not earning its keep or has drifted from what it recorded:
//! accepted changes that made friction worse, changes that vanished from their file, rules that today's guardrails would
//! refuse, retros that cost money and produced nothing, kinds of proposal the owner always rejects, and so on.
//!
//! Pure: the caller supplies the clock and, for the before/after figure, a function (the app has the sessions loaded).
//! Findings are advice. Nothing here changes a file or the inbox.

use std::collections::HashMap;
use std::path::Path;

use crate::inbox::{claude_md_has, Inbox, Proposal, Status};
use crate::retro::{allow_rule_ok, workflow_proposal, ProposalKind};
use crate::skill_eval::Verdict;
use crate::skills::valid_skill_text;
use crate::spend::SpendLog;
use crate::targets::{self, Hits};

const DAY_MS: u64 = 24 * 3600 * 1000;
/// A pending proposal older than this is probably not going to be reviewed.
pub const STALE_DAYS: u64 = 14;
/// Smallest change in mean friction per session that counts as better or worse (below it is noise).
pub const MIN_DELTA: f32 = 0.5;
/// Retros with nothing accepted before the spend is called out.
const WASTED_RETROS: usize = 3;
/// Same-kind rejections with no acceptance before the pattern is called out.
const REJECT_STREAK: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth acting on.
    Warn,
    /// Worth knowing.
    Info,
    /// Checked and fine.
    Good,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub severity: Severity,
    /// The proposal it is about, when it is about one.
    pub proposal: Option<u64>,
    pub text: String,
}

/// How an accepted change did, judged by friction per session before and after.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Impact {
    Helped { before: f32, after: f32 },
    Hurt { before: f32, after: f32 },
    Flat { before: f32, after: f32 },
    /// Fewer than the needed sessions since, or no baseline was recorded.
    TooEarly,
}

impl Impact {
    pub fn judge(baseline: Option<f32>, after: Option<(f32, usize)>) -> Impact {
        match (baseline, after) {
            (Some(b), Some((a, _))) if a <= b - MIN_DELTA => Impact::Helped { before: b, after: a },
            (Some(b), Some((a, _))) if a >= b + MIN_DELTA => Impact::Hurt { before: b, after: a },
            (Some(b), Some((a, _))) => Impact::Flat { before: b, after: a },
            _ => Impact::TooEarly,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub proposals: usize,
    pub pending: usize,
    pub accepted: usize,
    pub rejected: usize,
    pub reverted: usize,
    /// Retros that ran (sessions marked reviewed).
    pub retros: usize,
    pub helped: usize,
    pub hurt: usize,
    pub flat: usize,
    /// Dollars the ledger holds (the last five weeks) and the week's share.
    pub spent_usd: f64,
    pub week_usd: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Audit {
    pub stats: Stats,
    /// Warnings first.
    pub findings: Vec<Finding>,
}

impl Audit {
    pub fn warnings(&self) -> usize {
        self.findings.iter().filter(|f| f.severity == Severity::Warn).count()
    }
}

pub struct AuditInput<'a> {
    pub inbox: &'a Inbox,
    /// Only this project's proposals; `None` = all.
    pub folder: Option<&'a Path>,
    pub spend: &'a SpendLog,
    pub now_ms: u64,
    /// Mean friction and session count since an accept time, for an accepted proposal (`None` = too few sessions).
    pub after: &'a dyn Fn(&Proposal) -> Option<(f32, usize)>,
    /// Sessions that hit what an accepted proposal targets ([`targets::measure`]). Where it gives a verdict, that
    /// judges the change instead of friction.
    pub hits: &'a dyn Fn(&Proposal) -> Option<Hits>,
    /// Look at the files accepted proposals changed. Off in tests that do not set files up.
    pub check_files: bool,
    /// What checks did ([`crate::checks`]).
    pub check_log: &'a [crate::checks::Event],
}

/// Refusals a check needs before it is called out, and it is once half of them or more were run past.
const MIN_REFUSED: usize = 5;

fn kind_name(k: ProposalKind) -> &'static str {
    match k {
        ProposalKind::ClaudeMd => "CLAUDE.md line",
        ProposalKind::PermissionRule => "permission rule",
        ProposalKind::Workflow => "workflow",
        ProposalKind::SkillEdit => "skill edit",
        ProposalKind::Note => "note",
        ProposalKind::Retire => "removal",
        ProposalKind::CcxFeature => "ccx task",
        ProposalKind::Check => "check",
    }
}

fn short(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").trim();
    if l.chars().count() > 60 {
        format!("{}…", l.chars().take(60).collect::<String>())
    } else {
        l.to_owned()
    }
}

/// What happened to an accepted proposal's addition since.
enum Drift {
    /// Revert still tidies it up, and why it needs to.
    Revertible(&'static str),
    /// The text was removed or rewritten by hand: Revert takes out only the exact text, so it would refuse.
    ByHand,
}

/// Is what an accepted proposal added still in its file? `None` = yes or nothing to check.
fn drift(p: &Proposal, target: &Path) -> Option<Drift> {
    match p.kind {
        ProposalKind::Note | ProposalKind::CcxFeature | ProposalKind::Check => None,
        ProposalKind::Retire => claude_md_has(target, &p.text).then_some(Drift::Revertible("the removed line is back in CLAUDE.md")),
        ProposalKind::ClaudeMd => (!claude_md_has(target, &p.text)).then_some(Drift::ByHand),
        ProposalKind::PermissionRule => {
            let v: Option<serde_json::Value> = std::fs::read(target).ok().and_then(|b| serde_json::from_slice(&b).ok());
            let present = v.as_ref().and_then(|v| v.pointer("/permissions/allow")?.as_array().map(|a| a.iter().any(|r| r.as_str().is_some_and(|r| r == p.text.trim())))).unwrap_or(false);
            (!present).then_some(Drift::ByHand)
        }
        ProposalKind::Workflow => (!target.is_file()).then_some(Drift::Revertible("the workflow file is gone")),
        ProposalKind::SkillEdit => (!std::fs::read_to_string(target).is_ok_and(|s| s.trim() == p.text.trim())).then_some(Drift::ByHand),
    }
}

/// Run every check. Deterministic for the same input.
pub fn audit(i: &AuditInput) -> Audit {
    let items: Vec<&Proposal> = i.inbox.items.iter().filter(|p| i.folder.is_none_or(|f| p.folder == f)).collect();
    let mut st = Stats { proposals: items.len(), spent_usd: i.spend.entries.iter().map(|e| e.usd).sum(), week_usd: i.spend.week_spent(i.now_ms), ..Stats::default() };
    let mut out: Vec<Finding> = Vec::new();
    let mut add = |severity, proposal, text: String| out.push(Finding { severity, proposal, text });
    // Changes the owner has since rewritten or removed, told of together: there is nothing to do about them.
    let mut by_hand: Vec<&Proposal> = Vec::new();
    // Reviewed sessions are not per folder, so the retro count only describes the whole inbox.
    st.retros = if i.folder.is_none() { i.inbox.reviewed.len() } else { 0 };

    for p in &items {
        match &p.status {
            Status::Pending => {
                st.pending += 1;
                let age = i.now_ms.saturating_sub(p.trial_since.unwrap_or(p.created_unix_ms)) / DAY_MS;
                if age >= STALE_DAYS {
                    let what = if p.on_trial() { "On trial" } else { "Pending" };
                    add(Severity::Info, Some(p.id), format!("{what} for {age} days: “{}”. Accept or reject it so retros learn from the answer.", short(&p.text)));
                }
                // The guardrails may be stricter than when it was filed.
                let bad = match p.kind {
                    ProposalKind::PermissionRule if !allow_rule_ok(&p.text) => Some("is now too broad to be an allow rule".to_owned()),
                    ProposalKind::Workflow => workflow_proposal(&p.text).err().map(|e| format!("is not a valid workflow ({e})")),
                    ProposalKind::SkillEdit => valid_skill_text(p.skill.as_deref().unwrap_or(""), &p.text).err().map(|e| format!("is not a valid skill ({e})")),
                    _ => None,
                };
                if let Some(b) = bad {
                    add(Severity::Warn, Some(p.id), format!("Pending {} “{}” {b}; accepting it will fail. Edit or reject it.", kind_name(p.kind), short(&p.text)));
                }
            }
            Status::Rejected { .. } => st.rejected += 1,
            Status::Reverted { .. } => st.reverted += 1,
            Status::Accepted { at_unix_ms, target, baseline, .. } => {
                st.accepted += 1;
                // Taken out again: nothing left to judge or to find in a file.
                if p.retired_by.is_some() {
                    continue;
                }
                let title = short(&p.text);
                let waited = i.now_ms.saturating_sub(*at_unix_ms) / DAY_MS;
                if p.needs_follow_up() && waited >= STALE_DAYS {
                    add(Severity::Info, Some(p.id), format!("Accepted note “{title}” has waited {waited} days: start a session for it or mark it done."));
                }
                let t = crate::checks::tally(i.check_log, p.id);
                if p.check.is_some() && t.refused >= MIN_REFUSED && t.again * 2 >= t.refused {
                    add(Severity::Warn, Some(p.id), format!("The check “{title}” was run past {} of the {} times it refused: it costs a turn more often than it stops a mistake. Revert switches it off.", t.again, t.refused));
                }
                let hits = (i.hits)(p).filter(|_| p.kind != ProposalKind::Retire).and_then(|h| Some((h, h.verdict()?)));
                if let Some((h, v)) = hits {
                    let (severity, said) = match v {
                        targets::Verdict::Helped => {
                            st.helped += 1;
                            (Severity::Good, "helped")
                        }
                        targets::Verdict::Hurt => {
                            st.hurt += 1;
                            (Severity::Warn, "may have hurt; consider Revert")
                        }
                        targets::Verdict::Flat => {
                            st.flat += 1;
                            (Severity::Info, "made little difference")
                        }
                    };
                    add(severity, Some(p.id), format!("“{title}” {said}: what it targets was {}.", h.summary()));
                }
                // A removal is not a change to judge by friction, and a measured one is judged already, also when what was
                // counted could be chance.
                let by_chance = (i.hits)(p).is_some_and(|h| h.by_chance());
                let by_friction = (hits.is_none() && !by_chance && p.kind != ProposalKind::Retire).then(|| Impact::judge(*baseline, (i.after)(p)));
                match by_friction.unwrap_or(Impact::TooEarly) {
                    Impact::Helped { before, after } => {
                        st.helped += 1;
                        add(Severity::Good, Some(p.id), format!("“{title}” helped: friction per session {before:.1} → {after:.1}."));
                    }
                    Impact::Hurt { before, after } => {
                        st.hurt += 1;
                        add(Severity::Warn, Some(p.id), format!("“{title}” may have hurt: friction per session {before:.1} → {after:.1} since it was accepted. Consider Revert."));
                    }
                    Impact::Flat { before, after } => {
                        st.flat += 1;
                        let weeks = i.now_ms.saturating_sub(*at_unix_ms) / (7 * DAY_MS);
                        if weeks >= 2 {
                            add(Severity::Info, Some(p.id), format!("“{title}” made no measurable difference after {weeks} weeks ({before:.1} → {after:.1}). It only adds text Claude has to read; consider Revert."));
                        }
                    }
                    Impact::TooEarly => {}
                }
                if i.check_files {
                    if let Some(t) = target {
                        match drift(p, t) {
                            Some(Drift::Revertible(why)) => add(Severity::Warn, Some(p.id), format!("Accepted {} “{title}” no longer matches what was applied: {why}. Revert it to tidy the record.", kind_name(p.kind))),
                            Some(Drift::ByHand) => by_hand.push(p),
                            None => {}
                        }
                    }
                }
                if p.kind == ProposalKind::PermissionRule && !allow_rule_ok(&p.text) {
                    add(Severity::Warn, Some(p.id), format!("The accepted allow rule `{}` would be refused by today's guardrails (too broad). Revert it.", p.text.trim()));
                }
                if p.eval.as_ref().is_some_and(|e| e.verdict == Verdict::Worse) {
                    add(Severity::Warn, Some(p.id), format!("The skill edit “{title}” was accepted although its evaluation said the new text answered worse."));
                }
            }
        }
    }

    if let Some(last) = by_hand.last() {
        let (n, one) = (by_hand.len(), by_hand.len() == 1);
        add(Severity::Info, one.then_some(last.id), format!("{n} accepted change{} rewritten or removed by hand since (newest: “{}”). Revert would refuse {}; nothing to do.", if one { " was" } else { "s were" }, short(&last.text), if one { "it" } else { "them" }));
    }

    // The same idea filed twice means the duplicate check failed.
    let mut seen: HashMap<(&Path, &str, &str), u64> = HashMap::new();
    for p in &items {
        if let Some(first) = seen.insert((p.folder.as_path(), kind_name(p.kind), p.text.trim()), p.id) {
            add(Severity::Warn, Some(p.id), format!("Proposal {} repeats proposal {first} (same kind and text); the inbox should have skipped it.", p.id));
        }
    }

    // Whether a reviewer's time and the money are being well spent.
    let decided = st.accepted + st.rejected + st.reverted;
    if st.reverted >= 2 && st.reverted * 2 >= st.accepted + st.reverted {
        add(Severity::Warn, None, format!("{} of {} accepted changes were reverted. Proposals are missing the mark; reject weak ones with a reason so retros avoid them.", st.reverted, st.accepted + st.reverted));
    }
    if st.retros >= WASTED_RETROS && st.accepted == 0 && st.spent_usd > 0.0 {
        add(Severity::Warn, None, format!("{} retros and ${:.2} spent, and nothing has been accepted. Lower the weekly cap or turn off automatic retros until proposals improve.", st.retros, st.spent_usd));
    } else if st.accepted > 0 && st.spent_usd > 0.0 {
        add(Severity::Info, None, format!("${:.2} spent in the last five weeks for {} accepted change{} (${:.2} each).", st.spent_usd, st.accepted, if st.accepted == 1 { "" } else { "s" }, st.spent_usd / st.accepted as f64));
    }
    if st.retros >= 5 && st.proposals * 5 < st.retros {
        add(Severity::Info, None, format!("Only {} proposal{} from {} retros: most retros find nothing, so automatic retros may be running more often than the signals justify.", st.proposals, if st.proposals == 1 { "" } else { "s" }, st.retros));
    }
    for k in [ProposalKind::ClaudeMd, ProposalKind::PermissionRule, ProposalKind::Workflow, ProposalKind::SkillEdit, ProposalKind::Note] {
        let rej = items.iter().filter(|p| p.kind == k && matches!(p.status, Status::Rejected { .. } | Status::Reverted { .. })).count();
        let acc = items.iter().filter(|p| p.kind == k && matches!(p.status, Status::Accepted { .. })).count();
        if rej >= REJECT_STREAK && acc == 0 {
            add(Severity::Info, None, format!("All {rej} decided {} proposals were rejected or reverted. This kind is not useful here.", kind_name(k)));
        }
    }
    if decided >= 5 && st.accepted * 10 >= decided * 7 && st.hurt == 0 {
        add(Severity::Good, None, format!("{} of {decided} decided proposals were accepted and none made friction worse.", st.accepted));
    }
    if st.proposals == 0 {
        add(Severity::Info, None, "Nothing to audit yet: no proposals have been filed.".into());
    }
    out.sort_by_key(|f| f.severity);
    Audit { stats: st, findings: out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retro::ProposalKind as K;
    use std::path::PathBuf;

    fn prop(id: u64, kind: K, text: &str, status: Status) -> Proposal {
        Proposal { id, folder: PathBuf::from("/p"), session_id: format!("s{id}"), created_unix_ms: 0, kind, text: text.into(), why: String::new(), evidence: vec![], status, skill: None, eval_task: None, eval: None, removes: None, retired_by: None, from_fix: None, from_failure: None, check: None, follow_up: None, trial_since: None, replaces: vec![] }
    }
    fn acc(baseline: Option<f32>) -> Status {
        Status::Accepted { at_unix_ms: 0, target: None, backup: None, baseline }
    }
    fn run(items: Vec<Proposal>, after: Option<(f32, usize)>, now: u64) -> Audit {
        let inbox = Inbox { items, ..Inbox::default() };
        let spend = SpendLog::default();
        let f = move |_: &Proposal| after;
        audit(&AuditInput { inbox: &inbox, folder: None, spend: &spend, now_ms: now, after: &f, hits: &|_| None, check_files: false, check_log: &[] })
    }
    fn has(a: &Audit, sev: Severity, needle: &str) -> bool {
        a.findings.iter().any(|f| f.severity == sev && f.text.contains(needle))
    }

    #[test]
    fn impact_needs_a_clear_difference() {
        assert!(matches!(Impact::judge(Some(2.0), Some((1.0, 3))), Impact::Helped { .. }));
        assert!(matches!(Impact::judge(Some(1.0), Some((2.0, 3))), Impact::Hurt { .. }));
        assert!(matches!(Impact::judge(Some(1.0), Some((1.2, 3))), Impact::Flat { .. }));
        assert_eq!(Impact::judge(None, Some((1.0, 3))), Impact::TooEarly);
        assert_eq!(Impact::judge(Some(1.0), None), Impact::TooEarly);
    }

    #[test]
    fn a_change_that_raised_friction_is_a_warning_first() {
        let a = run(vec![prop(1, K::ClaudeMd, "Use rtk", acc(Some(1.0)))], Some((3.0, 4)), 1000);
        assert_eq!(a.stats.hurt, 1);
        assert_eq!(a.findings[0].severity, Severity::Warn);
        assert!(has(&a, Severity::Warn, "may have hurt"));
        assert_eq!(a.warnings(), 1);
    }

    #[test]
    fn what_a_change_targets_outranks_friction() {
        let inbox = Inbox { items: vec![prop(1, K::ClaudeMd, "A", acc(Some(1.0)))], ..Inbox::default() };
        let spend = SpendLog::default();
        let a = audit(&AuditInput { inbox: &inbox, folder: None, spend: &spend, now_ms: 0, after: &|_| Some((3.0, 4)), hits: &|_| Some(Hits { before: 10, before_n: 20, after: 1, after_n: 20, ..Hits::default() }), check_files: false, check_log: &[] });
        assert_eq!((a.stats.helped, a.stats.hurt), (1, 0));
        assert!(has(&a, Severity::Good, "hit in 10 of 20 sessions before, 1 of 20 after"));
    }

    #[test]
    fn helped_and_flat_changes_are_reported_fairly() {
        let a = run(vec![prop(1, K::ClaudeMd, "A", acc(Some(3.0)))], Some((1.0, 4)), 1000);
        assert_eq!(a.stats.helped, 1);
        assert!(has(&a, Severity::Good, "helped"));
        // Flat shows only once it has had two weeks.
        let early = run(vec![prop(1, K::ClaudeMd, "A", acc(Some(1.0)))], Some((1.1, 4)), DAY_MS);
        assert_eq!(early.stats.flat, 1);
        assert!(!has(&early, Severity::Info, "no measurable"));
        let late = run(vec![prop(1, K::ClaudeMd, "A", acc(Some(1.0)))], Some((1.1, 4)), 15 * DAY_MS);
        assert!(has(&late, Severity::Info, "no measurable"));
    }

    #[test]
    fn stale_pending_and_guardrail_failures_are_flagged() {
        let a = run(vec![prop(1, K::Note, "old", Status::Pending), prop(2, K::PermissionRule, "Bash(*)", Status::Pending), prop(3, K::Note, "new", Status::Pending)], None, 20 * DAY_MS);
        assert!(has(&a, Severity::Info, "Pending for 20 days"));
        assert!(has(&a, Severity::Warn, "too broad"));
        assert_eq!(a.stats.pending, 3);
        // Proposal 3 is as old as the others (created at 0), so all three are stale; the audit does not invent ages.
        assert_eq!(a.findings.iter().filter(|f| f.text.contains("Pending for")).count(), 3);
    }

    #[test]
    fn an_accepted_rule_that_is_now_too_broad_and_a_worse_skill_eval_warn() {
        let mut skill = prop(2, K::SkillEdit, "---\nname: x\ndescription: d\n---\nbody", acc(None));
        skill.eval = Some(crate::skill_eval::EvalResult { at_unix_ms: 0, verdict: Verdict::Worse, reason: String::new(), old: Default::default(), new: Default::default(), cost_usd: 0.0 });
        let a = run(vec![prop(1, K::PermissionRule, "Bash(*)", acc(None)), skill], None, 0);
        assert!(has(&a, Severity::Warn, "today's guardrails"));
        assert!(has(&a, Severity::Warn, "evaluation said the new text answered worse"));
    }

    #[test]
    fn duplicates_and_revert_heavy_histories_are_caught() {
        let a = run(vec![prop(1, K::Note, "same", Status::Pending), prop(2, K::Note, " same ", Status::Pending)], None, 0);
        assert!(has(&a, Severity::Warn, "repeats proposal 1"));
        let r = run(vec![prop(1, K::ClaudeMd, "a", Status::Reverted { at_unix_ms: 1 }), prop(2, K::ClaudeMd, "b", Status::Reverted { at_unix_ms: 1 }), prop(3, K::ClaudeMd, "c", acc(None))], None, 0);
        assert!(has(&r, Severity::Warn, "2 of 3 accepted changes were reverted"));
    }

    #[test]
    fn money_with_nothing_accepted_warns_and_a_kind_that_is_always_rejected_is_noted() {
        let mut items: Vec<Proposal> = (1..=3).map(|n| prop(n, K::Note, &format!("n{n}"), Status::Rejected { reason: String::new() })).collect();
        items.push(prop(9, K::ClaudeMd, "z", Status::Pending));
        let mut inbox = Inbox { items, ..Inbox::default() };
        for s in ["a", "b", "c"] {
            inbox.reviewed.insert(s.into(), HashMap::new());
        }
        let mut spend = SpendLog::default();
        spend.record(100, 0.6, "retro");
        let f = |_: &Proposal| None;
        let a = audit(&AuditInput { inbox: &inbox, folder: None, spend: &spend, now_ms: 200, after: &f, hits: &|_| None, check_files: false, check_log: &[] });
        assert!(has(&a, Severity::Warn, "3 retros and $0.60 spent"));
        assert!(has(&a, Severity::Info, "All 3 decided note proposals"));
    }

    #[test]
    fn files_that_no_longer_hold_the_change_are_found() {
        let d = tempfile::tempdir().unwrap();
        let md = d.path().join("CLAUDE.md");
        // CRLF, as `append_claude_md` writes into such a file.
        std::fs::write(&md, "# x\r\n- keep this\r\n- and\r\n  this\r\n").unwrap();
        let st = |t: &Path| Status::Accepted { at_unix_ms: 0, target: Some(t.to_path_buf()), backup: None, baseline: None };
        let rules = d.path().join("settings.local.json");
        std::fs::write(&rules, r#"{"permissions":{"allow":["Bash(cargo build:*)"]}}"#).unwrap();
        let inbox = Inbox {
            items: vec![
                prop(1, K::ClaudeMd, "- keep this", st(&md)),
                prop(2, K::ClaudeMd, "- lost line", st(&md)),
                prop(3, K::PermissionRule, "Bash(cargo build:*)", st(&rules)),
                prop(4, K::PermissionRule, "Bash(cargo test:*)", st(&rules)),
                prop(5, K::Workflow, "name = \"w\"", st(&d.path().join("w.toml"))),
                prop(6, K::ClaudeMd, "- and\n  this", st(&md)),
            ],
            ..Inbox::default()
        };
        let f = |_: &Proposal| None;
        let a = audit(&AuditInput { inbox: &inbox, folder: None, spend: &SpendLog::default(), now_ms: 0, after: &f, hits: &|_| None, check_files: true, check_log: &[] });
        let flagged: Vec<u64> = a.findings.iter().filter(|f| f.text.contains("no longer matches")).filter_map(|f| f.proposal).collect();
        assert_eq!(flagged, [5], "only what Revert still tidies is a warning");
        assert!(has(&a, Severity::Info, "2 accepted changes were rewritten or removed by hand since (newest: “Bash(cargo test:*)”)"), "{:#?}", a.findings);
    }

    #[test]
    fn the_folder_filter_limits_what_is_audited() {
        let mut other = prop(2, K::Note, "elsewhere", Status::Pending);
        other.folder = PathBuf::from("/q");
        let inbox = Inbox { items: vec![prop(1, K::Note, "here", Status::Pending), other], ..Inbox::default() };
        let f = |_: &Proposal| None;
        let a = audit(&AuditInput { inbox: &inbox, folder: Some(Path::new("/p")), spend: &SpendLog::default(), now_ms: 0, after: &f, hits: &|_| None, check_files: false, check_log: &[] });
        assert_eq!(a.stats.proposals, 1);
    }

    #[test]
    fn an_empty_inbox_says_so() {
        let a = run(vec![], None, 0);
        assert!(has(&a, Severity::Info, "Nothing to audit"));
        assert_eq!(a.warnings(), 0);
    }
}
