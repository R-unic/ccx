//! Time-breakdown scanner (docs/roadmap/speed.md, V0.1): where the wall-clock time of recorded sessions goes, so the
//! V-series items are ranked by a measurement and not a guess.
//!
//! Pure and read-only: one transcript text in, [`Speed`] out. Every gap between two consecutive main-thread events is
//! attributed to the event that ends it: an assistant line ends a *model* gap, a tool result ends a *tool* gap, a user
//! prompt ends an *idle* (human) gap. Gaps over [`AWAY_MS`] are *away* time (lunch, overnight) and left out of wall time.
//!
//! Limits, stated so nobody over-claims: the transcript has no permission-request record, so approval wait is inside the
//! tool bucket (the report splits it out only as "slow tool calls", not as a fact); and a model gap is time to first block
//! plus generation, because the CLI writes a block when it completes. Time to first token alone is not recoverable here.
//! Both are measured as turns run instead (V0.3, `turns.jsonl`), which [`live_report`] summarises.

use serde_json::Value;
use std::collections::HashMap;

/// A gap longer than this is the user being away, not work or thinking time.
pub const AWAY_MS: u64 = 30 * 60 * 1000;

/// Read-only tools: two calls of these in a row, one per turn, are candidates for one parallel turn.
const PARALLEL_SAFE: [&str; 3] = ["Read", "Grep", "Glob"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Speed {
    pub sessions: u64,
    /// Real user prompts.
    pub prompts: u64,
    pub model_ms: u64,
    pub tool_ms: u64,
    /// Human wait: from the model finishing (or a tool result) to the next prompt, under [`AWAY_MS`].
    pub idle_ms: u64,
    /// Gaps over [`AWAY_MS`], excluded from wall time.
    pub away_ms: u64,
    /// Per tool name: each call's latency (use to result), ms.
    pub tool_by_name: HashMap<String, Vec<u64>>,
    /// Per Bash command prefix (see [`bash_prefix`]): each call's latency, ms.
    pub bash_by_prefix: HashMap<String, Vec<u64>>,
    /// Adjacent single-call turns where both calls are read-only (could have been one turn).
    pub serial_pairs: u64,
    /// Every turn that made exactly one tool call (the pool `serial_pairs` is drawn from).
    pub single_call_turns: u64,
    /// Turns that made two or more tool calls (parallelism already in use).
    pub parallel_turns: u64,
}

impl Speed {
    /// Wall time without away gaps.
    pub fn wall_ms(&self) -> u64 {
        self.model_ms + self.tool_ms + self.idle_ms
    }
    pub fn merge(&mut self, o: &Speed) {
        self.sessions += o.sessions;
        self.prompts += o.prompts;
        self.model_ms += o.model_ms;
        self.tool_ms += o.tool_ms;
        self.idle_ms += o.idle_ms;
        self.away_ms += o.away_ms;
        self.serial_pairs += o.serial_pairs;
        self.single_call_turns += o.single_call_turns;
        self.parallel_turns += o.parallel_turns;
        for (k, v) in &o.tool_by_name {
            self.tool_by_name.entry(k.clone()).or_default().extend_from_slice(v);
        }
        for (k, v) in &o.bash_by_prefix {
            self.bash_by_prefix.entry(k.clone()).or_default().extend_from_slice(v);
        }
    }
}

/// Milliseconds since the Unix epoch of an RFC 3339 UTC stamp like `2026-11-03T21:34:17.736Z`.
pub fn parse_ts(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d, hh, mm, ss) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let frac = match s.get(19..) {
        Some(r) if r.starts_with('.') => {
            let digits: String = r[1..].chars().take_while(char::is_ascii_digit).take(3).collect();
            format!("{digits:0<3}").parse::<i64>().ok()?
        }
        _ => 0,
    };
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(((days * 24 + hh) * 60 + mm) * 60_000 + ss * 1000 + frac).ok()
}

