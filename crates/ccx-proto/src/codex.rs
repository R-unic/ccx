//! Codex `app-server` JSON-RPC (see docs/findings/codex-protocol.md): lines in become the same [`Parsed`] events the
//! Claude stream produces, lines out are built here. Pure: no I/O, no process handling.
//!
//! Mapping: `agentMessage` items stream as text blocks, `reasoning` as thinking, `commandExecution` as a `Bash` tool
//! (input at start, result at completion), `fileChange` as `Edit`, `mcpToolCall` as `mcp__<server>__<tool>`; approval
//! server requests become `can_use_tool` control requests; `turn/completed` becomes a `result`.

use crate::{BlockStart, ControlKind, ControlRequest, Event, ParseError, Parsed, RateLimit, ToolPermissionRequest, ToolResult, TurnResult, UserMessage};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// A reply to one of our requests: `Ok(result)` or `Err(message)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub id: u64,
    pub result: Result<Value, String>,
}

/// What one line from `codex app-server` amounts to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inbound {
    pub events: Vec<Parsed>,
    pub response: Option<Response>,
}

/// Item kinds that carry a tool call, with what is needed to close them.
struct OpenItem {
    index: usize,
}

/// Stateful line translator: block indexes, the current thread and turn, token baselines.
#[derive(Default)]
pub struct Translator {
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    next_index: usize,
    open: HashMap<String, OpenItem>,
    model: String,
    cwd: String,
    /// Latest `tokenUsage.total` and the snapshot taken when the turn started.
    total: Usage,
    turn_base: Usage,
    context_window: u64,
    /// `last.inputTokens` of the latest model call: the size of the context now.
    context_tokens: u64,
    started: bool,
    /// Input of each `fileChange` item as it started: its approval request names only the item (live 2026-12-19).
    file_inputs: HashMap<String, Value>,
    /// Text and reasoning items that got a delta: one that finishes without any carries its whole text instead.
    streamed: HashSet<String>,
    /// Tool items shown as running: one that finishes without a start (none seen) is shown whole at its end.
    tools_started: HashSet<String>,
}

#[derive(Default, Clone, Copy)]
struct Usage {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
}

impl Usage {
    fn read(v: &Value) -> Usage {
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        Usage { input: n("inputTokens"), cached: n("cachedInputTokens"), cache_write: n("cacheWriteInputTokens"), output: n("outputTokens") }
    }
}

