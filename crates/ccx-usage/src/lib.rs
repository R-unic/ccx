//! The token ledger (docs/design/token-saving.md, section 3).
//!
//! Two sources, both local and free: the `usage` / `total_cost_usd` of each `result` line the CLI already sends
//! ([`TurnUsage`], summed per session in [`SessionLedger`]), and the byte counts of every `ccx filter` run
//! ([`FilterRun`]). Both are appended to `%APPDATA%\ccx\ledger.jsonl`, one JSON object per line, so later views
//! (history, suggestions) read the same file. Byte savings are exact; token savings of the output filter are
//! per-content-kind estimates ([`est_tokens_for`]) and are always labelled so; turn figures are exactly what the CLI
//! reported.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Usage of one turn, from the CLI's `result` line. Verified on recorded fixtures: `usage` and `total_cost_usd`
/// cover that turn only, not the whole process (a second turn's cost is below what its cache reads alone cost).
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct TurnUsage {
    /// Fresh (uncached) input tokens.
    pub input: u64,
    pub output: u64,
    /// `cache_creation_input_tokens`: written to the prompt cache (billed above the input price).
    pub cache_write: u64,
    /// `cache_read_input_tokens`: read from the cache (billed at a tenth of the input price).
    pub cache_read: u64,
    pub cost_usd: f64,
    pub duration_ms: u64,
}

impl TurnUsage {
    /// Every prompt token sent: fresh input plus cache writes and reads.
    pub fn prompt_tokens(&self) -> u64 {
        self.input.saturating_add(self.cache_write).saturating_add(self.cache_read)
    }

    // The figures come from a file that can be damaged: every sum saturates.
    fn add(&mut self, o: &TurnUsage) {
        self.input = self.input.saturating_add(o.input);
        self.output = self.output.saturating_add(o.output);
        self.cache_write = self.cache_write.saturating_add(o.cache_write);
        self.cache_read = self.cache_read.saturating_add(o.cache_read);
        self.cost_usd += o.cost_usd;
        self.duration_ms = self.duration_ms.saturating_add(o.duration_ms);
    }

    fn to_json(self) -> Value {
        json!({ "input": self.input, "output": self.output, "cache_write": self.cache_write, "cache_read": self.cache_read, "cost_usd": self.cost_usd, "duration_ms": self.duration_ms })
    }

    fn from_json(v: &Value) -> Self {
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        TurnUsage { input: n("input"), output: n("output"), cache_write: n("cache_write"), cache_read: n("cache_read"), cost_usd: v["cost_usd"].as_f64().unwrap_or(0.0), duration_ms: n("duration_ms") }
    }
}

/// The turns of one session process, in order.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionLedger {
    pub turns: Vec<TurnUsage>,
}

impl SessionLedger {
    pub fn push(&mut self, t: TurnUsage) {
        self.turns.push(t);
    }

    pub fn totals(&self) -> TurnUsage {
        let mut t = TurnUsage::default();
        for u in &self.turns {
            t.add(u);
        }
        t
    }

    /// Share of prompt tokens served from the cache, 0.0-1.0. `None` before any prompt tokens.
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let t = self.totals();
        let all = t.prompt_tokens();
        (all > 0).then(|| t.cache_read as f64 / all as f64)
    }
}

/// One run of `ccx filter`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterRun {
    /// Unix seconds.
    pub ts: u64,
    /// [`ccx_filter::FilterId::name`]-style id (`git-status`, `cargo-test`, ...).
    pub filter: String,
    pub raw_bytes: u64,
    pub filtered_bytes: u64,
    pub exit: i32,
    /// `claude` or `codex` when the shell named its session; older/manual runs have no source.
    pub agent: Option<String>,
    /// The shell's session id, when it supplied one.
    pub session: Option<String>,
}

/// Estimated tokens for a byte count (bytes / 4). An estimate: show it labelled as one.
pub fn est_tokens(bytes: u64) -> u64 {
    bytes / 4
}

