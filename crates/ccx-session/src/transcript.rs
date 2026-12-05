//! Pure reducer: [`SessionEvent`]s in, transcript rows out. No threads, no UI types.
//!
//! One row per user message, per assistant text/thinking block, per tool call, per notice. The UI keeps a virtualized
//! list in step with it using the [`Splice`] returned by [`Transcript::end_frame`]: at most one `splice` per frame,
//! because only the tail (or a tool row a late result lands on) can change.

use crate::session::SessionEvent;
use ccx_md::{Highlighter, IncrementalMd};
use ccx_proto::{BackgroundTask, BlockStart, ContentBlock, ControlKind, Event, InitInfo, RateLimit, ResultImage, TurnResult};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    /// Input still streaming or the tool is executing.
    Running,
    AwaitingPermission,
    Done,
    Error,
    /// The turn ended (interrupt) before a result arrived.
    Aborted,
}

pub struct ToolItem {
    pub id: String,
    pub name: String,
    input_buf: String,
    pub input: Option<Value>,
    pub summary: String,
    pub status: ToolStatus,
    pub result: Option<String>,
    /// Images the tool returned (Read on an image file, screenshots), shown under the row like the official app does.
    pub images: Vec<ResultImage>,
    /// Card body open. Collapsed by default; toggled with [`Transcript::toggle_tool`].
    pub expanded: bool,
    /// Started by a sub-agent (Task tool), shown indented.
    pub nested: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Info(String),
    Error(String),
}

pub enum Item {
    User { text: String },
    Text { md: IncrementalMd, streaming: bool, nested: bool },
    Thinking { text: String },
    Tool(ToolItem),
    Notice(Notice),
    /// The "Edited N files" card for the checkpoint with this anchor; its data lives with the app.
    Edited { anchor: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingPermission {
    pub request_id: String,
    pub tool_use_id: String,
    pub tool_name: String,
    pub input: Value,
    pub description: Option<String>,
    /// Why the CLI is asking (safety checks etc.).
    pub decision_reason: Option<String>,
    /// The CLI's own suggestions for "allow for this session", minus any we refuse to forward (see [`usable_suggestions`]).
    pub suggestions: Vec<Value>,
}

/// "These old rows were replaced by `new_count` rows" for `ListState::splice`.
#[derive(Debug, Clone, PartialEq)]
pub struct Splice {
    pub old: Range<usize>,
    pub new_count: usize,
}

#[derive(Clone, Copy)]
enum BlockRef {
    Text(usize),
    Thinking(usize),
    Tool(usize),
    Ignore,
}

pub struct Transcript {
    pub items: Vec<Item>,
    /// When each row in `items` was created (same indices).
    pub times: Vec<SystemTime>,
    pub init: Option<InitInfo>,
    pub permissions: Vec<PendingPermission>,
    pub rate_limits: HashMap<String, RateLimit>,
    pub last_result: Option<TurnResult>,
    /// When `last_result` arrived (for "the prompt cache has gone cold" guidance).
    pub last_result_at: Option<std::time::Instant>,
    /// The last turn failed on a plan usage limit (see [`LimitHit`]); cleared when the next turn is sent.
    pub limit_hit: Option<LimitHit>,
    /// A window the CLI reported as `rejected` during the current turn.
    rejected: Option<RateLimit>,
    /// Prompt tokens of the latest API call (how full the context window is); 0 until the first reply starts.
    pub context_tokens: u64,
    /// Context window size from the last `result` (`modelUsage.contextWindow`); 0 until the first turn ends.
    pub context_window: u64,
    pub status: String,
    /// Background tasks the CLI reports as still running (latest `background_tasks_changed`). They outlive the turn,
    /// so this is the one piece of live state that stays after `result`; cleared when the process ends.
    pub background: Vec<BackgroundTask>,
    /// Output file of each background task this session started (task id -> path), from the Bash tool result
    /// "Command running in background with ID: <id>. Output is being written to: <path>". Kept after the task ends so
    /// its output can still be viewed.
    pub task_outputs: HashMap<String, String>,
    pub stderr_tail: Vec<String>,
    pub commands: Vec<String>,
    /// The name the CLI generated for this session (answer to `generate_session_title`).
    pub ai_title: Option<String>,
    /// A title was already asked for in this transcript (at most once).
    pub title_requested: bool,
    /// Number of unparsable stdout lines (diagnostics).
    pub bad_lines: usize,
    /// Remote Control (continue this session from claude.ai or the phone app).
    pub remote: RemoteControl,
    highlighter: Option<Highlighter>,
    blocks: HashMap<usize, BlockRef>,
    streamed: HashSet<String>,
    tools: HashMap<String, usize>,
    frame_start: usize,
    dirty_from: Option<usize>,
}

/// Remote Control state of one session. `wanted` is the user's choice and outlives the process: a respawned process
/// (account switch, model change, idle exit) is asked to turn it back on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteControl {
    pub wanted: bool,
    /// Request id of the `remote_control` request awaiting its answer.
    pub pending: Option<String>,
    /// Last `bridge_state` (`connecting`, `connected`, `reconnecting`, `failed`, ...); empty while off.
    pub state: String,
    /// Where to continue the session (claude.ai / phone app).
    pub url: Option<String>,
    pub error: Option<String>,
}

impl RemoteControl {
    /// The request was sent to a live process.
    pub fn requested(&mut self, id: String, enabled: bool) {
        self.wanted = enabled;
        self.pending = Some(id);
        self.error = None;
        if enabled {
            if self.state.is_empty() {
                self.state = "connecting".into();
            }
        } else {
            self.state.clear();
            self.url = None;
        }
    }

