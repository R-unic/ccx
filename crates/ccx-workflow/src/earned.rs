//! Does each of ccx's savers earn its place (W6, no tokens)? The bulk-output refusal, read-dedup and the output filter
//! each hold text back from the model; when a later call fetches it after all, the feature cost a step and saved
//! nothing. The last 30 days of saved sessions are read for both, and one that is undone too often becomes a task for
//! ccx ([`crate::ccx_tasks`]) with its own figures. The guards against clashing sessions are not judged here: a clash
//! that was prevented leaves nothing to count.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use crate::self_audit::Finding;

/// How far back sessions are read: refusals are a few a week.
pub const WINDOW_MS: u64 = 30 * 24 * 3600 * 1000;
/// Fewest firings before a feature is judged.
const MIN_FIRED: u32 = 10;
/// Undone this often (percent of firings), it does not pay: the step it costs is not repaid by the rest. A guess; the
/// audit of 2026-12-26 found 8 of 19 bulk-output refusals undone, and they were changed for it.
const UNDONE_PERCENT: u32 = 40;
/// Times undone, for a task marked done to be filed again.
const MIN_UNDONE: usize = 4;
/// Calls after a bulk-output refusal in which fetching the same files counts against it.
const BULK_CALLS: usize = 6;
/// The same for a refused read.
const READ_CALLS: usize = 3;
/// How the bulk-output refusal reads (`ccx-app`, `bulk_output::reply`, after [`GUARD`]).
const BULK: &str = "Not run: this would print about ";
const GUARD: &str = "[ccx guard]";

/// What one feature did in the sessions read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    pub name: &'static str,
    /// Times it held something back.
    pub fired: u32,
    /// Times that was fetched after all.
    pub undone: u32,
    /// Characters held back and characters then fetched, where the refusal says how big it was (bulk output).
    pub held: u64,
    pub fetched: u64,
    /// What the refusals' extra requests cost, and what keeping the text out saved on the requests after, both in
    /// input-token equivalents ([`weigh`]). `saved` is negative when more was fetched than was held back.
    pub cost: u64,
    pub saved: i64,
    /// When each undoing happened (unix ms).
    pub undone_at: Vec<u64>,
}

/// The three savers, tallied over any number of transcripts.
pub struct Tallies {
    pub bulk: Tally,
    pub dedup: Tally,
    pub filter: Tally,
    /// Calls already counted: a forked or resumed session file repeats its source's.
    seen: HashSet<String>,
}

impl Default for Tallies {
    fn default() -> Self {
        let named = |name| Tally { name, ..Tally::default() };
        Tallies { bulk: named("bulk-output refusal"), dedup: named("read-dedup"), filter: named("output filter"), seen: HashSet::new() }
    }
}

struct Call {
    id: String,
    name: String,
    input: Value,
    result: String,
    error: bool,
    at: u64,
    /// Which of the session's requests made the call.
    request: usize,
}

/// One request to the model, priced in input tokens: a cache write costs 1.25 of them, a cache read 0.1, an output
/// token 5 (Anthropic's price ratios).
fn weigh(usage: &Value) -> u64 {
    let n = |k: &str| usage[k].as_u64().unwrap_or(0) as f64;
    (n("input_tokens") + 1.25 * n("cache_creation_input_tokens") + 0.1 * n("cache_read_input_tokens") + 5.0 * n("output_tokens")) as u64
}

/// Characters in a token, roughly.
const CHARS_PER_TOKEN: f64 = 4.0;

struct Bulk {
    call: usize,
    command: String,
    files: Vec<String>,
    held: u64,
    fetched: u64,
    again: bool,
    at: u64,
    /// Requests of the session after the refused one.
    after: usize,
}

