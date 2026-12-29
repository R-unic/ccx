use crate::Environment;
use ccx_proto::peer::{self, Inbound};
use ccx_proto::ResultImage;
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// How much of each end of a file is read to build the list entry.
const HEAD_LINES: usize = 60;
const TAIL_BYTES: u64 = 128 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub path: PathBuf,
    pub env: Environment,
    /// Last `custom-title` (a rename), else the last `ai-title` (the CLI's generated name), else the first prompt, else the id.
    pub title: String,
    /// `true` when `title` is the session's name (rename or generated) rather than the first prompt.
    pub renamed: bool,
    pub last_prompt: Option<String>,
    pub modified: SystemTime,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub session: SessionInfo,
    /// A short excerpt around the first match.
    pub snippet: String,
}

/// Index every `<dir>/<project>/<session>.jsonl`, newest first. Unreadable or empty files are skipped.
pub fn scan_dir(root: &Path) -> Vec<SessionInfo> {
    let mut out = Vec::new();
    let mut envs: std::collections::HashMap<String, Environment> = std::collections::HashMap::new();
    let Ok(projects) = std::fs::read_dir(root) else { return out };
    for p in projects.flatten() {
        let Ok(files) = std::fs::read_dir(p.path()) else { continue };
        for f in files.flatten() {
            let path = f.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(info) = index_file(&path, &mut envs) {
                out.push(info);
            }
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    out
}

/// The most recently active folders that have saved sessions, newest first, at most `limit`. Much cheaper than
/// `scan_dir`: only file metadata is read for ordering, then just the head of one newest file per project directory,
/// and only until `limit` existing folders are found.
pub fn recent_dirs(root: &Path, limit: usize) -> Vec<PathBuf> {
    let Ok(projects) = std::fs::read_dir(root) else { return Vec::new() };
    let projects: Vec<PathBuf> = projects.flatten().map(|p| p.path()).collect();
    // (mtime, newest files) per project directory.
    let mut newest = per_project(&projects, newest_in);
    newest.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<PathBuf> = Vec::new();
    for (_, files) in newest {
        if out.len() >= limit {
            break;
        }
        let Some(cwd) = files.iter().find_map(|f| head_cwd(f)) else { continue };
        let dir = crate::canonical(Path::new(&cwd));
        if dir.exists() && !crate::is_ephemeral(&dir) && !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

/// Run `f` over every project directory. Each one is independent disk I/O, so they are split across threads.
fn per_project<T: Send>(projects: &[PathBuf], f: impl Fn(&Path) -> Option<T> + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let chunk = projects.len().div_ceil(threads).max(1);
    let f = &f;
    std::thread::scope(|sc| {
        let handles: Vec<_> = projects.chunks(chunk).map(|part| sc.spawn(move || part.iter().filter_map(|p| f(p)).collect::<Vec<_>>())).collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// The session files of one project directory with their times, newest first.
fn session_files(dir: &Path) -> Vec<(SystemTime, PathBuf)> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut js: Vec<(SystemTime, PathBuf)> = read
        .flatten()
        .filter(|f| f.path().extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    js.sort_by(|a, b| b.0.cmp(&a.0));
    js
}

/// A project directory's newest session file time, with its three newest files.
fn newest_in(dir: &Path) -> Option<(SystemTime, Vec<PathBuf>)> {
    let js = session_files(dir);
    let newest = js.first()?.0;
    Some((newest, js.into_iter().take(3).map(|(_, p)| p).collect()))
}

/// The CLI's directory name for a folder: everything but ASCII letters and digits becomes `-`.
fn slug(p: &Path) -> String {
    p.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect()
}

/// For each of `envs`, its newest `limit` sessions that are not `archived`, followed by its newest `limit` archived
/// ones. Sessions of the folder's git worktrees (`.claude\worktrees`, also removed ones) count as the folder's. Unlike `scan_dir`, only the directories of these folders are listed in full and only the files returned are
/// opened, so the cost does not grow with the rest of the history.
pub fn recent_sessions(root: &Path, envs: &[Environment], limit: usize, archived: impl Fn(&str) -> bool) -> Vec<Vec<SessionInfo>> {
    let projects: Vec<PathBuf> = std::fs::read_dir(root).map(|r| r.flatten().map(|p| p.path()).collect()).unwrap_or_default();
    let slugs: Vec<String> = envs.iter().map(|e| slug(&e.id)).collect();
    // A directory belongs to a folder by its name, or else (8.3 or cut-off names) by the `cwd` its newest files record.
    let dirs = per_project(&projects, |dir| {
        let files = session_files(dir);
        if files.is_empty() {
            return None;
        }
        let name = dir.file_name()?.to_string_lossy().to_ascii_lowercase();
        let cwd = files.iter().take(3).find_map(|(_, f)| head_cwd(f)).map(Environment::from_path);
        let main = cwd.as_ref().map(|c| crate::project_of(&c.id));
        let owners: Vec<usize> = (0..envs.len()).filter(|&i| slugs[i] == name || cwd.as_ref() == Some(&envs[i]) || main.as_ref() == Some(&envs[i].id)).collect();
        (!owners.is_empty()).then_some((owners, files))
    });
    let mut cache = std::collections::HashMap::new();
    envs.iter()
        .enumerate()
        .map(|(i, env)| {
            let mut files: Vec<&(SystemTime, PathBuf)> = dirs.iter().filter(|(owners, _)| owners.contains(&i)).flat_map(|(_, f)| f).collect();
            files.sort_by(|a, b| b.0.cmp(&a.0));
            let (mut recent, mut old) = (Vec::new(), Vec::new());
            for (_, path) in files {
                let Some(id) = path.file_stem().map(|s| s.to_string_lossy()) else { continue };
                let list = if archived(&id) { &mut old } else { &mut recent };
                if list.len() < limit {
                    list.extend(index_file(path, &mut cache).filter(|s| &s.env == env || crate::project_of(&s.env.id) == env.id));
                }
            }
            recent.append(&mut old);
            recent
        })
        .collect()
}

/// Every line of a session file, also past one that is not UTF-8: a line cut mid-character by a crash must not hide
/// the ones written after it.
pub fn lines_lossy(r: impl BufRead) -> impl Iterator<Item = String> {
    r.split(b'\n').map_while(Result::ok).map(|mut b| {
        if b.last() == Some(&b'\r') {
            b.pop();
        }
        String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}

/// The `cwd` recorded near the top of a session file.
fn head_cwd(path: &Path) -> Option<String> {
    let f = File::open(path).ok()?;
    lines_lossy(BufReader::new(f))
        .take(HEAD_LINES)
        .filter(|l| l.contains("\"cwd\""))
        .find_map(|l| serde_json::from_str::<Value>(&l).ok()?.get("cwd")?.as_str().map(str::to_owned))
}

fn index_file(path: &Path, envs: &mut std::collections::HashMap<String, Environment>) -> Option<SessionInfo> {
    let meta = std::fs::metadata(path).ok()?;
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let mut cwd: Option<String> = None;
    let mut first_prompt: Option<String> = None;
    let mut f = File::open(path).ok()?;
    for line in lines_lossy(BufReader::new(&f)).take(HEAD_LINES) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if cwd.is_none() {
            cwd = v.get("cwd").and_then(Value::as_str).map(str::to_owned);
        }
        if first_prompt.is_none() && v.get("type").and_then(Value::as_str) == Some("user") && !is_meta(&v) && !is_injected(&v) {
            first_prompt = user_text(&v).filter(|t| !t.trim().is_empty());
        }
        if cwd.is_some() && first_prompt.is_some() {
            break;
        }
    }
    let (title, last_prompt) = tail_names(&mut f, meta.len())?;
    // A session with neither a prompt nor a title is an empty shell; hide it.
    if first_prompt.is_none() && title.is_none() {
        return None;
    }
    let renamed = title.is_some();
    let title = title.or(first_prompt).map(|t| one_line(&t, 120)).unwrap_or_else(|| id.clone());
    Some(SessionInfo {
        id,
        path: path.to_path_buf(),
        env: envs.entry(cwd.clone().unwrap_or_default()).or_insert_with(|| Environment::from_path(cwd.as_deref().unwrap_or(""))).clone(),
        title,
        renamed,
        last_prompt: last_prompt.map(|t| one_line(&t, 200)),
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        bytes: meta.len(),
    })
}

/// Names and last prompt recorded near the end of a session file (they are appended, the last of each wins).
/// A `custom-title` (a rename) beats an `ai-title` (the CLI's generated name).
fn tail_names(f: &mut File, len: u64) -> Option<(Option<String>, Option<String>)> {
    let (mut custom, mut ai, mut last_prompt) = (None, None, None);
    let start = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    f.take(TAIL_BYTES).read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let mut lines = tail.lines();
    if start > 0 {
        lines.next(); // probably a partial line
    }
    for line in lines {
        if !(line.contains("\"custom-title\"") || line.contains("\"ai-title\"") || line.contains("\"last-prompt\"")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let text = |k: &str| v.get(k).and_then(Value::as_str).filter(|t| !t.trim().is_empty()).map(|t| typed_command(t).unwrap_or_else(|| t.to_owned()));
        match v.get("type").and_then(Value::as_str) {
            Some("custom-title") => custom = text("customTitle"),
            Some("ai-title") => ai = text("aiTitle"),
            Some("last-prompt") => last_prompt = text("lastPrompt"),
            _ => {}
        }
    }
    Some((custom.or(ai), last_prompt))
}

/// The history file `<root>/<project>/<id>.jsonl` of a session, if it exists.
pub fn session_path(root: &Path, id: &str) -> Option<PathBuf> {
    let file = format!("{id}.jsonl");
    std::fs::read_dir(root).ok()?.flatten().map(|p| p.path().join(&file)).find(|p| p.is_file())
}

/// The name of a saved or running session (rename, else the CLI's generated title) read from the tail of its file
/// under `root`, or `None` when it has no name yet. Cheap enough to poll: one small read per call.
pub fn session_name(root: &Path, id: &str) -> Option<String> {
    let path = session_path(root, id)?;
    let mut f = File::open(&path).ok()?;
    let len = f.metadata().ok()?.len();
    tail_names(&mut f, len)?.0.map(|t| one_line(&t, 120))
}

/// The uuid of a session file's last reply (`--resume-session-at` continues after it). Read from the end, since these
/// files grow into the hundreds of MB.
pub fn last_reply(path: &Path) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut size = TAIL_BYTES;
    loop {
        let start = len.saturating_sub(size);
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut tail = Vec::new();
        f.by_ref().take(size).read_to_end(&mut tail).ok()?;
        let tail = String::from_utf8_lossy(&tail);
        // Before the first line break is probably only part of a line.
        let whole = if start == 0 { &tail[..] } else { tail.split_once('\n').map_or("", |t| t.1) };
        let reply = |l: &str| {
            let v = l.contains("\"type\":\"assistant\"").then(|| serde_json::from_str::<Value>(l).ok())??;
            (v["type"] == "assistant" && !is_meta(&v)).then(|| v["uuid"].as_str().map(str::to_owned))?
        };
        if let Some(uuid) = whole.lines().rev().find_map(reply) {
            return Some(uuid);
        }
        if start == 0 {
            return None;
        }
        size *= 8;
    }
}

/// Lines the CLI injects as "user" turns that are not something the person typed.
pub(crate) fn is_meta(v: &Value) -> bool {
    v.get("isMeta").and_then(Value::as_bool) == Some(true) || v.get("isSidechain").and_then(Value::as_bool) == Some(true)
}

/// A "user" turn the CLI sent on its own: a background task's `<task-notification>`, a message from another session
/// and the like (`origin.kind` other than `human`, or `promptSource: system`). Claude's reply to it is still real;
/// only the turn's own text is not something the person said.
pub(crate) fn is_injected(v: &Value) -> bool {
    let origin = v.get("origin").and_then(|o| o.get("kind")).and_then(Value::as_str);
    origin.is_some_and(|k| k != "human") || v.get("promptSource").and_then(Value::as_str) == Some("system")
}

pub(crate) fn user_text(v: &Value) -> Option<String> {
    let c = v.get("message")?.get("content")?;
    let raw = match c {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|b| (b.get("type")?.as_str()? == "text").then(|| b.get("text")?.as_str().map(str::to_owned)).flatten()),
        _ => None,
    }?;
    Some(display_text(&raw))
}

/// A user turn's text as the person sees it: the CLI's wrappers undone. A typed slash command becomes `/x args`;
/// a `<local-command-stdout>` turn (a local command's output) becomes just that output. Anything else is unchanged.
/// Every reader of user text from a session file should go through this so wrapper tags never reach the screen.
pub fn display_text(raw: &str) -> String {
    if let Some(cmd) = typed_command(raw) {
        return cmd;
    }
    if let Some(out) = tag_body(raw, "local-command-stdout") {
        return out.to_owned();
    }
    raw.to_owned()
}

/// The text between `<tag>` and `</tag>`, trimmed.
fn tag_body<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let from = s.find(&open)? + open.len();
    let len = s[from..].find(&format!("</{tag}>"))?;
    Some(s[from..from + len].trim())
}

/// The CLI stores a typed slash command as `<command-message>..</command-message><command-name>/x</command-name>
/// <command-args>..</command-args>`; this returns what the person typed (`/x args`), or `None` for any other text.
fn typed_command(s: &str) -> Option<String> {
    let name = match tag_body(s, "command-name") {
        Some(n) if !n.is_empty() => n.to_owned(),
        // Only `<command-message>x</command-message>` (e.g. in a saved title): the command is `/x`.
        _ => format!("/{}", tag_body(s, "command-message").filter(|m| !m.is_empty())?.trim_start_matches('/')),
    };
    Some(match tag_body(s, "command-args").filter(|a| !a.is_empty()) {
        Some(args) => format!("{name} {args}"),
        None => name,
    })
}

pub(crate) fn one_line(s: &str, max: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        format!("{}…", flat.chars().take(max).collect::<String>())
    }
}

/// Case-insensitive substring search over the text of user and assistant messages. Files are scanned in parallel
/// (one worker per core, pulling the next newest file), each streamed line by line into a reused buffer; the
/// prefilter is an allocation-free ASCII case-insensitive byte scan, so JSON is parsed only for lines that match.
/// Results keep the input (newest first) order, capped at 200; `cancel` is checked between files and every few
/// hundred lines.
pub fn search(sessions: &[SessionInfo], query: &str, cancel: &AtomicBool) -> Vec<SearchHit> {
    use std::sync::atomic::AtomicUsize;
    const MAX_HITS: usize = 200;
    let needle = query.trim().to_lowercase();
    if needle.is_empty() || sessions.is_empty() {
        return Vec::new();
    }
    let next = AtomicUsize::new(0);
    let found = AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<SearchHit>>> = sessions.iter().map(|_| std::sync::Mutex::new(None)).collect();
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).min(sessions.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= sessions.len() || cancel.load(Ordering::Relaxed) || found.load(Ordering::Relaxed) >= MAX_HITS {
                    break;
                }
                if let Some(hit) = search_one(&sessions[i], &needle, cancel) {
                    found.fetch_add(1, Ordering::Relaxed);
                    *slots[i].lock().unwrap() = Some(hit);
                }
            });
        }
    });
    slots.into_iter().filter_map(|m| m.into_inner().unwrap()).take(MAX_HITS).collect()
}