    fn answered(&mut self, success: bool, response: &Value) {
        self.pending = None;
        if !success {
            let msg = response["error"].as_str().filter(|e| !e.is_empty()).unwrap_or("Remote Control request failed.");
            ccx_log::warn!("remote control failed: {}", ccx_log::clip(msg, 300));
            self.error = Some(msg.to_owned());
            self.wanted = false;
            self.state.clear();
            self.url = None;
            return;
        }
        if !self.wanted {
            return;
        }
        if let Some(u) = response["session_url"].as_str().filter(|u| !u.is_empty()) {
            self.url = Some(u.to_owned());
        }
        if self.state.is_empty() || self.state == "connecting" {
            self.state = if self.url.is_some() { "connected".into() } else { "connecting".into() };
        }
        ccx_log::info!("remote control on url={:?}", self.url);
    }

    fn bridge_state(&mut self, state: &str, detail: Option<&str>) {
        ccx_log::info!("remote control bridge state={state} detail={detail:?}");
        if !self.wanted {
            return;
        }
        self.state = state.to_owned();
        if state == "failed" {
            self.error = Some(detail.unwrap_or("Remote Control disconnected.").to_owned());
        } else if state == "connected" {
            self.error = None;
        }
    }

    fn process_ended(&mut self) {
        self.pending = None;
        self.state.clear();
        self.url = None;
    }

    /// Short status for the panel.
    pub fn label(&self) -> &'static str {
        match self.state.as_str() {
            _ if !self.wanted => "Off",
            "" => "On when the session starts",
            "connected" => "Connected",
            "failed" => "Failed",
            "reconnecting" => "Reconnecting…",
            "disconnected" => "Disconnected",
            _ => "Connecting…",
        }
    }
}

impl Transcript {
    pub fn new(highlighter: Option<Highlighter>) -> Self {
        Self {
            items: Vec::new(),
            times: Vec::new(),
            init: None,
            permissions: Vec::new(),
            rate_limits: HashMap::new(),
            last_result: None,
            last_result_at: None,
            limit_hit: None,
            rejected: None,
            context_tokens: 0,
            context_window: 0,
            status: String::new(),
            background: Vec::new(),
            task_outputs: HashMap::new(),
            stderr_tail: Vec::new(),
            commands: Vec::new(),
            ai_title: None,
            title_requested: false,
            bad_lines: 0,
            remote: RemoteControl::default(),
            highlighter,
            blocks: HashMap::new(),
            streamed: HashSet::new(),
            tools: HashMap::new(),
            frame_start: 0,
            dirty_from: None,
        }
    }

    // ---- frame bookkeeping -------------------------------------------------------------------------------------

    pub fn begin_frame(&mut self) {
        self.frame_start = self.items.len();
        self.dirty_from = None;
    }

    /// Refresh streaming tails and report what changed since `begin_frame`.
    pub fn end_frame(&mut self) -> Option<Splice> {
        let start = self.frame_start;
        let from = match self.dirty_from {
            Some(d) => d.min(start),
            None if self.items.len() != start => start,
            None => return None,
        };
        for it in &mut self.items[from..] {
            if let Item::Text { md, .. } = it {
                md.refresh();
            }
        }
        self.frame_start = self.items.len();
        self.dirty_from = None;
        Some(Splice { old: from..start, new_count: self.items.len() - from })
    }

