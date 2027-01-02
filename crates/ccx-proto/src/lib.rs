//! Types and parser for the `claude` stream-json protocol (see docs/findings/cli-protocol.md).
//!
//! Pure: no I/O, no UI. Every line the CLI writes goes through [`parse_line`]; every line we write is built by
//! the functions in [`out`].

use serde_json::Value;

pub mod codex;
pub mod out;
pub mod peer;

/// One parsed stdout line.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// `Some` for events that belong to a sub-agent (Task tool). The UI ignores those in M2.
    pub parent_tool_use_id: Option<String>,
    /// Top-level `uuid` of `assistant` / `user` / `result` lines. The `assistant` one is what `--resume-session-at` takes.
    pub uuid: Option<String>,
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Init(InitInfo),
    Status(String),
    PostTurnSummary { category: String, detail: String },
    /// `system/compact_boundary`: the conversation was compacted (`auto` when the context filled, `manual` for /compact);
    /// `pre_tokens` is the context size before.
    CompactBoundary { trigger: String, pre_tokens: u64 },
    TaskSummary(String),
    /// `system/background_tasks_changed`: the full list of background tasks still running (Bash with
    /// `run_in_background`, background agents). Sent on every change, including after the turn ended; empty when none.
    BackgroundTasks(Vec<BackgroundTask>),
    /// `system/bridge_state`: Remote Control connection state (`connecting`, `connected`, `reconnecting`, `failed`,
    /// `disconnected`, ...) with an optional human-readable detail.
    BridgeState { state: String, detail: Option<String> },
    /// `system/bridge_status`: Remote Control is active; `url` opens the session on claude.ai or the phone app.
    BridgeStatus { url: String },
    /// Raw SSE `message_start`.
    MessageStart { message_id: String, model: String, context_tokens: u64 },
    BlockStart { index: usize, block: BlockStart },
    TextDelta { index: usize, text: String },
    ThinkingDelta { index: usize, text: String },
    InputJsonDelta { index: usize, partial: String },
    BlockStop { index: usize },
    /// `output_tokens` is the message's running total (0 when the line carries no usage).
    MessageDelta { stop_reason: Option<String>, output_tokens: u64 },
    MessageStop,
    /// Codex: what the model call that just ended used. `context` is the prompt size (after a compaction, the size of
    /// what is left), `window` the model's limit, `output` this call's reply.
    Tokens { context: u64, window: u64, output: u64 },
    /// Codex: the models the login can use (`model/list`).
    Models(Vec<codex::CodexModel>),
    /// The complete assistant message. Duplicates the stream, kept so a resumed or non-streaming run still works.
    Assistant(AssistantMessage),
    /// A `user` line: tool results (and the "[Request interrupted by user]" echo).
    User(UserMessage),
    /// A "user" line the CLI wrote for another session: its message, or a report about it. Only on stdout with
    /// `--replay-user-messages`.
    Peer(peer::Inbound),
    /// `system/peer_message_hold`: a message from another session was parked, released or dropped.
    PeerHold(peer::PeerHold),
    /// `command_lifecycle` `started`: the CLI took a queued message into a turn. One the host did not send itself (from
    /// another session, or Remote Control) starts a turn this way.
    CommandStarted,
    RateLimit(RateLimit),
    Result(TurnResult),
    ControlRequest(ControlRequest),
    ControlResponse { request_id: String, success: bool, response: Value },
    /// Valid JSON of a type we do not model (`commands_changed`, `thinking_tokens`, ...).
    Other { kind: String },
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct InitInfo {
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    pub permission_mode: String,
    pub version: String,
    /// Tool names offered to the model (built-in and MCP).
    pub tools: Vec<String>,
    pub mcp_servers: Vec<NamedItem>,
    pub plugins: Vec<NamedItem>,
    pub skills: Vec<String>,
    pub agents: Vec<String>,
    pub slash_commands: Vec<String>,
    pub output_style: String,
    /// Where the API key comes from (`none` = signed in with an account).
    pub api_key_source: String,
    /// Claude Code's own telemetry switches, as reported (`None` when the CLI did not say).
    pub analytics_disabled: Option<bool>,
    pub product_feedback_disabled: Option<bool>,
}

/// An MCP server (`status`, `source`) or a plugin (`source`; `status` empty) listed by `system/init`.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct NamedItem {
    pub name: String,
    pub status: String,
    pub source: String,
}