fn search_one(s: &SessionInfo, needle: &str, cancel: &AtomicBool) -> Option<SearchHit> {
    if s.title.to_lowercase().contains(needle) {
        return Some(SearchHit { session: s.clone(), snippet: s.title.clone() });
    }
    let ascii = needle.is_ascii();
    let mut r = BufReader::with_capacity(256 * 1024, File::open(&s.path).ok()?);
    let mut buf: Vec<u8> = Vec::with_capacity(8 * 1024);
    let mut n = 0usize;
    loop {
        buf.clear();
        if r.read_until(b'\n', &mut buf).ok()? == 0 {
            return None;
        }
        n += 1;
        if n % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        // Cheap pre-filter: skip UTF-8 decoding and JSON parsing for lines that cannot match.
        let maybe = if ascii {
            find_ascii_ci(&buf, needle.as_bytes())
        } else {
            String::from_utf8_lossy(&buf).to_lowercase().contains(needle)
        };
        if !maybe {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else { continue };
        let peer = peer_entry(&v);
        if peer.is_none() && !matches!(v.get("type").and_then(Value::as_str), Some("user" | "assistant")) {
            continue;
        }
        let text = match peer {
            Some(Inbound::Message { body, .. }) => Some(body),
            Some(Inbound::Notice { text, .. }) => Some(text),
            None => message_text(&v),
        };
        if let Some(text) = text {
            if let Some(pos) = text.to_lowercase().find(needle) {
                return Some(SearchHit { session: s.clone(), snippet: snippet(&text, pos, needle.len()) });
            }
        }
    }
}

/// Whether `hay` contains `needle` (already lowercase ASCII), ignoring ASCII case. No allocation; skips ahead with
/// a scan for the needle's first byte in either case.
fn find_ascii_ci(hay: &[u8], needle: &[u8]) -> bool {
    let Some((&first, _)) = needle.split_first() else { return true };
    let (lo, up) = (first, first.to_ascii_uppercase());
    let Some(last_start) = hay.len().checked_sub(needle.len()) else { return false };
    let mut i = 0;
    while i <= last_start {
        match hay[i..=last_start].iter().position(|&b| b == lo || b == up) {
            None => return false,
            Some(p) => {
                i += p;
                if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
                    return true;
                }
                i += 1;
            }
        }
    }
    false
}