/// Bytes per token, times ten, for a kind of content. Terminal and code output is punctuation- and number-heavy and
/// tokenizes denser than prose (about 4 bytes per token), so one ratio per content kind beats a fixed 4. Still an
/// estimate (the real tokenizer is not available offline): the byte counts are the exact figures.
fn bytes_per_token_x10(kind: &str) -> u64 {
    match kind {
        "git-status" | "git-branch" => 32,
        "git-diff" | "cargo-build" | "cargo-test" => 30,
        "git-log" | "read" | "generic" => 35,
        // Measured: 7,758 bytes of descriptions left out was 2,607 tokens.
        "skill-list" => 30,
        // Prose.
        "reply" => 40,
        _ => 35,
    }
}

/// Estimated tokens for `bytes` of the given content kind (a filter id, or `"read"` for a refused file read).
pub fn est_tokens_for(kind: &str, bytes: u64) -> u64 {
    bytes.saturating_mul(10) / bytes_per_token_x10(kind)
}

/// A ledger line.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Filter(FilterRun),
    Turn { ts: u64, session: String, model: String, usage: TurnUsage },
    /// A `Read` refused because the model already had those lines (X9.1). `bytes` is an estimate of what was avoided.
    ReadDedup { ts: u64, session: String, path: String, bytes: u64 },
    /// A new session that listed some skills by name only. `bytes` is the descriptions left out, which every request in
    /// the session does without.
    SkillList { ts: u64, session: String, bytes: u64 },
    /// A turn answered under the terse-reply rules. `bytes` is the reply text it did write, from which the saving is
    /// estimated ([`terse_saved_tokens`]).
    Terse { ts: u64, session: String, bytes: u64 },
    /// A session gained (`on`) or lost a tag: [`TAG_TERSE`], [`TAG_REMOTE`], [`TAG_RETRO`]. See [`tag_spans`].
    Tag { ts: u64, session: String, tag: String, on: bool },
    /// What one model used in a `claude` run of ccx's own (`what`: [`RUN_RETRO`] or [`RUN_SKILL_EVAL`]). Those runs
    /// keep no history, so this is the only record of their tokens. `runs` is 1 on one line per run and 0 on the
    /// lines of its other models, so runs can be counted.
    Background { ts: u64, what: String, model: String, runs: u64, usage: TurnUsage },
}

/// A retro (`ccx_workflow::retro`).
pub const RUN_RETRO: &str = "retro";
/// One of the three runs of a skill evaluation (`ccx_workflow::skill_eval`).
pub const RUN_SKILL_EVAL: &str = "skill_eval";

/// What a finished `claude -p --output-format json` run used, per model, from the result object it prints:
/// `modelUsage`, else the run's `usage` under `model`. Empty when it used nothing or `stdout` is not such an object.
/// Failed runs report usage too.
pub fn run_usage(stdout: &str, model: &str) -> Vec<(String, TurnUsage)> {
    let Ok(v) = serde_json::from_str::<Value>(stdout.trim()) else { return Vec::new() };
    let n = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0);
    let mut out: Vec<(String, TurnUsage)> = v["modelUsage"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, m)| (name.clone(), TurnUsage { input: n(m, "inputTokens"), output: n(m, "outputTokens"), cache_write: n(m, "cacheCreationInputTokens"), cache_read: n(m, "cacheReadInputTokens"), cost_usd: m["costUSD"].as_f64().unwrap_or(0.0), duration_ms: 0 }))
        .collect();
    if out.is_empty() {
        let u = &v["usage"];
        out.push((model.to_owned(), TurnUsage { input: n(u, "input_tokens"), output: n(u, "output_tokens"), cache_write: n(u, "cache_creation_input_tokens"), cache_read: n(u, "cache_read_input_tokens"), cost_usd: v["total_cost_usd"].as_f64().unwrap_or(0.0), duration_ms: 0 }));
    }
    out.retain(|(_, u)| u.prompt_tokens() > 0 || u.output > 0);
    out
}