    fn touch(&mut self, ix: usize) {
        self.dirty_from = Some(self.dirty_from.map_or(ix, |d| d.min(ix)));
    }

    fn push(&mut self, it: Item) -> usize {
        let ix = self.items.len();
        self.touch(ix);
        self.items.push(it);
        self.times.push(SystemTime::now());
        ix
    }

    // ---- inputs --------------------------------------------------------------------------------------------------

    pub fn push_user(&mut self, text: &str) {
        self.limit_hit = None;
        self.push(Item::User { text: text.to_owned() });
    }

    /// Drop every row from `len` on (conversation rewind). The list is re-synced by the next `end_frame`.
    pub fn truncate_items(&mut self, len: usize) {
        if len >= self.items.len() {
            return;
        }
        self.items.truncate(len);
        self.times.truncate(len);
        self.tools.retain(|_, ix| *ix < len);
        self.blocks.clear();
        self.permissions.clear();
        self.streamed.clear();
        self.status.clear();
        self.touch(len);
    }

    pub fn push_edited(&mut self, anchor: &str) {
        self.push(Item::Edited { anchor: anchor.to_owned() });
    }

    /// Mark a row changed so the next `end_frame` re-renders it.
    pub fn touch_item(&mut self, ix: usize) {
        if ix < self.items.len() {
            self.touch(ix);
        }
    }

    pub fn push_notice(&mut self, n: Notice) {
        self.push(Item::Notice(n));
    }

    /// Load finished rows without streaming (history, benchmark). Call `begin_frame`/`end_frame` around it.
    pub fn push_history_text(&mut self, text: &str) {
        let md = IncrementalMd::from_text(text, self.highlighter.clone());
        self.push(Item::Text { md, streaming: false, nested: false });
    }

    /// Load a finished tool call from a saved session (history). Call `begin_frame`/`end_frame` around it.
    pub fn push_history_tool(&mut self, id: &str, name: &str, input: Value, result: Option<String>, is_error: bool) {
        let ix = self.push_tool(id, name, Some(input), false);
        if let Item::Tool(t) = &mut self.items[ix] {
            t.status = match (&result, is_error) {
                (_, true) => ToolStatus::Error,
                (Some(_), false) => ToolStatus::Done,
                (None, false) => ToolStatus::Aborted,
            };
            t.result = result;
        }
    }

    pub fn apply(&mut self, ev: &SessionEvent) {
        match ev {
            SessionEvent::Proto(p) => {
                if p.parent_tool_use_id.is_some() {
                    return self.apply_sub(&p.event);
                }
                self.apply_proto(&p.event)
            }
            SessionEvent::BadLine { .. } => self.bad_lines += 1,
            SessionEvent::Stderr(l) => {
                self.stderr_tail.push(l.clone());
                if self.stderr_tail.len() > 50 {
                    self.stderr_tail.remove(0);
                }
            }
            SessionEvent::Exited { code } => {
                ccx_log::info!("session process exited code={code:?} (pending permissions dropped: {})", self.permissions.len());
                self.close_open_blocks();
                self.abort_running_tools();
                self.permissions.clear();
                self.background.clear(); // the process tree is gone, and its tasks with it
                self.remote.process_ended();
                let msg = match code {
                    Some(0) => "Session process ended.".to_owned(),
                    Some(c) => format!("Session process exited with code {c}."),
                    None => "Session process ended.".to_owned(),
                };
                self.push(Item::Notice(Notice::Error(msg)));
            }
        }
    }

