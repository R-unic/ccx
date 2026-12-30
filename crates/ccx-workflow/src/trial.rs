//! Trial period for a rule (W6, no tokens): a proposed `CLAUDE.md` line goes to every other new Claude session through
//! ccx's prompt addition, and the failure it targets is counted in the sessions with it and in those without.
//!
//! Both groups come from the same days, which a before/after figure cannot say: its baseline is taken at a spike. The
//! line is written to `CLAUDE.md` only when the user accepts it, whatever the figures say.
//!
//! Which group a session is in is written to an append-only log when its id is first seen. A session that is not in the
//! log (started before the trial, or outside ccx) is in neither group and never gets the line.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::inbox::{Inbox, Proposal};
use crate::targets::{self, Seen, Verdict};

/// Fewest sessions in each group for a verdict.
pub const MIN_GROUP: u32 = targets::MIN_JUDGED;
/// Fewest sessions of one group that must have hit the failure; a rarer one gets no verdict.
pub const MIN_HITS: u32 = 3;
/// What the lines are introduced with.
const HEADER: &str = "Also follow these rules in this project, as you would lines of its CLAUDE.md:";

/// The trials one session was assigned to when it started, by proposal id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arms {
    /// Sessions given the line.
    #[serde(default)]
    pub on: Vec<u64>,
    /// Sessions counted against them, without it.
    #[serde(default)]
    pub off: Vec<u64>,
}

impl Arms {
    pub fn is_empty(&self) -> bool {
        self.on.is_empty() && self.off.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub session: String,
    pub at_ms: u64,
    #[serde(flatten)]
    pub arms: Arms,
}

/// The log, by session id. The first entry of a session stands: what it started with is what it is counted as.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Log(HashMap<String, Entry>);

impl Log {
    /// `%APPDATA%\ccx\trials.jsonl`.
    pub fn default_path() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("trials.jsonl"))
    }

    /// Missing = empty; a line that does not parse (a write cut short) is skipped.
    pub fn load(path: &Path) -> Log {
        let mut log = Log::default();
        for e in std::fs::read_to_string(path).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Entry>(l).ok()) {
            log.0.entry(e.session.clone()).or_insert(e);
        }
        log
    }

    /// One line per call, so windows of ccx writing at once do not undo each other.
    pub fn append(path: &Path, entry: &Entry) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut line = serde_json::to_string(entry).map_err(io::Error::other)?;
        line.push('\n');
        std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
    }

    pub fn get(&self, session: &str) -> Option<&Entry> {
        self.0.get(session)
    }

    /// The sessions in either group of one of `ids`.
    pub fn sessions_of<'a>(&'a self, ids: &'a [u64]) -> impl Iterator<Item = &'a str> {
        self.0.values().filter(|e| ids.iter().any(|id| e.arms.on.contains(id) || e.arms.off.contains(id))).map(|e| e.session.as_str())
    }

    /// How many sessions since `since_ms` are with and without trial `id`.
    fn sizes(&self, id: u64, since_ms: u64) -> (usize, usize) {
        let of = |on: bool| self.0.values().filter(|e| e.at_ms >= since_ms && if on { e.arms.on.contains(&id) } else { e.arms.off.contains(&id) }).count();
        (of(true), of(false))
    }

    /// Put a new session in a group of each running trial (id and start): the smaller one, so they stay even, and a
    /// random one when they are level, so two trials do not split the sessions the same way.
    pub fn assign(&self, running: &[(u64, u64)]) -> Arms {
        let random = std::hash::RandomState::new();
        let mut arms = Arms::default();
        for &(id, since) in running {
            let (on, off) = self.sizes(id, since);
            if on < off || (on == off && random.hash_one(id) & 1 == 0) {
                arms.on.push(id);
            } else {
                arms.off.push(id);
            }
        }
        arms
    }
}