pub(crate) fn message_text(v: &Value) -> Option<String> {
    let c = v.get("message")?.get("content")?;
    match c {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => {
            let parts: Vec<&str> = a.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        _ => None,
    }
}

fn snippet(text: &str, byte_pos: usize, len: usize) -> String {
    // `to_lowercase` can change byte offsets for exotic characters; clamp to a char boundary.
    let mut start = byte_pos.saturating_sub(40).min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (byte_pos + len + 80).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    one_line(&text[start..end], 160)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// The readable conversation of one session file: typed prompts and assistant text, in order. Tool calls, tool results,
/// thinking, meta lines and sidechains are skipped. Streams line by line; `max` keeps only the last `max` messages so
/// opening a huge session stays bounded.
pub fn load_messages(path: &Path, max: usize) -> Vec<(Role, String)> {
    let mut out: std::collections::VecDeque<(Role, String)> = std::collections::VecDeque::new();
    let Ok(f) = File::open(path) else { return Vec::new() };
    for line in lines_lossy(BufReader::new(f)) {
        let role = if line.contains("\"type\":\"user\"") {
            Role::User
        } else if line.contains("\"type\":\"assistant\"") {
            Role::Assistant
        } else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if is_meta(&v) || (role == Role::User && is_injected(&v)) {
            continue;
        }
        let text = match role {
            Role::User => user_text(&v),
            Role::Assistant => message_text(&v),
        };
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else { continue };
        if out.len() == max.max(1) {
            out.pop_front();
        }
        out.push_back((role, text));
    }
    out.into()
}

/// One row of a saved session: a message, or a tool call with its result (when the file has one).
#[derive(Debug, Clone, PartialEq)]
pub enum HistoryEntry {
    Message(Role, String),
    /// A thinking block's text (only saved when the API sent thinking text).
    Thinking(String),
    /// A message from another session, or the CLI's report about one.
    Peer(Inbound),
    Tool { id: String, name: String, input: Value, result: Option<String>, is_error: bool },
}

/// What another session put into this one, as a saved line records it: its own "user" turn when the session was idle,
/// a `queued_command` attachment when it arrived during a turn.
pub fn peer_entry(v: &Value) -> Option<Inbound> {
    if v["isSidechain"] == true {
        return None;
    }
    match v["type"].as_str()? {
        "user" => peer::inbound(&v["origin"], &v["message"]["content"], v["isMeta"] == true),
        "attachment" if v["attachment"]["type"] == "queued_command" => peer::inbound(&v["attachment"]["origin"], &v["attachment"]["prompt"], true),
        _ => None,
    }
}

/// How much of the end of a session file is searched for an idle notice.
const NOTICE_TAIL: u64 = 1 << 20;

/// The idle notices a session file holds after the `SendMessage` call `call`, each with its line's uuid. In `-p` mode
/// the CLI saves them and sends nothing of them to stdout. Only the end of the file is read: where the call is further
/// back than that, everything read came after it.
pub fn idle_notices_after(path: &Path, call: &str) -> Vec<(String, Inbound)> {
    let mut bytes = Vec::new();
    let read = File::open(path).and_then(|mut f| {
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(NOTICE_TAIL)))?;
        f.read_to_end(&mut bytes)
    });
    if read.is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let from = text.lines().position(|l| l.contains(call)).map_or(0, |i| i + 1);
    text.lines()
        .skip(from)
        .filter(|l| l.contains("[Cross-session idle notice]"))
        .filter_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            let notice = peer_entry(&v).filter(|m| matches!(m, Inbound::Notice { idle: true, .. }))?;
            Some((v["uuid"].as_str()?.to_owned(), notice))
        })
        .collect()
}