/// The part of a Bash command that names what it runs: `cargo test`, `git status`, `ls`. Leading `cd x &&` and `rtk` are skipped.
pub fn bash_prefix(cmd: &str) -> String {
    let mut c = cmd.trim();
    while let Some(rest) = c.strip_prefix("cd ") {
        match rest.split_once("&&").or_else(|| rest.split_once(';')) {
            Some((_, after)) => c = after.trim().trim_start_matches("&&").trim(),
            None => break,
        }
    }
    let mut it = c.split_whitespace().skip_while(|w| *w == "rtk" || *w == "proxy" || w.contains('=') && !w.starts_with('-'));
    let Some(first) = it.next() else { return String::new() };
    let first = first.rsplit(['/', '\\']).next().unwrap_or(first).trim_end_matches(".exe");
    const TWO_WORD: [&str; 12] = ["cargo", "git", "npm", "pnpm", "yarn", "dotnet", "go", "docker", "gh", "pip", "make", "gradle"];
    if TWO_WORD.contains(&first) {
        if let Some(second) = it.next().filter(|w| !w.starts_with('-') && w.chars().all(|c| c.is_alphanumeric() || c == '-' || c == ':')) {
            return format!("{first} {second}");
        }
    }
    first.to_owned()
}

/// Scan one transcript (the text of a `.jsonl`).
pub fn scan(transcript: &str) -> Speed {
    let mut sp = Speed { sessions: 1, ..Default::default() };
    // Open tool calls: id -> (tool name, bash prefix, ts of the assistant line).
    let mut open: HashMap<String, (String, Option<String>, u64)> = HashMap::new();
    let mut prev: Option<u64> = None;
    // Assistant messages since the last prompt, in order: (message id, tool names).
    let mut turn_calls: Vec<(String, Vec<String>)> = Vec::new();

    let flush = |sp: &mut Speed, turns: &mut Vec<(String, Vec<String>)>| {
        let mut last: Option<&Vec<String>> = None;
        for (_, calls) in turns.iter() {
            match calls.len() {
                0 => last = None,
                1 => {
                    sp.single_call_turns += 1;
                    if calls[0] != "" && PARALLEL_SAFE.contains(&calls[0].as_str()) && last.is_some_and(|l| PARALLEL_SAFE.contains(&l[0].as_str())) {
                        sp.serial_pairs += 1;
                    }
                    last = Some(calls);
                }
                _ => {
                    sp.parallel_turns += 1;
                    last = None;
                }
            }
        }
        turns.clear();
    };

    for line in transcript.lines() {
        // Only user and assistant lines carry what is measured; skip the rest without parsing.
        if !(line.contains("\"type\":\"user\"") || line.contains("\"type\":\"assistant\"")) || line.contains("\"type\":\"attachment\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let kind = v["type"].as_str().unwrap_or("");
        if (kind != "user" && kind != "assistant") || v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let Some(ts) = v["timestamp"].as_str().and_then(parse_ts) else { continue };
        let gap = prev.map_or(0, |p| ts.saturating_sub(p));
        let content = &v["message"]["content"];
        let blocks = content.as_array();

        if kind == "assistant" {
            let id = v["message"]["id"].as_str().unwrap_or("").to_owned();
            let mut names = Vec::new();
            for b in blocks.into_iter().flatten() {
                if b["type"] == "tool_use" {
                    let name = b["name"].as_str().unwrap_or("").to_owned();
                    let prefix = (name == "Bash").then(|| bash_prefix(b["input"]["command"].as_str().unwrap_or("")));
                    if let Some(i) = b["id"].as_str() {
                        open.insert(i.to_owned(), (name.clone(), prefix, ts));
                    }
                    names.push(name);
                }
            }
            match turn_calls.last_mut() {
                Some((last_id, calls)) if !id.is_empty() && *last_id == id => calls.extend(names),
                _ => turn_calls.push((id, names)),
            }
            add(&mut sp, Bucket::Model, gap);
        } else if blocks.is_some_and(|a| a.iter().any(|b| b["type"] == "tool_result")) {
            for b in blocks.into_iter().flatten().filter(|b| b["type"] == "tool_result") {
                if let Some((name, prefix, t0)) = b["tool_use_id"].as_str().and_then(|i| open.remove(i)) {
                    let lat = ts.saturating_sub(t0);
                    if lat <= AWAY_MS {
                        sp.tool_by_name.entry(name).or_default().push(lat);
                        if let Some(p) = prefix.filter(|p| !p.is_empty()) {
                            sp.bash_by_prefix.entry(p).or_default().push(lat);
                        }
                    }
                }
            }
            add(&mut sp, Bucket::Tool, gap);
        } else if let Some(text) = prompt_text(content) {
            if !text.is_empty() {
                sp.prompts += 1;
                flush(&mut sp, &mut turn_calls);
                add(&mut sp, Bucket::Idle, gap);
            }
        } else {
            continue;
        }
        prev = Some(ts);
    }
    flush(&mut sp, &mut turn_calls);
    sp
}

enum Bucket {
    Model,
    Tool,
    Idle,
}

fn add(sp: &mut Speed, b: Bucket, gap: u64) {
    if gap > AWAY_MS {
        sp.away_ms += gap;
        return;
    }
    match b {
        Bucket::Model => sp.model_ms += gap,
        Bucket::Tool => sp.tool_ms += gap,
        Bucket::Idle => sp.idle_ms += gap,
    }
}

/// Real user words (not slash-command wrappers, reminders or interrupts), `None` for anything else.
fn prompt_text(c: &Value) -> Option<String> {
    let text = match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    let t = text.trim();
    (!t.is_empty() && !t.starts_with('<') && !t.starts_with("[Request interrupted") && !t.starts_with("Caveat:")).then(|| t.to_owned())
}

/// Scan every transcript under `dir` (subagent folders skipped, files over 20 MB skipped as the quality scanner does).
pub fn scan_dir(dir: &std::path::Path) -> Speed {
    let mut total = Speed::default();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "subagents") {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| x == "jsonl") && e.metadata().is_ok_and(|m| m.len() < 20_000_000) {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    total.merge(&scan(&t));
                }
            }
        }
    }
    total
}

