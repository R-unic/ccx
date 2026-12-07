//! The incremental history scanner.

use super::{parse_ts, Index, Result};
use rusqlite::params;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Tool results and tool inputs are cut to this many bytes.
pub const RESULT_CAP: usize = 4096;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_seen: usize,
    pub files_changed: usize,
    pub rows_added: usize,
    pub cancelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Index tool results (truncated). Off leaves them out entirely.
    pub include_tool_results: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { include_tool_results: true }
    }
}

fn cap(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_owned();
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

fn env_name(cwd: &str) -> String {
    cwd.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(cwd).to_owned()
}

/// Text of a `tool_result` content: a string or an array of text blocks.
fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// Searchable text of a tool call: its string inputs (capped), so commands, patterns and edited text are findable.
fn tool_text(input: &Value) -> String {
    let mut out = String::new();
    if let Some(o) = input.as_object() {
        for v in o.values() {
            if let Some(s) = v.as_str() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&cap(s, 1024));
            }
        }
    }
    cap(&out, 2048)
}

/// The input a permission rule matches on, as `ccx_config::rules::Call::from_input` picks it (same keys).
fn tool_arg(tool: &str, input: &Value) -> String {
    let key = match tool {
        "Bash" | "PowerShell" => "command",
        "WebFetch" => "url",
        "NotebookEdit" => "notebook_path",
        "Read" | "Edit" | "Write" | "MultiEdit" => "file_path",
        _ => return String::new(),
    };
    cap(input.get(key).and_then(Value::as_str).unwrap_or(""), 4096)
}

/// Paths a tool call touches.
fn tool_files(input: &Value) -> String {
    ["file_path", "notebook_path", "path"].iter().filter_map(|k| input.get(*k).and_then(Value::as_str)).collect::<Vec<_>>().join(" ")
}

struct Row {
    /// For a tool call, the one input permission rules look at; empty otherwise.
    arg: String,
    text: String,
    tool: String,
    files: String,
    role: &'static str,
    kind: &'static str,
    uuid: String,
}

struct UsageRow {
    msg_id: String,
    model: String,
    input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
}

/// Rows and usage of one history line.
fn extract(v: &Value, tools: &mut HashMap<String, String>, opt: Options) -> (Vec<Row>, Option<UsageRow>) {
    let uuid = v.get("uuid").and_then(Value::as_str).unwrap_or("").to_owned();
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    let mut rows = Vec::new();
    let mut usage = None;
    // Another session's message is indexed as its words alone, without the CLI's wrapper around them.
    if let Some(m) = ccx_history::peer_entry(v) {
        let text = match m {
            ccx_proto::peer::Inbound::Message { body, .. } => body,
            ccx_proto::peer::Inbound::Notice { text, .. } => text,
        };
        rows.push(Row { arg: String::new(), text: cap(&text, 16 * 1024), tool: String::new(), files: String::new(), role: "user", kind: "peer", uuid });
        return (rows, usage);
    }
    if ty != "user" && ty != "assistant" {
        return (rows, usage);
    }
    let msg = v.get("message");
    let blocks: Vec<Value> = match msg.and_then(|m| m.get("content")) {
        Some(Value::String(s)) => vec![serde_json::json!({"type": "text", "text": s})],
        Some(Value::Array(a)) => a.clone(),
        _ => return (rows, usage),
    };
    let role = if ty == "user" { "user" } else { "assistant" };
    for b in &blocks {
        match b.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                let shown;
                let mut t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if role == "user" {
                    shown = ccx_history::display_text(t);
                    t = shown.trim();
                }
                if !t.is_empty() {
                    rows.push(Row { arg: String::new(), text: cap(t, 16 * 1024), tool: String::new(), files: String::new(), role, kind: role, uuid: uuid.clone() });
                }
            }
            "tool_use" => {
                let name = b.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                let input = b.get("input").cloned().unwrap_or(Value::Null);
                if let Some(id) = b.get("id").and_then(Value::as_str) {
                    tools.insert(id.to_owned(), name.clone());
                }
                rows.push(Row { arg: tool_arg(&name, &input), text: tool_text(&input), files: tool_files(&input), tool: name, role: "assistant", kind: "tool_use", uuid: uuid.clone() });
            }
            "tool_result" if opt.include_tool_results => {
                let t = result_text(b.get("content").unwrap_or(&Value::Null));
                if t.trim().is_empty() {
                    continue;
                }
                let tool = b.get("tool_use_id").and_then(Value::as_str).and_then(|id| tools.get(id)).cloned().unwrap_or_default();
                rows.push(Row { arg: String::new(), text: cap(&t, RESULT_CAP), tool, files: String::new(), role: "user", kind: "tool_result", uuid: uuid.clone() });
            }
            _ => {}
        }
    }
    if ty == "assistant" {
        if let Some((m, u)) = msg.and_then(|m| m.get("usage").map(|u| (m, u))) {
            let n = |k: &str| u.get(k).and_then(Value::as_i64).unwrap_or(0);
            let id = m.get("id").and_then(Value::as_str).unwrap_or("");
            if !id.is_empty() {
                usage = Some(UsageRow {
                    msg_id: id.to_owned(),
                    model: m.get("model").and_then(Value::as_str).unwrap_or("").to_owned(),
                    input: n("input_tokens"),
                    output: n("output_tokens"),
                    cache_read: n("cache_read_input_tokens"),
                    cache_write: n("cache_creation_input_tokens"),
                });
            }
        }
    }
    (rows, usage)
}