    fn apply_proto(&mut self, ev: &Event) {
        match ev {
            Event::Init(i) => {
                ccx_log::info!("init session={} model={} cwd={}", i.session_id, i.model, i.cwd);
                self.init = Some(i.clone())
            }
            Event::Status(s) => self.status = s.clone(),
            Event::BackgroundTasks(t) => {
                ccx_log::info!("background tasks running={}", t.len());
                self.background = t.clone();
            }
            Event::RateLimit(r) => {
                // One entry per window (5-hour, weekly, ...), so a 5-hour figure is not lost when the event is about the week.
                for w in &r.windows {
                    self.rate_limits.insert(w.kind.clone(), w.clone());
                }
                if let Some(w) = r.windows.iter().find(|w| w.status == "rejected").or((r.status == "rejected").then_some(r)) {
                    self.rejected = Some(w.clone());
                }
            }
            Event::MessageStart { message_id, context_tokens, .. } => {
                if *context_tokens > 0 {
                    self.context_tokens = *context_tokens;
                }
                self.blocks.clear();
                self.streamed.insert(message_id.clone());
            }
            Event::BlockStart { index, block } => {
                let r = match block {
                    BlockStart::Text => BlockRef::Text(self.push(Item::Text { md: IncrementalMd::new(self.highlighter.clone()), streaming: true, nested: false })),
                    BlockStart::Thinking => BlockRef::Thinking(self.push(Item::Thinking { text: String::new() })),
                    BlockStart::ToolUse { id, name } => BlockRef::Tool(self.push_tool(id, name, None, false)),
                    BlockStart::Other(_) => BlockRef::Ignore,
                };
                self.blocks.insert(*index, r);
            }
            Event::TextDelta { index, text } => {
                if let Some(BlockRef::Text(ix)) = self.blocks.get(index).copied() {
                    if let Item::Text { md, .. } = &mut self.items[ix] {
                        md.push(text);
                    }
                    self.touch(ix);
                }
            }
            Event::ThinkingDelta { index, text } => {
                if let Some(BlockRef::Thinking(ix)) = self.blocks.get(index).copied() {
                    if let Item::Thinking { text: t } = &mut self.items[ix] {
                        t.push_str(text);
                    }
                    self.touch(ix);
                }
            }
            Event::InputJsonDelta { index, partial } => {
                if let Some(BlockRef::Tool(ix)) = self.blocks.get(index).copied() {
                    if let Item::Tool(t) = &mut self.items[ix] {
                        t.input_buf.push_str(partial);
                    }
                    // Not touched: the row only changes when the input is complete (parsed once at block stop).
                }
            }
            Event::BlockStop { index } => match self.blocks.remove(index) {
                Some(BlockRef::Text(ix)) => {
                    if let Item::Text { md, streaming, .. } = &mut self.items[ix] {
                        md.finish();
                        *streaming = false;
                    }
                    self.touch(ix);
                }
                Some(BlockRef::Tool(ix)) => {
                    if let Item::Tool(t) = &mut self.items[ix] {
                        if t.input.is_none() {
                            t.input = serde_json::from_str(&t.input_buf).ok();
                            t.summary = summarize(&t.name, t.input.as_ref());
                        }
                    }
                    self.touch(ix);
                }
                Some(BlockRef::Thinking(ix)) => self.touch(ix),
                _ => {}
            },
            Event::Assistant(m) => {
                if self.streamed.contains(&m.id) {
                    return;
                }
                // Not streamed (e.g. resumed history or partial messages off): add rows from the full message.
                for b in &m.content {
                    match b {
                        ContentBlock::Text(t) => {
                            let md = IncrementalMd::from_text(t, self.highlighter.clone());
                            self.push(Item::Text { md, streaming: false, nested: false });
                        }
                        ContentBlock::Thinking(t) => {
                            self.push(Item::Thinking { text: t.clone() });
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            self.push_tool(id, name, Some(input.clone()), false);
                        }
                        ContentBlock::Other(_) => {}
                    }
                }
            }
            Event::User(u) => {
                for tr in &u.tool_results {
                    if let Some((id, path)) = background_output(&tr.text) {
                        self.task_outputs.insert(id, path);
                    }
                    if let Some(&ix) = self.tools.get(&tr.tool_use_id) {
                        if let Item::Tool(t) = &mut self.items[ix] {
                            t.status = if tr.is_error { ToolStatus::Error } else { ToolStatus::Done };
                            t.result = Some(tr.text.clone());
                            t.images = tr.images.clone();
                        }
                        self.touch(ix);
                    }
                    self.permissions.retain(|p| p.tool_use_id != tr.tool_use_id);
                }
                if u.text.iter().any(|t| t.contains("[Request interrupted by user")) {
                    self.push(Item::Notice(Notice::Info("Interrupted".into())));
                }
            }
            Event::ControlRequest(r) => {
                if let ControlKind::CanUseTool(t) = &r.kind {
                    ccx_log::info!("permission asked tool={} request={}", t.tool_name, r.request_id);
                    if let Some(&ix) = self.tools.get(&t.tool_use_id) {
                        if let Item::Tool(ti) = &mut self.items[ix] {
                            ti.status = ToolStatus::AwaitingPermission;
                        }
                        self.touch(ix);
                    }
                    self.permissions.push(PendingPermission {
                        request_id: r.request_id.clone(),
                        tool_use_id: t.tool_use_id.clone(),
                        tool_name: t.tool_name.clone(),
                        input: t.input.clone(),
                        description: t.description.clone(),
                        decision_reason: t.decision_reason.clone(),
                        suggestions: usable_suggestions(&t.permission_suggestions),
                    });
                }
            }
            Event::ControlResponse { request_id, success, response } if self.remote.pending.as_deref() == Some(request_id.as_str()) => {
                self.remote.answered(*success, response);
            }
            Event::BridgeState { state, detail } => self.remote.bridge_state(state, detail.as_deref()),
            Event::BridgeStatus { url } if !url.is_empty() => self.remote.url = Some(url.clone()),
            Event::ControlResponse { success: true, response, .. } => {
                if let Some(cmds) = response.get("commands").and_then(Value::as_array) {
                    self.commands = cmds.iter().filter_map(|c| c["name"].as_str().map(str::to_owned)).collect();
                }
                if let Some(t) = response.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                    self.ai_title = Some(t.to_owned());
                }
            }
            Event::Result(r) => {
                ccx_log::info!("turn result subtype={} error={} turns={} cost=${:.4} {}ms in={} out={}", r.subtype, r.is_error, r.num_turns, r.total_cost_usd, r.duration_ms, r.input_tokens, r.output_tokens);
                if r.is_error {
                    ccx_log::warn!("turn failed: {}", ccx_log::clip(r.result.as_deref().unwrap_or(""), 300));
                }
                self.close_open_blocks();
                self.abort_running_tools();
                self.permissions.clear();
                let interrupted = self.items.iter().rev().take(4).any(|i| matches!(i, Item::Notice(Notice::Info(s)) if s == "Interrupted"));
                if r.is_error && !interrupted {
                    let msg = r.result.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Turn failed ({}).", r.subtype));
                    self.push(Item::Notice(Notice::Error(msg)));
                }
                if r.context_window > 0 {
                    self.context_window = r.context_window;
                }
                self.limit_hit = limit_failure(r, self.rejected.take().as_ref(), &self.rate_limits);
                if let Some(l) = &self.limit_hit {
                    ccx_log::info!("turn ended on a usage limit kind={} resets_at={:?}", l.kind, l.resets_at);
                }
                self.last_result = Some(r.clone());
                self.last_result_at = Some(std::time::Instant::now());
                self.status.clear();
            }
            _ => {}
        }
    }

    /// Sub-agent (Task) traffic: only complete messages are shown, as indented rows. Its streaming deltas are skipped
    /// (the full `assistant` message carries the same content), so they cannot collide with the main block indexes.
    fn apply_sub(&mut self, ev: &Event) {
        match ev {
            Event::Assistant(m) => {
                for b in &m.content {
                    match b {
                        ContentBlock::Text(t) if !t.trim().is_empty() => {
                            let md = IncrementalMd::from_text(t, self.highlighter.clone());
                            self.push(Item::Text { md, streaming: false, nested: true });
                        }
                        ContentBlock::ToolUse { id, name, input } => {
                            self.push_tool(id, name, Some(input.clone()), true);
                        }
                        _ => {}
                    }
                }
            }
            // results and permission requests resolve against the tool map like any other tool
            Event::User(_) | Event::ControlRequest(_) => self.apply_proto(ev),
            _ => {}
        }
    }

    /// Test helper: add a tool row as if the model had started it.
    #[doc(hidden)]
    pub fn apply_tool_for_test(&mut self, id: &str, name: &str) {
        self.push_tool(id, name, None, false);
    }

    fn push_tool(&mut self, id: &str, name: &str, input: Option<Value>, nested: bool) -> usize {
        let summary = summarize(name, input.as_ref());
        let ix = self.push(Item::Tool(ToolItem {
            id: id.to_owned(),
            name: name.to_owned(),
            input_buf: String::new(),
            input,
            summary,
            status: ToolStatus::Running,
            result: None,
            images: Vec::new(),
            expanded: false,
            nested,
        }));
        self.tools.insert(id.to_owned(), ix);
        ix
    }

    fn close_open_blocks(&mut self) {
        let refs: Vec<BlockRef> = self.blocks.drain().map(|(_, r)| r).collect();
        for r in refs {
            if let BlockRef::Text(ix) = r {
                if let Item::Text { md, streaming, .. } = &mut self.items[ix] {
                    md.finish();
                    *streaming = false;
                }
                self.touch(ix);
            }
        }
    }

    fn abort_running_tools(&mut self) {
        let ixs: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| matches!(it, Item::Tool(t) if matches!(t.status, ToolStatus::Running | ToolStatus::AwaitingPermission)).then_some(i))
            .collect();
        for ix in ixs {
            if let Item::Tool(t) = &mut self.items[ix] {
                t.status = ToolStatus::Aborted;
            }
            self.touch(ix);
        }
    }

    /// A permission was answered by the user (allow or deny): drop the pending entry, keep the tool row's state until
    /// the result arrives.
    pub fn resolve_permission(&mut self, request_id: &str) -> Option<PendingPermission> {
        let pos = self.permissions.iter().position(|p| p.request_id == request_id)?;
        let p = self.permissions.remove(pos);
        if let Some(&ix) = self.tools.get(&p.tool_use_id) {
            if let Item::Tool(t) = &mut self.items[ix] {
                t.status = ToolStatus::Running;
            }
            self.touch(ix);
        }
        Some(p)
    }

    /// Take every pending permission (for deny-all on interrupt). Tool rows go back to `Running`; the turn's `result`
    /// then marks them stopped.
    pub fn take_all_permissions(&mut self) -> Vec<PendingPermission> {
        let ids: Vec<String> = self.permissions.iter().map(|p| p.request_id.clone()).collect();
        ids.iter().filter_map(|id| self.resolve_permission(id)).collect()
    }

    /// Open or close a tool card body. Returns false for a row that is not a tool.
    pub fn toggle_tool(&mut self, item_ix: usize) -> bool {
        if let Some(Item::Tool(t)) = self.items.get_mut(item_ix) {
            t.expanded = !t.expanded;
            self.touch(item_ix);
            true
        } else {
            false
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.items.iter().rev().take(8).any(|i| matches!(i, Item::Text { streaming: true, .. }))
    }
}

