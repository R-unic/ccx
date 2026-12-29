//! Codex `app-server` JSON-RPC (see docs/findings/codex-protocol.md): lines in become the same [`Parsed`] events the
//! Claude stream produces, lines out are built here. Pure: no I/O, no process handling.
//!
//! Mapping: `agentMessage` items stream as text blocks, `reasoning` as thinking, `commandExecution` as a `Bash` tool
//! (input at start, result at completion), `fileChange` as `Edit`, `mcpToolCall` as `mcp__<server>__<tool>`; approval
//! server requests become `can_use_tool` control requests; `turn/completed` becomes a `result`. A finished plan and
//! Codex's non-blocking questions become the same requests as Claude's `ExitPlanMode` and `AskUserQuestion`, which expect
//! no reply ([`OFFER`]): the plan once the turn is over, a question as soon as it is asked. [`Translator::answer`] builds
//! the reply to every request that waits for one.

use crate::{BlockStart, ControlKind, ControlRequest, Event, InitInfo, ParseError, Parsed, RateLimit, ToolPermissionRequest, ToolResult, TurnResult, UserMessage};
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
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct OpenItem {
    index: usize,
}

/// Prefix of the request ids ccx makes up for a finished plan or a question Codex asked without waiting. Codex expects no
/// reply to them: the host answers with the next user turn.
pub const OFFER: &str = "ccx-offer:";

/// A server request that waits for the host, with what its reply needs.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum OpenRequest {
    /// A command or file change: one of these decisions.
    Approval(Vec<Value>),
    /// An MCP tool call, answered with an `action`; `true` when the choice can be kept for the session.
    Elicitation(bool),
    /// `item/tool/requestUserInput`: the (id, text) of each question.
    Questions(Vec<(String, String)>),
    /// `item/permissions/requestApproval`: the extra access asked for, granted as it is or not at all.
    Permissions(Value),
}

/// The host's answer to an open request.
#[derive(Debug, Clone, Copy)]
pub enum Answer<'a> {
    /// Allow once. Carries the tool input, which holds the `answers` to a question.
    Allow(&'a Value),
    /// Allow with the suggestion the person picked (see [`suggestions`]).
    AllowWith(&'a Value),
    Deny,
}

/// Stateful line translator: block indexes, the current thread and turn, token baselines.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Translator {
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    next_index: usize,
    open: HashMap<String, OpenItem>,
    model: String,
    cwd: String,
    /// The last [`Event::Init`] sent.
    init: Option<InitInfo>,
    /// Latest `tokenUsage.total` and the snapshot taken when the turn started.
    total: Usage,
    total_known: bool,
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
    /// Requests waiting for an answer, by request id.
    requests: HashMap<String, OpenRequest>,
    /// What this turn left for the person to decide: raised as requests when it ends, dropped if it fails.
    offers: Vec<ToolPermissionRequest>,
    /// Number of `turn/plan/updated` lists seen: each becomes its own `TodoWrite` call.
    plans: usize,
    /// The host asked for the compaction that runs next (`thread/compact/start`); any other is Codex's own.
    pub manual_compact: bool,
    /// Context size when a compaction began.
    compact_from: u64,
}

#[derive(Debug, Default, Clone, Copy, serde::Serialize, serde::Deserialize)]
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

impl Usage {
    fn minus(self, o: Usage) -> Usage {
        Usage { input: self.input.saturating_sub(o.input), cached: self.cached.saturating_sub(o.cached), cache_write: self.cache_write.saturating_sub(o.cache_write), output: self.output.saturating_sub(o.output) }
    }
}