/// Median and 95th percentile of a latency list, ms.
pub fn median_p95(v: &[u64]) -> (u64, u64) {
    if v.is_empty() {
        return (0, 0);
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    (s[s.len() / 2], s[((s.len() * 95).div_ceil(100)).saturating_sub(1).min(s.len() - 1)])
}

fn secs(ms: u64) -> String {
    let s = ms as f64 / 1000.0;
    if s >= 3600.0 {
        format!("{:.1} h", s / 3600.0)
    } else if s >= 60.0 {
        format!("{:.1} min", s / 60.0)
    } else {
        format!("{s:.1} s")
    }
}

/// The report: share of wall time per bucket, slowest tools and Bash prefixes, serial-call candidates.
pub fn report(sp: &Speed) -> String {
    let wall = sp.wall_ms().max(1);
    let pct = |ms: u64| 100.0 * ms as f64 / wall as f64;
    let mut s = format!("{} sessions, {} prompts, {} wall time (away gaps over 30 min excluded: {})\n\n", sp.sessions, sp.prompts, secs(sp.wall_ms()), secs(sp.away_ms));
    s.push_str(&format!("{:<34} {:>10} {:>7}\n", "bucket", "time", "share"));
    for (name, ms) in [("model (first block + generation)", sp.model_ms), ("tools (incl. permission waits)", sp.tool_ms), ("human wait (between turns)", sp.idle_ms)] {
        s.push_str(&format!("{name:<34} {:>10} {:>6.1}%\n", secs(ms), pct(ms)));
    }
    let mut tools: Vec<(&String, &Vec<u64>)> = sp.tool_by_name.iter().collect();
    tools.sort_by_key(|(_, v)| std::cmp::Reverse(v.iter().sum::<u64>()));
    s.push_str(&format!("\n{:<24} {:>7} {:>10} {:>9} {:>9}\n", "tool", "calls", "total", "median", "p95"));
    for (n, v) in tools.iter().take(10) {
        let (m, p) = median_p95(v);
        s.push_str(&format!("{n:<24} {:>7} {:>10} {:>9} {:>9}\n", v.len(), secs(v.iter().sum()), secs(m), secs(p)));
    }
    let mut pre: Vec<(&String, &Vec<u64>)> = sp.bash_by_prefix.iter().collect();
    pre.sort_by_key(|(_, v)| std::cmp::Reverse(v.iter().sum::<u64>()));
    s.push_str(&format!("\n{:<24} {:>7} {:>10} {:>9} {:>9}\n", "bash prefix (top 10)", "calls", "total", "median", "p95"));
    for (n, v) in pre.iter().take(10) {
        let (m, p) = median_p95(v);
        s.push_str(&format!("{n:<24} {:>7} {:>10} {:>9} {:>9}\n", v.len(), secs(v.iter().sum()), secs(m), secs(p)));
    }
    let multi = sp.parallel_turns;
    let tool_turns = sp.single_call_turns + multi;
    s.push_str(&format!(
        "\nserial candidates: {} adjacent single read-only calls (Read/Grep/Glob) that could be one turn; {} of {} tool turns already parallel\n",
        sp.serial_pairs, multi, tool_turns
    ));
    s.push_str("\nnote: permission wait is inside the tool bucket (no request record in transcripts); the model bucket cannot separate time to first token. The live turns below have both.\n");
    s
}

/// The buckets of a `turns.jsonl` line, in the order a turn goes through them.
const LIVE_BUCKETS: [(&str, &str); 6] = [
    ("first_token", "model: until the first token"),
    ("thinking", "model: thinking"),
    ("model", "model: the rest"),
    ("tool", "tools running"),
    ("permission", "waiting: approvals"),
    ("question", "waiting: questions and plans"),
];

/// The report on live turns (V0.3), from the lines of `turns.jsonl`. Lines that do not parse are skipped.
pub fn live_report(jsonl: &str) -> String {
    let turns: Vec<Value> = jsonl.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).filter(Value::is_object).collect();
    if turns.is_empty() {
        return "live turns: none recorded yet (Settings > Code > Turn timing)\n".to_owned();
    }
    let ms = |t: &Value, k: &str| t[k].as_u64().unwrap_or(0);
    let sums = LIVE_BUCKETS.map(|(k, _)| turns.iter().map(|t| ms(t, k)).sum::<u64>());
    let all = sums.iter().sum::<u64>().max(1);
    let failed = turns.iter().filter(|t| t["error"] == true).count();
    let mut s = format!("live turns recorded by ccx: {} ({failed} failed or stopped)\n\n", turns.len());
    s.push_str(&format!("{:<34} {:>10} {:>7}\n", "bucket", "time", "share"));
    for ((_, name), sum) in LIVE_BUCKETS.iter().zip(sums) {
        s.push_str(&format!("{name:<34} {:>10} {:>6.1}%\n", secs(sum), 100.0 * sum as f64 / all as f64));
    }
    let first: Vec<u64> = turns.iter().map(|t| ms(t, "first_token")).collect();
    let (m, p) = median_p95(&first);
    s.push_str(&format!("\ntime to first token: median {}, p95 {}\n", secs(m), secs(p)));
    let mut asks: HashMap<&str, Vec<u64>> = HashMap::new();
    for a in turns.iter().filter_map(|t| t["asks"].as_array()).flatten() {
        if let Some(tool) = a[0].as_str() {
            asks.entry(tool).or_default().push(a[1].as_u64().unwrap_or(0));
        }
    }
    if !asks.is_empty() {
        let mut asks: Vec<(&str, Vec<u64>)> = asks.into_iter().collect();
        asks.sort_by_key(|(n, v)| (std::cmp::Reverse(v.iter().sum::<u64>()), *n));
        s.push_str(&format!("\n{:<24} {:>7} {:>10} {:>9} {:>9}\n", "asked for", "times", "waited", "median", "p95"));
        for (n, v) in asks.iter().take(10) {
            let (m, p) = median_p95(v);
            s.push_str(&format!("{n:<24} {:>7} {:>10} {:>9} {:>9}\n", v.len(), secs(v.iter().sum()), secs(m), secs(p)));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ts(sec: u64) -> String {
        format!("2026-12-06T10:{:02}:{:02}.000Z", sec / 60, sec % 60)
    }
    fn call(at: u64, msg: &str, id: &str, name: &str, input: Value) -> String {
        json!({ "type": "assistant", "timestamp": ts(at), "message": { "id": msg, "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }] } }).to_string()
    }
    fn res(at: u64, id: &str) -> String {
        json!({ "type": "user", "timestamp": ts(at), "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": "ok" }] } }).to_string()
    }
    fn user(at: u64, t: &str) -> String {
        json!({ "type": "user", "timestamp": ts(at), "message": { "content": t } }).to_string()
    }
    fn say(at: u64, msg: &str) -> String {
        json!({ "type": "assistant", "timestamp": ts(at), "message": { "id": msg, "content": [{ "type": "text", "text": "done" }] } }).to_string()
    }
    fn s(lines: &[String]) -> Speed {
        scan(&lines.join("\n"))
    }

    #[test]
    fn timestamps_parse_to_epoch_ms() {
        assert_eq!(parse_ts("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_ts("1970-01-01T00:00:01.5Z"), Some(1500));
        assert_eq!(parse_ts("2000-03-01T00:00:00.000Z"), Some(951_868_800_000));
        assert_eq!(parse_ts("2026-11-03T21:34:17.736Z"), Some(1_793_741_657_736));
        assert_eq!(parse_ts("garbage"), None);
    }

    #[test]
    fn gaps_go_to_the_bucket_of_the_event_that_ends_them() {
        let sp = s(&[
            user(0, "go"),
            call(5, "m1", "t1", "Bash", json!({ "command": "cd x && cargo test -p a" })),
            res(25, "t1"), // tool: 20 s
            say(28, "m2"), // model: 3 s
            user(100, "next"), // idle: 72 s
        ]);
        assert_eq!((sp.model_ms, sp.tool_ms, sp.idle_ms, sp.away_ms), (8000, 20_000, 72_000, 0));
        assert_eq!(sp.prompts, 2);
        assert_eq!(sp.tool_by_name["Bash"], vec![20_000]);
        assert_eq!(sp.bash_by_prefix["cargo test"], vec![20_000]);
    }

    #[test]
    fn long_gaps_are_away_not_wall_time() {
        let sp = s(&[user(0, "go"), say(2, "m1"), json!({ "type": "user", "timestamp": "2026-12-06T12:00:00.000Z", "message": { "content": "back" } }).to_string()]);
        assert_eq!((sp.idle_ms, sp.model_ms), (0, 2000));
        assert!(sp.away_ms > AWAY_MS);
    }

    #[test]
    fn sidechain_meta_and_wrapper_lines_are_ignored() {
        let side = json!({ "type": "assistant", "isSidechain": true, "timestamp": ts(50), "message": { "id": "x", "content": [] } }).to_string();
        let sp = s(&[user(0, "go"), side, user(10, "<command-name>/x</command-name>"), say(12, "m1")]);
        assert_eq!((sp.model_ms, sp.prompts), (12_000, 1));
    }

    #[test]
    fn serial_read_only_pairs_and_parallel_turns() {
        let sp = s(&[
            user(0, "go"),
            call(1, "a", "1", "Read", json!({})),
            res(2, "1"),
            call(3, "b", "2", "Grep", json!({})),
            res(4, "2"),
            call(5, "c", "3", "Edit", json!({})),
            res(6, "3"),
            call(7, "d", "4", "Read", json!({})),
            res(8, "4"),
        ]);
        assert_eq!((sp.serial_pairs, sp.single_call_turns, sp.parallel_turns), (1, 4, 0));
        // Two calls in one message are one parallel turn.
        let two = json!({ "type": "assistant", "timestamp": ts(2), "message": { "id": "p", "content": [{ "type": "tool_use", "id": "9", "name": "Read", "input": {} }] } }).to_string();
        let sp = s(&[user(0, "go"), call(1, "p", "8", "Read", json!({})), two]);
        assert_eq!((sp.parallel_turns, sp.single_call_turns), (1, 0));
    }

    #[test]
    fn bash_prefixes() {
        assert_eq!(bash_prefix("cd \"C:/x y\" && cargo test -p ccx-filter"), "cargo test");
        assert_eq!(bash_prefix("rtk git status --short"), "git status");
        assert_eq!(bash_prefix("RUST_LOG=1 ls -la"), "ls");
        assert_eq!(bash_prefix("cargo --version"), "cargo");
        assert_eq!(bash_prefix("C:\\bin\\node.exe x.js"), "node");
    }

    #[test]
    fn percentiles() {
        assert_eq!(median_p95(&[]), (0, 0));
        let v: Vec<u64> = (1..=100).collect();
        assert_eq!(median_p95(&v), (51, 95));
    }

    #[test]
    fn live_turns_are_summed_by_bucket_and_waits_by_tool() {
        let turn = |tool: u64, wait: u64, error: bool| json!({ "at": 1, "first_token": 1000, "thinking": 0, "model": 1000, "tool": tool, "permission": wait, "question": 0, "asks": [["Bash", wait]], "error": error }).to_string();
        let r = live_report(&format!("{}\nnot json\n{}\n", turn(2000, 4000, false), turn(0, 2000, true)));
        assert!(r.contains("live turns recorded by ccx: 2 (1 failed or stopped)"), "{r}");
        let line = |name: &str| r.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no {name} in {r}")).split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(line("waiting: approvals"), "waiting: approvals 6.0 s 50.0%");
        assert_eq!(line("tools running"), "tools running 2.0 s 16.7%");
        assert!(line("Bash").starts_with("Bash 2 6.0 s"), "{r}");
        assert!(live_report("").contains("none recorded yet"));
    }
}
