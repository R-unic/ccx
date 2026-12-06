//! Read-dedup hook (docs/design/features.md, X9.1): `ccx hook read-dedup` runs before each `Read`. When the model has
//! already been shown exactly the lines it asks for, and they are still in its context, the read is refused with a
//! short note instead of paying for the same file twice.
//!
//! The hook is stateless. It rebuilds what the model was shown from the session transcript the CLI names in the hook
//! payload (`transcript_path`) and compares that with the file as it is now. The comparison is on the text itself, so it
//! is stronger than a hash and also covers files a `Bash` command or the user changed: any difference lets the read
//! through. Failure bias: every doubt (no transcript, unreadable or non-UTF-8 file, a different range, a compaction in
//! between, a subagent, an unrecognised result format) means no output at all, and the read happens as normal.
//!
//! It fires only if **all** hold:
//! * every requested line was shown by an earlier successful `Read` of the same file in this conversation, with the
//!   same text as on disk now (this also rules out an earlier read the CLI truncated);
//! * no `/compact` boundary came after that read (a compaction replaces older tool output with a summary);
//! * the file was not touched by `Edit` / `MultiEdit` / `Write` / `NotebookEdit` after that read;
//! * not more than [`MAX_DISTANCE`] characters of conversation followed the read (the CLI may clear very old tool
//!   results from the context; this is a conservative stand-in until that is measured);
//! * the same request was not already refused (so asking again always works);
//! * the call is the main conversation's, not a subagent's (a subagent has its own context).

use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Starts every refusal, and is how a repeated request is recognised in the transcript.
pub const MARKER: &str = "[ccx read-dedup]";
/// Characters of conversation (messages and tool output, about 4 per token) after which an earlier read no longer
/// counts as certainly in context.
pub const MAX_DISTANCE: usize = 240_000;
/// Smaller requests are not worth a refusal round trip.
pub const MIN_BYTES: usize = 1500;
/// Files over this are never compared.
const MAX_FILE: usize = 2 * 1024 * 1024;
/// The CLI's default Read window when no `limit` is given.
const DEFAULT_LIMIT: usize = 2000;

/// One refused read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fire {
    pub reply: Value,
    pub path: String,
    /// Estimated bytes the model is not sent again.
    pub bytes: u64,
}

/// What the model has been shown of one file.
#[derive(Default)]
struct Seen {
    /// Line number to (text, conversation position when shown, user turn).
    lines: BTreeMap<usize, (String, usize, usize)>,
}