impl Tallies {
    /// Take one session's transcript.
    pub fn read(&mut self, transcript: &str) {
        let (calls, requests) = calls(transcript);
        let mut bulk: Vec<Bulk> = Vec::new();
        let mut refused: Vec<(usize, String, u64)> = Vec::new();
        let mut saved: Vec<String> = Vec::new();
        for (n, c) in calls.iter().enumerate() {
            let command = c.input["command"].as_str();
            let target = command.or_else(|| c.input["file_path"].as_str()).unwrap_or_default().replace('\\', "/");
            let label = c.result.trim_start();
            let dedup = c.error && crate::recovery::is_refusal(&c.result);
            let held = c.error.then(|| label.find(GUARD)).flatten().filter(|i| *i < 40).and_then(|i| label[i..].split_once(BULK)).map(|x| x.1);

            while let Some(i) = bulk.iter().position(|b| n - b.call > BULK_CALLS) {
                self.close(bulk.remove(i));
            }
            // A call that failed or was refused fetched nothing.
            for b in bulk.iter_mut().filter(|_| !c.error) {
                let same = command == Some(b.command.as_str());
                b.again |= same;
                if (same || b.files.iter().any(|f| target.contains(f.as_str()))) && matches!(c.name.as_str(), "Read" | "Bash" | "PowerShell") {
                    b.fetched += c.result.chars().count() as u64;
                }
            }
            refused.retain(|r| n - r.0 <= READ_CALLS);
            if !dedup && matches!(c.name.as_str(), "Read" | "Bash" | "PowerShell") {
                while let Some(i) = refused.iter().position(|r| target.contains(r.1.as_str())) {
                    let at = refused.remove(i).2;
                    undo(&mut self.dedup, at);
                }
            }
            while let Some(i) = saved.iter().position(|f| target.contains(f.as_str())) {
                saved.remove(i);
                undo(&mut self.filter, c.at);
            }

            if !self.seen.insert(c.id.clone()) {
                continue;
            }
            // The extra step is a request as large as the one that made the refused call.
            let step = requests.get(c.request).copied().unwrap_or(0);
            if let Some(rest) = held {
                // "21k characters into the context (a.md, b.rs). Search first…"
                let k: u64 = rest.split('k').next().and_then(|k| k.parse().ok()).unwrap_or(0);
                let files = rest.split_once('(').and_then(|x| x.1.split_once("). ")).map(|x| x.0).unwrap_or_default();
                let files: Vec<String> = files.split(", ").map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f).trim_start_matches('*').to_owned()).filter(|f| !f.is_empty()).collect();
                let command = command.unwrap_or_default().to_owned();
                self.bulk.cost += step;
                // A reworded call refused again costs another step, but holds back the same text once.
                if let Some(b) = bulk.iter_mut().find(|b| b.files == files) {
                    (b.call, b.command) = (n, command);
                } else {
                    self.bulk.fired += 1;
                    let after = requests.len().saturating_sub(c.request.saturating_add(1));
                    bulk.push(Bulk { call: n, command, files, held: k * 1000, fetched: 0, again: false, at: c.at, after });
                }
            } else if dedup {
                self.dedup.fired += 1;
                self.dedup.cost += step;
                refused.push((n, target.rsplit('/').next().unwrap_or(&target).to_owned(), c.at));
            } else if let Some(file) = ccx_saved(&c.result) {
                self.filter.fired += 1;
                saved.push(file.to_owned());
            }
        }
        for b in bulk {
            self.close(b);
        }
    }

    /// A refusal is undone when the same command was run again, or as much was fetched from its files.
    fn close(&mut self, b: Bulk) {
        self.bulk.held += b.held;
        self.bulk.fetched += b.fetched;
        // Kept out, it was neither written to the cache nor read from it again by each later request.
        let kept = (b.held as f64 - b.fetched as f64) / CHARS_PER_TOKEN;
        self.bulk.saved += (kept * (1.25 + 0.1 * b.after as f64)) as i64;
        if b.again || (b.held > 0 && b.fetched >= b.held) {
            undo(&mut self.bulk, b.at);
        }
    }

    pub fn all(&self) -> [&Tally; 3] {
        [&self.bulk, &self.dedup, &self.filter]
    }

    /// For the saver tasks among `keys`, when one of its firings was last undone (0 = not in the sessions read), as
    /// [`crate::self_audit::last_logged`] tells of the other faults.
    pub fn last_undone(&self, keys: &[String]) -> std::collections::BTreeMap<String, u64> {
        let of = |t: &Tally| (format!("earned:{}", t.name), t.undone_at.iter().copied().max().unwrap_or(0));
        self.all().into_iter().map(of).filter(|(k, _)| keys.contains(k)).collect()
    }

    /// A task for each feature that is undone too often to pay, or whose extra steps cost more than it saved.
    pub fn findings(&self) -> Vec<Finding> {
        self.all()
            .into_iter()
            // Only the bulk-output refusal knows the size of what it holds back, so only its saving can be priced.
            .filter(|t| t.fired >= MIN_FIRED && (t.undone * 100 >= t.fired * UNDONE_PERCENT || (t.held > 0 && t.cost > 0 && t.saved < t.cost as i64)))
            .map(|t| {
                let size = if t.held > 0 { format!(" It held back about {}k characters and {}k were then fetched.", t.held / 1000, t.fetched / 1000) } else { String::new() };
                let priced = if t.held > 0 { format!(" In input tokens, the extra steps cost about {}k and keeping the text out saved about {}k.", t.cost / 1000, t.saved / 1000) } else { String::new() };
                Finding {
                    key: format!("earned:{}", t.name),
                    title: format!("The {} does not earn its place", t.name),
                    detail: format!("In the last 30 days it held output back {} times, and {} of those were fetched after all.{size}{priced} Each refusal costs a step: narrow it, or remove it.", t.fired, t.undone),
                    examples: Vec::new(),
                    times: t.undone_at.clone(),
                    min: MIN_UNDONE,
                }
            })
            .collect()
    }
}