/// Append the usage of one background run (nothing for a run that used no tokens).
pub fn record_run(path: &Path, what: &str, stdout: &str, model: &str) -> std::io::Result<()> {
    let ts = now();
    for (i, (model, usage)) in run_usage(stdout, model).into_iter().enumerate() {
        append(path, &Entry::Background { ts, what: what.to_owned(), model, runs: u64::from(i == 0), usage })?;
    }
    Ok(())
}

/// The [`Entry::Background`] lines of the ledger and of the file it last rotated out, oldest first, so a rotation
/// does not drop them from the token history.
pub fn background_runs(path: &Path) -> Vec<Entry> {
    let mut v = read(&path.with_extension("1.jsonl"));
    v.extend(read(path));
    v.retain(|e| matches!(e, Entry::Background { .. }));
    v
}

/// The session ran under the terse-reply rules (from process start; a respawn under other settings turns it off).
pub const TAG_TERSE: &str = "terse";
/// Remote Control was on.
pub const TAG_REMOTE: &str = "rc";
/// A retro was suggested for the session (a mark, with no end).
pub const TAG_RETRO: &str = "retro-suggested";

/// One stretch during which a session carried a tag. `end` is `None` while it still does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSpan {
    pub tag: String,
    pub start: u64,
    pub end: Option<u64>,
}

/// Tag spans per session id, oldest first. A repeated "on" while the tag is open and an "off" while it is not are
/// ignored, so writers need not track state.
pub fn tag_spans(entries: &[Entry]) -> BTreeMap<String, Vec<TagSpan>> {
    let mut out: BTreeMap<String, Vec<TagSpan>> = BTreeMap::new();
    for e in entries {
        let Entry::Tag { ts, session, tag, on } = e else { continue };
        let spans = out.entry(session.clone()).or_default();
        let open = spans.iter_mut().rev().find(|s| s.tag == *tag && s.end.is_none());
        match (on, open) {
            (true, None) => spans.push(TagSpan { tag: tag.clone(), start: *ts, end: None }),
            (false, Some(s)) => s.end = Some((*ts).max(s.start)),
            _ => {}
        }
    }
    out
}

impl Entry {
    pub fn to_line(&self) -> String {
        let v = match self {
            Entry::Filter(f) => {
                let mut v = json!({ "kind": "filter", "ts": f.ts, "filter": f.filter, "raw": f.raw_bytes, "filtered": f.filtered_bytes, "exit": f.exit });
                if let Some(agent) = &f.agent {
                    v["agent"] = agent.as_str().into();
                }
                if let Some(session) = &f.session {
                    v["session"] = session.as_str().into();
                }
                v
            }
            Entry::ReadDedup { ts, session, path, bytes } => json!({ "kind": "read_dedup", "ts": ts, "session": session, "path": path, "bytes": bytes }),
            Entry::SkillList { ts, session, bytes } => json!({ "kind": "skill_list", "ts": ts, "session": session, "bytes": bytes }),
            Entry::Terse { ts, session, bytes } => json!({ "kind": "terse", "ts": ts, "session": session, "bytes": bytes }),
            Entry::Tag { ts, session, tag, on } => json!({ "kind": "tag", "ts": ts, "session": session, "tag": tag, "on": on }),
            Entry::Background { ts, what, model, runs, usage } => {
                let mut v = usage.to_json();
                v["kind"] = "background".into();
                v["ts"] = (*ts).into();
                v["what"] = what.as_str().into();
                v["model"] = model.as_str().into();
                v["runs"] = (*runs).into();
                v
            }
            Entry::Turn { ts, session, model, usage } => {
                let mut v = usage.to_json();
                v["kind"] = "turn".into();
                v["ts"] = (*ts).into();
                v["session"] = session.as_str().into();
                v["model"] = model.as_str().into();
                v
            }
        };
        v.to_string()
    }