/// One-line description of a tool call for the collapsed row.
/// A turn that failed because a plan usage window ran out.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitHit {
    /// Window id as the CLI names it (`five_hour`, `seven_day`, `seven_day_opus`, ...); empty when only the text said so.
    pub kind: String,
    /// Unix seconds when the window resets, when known.
    pub resets_at: Option<u64>,
    /// The CLI's own line, e.g. "You've hit your session limit · resets 3pm (Europe/London)".
    pub message: String,
}

impl LimitHit {
    /// "5-hour limit", "weekly limit", ... for headings.
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "five_hour" => "5-hour limit".into(),
            "seven_day" => "weekly limit".into(),
            "" => "usage limit".into(),
            k if k.starts_with("seven_day_") => format!("weekly {} limit", title_case(&k["seven_day_".len()..])),
            k => format!("{} limit", k.replace('_', " ")),
        }
    }
}

fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Did this turn fail on a usage limit? Verified against CLI 2.1.336: the failure text is the CLI's own
/// "You've hit your <limit> · resets <time>" line (older builds: "… usage limit reached …"), and the stream carries a
/// `rate_limit_event` whose window has status `rejected` and a `resetsAt`.
pub fn limit_failure(r: &TurnResult, rejected: Option<&RateLimit>, windows: &HashMap<String, RateLimit>) -> Option<LimitHit> {
    if !r.is_error {
        return None;
    }
    let text = r.result.clone().unwrap_or_default();
    let lower = text.to_lowercase();
    let says_limit = lower.contains("you've hit your") || lower.contains("usage limit reached") || lower.contains("rate_limit_error");
    if rejected.is_none() && !says_limit {
        return None;
    }
    // The rejected window, else the exhausted one that resets last (the turn can only continue once all have reset).
    let w = rejected.cloned().or_else(|| {
        windows.values().filter(|w| w.status == "rejected" || w.utilization.is_some_and(|u| u >= 1.0)).max_by_key(|w| w.resets_at).cloned()
    });
    // Old builds put the epoch after a bar: "Claude AI usage limit reached|1733432400".
    let from_text = text.rsplit_once('|').and_then(|(_, t)| t.trim().parse::<u64>().ok());
    Some(LimitHit {
        kind: w.as_ref().map(|w| w.kind.clone()).unwrap_or_default(),
        resets_at: w.as_ref().and_then(|w| w.resets_at).or(from_text),
        message: if text.trim().is_empty() { "Usage limit reached.".into() } else { text.split('|').next().unwrap_or("").trim().to_owned() },
    })
}