/// What a session in `arms` is told: the lines of the trials still running that it is on, or nothing.
pub fn prompt(inbox: &Inbox, folder: &Path, arms: &Arms) -> Option<String> {
    let lines: Vec<&str> = inbox.trials(folder).filter(|p| arms.on.contains(&p.id)).map(|p| p.text.trim()).collect();
    (!lines.is_empty()).then(|| format!("{HEADER}\n{}", lines.join("\n")))
}

/// How the two groups of a trial have gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    /// Sessions that hit the failure, of those with the line.
    pub with: u32,
    pub with_n: u32,
    pub without: u32,
    pub without_n: u32,
}

impl Tally {
    /// `None` while a group is small, the failure rare, or the gap between the groups could well be chance: the
    /// user's call.
    pub fn verdict(&self) -> Option<Verdict> {
        if self.with_n < MIN_GROUP || self.without_n < MIN_GROUP || self.with.max(self.without) < MIN_HITS {
            return None;
        }
        let (with, without) = (self.with as f32 / self.with_n as f32, self.without as f32 / self.without_n as f32);
        if with <= without / 2.0 {
            return targets::unlikely_low(self.with, self.with_n, self.without, self.without_n).then_some(Verdict::Helped);
        }
        if with >= without + 0.2 {
            return targets::unlikely_low(self.without, self.without_n, self.with, self.with_n).then_some(Verdict::Hurt);
        }
        Some(Verdict::Flat)
    }

    /// "hit in 1 of 6 sessions with it, 4 of 7 without".
    pub fn summary(&self) -> String {
        format!("hit in {} of {} sessions with it, {} of {} without", self.with, self.with_n, self.without, self.without_n)
    }
}