/// One running background task, as listed by `background_tasks_changed`.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct BackgroundTask {
    pub task_id: String,
    /// `local_bash`, `local_agent`, ...
    pub task_type: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BlockStart {
    Text,
    Thinking,
    ToolUse { id: String, name: String },
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssistantMessage {
    pub id: String,
    pub model: String,
    pub content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContentBlock {
    Text(String),
    Thinking(String),
    ToolUse { id: String, name: String, input: Value },
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct UserMessage {
    pub text: Vec<String>,
    pub tool_results: Vec<ToolResult>,
    /// Text of a replayed message (`isReplay`) other than the interrupt marker. For a turn the host did not start it
    /// is the prompt that began it (typed in Remote Control); for one the host started it is the host's own words.
    pub echo: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub is_error: bool,
    /// Text content, flattened. Capped by the parser (see [`MAX_RESULT_TEXT`]).
    pub text: String,
    /// Image blocks in the result (Read on a PNG, screenshots from MCP tools), decoded. Capped by the parser (see
    /// [`MAX_RESULT_IMAGES`], [`MAX_IMAGE_BYTES`]).
    pub images: Vec<ResultImage>,
}

/// One decoded image from a tool result. Shared, so cloning a parsed line never copies the bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultImage {
    /// `image/png`, `image/jpeg`, `image/gif` or `image/webp`.
    pub media_type: String,
    pub data: std::sync::Arc<[u8]>,
}

/// At most this many images are kept per tool result.
pub const MAX_RESULT_IMAGES: usize = 4;
/// Decoded images above this size are dropped (the text still says `[image]`).
pub const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;

/// Tool results can be megabytes (file reads). The transcript keeps a bounded copy.
pub const MAX_RESULT_TEXT: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct RateLimit {
    pub status: String,
    /// The window this event is about (`five_hour`, `seven_day`, ...): the one nearest its limit, not every window.
    pub kind: String,
    /// 0.0-1.0.
    pub utilization: Option<f64>,
    pub resets_at: Option<u64>,
    /// Every window the CLI reported (`rate_limit_info.unifiedWindows`, CLI 2.1.3xx). The top-level fields above only
    /// cover one window, so the 5-hour figure is often only here. Falls back to the top-level window when absent.
    pub windows: Vec<RateLimit>,
    /// `rateLimitGraceActive`: a limit is reached and the CLI is letting Claude wrap up past it. Absent means no.
    #[serde(default)]
    pub grace: bool,
    /// `overageStatus` (`allowed`, `allowed_warning`, `rejected`): whether usage credits can take over. Empty if unsaid.
    #[serde(default)]
    pub overage_status: String,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct TurnResult {
    /// `success` or `error_during_execution`, ...
    pub subtype: String,
    pub is_error: bool,
    pub session_id: String,
    pub total_cost_usd: f64,
    pub duration_ms: u64,
    pub num_turns: u64,
    pub result: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Largest `modelUsage.*.contextWindow` the CLI reported (0 when absent). The real window: 1M for many models.
    pub context_window: u64,
    /// `usage.cache_creation_input_tokens` / `cache_read_input_tokens` of this turn (the token ledger).
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    /// Time spent in API calls this turn (tool time excluded), the denominator for tokens per second.
    pub api_ms: u64,
    /// `fast_mode_state` of the result line (`on`, `off`, `cooldown`); `None` when the CLI did not say.
    pub fast_mode_state: Option<String>,
    /// Why fast mode cannot serve (`extra_usage_disabled`, ...); absent when nothing blocks it.
    pub fast_mode_disabled_reason: Option<String>,
    /// What the CLI says went wrong (`terminal_reason`, `api_error_status`, ...), as `key=value` pairs.
    pub error_detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ControlRequest {
    pub request_id: String,
    pub kind: ControlKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ControlKind {
    CanUseTool(ToolPermissionRequest),
    Other(String),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolPermissionRequest {
    pub tool_name: String,
    pub tool_use_id: String,
    pub input: Value,
    pub description: Option<String>,
    /// Why the CLI is asking (e.g. a safety-check message). Shown on the card.
    pub decision_reason: Option<String>,
    /// Raw suggestions, forwarded untouched when the user picks "allow for session" (M3).
    pub permission_suggestions: Vec<Value>,
}

#[derive(Debug)]
pub enum ParseError {
    Json(serde_json::Error),
    NotAnObject,
    MissingType,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::Json(e) => write!(f, "invalid JSON: {e}"),
            ParseError::NotAnObject => f.write_str("line is not a JSON object"),
            ParseError::MissingType => f.write_str("object has no \"type\""),
        }
    }
}
impl std::error::Error for ParseError {}

/// Kinds of [`Event::Other`] that have been looked at and need nothing from ccx. Anything else that turns up is
/// something the agent says that ccx does not read, which the self-audit reports.
const IGNORED: &[&str] = &[
    // Claude's stream-json.
    "command_lifecycle",
    "delta/signature_delta",
    "keep_alive",
    "stream/ping",
    "system/commands_changed",
    "system/informational",
    "system/permission_denied",
    "system/session_title_changed",
    "system/task_notification",
    "system/task_started",
    "system/task_updated",
    "system/thinking_tokens",
    // `codex app-server` notifications.
    "account/updated",
    "deprecationNotice",
    "item/commandExecution/outputDelta",
    "mcpServer/startupStatus/updated",
    "remoteControl/status/changed",
    "serverRequest/resolved",
    "skills/changed",
    "thread/goal/cleared",
    "thread/status/changed",
];

/// Whether ccx leaves this kind of [`Event::Other`] alone on purpose.
pub fn ignored_on_purpose(kind: &str) -> bool {
    IGNORED.contains(&kind)
}

/// Parse one stdout line. `Ok(None)` for blank lines. A UTF-8 BOM is tolerated (a fixture has one).
pub fn parse_line(line: &str) -> Result<Option<Parsed>, ParseError> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return Ok(None);
    }
    // `commands_changed` is ~32 KB and useless to the UI: skip the full parse.
    // Compared as bytes: offset 80 may fall inside a character.
    const SKIP: &[u8] = b"\"subtype\":\"commands_changed\"";
    if line.len() > 4096 && line.as_bytes()[..80].windows(SKIP.len()).any(|w| w == SKIP) {
        return Ok(Some(Parsed { parent_tool_use_id: None, uuid: None, event: Event::Other { kind: "system/commands_changed".into() } }));
    }
    let v: Value = serde_json::from_str(line).map_err(ParseError::Json)?;
    let obj = v.as_object().ok_or(ParseError::NotAnObject)?;
    let ty = obj.get("type").and_then(Value::as_str).ok_or(ParseError::MissingType)?;
    let parent = obj.get("parent_tool_use_id").and_then(Value::as_str).map(str::to_owned);
    let event = match ty {
        "system" => parse_system(obj),
        "stream_event" => parse_stream_event(obj.get("event").unwrap_or(&Value::Null)),
        "assistant" => parse_assistant(&v["message"]),
        "user" => {
            let flag = |k: &str| v[k].as_bool().unwrap_or(false);
            match peer::inbound(&v["origin"], &v["message"]["content"], flag("isSynthetic") || flag("isMeta")) {
                Some(p) => Event::Peer(p),
                None => {
                    let mut e = parse_user(&v["message"], flag("isReplay"));
                    // Only a person's words are a prompt; a finished background task also reaches stdout this way.
                    let kind = v["origin"]["kind"].as_str().unwrap_or("human");
                    if let Event::User(u) = &mut e {
                        if matches!(kind, "task-notification" | "coordinator" | "system" | "scheduled" | "peer") || u.echo.iter().any(|t| t.trim_start().starts_with("<task-notification")) {
                            u.echo.clear();
                        }
                    }
                    e
                }
            }
        }
        "command_lifecycle" if v["state"] == "started" => Event::CommandStarted,
        "rate_limit_event" => {
            let i = &v["rate_limit_info"];
            let one = |kind: String, w: &Value| RateLimit { status: s(&w["status"]), kind, utilization: w["utilization"].as_f64(), resets_at: w["resetsAt"].as_u64(), ..Default::default() };
            let mut r = one(s(&i["rateLimitType"]), i);
            r.grace = i["rateLimitGraceActive"].as_bool().unwrap_or(false);
            r.overage_status = s(&i["overageStatus"]);
            r.windows = match i["unifiedWindows"].as_object() {
                Some(m) if !m.is_empty() => m.iter().map(|(k, w)| one(k.clone(), w)).collect(),
                _ if !r.kind.is_empty() => vec![RateLimit { windows: vec![], ..r.clone() }],
                _ => vec![],
            };
            Event::RateLimit(r)
        }
        "result" => Event::Result(TurnResult {
            subtype: s(&v["subtype"]),
            is_error: v["is_error"].as_bool().unwrap_or(false) && !ended_normally(&v),
            session_id: s(&v["session_id"]),
            total_cost_usd: v["total_cost_usd"].as_f64().unwrap_or(0.0),
            duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
            num_turns: v["num_turns"].as_u64().unwrap_or(0),
            result: v["result"].as_str().map(str::to_owned),
            input_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
            output_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
            context_window: v["modelUsage"].as_object().map_or(0, |m| m.values().filter_map(|u| u["contextWindow"].as_u64()).max().unwrap_or(0)),
            cache_write_tokens: v["usage"]["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            cache_read_tokens: v["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0),
            api_ms: v["duration_api_ms"].as_u64().unwrap_or(0),
            fast_mode_state: v["fast_mode_state"].as_str().map(str::to_owned),
            fast_mode_disabled_reason: v["fast_mode_disabled_reason"].as_str().map(str::to_owned),
            error_detail: error_detail(&v),
        }),
        "control_request" => parse_control_request(&v),
        "control_response" => {
            let r = &v["response"];
            let success = r["subtype"].as_str() == Some("success");
            Event::ControlResponse {
                request_id: s(&r["request_id"]),
                success,
                // An error reply carries no `response`, only `error`: keep the message so callers can show it.
                response: if success { r["response"].clone() } else { serde_json::json!({ "error": r["error"].clone() }) },
            }
        }
        other => Event::Other { kind: other.to_owned() },
    };
    let uuid = obj.get("uuid").and_then(Value::as_str).map(str::to_owned);
    Ok(Some(Parsed { parent_tool_use_id: parent, uuid, event }))
}

/// Prompt size of one API call: fresh input plus cache reads and writes (what fills the context window).
fn context_tokens(u: &Value) -> u64 {
    ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter().map(|k| u[*k].as_u64().unwrap_or(0)).fold(0, u64::saturating_add)
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn strs(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn items(v: Option<&Value>) -> Vec<NamedItem> {
    v.and_then(Value::as_array).map(|a| a.iter().filter(|i| i["name"].is_string()).map(|i| NamedItem { name: s(&i["name"]), status: s(&i["status"]), source: s(&i["source"]) }).collect()).unwrap_or_default()
}

/// The servers in the answer to `mcp_status`, `None` for any other response. Only name, status and source are kept:
/// the answer also holds each server's config, which can carry secrets.
pub fn mcp_status_servers(response: &Value) -> Option<Vec<NamedItem>> {
    response.get("mcpServers").filter(|v| v.is_array()).map(|v| items(Some(v)))
}

fn parse_system(o: &serde_json::Map<String, Value>) -> Event {
    let sub = o.get("subtype").and_then(Value::as_str).unwrap_or("");
    let g = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    match sub {
        "init" => Event::Init(InitInfo {
            session_id: g("session_id"),
            cwd: g("cwd"),
            model: g("model"),
            permission_mode: g("permissionMode"),
            version: g("claude_code_version"),
            tools: strs(o.get("tools")),
            mcp_servers: items(o.get("mcp_servers")),
            plugins: items(o.get("plugins")),
            skills: strs(o.get("skills")),
            agents: strs(o.get("agents")),
            slash_commands: strs(o.get("slash_commands")),
            output_style: g("output_style"),
            api_key_source: g("apiKeySource"),
            analytics_disabled: o.get("analytics_disabled").and_then(Value::as_bool),
            product_feedback_disabled: o.get("product_feedback_disabled").and_then(Value::as_bool),
        }),
        "status" => Event::Status(g("status")),
        "post_turn_summary" => Event::PostTurnSummary { category: g("status_category"), detail: g("status_detail") },
        "compact_boundary" => {
            let m = o.get("compact_metadata");
            Event::CompactBoundary {
                trigger: m.and_then(|m| m["trigger"].as_str()).unwrap_or("auto").to_owned(),
                pre_tokens: m.and_then(|m| m["pre_tokens"].as_u64()).unwrap_or(0),
            }
        }
        "task_summary" => Event::TaskSummary(g("detail")),
        "background_tasks_changed" => Event::BackgroundTasks(
            o.get("tasks")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|t| BackgroundTask { task_id: s(&t["task_id"]), task_type: s(&t["task_type"]), description: s(&t["description"]) }).collect())
                .unwrap_or_default(),
        ),
        "bridge_state" => Event::BridgeState { state: g("state"), detail: o.get("detail").and_then(Value::as_str).filter(|d| !d.is_empty()).map(str::to_owned) },
        "bridge_status" => Event::BridgeStatus { url: g("url") },
        "peer_message_hold" => peer::hold(&Value::Object(o.clone())).map_or_else(|| Event::Other { kind: "system/peer_message_hold".into() }, Event::PeerHold),
        other => Event::Other { kind: format!("system/{other}") },
    }
}

fn parse_stream_event(e: &Value) -> Event {
    let index = e["index"].as_u64().unwrap_or(0) as usize;
    match e["type"].as_str().unwrap_or("") {
        "message_start" => Event::MessageStart { message_id: s(&e["message"]["id"]), model: s(&e["message"]["model"]), context_tokens: context_tokens(&e["message"]["usage"]) },
        "content_block_start" => {
            let b = &e["content_block"];
            let block = match b["type"].as_str().unwrap_or("") {
                "text" => BlockStart::Text,
                "thinking" | "redacted_thinking" => BlockStart::Thinking,
                "tool_use" | "server_tool_use" | "mcp_tool_use" => BlockStart::ToolUse { id: s(&b["id"]), name: s(&b["name"]) },
                other => BlockStart::Other(other.to_owned()),
            };
            Event::BlockStart { index, block }
        }
        "content_block_delta" => {
            let d = &e["delta"];
            match d["type"].as_str().unwrap_or("") {
                "text_delta" => Event::TextDelta { index, text: s(&d["text"]) },
                "thinking_delta" => Event::ThinkingDelta { index, text: s(&d["thinking"]) },
                "input_json_delta" => Event::InputJsonDelta { index, partial: s(&d["partial_json"]) },
                other => Event::Other { kind: format!("delta/{other}") },
            }
        }
        "content_block_stop" => Event::BlockStop { index },
        "message_delta" => Event::MessageDelta { stop_reason: e["delta"]["stop_reason"].as_str().map(str::to_owned), output_tokens: e["usage"]["output_tokens"].as_u64().unwrap_or(0) },
        "message_stop" => Event::MessageStop,
        other => Event::Other { kind: format!("stream/{other}") },
    }
}

fn parse_assistant(m: &Value) -> Event {
    let content = m["content"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|b| match b["type"].as_str().unwrap_or("") {
                    "text" => ContentBlock::Text(s(&b["text"])),
                    "thinking" => ContentBlock::Thinking(s(&b["thinking"])),
                    "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                        ContentBlock::ToolUse { id: s(&b["id"]), name: s(&b["name"]), input: b["input"].clone() }
                    }
                    other => ContentBlock::Other(other.to_owned()),
                })
                .collect()
        })
        .unwrap_or_default();
    Event::Assistant(AssistantMessage { id: s(&m["id"]), model: s(&m["model"]), content })
}