pub fn summarize(name: &str, input: Option<&Value>) -> String {
    let Some(v) = input else { return String::new() };
    let pick = |keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(str::to_owned);
    let s = match name {
        "Bash" | "PowerShell" => pick(&["command"]),
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => pick(&["file_path", "notebook_path"]),
        "Grep" | "Glob" => pick(&["pattern"]),
        "WebFetch" => pick(&["url"]),
        "WebSearch" => pick(&["query"]),
        "Task" | "Agent" => pick(&["description"]),
        _ => None,
    }
    .or_else(|| v.as_object().and_then(|o| o.values().find_map(|x| x.as_str().map(str::to_owned))))
    .unwrap_or_default();
    let s = s.lines().next().unwrap_or("").to_owned();
    if s.chars().count() > 120 {
        let mut t: String = s.chars().take(119).collect();
        t.push('…');
        t
    } else {
        s
    }
}

/// Suggestions we are willing to forward when the user picks "allow for this session". Anything that would switch to
/// `bypassPermissions` is dropped: no click path may skip permissions (hard rule 5).
pub fn usable_suggestions(raw: &[Value]) -> Vec<Value> {
    raw.iter().filter(|v| !(v["type"] == "setMode" && v["mode"] == "bypassPermissions")).cloned().collect()
}