fn parsed(event: Event) -> Parsed {
    Parsed { parent_tool_use_id: None, uuid: None, event }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

impl Translator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Translate one stdout line. `Ok(None)` for a blank line.
    pub fn feed(&mut self, line: &str) -> Result<Option<Inbound>, ParseError> {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            return Ok(None);
        }
        let v: Value = serde_json::from_str(line).map_err(ParseError::Json)?;
        if !v.is_object() {
            return Err(ParseError::NotAnObject);
        }
        let mut out = Inbound::default();
        match (v["method"].as_str(), v.get("id")) {
            // A server request: the host must answer it.
            (Some(m), Some(id)) if !id.is_null() => {
                if let Some(ev) = self.request(m, id, &v["params"]) {
                    out.events.push(parsed(ev));
                }
            }
            (Some(m), _) => self.notification(m, &v["params"], &mut out.events),
            (None, Some(id)) => {
                if let Some(id) = id.as_u64() {
                    let result = match v.get("error") {
                        Some(e) if !e.is_null() => Err(e["message"].as_str().map_or_else(|| e.to_string(), str::to_owned)),
                        _ => Ok(v["result"].clone()),
                    };
                    out.response = Some(Response { id, result });
                }
            }
            (None, None) => return Err(ParseError::MissingType),
        }
        Ok(Some(out))
    }

    fn request(&mut self, method: &str, id: &Value, p: &Value) -> Option<Event> {
        let request_id = match id {
            Value::String(t) => t.clone(),
            other => other.to_string(),
        };
        let item = s(&p["itemId"]);
        if method == "mcpServer/elicitation/request" && p["_meta"]["codex_approval_kind"] == "mcp_tool_call" {
            // Codex asks before an MCP tool runs: the same card as a Claude permission for `mcp__<server>__<tool>`.
            let meta = &p["_meta"];
            let persist = meta["persist"].as_array().is_some_and(|a| a.iter().any(|v| v == "session"));
            return Some(Event::ControlRequest(ControlRequest {
                request_id,
                kind: ControlKind::CanUseTool(ToolPermissionRequest {
                    tool_name: format!("mcp__{}__{}", s(&p["serverName"]), s(&meta["tool_name"])),
                    tool_use_id: item,
                    input: meta["tool_params"].clone(),
                    description: p["message"].as_str().map(str::to_owned),
                    decision_reason: None,
                    permission_suggestions: if persist { vec![json!("acceptForSession")] } else { Vec::new() },
                }),
            }));
        }
        let (tool_name, input, description) = match method {
            "item/commandExecution/requestApproval" => ("Bash", json!({"command": command_text(p)}), p["reason"].as_str().map(str::to_owned)),
            "item/fileChange/requestApproval" => {
                let input = if p["changes"].is_null() { self.file_inputs.get(&item).cloned() } else { None };
                ("Edit", input.unwrap_or_else(|| json!({"file_path": first_path(p), "changes": p["changes"]})), p["reason"].as_str().map(str::to_owned))
            }
            "item/permissions/requestApproval" => ("Permissions", p["permissions"].clone(), p["reason"].as_str().map(str::to_owned)),
            _ => return Some(Event::ControlRequest(ControlRequest { request_id, kind: ControlKind::Other(method.to_owned()) })),
        };
        let suggestions = p["availableDecisions"].as_array().cloned().unwrap_or_default();
        Some(Event::ControlRequest(ControlRequest {
            request_id,
            kind: ControlKind::CanUseTool(ToolPermissionRequest {
                tool_name: tool_name.to_owned(),
                tool_use_id: item,
                input,
                description,
                decision_reason: None,
                permission_suggestions: suggestions,
            }),
        }))
    }

    fn notification(&mut self, method: &str, p: &Value, ev: &mut Vec<Parsed>) {
        match method {
            "thread/started" => {
                let t = &p["thread"];
                self.thread_id = t["id"].as_str().map(str::to_owned);
                self.cwd = s(&t["cwd"]);
                if let Some(m) = t["model"].as_str() {
                    self.model = m.to_owned();
                }
                ev.push(parsed(Event::Init(crate::InitInfo {
                    session_id: s(&t["id"]),
                    cwd: self.cwd.clone(),
                    model: self.model.clone(),
                    version: s(&t["cliVersion"]),
                    ..Default::default()
                })));
            }
            "turn/started" => {
                self.turn_id = p["turn"]["id"].as_str().map(str::to_owned);
                self.turn_base = self.total;
                self.started = false;
            }
            "item/started" => self.item_started(&p["item"], ev),
            "item/completed" => self.item_completed(&p["item"], ev),
            "item/agentMessage/delta" => {
                let id = s(&p["itemId"]);
                if let Some(o) = self.open.get(&id) {
                    ev.push(parsed(Event::TextDelta { index: o.index, text: s(&p["delta"]) }));
                    self.streamed.insert(id);
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let id = s(&p["itemId"]);
                if let Some(o) = self.open.get(&id) {
                    ev.push(parsed(Event::ThinkingDelta { index: o.index, text: s(&p["delta"]) }));
                    self.streamed.insert(id);
                }
            }
            // A later summary paragraph starts: keep it apart from the one before.
            "item/reasoning/summaryPartAdded" => {
                let id = s(&p["itemId"]);
                if let (Some(o), true) = (self.open.get(&id), p["summaryIndex"].as_u64().unwrap_or(0) > 0) {
                    ev.push(parsed(Event::ThinkingDelta { index: o.index, text: "\n\n".into() }));
                }
            }
            // Codex named the thread: shown as the session's title, as the CLI's generated title is.
            "thread/name/updated" => {
                if let Some(t) = p["threadName"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                    ev.push(parsed(Event::ControlResponse { request_id: "thread-name".into(), success: true, response: json!({"title": t}) }));
                }
            }
            "thread/tokenUsage/updated" => {
                let u = &p["tokenUsage"];
                self.total = Usage::read(&u["total"]);
                self.context_tokens = u["last"]["inputTokens"].as_u64().unwrap_or(0);
                self.context_window = u["modelContextWindow"].as_u64().unwrap_or(self.context_window);
            }
            "account/rateLimits/updated" => ev.push(parsed(Event::RateLimit(rate_limit(&p["rateLimits"])))),
            "turn/completed" => {
                self.close_all(ev);
                ev.push(parsed(Event::Result(self.result(&p["turn"]))));
                self.turn_id = None;
            }
            "error" => {
                let msg = p["error"]["message"].as_str().or_else(|| p["message"].as_str()).unwrap_or("error");
                ev.push(parsed(Event::Status(format!("error: {msg}"))));
            }
            other => ev.push(parsed(Event::Other { kind: other.to_owned() })),
        }
    }

    fn message_start(&mut self, id: &str, ev: &mut Vec<Parsed>) {
        // One message per turn is enough: the reducer only needs it to open the first block.
        if !std::mem::replace(&mut self.started, true) {
            ev.push(parsed(Event::MessageStart { message_id: format!("{}:{id}", self.turn_id.as_deref().unwrap_or("turn")), model: self.model.clone(), context_tokens: self.context_tokens }));
        }
    }

    fn open_block(&mut self, id: &str, block: BlockStart, ev: &mut Vec<Parsed>) -> usize {
        self.message_start(id, ev);
        let index = self.next_index;
        self.next_index += 1;
        self.open.insert(id.to_owned(), OpenItem { index });
        ev.push(parsed(Event::BlockStart { index, block }));
        index
    }

    fn item_started(&mut self, item: &Value, ev: &mut Vec<Parsed>) {
        let id = s(&item["id"]);
        match item["type"].as_str().unwrap_or("") {
            "agentMessage" => {
                self.open_block(&id, BlockStart::Text, ev);
            }
            "reasoning" => {
                self.open_block(&id, BlockStart::Thinking, ev);
            }
            kind @ ("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch" | "dynamicToolCall") => {
                self.tool_started(kind, &id, item, ev);
            }
            _ => {}
        }
    }

    /// Show a tool call: its block opens, takes its input and closes; only its result is still to come.
    fn tool_started(&mut self, kind: &str, id: &str, item: &Value, ev: &mut Vec<Parsed>) {
        let (name, input) = tool_call(kind, item);
        if kind == "fileChange" {
            self.file_inputs.insert(id.to_owned(), input.clone());
        }
        self.tools_started.insert(id.to_owned());
        let index = self.open_block(id, BlockStart::ToolUse { id: id.to_owned(), name }, ev);
        ev.push(parsed(Event::InputJsonDelta { index, partial: input.to_string() }));
        ev.push(parsed(Event::BlockStop { index }));
        self.open.remove(id);
    }

    fn item_completed(&mut self, item: &Value, ev: &mut Vec<Parsed>) {
        let id = s(&item["id"]);
        let kind = item["type"].as_str().unwrap_or("");
        match kind {
            "agentMessage" | "reasoning" => {
                // No start was seen, or no delta came (reasoning summaries are off unless asked for): show the whole item.
                let whole = if kind == "agentMessage" { s(&item["text"]) } else { reasoning_text(item) };
                if !self.streamed.remove(&id) && !whole.is_empty() {
                    let index = match self.open.get(&id) {
                        Some(o) => o.index,
                        None => self.open_block(&id, if kind == "agentMessage" { BlockStart::Text } else { BlockStart::Thinking }, ev),
                    };
                    ev.push(parsed(if kind == "agentMessage" { Event::TextDelta { index, text: whole } } else { Event::ThinkingDelta { index, text: whole } }));
                }
                if let Some(o) = self.open.remove(&id) {
                    ev.push(parsed(Event::BlockStop { index: o.index }));
                }
            }
            "commandExecution" | "fileChange" | "mcpToolCall" | "webSearch" | "dynamicToolCall" => {
                if !self.tools_started.remove(&id) {
                    self.tool_started(kind, &id, item, ev);
                }
                self.open.remove(&id);
                let (is_error, text) = tool_result(item);
                ev.push(parsed(Event::User(UserMessage { tool_results: vec![ToolResult { tool_use_id: id, is_error, text, images: vec![] }], ..Default::default() })));
            }
            _ => {}
        }
    }

    fn close_all(&mut self, ev: &mut Vec<Parsed>) {
        let mut open: Vec<usize> = self.open.drain().map(|(_, o)| o.index).collect();
        open.sort_unstable();
        for index in open {
            ev.push(parsed(Event::BlockStop { index }));
        }
    }

    fn result(&self, turn: &Value) -> TurnResult {
        let status = turn["status"].as_str().unwrap_or("completed");
        let failed = status == "failed";
        let err = turn["error"]["message"].as_str().map(str::to_owned);
        let (t, b) = (self.total, self.turn_base);
        TurnResult {
            subtype: match status {
                "completed" => "success".into(),
                "interrupted" => "interrupted".into(),
                other => format!("error_{other}"),
            },
            is_error: failed,
            session_id: self.thread_id.clone().unwrap_or_default(),
            duration_ms: turn["durationMs"].as_u64().unwrap_or(0),
            num_turns: 1,
            result: if failed { err.clone() } else { None },
            // Codex counts cached tokens inside `inputTokens`; the ledger wants them apart, as Claude reports them.
            input_tokens: t.input.saturating_sub(b.input).saturating_sub(t.cached.saturating_sub(b.cached)),
            output_tokens: t.output.saturating_sub(b.output),
            cache_read_tokens: t.cached.saturating_sub(b.cached),
            cache_write_tokens: t.cache_write.saturating_sub(b.cache_write),
            context_window: self.context_window,
            error_detail: err,
            ..Default::default()
        }
    }
}