/// `replay` is the CLI echoing a message back (`--replay-user-messages`): our own words are already on screen, so of
/// its text only the interrupt marker counts.
fn parse_user(m: &Value, replay: bool) -> Event {
    let mut u = UserMessage::default();
    match &m["content"] {
        Value::String(t) => u.text.push(t.clone()),
        Value::Array(items) => {
            for b in items {
                match b["type"].as_str().unwrap_or("") {
                    "text" => u.text.push(s(&b["text"])),
                    "tool_result" => u.tool_results.push(ToolResult {
                        tool_use_id: s(&b["tool_use_id"]),
                        is_error: b["is_error"].as_bool().unwrap_or(false),
                        text: flatten_result_content(&b["content"]),
                        images: image_blocks(&b["content"], MAX_RESULT_IMAGES),
                    }),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if replay {
        let (marker, echo) = std::mem::take(&mut u.text).into_iter().partition(|t| t.starts_with("[Request interrupted by user"));
        u.text = marker;
        u.echo = echo;
    }
    Event::User(u)
}

/// The first `max` `{"type":"image","source":{"type":"base64","media_type":…,"data":…}}` blocks of a tool result's or
/// a message's content, decoded.
pub fn image_blocks(c: &Value, max: usize) -> Vec<ResultImage> {
    let Value::Array(items) = c else { return Vec::new() };
    items
        .iter()
        .filter(|b| b["type"] == "image" && b["source"]["type"] == "base64")
        .filter_map(|b| image(b["source"]["media_type"].as_str()?, b["source"]["data"].as_str()?))
        .take(max)
        .collect()
}

/// One base64 image; `None` for a type that cannot be drawn, broken data or one over [`MAX_IMAGE_BYTES`].
fn image(media_type: &str, data: &str) -> Option<ResultImage> {
    // Base64 is 4/3 of the raw size: skip oversized images before decoding them.
    if !matches!(media_type, "image/png" | "image/jpeg" | "image/gif" | "image/webp") || data.len() / 4 * 3 > MAX_IMAGE_BYTES {
        return None;
    }
    Some(ResultImage { media_type: media_type.to_owned(), data: base64_decode(data)?.into() })
}

/// The image in a `data:<type>;base64,<data>` URL, which is how Codex keeps what was attached to a message.
fn data_url_image(url: &str) -> Option<ResultImage> {
    let (media_type, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    image(media_type, data)
}

fn flatten_result_content(c: &Value) -> String {
    let mut out = match c {
        Value::String(t) => t.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|b| match b["type"].as_str() {
                Some("text") => b["text"].as_str().map(str::to_owned),
                Some("image") => Some("[image]".to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    if out.len() > MAX_RESULT_TEXT {
        let mut cut = MAX_RESULT_TEXT;
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str("\n… (truncated)");
    }
    out
}

/// The turn ran to its end: the CLI (seen from 2.1.356) sets `is_error` on some such turns, whose reply is complete and
/// whose `terminal_reason` is `completed`, with no API error named. Nothing failed in them.
fn ended_normally(result: &Value) -> bool {
    result["subtype"] == "success" && result["terminal_reason"] == "completed" && ["api_error_status", "api_error_type", "api_error_code"].iter().all(|k| result[*k].is_null())
}

fn error_detail(result: &Value) -> Option<String> {
    let parts: Vec<String> = ["terminal_reason", "api_error_status", "api_error_type", "api_error_code"]
        .iter()
        .filter_map(|&k| match &result[k] {
            Value::String(t) => Some(format!("{k}={t}")),
            Value::Number(n) => Some(format!("{k}={n}")),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn parse_control_request(v: &Value) -> Event {
    let r = &v["request"];
    let kind = match r["subtype"].as_str().unwrap_or("") {
        "can_use_tool" => ControlKind::CanUseTool(ToolPermissionRequest {
            tool_name: s(&r["tool_name"]),
            tool_use_id: s(&r["tool_use_id"]),
            input: r["input"].clone(),
            description: r["description"].as_str().map(str::to_owned),
            decision_reason: r["decision_reason"].as_str().map(str::to_owned),
            permission_suggestions: r["permission_suggestions"].as_array().cloned().unwrap_or_default(),
        }),
        other => ControlKind::Other(other.to_owned()),
    };
    Event::ControlRequest(ControlRequest { request_id: s(&v["request_id"]), kind })
}

/// Standard base64 (with padding) for image attachments. Small and dependency-free.
pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Standard base64 decode. Whitespace is skipped, padding is optional; `None` on any other invalid character, data after
/// the padding, or a cut-off last group.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut chars = text.bytes();
    for c in chars.by_ref() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    // A lone sixth of a byte cannot encode anything.
    (bits < 6 && chars.all(|c| c == b'=' || c.is_ascii_whitespace())).then_some(out)
}

#[cfg(test)]
mod b64_tests {
    use super::{base64_decode, base64_encode};

    #[test]
    fn decode_round_trips_and_rejects_junk() {
        for i in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            assert_eq!(base64_decode(&base64_encode(i.as_bytes())).unwrap(), i.as_bytes());
        }
        assert_eq!(base64_decode("Zm9v\nYmFy").unwrap(), b"foobar");
        assert_eq!(base64_decode("Zm9vYg").unwrap(), b"foob");
        assert!(base64_decode("Zm9v*").is_none());
    }

    #[test]
    fn tool_result_images_are_decoded() {
        let line = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"read"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}}]}]}}"#;
        let crate::Event::User(u) = crate::parse_line(line).unwrap().unwrap().event else { panic!() };
        let tr = &u.tool_results[0];
        assert_eq!(tr.text, "read\n[image]");
        assert_eq!(tr.images.len(), 1);
        assert_eq!(tr.images[0].media_type, "image/png");
        assert_eq!(&*tr.images[0].data, &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    }

    #[test]
    fn rfc4648_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64_encode(i.as_bytes()), o);
        }
    }
}

