//! Quality-event scanner (docs/09-output-quality-plan.md, Q0.1): counts the wasted-turn events the Q-series hooks
//! target, over recorded session transcripts, so every later feature has a baseline and a number to beat.
//!
//! Pure and read-only: one transcript text in, [`Events`] out. Events are heuristics read from the CLI's own tool
//! results and the user's words; those marked approximate in [`Kind::approximate`] are for ranking, not for claims.

use serde_json::Value;
use std::collections::HashMap;

/// Characters of conversation within which an earlier read still counts as in context (read-dedup's `MAX_DISTANCE`).
const NEAR: usize = 240_000;

/// One kind of wasted-turn event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// Edit whose `old_string` was not in the file.
    EditMiss,
    /// Edit whose `old_string` matched more than once without `replace_all`.
    EditAmbiguous,
    /// Edit or Write the CLI itself refused because the file changed since it was read.
    EditStale,
    /// Edit or Write of a file that was never read.
    EditUnread,
    /// The same tool call (name and input) failed twice in a row.
    RepeatFail,
    /// A `Read` of the range already shown that returned identical output, with no edit of the file and no compaction between.
    WastedRead,
    /// A user turn that starts like a correction ("no", "wrong", "undo", "I said ...").
    UserCorrection,
    /// The assistant said tests pass or the build is clean in a turn with no test or build command.
    UnverifiedClaim,
    /// A user correction within five user turns after a compaction.
    PostCompactViolation,
}

impl Kind {
    pub const ALL: [Kind; 9] = [Kind::EditMiss, Kind::EditAmbiguous, Kind::EditStale, Kind::EditUnread, Kind::RepeatFail, Kind::WastedRead, Kind::UserCorrection, Kind::UnverifiedClaim, Kind::PostCompactViolation];

    pub fn name(self) -> &'static str {
        match self {
            Kind::EditMiss => "edit_miss",
            Kind::EditAmbiguous => "edit_ambiguous",
            Kind::EditStale => "edit_stale",
            Kind::EditUnread => "edit_unread",
            Kind::RepeatFail => "repeat_fail",
            Kind::WastedRead => "wasted_read",
            Kind::UserCorrection => "user_correction",
            Kind::UnverifiedClaim => "unverified_claim",
            Kind::PostCompactViolation => "post_compact_violation",
        }
    }

    /// Heuristic events (words, not tool results): rank with them, do not quote them as facts.
    pub fn approximate(self) -> bool {
        matches!(self, Kind::UserCorrection | Kind::UnverifiedClaim | Kind::PostCompactViolation)
    }

    /// The Q item that addresses it.
    pub fn addressed_by(self) -> &'static str {
        match self {
            Kind::EditMiss | Kind::EditAmbiguous => "no hook can reach it (CLI validates first); prompt hint Q5.2",
            Kind::EditStale => "CLI already blocks it",
            Kind::EditUnread => "CLI already blocks it",
            Kind::RepeatFail => "too rare to hook (Q4.1 dropped)",
            Kind::WastedRead => "read-dedup (X9.1), Q2.4",
            Kind::UserCorrection => "Q3 pins, Q5.2 hints",
            Kind::UnverifiedClaim => "Q4.2 claimed-vs-ran chip",
            Kind::PostCompactViolation => "Q3.1-Q3.3 pins",
        }
    }
}

/// Counts and costs over one or more sessions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Events {
    pub sessions: u64,
    /// Tool calls (every `tool_use`).
    pub calls: u64,
    pub compactions: u64,
    /// Per kind: (count, estimated tokens the events cost). Cost is the failed result plus the call that caused it,
    /// bytes / 4; for a `WastedRead` it is the repeated result.
    pub by_kind: HashMap<Kind, (u64, u64)>,
    /// After an `EditMiss`: tool calls until the next successful Edit of the same file (`None` = never in the session).
    pub miss_recovery: Vec<Option<u32>>,
    /// Audit of ccx's own blocking hooks, found by the marker each puts at the start of its message: per marker,
    /// how often it fired and what the model did next with that tool and file.
    pub guards: std::collections::BTreeMap<String, GuardAudit>,
    /// After an `EditMiss`: did a `Read` of that file come in between (the wasted round trip Q1.2 removes)?
    pub miss_then_read: u64,
}