/// The command as the person would type it: the parsed actions when Codex gave them, else the raw shell line.
fn command_text(item: &Value) -> String {
    let actions: Vec<&str> = item["commandActions"].as_array().map(|a| a.iter().filter_map(|c| c["command"].as_str()).filter(|c| !c.is_empty()).collect()).unwrap_or_default();
    if !actions.is_empty() && actions.len() == item["commandActions"].as_array().map_or(0, Vec::len) {
        actions.join(" && ")
    } else {
        s(&item["command"])
    }
}

fn first_path(item: &Value) -> String {
    let c = &item["changes"];
    let first = c.as_array().and_then(|a| a.first()).or_else(|| c.as_object().and_then(|o| o.values().next()));
    let from_obj = c.as_object().and_then(|o| o.keys().next().cloned());
    first.and_then(|f| f["path"].as_str().map(str::to_owned)).or(from_obj).unwrap_or_default()
}

fn tool_call(kind: &str, item: &Value) -> (String, Value) {
    match kind {
        "commandExecution" => ("Bash".into(), json!({"command": command_text(item)})),
        "fileChange" => ("Edit".into(), json!({"file_path": first_path(item), "changes": item["changes"]})),
        "mcpToolCall" => (format!("mcp__{}__{}", s(&item["server"]), s(&item["tool"])), item["arguments"].clone()),
        "dynamicToolCall" => (s(&item["tool"]), item["arguments"].clone()),
        _ => ("WebSearch".into(), json!({"query": s(&item["query"])})),
    }
}

/// A short session name from the first prompt, since Codex does not name threads: its first sentence or line, cut at a
/// word boundary to about 60 characters. Empty when the prompt has no text.
pub fn tidy_title(prompt: &str) -> String {
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut end = line.len();
    for (i, c) in line.char_indices() {
        let next = line[i + c.len_utf8()..].chars().next();
        if matches!(c, '.' | '!' | '?') && next.is_none_or(char::is_whitespace) && i > 0 {
            end = i;
            break;
        }
    }
    let sentence = line[..end].trim();
    if sentence.chars().count() <= 60 {
        return sentence.to_owned();
    }
    let cut: String = sentence.chars().take(60).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i >= 30 => cut[..i].to_owned(),
        _ => cut,
    };
    format!("{}…", cut.trim_end_matches([',', ';', ':', ' ']))
}