/// Comparison key for a path: separators and case folded (Windows file systems ignore case).
fn key(p: &str) -> String {
    p.trim_start_matches(r"\\?\").replace('\\', "/").to_lowercase()
}

fn is_text_path(p: &str) -> bool {
    let l = p.to_lowercase();
    ![".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".pdf", ".ipynb", ".svg"].iter().any(|e| l.ends_with(e))
}

/// `N<tab>text` or `N→text` lines of a Read result as (number, text). `None` if any non-empty line does not look like
/// that, so an unrecognised format never counts as "seen".
fn numbered(result: &str) -> Option<Vec<(usize, String)>> {
    let mut out = Vec::new();
    for l in result.split('\n') {
        let l = l.strip_suffix('\r').unwrap_or(l);
        let t = l.trim_start_matches(' ');
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        let rest = &t[digits..];
        let sep = rest.chars().next();
        if digits > 0 && matches!(sep, Some('\t' | '→')) {
            out.push((t[..digits].parse().ok()?, rest[sep.map_or(0, char::len_utf8)..].to_owned()));
        } else if l.trim().is_empty() {
            continue;
        } else if l.contains("<system-reminder>") || l.contains("</system-reminder>") {
            // The CLI may append a reminder after the numbered lines; it is not file text.
            break;
        } else {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn is_user_text(content: &Value) -> bool {
    match content {
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(a) => a.iter().any(|b| b["type"] == "text"),
        _ => false,
    }
}

/// The hook's decision for one `Read` call: `Some` to refuse it. `disk` is the file's text now (`None` if it cannot be
/// read as UTF-8).
pub fn decide(payload: &Value, transcript: &str, disk: Option<&str>) -> Option<Fire> {
    if payload["tool_name"].as_str() != Some("Read") || payload.get("agent_id").is_some_and(|a| !a.is_null()) {
        return None;
    }
    let input = &payload["tool_input"];
    let raw_path = input["file_path"].as_str()?;
    if !is_text_path(raw_path) {
        return None;
    }
    let cwd = payload["cwd"].as_str().map(Path::new);
    let path = match cwd {
        Some(c) if Path::new(raw_path).is_relative() => c.join(raw_path).to_string_lossy().into_owned(),
        _ => raw_path.to_owned(),
    };
    let want_key = key(&path);
    let offset = input["offset"].as_u64().map_or(1, |o| o.max(1) as usize);
    let limit = input["limit"].as_u64().map_or(DEFAULT_LIMIT, |l| l as usize);
    if limit == 0 {
        return None;
    }

    let disk = disk?;
    let disk_lines: Vec<&str> = {
        let mut v: Vec<&str> = disk.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
        if disk.ends_with('\n') {
            v.pop();
        }
        v
    };
    if offset > disk_lines.len() {
        return None;
    }
    let end = (offset + limit - 1).min(disk_lines.len());

    // Replay the conversation.
    let mut seen: HashMap<String, Seen> = HashMap::new();
    let mut pending: HashMap<String, (String, usize, usize)> = HashMap::new(); // tool_use id -> (key, offset, limit)
    let mut refused: HashSet<(String, usize, usize)> = HashSet::new();
    let (mut pos, mut turn) = (0usize, 0usize);
    for line in transcript.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["isSidechain"] == true {
            continue;
        }
        match v["type"].as_str() {
            Some("system") if v["subtype"] == "compact_boundary" => {
                seen.clear();
                pending.clear();
                continue;
            }
            Some("assistant" | "user") => {}
            _ => continue,
        }
        let content = &v["message"]["content"];
        if v["type"] == "user" && is_user_text(content) && !v["isMeta"].as_bool().unwrap_or(false) {
            turn += 1;
        }
        let Some(blocks) = content.as_array() else {
            pos += content.as_str().map_or(0, str::len);
            continue;
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("text") => pos += b["text"].as_str().map_or(0, str::len),
                Some("tool_use") => {
                    let inp = &b["input"];
                    pos += inp.to_string().len();
                    let id = b["id"].as_str().unwrap_or("").to_owned();
                    match b["name"].as_str() {
                        Some("Read") => {
                            if let Some(p) = inp["file_path"].as_str() {
                                let p = match cwd {
                                    Some(c) if Path::new(p).is_relative() => c.join(p).to_string_lossy().into_owned(),
                                    _ => p.to_owned(),
                                };
                                let o = inp["offset"].as_u64().map_or(1, |o| o.max(1) as usize);
                                let l = inp["limit"].as_u64().map_or(DEFAULT_LIMIT, |l| l as usize);
                                pending.insert(id, (key(&p), o, l));
                            }
                        }
                        Some("Edit" | "MultiEdit" | "Write" | "NotebookEdit") => {
                            if let Some(p) = inp["file_path"].as_str().or_else(|| inp["notebook_path"].as_str()) {
                                seen.remove(&key(p));
                            }
                        }
                        _ => {}
                    }
                }
                Some("tool_result") => {
                    let text = result_text(&b["content"]);
                    pos += text.len();
                    let Some((k, o, l)) = b["tool_use_id"].as_str().and_then(|id| pending.remove(id)) else { continue };
                    if b["is_error"] == true {
                        if text.contains(MARKER) {
                            refused.insert((k, o, l));
                        }
                        continue;
                    }
                    if let Some(rows) = numbered(&text) {
                        let s = seen.entry(k).or_default();
                        for (n, t) in rows {
                            s.lines.insert(n, (t, pos, turn));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if refused.contains(&(want_key.clone(), offset, limit)) {
        return None;
    }
    let s = seen.get(&want_key)?;
    let mut bytes = 0usize;
    let mut oldest_turn = usize::MAX;
    for n in offset..=end {
        let (text, at, t) = s.lines.get(&n)?;
        if text != disk_lines[n - 1] || pos.saturating_sub(*at) > MAX_DISTANCE {
            return None;
        }
        bytes += text.len() + 7; // line number, tab and newline
        oldest_turn = oldest_turn.min(*t);
    }
    if bytes < MIN_BYTES {
        return None;
    }
    let shown = if offset == 1 && end == disk_lines.len() { "The whole file".to_owned() } else { format!("Lines {offset}-{end}") };
    let msg = format!(
        "{MARKER} {shown} of {path} is unchanged since you read it (turn {}) and that exact output is still earlier in this conversation, so a second read adds nothing: answer from it. Only if you can no longer see that output, repeat this same Read call once and it will go through.",
        oldest_turn.max(1)
    );
    Some(Fire {
        reply: serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": msg } }),
        path,
        bytes: bytes as u64,
    })
}

/// `ccx hook read-dedup`: any failure prints nothing, so the read goes ahead.
pub fn run_hook() -> i32 {
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_READ_DEDUP").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let Some(tp) = v["transcript_path"].as_str() else { return 0 };
    let Some(file) = v["tool_input"]["file_path"].as_str() else { return 0 };
    let file = match v["cwd"].as_str() {
        Some(c) if Path::new(file).is_relative() => PathBuf::from(c).join(file),
        _ => PathBuf::from(file),
    };
    let disk = std::fs::metadata(&file)
        .ok()
        .filter(|m| m.is_file() && m.len() as usize <= MAX_FILE)
        .and_then(|_| std::fs::read(&file).ok())
        .and_then(|b| String::from_utf8(b).ok());
    let Ok(transcript) = std::fs::read_to_string(tp) else { return 0 };
    let fire = std::panic::catch_unwind(|| decide(&v, &transcript, disk.as_deref())).ok().flatten();
    if let Some(f) = fire {
        if let Some(p) = ccx_usage::default_path() {
            let e = ccx_usage::Entry::ReadDedup { ts: ccx_usage::now(), session: v["session_id"].as_str().unwrap_or("").to_owned(), path: f.path.clone(), bytes: f.bytes };
            let _ = ccx_usage::append(&p, &e);
        }
        let mut out = std::io::stdout();
        let _ = out.write_all(f.reply.to_string().as_bytes());
        let _ = out.flush();
    }
    0
}

/// The hook command for `--settings`, or `None` when the feature is off or `ccx.exe` cannot be named.
pub fn hook_command(s: &crate::settings::Settings) -> Option<String> {
    if !s.read_dedup {
        return None;
    }
    let exe = crate::hot::exe_path()?;
    Some(format!("{} hook read-dedup", crate::filter_cmd::sh_quote(&exe)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(n: usize) -> String {
        (1..=n).map(|i| format!("let line_{i} = compute({i}); // some padding text to make the line longer\n")).collect()
    }
    fn shown(text: &str, from: usize) -> String {
        text.lines().enumerate().map(|(i, l)| format!("{}\t{l}", from + i)).collect::<Vec<_>>().join("\n")
    }
    fn read_call(id: &str, extra: Value) -> String {
        let mut input = json!({ "file_path": "C:\\p\\a.rs" });
        for (k, v) in extra.as_object().into_iter().flatten() {
            input[k] = v.clone();
        }
        json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": id, "name": "Read", "input": input }] } }).to_string()
    }
    fn result(id: &str, text: &str, err: bool) -> String {
        json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": id, "content": text, "is_error": err }] } }).to_string()
    }
    fn prompt() -> String {
        json!({ "type": "user", "message": { "content": "go" } }).to_string()
    }
    fn payload() -> Value {
        json!({ "tool_name": "Read", "cwd": "C:\\p", "tool_input": { "file_path": "c:/P/a.rs" } })
    }
    fn convo(disk: &str) -> Vec<String> {
        vec![prompt(), read_call("r1", json!({})), result("r1", &shown(disk, 1), false)]
    }
    fn go(lines: &[String], disk: &str, p: &Value) -> Option<Fire> {
        decide(p, &lines.join("\n"), Some(disk))
    }

    #[test]
    fn unchanged_file_is_refused_with_a_note() {
        let d = file(60);
        let f = go(&convo(&d), &d, &payload()).expect("fires");
        let h = &f.reply["hookSpecificOutput"];
        assert_eq!((h["permissionDecision"].as_str(), h["hookEventName"].as_str()), (Some("deny"), Some("PreToolUse")));
        assert!(h["permissionDecisionReason"].as_str().unwrap().starts_with(MARKER));
        assert!(f.bytes > 4000);
    }

    #[test]
    fn changed_file_is_read_again() {
        let d = file(60);
        let now = d.replacen("compute(5)", "compute(6)", 1);
        assert!(go(&convo(&d), &now, &payload()).is_none());
    }

    #[test]
    fn file_changed_by_bash_is_read_again() {
        // A Bash command appears in the transcript; the text comparison is what catches the change.
        let d = file(60);
        let mut c = convo(&d);
        c.push(json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": "b", "name": "Bash", "input": { "command": "sed -i s/a/b/ a.rs" } }] } }).to_string());
        assert!(go(&c, &file(61), &payload()).is_none());
        // And one that did not change anything does not stop a refusal (the hash check already proved it).
        assert!(go(&c, &d, &payload()).is_some());
    }

    #[test]
    fn partial_earlier_read_is_not_enough() {
        let d = file(60);
        let first: String = d.lines().take(30).map(|l| format!("{l}\n")).collect();
        let c = vec![prompt(), read_call("r1", json!({ "limit": 30 })), result("r1", &shown(&first, 1), false)];
        assert!(go(&c, &d, &payload()).is_none());
        // The covered part alone is served from context.
        let mut p = payload();
        p["tool_input"]["limit"] = 30.into();
        assert!(go(&c, &d, &p).is_some());
    }

    #[test]
    fn two_partial_reads_that_together_cover_it_count() {
        let d = file(60);
        let (a, b): (String, String) = (d.lines().take(30).map(|l| format!("{l}\n")).collect(), d.lines().skip(30).map(|l| format!("{l}\n")).collect());
        let c = vec![prompt(), read_call("r1", json!({ "limit": 30 })), result("r1", &shown(&a, 1), false), read_call("r2", json!({ "offset": 31 })), result("r2", &shown(&b, 31), false)];
        assert!(go(&c, &d, &payload()).is_some());
    }

    #[test]
    fn nothing_survives_a_compaction() {
        let d = file(60);
        let mut c = convo(&d);
        c.push(json!({ "type": "system", "subtype": "compact_boundary" }).to_string());
        assert!(go(&c, &d, &payload()).is_none());
        // A read after the boundary counts again.
        c.push(read_call("r2", json!({})));
        c.push(result("r2", &shown(&d, 1), false));
        assert!(go(&c, &d, &payload()).is_some());
    }

    #[test]
    fn an_edit_in_between_resets_it() {
        let d = file(60);
        let mut c = convo(&d);
        c.push(json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use", "id": "e", "name": "Edit", "input": { "file_path": "C:\\p\\a.rs", "old_string": "x", "new_string": "x" } }] } }).to_string());
        assert!(go(&c, &d, &payload()).is_none());
    }

    #[test]
    fn asking_again_after_a_refusal_goes_through() {
        let d = file(60);
        let mut c = convo(&d);
        c.push(read_call("r2", json!({})));
        c.push(result("r2", &format!("{MARKER} The whole file ..."), true));
        assert!(go(&c, &d, &payload()).is_none());
    }

    #[test]
    fn a_failed_read_or_unknown_format_is_not_seen() {
        let d = file(60);
        let c = vec![prompt(), read_call("r1", json!({})), result("r1", "File does not exist.", true)];
        assert!(go(&c, &d, &payload()).is_none());
        let c = vec![prompt(), read_call("r1", json!({})), result("r1", "something else entirely\nnot numbered", false)];
        assert!(go(&c, &d, &payload()).is_none());
    }

    #[test]
    fn subagents_images_small_and_far_reads_are_left_alone() {
        let d = file(60);
        let c = convo(&d);
        let mut p = payload();
        p["agent_id"] = "sub".into();
        assert!(go(&c, &d, &p).is_none());
        let mut p = payload();
        p["tool_input"]["file_path"] = "C:\\p\\pic.png".into();
        assert!(go(&c, &d, &p).is_none());
        let small = file(3);
        assert!(go(&convo(&small), &small, &payload()).is_none());
        let mut far = convo(&d);
        far.push(json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "x".repeat(MAX_DISTANCE + 1) }] } }).to_string());
        assert!(go(&far, &d, &payload()).is_none());
        // No transcript line for the file, or an unreadable file: nothing.
        assert!(go(&[prompt()], &d, &payload()).is_none());
        assert!(decide(&payload(), &c.join("\n"), None).is_none());
    }

    #[test]
    fn crlf_files_and_arrow_format_match() {
        let d = file(60);
        let crlf = d.replace('\n', "\r\n");
        let arrow = shown(&d, 1).replace('\t', "→");
        let c = vec![prompt(), read_call("r1", json!({})), result("r1", &arrow, false)];
        assert!(go(&c, &crlf, &payload()).is_some());
    }

    /// Replay recorded sessions (`CCX_REPLAY_DIR=<dir with .jsonl transcripts> cargo test replay -- --ignored --nocapture`).
    /// For each successful Read, the file's "disk" text is what that Read returned, so a refusal can only be reported
    /// where the content was identical; this measures how often the hook would have fired, and how much it would have
    /// kept out, on real work.
    #[test]
    #[ignore]
    fn replay_recorded_sessions() {
        let Some(dir) = std::env::var_os("CCX_REPLAY_DIR") else { return };
        let mut files = Vec::new();
        let mut stack = vec![PathBuf::from(dir)];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() && p.file_name().is_some_and(|n| n != "subagents") {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "jsonl") && e.metadata().is_ok_and(|m| m.len() < 6_000_000) {
                    files.push(p);
                }
            }
        }
        let (mut sessions, mut reads, mut fires, mut bytes, mut read_bytes) = (0, 0u64, 0u64, 0u64, 0u64);
        for f in files {
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            let lines: Vec<&str> = text.lines().collect();
            let vals: Vec<Value> = lines.iter().map(|l| serde_json::from_str(l).unwrap_or(Value::Null)).collect();
            let mut results: HashMap<String, (String, bool)> = HashMap::new();
            for v in &vals {
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] == "tool_result" {
                        results.insert(b["tool_use_id"].as_str().unwrap_or("").to_owned(), (result_text(&b["content"]), b["is_error"] == true));
                    }
                }
            }
            let (mut s_reads, mut s_fires, mut s_bytes) = (0u64, 0u64, 0u64);
            for (i, v) in vals.iter().enumerate() {
                if v["type"] != "assistant" || v["isSidechain"] == true {
                    continue;
                }
                for b in v["message"]["content"].as_array().into_iter().flatten() {
                    if b["type"] != "tool_use" || b["name"] != "Read" {
                        continue;
                    }
                    let Some((res, err)) = b["id"].as_str().and_then(|id| results.get(id)) else { continue };
                    let Some(rows) = numbered(res).filter(|_| !err) else { continue };
                    let len = rows.iter().map(|r| r.0).max().unwrap_or(0);
                    let mut disk = vec!["\u{0}unknown".to_owned(); len];
                    for (n, t) in rows {
                        disk[n - 1] = t;
                    }
                    let disk = disk.join("\n");
                    let payload = json!({ "tool_name": "Read", "cwd": v["cwd"], "tool_input": b["input"] });
                    s_reads += 1;
                    read_bytes += res.len() as u64;
                    if let Some(fire) = decide(&payload, &lines[..i].join("\n"), Some(&disk)) {
                        s_fires += 1;
                        s_bytes += fire.bytes;
                    }
                }
            }
            if s_reads > 0 {
                sessions += 1;
                reads += s_reads;
                fires += s_fires;
                bytes += s_bytes;
                if s_fires > 0 {
                    println!("{}: {s_reads} reads, {s_fires} refusable, ~{} tokens", f.file_name().unwrap().to_string_lossy(), s_bytes / 4);
                }
            }
        }
        println!("TOTAL {sessions} sessions, {reads} reads ({} tokens read), {fires} refusable, ~{} tokens avoidable ({:.1}% of read tokens)", read_bytes / 4, bytes / 4, 100.0 * bytes as f64 / read_bytes.max(1) as f64);
    }
}