    /// `None` for blank, broken or unknown lines (a later version may add kinds).
    pub fn parse(line: &str) -> Option<Entry> {
        let v: Value = serde_json::from_str(line.trim()).ok()?;
        let ts = v["ts"].as_u64().unwrap_or(0);
        match v["kind"].as_str()? {
            "filter" => Some(Entry::Filter(FilterRun {
                ts,
                filter: v["filter"].as_str()?.to_owned(),
                raw_bytes: v["raw"].as_u64().unwrap_or(0),
                filtered_bytes: v["filtered"].as_u64().unwrap_or(0),
                exit: v["exit"].as_i64().unwrap_or(0) as i32,
                agent: v["agent"].as_str().map(str::to_owned),
                session: v["session"].as_str().map(str::to_owned),
            })),
            "turn" => Some(Entry::Turn { ts, session: v["session"].as_str().unwrap_or("").to_owned(), model: v["model"].as_str().unwrap_or("").to_owned(), usage: TurnUsage::from_json(&v) }),
            "background" => Some(Entry::Background { ts, what: v["what"].as_str()?.to_owned(), model: v["model"].as_str().unwrap_or("").to_owned(), runs: v["runs"].as_u64().unwrap_or(0), usage: TurnUsage::from_json(&v) }),
            "read_dedup" => Some(Entry::ReadDedup { ts, session: v["session"].as_str().unwrap_or("").to_owned(), path: v["path"].as_str()?.to_owned(), bytes: v["bytes"].as_u64().unwrap_or(0) }),
            "skill_list" => Some(Entry::SkillList { ts, session: v["session"].as_str().unwrap_or("").to_owned(), bytes: v["bytes"].as_u64().unwrap_or(0) }),
            "terse" => Some(Entry::Terse { ts, session: v["session"].as_str().unwrap_or("").to_owned(), bytes: v["bytes"].as_u64().unwrap_or(0) }),
            "tag" => Some(Entry::Tag { ts, session: v["session"].as_str()?.to_owned(), tag: v["tag"].as_str()?.to_owned(), on: v["on"].as_bool().unwrap_or(true) }),
            _ => None,
        }
    }
}

/// Turns of the sessions with and without one tag.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TagSide {
    pub sessions: u64,
    pub turns: u64,
    pub output: u64,
    pub cost_usd: f64,
}

impl TagSide {
    fn add(&mut self, u: &TurnUsage) {
        self.turns += 1;
        self.output = self.output.saturating_add(u.output);
        self.cost_usd += u.cost_usd;
    }

    pub fn output_per_turn(&self) -> Option<u64> {
        (self.turns > 0).then(|| self.output / self.turns)
    }

    pub fn cost_per_turn(&self) -> Option<f64> {
        (self.turns > 0).then(|| self.cost_usd / self.turns as f64)
    }
}

/// One tag's analytics: the turns at or after `since` of sessions that carried it, against the rest. Sessions differ
/// in the work they did, so the sides show where to look, not what the tag caused.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TagStat {
    pub tag: String,
    pub with: TagSide,
    pub without: TagSide,
}

/// [`TagStat`] for each of [`TAG_TERSE`], [`TAG_REMOTE`] and [`TAG_RETRO`], in that order. A session counts as tagged
/// if it ever carried the tag.
pub fn tag_stats(entries: &[Entry], since: u64) -> Vec<TagStat> {
    let spans = tag_spans(entries);
    let mut stats: Vec<TagStat> = [TAG_TERSE, TAG_REMOTE, TAG_RETRO].iter().map(|t| TagStat { tag: (*t).to_owned(), ..Default::default() }).collect();
    let mut seen: BTreeMap<&str, ()> = BTreeMap::new();
    for e in entries {
        let Entry::Turn { ts, session, usage, .. } = e else { continue };
        if *ts < since {
            continue;
        }
        let first = seen.insert(session, ()).is_none();
        for st in &mut stats {
            let side = if spans.get(session).is_some_and(|l| l.iter().any(|s| s.tag == st.tag)) { &mut st.with } else { &mut st.without };
            side.add(usage);
            side.sessions += u64::from(first);
        }
    }
    stats
}