/// Count what `p` targets in both groups of its trial, among `sessions`. `None` without a trial.
pub fn measure(p: &Proposal, log: &Log, sessions: &[Seen]) -> Option<Tally> {
    let since = p.trial_since?;
    let want = targets::of_evidence(&p.evidence);
    let mut t = Tally::default();
    for s in sessions {
        let Some(e) = log.get(&s.id).filter(|e| e.at_ms >= since) else { continue };
        let hit = u32::from(want.iter().any(|w| s.signatures.contains(w)));
        if e.arms.on.contains(&p.id) {
            (t.with, t.with_n) = (t.with + hit, t.with_n + 1);
        } else if e.arms.off.contains(&p.id) {
            (t.without, t.without_n) = (t.without + hit, t.without_n + 1);
        }
    }
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retro::{Draft, ProposalKind};
    use crate::signals::{Evidence, Kind, SessionSignals};
    use std::collections::HashSet;

    /// An inbox with one pending line for `folder`, from a huge output of `cat`.
    fn inbox(folder: &Path, text: &str) -> (Inbox, u64) {
        let mut inbox = Inbox::default();
        let signals = SessionSignals { session_id: "source".into(), evidence: vec![Evidence { kind: Kind::BigOutput, excerpt: "30000 characters of output".into(), context: "Bash cat a b".into() }], ..Default::default() };
        inbox.add_from_retro(folder, &signals, &[], vec![Draft { kind: ProposalKind::ClaudeMd, text: text.into(), why: "w".into(), evidence: vec![1], skill: None, eval_task: None, replaces: vec![], tool: None, pattern: None }]);
        let id = inbox.items[0].id;
        (inbox, id)
    }

    fn entry(session: &str, at_ms: u64, id: u64, on: bool) -> Entry {
        let arms = if on { Arms { on: vec![id], off: vec![] } } else { Arms { on: vec![], off: vec![id] } };
        Entry { session: session.into(), at_ms, arms }
    }

    #[test]
    fn only_sessions_on_a_running_trial_are_told_the_line() {
        let d = tempfile::tempdir().unwrap();
        let (mut inbox, id) = inbox(d.path(), "Read a part of a file.");
        let on = Arms { on: vec![id], off: vec![] };
        assert_eq!(prompt(&inbox, d.path(), &on), None, "not on trial yet");
        inbox.start_trial(id).unwrap();
        assert_eq!(prompt(&inbox, d.path(), &on).unwrap(), format!("{HEADER}\nRead a part of a file."));
        assert_eq!(prompt(&inbox, d.path(), &Arms { on: vec![], off: vec![id] }), None);
        assert_eq!(prompt(&inbox, &d.path().join("other"), &on), None);
        inbox.stop_trial(id).unwrap();
        assert_eq!(prompt(&inbox, d.path(), &on), None);
    }

    #[test]
    fn the_log_keeps_what_a_session_started_with() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("ccx").join("trials.jsonl");
        assert_eq!(Log::load(&path), Log::default());
        Log::append(&path, &entry("a", 10, 1, true)).unwrap();
        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"{\"session\":\n").unwrap();
        Log::append(&path, &entry("a", 20, 1, false)).unwrap();
        Log::append(&path, &entry("b", 30, 2, false)).unwrap();
        let log = Log::load(&path);
        assert_eq!(log.get("a"), Some(&entry("a", 10, 1, true)));
        assert_eq!(log.sessions_of(&[2]).collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn groups_stay_even_and_older_sessions_do_not_count() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("trials.jsonl");
        for i in 0..20 {
            let arms = Log::load(&path).assign(&[(7, 100)]);
            assert_eq!(arms.on.len() + arms.off.len(), 1);
            Log::append(&path, &Entry { session: format!("s{i}"), at_ms: 100 + i, arms }).unwrap();
        }
        assert_eq!(Log::load(&path).sizes(7, 100), (10, 10));
        assert_eq!(Log::load(&path).sizes(7, 1_000), (0, 0), "from an earlier run of the trial");
    }

    #[test]
    fn counts_the_failure_in_both_groups_of_the_trial() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("trials.jsonl");
        let (mut inbox, id) = inbox(d.path(), "Read a part of a file.");
        let log = Log::load(&path);
        assert_eq!(measure(&inbox.items[0], &log, &[]), None, "no trial");
        inbox.start_trial(id).unwrap();
        let since = inbox.items[0].trial_since.unwrap();
        let mut seen = Vec::new();
        let mut add = |name: String, at: u64, on: bool, hit: bool| {
            Log::append(&path, &entry(&name, at, id, on)).unwrap();
            seen.push(Seen { id: name, modified_ms: at, signatures: hit.then(|| "big|cat".to_owned()).into_iter().collect::<HashSet<_>>() });
        };
        for i in 0..6 {
            add(format!("with{i}"), since + i, true, i == 0);
            add(format!("without{i}"), since + i, false, i < 4);
        }
        add("earlier run".into(), since - 1, false, true);
        seen.push(Seen { id: "never assigned".into(), modified_ms: since, signatures: HashSet::from(["big|cat".to_owned()]) });
        let t = measure(&inbox.items[0], &Log::load(&path), &seen).unwrap();
        assert_eq!(t, Tally { with: 1, with_n: 6, without: 4, without_n: 6 });
        assert_eq!(t.verdict(), None, "one time in eight this is chance");
        assert_eq!(Tally { with: 0, ..t }.verdict(), Some(Verdict::Helped));
        assert_eq!(t.summary(), "hit in 1 of 6 sessions with it, 4 of 6 without");
    }

    #[test]
    fn a_verdict_needs_two_groups_and_a_failure_that_is_not_rare() {
        let t = |with, with_n, without, without_n| Tally { with, with_n, without, without_n };
        assert_eq!(t(0, 4, 4, 9).verdict(), None, "too few with it");
        assert_eq!(t(0, 9, 4, 4).verdict(), None, "too few without it");
        assert_eq!(t(0, 20, 2, 20).verdict(), None, "too rare to say");
        assert_eq!(t(0, 5, 3, 5).verdict(), Some(Verdict::Helped));
        assert_eq!(t(3, 10, 4, 10).verdict(), Some(Verdict::Flat));
        assert_eq!(t(3, 5, 0, 5).verdict(), Some(Verdict::Hurt));
        assert_eq!(t(1, 5, 3, 5).verdict(), None, "halved, but by two sessions");
        assert_eq!(t(2, 20, 8, 20).verdict(), Some(Verdict::Helped));
    }
}