/// The reasoning a finished `reasoning` item carries: its summary paragraphs, else its raw content.
fn reasoning_text(item: &Value) -> String {
    let part = |k: &str| item[k].as_array().map(|a| a.iter().filter_map(Value::as_str).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")).unwrap_or_default();
    Some(part("summary")).filter(|t| !t.is_empty()).unwrap_or_else(|| part("content"))
}

fn tool_result(item: &Value) -> (bool, String) {
    let status = item["status"].as_str().unwrap_or("");
    let bad = matches!(status, "failed" | "declined");
    match item["type"].as_str().unwrap_or("") {
        "commandExecution" => {
            let code = item["exitCode"].as_i64();
            let mut text = s(&item["aggregatedOutput"]);
            if status == "declined" && text.is_empty() {
                text = "Declined.".into();
            }
            (bad || code.is_some_and(|c| c != 0), text)
        }
        "mcpToolCall" => {
            let text = item["result"]["content"].as_array().map(|a| a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")).filter(|t| !t.is_empty()).or_else(|| item["error"]["message"].as_str().map(str::to_owned));
            (bad, text.unwrap_or_default())
        }
        _ => (bad, if status == "declined" { "Declined.".into() } else { String::new() }),
    }
}

/// The answer to `account/rateLimits/read`, as the same event the `account/rateLimits/updated` notification makes.
/// `None` when it carries no window (an API-key login has none).
pub fn rate_limits_result(result: &Value) -> Option<RateLimit> {
    let r = rate_limit(&result["rateLimits"]);
    (!r.windows.is_empty()).then_some(r)
}

fn rate_limit(r: &Value) -> RateLimit {
    let window = |kind: &str, w: &Value| {
        w["usedPercent"].as_f64().map(|used| RateLimit {
            status: if used >= 100.0 { "rejected".into() } else { "allowed".into() },
            // Named by length, like Claude's: 300 min is `five_hour`, a week `seven_day`, any other `<minutes>m`
            // (a free plan reports one 30-day window, 43200 min). Without a length the slot name stays.
            kind: match w["windowDurationMins"].as_u64() {
                Some(300) => "five_hour".to_owned(),
                Some(10_080) => "seven_day".to_owned(),
                Some(m) => format!("{m}m"),
                None => kind.to_owned(),
            },
            utilization: Some(used / 100.0),
            resets_at: w["resetsAt"].as_u64(),
            ..Default::default()
        })
    };
    let windows: Vec<RateLimit> = [("primary", &r["primary"]), ("secondary", &r["secondary"])].into_iter().filter_map(|(k, w)| window(k, w)).collect();
    let mut top = windows.iter().max_by(|a, b| a.utilization.partial_cmp(&b.utilization).unwrap_or(std::cmp::Ordering::Equal)).cloned().unwrap_or_default();
    top.windows = windows;
    top
}

/// Lines we write to `codex app-server`'s stdin. Each is one JSON line without the trailing newline.
pub mod out {
    use serde_json::{json, Value};

    pub fn initialize(id: u64, client: &str, version: &str) -> String {
        json!({"id": id, "method": "initialize", "params": {"clientInfo": {"name": client, "version": version}}}).to_string()
    }

    pub fn initialized() -> String {
        json!({"method": "initialized"}).to_string()
    }

    /// `approval_policy`: `untrusted`, `on-request`, `never`; `sandbox`: `read-only`, `workspace-write`, `danger-full-access`.
    /// `instructions` becomes the thread's `developerInstructions`: extra rules the model sees ahead of AGENTS.md.
    pub fn thread_start(id: u64, cwd: &str, model: Option<&str>, approval_policy: &str, sandbox: &str, instructions: Option<&str>) -> String {
        let mut p = json!({"cwd": cwd, "approvalPolicy": approval_policy, "sandbox": sandbox});
        if let Some(m) = model {
            p["model"] = m.into();
        }
        if let Some(i) = instructions {
            p["developerInstructions"] = i.into();
        }
        json!({"id": id, "method": "thread/start", "params": p}).to_string()
    }

    /// Resuming sends the instructions again, so a resumed thread follows the current settings.
    pub fn thread_resume(id: u64, thread: &str, instructions: Option<&str>) -> String {
        let mut p = json!({"threadId": thread});
        if let Some(i) = instructions {
            p["developerInstructions"] = i.into();
        }
        json!({"id": id, "method": "thread/resume", "params": p}).to_string()
    }

    pub fn turn_start(id: u64, thread: &str, text: &str) -> String {
        turn_start_with(id, thread, text, &[], None, None)
    }

    /// The `sandboxPolicy` object of `turn/start` for a `thread/start` sandbox name. Never `dangerFullAccess`.
    pub fn sandbox_policy(sandbox: &str) -> Value {
        json!({"type": if sandbox == "read-only" { "readOnly" } else { "workspaceWrite" }})
    }

    /// A turn with images (`(media_type, base64)` pairs, sent as data URLs in front of the text) and, when the
    /// permission mode changed since the last turn, the `(approvalPolicy, sandbox)` override that applies to this turn and
    /// the ones after it. `effort` is the reasoning effort (`minimal`, `low`, `medium`, `high`, `xhigh`); `None` leaves
    /// the model's own default.
    pub fn turn_start_with(id: u64, thread: &str, text: &str, images: &[(String, String)], policy: Option<(&str, &str)>, effort: Option<&str>) -> String {
        let mut input: Vec<Value> = images.iter().map(|(mt, data)| json!({"type": "image", "url": format!("data:{mt};base64,{data}")})).collect();
        input.push(json!({"type": "text", "text": text}));
        // `summary: auto` makes the model share its reasoning; without it Codex sends none, and the turn looks idle.
        let mut p = json!({"threadId": thread, "input": input, "summary": "auto"});
        if let Some((approval, sandbox)) = policy {
            p["approvalPolicy"] = approval.into();
            p["sandboxPolicy"] = sandbox_policy(sandbox);
        }
        if let Some(e) = effort {
            p["effort"] = e.into();
        }
        json!({"id": id, "method": "turn/start", "params": p}).to_string()
    }

    /// Add to the turn in progress instead of starting another.
    pub fn turn_steer(id: u64, thread: &str, turn: &str, text: &str) -> String {
        json!({"id": id, "method": "turn/steer", "params": {"threadId": thread, "expectedTurnId": turn, "input": [{"type": "text", "text": text}]}}).to_string()
    }

    pub fn interrupt(id: u64, thread: &str, turn: &str) -> String {
        json!({"id": id, "method": "turn/interrupt", "params": {"threadId": thread, "turnId": turn}}).to_string()
    }

    /// Name a thread (`thread/name/set`); Codex never names one itself over app-server.
    pub fn thread_name_set(id: u64, thread: &str, name: &str) -> String {
        json!({"id": id, "method": "thread/name/set", "params": {"threadId": thread, "name": name}}).to_string()
    }

    pub fn rate_limits(id: u64) -> String {
        json!({"id": id, "method": "account/rateLimits/read", "params": null}).to_string()
    }

    /// The models this login can use (`model/list`).
    pub fn model_list(id: u64) -> String {
        json!({"id": id, "method": "model/list", "params": {}}).to_string()
    }

    /// One page of saved threads, newest first. `cwd` keeps only threads started in exactly that folder.
    pub fn thread_list(id: u64, cwd: Option<&str>, limit: u32) -> String {
        thread_list_page(id, cwd, limit, None, None)
    }

    /// [`thread_list`] for a later page (`cursor` from the previous result's `nextCursor`) and/or only the threads whose
    /// title contains `search` (the server's own substring filter).
    pub fn thread_list_page(id: u64, cwd: Option<&str>, limit: u32, cursor: Option<&str>, search: Option<&str>) -> String {
        let mut p = json!({"limit": limit});
        if let Some(c) = cwd {
            p["cwd"] = c.into();
        }
        if let Some(c) = cursor {
            p["cursor"] = c.into();
        }
        if let Some(s) = search.filter(|s| !s.is_empty()) {
            p["searchTerm"] = s.into();
        }
        json!({"id": id, "method": "thread/list", "params": p}).to_string()
    }

    /// A thread with its turns and items.
    pub fn thread_read(id: u64, thread: &str) -> String {
        json!({"id": id, "method": "thread/read", "params": {"threadId": thread, "includeTurns": true}}).to_string()
    }

    /// The decision to send for an allow or a deny, from the request's `availableDecisions`. Deny prefers `decline`, then
    /// `cancel`. Live (codex 0.179.0) a decline ends the turn as `interrupted`; see findings/codex-live-approvals-2026-12-18.md.
    pub fn decision(allow: bool, for_session: bool, available: &[Value]) -> Value {
        let has = |name: &str| available.is_empty() || available.iter().any(|d| d == name);
        let pick = if allow {
            if for_session && has("acceptForSession") { "acceptForSession" } else { "accept" }
        } else if has("decline") {
            "decline"
        } else {
            "cancel"
        };
        json!(pick)
    }

    /// Answer an `mcpServer/elicitation/request`: `accept`, or `decline` (the model is told it was refused). `for_session`
    /// asks Codex to remember the choice for the session (`_meta.persist`, offered by the request).
    pub fn elicitation_response(request_id: &str, allow: bool, for_session: bool) -> String {
        let id: Value = request_id.parse::<u64>().map_or_else(|_| json!(request_id), |n| json!(n));
        let mut result = json!({"action": if allow { "accept" } else { "decline" }});
        if allow && for_session {
            result["_meta"] = json!({"persist": "session"});
        }
        json!({"id": id, "result": result}).to_string()
    }

    /// Answer a server request. A numeric `request_id` goes back as a number, as it came.
    pub fn approval_response(request_id: &str, decision: Value) -> String {
        let id: Value = request_id.parse::<u64>().map_or_else(|_| json!(request_id), |n| json!(n));
        json!({"id": id, "result": {"decision": decision}}).to_string()
    }
}

/// One saved thread as `thread/list` reports it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ThreadSummary {
    pub id: String,
    /// The user's name for it, when set.
    pub name: Option<String>,
    /// Usually the first user message.
    pub preview: String,
    pub cwd: String,
    /// Unix seconds.
    pub updated_at: i64,
    pub model: Option<String>,
}

impl ThreadSummary {
    /// The name, else the preview, else the id.
    pub fn title(&self) -> String {
        let t = self.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&self.preview);
        let t = t.lines().next().unwrap_or("").trim();
        if t.is_empty() { self.id.clone() } else { t.to_owned() }
    }
}