#[cfg(test)]
mod uuid_tests {
    use super::*;

    #[test]
    fn assistant_and_result_lines_keep_their_uuid() {
        let a = parse_line(r#"{"type":"assistant","uuid":"u-1","message":{"id":"m","model":"x","role":"assistant","content":[{"type":"text","text":"hi"}]},"parent_tool_use_id":null}"#).unwrap().unwrap();
        assert_eq!(a.uuid.as_deref(), Some("u-1"));
        let s = parse_line(r#"{"type":"rate_limit_event"}"#).unwrap().unwrap();
        assert_eq!(s.uuid, None);
        assert!(matches!(s.event, Event::RateLimit(ref r) if r.windows.is_empty()));
    }

    #[test]
    fn rate_limit_reads_every_window() {
        let line = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":20,"rateLimitType":"seven_day","utilization":0.95,"unifiedWindows":{"five_hour":{"utilization":0.12,"resetsAt":10,"status":"allowed"},"seven_day":{"utilization":0.95,"resetsAt":20,"status":"allowed_warning"}}}}"#;
        let Event::RateLimit(r) = parse_line(line).unwrap().unwrap().event else { panic!() };
        assert_eq!(r.kind, "seven_day");
        let five = r.windows.iter().find(|w| w.kind == "five_hour").unwrap();
        assert_eq!((five.utilization, five.resets_at, five.status.as_str()), (Some(0.12), Some(10), "allowed"));
        // Older CLIs: only the top-level window.
        let old = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.3,"resetsAt":5}}"#;
        let Event::RateLimit(r) = parse_line(old).unwrap().unwrap().event else { panic!() };
        assert_eq!(r.windows.len(), 1);
        assert_eq!((r.windows[0].kind.as_str(), r.windows[0].utilization), ("five_hour", Some(0.3)));
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn message_start_reports_prompt_size() {
        let l = r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m","model":"x","usage":{"input_tokens":3,"cache_creation_input_tokens":1200,"cache_read_input_tokens":41800}}}}"#;
        match parse_line(l).unwrap().unwrap().event {
            Event::MessageStart { context_tokens, .. } => assert_eq!(context_tokens, 43_003),
            e => panic!("{e:?}"),
        }
    }
}

#[cfg(test)]
mod ledger_tests {
    use super::*;