fn parsed(event: Event) -> Parsed {
    Parsed { parent_tool_use_id: None, uuid: None, event }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

/// A request nothing waits for a reply to ([`OFFER`]).
fn offer(p: ToolPermissionRequest) -> Parsed {
    parsed(Event::ControlRequest(ControlRequest { request_id: format!("{OFFER}{}", p.tool_use_id), kind: ControlKind::CanUseTool(p) }))
}

impl Translator {
    pub fn new() -> Self {
        Self::default()
    }

    /// The model the thread runs on, as last reported; empty before the thread is open.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The answer to `thread/start`, `thread/resume` or `thread/fork`. The `thread/started` notification says the same,
    /// but it can come later or (resuming) not at all: the session's identity is known from here on.
    pub fn thread_ready(&mut self, r: &Value) -> Option<InitInfo> {
        let t = &r["thread"];
        self.thread_id = Some(t["id"].as_str()?.to_owned());
        if let Some(m) = r["model"].as_str().or(t["model"].as_str()) {
            self.model = m.to_owned();
        }
        if let Some(c) = r["cwd"].as_str().or(t["cwd"].as_str()) {
            self.cwd = c.to_owned();
        }
        self.init(t)
    }

    /// The session's identity, when it is news.
    fn init(&mut self, thread: &Value) -> Option<InitInfo> {
        let i = InitInfo { session_id: s(&thread["id"]), cwd: self.cwd.clone(), model: self.model.clone(), version: s(&thread["cliVersion"]), ..Default::default() };
        (self.init.replace(i.clone()).as_ref() != Some(&i)).then_some(i)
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
            (Some(m), Some(id)) if !id.is_null() => out.events.push(parsed(self.request(m, id, &v["params"]))),
            // Another thread on this connection (a sub-agent's): its rows and turns are not this session's.
            (Some(m), _) if self.is_foreign(m, &v["params"]) => {}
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

    fn is_foreign(&self, method: &str, p: &Value) -> bool {
        let Some(own) = self.thread_id.as_deref() else { return method == "thread/started" && !p["thread"]["parentThreadId"].is_null() };
        let thread = p["threadId"].as_str().or_else(|| (method == "thread/started").then(|| p["thread"]["id"].as_str()).flatten());
        thread.is_some_and(|t| t != own)
    }

    /// The reply line for a request, or `None` when nothing waits for one (an [`OFFER`], or already answered).
    pub fn answer(&mut self, request_id: &str, a: Answer) -> Option<String> {
        let result = match self.requests.remove(request_id)? {
            OpenRequest::Approval(available) => {
                let decision = match a {
                    Answer::AllowWith(v) => v["decision"].clone(),
                    Answer::Allow(_) => out::decision(true, false, &available),
                    Answer::Deny => out::decision(false, false, &available),
                };
                json!({"decision": decision})
            }
            OpenRequest::Elicitation(can_persist) => match a {
                Answer::Deny => json!({"action": "decline"}),
                Answer::AllowWith(_) if can_persist => json!({"action": "accept", "_meta": {"persist": "session"}}),
                _ => json!({"action": "accept"}),
            },
            OpenRequest::Questions(qs) => {
                let given = if let Answer::Allow(input) = a { &input["answers"] } else { &Value::Null };
                let answers: serde_json::Map<String, Value> = qs.into_iter().filter_map(|(id, text)| Some((id, json!({"answers": [given[&text].as_str()?]})))).collect();
                json!({"answers": answers})
            }
            OpenRequest::Permissions(asked) => match a {
                Answer::Deny => json!({"permissions": {}}),
                Answer::AllowWith(_) => json!({"permissions": asked, "scope": "session"}),
                Answer::Allow(_) => json!({"permissions": asked, "scope": "turn"}),
            },
        };
        Some(out::response(request_id, result))
    }

    fn request(&mut self, method: &str, id: &Value, p: &Value) -> Event {
        let request_id = match id {
            Value::String(t) => t.clone(),
            other => other.to_string(),
        };
        let item = s(&p["itemId"]);
        let ask = |tool_name: String, input: Value, description: Option<&str>, permission_suggestions: Vec<Value>| {
            let kind = ControlKind::CanUseTool(ToolPermissionRequest { tool_name, tool_use_id: item.clone(), input, description: description.map(str::to_owned), decision_reason: None, permission_suggestions });
            Event::ControlRequest(ControlRequest { request_id: request_id.clone(), kind })
        };
        if method == "mcpServer/elicitation/request" && p["_meta"]["codex_approval_kind"] == "mcp_tool_call" {
            // Codex asks before an MCP tool runs: the same card as a Claude permission for `mcp__<server>__<tool>`.
            let meta = &p["_meta"];
            let persist = meta["persist"].as_array().is_some_and(|a| a.iter().any(|v| v == "session"));
            let sugg = if persist { suggestions(&[json!("acceptForSession")]) } else { Vec::new() };
            let ev = ask(format!("mcp__{}__{}", s(&p["serverName"]), s(&meta["tool_name"])), meta["tool_params"].clone(), p["message"].as_str(), sugg);
            self.requests.insert(request_id, OpenRequest::Elicitation(persist));
            return ev;
        }
        let available = p["availableDecisions"].as_array().cloned().unwrap_or_default();
        let (ev, open) = match method {
            "item/commandExecution/requestApproval" => (ask("Bash".into(), json!({"command": command_text(p)}), p["reason"].as_str(), suggestions(&available)), OpenRequest::Approval(available)),
            "item/fileChange/requestApproval" => {
                let input = if p["changes"].is_null() { self.file_inputs.get(&item).cloned() } else { None };
                let input = input.unwrap_or_else(|| json!({"file_path": first_path(p), "changes": p["changes"]}));
                (ask("Edit".into(), input, p["reason"].as_str(), suggestions(&available)), OpenRequest::Approval(available))
            }
            "item/permissions/requestApproval" => {
                let asked = p["permissions"].clone();
                (ask("Permissions".into(), asked.clone(), p["reason"].as_str(), suggestions(&[json!("acceptForSession")])), OpenRequest::Permissions(asked))
            }
            "item/tool/requestUserInput" => {
                let qs = p["questions"].as_array().cloned().unwrap_or_default();
                let ids = qs.iter().map(|q| (s(&q["id"]), s(&q["question"]))).collect();
                (ask("AskUserQuestion".into(), json!({"questions": qs}), None, Vec::new()), OpenRequest::Questions(ids))
            }
            _ => return Event::ControlRequest(ControlRequest { request_id, kind: ControlKind::Other(method.to_owned()) }),
        };
        self.requests.insert(request_id, open);
        ev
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
                ev.extend(self.init(t).map(|i| parsed(Event::Init(i))));
            }
            "turn/started" => {
                self.turn_id = p["turn"]["id"].as_str().map(str::to_owned);
                self.turn_base = self.total;
                self.started = false;
                self.offers.clear();
                // Not every turn is one the host just sent (a late steer becomes one).
                ev.push(parsed(Event::CommandStarted));
            }
            // The model's own checklist, whole each time: the same rows as Claude's `TodoWrite`.
            "turn/plan/updated" => {
                let todos: Vec<Value> = p["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|t| json!({"content": t["step"], "status": if t["status"] == "inProgress" { "in_progress" } else { t["status"].as_str().unwrap_or("pending") }}))
                    .collect();
                self.plans += 1;
                let id = format!("plan:{}:{}", self.turn_id.as_deref().unwrap_or("turn"), self.plans);
                self.whole_tool(&id, "TodoWrite", json!({"todos": todos}), ev);
            }
            "skills/changed" => ev.push(parsed(Event::Other { kind: method.to_owned() })),
            "model/rerouted" => {
                if let Some(m) = p["toModel"].as_str() {
                    self.model = m.to_owned();
                }
            }
            "item/started" => self.item_started(&p["item"], ev),
            "item/completed" => self.item_completed(&p["item"], ev),
            "item/agentMessage/delta" => {
                let (id, text) = (s(&p["itemId"]), s(&p["delta"]));
                if !text.is_empty() {
                    let index = match self.open.get(&id) {
                        Some(o) => o.index,
                        None => self.open_block(&id, BlockStart::Text, ev),
                    };
                    ev.push(parsed(Event::TextDelta { index, text }));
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
                let last = Usage::read(&u["last"]);
                let total = Usage::read(&u["total"]);
                if !std::mem::replace(&mut self.total_known, true) {
                    // The first figures of a resumed thread hold every earlier turn as well: this turn began before `last`.
                    self.turn_base = total.minus(last);
                }
                self.total = total;
                // After a compaction the call's own counts are zero and only the new context's size is given.
                let context = if last.input > 0 { last.input } else { u["last"]["totalTokens"].as_u64().unwrap_or(0) };
                self.context_tokens = if context > 0 { context } else { self.context_tokens };
                self.context_window = u["modelContextWindow"].as_u64().unwrap_or(self.context_window);
                ev.push(parsed(Event::Tokens { context, window: self.context_window, output: last.output }));
            }
            "account/rateLimits/updated" => ev.push(parsed(Event::RateLimit(rate_limit(&p["rateLimits"])))),
            "turn/completed" => {
                self.close_all(ev);
                let r = self.result(&p["turn"]);
                if r.subtype == "interrupted" {
                    // The marker Claude writes, so both agents' stopped turns read alike.
                    ev.push(parsed(Event::User(UserMessage { text: vec!["[Request interrupted by user]".into()], ..Default::default() })));
                }
                let offers = std::mem::take(&mut self.offers);
                let done = r.subtype == "success";
                // The turn's id is what `thread/fork` takes to go back to here.
                ev.push(Parsed { uuid: self.turn_id.take().or_else(|| p["turn"]["id"].as_str().map(str::to_owned)), ..parsed(Event::Result(r)) });
                // After the result, which clears whatever still waited.
                ev.extend(offers.into_iter().filter(|_| done).map(offer));
                self.requests.clear();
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
            // The context size comes with `thread/tokenUsage/updated`, after each model call.
            ev.push(parsed(Event::MessageStart { message_id: format!("{}:{id}", self.turn_id.as_deref().unwrap_or("turn")), model: self.model.clone(), context_tokens: 0 }));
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
            // `agentMessage` opens with its first text: some finish without any, and would leave an empty row.
            "reasoning" => {
                self.open_block(&id, BlockStart::Thinking, ev);
            }
            "contextCompaction" => {
                self.compact_from = self.context_tokens;
                ev.push(parsed(Event::Status("compacting".into())));
            }
            kind if TOOL_ITEMS.contains(&kind) => self.tool_started(kind, &id, item, ev),
            _ => {}
        }
    }

    /// A call that is already over when it is shown.
    fn whole_tool(&mut self, id: &str, name: &str, input: Value, ev: &mut Vec<Parsed>) {
        let index = self.open_block(id, BlockStart::ToolUse { id: id.to_owned(), name: name.to_owned() }, ev);
        ev.push(parsed(Event::InputJsonDelta { index, partial: input.to_string() }));
        ev.push(parsed(Event::BlockStop { index }));
        self.open.remove(id);
        ev.push(parsed(Event::User(UserMessage { tool_results: vec![ToolResult { tool_use_id: id.to_owned(), is_error: false, text: String::new(), images: vec![] }], ..Default::default() })));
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
                if let Some(input) = questions(item) {
                    // Raised now, not when the turn ends: Codex goes on working, and picks for itself if no answer comes.
                    ev.push(offer(ToolPermissionRequest { tool_name: "AskUserQuestion".into(), tool_use_id: id, input, description: None, decision_reason: None, permission_suggestions: vec![] }));
                }
            }
            // Plan mode's result: reviewed like Claude's `ExitPlanMode`.
            "plan" => {
                let input = json!({"plan": s(&item["text"])});
                self.whole_tool(&id, "ExitPlanMode", input.clone(), ev);
                self.offers.retain(|o| o.tool_name != "ExitPlanMode");
                self.offers.push(ToolPermissionRequest { tool_name: "ExitPlanMode".into(), tool_use_id: id, input, description: None, decision_reason: None, permission_suggestions: vec![] });
            }
            "contextCompaction" => {
                let trigger = if std::mem::take(&mut self.manual_compact) { "manual" } else { "auto" };
                ev.push(parsed(Event::CompactBoundary { trigger: trigger.into(), pre_tokens: self.compact_from }));
            }
            kind if TOOL_ITEMS.contains(&kind) => {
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
        // `usageLimitExceeded`, `unauthorized`, `modelNotFound`, ...; some kinds are an object keyed by the name.
        let info = &turn["error"]["codexErrorInfo"];
        let code = info.as_str().or_else(|| info.as_object().and_then(|o| o.keys().next().map(String::as_str))).map(str::to_owned);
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
            result: if failed { err } else { None },
            // Codex counts cached tokens inside `inputTokens`; the ledger wants them apart, as Claude reports them.
            input_tokens: t.input.saturating_sub(b.input).saturating_sub(t.cached.saturating_sub(b.cached)),
            output_tokens: t.output.saturating_sub(b.output),
            cache_read_tokens: t.cached.saturating_sub(b.cached),
            cache_write_tokens: t.cache_write.saturating_sub(b.cache_write),
            context_window: self.context_window,
            error_detail: code,
            ..Default::default()
        }
    }
}

/// The item kinds shown as tool rows.
const TOOL_ITEMS: [&str; 8] = ["commandExecution", "fileChange", "mcpToolCall", "webSearch", "dynamicToolCall", "imageView", "imageGeneration", "collabAgentToolCall"];

/// The questions of an `agentMessage` item that Codex asks without waiting (`delivery: "async"`), in the shape of
/// Claude's `AskUserQuestion` input. `None` for a plain reply.
fn questions(item: &Value) -> Option<Value> {
    let qs: Vec<Value> = item["questions"]
        .as_array()?
        .iter()
        .filter(|q| q["title"].is_string())
        .map(|q| json!({"question": q["title"], "header": "", "multiSelect": false, "options": q["options"].as_array().into_iter().flatten().map(|o| json!({"label": o, "description": ""})).collect::<Vec<_>>()}))
        .collect();
    (!qs.is_empty()).then(|| json!({"questions": qs}))
}

/// What a person can pick beyond a plain "allow", from a request's `availableDecisions`: `{"type": "codex", "decision",
/// "label", "scope"}` with the button's text and `session` or `always`. An `always` one is Codex's own command rule.
pub fn suggestions(available: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    if available.iter().any(|d| d == "acceptForSession") {
        out.push(json!({"type": "codex", "scope": "session", "decision": "acceptForSession", "label": "Allow for this session"}));
    }
    if let Some(d) = available.iter().find(|d| d["acceptWithExecpolicyAmendment"].is_object()) {
        let words: Vec<&str> = d["acceptWithExecpolicyAmendment"]["execpolicy_amendment"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        // A raw PowerShell line is a rule for exactly that line: its text would only repeat the command above.
        let short = words.join(" ");
        let label = if short.is_empty() || short.chars().count() > 32 { "Always allow this command".to_owned() } else { format!("Always allow \u{201c}{short}\u{201d}") };
        out.push(json!({"type": "codex", "scope": "always", "decision": d, "label": label}));
    }
    out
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
        "imageView" => ("Read".into(), json!({"file_path": item["path"]})),
        "imageGeneration" => ("ImageGeneration".into(), json!({"prompt": item["revisedPrompt"], "file_path": item["savedPath"]})),
        "collabAgentToolCall" => {
            let prompt = s(&item["prompt"]);
            let first = prompt.lines().next().unwrap_or("").to_owned();
            // Only a spawn may look like one: the other calls act on an agent that is already there.
            let name = match item["tool"].as_str() {
                Some("sendInput") => "SendAgentInput",
                Some("wait") => "WaitForAgent",
                Some("resumeAgent") => "ResumeAgent",
                Some("closeAgent") => "CloseAgent",
                _ => "Task",
            };
            let mut input = json!({"description": if first.is_empty() { s(&item["tool"]) } else { first }, "prompt": prompt});
            if let Some(model) = item["model"].as_str() {
                input["model"] = model.into();
            }
            (name.into(), input)
        }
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

/// Who a Codex home is signed in as, from `account/read`: nothing more than Codex itself reports (no token is read).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountInfo {
    pub signed_in: bool,
    /// `chatgpt` or `apiKey`.
    pub kind: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
}

/// The answer to `account/read`: `account` is null when the home has no login (live 2026-12-20).
pub fn account_info(result: &Value) -> AccountInfo {
    let a = &result["account"];
    let text = |k: &str| a[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    AccountInfo { signed_in: a.is_object(), kind: text("type"), email: text("email"), plan: text("planType") }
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

    /// `experimentalApi` opens plan mode (`collaborationMode`) and the message search (`thread/search`).
    pub fn initialize(id: u64, client: &str, version: &str) -> String {
        json!({"id": id, "method": "initialize", "params": {"clientInfo": {"name": client, "version": version}, "capabilities": {"experimentalApi": true}}}).to_string()
    }

    pub fn initialized() -> String {
        json!({"method": "initialized"}).to_string()
    }

    /// What a thread is opened with. `approval_policy`: `untrusted` or `on-request` (never `never`); `sandbox`: `read-only`
    /// or `workspace-write` (never `danger-full-access`). `instructions` becomes the thread's `developerInstructions`:
    /// extra rules the model sees ahead of AGENTS.md.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct ThreadOptions<'a> {
        pub model: Option<&'a str>,
        pub approval_policy: &'a str,
        pub sandbox: &'a str,
        pub instructions: Option<&'a str>,
        /// Read `CLAUDE.md` as the project's instructions where there is no `AGENTS.md`.
        pub claude_md: bool,
        /// Carry a resumed or copied thread on in this folder; `None` keeps its own.
        pub cwd: Option<&'a str>,
    }

    impl ThreadOptions<'_> {
        fn params(&self, mut p: Value) -> Value {
            p["approvalPolicy"] = self.approval_policy.into();
            p["sandbox"] = self.sandbox.into();
            if let Some(m) = self.model {
                p["model"] = m.into();
            }
            if let Some(i) = self.instructions {
                p["developerInstructions"] = i.into();
            }
            if self.claude_md {
                p["config"] = json!({"project_doc_fallback_filenames": ["CLAUDE.md"]});
            }
            if let Some(c) = self.cwd {
                p["cwd"] = c.into();
            }
            p
        }
    }

    pub fn thread_start(id: u64, cwd: &str, o: &ThreadOptions) -> String {
        json!({"id": id, "method": "thread/start", "params": o.params(json!({"cwd": cwd}))}).to_string()
    }

    /// Resuming sends the policy and instructions again, so a resumed thread follows the current settings. Without a
    /// model it keeps its own.
    pub fn thread_resume(id: u64, thread: &str, o: &ThreadOptions) -> String {
        json!({"id": id, "method": "thread/resume", "params": o.params(json!({"threadId": thread}))}).to_string()
    }

    /// A copy of `thread` that ends after `last_turn`; the original stays as it is. Without a model it takes the one in the
    /// user's config.toml, not the thread's: always name one.
    pub fn thread_fork(id: u64, thread: &str, last_turn: &str, o: &ThreadOptions) -> String {
        json!({"id": id, "method": "thread/fork", "params": o.params(json!({"threadId": thread, "lastTurnId": last_turn, "excludeTurns": true}))}).to_string()
    }

    /// The `sandboxPolicy` object of `turn/start` for a `thread/start` sandbox name. Never `dangerFullAccess`.
    pub fn sandbox_policy(sandbox: &str) -> Value {
        json!({"type": if sandbox == "read-only" { "readOnly" } else { "workspaceWrite" }})
    }

    /// What a turn carries besides its text. Everything but the images holds for the turns after it too.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct TurnOptions<'a> {
        /// `(media_type, base64)` pairs, sent as data URLs in front of the text.
        pub images: &'a [(String, String)],
        /// `(approvalPolicy, sandbox)`, when the permission mode changed since the last turn.
        pub policy: Option<(&'a str, &'a str)>,
        pub model: Option<&'a str>,
        /// Reasoning effort (`low`, `medium`, `high`, ... as `model/list` names them); `None` leaves the model's own default.
        pub effort: Option<&'a str>,
        /// Turn plan mode on or off, with the model: its settings replace `model` and `effort`.
        pub plan: Option<(bool, &'a str)>,
        /// The skill the text calls by `$name`.
        pub skill: Option<&'a super::Skill>,
    }

    pub fn turn_start(id: u64, thread: &str, text: &str) -> String {
        turn_start_with(id, thread, text, &TurnOptions::default())
    }

    pub fn turn_start_with(id: u64, thread: &str, text: &str, o: &TurnOptions) -> String {
        let mut input: Vec<Value> = o.images.iter().map(|(mt, data)| json!({"type": "image", "url": format!("data:{mt};base64,{data}")})).collect();
        input.extend(o.skill.map(|k| json!({"type": "skill", "name": k.name, "path": k.path})));
        input.push(json!({"type": "text", "text": text}));
        // `summary: auto` makes the model share its reasoning; without it Codex sends none, and the turn looks idle.
        let mut p = json!({"threadId": thread, "input": input, "summary": "auto"});
        if let Some((approval, sandbox)) = o.policy {
            p["approvalPolicy"] = approval.into();
            p["sandboxPolicy"] = sandbox_policy(sandbox);
        }
        if let Some(m) = o.model {
            p["model"] = m.into();
        }
        if let Some(e) = o.effort {
            p["effort"] = e.into();
        }
        if let Some((on, model)) = o.plan {
            p["collaborationMode"] = json!({"mode": if on { "plan" } else { "default" }, "settings": {"model": model, "reasoning_effort": o.effort, "developer_instructions": null}});
        }
        json!({"id": id, "method": "turn/start", "params": p}).to_string()
    }

    /// Summarize the conversation now. Runs as a turn of its own.
    pub fn compact_start(id: u64, thread: &str) -> String {
        json!({"id": id, "method": "thread/compact/start", "params": {"threadId": thread}}).to_string()
    }

    /// Codex's own reviewer, as a turn of this thread: the uncommitted changes, or what `about` describes.
    pub fn review_start(id: u64, thread: &str, about: &str) -> String {
        let target = if about.is_empty() { json!({"type": "uncommittedChanges"}) } else { json!({"type": "custom", "instructions": about}) };
        json!({"id": id, "method": "review/start", "params": {"threadId": thread, "delivery": "inline", "target": target}}).to_string()
    }

    /// The skills Codex offers in `cwd`.
    pub fn skills_list(id: u64, cwd: &str) -> String {
        json!({"id": id, "method": "skills/list", "params": {"cwds": [cwd]}}).to_string()
    }

    /// The MCP servers with their tools, without reading their resources.
    pub fn mcp_status_list(id: u64) -> String {
        json!({"id": id, "method": "mcpServerStatus/list", "params": {"detail": "toolsAndAuthOnly"}}).to_string()
    }

    /// Threads whose messages contain `term`, newest first, each with a snippet.
    pub fn thread_search(id: u64, term: &str, limit: u32) -> String {
        json!({"id": id, "method": "thread/search", "params": {"searchTerm": term, "limit": limit}}).to_string()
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

    /// `refreshToken: false`: only what Codex already knows, so asking never renews a login.
    pub fn account_read(id: u64) -> String {
        json!({"id": id, "method": "account/read", "params": {"refreshToken": false}}).to_string()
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
        thread_list_page(id, cwd.as_slice(), limit, None, None)
    }

    /// [`thread_list`] for a later page (`cursor` from the previous result's `nextCursor`) and/or only the threads whose
    /// title contains `search` (the server's own substring filter).
    pub fn thread_list_page(id: u64, cwds: &[&str], limit: u32, cursor: Option<&str>, search: Option<&str>) -> String {
        let mut p = json!({"limit": limit});
        match cwds {
            [] => {}
            [one] => p["cwd"] = (*one).into(),
            many => p["cwd"] = json!(many),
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

    pub fn thread_archive(id: u64, thread: &str) -> String {
        json!({"id": id, "method": "thread/archive", "params": {"threadId": thread}}).to_string()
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

    fn request_id(id: &str) -> Value {
        id.parse::<u64>().map_or_else(|_| json!(id), |n| json!(n))
    }

    /// Answer a server request. A numeric `request_id` goes back as a number, as it came.
    pub fn response(id: &str, result: Value) -> String {
        json!({"id": request_id(id), "result": result}).to_string()
    }

    /// Refuse a server request ccx has no way to serve, so the turn is not left waiting for it.
    pub fn unsupported(id: &str, method: &str) -> String {
        json!({"id": request_id(id), "error": {"code": -32601, "message": format!("{method} is not supported by this client")}}).to_string()
    }
}

/// A skill Codex can load (`skills/list`), called in a message as `$name`.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// Its `SKILL.md`.
    pub path: String,
}

/// The enabled skills of a `skills/list` result, by name, each once.
pub fn parse_skills(result: &Value) -> Vec<Skill> {
    let mut out: Vec<Skill> = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["skills"].as_array().into_iter().flatten())
        .filter(|k| k["enabled"].as_bool() != Some(false) && k["name"].is_string())
        .map(|k| Skill { name: s(&k["name"]), description: k["interface"]["shortDescription"].as_str().or(k["description"].as_str()).unwrap_or("").to_owned(), path: s(&k["path"]) })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// The skill a message starts with (`/name ...` as picked in the menu, or Codex's own `$name ...`) and the text to send
/// for it, which names the skill the way Codex does.
pub fn skill_call(text: &str, skills: &[Skill]) -> Option<(Skill, String)> {
    let t = text.trim_start();
    let rest = t.strip_prefix(['/', '$'])?;
    let name = rest.split(char::is_whitespace).next()?;
    let k = skills.iter().find(|k| k.name == name)?;
    Some((k.clone(), format!("${rest}")))
}

/// A `mcpServerStatus/list` result in the shape of Claude's `mcp_status` answer, for [`crate::mcp_status_servers`]. Only
/// names and states: the result also has every tool's schema.
pub fn mcp_servers(result: &Value) -> Value {
    let servers: Vec<Value> = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["name"].is_string())
        .map(|m| {
            let status = match (m["authStatus"].as_str(), m["toolsError"].is_null()) {
                (Some("notLoggedIn"), _) => "needs-auth",
                (_, false) => "failed",
                _ => "connected",
            };
            json!({"name": m["name"], "status": status, "source": if m["pluginId"].is_null() { "user" } else { "plugin" }})
        })
        .collect();
    json!({"mcpServers": servers})
}

/// The end of a turn that Codex refused to start.
pub fn failed_start(message: &str) -> TurnResult {
    TurnResult { subtype: "error_failed".into(), is_error: true, result: Some(message.to_owned()), ..Default::default() }
}

/// A thread found by `thread/search`, with the text around the match.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub thread: ThreadSummary,
    pub snippet: String,
}

/// The hits of a `thread/search` result. Sub-agent threads are left out.
pub fn parse_search(result: &Value) -> Vec<SearchHit> {
    result["data"].as_array().into_iter().flatten().filter(|h| h["thread"]["parentThreadId"].is_null()).filter_map(|h| Some(SearchHit { thread: summary(&h["thread"])?, snippet: s(&h["snippet"]) })).collect()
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
    /// The images attached to the `User` entry just before.
    Pictures(Vec<crate::ResultImage>),
    Assistant(String),
    Thinking(String),
    Tool { id: String, name: String, input: Value, result: Option<String>, is_error: bool },
}

/// One turn of a saved thread. A copy of the thread (`thread/fork`) keeps the ids of the turns it took over.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadTurn {
    pub id: String,
    /// When it began and ended, in seconds since the Unix epoch.
    pub started: Option<u64>,
    pub ended: Option<u64>,
    pub entries: Vec<ThreadEntry>,
}

impl ThreadTurn {
    /// What the turn was asked; `None` for one nobody typed (a compaction).
    pub fn prompt(&self) -> Option<&str> {
        self.entries.iter().find_map(|e| if let ThreadEntry::User(t) = e { Some(t.as_str()) } else { None })
    }

    /// Its last answer.
    pub fn answer(&self) -> Option<&str> {
        self.entries.iter().rev().find_map(|e| if let ThreadEntry::Assistant(t) = e { Some(t.as_str()) } else { None })
    }
}

/// The turns of a `thread/read` result. Item kinds ccx has no row for are skipped.
pub fn thread_turns(result: &Value) -> Vec<ThreadTurn> {
    let turns = result["thread"]["turns"].as_array().into_iter().flatten();
    let turn = |t: &Value| ThreadTurn {
        id: s(&t["id"]),
        started: t["startedAt"].as_u64(),
        ended: t["completedAt"].as_u64(),
        entries: t["items"].as_array().into_iter().flatten().flat_map(thread_item).collect(),
    };
    turns.map(turn).collect()
}

/// [`thread_turns`] as one flat list.
pub fn thread_entries(result: &Value) -> Vec<ThreadEntry> {
    thread_turns(result).into_iter().flat_map(|t| t.entries).collect()
}

/// An item's entries: a message with images gives its text (which may be empty) and then the images.
fn thread_item(item: &Value) -> impl Iterator<Item = ThreadEntry> {
    let content = item["content"].as_array().filter(|_| item["type"] == "userMessage").into_iter().flatten();
    let pictures: Vec<_> = content.filter_map(|c| crate::data_url_image(c["url"].as_str()?)).collect();
    let entry = thread_entry(item).or_else(|| (!pictures.is_empty()).then(|| ThreadEntry::User(String::new())));
    entry.into_iter().chain((!pictures.is_empty()).then_some(ThreadEntry::Pictures(pictures)))
}

fn thread_entry(item: &Value) -> Option<ThreadEntry> {
    match item["type"].as_str().unwrap_or("") {
        "userMessage" => {
            let text: Vec<&str> = item["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
            (!text.is_empty()).then(|| ThreadEntry::User(text.join("\n")))
        }
        "agentMessage" => item["text"].as_str().filter(|t| !t.is_empty()).map(|t| ThreadEntry::Assistant(t.to_owned())),
        "reasoning" => {
            let parts: Vec<&str> = item["summary"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            (!parts.is_empty()).then(|| ThreadEntry::Thinking(parts.join("\n\n")))
        }
        "plan" => Some(ThreadEntry::Tool { id: s(&item["id"]), name: "ExitPlanMode".into(), input: json!({"plan": item["text"]}), result: Some(String::new()), is_error: false }),
        kind @ ("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch" | "dynamicToolCall" | "imageView" | "imageGeneration" | "collabAgentToolCall") => {
            let (name, input) = tool_call(kind, item);
            let (is_error, text) = tool_result(item);
            // Kinds without a status are only ever saved once done.
            let done = matches!(item["status"].as_str(), None | Some("completed" | "failed" | "declined"));
            Some(ThreadEntry::Tool { id: s(&item["id"]), name, input, result: done.then_some(text), is_error })
        }
        _ => None,
    }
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
        assert!(p.permission_suggestions.iter().any(|s| s["scope"] == "always"), "the recorded request offers a command rule");
    }

    #[test]
    fn an_mcp_tool_approval_is_a_permission_card() {
        // Live 2026-12-19 (codex 0.179.0): the approval for an MCP tool call is an elicitation request.
        let req = r#"{"method":"mcpServer/elicitation/request","id":0,"params":{"threadId":"t","turnId":"u","serverName":"ccx-peers","mode":"form","_meta":{"codex_approval_kind":"mcp_tool_call","persist":["session","always"],"tool_name":"send_message","tool_params":{"to":"other","text":"hi"}},"message":"Allow the ccx-peers MCP server to run tool \"send_message\"?","requestedSchema":{"type":"object","properties":{}}}}"#;
        let mut t = Translator::default();
        let p = request(&mut t, req);
        assert_eq!(p.tool_name, "mcp__ccx-peers__send_message");
        assert_eq!(p.input["to"], "other");
        assert_eq!(p.permission_suggestions[0]["label"], "Allow for this session");
        assert_eq!(answered(&mut t, "0", Answer::Allow(&json!({}))), json!({"action": "accept"}));
        request(&mut t, req);
        assert_eq!(answered(&mut t, "0", Answer::AllowWith(&p.permission_suggestions[0])), json!({"action": "accept", "_meta": {"persist": "session"}}));
        request(&mut t, req);
        assert_eq!(answered(&mut t, "0", Answer::Deny), json!({"action": "decline"}));
        assert!(t.answer("0", Answer::Deny).is_none(), "a request is answered once");
    }

    /// The permission request `line` raises.
    fn request(t: &mut Translator, line: &str) -> ToolPermissionRequest {
        let e = t.feed(line).unwrap().unwrap().events;
        match &e[0].event {
            Event::ControlRequest(ControlRequest { kind: ControlKind::CanUseTool(p), .. }) => p.clone(),
            other => panic!("not a tool request: {other:?}"),
        }
    }

    /// The `result` sent for request `id`.
    fn answered(t: &mut Translator, id: &str, a: Answer) -> Value {
        serde_json::from_str::<Value>(&t.answer(id, a).expect("an open request")).unwrap()["result"].clone()
    }

    #[test]
    fn a_command_rule_is_offered_as_its_own_choice() {
        // `availableDecisions` as recorded live (codex 0.179.0).
        let rule = json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["cargo", "test"]}});
        let ask = |available: Value| json!({"id": "r1", "method": "item/commandExecution/requestApproval", "params": {"itemId": "c", "command": "cargo test", "availableDecisions": available}}).to_string();
        let mut t = Translator::default();
        let p = request(&mut t, &ask(json!(["accept", rule, "cancel"])));
        assert_eq!(p.permission_suggestions.len(), 1, "nothing lasts for the session when Codex does not offer it");
        assert_eq!(p.permission_suggestions[0]["label"], "Always allow \u{201c}cargo test\u{201d}");
        assert_eq!(answered(&mut t, "r1", Answer::AllowWith(&p.permission_suggestions[0])), json!({"decision": rule}));
        request(&mut t, &ask(json!(["accept", rule, "cancel"])));
        assert_eq!(answered(&mut t, "r1", Answer::Deny), json!({"decision": "cancel"}));
        request(&mut t, &ask(json!(["accept", "acceptForSession", "decline"])));
        assert_eq!(answered(&mut t, "r1", Answer::Allow(&Value::Null)), json!({"decision": "accept"}));
        let long = json!({"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["powershell.exe", "-NoProfile", "-Command", "Get-ChildItem -Recurse"]}});
        assert_eq!(suggestions(&[long])[0]["label"], "Always allow this command");
    }

    #[test]
    fn extra_access_is_granted_as_asked_or_not_at_all() {
        let line = r#"{"id":3,"method":"item/permissions/requestApproval","params":{"itemId":"p","reason":"needs the network","permissions":{"network":{"enabled":true}}}}"#;
        let asked = json!({"network": {"enabled": true}});
        let mut t = Translator::default();
        let p = request(&mut t, line);
        assert_eq!((p.tool_name.as_str(), &p.input), ("Permissions", &asked));
        assert_eq!(answered(&mut t, "3", Answer::Allow(&p.input)), json!({"permissions": asked, "scope": "turn"}));
        request(&mut t, line);
        assert_eq!(answered(&mut t, "3", Answer::AllowWith(&p.permission_suggestions[0])), json!({"permissions": asked, "scope": "session"}));
        request(&mut t, line);
        assert_eq!(answered(&mut t, "3", Answer::Deny), json!({"permissions": {}}));
    }

    #[test]
    fn a_blocking_question_is_answered_by_question_id() {
        let line = r#"{"id":4,"method":"item/tool/requestUserInput","params":{"itemId":"q","questions":[{"id":"colour","header":"Colour","question":"Which?","options":[{"label":"Red","description":"warm"}]},{"id":"why","header":"Why","question":"Why?","options":null}]}}"#;
        let mut t = Translator::default();
        let p = request(&mut t, line);
        assert_eq!((p.tool_name.as_str(), &p.input["questions"][0]["options"][0]["label"]), ("AskUserQuestion", &json!("Red")));
        let answers = json!({"answers": {"Which?": "Red", "Why?": "it is warm"}});
        assert_eq!(answered(&mut t, "4", Answer::Allow(&answers)), json!({"answers": {"colour": {"answers": ["Red"]}, "why": {"answers": ["it is warm"]}}}));
        request(&mut t, line);
        assert_eq!(answered(&mut t, "4", Answer::Deny), json!({"answers": {}}));
    }

    #[test]
    fn an_unknown_request_is_handed_over_to_be_refused() {
        let e = Translator::default().feed(r#"{"id":9,"method":"attestation/generate","params":{}}"#).unwrap().unwrap().events;
        assert_eq!(e[0].event, Event::ControlRequest(ControlRequest { request_id: "9".into(), kind: ControlKind::Other("attestation/generate".into()) }));
        assert_eq!(serde_json::from_str::<Value>(&out::unsupported("9", "attestation/generate")).unwrap()["error"]["code"], -32601);
    }

    /// The events of a recorded file in `fixtures/codex`.
    fn recorded(file: &str) -> Vec<Event> {
        let mut t = Translator::new();
        file.lines().flat_map(|l| t.feed(&serde_json::from_str::<Value>(l).unwrap()["msg"].to_string()).unwrap().unwrap().events).map(|p| p.event).collect()
    }

    fn offers(e: &[Event]) -> Vec<(usize, &ControlRequest, &ToolPermissionRequest)> {
        e.iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                Event::ControlRequest(c) if c.request_id.starts_with(OFFER) => if let ControlKind::CanUseTool(p) = &c.kind { Some((i, c, p)) } else { None },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_recorded_question_is_offered_at_once_and_the_plan_once_the_turn_is_over() {
        let e = recorded(include_str!("../../../fixtures/codex/plan_mode.jsonl"));
        let end = e.iter().position(|e| matches!(e, Event::Result(_))).unwrap();
        let o = offers(&e);
        assert_eq!(o.iter().map(|o| o.2.tool_name.as_str()).collect::<Vec<_>>(), ["AskUserQuestion", "ExitPlanMode"]);
        assert!(o[0].0 < end, "Codex goes on beside its question, and picks for itself when no answer comes");
        assert!(o[1].0 > end, "the plan is reviewed when the turn is over");
        assert!(o[1].2.input["plan"].as_str().unwrap().starts_with("# Create `hello.txt`"));
        // The plan has a row of its own, finished.
        let row = e.iter().position(|e| matches!(e, Event::BlockStart { block: BlockStart::ToolUse { name, .. }, .. } if name == "ExitPlanMode")).unwrap();
        assert!(row < end && e[row..end].iter().any(|e| matches!(e, Event::User(u) if u.tool_results.iter().any(|r| r.tool_use_id == o[1].2.tool_use_id))));
        let mut t = Translator::new();
        assert!(t.answer(&o[0].1.request_id, Answer::Deny).is_none(), "Codex waits for no reply to an offer");
    }

    #[test]
    fn a_recorded_question_keeps_its_choices_and_leaves_no_empty_row() {
        let e = recorded(include_str!("../../../fixtures/codex/question.jsonl"));
        let o = offers(&e);
        assert_eq!(o[0].2.input["questions"], json!([{"question": "Favourite colour?", "header": "", "multiSelect": false, "options": [{"label": "Red", "description": ""}, {"label": "Blue", "description": ""}]}]));
        assert_eq!(e.iter().filter(|e| matches!(e, Event::BlockStart { .. })).count(), 1, "the second message was empty");
    }

    #[test]
    fn a_recorded_compaction_reports_the_size_before_and_after() {
        let e = recorded(include_str!("../../../fixtures/codex/compact.jsonl"));
        assert!(e.contains(&Event::Status("compacting".into())));
        assert!(e.contains(&Event::CompactBoundary { trigger: "auto".into(), pre_tokens: 13_319 }));
        let sizes: Vec<(u64, u64, u64)> = e.iter().filter_map(|e| if let Event::Tokens { context, window, output } = e { Some((*context, *window, *output)) } else { None }).collect();
        assert_eq!(sizes, [(13_319, 258_400, 5), (16_107, 258_400, 0)]);
    }

    #[test]
    fn another_threads_traffic_is_ignored() {
        let mut t = Translator::new();
        let n = |t: &mut Translator, v: Value| t.feed(&v.to_string()).unwrap().unwrap().events.len();
        assert_eq!(n(&mut t, json!({"method": "thread/started", "params": {"thread": {"id": "sub", "parentThreadId": "main"}}})), 0);
        assert_eq!(t.thread_ready(&json!({"thread": {"id": "main", "cliVersion": "1"}, "model": "gpt-x", "cwd": "C:/p"})).unwrap().model, "gpt-x");
        assert_eq!(n(&mut t, json!({"method": "thread/started", "params": {"thread": {"id": "main", "cwd": "C:/p", "cliVersion": "1"}}})), 0, "already announced");
        assert_eq!(n(&mut t, json!({"method": "turn/started", "params": {"threadId": "sub", "turn": {"id": "x"}}})), 0);
        assert!(t.turn_id.is_none());
        assert_eq!(n(&mut t, json!({"method": "turn/started", "params": {"threadId": "main", "turn": {"id": "y"}}})), 1);
    }

    #[test]
    fn a_resumed_threads_first_turn_counts_only_itself() {
        let mut t = Translator::new();
        let mut feed = |v: Value| t.feed(&v.to_string()).unwrap().unwrap().events;
        feed(json!({"method": "turn/started", "params": {"turn": {"id": "t9"}}}));
        feed(json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {"total": {"inputTokens": 1000, "cachedInputTokens": 400, "outputTokens": 90}, "last": {"inputTokens": 100, "cachedInputTokens": 60, "outputTokens": 5}, "modelContextWindow": 1000}}}));
        let e = feed(json!({"method": "turn/completed", "params": {"turn": {"id": "t9", "status": "completed"}}}));
        assert_eq!(e[0].uuid.as_deref(), Some("t9"), "the id a fork goes back to");
        let Event::Result(r) = &e[0].event else { panic!("{e:?}") };
        assert_eq!((r.input_tokens, r.cache_read_tokens, r.output_tokens), (40, 60, 5));
    }

    #[test]
    fn a_checklist_update_is_a_todo_row_and_an_interrupted_turn_says_so() {
        let mut t = Translator::new();
        let e = t.feed(&json!({"method": "turn/plan/updated", "params": {"turnId": "t", "plan": [{"step": "Read", "status": "completed"}, {"step": "Write", "status": "inProgress"}]}}).to_string()).unwrap().unwrap().events;
        let input = e.iter().find_map(|p| if let Event::InputJsonDelta { partial, .. } = &p.event { serde_json::from_str::<Value>(partial).ok() } else { None }).unwrap();
        assert_eq!(input, json!({"todos": [{"content": "Read", "status": "completed"}, {"content": "Write", "status": "in_progress"}]}));
        let e = t.feed(r#"{"method":"turn/completed","params":{"turn":{"id":"t","status":"interrupted"}}}"#).unwrap().unwrap().events;
        assert!(matches!(&e[0].event, Event::User(u) if u.text == ["[Request interrupted by user]"]));
        assert!(matches!(&e[1].event, Event::Result(r) if r.subtype == "interrupted" && !r.is_error));
    }

    #[test]
    fn a_failed_turn_names_its_cause() {
        let mut t = Translator::new();
        let fail = |info: Value| json!({"method": "turn/completed", "params": {"turn": {"id": "t", "status": "failed", "error": {"message": "no", "codexErrorInfo": info}}}}).to_string();
        for (info, want) in [(json!("usageLimitExceeded"), "usageLimitExceeded"), (json!({"httpConnectionFailed": {"httpStatusCode": 500}}), "httpConnectionFailed")] {
            let e = t.feed(&fail(info)).unwrap().unwrap().events;
            assert!(matches!(&e[0].event, Event::Result(r) if r.is_error && r.error_detail.as_deref() == Some(want) && r.result.as_deref() == Some("no")));
        }
    }

    #[test]
    fn a_skill_is_called_the_way_codex_names_it() {
        let list = json!({"data": [{"cwd": "C:/p", "skills": [
            {"name": "pdf:pdf", "description": "long text", "interface": {"shortDescription": "Read PDFs"}, "path": "C:/s/SKILL.md", "enabled": true},
            {"name": "off", "path": "x", "enabled": false},
            {"name": "audit", "description": "Check it", "path": "C:/a/SKILL.md"}
        ]}]});
        let skills = parse_skills(&list);
        assert_eq!(skills.iter().map(|k| (k.name.as_str(), k.description.as_str())).collect::<Vec<_>>(), [("audit", "Check it"), ("pdf:pdf", "Read PDFs")]);
        let (k, text) = skill_call("/pdf:pdf read a.pdf\nand b", &skills).unwrap();
        assert_eq!((k.path.as_str(), text.as_str()), ("C:/s/SKILL.md", "$pdf:pdf read a.pdf\nand b"));
        assert_eq!(skill_call("$audit", &skills).unwrap().1, "$audit");
        assert!(skill_call("/pdf read", &skills).is_none() && skill_call("read /audit", &skills).is_none());
        let v: Value = serde_json::from_str(&out::turn_start_with(1, "t", &text, &out::TurnOptions { skill: Some(&k), ..Default::default() })).unwrap();
        assert_eq!(v["params"]["input"][0], json!({"type": "skill", "name": "pdf:pdf", "path": "C:/s/SKILL.md"}));
    }

    #[test]
    fn mcp_servers_are_listed_like_claudes() {
        let r = json!({"data": [{"name": "a", "authStatus": "unsupported", "toolsError": null, "pluginId": null}, {"name": "b", "authStatus": "notLoggedIn", "toolsError": null, "pluginId": "x"}, {"name": "c", "authStatus": "unknown", "toolsError": "no such file"}]});
        let l = crate::mcp_status_servers(&mcp_servers(&r)).unwrap();
        assert_eq!(l.iter().map(|m| (m.name.as_str(), m.status.as_str(), m.source.as_str())).collect::<Vec<_>>(), [("a", "connected", "user"), ("b", "needs-auth", "plugin"), ("c", "failed", "user")]);
    }

    #[test]
    fn a_message_search_keeps_the_snippet() {
        let r = json!({"data": [{"snippet": "the **word** here", "thread": {"id": "a", "preview": "first", "cwd": "C:/p", "updatedAt": 5}}, {"snippet": "x", "thread": {"id": "b", "parentThreadId": "a"}}]});
        let l = parse_search(&r);
        assert_eq!((l.len(), l[0].thread.id.as_str(), l[0].snippet.as_str()), (1, "a", "the **word** here"));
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
    fn account_read_says_who_or_nobody() {
        let a = account_info(&json!({"account": {"type": "chatgpt", "email": "<email>", "planType": "plus"}, "requiresOpenaiAuth": true}));
        assert_eq!(a, AccountInfo { signed_in: true, kind: Some("chatgpt".into()), email: Some("<email>".into()), plan: Some("plus".into()) });
        assert_eq!(account_info(&json!({"account": null, "requiresOpenaiAuth": true})), AccountInfo::default());
        assert_eq!(account_info(&json!({"account": {"type": "apiKey"}})).kind.as_deref(), Some("apiKey"));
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
        let images = [("image/png".into(), "QQ==".into())];
        let with = v(out::turn_start_with(7, "t", "hi", &out::TurnOptions { images: &images, policy: Some(("on-request", "workspace-write")), model: Some("gpt-x"), effort: Some("xhigh"), plan: Some((true, "gpt-x")), skill: None }));
        assert_eq!((&with["params"]["effort"], &with["params"]["model"]), (&json!("xhigh"), &json!("gpt-x")));
        assert_eq!(with["params"]["collaborationMode"], json!({"mode": "plan", "settings": {"model": "gpt-x", "reasoning_effort": "xhigh", "developer_instructions": null}}));
        assert_eq!(with["params"]["input"], json!([{"type": "image", "url": "data:image/png;base64,QQ=="}, {"type": "text", "text": "hi"}]));
        assert_eq!((&with["params"]["approvalPolicy"], &with["params"]["sandboxPolicy"]), (&json!("on-request"), &json!({"type": "workspaceWrite"})));
        assert_eq!(out::sandbox_policy("read-only"), json!({"type": "readOnly"}));
        assert_eq!(v(out::turn_start(6, "t", "hi")),json!({"id": 6, "method": "turn/start", "params": {"threadId": "t", "input": [{"type": "text", "text": "hi"}], "summary": "auto"}}));
        assert_eq!(out::initialized(), r#"{"method":"initialized"}"#);
        assert_eq!(v(out::response("abc", json!({"decision": "cancel"}))), json!({"id": "abc", "result": {"decision": "cancel"}}));
        assert_eq!(v(out::compact_start(8, "t"))["params"], json!({"threadId": "t"}));
        assert_eq!(v(out::review_start(8, "t", ""))["params"]["target"], json!({"type": "uncommittedChanges"}));
        assert_eq!(v(out::review_start(8, "t", "the parser"))["params"]["target"], json!({"type": "custom", "instructions": "the parser"}));
    }

    #[test]
    fn a_thread_opens_with_the_same_settings_new_resumed_or_copied() {
        let v = |s: String| serde_json::from_str::<Value>(&s).unwrap()["params"].clone();
        let o = out::ThreadOptions { approval_policy: "untrusted", sandbox: "read-only", instructions: Some("be thorough"), ..Default::default() };
        assert_eq!(v(out::thread_start(1, "C:/x", &o)), json!({"cwd": "C:/x", "approvalPolicy": "untrusted", "sandbox": "read-only", "developerInstructions": "be thorough"}));
        assert_eq!(v(out::thread_resume(2, "t", &o)), json!({"threadId": "t", "approvalPolicy": "untrusted", "sandbox": "read-only", "developerInstructions": "be thorough"}));
        let o = out::ThreadOptions { model: Some("gpt-x"), instructions: None, ..o };
        assert_eq!(v(out::thread_fork(3, "t", "turn", &o)), json!({"threadId": "t", "lastTurnId": "turn", "excludeTurns": true, "model": "gpt-x", "approvalPolicy": "untrusted", "sandbox": "read-only"}));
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
        ]}, {"id": "t2", "startedAt": 60, "completedAt": 65, "items": [
            {"type": "plan", "id": "p1", "text": "1. Do it"},
            {"type": "imageView", "id": "i1", "path": "C:\\a.png"},
            {"type": "agentMessage", "id": "m1", "text": "done"}
        ]}]}});
        let turns = thread_turns(&r);
        assert_eq!((turns[0].prompt(), turns[0].answer()), (Some("a"), None));
        assert_eq!((turns[1].id.as_str(), turns[1].prompt(), turns[1].answer()), ("t2", None, Some("done")));
        assert_eq!((turns[0].started, turns[1].started, turns[1].ended), (None, Some(60), Some(65)));
        assert!(matches!(&turns[1].entries[0], ThreadEntry::Tool { name, input, .. } if name == "ExitPlanMode" && input["plan"] == "1. Do it"));
        assert!(matches!(&turns[1].entries[1], ThreadEntry::Tool { name, result: Some(_), .. } if name == "Read"));
        let e = thread_entries(&r);
        assert_eq!(e.len(), 8, "the turns, one after another");
        assert_eq!(e[7], ThreadEntry::Assistant("done".into()));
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
        assert_eq!(v(out::thread_list_page(4, &["C:\\p", "C:\\p\\.claude\\worktrees\\w"], 20, None, None))["params"]["cwd"], json!(["C:\\p", "C:\\p\\.claude\\worktrees\\w"]));
        assert_eq!(v(out::thread_list_page(5, &[], 10, Some("n"), Some("fix")))["params"], json!({"limit": 10, "cursor": "n", "searchTerm": "fix"}));
        assert_eq!(v(out::thread_list_page(6, &[], 10, None, Some("")))["params"], json!({"limit": 10}));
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

    #[test]
    fn a_saved_message_keeps_the_images_attached_to_it() {
        let image = json!({"type": "image", "url": "data:image/png;base64,Zm9v"});
        let result = json!({"thread": {"turns": [{"items": [
            {"type": "userMessage", "content": [image, {"type": "text", "text": "look"}]},
            {"type": "userMessage", "content": [image]},
        ]}]}});
        let e = thread_entries(&result);
        assert!(matches!(&e[..], [ThreadEntry::User(a), ThreadEntry::Pictures(p), ThreadEntry::User(b), ThreadEntry::Pictures(q)] if a == "look" && b.is_empty() && p.len() == 1 && &*q[0].data == b"foo"), "{e:?}");
    }
}