/// What happened after a hook blocked a call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuardAudit {
    pub fired: u64,
    /// The next call of the same tool on the same file had different input: the block changed what the model did.
    pub acted: u64,
    /// The next such call repeated the blocked input unchanged (the hook then lets it through).
    pub retried_unchanged: u64,
    /// The model moved on without calling that tool on that file again in the session.
    pub dropped: u64,
    /// The follow-up call (acted or unchanged) succeeded.
    pub then_ok: u64,
}

/// Markers of the hooks that block with a message (add one when a new blocking hook ships).
pub const GUARD_MARKERS: [&str; 1] = ["[ccx read-dedup]"];

impl Events {
    pub fn count(&self, k: Kind) -> u64 {
        self.by_kind.get(&k).map_or(0, |e| e.0)
    }
    pub fn tokens(&self, k: Kind) -> u64 {
        self.by_kind.get(&k).map_or(0, |e| e.1)
    }
    /// Events per 1,000 tool calls.
    pub fn rate(&self, k: Kind) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.count(k) as f64 * 1000.0 / self.calls as f64
        }
    }
    /// Median calls from a miss to a successful Edit of the same file, over misses that recovered.
    pub fn median_recovery(&self) -> Option<u32> {
        let mut v: Vec<u32> = self.miss_recovery.iter().flatten().copied().collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied()
    }
    pub fn merge(&mut self, o: &Events) {
        self.sessions += o.sessions;
        self.calls += o.calls;
        self.compactions += o.compactions;
        for (k, (c, t)) in &o.by_kind {
            let e = self.by_kind.entry(*k).or_default();
            e.0 += c;
            e.1 += t;
        }
        self.miss_recovery.extend_from_slice(&o.miss_recovery);
        self.miss_then_read += o.miss_then_read;
        for (k, g) in &o.guards {
            let e = self.guards.entry(k.clone()).or_default();
            e.fired += g.fired;
            e.acted += g.acted;
            e.retried_unchanged += g.retried_unchanged;
            e.dropped += g.dropped;
            e.then_ok += g.then_ok;
        }
    }
    fn add(&mut self, k: Kind, tokens: u64) {
        let e = self.by_kind.entry(k).or_default();
        e.0 += 1;
        e.1 += tokens;
    }
}

fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn key(p: &str) -> String {
    p.trim_start_matches(r"\\?\").replace('\\', "/").to_lowercase()
}

/// Text of a real user prompt (not a tool result, not CLI-injected meta), `None` otherwise.
fn user_prompt(v: &Value) -> Option<String> {
    if v["type"] != "user" || v["isMeta"] == true || v["isSidechain"] == true {
        return None;
    }
    let text = match &v["message"]["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => {
            if a.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    let t = text.trim();
    // Slash-command wrappers, reminders and interrupts are not the user's words.
    (!t.is_empty() && !t.starts_with('<') && !t.starts_with("[Request interrupted") && !t.starts_with("Caveat:")).then(|| t.to_owned())
}

/// A short turn that opens like a correction. Conservative on purpose: long prompts and questions are skipped.
pub fn is_correction(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    if t.len() > 300 || t.ends_with('?') {
        return false;
    }
    let starts = ["no ", "no,", "no.", "no!", "nope", "wrong", "that's not", "thats not", "that is not", "that's wrong", "undo", "revert that", "i said", "i told you", "i didn't ask", "i did not ask", "don't do that", "stop doing", "not what i"];
    t == "no" || starts.iter().any(|s| t.starts_with(s))
}

/// Does assistant prose claim a passing run or clean build?
pub fn claims_success(text: &str) -> bool {
    let t = text.to_lowercase();
    ["tests pass", "tests are passing", "all tests pass", "tests passed", "build passes", "builds cleanly", "build is clean", "compiles cleanly", "compiles without", "builds without", "clippy is clean", "no errors or warnings", "build succeeds", "build succeeded", "passes cleanly"].iter().any(|p| t.contains(p))
}

/// Is a Bash command a test, build or check run?
pub fn is_verify_command(cmd: &str) -> bool {
    let c = cmd.to_lowercase();
    ["cargo test", "cargo build", "cargo check", "cargo clippy", "cargo nextest", "npm test", "npm run build", "npm run test", "npm run lint", "pnpm test", "pnpm build", "pnpm run", "yarn test", "yarn build", "pytest", "python -m pytest", "dotnet test", "dotnet build", "tsc", "go test", "go build", "go vet", "make", "gradle", "mvn", "vitest", "jest", "ruff", "mypy", "eslint", "rustfmt", "msbuild", "cmake", "ctest", "swift test", "flutter test"].iter().any(|k| c.contains(k))
}

/// Lines that can never matter to [`scan`]: the CLI's request snapshots and attachment records.
fn skippable(line: &str) -> bool {
    if let Some(rest) = line.strip_prefix("{\"type\":\"") {
        return !(rest.starts_with("user\"") || rest.starts_with("assistant\"") || rest.starts_with("system\""));
    }
    line.contains("\"type\":\"attachment\"")
}

/// Scan one transcript (the text of a `.jsonl`).
pub fn scan(transcript: &str) -> Events {
    let mut ev = Events { sessions: 1, ..Default::default() };
    struct Call {
        name: String,
        input: Value,
    }
    let mut pending: HashMap<String, Call> = HashMap::new();
    // Order the calls were made in, with whether each failed (set when its result arrives) and its input.
    let mut last: Option<(String, String, bool)> = None; // (name, input json, failed) of the previous call by result order
    let mut shown: HashMap<(String, u64, u64), (u64, usize)> = HashMap::new(); // (file key, offset, limit) -> (hash of the output shown, position)
    let mut pos = 0usize; // characters of conversation so far (tool results and assistant text)
    // Open misses: file key -> (index into ev.miss_recovery, calls since, read seen).
    // Blocks awaiting the model's next call of that tool on that file: (marker, tool, file key, blocked input).
    let mut open_guard: Vec<(&'static str, String, String, String)> = Vec::new();
    let mut open_miss: HashMap<String, (usize, u32, bool)> = HashMap::new();
    let (mut user_turn, mut last_compact_turn) = (0u64, None::<u64>);
    let (mut turn_claims, mut turn_verified) = (0u64, false);
    let mut turn_claim_counted = false;

    let close_turn =|ev: &mut Events, claims: &mut u64, verified: &mut bool, counted: &mut bool| {
        if *claims > 0 && !*verified && !*counted {
            ev.add(Kind::UnverifiedClaim, 0);
        }
        *claims = 0;
        *verified = false;
        *counted = false;
    };

    for line in transcript.lines() {
        // Cheap prefilter: most bytes are bookkeeping lines (request blobs, attachments) that are never parsed.
        if skippable(line) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["type"] == "system" && v["subtype"] == "compact_boundary" {
            ev.compactions += 1;
            last_compact_turn = Some(user_turn);
            shown.clear();
            continue;
        }
        if let Some(text) = user_prompt(&v) {
            close_turn(&mut ev, &mut turn_claims, &mut turn_verified, &mut turn_claim_counted);
            user_turn += 1;
            if is_correction(&text) {
                ev.add(Kind::UserCorrection, 0);
                if last_compact_turn.is_some_and(|t| user_turn - t <= 5) {
                    ev.add(Kind::PostCompactViolation, 0);
                }
            }
            continue;
        }
        // Only real conversation lines: `api-request-blob` and other bookkeeping lines replay earlier tool calls and
        // results, which would count every call twice.
        if !matches!(v["type"].as_str(), Some("user" | "assistant")) {
            continue;
        }
        let side = v["isSidechain"] == true;
        let Some(blocks) = v["message"]["content"].as_array() else { continue };
        for b in blocks {
            match b["type"].as_str() {
                Some("text") if v["type"] == "assistant" && !side => {
                    pos += b["text"].as_str().map_or(0, str::len);
                    if claims_success(b["text"].as_str().unwrap_or("")) {
                        turn_claims += 1;
                    }
                }
                Some("tool_use") => {
                    ev.calls += 1;
                    let name = b["name"].as_str().unwrap_or("").to_owned();
                    let input = b["input"].clone();
                    if !side {
                        if name == "Bash" && input["command"].as_str().is_some_and(is_verify_command) {
                            turn_verified = true;
                        }
                        if let Some(p) = input["file_path"].as_str() {
                            let k = key(p);
                            if matches!(name.as_str(), "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
                                shown.retain(|(f, _, _), _| *f != k);
                            }
                        }
                    }
                    if let Some(id) = b["id"].as_str() {
                        pending.insert(id.to_owned(), Call { name, input });
                    }
                }
                Some("tool_result") => {
                    let Some(call) = b["tool_use_id"].as_str().and_then(|id| pending.remove(id)) else { continue };
                    let text = result_text(&b["content"]);
                    let failed = b["is_error"] == true;
                    pos += text.len();
                    let input_s = call.input.to_string();
                    let cost = ((text.len() + input_s.len()) / 4) as u64;
                    let file = call.input["file_path"].as_str().map(key);

                    // Any call after a miss counts toward its recovery, a Read of the file marks the round trip.
                    for (f, (_, n, read)) in open_miss.iter_mut() {
                        *n += 1;
                        if call.name == "Read" && file.as_deref() == Some(f.as_str()) {
                            *read = true;
                        }
                    }
                    if let Some(f) = &file {
                        if let Some(i) = open_guard.iter().position(|(_, n, k, _)| *n == call.name && k == f) {
                            let (m, _, _, blocked) = open_guard.remove(i);
                            let g = ev.guards.entry(m.to_owned()).or_default();
                            if blocked == input_s {
                                g.retried_unchanged += 1;
                            } else {
                                g.acted += 1;
                            }
                            if !failed {
                                g.then_ok += 1;
                            }
                        }
                        if failed {
                            if let Some(m) = GUARD_MARKERS.iter().find(|m| text.contains(**m)) {
                                ev.guards.entry((*m).to_owned()).or_default().fired += 1;
                                open_guard.push((m, call.name.clone(), f.clone(), input_s.clone()));
                            }
                        }
                    }
                    let is_edit = matches!(call.name.as_str(), "Edit" | "MultiEdit");
                    if is_edit && !failed {
                        if let Some(f) = &file {
                            if let Some((i, n, read)) = open_miss.remove(f) {
                                ev.miss_recovery[i] = Some(n);
                                if read {
                                    ev.miss_then_read += 1;
                                }
                            }
                        }
                    }
                    if failed && matches!(call.name.as_str(), "Edit" | "MultiEdit" | "Write") {
                        let kind = if text.contains("String to replace not found") {
                            Some(Kind::EditMiss)
                        } else if text.contains("matches of the string to replace") || text.contains("Found ") && text.contains("replace_all") {
                            Some(Kind::EditAmbiguous)
                        } else if text.contains("modified since read") {
                            Some(Kind::EditStale)
                        } else if text.contains("has not been read yet") {
                            Some(Kind::EditUnread)
                        } else {
                            None
                        };
                        if let Some(k) = kind {
                            ev.add(k, cost);
                            if k == Kind::EditMiss {
                                if let Some(f) = &file {
                                    ev.miss_recovery.push(None);
                                    open_miss.insert(f.clone(), (ev.miss_recovery.len() - 1, 0, false));
                                }
                            }
                        }
                    }
                    if failed {
                        if let Some((n, i, f)) = &last {
                            if *f && *n == call.name && *i == input_s {
                                ev.add(Kind::RepeatFail, cost);
                            }
                        }
                    }
                    if call.name == "Read" && !failed && !side && !text.trim().is_empty() {
                        if let Some(f) = &file {
                            let off = call.input["offset"].as_u64().unwrap_or(1);
                            let lim = call.input["limit"].as_u64().unwrap_or(0);
                            // Only an identical result is waste: a changed file had to be read again.
                            use std::hash::{Hash, Hasher};
                            let mut h = std::collections::hash_map::DefaultHasher::new();
                            text.hash(&mut h);
                            let prev = shown.insert((f.clone(), off, lim), (h.finish(), pos));
                            // Same window as read-dedup: further back, the CLI may have cleared the earlier output.
                            if prev.is_some_and(|(ph, at)| ph == h.finish() && pos - at <= NEAR) {
                                ev.add(Kind::WastedRead, (text.len() / 4) as u64);
                            }
                        }
                    }
                    last = Some((call.name, input_s, failed));
                }
                _ => {}
            }
        }
    }
    close_turn(&mut ev, &mut turn_claims, &mut turn_verified, &mut turn_claim_counted);
    for (m, _, _, _) in open_guard {
        ev.guards.entry(m.to_owned()).or_default().dropped += 1;
    }
    ev
}

/// Scan every `.jsonl` under `dir` (recursively, skipping `subagents` folders and files over 20 MB), `Events` summed.
pub fn scan_dir(dir: &std::path::Path) -> Events {
    let mut total = Events::default();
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

/// The report: one row per event ranked by estimated token cost, then the recovery figures.
pub fn report(ev: &Events) -> String {
    let mut rows: Vec<Kind> = Kind::ALL.to_vec();
    rows.sort_by_key(|k| std::cmp::Reverse(ev.tokens(*k)));
    let mut s = format!("{} sessions, {} tool calls, {} compactions\n\n", ev.sessions, ev.calls, ev.compactions);
    s.push_str(&format!("{:<24} {:>7} {:>10} {:>12}  {}\n", "event", "count", "per 1k", "est. tokens", "addressed by"));
    for k in rows {
        let approx = if k.approximate() { " (approx.)" } else { "" };
        s.push_str(&format!("{:<24} {:>7} {:>10.2} {:>12}  {}{}\n", k.name(), ev.count(k), ev.rate(k), ev.tokens(k), k.addressed_by(), approx));
    }
    if !ev.guards.is_empty() {
        s.push_str("\nhook audit (blocks found in the transcripts):\n");
        for (m, g) in &ev.guards {
            let pct = |n: u64| if g.fired == 0 { 0.0 } else { 100.0 * n as f64 / g.fired as f64 };
            s.push_str(&format!(
                "  {m:<20} fired {:>4}, model changed course {:>4} ({:.0}%), retried unchanged {:>3} ({:.0}%), dropped {:>3}, follow-up succeeded {:>4}\n",
                g.fired, g.acted, pct(g.acted), g.retried_unchanged, pct(g.retried_unchanged), g.dropped, g.then_ok
            ));
        }
    }
    let misses = ev.miss_recovery.len();
    if misses > 0 {
        let recovered = ev.miss_recovery.iter().flatten().count();
        s.push_str(&format!(
            "\nedit_miss recovery: {recovered}/{misses} recovered, median {} calls to a successful Edit of the same file, {} needed a Read first\n",
            ev.median_recovery().map_or("n/a".to_owned(), |m| m.to_string()),
            ev.miss_then_read
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value) -> String {
        json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": id, "name": name, "input": input }] } }).to_string()
    }
    fn res(id: &str, text: &str, err: bool) -> String {
        json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": text, "is_error": err }] } }).to_string()
    }
    fn user(t: &str) -> String {
        json!({ "type": "user", "message": { "content": t } }).to_string()
    }
    fn say(t: &str) -> String {
        json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": t }] } }).to_string()
    }
    fn s(lines: &[String]) -> Events {
        scan(&lines.join("\n"))
    }

    #[test]
    fn edit_miss_recovery_counts_calls_and_the_read() {
        let e = json!({ "file_path": "C:\\a.rs", "old_string": "x", "new_string": "y" });
        let e2 = json!({ "file_path": "c:/A.rs", "old_string": "x2", "new_string": "y" });
        let ev = s(&[
            user("go"),
            call("1", "Edit", e),
            res("1", "<tool_use_error>String to replace not found in file.\nString: x</tool_use_error>", true),
            call("2", "Read", json!({ "file_path": "C:\\a.rs" })),
            res("2", "1\tfoo", false),
            call("3", "Edit", e2),
            res("3", "ok", false),
        ]);
        assert_eq!(ev.count(Kind::EditMiss), 1);
        assert_eq!(ev.miss_recovery, vec![Some(2)]);
        assert_eq!(ev.miss_then_read, 1);
        assert_eq!(ev.median_recovery(), Some(2));
        assert!(ev.tokens(Kind::EditMiss) > 0);
    }

    #[test]
    fn unrecovered_miss_and_other_edit_errors() {
        let ev = s(&[
            call("1", "Edit", json!({ "file_path": "a", "old_string": "x" })),
            res("1", "Found 2 matches of the string to replace, but replace_all is false.", true),
            call("2", "Edit", json!({ "file_path": "b", "old_string": "x" })),
            res("2", "File has been modified since read, either by the user or by a linter.", true),
            call("3", "Write", json!({ "file_path": "c" })),
            res("3", "File has not been read yet. Read it first before writing to it.", true),
            call("4", "Edit", json!({ "file_path": "d", "old_string": "x" })),
            res("4", "String to replace not found in file.", true),
        ]);
        assert_eq!((ev.count(Kind::EditAmbiguous), ev.count(Kind::EditStale), ev.count(Kind::EditUnread), ev.count(Kind::EditMiss)), (1, 1, 1, 1));
        assert_eq!(ev.miss_recovery, vec![None]);
    }

    #[test]
    fn repeat_fail_needs_identical_input_back_to_back() {
        let b = json!({ "command": "cargo test" });
        let ev = s(&[call("1", "Bash", b.clone()), res("1", "boom", true), call("2", "Bash", b.clone()), res("2", "boom", true), call("3", "Bash", b.clone()), res("3", "boom", true)]);
        assert_eq!(ev.count(Kind::RepeatFail), 2);
        let ev = s(&[call("1", "Bash", b.clone()), res("1", "boom", true), call("2", "Bash", json!({ "command": "cargo check" })), res("2", "boom", true), call("3", "Bash", b), res("3", "boom", true)]);
        assert_eq!(ev.count(Kind::RepeatFail), 0);
        // A success in between clears it.
        let ev = s(&[call("1", "Bash", json!({ "command": "x" })), res("1", "no", true), call("2", "Bash", json!({ "command": "x" })), res("2", "fine", false)]);
        assert_eq!(ev.count(Kind::RepeatFail), 0);
    }

    #[test]
    fn wasted_read_resets_on_edit_and_compaction() {
        let r = json!({ "file_path": "C:\\a.rs", "offset": 1, "limit": 50 });
        let ev = s(&[call("1", "Read", r.clone()), res("1", "1\tx", false), call("2", "Read", r.clone()), res("2", "1\tx", false)]);
        assert_eq!(ev.count(Kind::WastedRead), 1);
        let ev = s(&[
            call("1", "Read", r.clone()),
            res("1", "1\tx", false),
            call("e", "Edit", json!({ "file_path": "c:/a.rs", "old_string": "x", "new_string": "y" })),
            res("e", "ok", false),
            call("2", "Read", r.clone()),
            res("2", "1\ty", false),
        ]);
        assert_eq!(ev.count(Kind::WastedRead), 0);
        let ev = s(&[call("1", "Read", r.clone()), res("1", "1\tx", false), json!({ "type": "system", "subtype": "compact_boundary" }).to_string(), call("2", "Read", r), res("2", "1\tx", false)]);
        assert_eq!((ev.count(Kind::WastedRead), ev.compactions), (0, 1));
    }

    #[test]
    fn corrections_and_post_compact_violations() {
        assert!(is_correction("no, use the other one"));
        assert!(is_correction("No"));
        assert!(is_correction("I said only the header"));
        assert!(!is_correction("Nothing else needs changing"));
        assert!(!is_correction("no way, does that work?"));
        assert!(!is_correction(&format!("no {}", "x".repeat(400))));
        let ev = s(&[user("go"), user("wrong file"), json!({ "type": "system", "subtype": "compact_boundary" }).to_string(), user("ok next"), user("undo that")]);
        assert_eq!((ev.count(Kind::UserCorrection), ev.count(Kind::PostCompactViolation)), (2, 1));
        // Meta and tool-result carriers are not user words.
        let meta = json!({ "type": "user", "isMeta": true, "message": { "content": "no" } }).to_string();
        assert_eq!(s(&[meta, user("<command-name>/x</command-name>")]).count(Kind::UserCorrection), 0);
    }

    #[test]
    fn unverified_claim_needs_no_run_in_the_turn() {
        let ev = s(&[user("do it"), say("Done. All tests pass and it builds cleanly.")]);
        assert_eq!(ev.count(Kind::UnverifiedClaim), 1);
        let ev = s(&[user("do it"), call("1", "Bash", json!({ "command": "cargo test -p x" })), res("1", "ok", false), say("All tests pass.")]);
        assert_eq!(ev.count(Kind::UnverifiedClaim), 0);
        // A run in an earlier turn does not cover a later claim.
        let ev = s(&[user("a"), call("1", "Bash", json!({ "command": "cargo test" })), res("1", "ok", false), user("b"), say("tests pass")]);
        assert_eq!(ev.count(Kind::UnverifiedClaim), 1);
        assert_eq!(s(&[user("a"), say("I changed the file.")]).count(Kind::UnverifiedClaim), 0);
    }

    #[test]
    fn replayed_request_blobs_are_not_counted() {
        assert!(skippable("{\"type\":\"api-request-blob\",\"x\":1}") && skippable("{\"parentUuid\":null,\"type\":\"attachment\"}"));
        assert!(!skippable("{\"type\":\"user\",\"message\":{}}") && !skippable("{\"parentUuid\":null,\"type\":\"assistant\"}"));
        let blob = json!({ "type": "api-request-blob", "message": { "content": [{ "type": "tool_use", "id": "1", "name": "Read", "input": { "file_path": "a" } }] } }).to_string();
        let r = json!({ "file_path": "a" });
        let ev = s(&[call("1", "Read", r.clone()), res("1", "1	x", false), blob.clone(), blob, call("2", "Read", r), res("2", "1	y", false)]);
        assert_eq!((ev.calls, ev.count(Kind::WastedRead)), (2, 0));
    }

    #[test]
    fn hook_audit_tells_changed_course_from_unchanged_retry() {
        let blocked = json!({ "file_path": "C:\\a.rs" });
        let fixed = json!({ "file_path": "c:/a.rs", "offset": 40, "limit": 20 });
        let msg = "[ccx read-dedup] The whole file of C:\\a.rs is unchanged since you read it.";
        let ev = s(&[call("1", "Read", blocked.clone()), res("1", msg, true), call("2", "Read", fixed), res("2", "1\t x", false)]);
        let g = &ev.guards["[ccx read-dedup]"];
        assert_eq!((g.fired, g.acted, g.retried_unchanged, g.dropped, g.then_ok), (1, 1, 0, 0, 1));
        let ev = s(&[call("1", "Read", blocked.clone()), res("1", msg, true), call("2", "Read", blocked.clone()), res("2", "1\t x", false)]);
        let g = &ev.guards["[ccx read-dedup]"];
        assert_eq!((g.acted, g.retried_unchanged, g.then_ok), (0, 1, 1));
        let ev = s(&[call("1", "Read", blocked), res("1", msg, true)]);
        assert_eq!(ev.guards["[ccx read-dedup]"].dropped, 1);
        assert!(report(&ev).contains("hook audit"));
    }

    #[test]
    fn rates_and_report() {
        let mut a = s(&[call("1", "Edit", json!({ "file_path": "a", "old_string": "x" })), res("1", "String to replace not found in file.", true)]);
        let b = s(&[call("1", "Bash", json!({ "command": "ls" })), res("1", "x", false)]);
        a.merge(&b);
        assert_eq!((a.sessions, a.calls), (2, 2));
        assert!((a.rate(Kind::EditMiss) - 500.0).abs() < 1e-9);
        let r = report(&a);
        assert!(r.contains("edit_miss") && r.contains("2 sessions"));
        assert_eq!(Events::default().rate(Kind::EditMiss), 0.0);
        assert_eq!(scan("garbage\n\n{").calls, 0);
    }
}
