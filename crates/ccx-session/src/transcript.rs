//! Pure reducer: [`SessionEvent`]s in, transcript rows out. No threads, no UI types.
//!
//! One row per user message, per assistant text/thinking block, per tool call, per notice. The UI keeps a virtualized
//! list in step with it using the [`Splice`] returned by [`Transcript::end_frame`]: at most one `splice` per frame,
//! because only the tail (or a tool row a late result lands on) can change.

use crate::session::SessionEvent;
use ccx_md::{Highlighter, IncrementalMd};
use ccx_proto::peer::PeerHold;
use ccx_proto::{BackgroundTask, BlockStart, ContentBlock, ControlKind, Event, InitInfo, NamedItem, RateLimit, ResultImage, TurnResult};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::SystemTime;

mod agents;
mod carry;
mod labels;
mod limits;
mod peers;
mod plain;
mod remote;
mod usage;

pub use agents::{background_agent_id, spawn, Spawn};
pub use carry::Carried;
pub use labels::{memory_op, memory_title, MemoryOp};
pub use labels::{background_output, codex_choice, suggestion_mode, suggestions_label, summarize, usable_suggestions};
pub use limits::{auth_failure, limit_failure, window_name, Grace, LimitHit};
pub use plain::{permission_title, plain_action, risk_note, Phase};
pub use remote::RemoteControl;
pub use usage::{ContextUsage, RowKind, UsageRow};

use crate::timing::TurnClock;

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
    /// When the row appeared, for "running for 20 s" hints.
    pub started: std::time::Instant,
}