    #[test]
    fn result_reports_cache_tokens() {
        let l = r#"{"type":"result","subtype":"success","total_cost_usd":0.0045,"usage":{"input_tokens":4,"cache_creation_input_tokens":419,"cache_read_input_tokens":33042,"output_tokens":37}}"#;
        let Event::Result(r) = parse_line(l).unwrap().unwrap().event else { panic!() };
        assert_eq!((r.input_tokens, r.cache_write_tokens, r.cache_read_tokens, r.output_tokens), (4, 419, 33_042, 37));
    }

    #[test]
    fn a_turn_that_completed_is_not_an_error_whatever_the_flag_says() {
        let failed = |rest: &str| {
            let Event::Result(r) = parse_line(&format!(r#"{{"type":"result","is_error":true,"result":"Done.",{rest}}}"#)).unwrap().unwrap().event else { panic!() };
            r.is_error
        };
        assert!(!failed(r#""subtype":"success","terminal_reason":"completed""#));
        assert!(!failed(r#""subtype":"success","terminal_reason":"completed","api_error_status":null"#));
        assert!(failed(r#""subtype":"success","terminal_reason":"completed","api_error_status":529"#));
        assert!(failed(r#""subtype":"success","terminal_reason":"api_error""#));
        assert!(failed(r#""subtype":"error_during_execution","terminal_reason":"aborted_tools""#));
        assert!(failed(r#""subtype":"success""#), "an older CLI gives no reason: the flag is all there is");
    }
}