/// Output-filter savings over a set of runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterSummary {
    pub runs: u64,
    pub raw_bytes: u64,
    pub filtered_bytes: u64,
    /// Per filter id: (runs, raw bytes, filtered bytes).
    pub per_filter: BTreeMap<String, (u64, u64, u64)>,
}

impl FilterSummary {
    pub fn add(&mut self, f: &FilterRun) {
        self.runs += 1;
        self.raw_bytes = self.raw_bytes.saturating_add(f.raw_bytes);
        self.filtered_bytes = self.filtered_bytes.saturating_add(f.filtered_bytes);
        let e = self.per_filter.entry(f.filter.clone()).or_default();
        e.0 += 1;
        e.1 = e.1.saturating_add(f.raw_bytes);
        e.2 = e.2.saturating_add(f.filtered_bytes);
    }

    pub fn saved_bytes(&self) -> u64 {
        self.raw_bytes.saturating_sub(self.filtered_bytes)
    }

    /// Estimated tokens kept out of the context, using each filter's own bytes-per-token ratio.
    pub fn est_tokens_saved(&self) -> u64 {
        self.per_filter.iter().map(|(k, (_, raw, filt))| est_tokens_for(k, raw.saturating_sub(*filt))).fold(0, u64::saturating_add)
    }
}

/// Refused reads at or after `since`: (count, estimated bytes avoided), and the latest `n` as (ts, path, bytes), newest first.
pub fn read_dedup_summary(entries: &[Entry], since: u64, n: usize) -> (u64, u64, Vec<(u64, String, u64)>) {
    let (mut c, mut b, mut recent) = (0, 0, Vec::new());
    for e in entries.iter().rev() {
        if let Entry::ReadDedup { ts, path, bytes, .. } = e {
            if *ts >= since {
                c += 1;
                b = u64::saturating_add(b, *bytes);
                if recent.len() < n {
                    recent.push((*ts, path.clone(), *bytes));
                }
            }
        }
    }
    (c, b, recent)
}

/// New sessions with a shortened skill list at or after `since`: (sessions, bytes left out).
pub fn skill_list_summary(entries: &[Entry], since: u64) -> (u64, u64) {
    entries.iter().fold((0, 0), |(n, b), e| match e {
        Entry::SkillList { ts, bytes, .. } if *ts >= since => (n + 1, u64::saturating_add(b, *bytes)),
        _ => (n, b),
    })
}

/// Terse turns at or after `since`: (turns, reply text bytes written).
pub fn terse_summary(entries: &[Entry], since: u64) -> (u64, u64) {
    entries.iter().fold((0, 0), |(n, b), e| match e {
        Entry::Terse { ts, bytes, .. } if *ts >= since => (n + 1, u64::saturating_add(b, *bytes)),
        _ => (n, b),
    })
}

/// How much shorter terse replies were than plain ones, in percent of output tokens (docs/findings/measurements.md,
/// "Terse replies").
pub const TERSE_CUT_PCT: u64 = 18;

/// Estimated output tokens not written, given the reply bytes that were. A projection of the measured cut onto reply
/// text only (tool calls and thinking are left out), not a measurement of these turns.
pub fn terse_saved_tokens(bytes: u64) -> u64 {
    est_tokens_for("reply", bytes).saturating_mul(TERSE_CUT_PCT) / (100 - TERSE_CUT_PCT)
}

/// `%APPDATA%\ccx\ledger.jsonl`.
pub fn default_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("ledger.jsonl"))
}

/// Past this size the file is moved to `ledger.1.jsonl` (replacing an older one) and a new file is started.
pub const ROTATE_BYTES: u64 = 4 * 1024 * 1024;

/// Append one line. Lines are short and written with one `write_all` in append mode, so concurrent writers (several
/// `ccx filter` runs, the app) do not interleave inside a line.
pub fn append(path: &Path, e: &Entry) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > ROTATE_BYTES) {
        let _ = std::fs::rename(path, path.with_extension("1.jsonl"));
    }
    let mut f = std::fs::OpenOptions::new().create(true).read(true).append(true).open(path)?;
    // A line a crash cut short is ended first, or this one would be lost with it.
    let mut last = [b'\n'];
    if f.seek(SeekFrom::End(-1)).is_ok() {
        f.read_exact(&mut last)?;
    }
    let mut line = if last == [b'\n'] { e.to_line() } else { format!("\n{}", e.to_line()) };
    line.push('\n');
    f.write_all(line.as_bytes())
}