fn summary(t: &Value) -> Option<ThreadSummary> {
    Some(ThreadSummary {
        id: t["id"].as_str()?.to_owned(),
        name: t["name"].as_str().map(str::to_owned),
        preview: s(&t["preview"]),
        cwd: s(&t["cwd"]),
        updated_at: t["updatedAt"].as_i64().or_else(|| t["createdAt"].as_i64()).unwrap_or(0),
        model: t["model"].as_str().map(str::to_owned),
    })
}

/// The threads of a `thread/list` result and the cursor of the next page. Sub-agent threads (those with a parent) are left out.
pub fn parse_thread_list(result: &Value) -> (Vec<ThreadSummary>, Option<String>) {
    let list = result["data"].as_array().map(|a| a.iter().filter(|t| t["parentThreadId"].is_null()).filter_map(summary).collect()).unwrap_or_default();
    (list, result["nextCursor"].as_str().map(str::to_owned))
}

/// One model the Codex login can use, from `model/list`.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexModel {
    pub id: String,
    pub name: String,
    pub description: String,
    /// The one Codex picks when the user's own config names none that works.
    pub is_default: bool,
    /// The reasoning efforts this model accepts (`supportedReasoningEfforts`) as (level, description), weakest first.
    pub efforts: Vec<(String, String)>,
    /// The effort Codex runs at when none is sent (`defaultReasoningEffort`).
    pub default_effort: Option<String>,
}