fn undo(t: &mut Tally, at: u64) {
    t.undone += 1;
    t.undone_at.push(at);
}

/// The name of the file ccx's own filter saved the whole output to (not rtk's, which is not ccx's to change).
fn ccx_saved(result: &str) -> Option<&str> {
    let rest = &result[result.rfind("[full output: ")? + "[full output: ".len()..];
    let path = &rest[..rest.find(']')?];
    (path.contains("/ccx/tee/") || path.contains("\\ccx\\tee\\")).then(|| path.rsplit(['/', '\\']).next().unwrap_or(path))
}

/// The main conversation's finished tool calls, in the order their results came, and what each of its requests cost.
fn calls(transcript: &str) -> (Vec<Call>, Vec<u64>) {
    let mut pending: HashMap<String, (String, Value, usize)> = HashMap::new();
    let mut out = Vec::new();
    // A request spans several lines, each repeating its usage under its message's id.
    let (mut requests, mut last_message): (Vec<u64>, String) = (Vec::new(), String::new());
    for line in transcript.lines().filter(|l| l.contains("\"tool_use\"") || l.contains("\"tool_result\"") || l.contains("\"usage\"")) {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["isSidechain"] == true {
            continue;
        }
        let at = v["timestamp"].as_str().and_then(ccx_history::speed::parse_ts).unwrap_or(0);
        if let (usage @ Value::Object(_), Some(id)) = (&v["message"]["usage"], v["message"]["id"].as_str()) {
            if id != last_message {
                last_message = id.to_owned();
                requests.push(weigh(usage));
            } else if let Some(r) = requests.last_mut() {
                // Output tokens grow while the message streams.
                *r = weigh(usage).max(*r);
            }
        }
        for b in v["message"]["content"].as_array().into_iter().flatten() {
            match b["type"].as_str() {
                Some("tool_use") => {
                    let id = b["id"].as_str().unwrap_or_default().to_owned();
                    pending.insert(id, (b["name"].as_str().unwrap_or_default().to_owned(), b["input"].clone(), requests.len().wrapping_sub(1)));
                }
                Some("tool_result") => {
                    let id = b["tool_use_id"].as_str().unwrap_or_default();
                    let Some((name, input, request)) = pending.remove(id) else { continue };
                    let result = match &b["content"] {
                        Value::String(s) => s.clone(),
                        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        _ => String::new(),
                    };
                    out.push(Call { id: id.to_owned(), name, input, result, error: b["is_error"] == true, at, request });
                }
                _ => {}
            }
        }
    }
    (out, requests)
}