/// Like [`load_messages`] but keeps tool calls (with their results) in order, so a reopened session shows what Claude did.
/// Thinking text is kept; meta lines and sidechains are still skipped; `max` keeps only the last `max` entries.
pub fn load_history(path: &Path, max: usize) -> Vec<HistoryEntry> {
    load_history_timed(path, max).into_iter().map(|(_, e)| e).collect()
}

/// [`load_history`] with the time each entry was written, in milliseconds since the Unix epoch.
pub fn load_history_timed(path: &Path, max: usize) -> Vec<(Option<u64>, HistoryEntry)> {
    rows(path, max, false).into_iter().map(|(at, e, _)| (at, e)).collect()
}

/// A saved entry with the time it was written and its images: a tool result's, or those attached to a user message.
pub type SavedRow = (Option<u64>, HistoryEntry, Vec<ResultImage>);

/// [`load_history_timed`] with the images, for drawing the session again. A user message that is only images is kept,
/// with empty text. Decoding costs memory, so readers of text alone use the others.
pub fn load_history_with_images(path: &Path, max: usize) -> Vec<SavedRow> {
    rows(path, max, true)
}

fn rows(path: &Path, max: usize, images: bool) -> Vec<SavedRow> {
    let mut out: std::collections::VecDeque<SavedRow> = std::collections::VecDeque::new();
    let Ok(f) = File::open(path) else { return Vec::new() };
    let cap = max.max(1);
    let push = |out: &mut std::collections::VecDeque<SavedRow>, at: Option<u64>, e: HistoryEntry| {
        if out.len() == cap {
            out.pop_front();
        }
        out.push_back((at, e, Vec::new()));
    };
    for line in lines_lossy(BufReader::new(f)) {
        let is_user = line.contains("\"type\":\"user\"");
        let queued = line.contains("\"queued_command\"");
        if !is_user && !queued && !line.contains("\"type\":\"assistant\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let at = v["timestamp"].as_str().and_then(crate::speed::parse_ts);
        if let Some(m) = peer_entry(&v) {
            push(&mut out, at, HistoryEntry::Peer(m));
            continue;
        }
        // Any other attachment is not part of the conversation, whatever its text mentions.
        if is_meta(&v) || v["type"] == "attachment" {
            continue;
        }
        let blocks = v.get("message").and_then(|m| m.get("content")).and_then(Value::as_array);
        if is_user {
            for b in blocks.into_iter().flatten().filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")) {
                let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
                let text = match b.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(a)) => a.iter().filter_map(|x| x.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
                    _ => String::new(),
                };
                let bad = b.get("is_error").and_then(Value::as_bool) == Some(true);
                if let Some((_, HistoryEntry::Tool { result, is_error, .. }, shown)) = out.iter_mut().rev().find(|(_, e, _)| matches!(e, HistoryEntry::Tool { id: i, .. } if i == id)) {
                    *result = Some(text);
                    *is_error = bad;
                    if images {
                        *shown = b.get("content").map(|c| ccx_proto::image_blocks(c, ccx_proto::MAX_RESULT_IMAGES)).unwrap_or_default();
                    }
                }
            }
            // Only a real user line: a replayed request blob repeats the images of earlier turns.
            let attached = if images && v["type"] == "user" { ccx_proto::image_blocks(&v["message"]["content"], usize::MAX) } else { Vec::new() };
            let text = user_text(&v).filter(|t| !t.trim().is_empty());
            if (text.is_some() || !attached.is_empty()) && !is_injected(&v) {
                push(&mut out, at, HistoryEntry::Message(Role::User, text.unwrap_or_default()));
                if let Some(row) = out.back_mut() {
                    row.2 = attached;
                }
            }
        } else {
            match v.get("message").and_then(|m| m.get("content")) {
                Some(Value::String(s)) if !s.trim().is_empty() => push(&mut out, at, HistoryEntry::Message(Role::Assistant, s.clone())),
                _ => {
                    for b in blocks.into_iter().flatten() {
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(t) = b.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                                    push(&mut out, at, HistoryEntry::Message(Role::Assistant, t.to_owned()));
                                }
                            }
                            // Empty when the API sent only a signature: nothing to show, so no row.
                            Some("thinking") => {
                                if let Some(t) = b.get("thinking").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                                    push(&mut out, at, HistoryEntry::Thinking(t.to_owned()));
                                }
                            }
                            Some("tool_use") => {
                                let g = |k: &str| b.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
                                push(&mut out, at, HistoryEntry::Tool { id: g("id"), name: g("name"), input: b.get("input").cloned().unwrap_or(Value::Null), result: None, is_error: false });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    out.into()
}

/// Whether the background task writing `output` still runs. Its shell holds the file open for writing until it ends,
/// however it ends (finished, stopped, or its process gone), so a file nobody is writing belongs to a dead task.
pub fn task_running(output: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_DELETE: u32 = 4;
        const ERROR_SHARING_VIOLATION: i32 = 32;
        // Not sharing writes makes the open fail while a writer has the file; other readers do not count.
        let open = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(output);
        matches!(open, Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
    }
    #[cfg(not(windows))]
    output.exists()
}

/// A background Bash task a saved session started that has no completion notice yet.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingTask {
    pub task_id: String,
    pub description: String,
    pub output_path: String,
    /// Milliseconds since the Unix epoch of the tool result that announced it.
    pub started: Option<u64>,
}

/// Background tasks of a session that still run, read from its file: a Bash result "Command running in background with
/// ID: <id>. Output is being written to: <path>" opens one, a `<task-id>` in a task-notification turn or a `TaskStop`
/// result (which gets no notification) closes it. This is how tasks of a session started in another Claude Code (whose
/// process ccx cannot attach to) can still be listed. A task that ended without a trace is dropped by `task_running`.
pub fn pending_tasks(path: &Path) -> Vec<PendingTask> {
    let Ok(f) = File::open(path) else { return Vec::new() };
    let mut described: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut open: Vec<PendingTask> = Vec::new();
    for line in lines_lossy(BufReader::new(f)) {
        if line.contains("<task-id>") {
            // A notification turn; the id sits between the tags (the text is JSON-escaped but the tags are plain).
            let mut rest = line.as_str();
            while let Some(i) = rest.find("<task-id>") {
                rest = &rest[i + "<task-id>".len()..];
                let id = rest.split("</task-id>").next().unwrap_or_default();
                open.retain(|t| t.task_id != id);
            }
            continue;
        }
        if line.contains("Successfully stopped task: ") {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(id) = v.get("toolUseResult").and_then(|r| r.get("task_id")).and_then(Value::as_str) {
                open.retain(|t| t.task_id != id);
            }
        } else if line.contains("\"run_in_background\":true") {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            for b in v.get("message").and_then(|m| m.get("content")).and_then(Value::as_array).into_iter().flatten() {
                let (Some(id), Some(input)) = (b.get("id").and_then(Value::as_str), b.get("input")) else { continue };
                let d = input.get("description").or_else(|| input.get("command")).and_then(Value::as_str).unwrap_or("Background task");
                described.insert(id.to_owned(), one_line(d, 80));
            }
        } else if line.contains("running in background with ID: ") {
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            for b in v.get("message").and_then(|m| m.get("content")).and_then(Value::as_array).into_iter().flatten() {
                if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let text = match b.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Array(a)) => a.iter().filter_map(|x| x.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
                    _ => continue,
                };
                let Some(after) = text.split("with ID: ").nth(1) else { continue };
                let task_id: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
                let Some(rest) = text.split("written to: ").nth(1) else { continue };
                let output_path = rest.find(".output").map_or_else(|| rest.lines().next().unwrap_or(rest), |i| &rest[..i + ".output".len()]).trim().to_owned();
                if task_id.is_empty() || output_path.is_empty() {
                    continue;
                }
                let tool_use = b.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
                let description = described.get(tool_use).cloned().unwrap_or_else(|| "Background task".to_owned());
                let started = v.get("timestamp").and_then(Value::as_str).and_then(crate::speed::parse_ts);
                open.push(PendingTask { task_id, description, output_path, started });
            }
        }
    }
    open.retain(|t| task_running(Path::new(&t.output_path)));
    open
}