/// The usable models of a `model/list` result, in the order given; hidden ones are left out.
pub fn parse_model_list(result: &Value) -> Vec<CodexModel> {
    let list = result["data"].as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter()
        .filter(|m| m["hidden"].as_bool() != Some(true))
        .filter_map(|m| {
            let id = m["model"].as_str().or_else(|| m["id"].as_str())?.to_owned();
            let name = m["displayName"].as_str().filter(|n| !n.is_empty()).unwrap_or(&id).to_owned();
            let efforts = m["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    // Either `{reasoningEffort, description}` or a bare level name.
                    let level = e["reasoningEffort"].as_str().or_else(|| e.as_str())?;
                    Some((level.to_owned(), e["description"].as_str().unwrap_or_default().to_owned()))
                })
                .collect();
            Some(CodexModel {
                id,
                name,
                description: m["description"].as_str().unwrap_or_default().to_owned(),
                is_default: m["isDefault"].as_bool() == Some(true),
                efforts,
                default_effort: m["defaultReasoningEffort"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

/// One saved item of a thread, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreadEntry {
    User(String),
    Assistant(String),
    Thinking(String),
    Tool { id: String, name: String, input: Value, result: Option<String>, is_error: bool },
}

/// The items of a `thread/read` result (with turns) as flat entries. Item kinds ccx has no row for are skipped.
pub fn thread_entries(result: &Value) -> Vec<ThreadEntry> {
    let mut out = Vec::new();
    for item in result["thread"]["turns"].as_array().into_iter().flatten().flat_map(|t| t["items"].as_array().into_iter().flatten()) {
        match item["type"].as_str().unwrap_or("") {
            "userMessage" => {
                let text: Vec<&str> = item["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
                if !text.is_empty() {
                    out.push(ThreadEntry::User(text.join("\n")));
                }
            }
            "agentMessage" => {
                if let Some(t) = item["text"].as_str().filter(|t| !t.is_empty()) {
                    out.push(ThreadEntry::Assistant(t.to_owned()));
                }
            }
            "reasoning" => {
                let parts: Vec<&str> = item["summary"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                if !parts.is_empty() {
                    out.push(ThreadEntry::Thinking(parts.join("\n\n")));
                }
            }
            kind @ ("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch") => {
                let (name, input) = tool_call(kind, item);
                let (is_error, text) = tool_result(item);
                let done = matches!(item["status"].as_str(), Some("completed" | "failed" | "declined"));
                out.push(ThreadEntry::Tool { id: s(&item["id"]), name, input, result: done.then_some(text), is_error });
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../fixtures/codex/session.jsonl");

    /// Replay the recorded `in` lines through a translator, one connection at a time.
    fn replay(upto_inits: usize) -> (Vec<Parsed>, Vec<Response>) {
        let mut t = Translator::new();
        let (mut events, mut responses, mut inits) = (vec![], vec![], 0);
        for rec in FIXTURE.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
            if rec["msg"]["method"] == "initialize" {
                inits += 1;
                if inits > upto_inits {
                    break;
                }
            }
            if rec["dir"] != "in" {
                continue;
            }
            if let Some(i) = t.feed(&rec["msg"].to_string()).unwrap() {
                events.extend(i.events);
                responses.extend(i.response);
            }
        }
        (events, responses)
    }

    fn evs(e: &[Parsed]) -> Vec<&Event> {
        e.iter().map(|p| &p.event).collect()
    }

    #[test]
    fn reply_streams_as_a_text_block() {
        let (events, _) = replay(1);
        let text: String = evs(&events).iter().filter_map(|e| if let Event::TextDelta { text, .. } = e { Some(text.as_str()) } else { None }).collect();
        assert!(text.starts_with("pong"), "{text}");
        let starts = evs(&events).iter().filter(|e| matches!(e, Event::BlockStart { block: BlockStart::Text, .. })).count();
        let stops = evs(&events).iter().filter(|e| matches!(e, Event::BlockStop { .. })).count();
        assert!(starts >= 2 && stops >= starts, "starts={starts} stops={stops}");
    }

    #[test]
    fn command_becomes_a_bash_tool_with_its_output() {
        let (events, _) = replay(1);
        let tool = evs(&events).into_iter().find_map(|e| if let Event::BlockStart { block: BlockStart::ToolUse { name, id }, .. } = e { Some((name.clone(), id.clone())) } else { None }).unwrap();
        assert_eq!(tool.0, "Bash");
        let input: String = evs(&events).iter().filter_map(|e| if let Event::InputJsonDelta { partial, .. } = e { Some(partial.as_str()) } else { None }).collect();
        assert!(input.contains("echo hi"), "{input}");
        let result = evs(&events).into_iter().find_map(|e| if let Event::User(u) = e { u.tool_results.first().cloned() } else { None }).unwrap();
        assert_eq!(result.tool_use_id, tool.1);
        assert!(!result.is_error);
        assert_eq!(result.text, "hi\r\n");
    }

    #[test]
    fn approval_request_is_a_permission_card() {
        let (events, _) = replay(1);
        let req = evs(&events).into_iter().find_map(|e| if let Event::ControlRequest(c) = e { Some(c.clone()) } else { None }).unwrap();
        assert_eq!(req.request_id, "0");
        let ControlKind::CanUseTool(p) = req.kind else { panic!("not a tool request") };
        assert_eq!(p.tool_name, "Bash");
        assert_eq!(p.input["command"], "echo hi");
        assert!(p.tool_use_id.starts_with("exec-"));
        assert_eq!(out::approval_response(&req.request_id, out::decision(true, false, &p.permission_suggestions)), r#"{"id":0,"result":{"decision":"accept"}}"#);
    }

    #[test]
    fn an_mcp_tool_approval_is_a_permission_card() {
        // Live 2026-12-19 (codex 0.179.0): the approval for an MCP tool call is an elicitation request.
        let req = r#"{"method":"mcpServer/elicitation/request","id":0,"params":{"threadId":"t","turnId":"u","serverName":"ccx-peers","mode":"form","_meta":{"codex_approval_kind":"mcp_tool_call","persist":["session","always"],"tool_name":"send_message","tool_params":{"to":"other","text":"hi"}},"message":"Allow the ccx-peers MCP server to run tool \"send_message\"?","requestedSchema":{"type":"object","properties":{}}}}"#;
        let inbound = Translator::default().feed(req).unwrap().unwrap();
        let Event::ControlRequest(c) = &inbound.events[0].event else { panic!("not a request") };
        let ControlKind::CanUseTool(p) = &c.kind else { panic!("not a tool request") };
        assert_eq!(p.tool_name, "mcp__ccx-peers__send_message");
        assert_eq!(p.input["to"], "other");
        assert_eq!(out::elicitation_response("0", true, false), r#"{"id":0,"result":{"action":"accept"}}"#);
        let session: Value = serde_json::from_str(&out::elicitation_response("0", true, true)).unwrap();
        assert_eq!(session["result"], json!({"action": "accept", "_meta": {"persist": "session"}}));
        assert_eq!(out::elicitation_response("0", false, false), r#"{"id":0,"result":{"action":"decline"}}"#);
    }

    #[test]
    fn a_file_change_approval_takes_its_paths_from_the_started_item() {
        // Live 2026-12-19: the request carries only `itemId`; the paths came with `item/started`.
        let mut t = Translator::default();
        let started = r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"p1","changes":[{"path":"notes.txt","kind":{"type":"update"},"diff":"x"}],"status":"inProgress"}}}"#;
        t.feed(started).unwrap();
        let req = r#"{"id":0,"method":"item/fileChange/requestApproval","params":{"itemId":"p1","threadId":"t","turnId":"u"}}"#;
        let inbound = t.feed(req).unwrap().unwrap();
        let Event::ControlRequest(c) = &inbound.events[0].event else { panic!("not a request") };
        let ControlKind::CanUseTool(p) = &c.kind else { panic!("not a tool request") };
        assert_eq!(p.tool_name, "Edit");
        assert_eq!(p.input["file_path"], "notes.txt");
    }

    #[test]
    fn turns_end_in_results_with_token_deltas() {
        let (events, _) = replay(1);
        let results: Vec<&TurnResult> = evs(&events).into_iter().filter_map(|e| if let Event::Result(r) = e { Some(r) } else { None }).collect();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].subtype, "success");
        assert_eq!(results[0].output_tokens, 5);
        assert_eq!(results[0].cache_read_tokens, 9600);
        assert_eq!(results[0].input_tokens, 11519 - 9600);
        assert_eq!(results[0].context_window, 258_400);
        // The second turn counts from where the first ended: 34815 total - 11524 before it.
        assert_eq!(results[1].output_tokens, 90);
        assert_eq!(results[2].subtype, "interrupted");
        assert!(!results[2].is_error);
        assert_eq!(results[2].session_id, "01a28a35-c76a-76b2-8f05-add5689f534c");
    }

    #[test]
    fn rate_limits_map_to_windows() {
        let (events, _) = replay(1);
        let r = evs(&events).into_iter().find_map(|e| if let Event::RateLimit(r) = e { Some(r.clone()) } else { None }).unwrap();
        assert_eq!(r.kind, "43200m", "named by its length, not its slot");
        assert_eq!(r.utilization, Some(0.01));
        assert_eq!(r.resets_at, Some(1_799_314_941));
        assert_eq!(r.windows.len(), 1);
    }

    #[test]
    fn a_rate_limits_read_answer_maps_like_the_notification() {
        let r = rate_limits_result(&json!({"rateLimits": {"primary": {"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 9}, "secondary": null}})).unwrap();
        assert_eq!((r.kind.as_str(), r.utilization, r.windows.len()), ("five_hour", Some(0.4), 1));
        assert!(rate_limits_result(&json!({"rateLimits": null})).is_none(), "an API-key login has no windows");
    }

    #[test]
    fn replies_to_requests_carry_their_id() {
        let (_, responses) = replay(1);
        assert!(responses.iter().any(|r| r.id == 5 && r.result.as_ref().is_ok_and(|v| v["thread"]["id"] == "01a28a35-c76a-76b2-8f05-add5689f534c")));
        let mut t = Translator::new();
        let i = t.feed(r#"{"id":4,"error":{"code":-32600,"message":"bad"}}"#).unwrap().unwrap();
        assert_eq!(i.response, Some(Response { id: 4, result: Err("bad".into()) }));
    }

    #[test]
    fn model_list_keeps_visible_models_and_flags_the_default() {
        let r = json!({"data": [
            {"id": "a", "model": "gpt-a", "displayName": "GPT-A", "description": "fast", "hidden": false, "isDefault": true},
            {"id": "b", "model": "gpt-b", "displayName": "", "hidden": true},
            {"id": "c", "displayName": "GPT-C", "isDefault": false}
        ], "nextCursor": null});
        let l = parse_model_list(&r);
        assert_eq!(l.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.is_default)).collect::<Vec<_>>(), [("gpt-a", "GPT-A", true), ("c", "GPT-C", false)]);
        assert!(parse_model_list(&json!({})).is_empty());
        assert!(out::model_list(3).contains("model/list"));
    }

    #[test]
    fn init_comes_from_thread_started() {
        let (events, _) = replay(1);
        let init = evs(&events).into_iter().find_map(|e| if let Event::Init(i) = e { Some(i.clone()) } else { None }).unwrap();
        assert_eq!(init.session_id, "01a28a35-c76a-76b2-8f05-add5689f534c");
        assert!(init.cwd.ends_with("cwd"));
    }

    #[test]
    fn model_list_carries_each_models_reasoning_efforts() {
        let r = json!({"data": [
            {"model": "gpt-x", "displayName": "GPT X", "isDefault": true, "defaultReasoningEffort": "medium",
             "supportedReasoningEfforts": [{"reasoningEffort": "low", "description": "Fast"}, {"reasoningEffort": "medium", "description": "Balanced"}, {"reasoningEffort": "xhigh", "description": "Deep"}]},
            {"model": "gpt-y"}
        ]});
        let l = parse_model_list(&r);
        assert_eq!(l[0].efforts.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["low", "medium", "xhigh"]);
        assert_eq!(l[0].efforts[0].1, "Fast");
        assert_eq!(l[0].default_effort.as_deref(), Some("medium"));
        assert!(l[1].efforts.is_empty() && l[1].default_effort.is_none());
    }

    #[test]
    fn deny_prefers_decline_then_cancel() {
        let only_cancel = [json!("accept"), json!("cancel")];
        assert_eq!(out::decision(false, false, &only_cancel), json!("cancel"));
        assert_eq!(out::decision(false, false, &[]), json!("decline"));
        assert_eq!(out::decision(true, true, &only_cancel), json!("accept"));
    }

    #[test]
    fn outgoing_lines_have_the_recorded_shape() {
        // Compared as values: key order depends on whether another crate turns on serde_json's `preserve_order`.
        let v = |s: String| serde_json::from_str::<Value>(&s).unwrap();
        let with = v(out::turn_start_with(7, "t", "hi", &[("image/png".into(), "QQ==".into())], Some(("on-request", "workspace-write")), Some("xhigh")));
        assert_eq!(with["params"]["effort"], json!("xhigh"));
        assert_eq!(with["params"]["input"], json!([{"type": "image", "url": "data:image/png;base64,QQ=="}, {"type": "text", "text": "hi"}]));
        assert_eq!((&with["params"]["approvalPolicy"], &with["params"]["sandboxPolicy"]), (&json!("on-request"), &json!({"type": "workspaceWrite"})));
        assert_eq!(out::sandbox_policy("read-only"), json!({"type": "readOnly"}));
        assert_eq!(v(out::turn_start(6, "t", "hi")),json!({"id": 6, "method": "turn/start", "params": {"threadId": "t", "input": [{"type": "text", "text": "hi"}], "summary": "auto"}}));
        assert_eq!(out::initialized(), r#"{"method":"initialized"}"#);
        assert_eq!(v(out::approval_response("abc", json!("cancel"))), json!({"id": "abc", "result": {"decision": "cancel"}}));
    }

    #[test]
    fn threads_carry_developer_instructions_when_given() {
        let v = |s: String| serde_json::from_str::<Value>(&s).unwrap();
        assert_eq!(v(out::thread_start(1, "C:/x", None, "never", "read-only", Some("be thorough")))["params"]["developerInstructions"], json!("be thorough"));
        assert_eq!(v(out::thread_resume(2, "t", Some("be thorough"))), json!({"id": 2, "method": "thread/resume", "params": {"threadId": "t", "developerInstructions": "be thorough"}}));
        assert!(v(out::thread_start(1, "C:/x", None, "never", "read-only", None))["params"].get("developerInstructions").is_none());
        assert_eq!(v(out::thread_resume(3, "t", None))["params"], json!({"threadId": "t"}));
    }

    #[test]
    fn tidy_title_takes_the_first_sentence_and_cuts_at_a_word() {
        assert_eq!(tidy_title("Fix the build. Then run tests."), "Fix the build");
        assert_eq!(tidy_title("\n  Add a flag\nmore detail"), "Add a flag");
        assert_eq!(tidy_title("see src/main.rs now"), "see src/main.rs now");
        assert_eq!(tidy_title("   "), "");
        let t = tidy_title("Please refactor the session reducer so that every notification is handled in one place");
        assert_eq!(t, "Please refactor the session reducer so that every…");
    }

    #[test]
    fn a_recorded_thread_read_becomes_entries() {
        let rec = FIXTURE.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|r| r["msg"]["result"]["thread"]["turns"].as_array().is_some_and(|t| !t.is_empty())).expect("a thread/read with turns");
        let entries = thread_entries(&rec["msg"]["result"]);
        assert_eq!(entries.first(), Some(&ThreadEntry::User("Reply with exactly the word: pong".into())));
        assert!(entries.contains(&ThreadEntry::Assistant("pong".into())));
    }

    #[test]
    fn thread_entries_cover_tools_and_skip_unknown_items() {
        let r = json!({"thread": {"turns": [{"items": [
            {"type": "userMessage", "content": [{"type": "text", "text": "a"}, {"type": "image", "url": "x"}]},
            {"type": "reasoning", "summary": ["thinking", "more"], "content": []},
            {"type": "commandExecution", "id": "c1", "command": "ls", "status": "completed", "exitCode": 0, "aggregatedOutput": "out"},
            {"type": "commandExecution", "id": "c2", "command": "rm", "status": "failed", "exitCode": 1, "aggregatedOutput": "no"},
            {"type": "commandExecution", "id": "c3", "command": "sleep", "status": "inProgress"},
            {"type": "somethingNew"}
        ]}]}});
        let e = thread_entries(&r);
        assert_eq!(e.len(), 5);
        assert_eq!(e[0], ThreadEntry::User("a".into()));
        assert_eq!(e[1], ThreadEntry::Thinking("thinking\n\nmore".into()));
        assert!(matches!(&e[2], ThreadEntry::Tool { name, result: Some(r), is_error: false, .. } if name == "Bash" && r == "out"));
        assert!(matches!(&e[3], ThreadEntry::Tool { is_error: true, .. }));
        assert!(matches!(&e[4], ThreadEntry::Tool { result: None, .. }));
    }

    #[test]
    fn a_thread_list_keeps_top_level_threads_and_the_cursor() {
        let r = json!({"data": [
            {"id": "a", "name": null, "preview": "first\nsecond", "cwd": "C:\\p", "updatedAt": 5, "createdAt": 1, "model": "m", "parentThreadId": null},
            {"id": "b", "name": "Named", "preview": "x", "cwd": "C:\\p", "createdAt": 2, "parentThreadId": "a"},
            {"id": "c", "name": " ", "preview": "", "cwd": "C:\\q", "updatedAt": 7}
        ], "nextCursor": "n"});
        let (list, next) = parse_thread_list(&r);
        assert_eq!(next.as_deref(), Some("n"));
        assert_eq!(list.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert_eq!((list[0].title().as_str(), list[0].updated_at), ("first", 5));
        assert_eq!(list[1].title(), "c");
        let v = |s: String| serde_json::from_str::<Value>(&s).unwrap();
        assert_eq!(v(out::thread_list(3, Some("C:\\p"), 20))["params"], json!({"limit": 20, "cwd": "C:\\p"}));
        assert_eq!(v(out::thread_read(4, "a"))["params"], json!({"threadId": "a", "includeTurns": true}));
        assert_eq!(v(out::thread_list_page(5, None, 10, Some("n"), Some("fix")))["params"], json!({"limit": 10, "cursor": "n", "searchTerm": "fix"}));
        assert_eq!(v(out::thread_list_page(6, None, 10, None, Some("")))["params"], json!({"limit": 10}));
    }

    #[test]
    fn items_that_finish_without_a_start_or_deltas_are_shown_whole() {
        let feed = |t: &mut Translator, v: Value| t.feed(&v.to_string()).unwrap().unwrap().events.into_iter().map(|p| p.event).collect::<Vec<_>>();
        let mut t = Translator::new();
        // Started, no summary delta: the finished item's summary fills the block.
        feed(&mut t, json!({"method": "item/started", "params": {"item": {"type": "reasoning", "id": "r1"}}}));
        let done = feed(&mut t, json!({"method": "item/completed", "params": {"item": {"type": "reasoning", "id": "r1", "summary": ["a", "b"]}}}));
        assert!(done.contains(&Event::ThinkingDelta { index: 0, text: "a\n\nb".into() }) && matches!(done.last(), Some(Event::BlockStop { index: 0 })));
        // Never started: the tool shows with its result at the end.
        let done = feed(&mut t, json!({"method": "item/completed", "params": {"item": {"type": "commandExecution", "id": "c1", "command": "ls", "status": "completed", "exitCode": 0, "aggregatedOutput": "x"}}}));
        assert!(matches!(done.first(), Some(Event::MessageStart { .. }) | Some(Event::BlockStart { .. })));
        assert!(matches!(done.last(), Some(Event::User(_))));
        // With deltas the finished item adds nothing.
        feed(&mut t, json!({"method": "item/started", "params": {"item": {"type": "agentMessage", "id": "m1"}}}));
        feed(&mut t, json!({"method": "item/agentMessage/delta", "params": {"itemId": "m1", "delta": "hi"}}));
        let done = feed(&mut t, json!({"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "m1", "text": "hi"}}}));
        assert_eq!(done.len(), 1);
    }

    #[test]
    fn a_thread_name_becomes_the_title() {
        let mut t = Translator::new();
        let e = t.feed(r#"{"method":"thread/name/updated","params":{"threadId":"t","threadName":" Fix the build "}}"#).unwrap().unwrap().events;
        assert_eq!(e[0].event, Event::ControlResponse { request_id: "thread-name".into(), success: true, response: json!({"title": "Fix the build"}) });
    }

    #[test]
    fn bad_lines_are_errors_not_panics() {
        let mut t = Translator::new();
        assert!(t.feed("").unwrap().is_none());
        assert!(t.feed("not json").is_err());
        assert!(t.feed("[1]").is_err());
        assert!(t.feed("{}").is_err());
    }
}