/// Tally the sessions under `projects` (the CLI's history folder) written in the last [`WINDOW_MS`]. Only files that
/// show a feature at work are read line by line.
pub fn tally_files(projects: &Path, now_ms: u64) -> Tallies {
    let mut tallies = Tallies::default();
    let since = now_ms.saturating_sub(WINDOW_MS);
    let entries = |d: &Path| std::fs::read_dir(d).into_iter().flatten().flatten();
    for project in entries(projects) {
        for file in entries(&project.path()) {
            let path = file.path();
            let written = file.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            if path.extension().is_none_or(|x| x != "jsonl") || written.is_none_or(|w| (w.as_millis() as u64) < since) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            if [BULK, crate::recovery::REFUSED, "ccx/tee/", "ccx\\\\tee\\\\"].iter().any(|m| text.contains(m)) {
                tallies.read(&text);
            }
        }
    }
    tallies
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// One call and its result, as two transcript lines.
    fn call(id: &str, name: &str, input: Value, result: &str, error: bool) -> String {
        let at = "2026-12-20T10:00:00Z";
        format!(
            "{}\n{}\n",
            json!({ "type": "assistant", "timestamp": at, "message": { "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }] } }),
            json!({ "type": "user", "timestamp": at, "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": result, "is_error": error }] } }),
        )
    }
    fn bash(id: &str, command: &str, result: &str) -> String {
        call(id, "Bash", json!({ "command": command }), result, false)
    }
    fn refusal(id: &str, command: &str, files: &str) -> String {
        let text = format!("PreToolUse:Bash hook error: {GUARD} {BULK}21k characters into the context ({files}). Search first");
        call(id, "Bash", json!({ "command": command }), &text, true)
    }

    #[test]
    fn a_bulk_refusal_is_undone_when_as_much_is_fetched_or_the_command_is_run_again() {
        let mut t = Tallies::default();
        // Searched and read a little: it paid.
        t.read(&(refusal("1", "cat docs/a.md", "docs/a.md") + &bash("2", "grep -n x docs/a.md", "3: x")));
        // Fetched in two halves.
        let half = "y".repeat(11_000);
        t.read(&(refusal("3", "cat docs/a.md", "docs/a.md") + &bash("4", "sed -n 1,200p docs/a.md", &half) + &bash("5", "sed -n 201,400p docs/a.md", &half)));
        // Run again as it was (the CLI may show only a preview of it).
        t.read(&(refusal("6", "cat big.log", "big.log") + &bash("7", "cat big.log", "preview")));
        // Another file, and the same one too late.
        let late: String = (0..BULK_CALLS).map(|i| bash(&format!("l{i}"), "ls", "a")).collect();
        t.read(&(refusal("8", "cat a.rs", "a.rs") + &bash("9", "cat b.rs", &half.repeat(2)) + &late + &bash("10", "cat a.rs", &half)));
        assert_eq!((t.bulk.fired, t.bulk.undone, t.bulk.held), (4, 2, 84_000));
        assert_eq!(t.bulk.fetched, 4 + 22_000 + 7);
        // A fork repeats its source's calls.
        t.read(&refusal("1", "cat docs/a.md", "docs/a.md"));
        assert_eq!(t.bulk.fired, 4);
        // Asking again and being turned away fetches nothing.
        t.read(&(refusal("11", "cat c.rs", "c.rs") + &call("12", "Bash", json!({ "command": "cat c.rs" }), &half.repeat(2), true)));
        assert_eq!((t.bulk.fired, t.bulk.undone), (5, 2));
        // Refused again in other words, then run: one text held back and fetched once.
        let (held, fetched) = (t.bulk.held, t.bulk.fetched);
        t.read(&(refusal("13", "cat d.rs", "d.rs") + &refusal("14", "cat d.rs; ls", "d.rs") + &bash("15", "cat d.rs; ls", "preview")));
        assert_eq!((t.bulk.fired, t.bulk.undone), (6, 3));
        assert_eq!((t.bulk.held - held, t.bulk.fetched - fetched), (21_000, 7));
    }

    /// Each request's usage is on its lines; the refused one's size is what the extra step cost.
    #[test]
    fn a_refusal_that_is_never_undone_can_still_cost_more_than_it_saves() {
        let session = |i: u32, context: u64, later: usize| {
            let usage = |id: String, read: u64| json!({ "type": "assistant", "message": { "id": id, "usage": { "cache_read_input_tokens": read, "output_tokens": 100 }, "content": [] } }).to_string() + "\n";
            let mut lines = usage(format!("m{i}"), context) + &usage(format!("m{i}"), context);
            lines += &refusal(&format!("r{i}"), "cat a.md", "a.md");
            for r in 0..later {
                lines += &usage(format!("m{i}-{r}"), context);
            }
            lines
        };
        // 21k characters are about 5250 tokens: written once and never read again, against a re-read of 200k tokens.
        let mut dear = Tallies::default();
        let mut cheap = Tallies::default();
        for i in 0..MIN_FIRED {
            dear.read(&session(i, 200_000, 0));
            cheap.read(&session(i, 20_000, 20));
        }
        assert_eq!((dear.bulk.cost, dear.bulk.saved), (u64::from(MIN_FIRED) * 20_500, i64::from(MIN_FIRED) * 6_562));
        assert_eq!(cheap.bulk.cost, u64::from(MIN_FIRED) * 2_500);
        assert_eq!(cheap.findings(), []);
        let f = dear.findings();
        assert!(f.len() == 1 && f[0].detail.contains("cost about 205k and keeping the text out saved about 65k"), "{f:?}");
    }

    #[test]
    fn refused_reads_and_cut_outputs_that_are_fetched_count_against_them() {
        let read = json!({ "file_path": "C:\\w\\src\\a.rs" });
        let note = "PreToolUse:Read hook error: [ccx read-dedup] unchanged";
        let mut t = Tallies::default();
        t.read(&(call("1", "Read", read.clone(), note, true) + &call("2", "Edit", read.clone(), "ok", false) + &call("3", "Read", read.clone(), "1\tfn a() {}", false)));
        t.read(&(call("4", "Read", read.clone(), note, true) + &bash("5", "cargo test", "ok")));
        assert_eq!((t.dedup.fired, t.dedup.undone), (2, 1));
        let cut = "2 errors\n[full output: C:/Users/x/AppData/Roaming/ccx/tee/17-4.txt]";
        t.read(&(bash("6", "cargo build", cut) + &call("7", "Read", json!({ "file_path": "C:\\Users\\x\\AppData\\Roaming\\ccx\\tee\\17-4.txt" }), "all", false)));
        t.read(&bash("8", "cargo test", "[full output: ~/AppData/Local/rtk/tee/1_cargo_test.log]"));
        assert_eq!((t.filter.fired, t.filter.undone), (1, 1), "rtk's saved outputs are not ccx's");
    }

    #[test]
    fn a_feature_undone_often_enough_becomes_a_finding() {
        let mut t = Tallies::default();
        let one = |t: &mut Tallies, i: usize, again: bool| {
            let next = if again { "cat a.md" } else { "grep x a.md" };
            t.read(&(refusal(&format!("r{i}"), "cat a.md", "a.md") + &bash(&format!("n{i}"), next, "x")));
        };
        for i in 0..MIN_FIRED as usize - 1 {
            one(&mut t, i, true);
        }
        assert_eq!(t.findings(), [], "too few to judge");
        for i in 100..111 {
            one(&mut t, i, false);
        }
        assert!(t.findings().len() == 1, "9 of 20 is 45 %: {:?}", t.bulk);
        let keys = ["earned:bulk-output refusal".to_owned(), "earned:read-dedup".to_owned()];
        let at = ccx_history::speed::parse_ts("2026-12-20T10:00:00Z").unwrap();
        assert_eq!(t.last_undone(&keys), [(keys[0].clone(), at), (keys[1].clone(), 0)].into());
        assert!(t.last_undone(&[]).is_empty());
        let f = &t.findings()[0];
        assert!(f.title.contains("bulk-output") && f.detail.contains("20 times, and 9 of those"), "{}", f.detail);
        assert_eq!(f.times.len(), 9);
        for i in 200..210 {
            one(&mut t, i, false);
        }
        assert_eq!(t.findings(), [], "9 of 30 pays");
    }

    #[test]
    fn only_recent_sessions_that_show_a_feature_are_read() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("p")).unwrap();
        std::fs::write(d.path().join("p").join("s.jsonl"), refusal("1", "cat a.md", "a.md")).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        assert_eq!(tally_files(d.path(), now).bulk.fired, 1);
        assert_eq!(tally_files(d.path(), now + 2 * WINDOW_MS).bulk.fired, 0);
    }
}