/// Every `*.jsonl` directly inside a project folder of `projects_dir`.
pub fn history_files(projects_dir: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for d in std::fs::read_dir(projects_dir).into_iter().flatten().flatten() {
        if !d.path().is_dir() {
            continue;
        }
        for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "jsonl") {
                v.push(p);
            }
        }
    }
    v.sort();
    v
}

impl Index {
    /// Index what is new under `projects_dir`. Checks `cancel` between files; a cancelled run keeps what it finished.
    pub fn update(&mut self, projects_dir: &Path, opt: Options, cancel: &AtomicBool) -> Result<Progress> {
        let mut prog = Progress::default();
        for path in history_files(projects_dir) {
            if cancel.load(Ordering::Relaxed) {
                prog.cancelled = true;
                break;
            }
            prog.files_seen += 1;
            if let Some(n) = self.update_file(&path, opt)? {
                prog.files_changed += 1;
                prog.rows_added += n;
            }
        }
        Ok(prog)
    }

    /// Index one history file. `Some(rows added)` when it had new data.
    pub fn update_file(&mut self, path: &Path, opt: Options) -> Result<Option<usize>> {
        let key = path.to_string_lossy().into_owned();
        let Ok(meta) = std::fs::metadata(path) else { return Ok(None) };
        let size = meta.len() as i64;
        let known: Option<(i64, String)> = self.conn.query_row("SELECT offset, env FROM files WHERE path = ?", [&key], |r| Ok((r.get(0)?, r.get(1)?))).ok();
        let session = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let (offset, mut env) = match &known {
            Some((off, env)) if *off <= size => (*off, env.clone()),
            // The file shrank (rewritten): forget it and read from the start.
            Some(_) => {
                self.conn.execute("DELETE FROM msgs WHERE session = ?", [&session])?;
                self.conn.execute("DELETE FROM meta WHERE session = ?", [&session])?;
                self.conn.execute("DELETE FROM usage WHERE session = ?", [&session])?;
                self.conn.execute("DELETE FROM calls WHERE session = ?", [&session])?;
                (0, String::new())
            }
            None => (0, String::new()),
        };
        if offset == size {
            return Ok(None);
        }
        let Ok(mut f) = std::fs::File::open(path) else { return Ok(None) };
        if f.seek(SeekFrom::Start(offset as u64)).is_err() {
            return Ok(None);
        }
        let mut buf = Vec::with_capacity((size - offset) as usize);
        if f.take((size - offset) as u64).read_to_end(&mut buf).is_err() {
            return Ok(None);
        }
        // Only whole lines: a half-written last line is picked up next time.
        let Some(end) = buf.iter().rposition(|b| *b == b'\n') else { return Ok(None) };
        let chunk = &buf[..=end];
        let mut tools: HashMap<String, String> = HashMap::new();
        let tx = self.conn.transaction()?;
        let mut added = 0;
        {
            let mut ins = tx.prepare("INSERT INTO msgs(text, tool, files, session, env, envname, ts, role, kind, uuid) VALUES (?,?,?,?,?,?,?,?,?,?)")?;
            let mut mins = tx.prepare("INSERT INTO meta(id, ts, role, kind, envname, session) VALUES (?,?,?,?,?,?)")?;
            let mut cins = tx.prepare("INSERT INTO calls(tool, arg, ts, session) VALUES (?,?,?,?)")?;
            let mut uins = tx.prepare("INSERT OR REPLACE INTO usage(msg_id, session, env, envname, ts, model, input, output, cache_read, cache_write, uuid) VALUES (?,?,?,?,?,?,?,?,?,?,?)")?;
            for line in chunk.split(|b| *b == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_slice::<Value>(line) else { continue };
                if env.is_empty() {
                    if let Some(c) = v.get("cwd").and_then(Value::as_str) {
                        env = c.to_owned();
                    }
                }
                let ts = v.get("timestamp").and_then(Value::as_str).and_then(parse_ts).unwrap_or(0);
                let (rows, usage) = extract(&v, &mut tools, opt);
                let name = env_name(&env);
                for r in rows {
                    ins.execute(params![r.text, r.tool, r.files, session, env, name, ts, r.role, r.kind, r.uuid])?;
                    mins.execute(params![tx.last_insert_rowid(), ts, r.role, r.kind, name, session])?;
                    if r.kind == "tool_use" {
                        cins.execute(params![r.tool, r.arg, ts, session])?;
                    }
                    added += 1;
                }
                if let Some(u) = usage {
                    let uuid = v.get("uuid").and_then(Value::as_str).unwrap_or("");
                    uins.execute(params![u.msg_id, session, env, name, ts, u.model, u.input, u.output, u.cache_read, u.cache_write, uuid])?;
                }
            }
        }
        let new_offset = offset + (end + 1) as i64;
        tx.execute("INSERT OR REPLACE INTO files(path, size, offset, session, env) VALUES (?,?,?,?,?)", params![key, size, new_offset, session, env])?;
        tx.commit()?;
        Ok(Some(added))
    }
}