impl ToolItem {
    /// Auto mode's classifier refused this call (a real denial, not the "gave no verdict" harness failure): a permission
    /// rule would let the same call through next time.
    pub fn denied_by_classifier(&self) -> bool {
        self.status == ToolStatus::Error && self.result.as_deref().is_some_and(|r| r.contains("denied by the Claude Code auto mode classifier"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Info(String),
    /// Worth noticing, but nothing failed.
    Warn(String),
    Error(String),
}

pub enum Item {
    User { text: String },
    /// What another Claude session sent: never to be mistaken for the person's own words.
    Peer { name: String, text: String },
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

impl PendingPermission {
    /// Not a request the agent waits for, but one ccx raised after the turn: a finished plan, or a question Codex left
    /// open. It is answered by the next message.
    pub fn is_offer(&self) -> bool {
        self.request_id.starts_with(ccx_proto::codex::OFFER)
    }
}

/// "These old rows were replaced by `new_count` rows" for `ListState::splice`.
#[derive(Debug, Clone, PartialEq)]
pub struct Splice {
    pub old: Range<usize>,
    pub new_count: usize,
}

/// Output tokens per second of API time, kept per mode so the fast-mode chip can show the gain. Replies under
/// [`Speed::MIN_TOKENS`] are skipped: they are dominated by time to first token, not generation speed.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Speed {
    pub standard: Option<f64>,
    pub fast: Option<f64>,
}

impl Speed {
    pub const MIN_TOKENS: u64 = 100;

    /// Fold one finished turn in (exponential average, so a single outlier does not stick).
    pub fn record(&mut self, r: &TurnResult) {
        if r.is_error || r.output_tokens < Self::MIN_TOKENS || r.api_ms == 0 {
            return;
        }
        let tps = r.output_tokens as f64 / (r.api_ms as f64 / 1000.0);
        let slot = if r.fast_mode_state.as_deref() == Some("on") { &mut self.fast } else { &mut self.standard };
        *slot = Some(slot.map_or(tps, |old| old * 0.6 + tps * 0.4));
    }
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
    /// The time rows get while a saved session is loaded; `None` means now.
    pub saved_at: Option<SystemTime>,
    /// Tokens a message row used, by row index: a reply's output tokens (thinking and tool calls of the same API call
    /// included), on its last text row; a sent message's share of the prompt (an estimate until the next reply starts).
    pub tokens: HashMap<usize, u64>,
    /// Seconds a thinking row took, by row index, once its block closed. Rows loaded from history have none.
    pub think_secs: HashMap<usize, f32>,
    /// The sent message waiting for the next reply to measure its tokens.
    pending_user: Option<usize>,
    /// Last text row of the API message streaming now, and that message's output tokens so far.
    msg_text: Option<usize>,
    last_output: u64,
    pub init: Option<InitInfo>,
    pub permissions: Vec<PendingPermission>,
    /// Messages from other sessions the CLI parked until the person decides. The model has not seen them.
    pub held: Vec<PeerHold>,
    /// Ids of the peer messages already shown, so a repeated echo adds no second row.
    peer_seen: HashSet<String>,
    /// `notify_when_idle` subscriptions of the running process; read through `waiting_for()`.
    waiting: Vec<peers::Waiting>,
    pub rate_limits: HashMap<String, RateLimit>,
    pub last_result: Option<TurnResult>,
    /// Usage of every turn this transcript saw (the token ledger, per session).
    pub ledger: ccx_usage::SessionLedger,
    /// When `last_result` arrived (for "the prompt cache has gone cold" guidance).
    pub last_result_at: Option<std::time::Instant>,
    /// Measured output speed of this session's turns, standard against fast mode (V2.3).
    pub speed: Speed,
    /// The last turn stopped on a plan usage limit (see [`LimitHit`]); cleared when the next turn is sent.
    pub limit_hit: Option<LimitHit>,
    /// A limit is reached and Claude is wrapping up past it, as of the latest `rate_limit_event` (see [`Grace`]). It
    /// outlives the process: the window stays used up until it resets or a later event drops the flag.
    pub grace: Option<Grace>,
    /// A window the CLI reported as `rejected` during the current turn.
    rejected: Option<RateLimit>,
    /// The current turn was interrupted: its failed `result` is not an error.
    interrupted: bool,
    /// Prompt tokens of the latest API call (how full the context window is); 0 until the first reply starts.
    pub context_tokens: u64,
    /// The smallest non-zero prompt size seen: what the session carries before any conversation (system prompt, tools,
    /// memory files, skills). 0 until the first reply starts.
    pub baseline_context: u64,
    /// Context window size from the last `result` (`modelUsage.contextWindow`); 0 until the first turn ends.
    pub context_window: u64,
    /// The CLI's `/context` breakdown, asked for after each turn (`Session::request_context_usage`); `None` until answered.
    pub context_usage: Option<ContextUsage>,
    pub status: String,
    /// Background tasks the CLI reports as still running (latest `background_tasks_changed`). They outlive the turn,
    /// so this is the one piece of live state that stays after `result`; cleared when the process ends.
    pub background: Vec<BackgroundTask>,
    /// When each task in `background` started (task id -> time): first listed by the CLI, or read from the history
    /// file. A task with no known start has no entry.
    pub background_since: HashMap<String, SystemTime>,
    /// Tasks in `background` that were read from the history file: no process reports their end, so the host watches
    /// their output files (`drop_ended_file_tasks`). Empty once a process lists its own.
    pub background_from_file: HashSet<String>,
    /// When `background` last went from non-empty to empty. A task that finishes makes the CLI start a turn for its
    /// notification a moment later, so for that moment the session looks idle but is not.
    pub background_ended: Option<std::time::Instant>,
    /// Output file of each background task this session started (task id -> path), from the Bash tool result
    /// "Command running in background with ID: <id>. Output is being written to: <path>". Kept after the task ends so
    /// its output can still be viewed.
    pub task_outputs: HashMap<String, String>,
    pub stderr_tail: Vec<String>,
    pub commands: Vec<String>,
    /// What each command does, by name, where the CLI says.
    pub command_notes: HashMap<String, String>,
    /// The name the CLI generated for this session (answer to `generate_session_title`).
    pub ai_title: Option<String>,
    /// A title was already asked for in this transcript (at most once).
    pub title_requested: bool,
    /// Number of unparsable stdout lines (diagnostics).
    pub bad_lines: usize,
    /// Remote Control (continue this session from claude.ai or the phone app).
    pub remote: RemoteControl,
    /// A turn the CLI started by itself is open and its prompt has not been seen yet: the next replayed user message
    /// is that prompt (typed in Remote Control) and gets a row. Set by the host, cleared by the row, the reply or the result.
    pub outside_prompt: bool,
    /// The answer to the last `mcp_status` request; read it through `mcp_servers()`.
    mcp_status: Option<Vec<NamedItem>>,
    /// Times the turn in progress (V0.3). The app starts it and feeds it events.
    pub clock: TurnClock,
    highlighter: Option<Highlighter>,
    blocks: HashMap<usize, BlockRef>,
    streamed: HashSet<String>,
    /// Source of the last streamed text block, to spot an error result that only repeats it.
    last_reply: String,
    tools: HashMap<String, usize>,
    frame_start: usize,
    dirty_from: Option<usize>,
}

/// How long after the last background task ended the process still counts as busy: the CLI starts a turn for the
/// task's completion notification, and killing the process before that turn begins loses the notification (the
/// resumed session is told the task was "stopped" and then sits idle).
pub const BACKGROUND_SETTLE: std::time::Duration = std::time::Duration::from_secs(30);

impl Transcript {
    /// A background task is running, or one ended so recently that its notification turn may not have started yet.
    /// Restarting the process now would kill the task or lose its notification.
    pub fn background_busy(&self) -> bool {
        !self.background.is_empty() || self.background_ended.is_some_and(|t| t.elapsed() < BACKGROUND_SETTLE)
    }

    /// Drop the tasks read from the history file whose output file `running` says is finished with. Returns true when
    /// any was dropped.
    pub fn drop_ended_file_tasks(&mut self, running: impl Fn(&str) -> bool) -> bool {
        let ended: Vec<String> = self.background_from_file.iter().filter(|id| !self.task_outputs.get(*id).is_some_and(|path| running(path))).cloned().collect();
        for id in &ended {
            self.background_from_file.remove(id);
            self.background_since.remove(id);
        }
        self.background.retain(|t| !ended.contains(&t.task_id));
        !ended.is_empty()
    }

    pub fn new(highlighter: Option<Highlighter>) -> Self {
        Self {
            items: Vec::new(),
            times: Vec::new(),
            saved_at: None,
            tokens: HashMap::new(),
            think_secs: HashMap::new(),
            pending_user: None,
            msg_text: None,
            last_output: 0,
            init: None,
            permissions: Vec::new(),
            held: Vec::new(),
            peer_seen: HashSet::new(),
            waiting: Vec::new(),
            rate_limits: HashMap::new(),
            last_result: None,
            ledger: ccx_usage::SessionLedger::default(),
            last_result_at: None,
            speed: Speed::default(),
            limit_hit: None,
            grace: None,
            rejected: None,
            interrupted: false,
            context_tokens: 0,
            baseline_context: 0,
            context_window: 0,
            context_usage: None,
            status: String::new(),
            background: Vec::new(),
            background_since: HashMap::new(),
            background_from_file: HashSet::new(),
            background_ended: None,
            task_outputs: HashMap::new(),
            stderr_tail: Vec::new(),
            commands: Vec::new(),
            command_notes: HashMap::new(),
            ai_title: None,
            title_requested: false,
            bad_lines: 0,
            remote: RemoteControl::default(),
            outside_prompt: false,
            mcp_status: None,
            clock: TurnClock::default(),
            highlighter,
            blocks: HashMap::new(),
            streamed: HashSet::new(),
            last_reply: String::new(),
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
        self.times.push(self.saved_at.unwrap_or_else(SystemTime::now));
        ix
    }

    // ---- inputs --------------------------------------------------------------------------------------------------

    pub fn push_user(&mut self, text: &str) {
        self.limit_hit = None;
        self.outside_prompt = false;
        let ix = self.push(Item::User { text: text.to_owned() });
        self.tokens.insert(ix, (text.chars().count() as u64).div_ceil(4));
        self.pending_user = Some(ix);
    }

    /// Drop every row from `len` on (conversation rewind). The list is re-synced by the next `end_frame`.
    pub fn truncate_items(&mut self, len: usize) {
        if len >= self.items.len() {
            return;
        }
        // A row that stays must not be left streaming.
        self.close_open_blocks();
        self.items.truncate(len);
        self.times.truncate(len);
        self.tokens.retain(|ix, _| *ix < len);
        self.think_secs.retain(|ix, _| *ix < len);
        self.pending_user = self.pending_user.filter(|ix| *ix < len);
        self.msg_text = None;
        self.tools.retain(|_, ix| *ix < len);
        self.interrupted = false;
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
        if let Notice::Error(s) = &n {
            ccx_log::health::record(ccx_log::health::ERROR_SHOWN, s, 1);
        }
        self.push(Item::Notice(n));
    }

    /// Load finished rows without streaming (history, benchmark). Call `begin_frame`/`end_frame` around it.
    pub fn push_history_text(&mut self, text: &str) {
        let md = IncrementalMd::from_text(text, self.highlighter.clone());
        self.push(Item::Text { md, streaming: false, nested: false });
    }

    /// Load a finished thinking block from a saved session (history).
    pub fn push_history_thinking(&mut self, text: String) {
        self.push(Item::Thinking { text });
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

    /// The images of the tool call just loaded with [`Self::push_history_tool`].
    pub fn set_history_images(&mut self, images: Vec<ResultImage>) {
        if let Some(Item::Tool(t)) = self.items.last_mut() {
            t.images = images;
        }
    }

    pub fn apply(&mut self, ev: &SessionEvent) {
        match ev {
            SessionEvent::Proto(p) => {
                if p.parent_tool_use_id.is_some() {
                    return self.apply_sub(&p.event);
                }
                if let (Event::Peer(_), Some(id)) = (&p.event, &p.uuid) {
                    if !self.peer_seen.insert(id.clone()) {
                        return;
                    }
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
                self.process_stopped();
                let msg = match code {
                    Some(0) => "Session process ended.".to_owned(),
                    Some(c) => format!("Session process exited with code {c}."),
                    None => "Session process ended.".to_owned(),
                };
                self.push(Item::Notice(Notice::Error(msg)));
            }
        }
    }

    /// Drop what only lived as long as the process. Called directly when ccx stops a process on purpose, which is not
    /// an error to report.
    pub fn process_stopped(&mut self) {
        self.close_open_blocks();
        self.abort_running_tools();
        self.interrupted = false;
        self.permissions.retain(PendingPermission::is_offer); // an offer is answered by a new turn, which starts a process
        self.held.clear(); // a held message dies with the process that parked it
        self.waiting.clear(); // and so does an idle subscription
        self.background.clear(); // the process tree is gone, and its tasks with it
        self.background_since.clear();
        self.background_from_file.clear();
        self.remote.process_ended();
    }

    fn apply_proto(&mut self, ev: &Event) {
        match ev {
            Event::Init(i) => {
                ccx_log::info!("init session={} model={} cwd={}", i.session_id, i.model, i.cwd);
                self.init = Some(i.clone())
            }
            Event::Status(s) => self.status = s.clone(),
            Event::CompactBoundary { trigger, pre_tokens } => {
                if self.status == "compacting" {
                    self.status.clear();
                }
                let what = if trigger == "manual" { "Conversation compacted" } else { "Context auto-compacted" };
                let was = if *pre_tokens > 0 { format!(" (was {}k tokens)", pre_tokens / 1000) } else { String::new() };
                self.push(Item::Notice(Notice::Info(format!("{what}{was}. Older messages were summarized to free up room."))));
            }
            Event::Peer(m) => self.push_peer(m),
            Event::PeerHold(h) => self.apply_hold(h),
            Event::BackgroundTasks(t) => {
                ccx_log::info!("background tasks running={}", t.len());
                if t.is_empty() && !self.background.is_empty() {
                    self.background_ended = Some(std::time::Instant::now());
                }
                self.background_since.retain(|id, _| t.iter().any(|task| task.task_id == *id));
                for task in t {
                    // A task already listed without a start (unknown in the history file) does not start now.
                    if !self.background.iter().any(|old| old.task_id == task.task_id) {
                        self.background_since.entry(task.task_id.clone()).or_insert_with(SystemTime::now);
                    }
                }
                self.background = t.clone();
                self.background_from_file.clear();
            }
            Event::RateLimit(r) => {
                // One entry per window (5-hour, weekly, ...), so a 5-hour figure is not lost when the event is about the week.
                for w in &r.windows {
                    self.rate_limits.insert(w.kind.clone(), w.clone());
                }
                if let Some(w) = r.windows.iter().find(|w| w.status == "rejected").or((r.status == "rejected").then_some(r)) {
                    self.rejected = Some(w.clone());
                }
                let grace = Grace::from_event(r);
                if let (None, Some(g)) = (&self.grace, &grace) {
                    ccx_log::info!("usage limit wrap-up started kind={} resets_at={:?} credits={}", g.kind, g.resets_at, g.credits);
                    self.push(Item::Notice(Notice::Warn(g.notice())));
                }
                self.grace = grace;
            }
            Event::MessageStart { message_id, context_tokens, .. } => {
                self.outside_prompt = false;
                self.msg_text = None;
                self.measured_prompt(*context_tokens);
                // A message abandoned mid-block (a retried request) must not stay live.
                self.close_open_blocks();
                self.streamed.insert(message_id.clone());
            }
            Event::BlockStart { index, block } => {
                let r = match block {
                    BlockStart::Text => {
                        self.last_reply.clear();
                        let ix = self.push(Item::Text { md: IncrementalMd::new(self.highlighter.clone()), streaming: true, nested: false });
                        self.msg_text = Some(ix);
                        BlockRef::Text(ix)
                    }
                    BlockStart::Thinking => BlockRef::Thinking(self.push(Item::Thinking { text: String::new() })),
                    BlockStart::ToolUse { id, name } => BlockRef::Tool(self.push_tool(id, name, None, false)),
                    BlockStart::Other(_) => BlockRef::Ignore,
                };
                if let Some(old) = self.blocks.insert(*index, r) {
                    self.close_block(old);
                }
            }
            Event::MessageDelta { output_tokens, .. } if *output_tokens > 0 => {
                self.last_output = *output_tokens;
                if let Some(ix) = self.msg_text {
                    self.tokens.insert(ix, *output_tokens);
                }
            }
            Event::Tokens { context, window, output } => {
                self.measured_prompt(*context);
                if *window > 0 {
                    self.context_window = *window;
                }
                if let Some(ix) = self.msg_text.take().filter(|_| *output > 0) {
                    self.tokens.insert(ix, *output);
                }
                self.last_output = *output;
            }
            Event::TextDelta { index, text } => {
                if let Some(BlockRef::Text(ix)) = self.blocks.get(index).copied() {
                    if let Item::Text { md, .. } = &mut self.items[ix] {
                        md.push(text);
                    }
                    self.last_reply.push_str(text);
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
                Some(BlockRef::Thinking(ix)) => {
                    self.close_thinking(ix);
                    self.touch(ix);
                }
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
                if self.outside_prompt && !u.echo.is_empty() {
                    self.push_user(&u.echo.join("\n"));
                }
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
                    if !tr.is_error {
                        self.note_subscription(&tr.tool_use_id, &tr.text);
                    }
                }
                // The marker starts the line the CLI writes; text that merely quotes it is not one.
                if u.text.iter().any(|t| t.starts_with("[Request interrupted by user")) {
                    self.interrupted = true;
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
                    // A repeated request is the same question: one card.
                    self.permissions.retain(|p| p.request_id != r.request_id);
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
            Event::ControlResponse { request_id, success: false, response } if request_id.starts_with("mcp-") => {
                let why = response["error"].as_str().unwrap_or("no reason given");
                self.push_notice(Notice::Error(format!("Claude Code refused the MCP server change: {why}")));
            }
            Event::ControlResponse { request_id, success: false, response } if request_id.starts_with("stop-") => {
                let why = response["error"].as_str().unwrap_or("no reason given");
                self.push_notice(Notice::Error(format!("Claude Code could not stop the background task: {why}")));
            }
            Event::ControlResponse { success: true, response, .. } => {
                if let Some(s) = ccx_proto::mcp_status_servers(response) {
                    self.mcp_status = Some(s);
                }
                if let Some(u) = ContextUsage::from_response(response) {
                    self.context_usage = Some(u);
                }
                if let Some(cmds) = response.get("commands").and_then(Value::as_array) {
                    self.commands = cmds.iter().filter_map(|c| c["name"].as_str().map(str::to_owned)).collect();
                    let note = |c: &Value| Some((c["name"].as_str()?.to_owned(), c["description"].as_str()?.lines().next()?.trim().to_owned()));
                    self.command_notes = cmds.iter().filter_map(note).filter(|(_, d)| !d.is_empty()).collect();
                }
                if let Some(t) = response.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                    self.ai_title = Some(t.to_owned());
                }
            }
            Event::Result(r) => {
                self.outside_prompt = false;
                ccx_log::info!("turn result subtype={} error={} turns={} cost=${:.4} {}ms in={} out={}", r.subtype, r.is_error, r.num_turns, r.total_cost_usd, r.duration_ms, r.input_tokens, r.output_tokens);
                if r.is_error {
                    ccx_log::warn!("turn failed ({}): {}", r.error_detail.as_deref().unwrap_or("no detail"), ccx_log::clip(r.result.as_deref().unwrap_or(""), 300));
                }
                // The CLI can flag a turn whose reply streamed in full; its `result` is then that reply, not an error.
                let reply = std::mem::take(&mut self.last_reply);
                let repeats_reply = !reply.trim().is_empty() && r.result.as_deref().is_some_and(|t| t.trim() == reply.trim());
                self.close_open_blocks();
                self.abort_running_tools();
                // A question asked without waiting outlives a turn that ended well: the next message answers it.
                self.permissions.retain(|p| p.is_offer() && r.subtype == "success");
                let interrupted = std::mem::take(&mut self.interrupted);
                if r.is_error && !interrupted && repeats_reply {
                    let why = r.error_detail.as_ref().map(|d| format!(" ({d})")).unwrap_or_default();
                    self.push(Item::Notice(Notice::Info(format!("Claude Code marked this turn as failed{why}, after the reply above."))));
                } else if r.is_error && !interrupted {
                    let msg = r.result.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Turn failed ({}).", r.subtype));
                    self.push(Item::Notice(Notice::Error(msg)));
                }
                if r.context_window > 0 {
                    self.context_window = r.context_window;
                }
                let rejected = self.rejected.take();
                // A limit card replaces the error notice, and a repeated reply has none.
                self.limit_hit = if repeats_reply { None } else { limit_failure(r, rejected.as_ref(), &self.rate_limits) };
                if !r.is_error && !interrupted {
                    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                    self.limit_hit = self.grace.as_ref().and_then(|g| g.stop(now));
                }
                if let Some(l) = &self.limit_hit {
                    ccx_log::info!("turn ended on a usage limit kind={} resets_at={:?} wrapped_up={}", l.kind, l.resets_at, l.wrapped_up);
                }
                self.ledger.push(crate::turn_usage(r));
                self.speed.record(r);
                self.last_result = Some(r.clone());
                self.last_result_at = Some(std::time::Instant::now());
                self.status.clear();
            }
            _ => {}
        }
    }

    /// A model call's prompt was `context` tokens; 0 when it did not say.
    fn measured_prompt(&mut self, context: u64) {
        if context == 0 {
            return;
        }
        // What the prompt grew by, past the last reply, is what the message just sent added.
        if let Some(ix) = self.pending_user.take() {
            let grew = context.saturating_sub(self.context_tokens.saturating_add(self.last_output));
            if self.context_tokens > 0 && grew > 0 {
                self.tokens.insert(ix, grew);
            }
        }
        self.last_output = 0;
        self.context_tokens = context;
        if let Some(u) = &mut self.context_usage {
            u.measured(context);
        }
        self.baseline_context = if self.baseline_context == 0 { context } else { self.baseline_context.min(context) };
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
            // the CLI sends the whole task list on every change; a sub-agent's tag must not hide it (shows "Idle")
            Event::BackgroundTasks(_) => self.apply_proto(ev),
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
            started: std::time::Instant::now(),
        }));
        self.tools.insert(id.to_owned(), ix);
        ix
    }

    fn close_open_blocks(&mut self) {
        let refs: Vec<BlockRef> = self.blocks.drain().map(|(_, r)| r).collect();
        for r in refs {
            self.close_block(r);
        }
    }

    /// End a block the stream never stopped.
    /// A thinking block closed: remember how long it was open (from its row's creation time).
    fn close_thinking(&mut self, ix: usize) {
        if let Some(t) = self.times.get(ix) {
            let secs = SystemTime::now().duration_since(*t).map_or(0.0, |d| d.as_secs_f32());
            self.think_secs.insert(ix, secs);
        }
    }

    fn close_block(&mut self, r: BlockRef) {
        if let BlockRef::Thinking(ix) = r {
            self.close_thinking(ix);
        }
        if let BlockRef::Text(ix) = r {
            if let Some(Item::Text { md, streaming, .. }) = self.items.get_mut(ix) {
                md.finish();
                *streaming = false;
                self.touch(ix);
            }
        }
    }

    fn abort_running_tools(&mut self) {
        let ixs: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| matches!(it, Item::Tool(t) if matches!(t.status, ToolStatus::Running | ToolStatus::AwaitingPermission) && !self.permissions.iter().any(|p| p.is_offer() && p.tool_use_id == t.id)).then_some(i))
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
        self.clock.answered(request_id, std::time::Instant::now());
        if let Some(&ix) = self.tools.get(&p.tool_use_id) {
            if let Item::Tool(t) = &mut self.items[ix] {
                t.status = ToolStatus::Running;
            }
            self.touch(ix);
        }
        Some(p)
    }

    /// Put away the open offers with this request id, or all of them: answered, or overtaken by a new message. Their rows
    /// are done, since nothing runs for them.
    pub fn close_offers(&mut self, request_id: Option<&str>) {
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.permissions).into_iter().partition(|p| p.is_offer() && request_id.is_none_or(|id| id == p.request_id));
        self.permissions = kept;
        for p in gone {
            if let Some(&ix) = self.tools.get(&p.tool_use_id) {
                if let Item::Tool(t) = &mut self.items[ix] {
                    t.status = ToolStatus::Done;
                }
                self.touch(ix);
            }
        }
    }

    /// Take every pending permission (for deny-all on interrupt). Tool rows go back to `Running`; the turn's `result`
    /// then marks them stopped.
    pub fn take_all_permissions(&mut self) -> Vec<PendingPermission> {
        self.close_offers(None);
        let ids: Vec<String> = self.permissions.iter().map(|p| p.request_id.clone()).collect();
        ids.iter().filter_map(|id| self.resolve_permission(id)).collect()
    }

    /// Open or close a tool card body. Returns false for a row that is not a tool. View state only: the frame is not
    /// marked dirty (that would replace every later row), so the caller re-measures the one row.
    pub fn toggle_tool(&mut self, item_ix: usize) -> bool {
        if let Some(Item::Tool(t)) = self.items.get_mut(item_ix) {
            t.expanded = !t.expanded;
            true
        } else {
            false
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.items.iter().rev().take(8).any(|i| matches!(i, Item::Text { streaming: true, .. }))
    }
}

#[cfg(test)]
mod tests;