/// The permission mode a suggestion switches to, if it is a `setMode` one.
pub fn suggestion_mode(v: &Value) -> Option<&str> {
    (v["type"] == "setMode").then(|| v["mode"].as_str()).flatten()
}

/// Button text for a set of suggestions, so the user sees exactly what "for this session" will change.
pub fn suggestions_label(sugg: &[Value]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for v in sugg {
        match v["type"].as_str().unwrap_or("") {
            "setMode" => parts.push(match v["mode"].as_str().unwrap_or("") {
                "acceptEdits" => "accept edits".to_owned(),
                "plan" => "plan mode".to_owned(),
                m => format!("{m} mode"),
            }),
            "addRules" | "replaceRules" => {
                let rules: Vec<String> = v["rules"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|r| match r["ruleContent"].as_str() {
                                Some(c) => format!("{}({c})", r["toolName"].as_str().unwrap_or("?")),
                                None => r["toolName"].as_str().unwrap_or("?").to_owned(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !rules.is_empty() {
                    parts.push(rules.join(", "));
                }
            }
            "addDirectories" => {
                let n = v["directories"].as_array().map_or(0, Vec::len);
                parts.push(format!("{n} folder{}", if n == 1 { "" } else { "s" }));
            }
            other => parts.push(other.to_owned()),
        }
    }
    if parts.is_empty() { "Allow for this session".to_owned() } else { format!("Allow for this session: {}", parts.join(", ")) }
}

/// Task id and output file from a "running in background" tool result, if it is one.
pub fn background_output(text: &str) -> Option<(String, String)> {
    let id = text.split("with ID: ").nth(1)?;
    let id: String = id.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    let rest = text.split("written to: ").nth(1)?;
    let path = match rest.find(".output") {
        Some(i) => &rest[..i + ".output".len()],
        None => rest.lines().next().unwrap_or(rest).split(". ").next().unwrap_or(rest).trim_end_matches('.'),
    };
    let path = path.trim();
    (!id.is_empty() && !path.is_empty()).then(|| (id, path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn feed(t: &mut Transcript, line: &str) {
        let p = ccx_proto::parse_line(line).unwrap().unwrap();
        t.apply(&SessionEvent::Proto(p));
    }

    #[test]
    fn background_output_path_is_read_from_the_tool_result() {
        let t = r"Command running in background with ID: b911i4y5s. Output is being written to: C:\Temp\claude\x\tasks\b911i4y5s.output. You will be notified when it completes.";
        assert_eq!(background_output(t), Some(("b911i4y5s".into(), r"C:\Temp\claude\x\tasks\b911i4y5s.output".into())));
        assert_eq!(background_output("plain output"), None);
    }

    #[test]
    fn background_tasks_outlive_the_turn_and_end_with_the_process() {
        let mut t = Transcript::new(None);
        feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","run_id":"r","task_type":"local_bash","description":"Dev server"}]}"#);
        feed(&mut t, r#"{"type":"result","subtype":"success","is_error":false,"session_id":"s"}"#);
        assert_eq!(t.background.len(), 1, "a turn ending does not end its background tasks");
        assert_eq!(t.background[0].description, "Dev server");
        feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#);
        assert!(t.background.is_empty());
        feed(&mut t, r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b2","task_type":"local_agent","description":"x"}]}"#);
        t.apply(&SessionEvent::Exited { code: None });
        assert!(t.background.is_empty(), "killing the process kills its tasks");
    }

    #[test]
    fn a_rejected_window_marks_the_turn_as_limited() {
        let mut t = Transcript::new(None);
        t.push_user("hi");
        feed(&mut t, r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour","utilization":1.0,"resetsAt":1800000000,"unifiedWindows":{"five_hour":{"utilization":1.0,"resetsAt":1800000000,"status":"rejected"},"seven_day":{"utilization":0.4,"resetsAt":1900000000,"status":"allowed"}}}}"#);
        feed(&mut t, r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your session limit · resets 3pm (Europe/London)","session_id":"s"}"#);
        let l = t.limit_hit.clone().expect("limit");
        assert_eq!((l.kind.as_str(), l.resets_at, l.label().as_str()), ("five_hour", Some(1_800_000_000), "5-hour limit"));
        assert!(l.message.starts_with("You've hit your session limit"));
        t.push_user("Continue");
        assert!(t.limit_hit.is_none());
    }

    #[test]
    fn limit_text_alone_is_enough_and_other_errors_are_not_limits() {
        let r = |text: &str| TurnResult { is_error: true, result: Some(text.into()), ..Default::default() };
        let none = HashMap::new();
        let l = limit_failure(&r("Claude AI usage limit reached|1733432400"), None, &none).unwrap();
        assert_eq!((l.resets_at, l.message.as_str()), (Some(1_733_432_400), "Claude AI usage limit reached"));
        assert!(limit_failure(&r("API Error: 500 Internal Server Error"), None, &none).is_none());
        let ok = TurnResult { is_error: false, ..Default::default() };
        assert!(limit_failure(&ok, None, &none).is_none());
        assert_eq!(LimitHit { kind: "seven_day_opus".into(), resets_at: None, message: String::new() }.label(), "weekly Opus limit");
    }

    #[test]
    fn truncate_drops_rows_and_reports_one_splice() {
        let mut t = Transcript::new(None);
        t.begin_frame();
        t.push_user("one");
        t.push_history_text("reply one");
        t.push_user("two");
        t.push_history_text("reply two");
        assert_eq!(t.end_frame(), Some(Splice { old: 0..0, new_count: 4 }));
        t.begin_frame();
        t.truncate_items(2);
        assert_eq!(t.items.len(), 2);
        assert_eq!(t.end_frame(), Some(Splice { old: 2..4, new_count: 0 }));
        t.begin_frame();
        t.push_user("two, edited");
        assert_eq!(t.end_frame(), Some(Splice { old: 2..2, new_count: 1 }));
    }

    #[test]
    fn bypass_suggestions_are_never_usable() {
        let raw = vec![json!({"type":"setMode","mode":"bypassPermissions"}), json!({"type":"setMode","mode":"acceptEdits"})];
        let u = usable_suggestions(&raw);
        assert_eq!(u, vec![json!({"type":"setMode","mode":"acceptEdits"})]);
        assert_eq!(suggestion_mode(&u[0]), Some("acceptEdits"));
        assert_eq!(suggestion_mode(&json!({"type":"addRules"})), None);
    }

    #[test]
    fn labels_say_exactly_what_will_change() {
        assert_eq!(suggestions_label(&[]), "Allow for this session");
        assert_eq!(suggestions_label(&[json!({"type":"setMode","mode":"acceptEdits"})]), "Allow for this session: accept edits");
        let rules = json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"},{"toolName":"Read"}]});
        assert_eq!(suggestions_label(&[rules]), "Allow for this session: Bash(npm test:*), Read");
        assert_eq!(suggestions_label(&[json!({"type":"addDirectories","directories":["a","b"]})]), "Allow for this session: 2 folders");
    }
}