/// Every entry in the file (missing file = none), oldest first. A damaged line loses only itself.
pub fn read(path: &Path) -> Vec<Entry> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).lines().filter_map(Entry::parse).collect()).unwrap_or_default()
}

/// Filter savings of the runs at or after `since` (unix seconds; 0 = all).
pub fn filter_summary(entries: &[Entry], since: u64) -> FilterSummary {
    let mut s = FilterSummary::default();
    for e in entries {
        if let Entry::Filter(f) = e {
            if f.ts >= since {
                s.add(f);
            }
        }
    }
    s
}

/// Output-filter savings for one agent at or after `since`. Unattributed older/manual runs are left out.
pub fn filter_summary_for_agent(entries: &[Entry], since: u64, agent: &str) -> FilterSummary {
    let mut s = FilterSummary::default();
    for e in entries {
        if let Entry::Filter(f) = e {
            if f.ts >= since && f.agent.as_deref() == Some(agent) {
                s.add(f);
            }
        }
    }
    s
}

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod background_tests {
    use super::*;

    #[test]
    fn a_runs_usage_is_recorded_per_model_and_survives_a_rotation() {
        let real = include_str!("../../../fixtures/claude/retro_json_schema.json");
        let got = run_usage(real, "sonnet");
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].0.as_str(), got[0].1.input, got[0].1.output, got[0].1.cache_write), ("claude-haiku-5-5", 2, 698, 7657));
        let two = r#"{"modelUsage":{"a":{"inputTokens":1},"b":{"outputTokens":2}}}"#;
        let old = r#"{"is_error":true,"total_cost_usd":0.5,"usage":{"input_tokens":3,"cache_read_input_tokens":4}}"#;
        assert_eq!(run_usage(old, "sonnet")[0].1.cache_read, 4, "a failed run without modelUsage still counts");
        assert!(run_usage("not json", "sonnet").is_empty() && run_usage("{}", "sonnet").is_empty());

        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ledger.jsonl");
        record_run(&p, RUN_RETRO, two, "sonnet").unwrap();
        std::fs::rename(&p, p.with_extension("1.jsonl")).unwrap();
        record_run(&p, RUN_SKILL_EVAL, old, "sonnet").unwrap();
        append(&p, &Entry::SkillList { ts: 1, session: "s".into(), bytes: 1 }).unwrap();
        let runs: Vec<(String, u64)> = background_runs(&p).into_iter().filter_map(|e| match e { Entry::Background { what, runs, .. } => Some((what, runs)), _ => None }).collect();
        assert_eq!(runs, [(RUN_RETRO.to_owned(), 1), (RUN_RETRO.to_owned(), 0), (RUN_SKILL_EVAL.to_owned(), 1)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(input: u64, write: u64, read: u64, out: u64, cost: f64) -> TurnUsage {
        TurnUsage { input, output: out, cache_write: write, cache_read: read, cost_usd: cost, duration_ms: 100 }
    }

    #[test]
    fn skill_list_lines_round_trip_and_add_up_from_a_time() {
        let e = Entry::SkillList { ts: 5, session: "s".into(), bytes: 7758 };
        assert_eq!(Entry::parse(&e.to_line()), Some(e.clone()));
        let all = [e, Entry::SkillList { ts: 9, session: "t".into(), bytes: 100 }];
        assert_eq!(skill_list_summary(&all, 0), (2, 7858));
        assert_eq!(skill_list_summary(&all, 6), (1, 100));
        assert_eq!(est_tokens_for("skill-list", 7758), 2586);
    }

    #[test]
    fn terse_lines_round_trip_and_estimate_the_cut_from_what_was_written() {
        let e = Entry::Terse { ts: 5, session: "s".into(), bytes: 3280 };
        assert_eq!(Entry::parse(&e.to_line()), Some(e.clone()));
        let all = [e, Entry::Terse { ts: 9, session: "t".into(), bytes: 100 }];
        assert_eq!(terse_summary(&all, 0), (2, 3380));
        assert_eq!(terse_summary(&all, 6), (1, 100));
        // 820 tokens written is 82 % of 1,000: 180 not written.
        assert_eq!(terse_saved_tokens(3280), 180);
    }

    #[test]
    fn tag_lines_round_trip_and_fold_into_spans() {
        let tag = |ts, s: &str, t: &str, on| Entry::Tag { ts, session: s.into(), tag: t.into(), on };
        let all = [
            tag(1, "a", TAG_REMOTE, true),
            tag(2, "a", TAG_REMOTE, true),
            tag(3, "a", TAG_TERSE, true),
            tag(5, "a", TAG_REMOTE, false),
            tag(6, "a", TAG_REMOTE, false),
            tag(8, "a", TAG_REMOTE, true),
            tag(4, "b", TAG_RETRO, true),
        ];
        for e in &all {
            assert_eq!(Entry::parse(&e.to_line()).as_ref(), Some(e));
        }
        assert_eq!(Entry::parse(r#"{"kind":"tag","ts":1,"tag":"rc"}"#), None, "no session id");
        let spans = tag_spans(&all);
        let span = |t: &str, start, end| TagSpan { tag: t.into(), start, end };
        assert_eq!(spans["a"], [span("rc", 1, Some(5)), span("terse", 3, None), span("rc", 8, None)]);
        assert_eq!(spans["b"], [span("retro-suggested", 4, None)]);
    }

    #[test]
    fn tag_stats_split_turns_by_whether_the_session_ever_had_the_tag() {
        let tag = |s: &str, t: &str| Entry::Tag { ts: 1, session: s.into(), tag: t.into(), on: true };
        let turn = |ts, s: &str, out, cost_usd| Entry::Turn { ts, session: s.into(), model: "m".into(), usage: TurnUsage { output: out, cost_usd, ..Default::default() } };
        let all = [tag("a", TAG_TERSE), turn(5, "a", 100, 1.0), turn(6, "a", 300, 1.0), turn(7, "b", 600, 4.0), turn(1, "b", 9999, 9.0)];
        let t = &tag_stats(&all, 2)[0];
        assert_eq!(t.tag, "terse");
        assert_eq!(t.with, TagSide { sessions: 1, turns: 2, output: 400, cost_usd: 2.0 });
        assert_eq!((t.with.output_per_turn(), t.without.output_per_turn(), t.without.cost_per_turn()), (Some(200), Some(600), Some(4.0)));
        assert_eq!(tag_stats(&all, 2)[1].with.turns, 0);
        assert_eq!(tag_stats(&all, 2)[1].with.output_per_turn(), None);
    }

    #[test]
    fn session_totals_and_cache_rate() {
        let mut l = SessionLedger::default();
        assert_eq!(l.cache_hit_rate(), None);
        // The two results of fixtures/claude/background_task.jsonl.
        l.push(turn(4, 17_843, 45_120, 153, 0.0040967));
        l.push(turn(4, 419, 33_042, 37, 0.00452982));
        let t = l.totals();
        assert_eq!((t.input, t.cache_write, t.cache_read, t.output), (8, 18_262, 78_162, 190));
        assert!((t.cost_usd - 0.00862652).abs() < 1e-9);
        assert_eq!(t.prompt_tokens(), 96_432);
        let r = l.cache_hit_rate().unwrap();
        assert!((r - 78_162.0 / 96_432.0).abs() < 1e-12);
    }

    #[test]
    fn entries_round_trip() {
        let es = [
            Entry::Filter(FilterRun { ts: 5, filter: "git-log".into(), raw_bytes: 2725, filtered_bytes: 963, exit: 0, agent: None, session: None }),
            Entry::Filter(FilterRun { ts: 6, filter: "cargo-test".into(), raw_bytes: 10, filtered_bytes: 10, exit: -1, agent: Some("codex".into()), session: Some("thread-1".into()) }),
            Entry::ReadDedup { ts: 8, session: "s".into(), path: "C:/p/a.rs".into(), bytes: 4096 },
            Entry::Turn { ts: 7, session: "s".into(), model: "claude-haiku-5-5".into(), usage: turn(1, 2, 3, 4, 0.5) },
        ];
        for e in es {
            assert_eq!(Entry::parse(&e.to_line()), Some(e));
        }
        assert_eq!(Entry::parse(""), None);
        assert_eq!(Entry::parse("{\"kind\":\"later\"}"), None);
        assert_eq!(Entry::parse("not json"), None);
        let legacy = Entry::parse(r#"{"kind":"filter","ts":1,"filter":"git-log","raw":20,"filtered":10,"exit":0}"#).unwrap();
        assert!(matches!(legacy, Entry::Filter(FilterRun { agent: None, session: None, .. })), "{legacy:?}");
    }

    #[test]
    fn filter_savings_can_be_scoped_to_an_agent() {
        let run = |ts, agent: Option<&str>, raw, filtered| Entry::Filter(FilterRun { ts, filter: "git-log".into(), raw_bytes: raw, filtered_bytes: filtered, exit: 0, agent: agent.map(str::to_owned), session: agent.map(|_| "session".into()) });
        let entries = [run(10, Some("codex"), 4000, 1000), run(11, Some("claude"), 2000, 500), run(12, None, 1000, 250)];
        let codex = filter_summary_for_agent(&entries, 0, "codex");
        assert_eq!((codex.runs, codex.raw_bytes, codex.filtered_bytes, codex.saved_bytes()), (1, 4000, 1000, 3000));
        let recent = filter_summary_for_agent(&entries, 11, "codex");
        assert_eq!((recent.runs, recent.saved_bytes()), (0, 0));
        assert_eq!(filter_summary(&entries, 0).runs, 3, "the existing all-agent view still includes legacy records");
    }

    #[test]
    fn file_append_read_and_summary() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("ledger.jsonl");
        assert!(read(&p).is_empty());
        let run = |ts, f: &str, raw, filtered| Entry::Filter(FilterRun { ts, filter: f.into(), raw_bytes: raw, filtered_bytes: filtered, exit: 0, agent: None, session: None });
        append(&p, &run(10, "git-log", 4000, 1000)).unwrap();
        append(&p, &Entry::Turn { ts: 11, session: "s".into(), model: "m".into(), usage: turn(1, 0, 0, 1, 0.0) }).unwrap();
        append(&p, &run(20, "git-log", 400, 400)).unwrap();
        append(&p, &run(30, "cargo-test", 2000, 200)).unwrap();
        std::fs::write(&p, std::fs::read_to_string(&p).unwrap() + "garbage\n").unwrap();
        let es = read(&p);
        assert_eq!(es.len(), 4);
        let all = filter_summary(&es, 0);
        assert_eq!((all.runs, all.raw_bytes, all.filtered_bytes), (3, 6400, 1600));
        // git-log: 3000 saved bytes at 3.5 per token; cargo-test: 1800 at 3.0.
        assert_eq!(all.est_tokens_saved(), 857 + 600);
        assert_eq!(all.per_filter["git-log"], (2, 4400, 1400));
        let recent = filter_summary(&es, 20);
        assert_eq!((recent.runs, recent.saved_bytes()), (2, 1800));
    }

    #[test]
    fn rotates_when_large() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("ledger.jsonl");
        std::fs::write(&p, vec![b'x'; ROTATE_BYTES as usize + 1]).unwrap();
        append(&p, &Entry::Filter(FilterRun { ts: 1, filter: "generic".into(), raw_bytes: 1, filtered_bytes: 1, exit: 0, agent: None, session: None })).unwrap();
        assert_eq!(read(&p).len(), 1);
        assert!(d.path().join("ledger.1.jsonl").is_file());
    }
}