#[cfg(test)]
mod load_tests {
    use super::*;

    #[test]
    fn last_reply_is_found_behind_a_long_tail_and_skips_subagents() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.jsonl");
        let line = |ty: &str, uuid: &str, side: bool, text: &str| serde_json::json!({"type": ty, "uuid": uuid, "isSidechain": side, "message": {"content": text}}).to_string();
        let big = "x".repeat(400_000);
        std::fs::write(&p, [line("user", "u1", false, "hi"), line("assistant", "a1", false, "hello"), line("assistant", "side", true, "sub"), line("user", "u2", false, &big)].join("\n")).unwrap();
        assert_eq!(last_reply(&p).as_deref(), Some("a1"));
        std::fs::write(&p, line("user", "u1", false, "says \"type\":\"assistant\"")).unwrap();
        assert_eq!(last_reply(&p), None);
        assert_eq!(last_reply(&dir.path().join("none")), None);
    }

    #[test]
    fn messages_from_other_sessions_come_back_from_a_saved_session() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let origin = r#""origin":{"kind":"peer","from":"uds:x","name":"Other","body":"BODY"}"#;
        let idle = format!(r#"{{"type":"user","isMeta":true,{},"message":{{"role":"user","content":"wrapped"}}}}"#, origin.replace("BODY", "while idle"));
        let busy = format!(r#"{{"type":"attachment","attachment":{{"type":"queued_command","prompt":"wrapped",{}}}}}"#, origin.replace("BODY", "mid turn"));
        let other = r#"{"type":"attachment","attachment":{"type":"deferred_tools_record","note":"queued_command"}}"#;
        std::fs::write(&path, format!("{idle}\n{other}\n{busy}\n")).unwrap();
        let said = |body: &str| HistoryEntry::Peer(Inbound::Message { from: "uds:x".into(), name: "Other".into(), body: body.into() });
        assert_eq!(load_history(&path, 10), vec![said("while idle"), said("mid turn")]);
    }

    #[test]
    fn pending_tasks_are_started_minus_notified() {
        let dir = tempfile::tempdir().unwrap();
        let (o1, o2, o3) = (dir.path().join("a.output"), dir.path().join("b.output"), dir.path().join("c.output"));
        // A running task's shell has its output file open for writing.
        let writer = |p: &Path| std::fs::File::create(p).unwrap();
        let (_w1, w2, _w3) = (writer(&o1), writer(&o2), writer(&o3));
        let use_line = |id: &str, d: &str| format!(r#"{{"type":"assistant","message":{{"role":"assistant","content":[{{"type":"tool_use","id":"{id}","name":"Bash","input":{{"command":"x","description":"{d}","run_in_background":true}}}}]}}}}"#);
        let res_line = |id: &str, t: &str, o: &std::path::Path| {
            let out = o.to_string_lossy().replace('\\', "\\\\");
            format!(r#"{{"type":"user","timestamp":"1970-01-01T00:01:00.000Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"{id}","content":"Command running in background with ID: {t}. Output is being written to: {out}"}}]}}}}"#)
        };
        let done = r#"{"type":"user","origin":{"kind":"task-notification"},"message":{"role":"user","content":"<task-notification>\n<task-id>t1</task-id>\n</task-notification>"}}"#;
        let stopped = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"u4","content":"{\"message\":\"Successfully stopped task: t3 (x)\"}"}]},"toolUseResult":{"message":"Successfully stopped task: t3 (x)","task_id":"t3","task_type":"local_bash"}}"#;
        let text = [use_line("u1", "first"), res_line("u1", "t1", &o1), use_line("u2", "second"), res_line("u2", "t2", &o2), use_line("u3", "third"), res_line("u3", "t3", &o3), done.to_owned(), stopped.to_owned()].join("\n");
        let p = dir.path().join("s.jsonl");
        std::fs::write(&p, text).unwrap();
        let got = pending_tasks(&p);
        assert_eq!(got.len(), 1, "notified and stopped tasks are over: {got:?}");
        assert_eq!((got[0].task_id.as_str(), got[0].description.as_str()), ("t2", "second"));
        assert_eq!(got[0].started, Some(60_000));
        // Killed with its process: no line says so, but nothing writes its output any more.
        drop(w2);
        if cfg!(windows) {
            let _reader = std::fs::File::open(&o2).unwrap();
            assert_eq!(pending_tasks(&p), []);
        }
    }

    #[test]
    fn loads_text_only_and_bounds() {
        let dir = std::env::temp_dir().join(format!("ccx-hist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.jsonl");
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"hello"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"hi there"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"r"}]}}"#,
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"meta"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"again"}]}}"#,
        ];
        std::fs::write(&p, lines.join("\n")).unwrap();
        let all = load_messages(&p, 100);
        assert_eq!(all, vec![(Role::User, "hello".into()), (Role::Assistant, "hi there".into()), (Role::User, "again".into())]);
        assert_eq!(load_messages(&p, 2).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typed_slash_command_shows_as_typed() {
        let wrapped = "<command-message>triage-feedback</command-message>\n<command-name>/triage-feedback</command-name>\n<command-args>check the thread</command-args>";
        assert_eq!(typed_command(wrapped).as_deref(), Some("/triage-feedback check the thread"));
        assert_eq!(typed_command("<command-name>/x</command-name><command-args></command-args>").as_deref(), Some("/x"));
        assert_eq!(typed_command("<command-message>triage-feedback</command-message>").as_deref(), Some("/triage-feedback"));
        assert_eq!(typed_command("plain text"), None);
        assert_eq!(display_text("<local-command-stdout>Compacted</local-command-stdout>"), "Compacted");
        assert_eq!(display_text("<local-command-stdout></local-command-stdout>"), "");
        assert_eq!(display_text("plain <b>text</b>"), "plain <b>text</b>");
    }

    #[test]
    fn skips_injected_turns_but_keeps_the_reply() {
        let dir = std::env::temp_dir().join(format!("ccx-hist-inj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.jsonl");
        let lines = [
            r#"{"type":"user","origin":{"kind":"human"},"message":{"role":"user","content":"real"}}"#,
            r#"{"type":"user","origin":{"kind":"task-notification"},"promptSource":"system","message":{"role":"user","content":"<task-notification>\n<task-id>x</task-id>\n</task-notification>"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"the task finished"}]}}"#,
        ];
        std::fs::write(&p, lines.join("\n")).unwrap();
        let want = vec![HistoryEntry::Message(Role::User, "real".into()), HistoryEntry::Message(Role::Assistant, "the task finished".into())];
        assert_eq!(load_history(&p, 100), want);
        assert_eq!(load_messages(&p, 100).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn ascii_ci_finder() {
        assert!(find_ascii_ci(b"Hello World", b"o w"));
        assert!(find_ascii_ci(b"xxFOOxx", b"foo"));
        assert!(!find_ascii_ci(b"fo", b"foo"));
        assert!(!find_ascii_ci(b"fofofo", b"foo"));
        assert!(find_ascii_ci(b"fofoFoO", b"foo"));
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use std::time::Instant;

    /// A 2,000-message session (plus tool lines, as in real files) must list and load quickly (target < 100 ms release).
    #[test]
    fn switching_to_a_2000_message_session_is_fast() {
        let root = std::env::temp_dir().join(format!("ccx-perf-{}", std::process::id()));
        let proj = root.join("C--proj");
        std::fs::create_dir_all(&proj).unwrap();
        let mut body = String::new();
        for i in 0..2000 {
            let text = format!("message {i} {}", "lorem ipsum dolor sit amet ".repeat(12));
            if i % 2 == 0 {
                body += &format!("{{\"type\":\"user\",\"cwd\":\"C:/proj\",\"sessionId\":\"s\",\"message\":{{\"role\":\"user\",\"content\":\"{text}\"}}}}\n");
            } else {
                body += &format!("{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}\n");
                body += "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"content\":\"ok\"}]}}\n";
            }
        }
        std::fs::write(proj.join("s.jsonl"), body).unwrap();
        let t = Instant::now();
        let list = scan_dir(&root);
        let listed = t.elapsed();
        let t = Instant::now();
        let msgs = load_messages(&list[0].path, 400);
        let loaded = t.elapsed();
        eprintln!("list: {listed:?}, load 400 of 2000: {loaded:?}");
        assert_eq!(msgs.len(), 400);
        let limit = if cfg!(debug_assertions) { 1000 } else { 100 };
        assert!((listed + loaded).as_millis() < limit, "too slow: {:?}", listed + loaded);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn history_keeps_tool_calls_with_results() {
        let dir = std::env::temp_dir().join(format!("ccx-hist-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s.jsonl");
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"go"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"looking"},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a.rs"}}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"fn main(){}"}]}}"#,
        ];
        std::fs::write(&f, lines.join("
")).unwrap();
        let h = load_history(&f, 50);
        assert_eq!(h.len(), 4);
        assert_eq!(h[1], HistoryEntry::Thinking("x".into()));
        assert!(matches!(&h[3], HistoryEntry::Tool { name, result: Some(r), is_error: false, .. } if name == "Read" && r == "fn main(){}"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn history_skips_thinking_blocks_without_text() {
        let dir = std::env::temp_dir().join(format!("ccx-hist-think-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s.jsonl");
        let line = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"","signature":"sig"},{"type":"text","text":"hi"}]}}"#;
        std::fs::write(&f, line).unwrap();
        assert_eq!(load_history(&f, 50), vec![HistoryEntry::Message(Role::Assistant, "hi".into())]);
        std::fs::write(&f, line.replacen('{', r#"{"timestamp":"1970-01-01T00:01:00.500Z","#, 1)).unwrap();
        assert_eq!(load_history_timed(&f, 50), vec![(Some(60_500), HistoryEntry::Message(Role::Assistant, "hi".into()))]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_idle_notice_is_found_after_the_call_that_asked_for_it() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/claude/idle_notice_saved.jsonl");
        let found = idle_notices_after(&path, "toolu_01W8Ead8x2qHfHrpxVZpHXWt");
        assert!(matches!(found.as_slice(), [(uuid, Inbound::Notice { idle: true, text, .. })] if !uuid.is_empty() && text.contains("is idle now")), "{found:?}");
        // A notice before the call answers an earlier subscription.
        let notice_uuid = &found[0].0;
        assert!(idle_notices_after(&path, notice_uuid).is_empty());
    }

    #[test]
    fn reopening_keeps_the_images_of_tool_results_and_messages() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.jsonl");
        let image = r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"Zm9v"}}"#;
        let lines = [
            format!(r#"{{"type":"user","message":{{"role":"user","content":[{image},{{"type":"text","text":"look"}}]}}}}"#),
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}"#.to_owned(),
            format!(r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t1","content":[{image}]}}]}}}}"#),
            format!(r#"{{"type":"user","message":{{"role":"user","content":[{image},{image}]}}}}"#),
        ];
        std::fs::write(&p, lines.join("\n")).unwrap();
        let rows = load_history_with_images(&p, 100);
        let shown: Vec<usize> = rows.iter().map(|(_, _, images)| images.len()).collect();
        assert_eq!(shown, [1, 1, 2]);
        assert!(matches!(&rows[0].1, HistoryEntry::Message(Role::User, t) if t == "look"));
        assert!(matches!(&rows[1].1, HistoryEntry::Tool { name, .. } if name == "Read"));
        assert!(matches!(&rows[2].1, HistoryEntry::Message(Role::User, t) if t.is_empty()), "a message of only images has a row");
        assert_eq!(&*rows[1].2[0].data, b"foo");
        // Readers of text alone see what they saw before.
        assert_eq!(load_history(&p, 100).len(), 2);
    }
}
