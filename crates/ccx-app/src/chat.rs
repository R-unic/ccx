//! The single-session chat view: header pickers, virtualized transcript, permission bar, composer, status line.

use crate::attach::Attachment;
use crate::composer::{Composer, ComposerEvent};
use crate::md_view::render_one;
use crate::select;
use crate::theme;
use crate::tool_card;
use crate::ui::{self, px, Kind};
use crate::menu;
use ccx_checkpoint::{edit_paths, Checkpoints, Status};
use ccx_diff::{diff_text, preview_for_tool, EditPreview};
use ccx_md::{Block, Highlighter};
use ccx_session::transcript::{suggestion_mode, suggestions_label};
use ccx_proto::Event;
use crate::hot;
use ccx_session::{EventQueue, Item, Notice, SessionEvent, PermissionMode, Session, SessionConfig, ToolItem, ToolStatus, Transcript};
use gpui::prelude::FluentBuilder;
use gpui::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

mod accounts;
mod ask;
mod plan;
mod bg_output;
mod images;
use accounts::AccountsState;

actions!(ccx, [Interrupt, Quit, ToggleSidebar, ToggleTheme, CycleMode, FocusComposer, ToggleSettings, ToggleContext, NewSession, Rebuild, ZoomIn, ZoomOut, ZoomReset]);

pub struct Options {
    pub claude: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub model: Option<String>,
    pub mode: PermissionMode,
    pub auto_prompt: Option<String>,
    pub load_rows: usize,
    pub stats: bool,
    pub exit_after: Option<Duration>,
    /// Stop an idle `claude` after this long (resumed with `--resume` on the next message). `None` = never.
    pub idle_exit: Option<Duration>,
    pub started: Instant,
    /// Rebuild and relaunch on its own when Claude has changed ccx's source (`--hot`).
    pub hot: bool,
    /// Session to reopen on start (set by a relaunch).
    pub resume_session: Option<String>,
    /// Window x, y, width, height from the previous process.
    pub bounds: Option<[f32; 4]>,
}

/// Coalesces wake-ups from any thread into one `notify` per frame.
struct Waker {
    tx: async_channel::Sender<()>,
    pending: AtomicBool,
}

impl Waker {
    fn wake(&self) {
        if !self.pending.swap(true, Ordering::SeqCst) {
            let _ = self.tx.try_send(());
        }
    }
}

/// (label, value for `--model`). Full names pin a version; the bare aliases follow the newest one.
const MODELS: [(&str, Option<&str>); 12] = [
    ("Default", None),
    ("Fable 5.2", Some("claude-fable-5-2")),
    ("Opus 5.5", Some("claude-opus-5-5")),
    ("Sonnet 5.5", Some("claude-sonnet-5-5")),
    ("Haiku 5.5", Some("claude-haiku-5-5")),
    ("Opus 4.5", Some("claude-opus-4-5")),
    ("Sonnet 4.5", Some("claude-sonnet-4-5")),
    ("Haiku 4.5", Some("claude-haiku-4-5")),
    ("Fable · latest", Some("fable")),
    ("Opus · latest", Some("opus")),
    ("Sonnet · latest", Some("sonnet")),
    ("Haiku · latest", Some("haiku")),
];

/// `--effort` levels; `None` leaves the CLI's own default.
const EFFORTS: [(&str, Option<&str>, &str); 6] = [
    ("Auto", None, "The model's own default"),
    ("Low", Some("low"), "Fastest, least thinking"),
    ("Medium", Some("medium"), "Balanced"),
    ("High", Some("high"), "Thorough"),
    ("Extra high", Some("xhigh"), "Deeper reasoning on hard tasks"),
    ("Max", Some("max"), "No limit on thinking"),
];

/// "xhigh" -> "Extra high"; unknown levels are shown as given.
fn effort_name(e: &str) -> String {
    EFFORTS.iter().find(|(_, v, _)| *v == Some(e)).map_or_else(|| e.to_owned(), |(l, _, _)| l.to_string())
}

/// Which panel edge is being dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resize {
    Sidebar,
    Context,
}

/// State of one "Edited N files" card.
struct EditedCard {
    /// (path, lines added, lines removed) per changed file.
    files: Vec<(PathBuf, usize, usize)>,
    state: CardState,
}

/// The open "Rewind to this message" panel.
struct RewindMenu {
    anchor: String,
    /// Files that would really change, and the ones changed since Claude wrote them.
    changing: usize,
    conflicts: Vec<PathBuf>,
    cannot: usize,
    /// Rows of conversation (your messages and replies) from this message on.
    messages: usize,
    /// A conversation rewind awaiting its confirmation: `true` = restore files too.
    confirm: Option<bool>,
    /// Result line after restoring.
    done: Option<String>,
}

/// The open "Edit message" panel.
struct EditState {
    anchor: String,
    restore_files: bool,
}

enum CardState {
    /// Rewound from the Rewind menu.
    Rewound,
    Ready,
    /// Files changed since Claude wrote them; Undo needs a second, explicit click.
    Conflict(Vec<PathBuf>),
    Undone { restored: usize, kept: usize },
    Failed(String),
}

/// What the user decided on a permission card.
enum Decision {
    Allow,
    /// Allow with a changed input (the answers of an `AskUserQuestion`).
    AllowWith(Value),
    AllowForSession,
    /// Approve an `ExitPlanMode` plan and continue in this mode.
    AllowSetMode(PermissionMode),
    Deny(String),
}

const DENY_DEFAULT: &str = "The user denied this tool use.";
/// Space under the last transcript row, so the conversation never ends flush against the composer.
const TAIL_PAD: f32 = 28.;
/// Left and right padding of transcript rows; the left one holds the message times.
const STAMP_GUTTER: f32 = 52.;

thread_local! {
    /// Context window size the CLI last reported, for sessions that have not finished a turn yet.
    static LAST_WINDOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The open `/` or `@` menu: what triggered it, the ranked choices, and the highlighted row.
struct MenuState {
    trigger: menu::Trigger,
    items: Vec<String>,
    sel: usize,
}

/// Rebuild-and-relaunch state (see `hot.rs`).
struct HotState {
    building: bool,
    /// Newest source mtime already built (or being built).
    stamp: std::time::SystemTime,
    /// Failed builds handed back to Claude in a row.
    fixes: u8,
    /// Window rectangle, refreshed every frame, for the next process to reopen at.
    bounds: Option<[f32; 4]>,
}

/// Pages of the settings modal that have content.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Appearance,
    Accounts,
    Window,
}

pub struct ChatView {
    opts: Arc<Options>,
    hot: HotState,
    menu: Option<MenuState>,
    /// Project file index for `@` mentions, filled by a background thread.
    files: Arc<std::sync::Mutex<Vec<String>>>,
    /// Working folder ("environment") of the current session; starts as `opts.cwd`, changed by `new_session`.
    cwd: PathBuf,
    env_menu: bool,
    /// The environment list is being read from disk on a background thread.
    envs_loading: bool,
    /// Environments offered in the picker: the current one, then folders with CLI history, most recent first.
    envs: Vec<PathBuf>,
    /// Saved CLI sessions of the current environment, newest first (read-only history, filled off-thread).
    saved: Vec<ccx_history::SessionInfo>,
    /// A turn ended (here or in a parked session) since `saved` was read: the sidebar list is re-read on the next frame.
    saved_stale: bool,
    /// A session (here or parked) just got its id from the CLI, so its history file now exists: the sidebar list is
    /// re-read on the next frame and once more shortly after, in case the CLI writes the file a moment late.
    saved_new: bool,
    /// ccx's own state (pinned folders, last folder, session names) in `%APPDATA%\ccx\state.json`.
    state: ccx_history::State,
    /// Saved session being renamed in the sidebar, and its text box.
    renaming: Option<String>,
    /// The rename box shows in the live list (the session is not in the saved list yet).
    rename_live: bool,
    rename_composer: Entity<Composer>,
    /// Open right-click menu on a sidebar session.
    session_menu: Option<session_menu::SessionMenu>,
    /// The saved list shows archived sessions instead of recent ones.
    show_archived: bool,
    /// Sidebar search over every saved session (all folders).
    search: Entity<Composer>,
    search_cancel: Arc<AtomicBool>,
    search_gen: u64,
    searching: bool,
    search_hits: Vec<ccx_history::SearchHit>,
    all_sessions: Option<Arc<Vec<ccx_history::SessionInfo>>>,
    /// Last time the CLI process did or was asked to do something (idle-exit clock).
    last_active: Instant,
    unread: bool,
    /// Advice that needs disk reads (bulky CLAUDE.md, long edited files), refreshed per turn: key (uid, turns, cwd, when).
    /// (session uid, turns, folder, transcript length, computed at): when the cached tips were computed.
    tips_key: Option<(u64, u64, PathBuf, usize, Instant)>,
    tips_static: Vec<crate::tips::Tip>,
    /// Dismissed tip keys (persisted, see `tips::dismissed_path`).
    tips_dismissed: Vec<String>,
    /// The tips list is open (clicked the chip), at this window position.
    tips_open: Option<Point<Pixels>>,
    /// When a click outside closed the list: a click on the chip itself also counts as "outside", and must not reopen it.
    tips_closed_at: Option<Instant>,
    settings: crate::settings::Settings,
    transcript: Transcript,
    list: ListState,
    composer: Entity<Composer>,
    /// "Deny with message" input on the permission card.
    deny_composer: Entity<Composer>,
    deny_open: bool,
    /// Files and images queued for the next message (sent, then cleared, by `submit`).
    attachments: Vec<Attachment>,
    /// Pasted images so far, for naming.
    pasted: usize,
    /// Edit/Write diffs, computed once per tool call when first shown.
    previews: HashMap<String, Option<Rc<EditPreview>>>,
    session: Option<Session>,
    queue: Arc<EventQueue>,
    waker: Arc<Waker>,
    accounts: AccountsState,
    /// "Worktree" toggle: the next session that starts in this window runs in its own git worktree (`claude --worktree`).
    /// Off for every new session; only offered in a git repository and only before the session has started.
    worktree: bool,
    model: Option<&'static str>,
    effort: Option<&'static str>,
    ultracode: bool,
    mode: PermissionMode,
    /// When the turn in flight was sent (for the elapsed time on the activity card).
    turn_started: Option<Instant>,
    /// Panel edge being dragged, if any.
    resizing: Option<Resize>,
    /// Scroll state of the scrollable panes that are not the transcript list (for their scrollbars).
    scrolls: Scrolls,
    /// The task checklist above the composer is collapsed to its summary line.
    todos_collapsed: bool,
    /// Last title given to the OS window.
    window_title: String,
    /// The CLI's own name for each live session (its rename, else its generated title), by session id; polled from the
    /// history files so the top bar, window title and session list show the name rather than the first prompt.
    cli_names: HashMap<String, String>,
    /// Session id to `--resume` on the next spawn (after a model/mode change or a crash).
    resume: Option<String>,
    pending_auto: Option<String>,
    renders: u64,
    first_frame_logged: bool,
    /// Per transcript item: (list rows, committed rows). A text item is one list row per markdown block so only the
    /// blocks on screen are ever built, and only the changing tail is re-spliced.
    snap: Vec<(usize, usize)>,
    /// `starts[i]` = first list row of item `i`; `starts.len() == snap.len() + 1`.
    starts: Vec<usize>,
    /// File checkpoints for the current session (opened once the session id is known).
    checkpoints: Option<Checkpoints>,
    /// Number of user messages sent; anchors are `u<n>`.
    turns: u64,
    /// Edit-tool calls being tracked: (tool id, files). Finished when the tool result arrives.
    open_edits: Vec<(String, Vec<PathBuf>)>,
    /// Tool ids already snapshotted (permission path or stream path, whichever came first).
    tracked: HashSet<String>,
    /// First transcript item not yet scanned for edit tools.
    scan_from: usize,
    /// A user turn is in flight; when it ends the Edited-files card is built.
    turn_active: bool,
    edited: HashMap<String, EditedCard>,
    /// Item index of each user message sent from here -> its checkpoint anchor.
    user_anchors: HashMap<usize, String>,
    rewind: Option<RewindMenu>,
    /// Last assistant uuid seen in each turn (turn number -> uuid): the points `--resume-session-at` can continue from.
    turn_end: HashMap<u64, String>,
    /// Set by a conversation rewind; the next spawn resumes the session forked at this assistant uuid.
    resume_at: Option<String>,
    editing: Option<EditState>,
    edit_composer: Entity<Composer>,
    /// Open status-row popover (model or permission mode).
    pop: Option<Pop>,
    /// What the CLI picks for model and effort when ccx leaves them unset: (read at, for cwd, result). Re-read every few seconds.
    cli_defaults: std::cell::RefCell<Option<(Instant, PathBuf, crate::cli_defaults::CliDefaults)>>,
    settings_open: bool,
    /// Which page of the settings modal is showing.
    settings_page: SettingsPage,
    settings_search: Entity<Composer>,
    /// Thinking rows (by item index) the user expanded.
    thinking_open: HashSet<usize>,
    /// Tool runs (by item index of their first tool) the user expanded; runs start collapsed to their summary header.
    runs_open: HashSet<usize>,
    /// Items from this index on arrived live and get an entrance animation (history and synthetic rows do not).
    live_from: usize,
    /// "Copied" feedback on a user message: (item index, when).
    copied: Option<(usize, Instant)>,
    /// Id of the session shown now (`LiveSession::uid`); the per-session fields above belong to it.
    uid: u64,
    next_uid: u64,
    /// Other live sessions, parked with their own process and queue. Swapped in by `switch_to`.
    parked: Vec<LiveSession>,
    /// Session whose close button was pressed once while busy or waiting for a permission (second press closes).
    confirm_close: Option<u64>,
    /// Most `claude` processes alive at once; creating another stops the least recently active idle one.
    max_live: usize,
    /// Messages queued behind the current turn (per session, see `outbox.rs`).
    outbox: outbox::Outbox,
    /// Unsent drafts and queues of every session, mirrored to `%APPDATA%/ccx/drafts.json`.
    drafts: ccx_history::Drafts,
    drafts_flush_pending: bool,
    /// Tray icon, window handle and notification state (`shell.rs`).
    shell: shell::Shell,
    /// Self-improvement inbox and running retros (`improve.rs`).
    improve: improve::Improve,
    /// Tool-result images as gpui images, per tool call.
    images: images::ImageCache,
    /// Image shown full size over the window.
    lightbox: Option<images::Lightbox>,
    /// The background-task output overlay.
    bg_view: Option<bg_output::BgView>,
    /// Answers being picked in the `AskUserQuestion` modal (for the first pending permission).
    ask: Option<ask::AskState>,
    /// "Other" text box of the question modal.
    ask_other: Entity<Composer>,
    /// Plan under review in the plan card (`ExitPlanMode`, for the first pending permission).
    plan: Option<plan::PlanState>,
    /// "Keep planning" feedback box of the plan card.
    plan_feedback: Entity<Composer>,
    /// The last turn of this session failed on a usage limit (per session, swapped by `swap_live!`).
    limit: Option<limit::LimitState>,
}

/// Everything that belongs to one session (process, queue, transcript, list, checkpoints, rewind state). `ChatView`
/// holds the one on screen in its own fields and the rest parked here; `swap_live!` exchanges the two sets.
struct LiveSession {
    uid: u64,
    transcript: Transcript,
    list: ListState,
    session: Option<Session>,
    queue: Arc<EventQueue>,
    model: Option<&'static str>,
    effort: Option<&'static str>,
    ultracode: bool,
    mode: PermissionMode,
    turn_started: Option<Instant>,
    resume: Option<String>,
    snap: Vec<(usize, usize)>,
    starts: Vec<usize>,
    checkpoints: Option<Checkpoints>,
    turns: u64,
    open_edits: Vec<(String, Vec<PathBuf>)>,
    tracked: HashSet<String>,
    scan_from: usize,
    turn_active: bool,
    edited: HashMap<String, EditedCard>,
    user_anchors: HashMap<usize, String>,
    rewind: Option<RewindMenu>,
    turn_end: HashMap<u64, String>,
    resume_at: Option<String>,
    editing: Option<EditState>,
    thinking_open: HashSet<usize>,
    /// Tool runs (by item index of their first tool) the user expanded; runs start collapsed to their summary header.
    runs_open: HashSet<usize>,
    live_from: usize,
    copied: Option<(usize, Instant)>,
    previews: HashMap<String, Option<Rc<EditPreview>>>,
    attachments: Vec<Attachment>,
    deny_open: bool,
    cwd: PathBuf,
    last_active: Instant,
    /// A turn finished while this session was parked and the user has not looked at it since.
    unread: bool,
    limit: Option<limit::LimitState>,
    outbox: outbox::Outbox,
}

/// Exchange every per-session field of `$a` and `$b` (same names on both).
macro_rules! swap_live {
    ($a:expr, $b:expr) => {
        swap_live!(@ $a, $b; uid, transcript, list, session, queue, model, effort, ultracode, mode, turn_started, resume, snap, starts, checkpoints, turns, open_edits, tracked, scan_from, turn_active, edited, user_anchors, rewind, turn_end, resume_at, editing, thinking_open, runs_open, live_from, copied, previews, attachments, deny_open, cwd, last_active, unread, limit, outbox)
    };
    (@ $a:expr, $b:expr; $($f:ident),*) => { $( std::mem::swap(&mut $a.$f, &mut $b.$f); )* };
}

// After `swap_live!`, which they use (macro_rules scoping is textual).
mod outbox;
mod shell;
mod improve;

// After `swap_live!`, which it uses.
mod limit;
mod session_menu;

/// What a live session is doing, most urgent first (the order of the derived `Ord` is the badge priority).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum LiveStatus {
    NeedsPermission,
    Working,
    /// Between turns, but background tasks (Bash `run_in_background`, background agents) are still running.
    Background,
    Idle,
    /// Process gone (idle-exit or crash); the transcript stays and the next message resumes it.
    Stopped,
}

impl LiveStatus {
    fn label(self) -> &'static str {
        match self {
            LiveStatus::NeedsPermission => "Needs permission",
            LiveStatus::Working => "Working",
            LiveStatus::Background => "Background tasks",
            LiveStatus::Idle => "Idle",
            LiveStatus::Stopped => "Stopped",
        }
    }
    fn color(self) -> Hsla {
        match self {
            LiveStatus::NeedsPermission => theme::warn(),
            LiveStatus::Working | LiveStatus::Background => theme::accent(),
            LiveStatus::Idle => theme::ok(),
            LiveStatus::Stopped => theme::dim(),
        }
    }
    fn of(transcript: &Transcript, session: &Option<Session>) -> Self {
        if !transcript.permissions.is_empty() {
            LiveStatus::NeedsPermission
        } else if session.as_ref().is_some_and(|s| s.is_busy()) {
            LiveStatus::Working
        } else if session.as_ref().is_some_and(|s| s.is_alive()) {
            if transcript.background.is_empty() { LiveStatus::Idle } else { LiveStatus::Background }
        } else {
            LiveStatus::Stopped
        }
    }
}

impl LiveSession {
    fn status(&self) -> LiveStatus {
        LiveStatus::of(&self.transcript, &self.session)
    }
    fn alive(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_alive())
    }
    /// Worth keeping when the user leaves it: a process is running, or the user has sent something from here.
    fn worth_keeping(&self) -> bool {
        self.alive() || self.turns > 0
    }
    fn session_id(&self) -> Option<String> {
        self.resume.clone().or_else(|| self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()))
    }
    /// Stopping is allowed only for a quiet process: never one that is working or waiting for a permission.
    fn stoppable(&self) -> bool {
        self.alive() && self.status() == LiveStatus::Idle
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pop {
    Model,
    Effort,
    Mode,
}

/// True when `dir` or a parent has a `.git` entry (a folder, or a file for a worktree). No git process is spawned.
fn in_git_repo(dir: &std::path::Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists())
}

/// Last-resort session title (no name yet): the first prompt, else "New session".
fn title_from(t: &Transcript) -> String {
    t.items
        .iter()
        .find_map(|i| if let Item::User { text } = i { Some(text.lines().next().unwrap_or("").trim().to_owned()) } else { None })
        .filter(|t| !t.is_empty())
        .map(|t| if t.chars().count() > 60 { format!("{}…", t.chars().take(60).collect::<String>()) } else { t })
        .unwrap_or_else(|| "New session".into())
}

/// Fill a transcript from a saved session file: messages and tool calls, in order.
fn load_history_into(t: &mut Transcript, path: &std::path::Path) {
    for e in ccx_history::load_history(path, 800) {
        match e {
            ccx_history::HistoryEntry::Message(ccx_history::Role::User, text) => t.push_user(&text),
            ccx_history::HistoryEntry::Message(ccx_history::Role::Assistant, text) => t.push_history_text(&text),
            ccx_history::HistoryEntry::Tool { id, name, input, result, is_error } => t.push_history_tool(&id, &name, input, result, is_error),
        }
    }
}

fn rows_for(it: &Item) -> (usize, usize) {
    match it {
        Item::Text { md, .. } => ((md.committed().len() + md.tail().len()).max(1), md.committed().len()),
        _ => (1, 1),
    }
}

/// Scroll handles for the panes with a scrollbar (the transcript list has its own `ListState`).
#[derive(Default)]
struct Scrolls {
    home: ScrollHandle,
    env: ScrollHandle,
    saved: ScrollHandle,
    pop: ScrollHandle,
    context: ScrollHandle,
    settings: ScrollHandle,
}

/// The idle-exit rule: only a live, quiet process (not mid-turn, no permission waiting, no background task running,
/// since stopping the process kills its tasks) that has been idle for `limit`.
fn idle_exit_due(alive: bool, busy: bool, awaiting_permission: bool, background: bool, idle_for: Duration, limit: Duration) -> bool {
    alive && !busy && !awaiting_permission && !background && idle_for >= limit
}

impl ChatView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, opts: Arc<Options>) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let waker = Arc::new(Waker { tx, pending: AtomicBool::new(false) });
        let w2 = waker.clone();
        let highlighter = Highlighter::spawn(move || w2.wake());
        let w3 = waker.clone();
        crate::updates::set_waker(move || w3.wake());
        let w3 = waker.clone();
        let queue = EventQueue::new(move || w3.wake());

        // One task turns "something arrived" into a redraw; the redraw drains everything in one go.
        let w4 = waker.clone();
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                w4.pending.store(false, Ordering::SeqCst);
                // A hidden or minimised window is not rendered, so drain here or background work would stall.
                let r = this.update(cx, |this, cx| {
                    if this.shell_hidden() {
                        this.pump(cx);
                    }
                    cx.notify()
                });
                if r.is_err() {
                    break;
                }
            }
        })
        .detach();

        // Looping animations (spinners, pulses) draw from a clock; redraw at the chosen fps (Settings > Appearance)
        // only while one was drawn last frame.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(ui::frame_interval()).await;
            if ui::take_live() && this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        })
        .detach();

        let files: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        {
            let (files, root) = (files.clone(), opts.cwd.clone());
            std::thread::spawn(move || {
                let list = menu::index_files(&root);
                if let Ok(mut f) = files.lock() {
                    *f = list;
                }
            });
        }
        let composer = cx.new(|cx| Composer::new(cx, "How can I help you today?"));
        cx.subscribe(&composer, |this, _, ev: &ComposerEvent, cx| match ev {
            ComposerEvent::Submit(text) => {
                if this.busy() {
                    // A turn (or a pending permission) is in progress: queue the message behind it (`outbox.rs`).
                    this.enqueue(text.clone(), cx);
                } else {
                    this.submit(text.clone(), cx)
                }
            }
            ComposerEvent::Changed => {
                this.refresh_menu(cx);
                this.schedule_flush(cx);
            }
            ComposerEvent::Menu(k) => this.menu_key(*k, cx),
            ComposerEvent::PasteImage(mime, bytes) => {
                this.pasted += 1;
                let n = this.pasted;
                this.attachments.push(Attachment::Pasted { mime, bytes: bytes.clone(), n });
                cx.notify();
            }
        })
        .detach();
        let edit_composer = cx.new(|cx| Composer::new(cx, "Edit your message"));
        cx.subscribe(&edit_composer, |this, _, ev: &ComposerEvent, cx| match ev {
            ComposerEvent::Submit(text) => this.save_edit(text.trim().to_owned(), cx),
            _ => {}
        })
        .detach();
        let ask_other = cx.new(|cx| Composer::new(cx, "Your answer"));
        cx.subscribe_in(&ask_other, window, |this, _, ev: &ComposerEvent, w, cx| {
            if let ComposerEvent::Submit(text) = ev {
                if let Some(a) = this.ask.as_mut() {
                    let t = a.tab;
                    a.other_on[t] = !text.trim().is_empty();
                }
                this.ask_other.update(cx, |c, cx| c.set_text(text, cx));
                this.ask_advance(w, cx);
            }
        })
        .detach();
        let plan_feedback = cx.new(|cx| Composer::new(cx, "What should Claude change in the plan?"));
        cx.subscribe_in(&plan_feedback, window, |this, _, ev: &ComposerEvent, w, cx| {
            if let ComposerEvent::Submit(text) = ev {
                this.plan_keep_planning(text.clone(), w, cx);
            }
        })
        .detach();
        let deny_composer = cx.new(|cx| Composer::new(cx, "Tell Claude what to do instead"));
        cx.subscribe(&deny_composer, |this, _, ev: &ComposerEvent, cx| match ev {
            ComposerEvent::Submit(text) => this.answer_permission(Decision::Deny(text.trim().to_owned()), cx),
            _ => {}
        })
        .detach();
        let settings_search = cx.new(|cx| Composer::new(cx, "Search settings"));
        cx.subscribe(&settings_search, |_, _, ev: &ComposerEvent, cx| {
            if matches!(ev, ComposerEvent::Changed) {
                cx.notify()
            }
        })
        .detach();
        let rename_composer = cx.new(|cx| Composer::new(cx, "Session name"));
        cx.subscribe(&rename_composer, |this, _, ev: &ComposerEvent, cx| {
            if let ComposerEvent::Submit(text) = ev {
                this.finish_rename(text.clone(), cx)
            }
        })
        .detach();
        let search = cx.new(|cx| Composer::new(cx, "Search sessions"));
        cx.subscribe(&search, |this, _, ev: &ComposerEvent, cx| {
            if matches!(ev, ComposerEvent::Changed) {
                this.on_search_changed(cx)
            }
        })
        .detach();
        if let Some(limit) = opts.idle_exit {
            let every = (limit / 4).clamp(Duration::from_secs(1), Duration::from_secs(30));
            cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(every).await;
                if this.update(cx, |this, cx| this.idle_tick(cx)).is_err() {
                    break;
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| loop {
            if this.update(cx, |this, cx| this.refresh_cli_names(cx)).is_err() {
                break;
            }
            cx.background_executor().timer(Duration::from_secs(3)).await;
        })
        .detach();
        // Plan usage: keep countdowns ticking and pick up usage spent elsewhere (other apps, devices, the CLI) by
        // re-reading cswap every 2 minutes. One redraw per 30 s keeps idle CPU near zero.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(30)).await;
            let r = this.update(cx, |this, cx| {
                this.accounts.refresh_if_older(Duration::from_secs(120));
                cx.notify();
            });
            if r.is_err() {
                break;
            }
        })
        .detach();
        window.focus(&composer.focus_handle(cx));

        let mut transcript = Transcript::new(Some(highlighter));
        if opts.load_rows > 0 {
            let t0 = Instant::now();
            for i in 0..opts.load_rows {
                if i % 2 == 0 {
                    transcript.push_user(&format!("Question number {i}: can you show me how this works?"));
                } else {
                    transcript.push_history_text(&sample_md(i));
                }
            }
            eprintln!("[ccx] loaded {} synthetic rows in {:?}", opts.load_rows, t0.elapsed());
        }
        let list = ListState::new(0, ListAlignment::Top, px(800.));
        list.set_scroll_handler(|_, window, _| window.refresh());

        if opts.stats || opts.exit_after.is_some() {
            let o = opts.clone();
            cx.spawn(async move |this, cx| {
                let mut last = (Instant::now(), 0u64);
                loop {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    let Ok(r) = this.read_with(cx, |t, _| (t.renders, t.transcript.items.len())) else { break };
                    if o.stats {
                        let dt = last.0.elapsed().as_secs_f32();
                        eprintln!("[ccx] t={:>5.1}s renders/s={:>5.1} rows={}", o.started.elapsed().as_secs_f32(), (r.0 - last.1) as f32 / dt, r.1);
                        last = (Instant::now(), r.0);
                    }
                    if o.exit_after.is_some_and(|d| o.started.elapsed() >= d) {
                        let _ = cx.update(|cx| cx.quit());
                        break;
                    }
                }
            })
            .detach();
        }

        let live_from = transcript.items.len();
        let mut this = Self {
            transcript,
            list,
            composer,
            deny_composer,
            deny_open: false,
            attachments: Vec::new(),
            pasted: 0,
            previews: HashMap::new(),
            session: None,
            queue,
            accounts: AccountsState::new(waker.clone()),
            worktree: false,
            waker,
            model: MODELS.iter().find(|(_, m)| *m == opts.model.as_deref()).and_then(|(_, m)| *m),
            effort: None,
            ultracode: false,
            mode: opts.mode,
            turn_started: None,
            resizing: None,
            scrolls: Scrolls::default(),
            todos_collapsed: false,
            window_title: String::new(),
            cli_names: HashMap::new(),
            resume: None,
            pending_auto: opts.auto_prompt.clone(),
            renders: 0,
            first_frame_logged: false,
            snap: Vec::new(),
            starts: vec![0],
            menu: None,
            files,
            settings: crate::settings::Settings::load(),
            checkpoints: None,
            turns: 0,
            open_edits: Vec::new(),
            tracked: HashSet::new(),
            scan_from: 0,
            turn_active: false,
            edited: HashMap::new(),
            user_anchors: HashMap::new(),
            rewind: None,
            turn_end: HashMap::new(),
            resume_at: None,
            editing: None,
            edit_composer,
            pop: None,
            cli_defaults: Default::default(),
            thinking_open: HashSet::new(),
            runs_open: HashSet::new(),
            live_from,
            copied: None,
            settings_open: false,
            settings_page: SettingsPage::Appearance,
            settings_search,
            cwd: opts.cwd.clone(),
            env_menu: false,
            envs_loading: false,
            envs: Vec::new(),
            saved: Vec::new(),
            saved_stale: false,
            saved_new: false,
            state: ccx_history::State::default_path().and_then(|p| ccx_history::State::load(&p).ok()).unwrap_or_default(),
            search,
            renaming: None,
            rename_live: false,
            rename_composer,
            session_menu: None,
            show_archived: false,
            search_cancel: Arc::new(AtomicBool::new(false)),
            search_gen: 0,
            searching: false,
            search_hits: Vec::new(),
            all_sessions: None,
            last_active: Instant::now(),
            unread: false,
            tips_key: None,
            tips_static: Vec::new(),
            tips_dismissed: if cfg!(test) { Vec::new() } else { crate::tips::dismissed_path().map(|p| crate::tips::load_dismissed(&p)).unwrap_or_default() },
            tips_open: None,
            tips_closed_at: None,
            uid: 0,
            next_uid: 1,
            parked: Vec::new(),
            confirm_close: None,
            images: Default::default(),
            lightbox: None,
            bg_view: None,
            ask: None,
            ask_other,
            plan: None,
            plan_feedback,
            limit: None,
            outbox: Default::default(),
            drafts: if cfg!(test) { Default::default() } else { ccx_history::Drafts::default_path().map(|p| ccx_history::Drafts::load(&p)).unwrap_or_default() },
            drafts_flush_pending: false,
            shell: Default::default(),
            improve: improve::Improve::load(),
            max_live: std::env::var("CCX_MAX_LIVE").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0).unwrap_or(4),
            hot: HotState { building: false, stamp: std::time::SystemTime::now(), fixes: 0, bounds: None },
            opts,
        };
        if !cfg!(test) {
            // Model and mode come in through `opts` (main.rs applies the saved ones unless flags override them).
            this.effort = EFFORTS.iter().find_map(|(_, e, _)| e.filter(|e| this.settings.effort.as_deref() == Some(*e)));
            this.ultracode = this.settings.ultracode;
        }
        this.refresh_saved(cx);
        this.init_shell(window, cx);
        this.load_draft(cx);
        if let Some(id) = this.opts.resume_session.clone() {
            this.restore_session(id, cx);
        }
        this
    }

    // ---- session control -----------------------------------------------------------------------------------------

    fn busy(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_busy())
    }

    fn ensure_session(&mut self) -> bool {
        if self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return true;
        }
        if !self.make_room() {
            self.transcript.push_notice(Notice::Error(format!("{} sessions are already running and none is idle. Wait for one to finish or close it, then try again.", self.max_live)));
            return false;
        }
        let resume = self.resume.take().or_else(|| self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()));
        let mut cfg = SessionConfig::new(&self.opts.claude, &self.cwd);
        cfg.model = self.model.map(str::to_owned);
        cfg.effort = self.effort.map(str::to_owned);
        cfg.ultracode = self.ultracode;
        cfg.thinking_display = self.settings.thinking_summaries.then(|| "summarized".to_owned());
        cfg.append_system_prompt = self.settings.efficiency.then(|| crate::efficiency::PROMPT.to_owned());
        cfg.permission_mode = self.mode;
        cfg.resume = resume;
        cfg.worktree = self.worktree && cfg.resume.is_none() && in_git_repo(&self.cwd);
        cfg.resume_at = self.resume_at.take().filter(|_| cfg.resume.is_some());
        // settings.json variables first, so `--env` and mock options override them.
        cfg.env = self.settings.env.iter().map(|(k, v)| (k.into(), v.into())).chain(self.opts.env.iter().cloned()).collect();
        // A fresh queue per process: late events from a replaced process can never reach the new transcript.
        let w = self.waker.clone();
        self.queue = EventQueue::new(move || w.wake());
        match Session::start(cfg, self.queue.clone()) {
            Ok(s) => {
                let _ = s.initialize(); // slash command list for the `/` menu
                // Remote Control was on for this session (or turned on before it started): turn it on in the new process.
                if self.transcript.remote.wanted {
                    match s.set_remote_control(true) {
                        Ok(id) => self.transcript.remote.requested(id, true),
                        Err(e) => self.transcript.remote.error = Some(format!("Could not turn on Remote Control: {e}")),
                    }
                }
                self.session = Some(s);
                true
            }
            Err(e) => {
                self.transcript.push_notice(Notice::Error(format!("Could not start `{}`: {e}", self.opts.claude.display())));
                false
            }
        }
    }

    /// Turn Remote Control on or off. With no live process the choice is kept and applied when the session starts
    /// (the process is spawned on the first message), and again whenever it is respawned.
    fn toggle_remote(&mut self, cx: &mut Context<Self>) {
        let on = !self.transcript.remote.wanted;
        match self.session.as_ref().filter(|s| s.is_alive()) {
            Some(s) => match s.set_remote_control(on) {
                Ok(id) => self.transcript.remote.requested(id, on),
                Err(e) => self.transcript.remote.error = Some(format!("Could not change Remote Control: {e}")),
            },
            None => {
                self.transcript.remote.wanted = on;
                self.transcript.remote.error = None;
            }
        }
        cx.notify();
    }

    /// Environment card row: Remote Control switch, its state, the link to continue elsewhere and any error.
    fn remote_row(&self, cx: &mut Context<Self>) -> Div {
        let rc = &self.transcript.remote;
        let on = rc.wanted;
        let color = match rc.state.as_str() {
            "connected" => theme::ok(),
            "failed" => theme::danger(),
            _ => theme::dim(),
        };
        let switch = ui::button("remote-toggle", if on { "Turn off" } else { "Turn on" }, if on { ui::Kind::Secondary } else { ui::Kind::Ghost })
            .text_xs()
            .tooltip(ui::tip("Continue this session from claude.ai or the Claude phone app"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_remote(cx)));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().flex().flex_col().min_w_0().child(div().text_color(theme::dim()).child("Remote control")).child(div().text_color(color).child(rc.label())))
                    .child(switch),
            )
            .children(rc.url.clone().filter(|_| on).map(|url| {
                let (open, copy) = (url.clone(), url.clone());
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("remote-url")
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(theme::accent())
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(url)
                            .on_click(move |_, _, cx| cx.open_url(&open)),
                    )
                    .child(ui::button("remote-copy", "⧉", ui::Kind::Ghost).text_xs().tooltip(ui::tip("Copy link")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))))
            }))
            .children(rc.error.clone().map(|e| div().text_color(theme::danger()).child(e)))
    }

    fn submit(&mut self, text: String, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if !self.ensure_session() {
            cx.notify();
            return;
        }
        self.last_active = Instant::now();
        self.drafts_on_send();
        self.outbox.result_ok = None;
        ccx_log::info!("submit uid={} chars={} attachments={} turn={}", self.uid, text.chars().count(), self.attachments.len(), self.turns + 1);
        self.turns += 1;
        self.turn_active = true;
        self.turn_started = Some(Instant::now());
        let anchor = format!("u{}", self.turns);
        if let Some(cp) = self.checkpoints_mut() {
            if let Err(e) = cp.begin(&anchor) {
                ccx_log::warn!("checkpoint begin failed: {e}");
            }
        }
        let paths = std::mem::take(&mut self.attachments);
        let prepared = crate::attach::prepare(&text, &paths);
        let shown = if paths.is_empty() { text.clone() } else { format!("{text}
📎 {}", paths.iter().map(Attachment::name).collect::<Vec<_>>().join(", ")) };
        self.user_anchors.insert(self.transcript.items.len(), anchor);
        self.transcript.push_user(&shown);
        for s in &prepared.skipped {
            self.transcript.push_notice(Notice::Error(format!("Not attached: {s}")));
        }
        if let Some(s) = &self.session {
            if let Err(e) = s.send_user_with_images(&prepared.text, &prepared.images) {
                self.transcript.push_notice(Notice::Error(format!("Send failed: {e}")));
            }
        }
        self.request_title(&text);
        cx.notify();
    }

    /// Queue files for the next message (duplicates ignored).
    fn add_attachments(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        for p in paths {
            let a = Attachment::Path(p);
            if !self.attachments.contains(&a) {
                self.attachments.push(a);
            }
        }
        cx.notify();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| this.add_attachments(paths, cx));
            }
        })
        .detach();
    }

    fn attachment_chips(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.attachments.is_empty() {
            return None;
        }
        let chips = self.attachments.iter().enumerate().map(|(i, p)| {
            let (glyph, color) = if p.is_image() { ("◩", theme::link()) } else { ("▤", theme::accent()) };
            ui::enter(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .pl_1()
                    .pr(px(2.))
                    .py(px(2.))
                    .rounded_lg()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .text_xs()
                    .child(ui::glyph_tile(glyph, color, 18.))
                    .child(div().max_w(px(220.)).truncate().child(p.name()))
                    .child(
                        div()
                            .id(("rm-attach", i))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(theme::dim())
                            .hover(|s| s.bg(theme::danger().opacity(0.15)).text_color(theme::danger()))
                            .child("×")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.attachments.len() {
                                    this.attachments.remove(i);
                                }
                                cx.notify();
                            })),
                    ),
                ("attach-in", i),
                220,
                4.,
            )
        });
        Some(div().w_full().flex().flex_wrap().gap_1p5().children(chips))
    }

    /// Stop the turn. Every pending permission card is denied first, so nothing can run after the stop.
    fn interrupt(&mut self, cx: &mut Context<Self>) {
        ccx_log::info!("interrupt requested (busy={}, pending permissions={})", self.busy(), self.transcript.permissions.len());
        self.outbox_on_interrupt();
        let pending = self.transcript.take_all_permissions();
        self.deny_open = false;
        if let Some(s) = self.session.as_ref().filter(|s| s.is_busy()) {
            for p in &pending {
                let _ = s.deny_tool(&p.request_id, "Interrupted by the user.");
            }
            let _ = s.interrupt();
        }
        cx.notify();
    }

    /// Save the composer's model / effort / Ultracode / mode so new sessions and the next launch start with them.
    fn remember_choices(&mut self) {
        let s = &mut self.settings;
        (s.model, s.effort, s.ultracode, s.mode) = (self.model.map(str::to_owned), self.effort.map(str::to_owned), self.ultracode, self.mode);
        if !cfg!(test) {
            self.settings.save();
        }
    }

    /// Model and permission mode are spawn-time flags: change them by restarting with `--resume` on the next send.
    fn restart_for_settings(&mut self, cx: &mut Context<Self>) {
        let id = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty());
        if self.session.take().is_some() {
            self.resume = id;
            self.transcript.permissions.clear();
        }
        cx.notify();
    }

    fn set_model(&mut self, m: Option<&'static str>, cx: &mut Context<Self>) {
        if self.busy() || self.model == m {
            return;
        }
        self.model = m;
        self.remember_choices();
        // Live change when possible (no restart); "default" has no alias to send, so that one respawns.
        let live = match (m, self.session.as_ref().filter(|s| s.is_alive())) {
            (Some(name), Some(s)) => s.set_model(name).is_ok(),
            (_, None) => true, // nothing running: the next spawn picks it up
            _ => false,
        };
        if live {
            cx.notify();
        } else {
            self.restart_for_settings(cx);
        }
    }

    /// Effort and Ultracode are spawn-time settings: change them by restarting with `--resume` on the next send.
    fn set_effort(&mut self, e: Option<&'static str>, cx: &mut Context<Self>) {
        if self.busy() || self.effort == e {
            return;
        }
        self.effort = e;
        self.remember_choices();
        self.restart_for_settings(cx);
    }

    fn toggle_ultracode(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.ultracode = !self.ultracode;
        self.remember_choices();
        self.restart_for_settings(cx);
    }

    /// Allowed mid-turn, like Claude Code's Shift+Tab: the control request applies to the running process. A failed
    /// write mid-turn keeps the old mode instead of respawning, which would kill the turn.
    fn set_mode(&mut self, m: PermissionMode, cx: &mut Context<Self>) {
        if self.mode == m {
            return;
        }
        let busy = self.busy();
        let live = self.session.as_ref().filter(|s| s.is_alive()).is_none_or(|s| s.set_permission_mode(m).is_ok());
        ccx_log::info!("permission mode -> {} (busy={busy}, live={live})", m.as_str());
        if !live && busy {
            self.transcript.push_notice(Notice::Error("Could not change the permission mode while Claude is working. Try again when the turn ends.".into()));
            cx.notify();
            return;
        }
        self.mode = m;
        self.remember_choices();
        if live {
            cx.notify();
        } else {
            self.restart_for_settings(cx);
        }
    }

    /// The session's checkpoint store, opened on first use under `%APPDATA%\ccx\checkpoints\<session id>`.
    /// `None` until the CLI has reported a session id (or when the store cannot be opened).
    fn checkpoints_mut(&mut self) -> Option<&mut Checkpoints> {
        if self.checkpoints.is_none() {
            let id = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty())?;
            let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            match Checkpoints::open(base.join("ccx").join("checkpoints").join(id)) {
                Ok(c) => self.checkpoints = Some(c),
                Err(e) => {
                    ccx_log::warn!("checkpoints unavailable: {e}");
                    return None;
                }
            }
        }
        self.checkpoints.as_mut()
    }

    /// Snapshot the files an edit tool call is about to change (once per tool call).
    fn track_edit(&mut self, tool_id: &str, name: &str, input: &Value) {
        let paths = edit_paths(name, input, &self.cwd);
        if paths.is_empty() || !self.tracked.insert(tool_id.to_owned()) {
            return;
        }
        if let Some(cp) = self.checkpoints_mut() {
            for p in &paths {
                if let Err(e) = cp.track(p) {
                    ccx_log::warn!("could not snapshot {}: {e}", p.display());
                }
            }
            self.open_edits.push((tool_id.to_owned(), paths));
        }
    }

    /// Per frame: snapshot edit tools whose input just completed (covers modes that never ask), and record the
    /// resulting file state once a tool has a result.
    fn sync_checkpoints(&mut self) {
        let mut scan_end = self.scan_from;
        let mut stalled = false;
        for ix in self.scan_from..self.transcript.items.len() {
            if let Item::Tool(t) = &self.transcript.items[ix] {
                match &t.input {
                    // Already-tracked calls (everything after a stalled one is revisited each frame) cost a lookup only.
                    Some(inp) if matches!(t.name.as_str(), "Edit" | "MultiEdit" | "Write" | "NotebookEdit") && !self.tracked.contains(t.id.as_str()) => {
                        let (id, name, inp) = (t.id.clone(), t.name.clone(), inp.clone());
                        self.track_edit(&id, &name, &inp);
                    }
                    Some(_) => {}
                    None => stalled = true, // input still streaming: look again next frame
                }
            }
            if !stalled {
                scan_end = ix + 1;
            }
        }
        self.scan_from = scan_end;
        let done: Vec<usize> = self
            .open_edits
            .iter()
            .enumerate()
            .filter(|(_, (id, _))| self.transcript.items.iter().rev().take(64).any(|it| matches!(it, Item::Tool(t) if &t.id == id && !matches!(t.status, ToolStatus::Running | ToolStatus::AwaitingPermission))))
            .map(|(i, _)| i)
            .collect();
        for i in done.into_iter().rev() {
            let (_, paths) = self.open_edits.remove(i);
            if let Some(cp) = self.checkpoints.as_mut() {
                for p in paths {
                    let _ = cp.finish(&p);
                }
            }
        }
    }

    /// The turn ended: record final file states and, if any file really changed, add the Edited-files card.
    fn finalize_turn(&mut self) {
        self.turn_active = false;
        self.saved_stale = true;
        let anchor = format!("u{}", self.turns);
        for (_, paths) in std::mem::take(&mut self.open_edits) {
            if let Some(cp) = self.checkpoints.as_mut() {
                for p in paths {
                    let _ = cp.finish(&p);
                }
            }
        }
        let Some(cp) = self.checkpoints.as_ref() else { return };
        let files: Vec<(PathBuf, usize, usize)> = cp
            .files_of(&anchor)
            .into_iter()
            .filter(|f| f.after.as_ref().is_some_and(|a| *a != f.before))
            .map(|f| {
                let old = cp.read_text(&f.before).unwrap_or_default();
                let new = f.after.as_ref().and_then(|a| cp.read_text(a)).unwrap_or_default();
                let d = diff_text(&old, &new, 0);
                (f.path.clone(), d.added, d.removed)
            })
            .collect();
        if !files.is_empty() {
            self.edited.insert(anchor.clone(), EditedCard { files, state: CardState::Ready });
            self.transcript.push_edited(&anchor);
        }
    }

    /// Undo click on a card. First click restores clean files and, if some changed since, asks before overwriting.
    fn undo_edits(&mut self, anchor: &str, item_ix: usize, force: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(cp) = self.checkpoints.as_ref() else { return };
        let plan = cp.plan_undo(anchor, None);
        let conflicts: Vec<PathBuf> = plan.conflicts().iter().map(|a| a.path.clone()).collect();
        let state = if !conflicts.is_empty() && !force {
            CardState::Conflict(conflicts)
        } else {
            let overwrite: HashSet<PathBuf> = if force { conflicts.into_iter().collect() } else { HashSet::new() };
            let out = cp.apply(&plan, &overwrite);
            if let Some((p, e)) = out.failed.first() {
                CardState::Failed(format!("Could not restore {}: {e}", p.display()))
            } else {
                CardState::Undone { restored: out.restored.len(), kept: out.skipped_conflict.len() }
            }
        };
        if let Some(c) = self.edited.get_mut(anchor) {
            c.state = state;
        }
        self.transcript.touch_item(item_ix);
        cx.notify();
    }

    fn edited_card(&self, item_ix: usize, anchor: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(card) = self.edited.get(anchor) else { return div().into_any_element() };
        let n = card.files.len();
        let (add, rem) = card.files.iter().fold((0, 0), |a, f| (a.0 + f.1, a.1 + f.2));
        let name = |p: &PathBuf| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string();
        let a1 = anchor.to_owned();
        let a2 = anchor.to_owned();
        let undo = |label: &str, force: bool, a: String, cx: &mut Context<Self>| {
            ui::button(("undo", item_ix), label.to_owned(), Kind::Secondary).text_xs().py(px(2.)).on_click(cx.listener(move |this, _, _, cx| this.undo_edits(&a, item_ix, force, cx)))
        };
        let (note, action): (Option<(String, Hsla)>, Option<Stateful<Div>>) = match &card.state {
            CardState::Rewound => (Some(("Rewound: files restored to an earlier message".to_owned(), theme::dim())), None),
            CardState::Ready => (None, Some(undo("↶ Undo", false, a1, cx))),
            CardState::Conflict(ps) => (
                Some((format!("Changed since Claude wrote {}: {}", if ps.len() == 1 { "it" } else { "them" }, ps.iter().map(&name).collect::<Vec<_>>().join(", ")), theme::warn())),
                Some(undo("Overwrite anyway", true, a2, cx)),
            ),
            CardState::Undone { restored, kept } => (
                Some((format!("✓ Restored {restored} file{}{}", if *restored == 1 { "" } else { "s" }, if *kept > 0 { format!(", kept {kept} you changed") } else { String::new() }), theme::ok())),
                None,
            ),
            CardState::Failed(m) => (Some((m.clone(), theme::danger())), Some(undo("Retry", false, a1, cx))),
        };
        let split = |a: usize, r: usize, w: f32| {
            let f = if a + r == 0 { 0.5 } else { a as f32 / (a + r) as f32 };
            div().flex_none().w(px(w)).h(px(4.)).flex().rounded_full().overflow_hidden().bg(theme::danger().opacity(0.8)).child(div().h_full().w(relative(f)).bg(theme::ok()))
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1p5()
            .px_3()
            .py_2p5()
            .rounded_xl()
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(22.)).flex_none().flex().justify_center().text_color(theme::dim()).child("✎"))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(format!("Edited {n} file{}", if n == 1 { "" } else { "s" })))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py(px(1.))
                            .rounded_full()
                            .bg(theme::code_bg())
                            .text_xs()
                            .font_family(ui::MONO)
                            .child(div().text_color(theme::ok()).child(format!("+{add}")))
                            .child(div().text_color(theme::danger()).child(format!("−{rem}")))
                            .child(split(add, rem, 36.)),
                    )
                    .children(action),
            )
            .children(card.files.iter().map(|(p, a, r)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(30.))
                    .text_xs()
                    .child(div().flex_1().min_w_0().truncate().font_family(ui::MONO).text_color(theme::dim()).child(name(p)))
                    .child(div().w(px(34.)).text_right().font_family(ui::MONO).text_color(theme::ok()).child(format!("+{a}")))
                    .child(div().w(px(34.)).text_right().font_family(ui::MONO).text_color(theme::danger()).child(format!("−{r}")))
            }))
            .children(note.map(|(t, c)| div().pl(px(30.)).text_xs().text_color(c).child(t)))
            .into_any_element()
    }

    fn open_rewind(&mut self, anchor: &str, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let messages = self.anchor_item(anchor).map_or(0, |ix| self.transcript.items[ix..].iter().filter(|i| matches!(i, Item::User { .. } | Item::Text { nested: false, .. })).count());
        let (changing, conflicts, cannot) = match self.checkpoints.as_ref() {
            Some(cp) => {
                let plan = cp.plan_rewind(anchor);
                (plan.changing(), plan.conflicts().iter().map(|a| a.path.clone()).collect(), plan.actions.iter().filter(|a| a.status == Status::CannotRestore).count())
            }
            None => (0, Vec::new(), 0),
        };
        self.rewind = Some(RewindMenu { anchor: anchor.to_owned(), changing, conflicts, cannot, messages, confirm: None, done: None });
        cx.notify();
    }

    /// Restore files to just before the rewind message. `overwrite` also replaces files changed since Claude wrote them.
    fn apply_rewind(&mut self, overwrite: bool, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let (Some(menu), Some(cp)) = (self.rewind.as_mut(), self.checkpoints.as_ref()) else { return };
        let plan = cp.plan_rewind(&menu.anchor);
        let ow: HashSet<PathBuf> = if overwrite { menu.conflicts.iter().cloned().collect() } else { HashSet::new() };
        let out = cp.apply(&plan, &ow);
        let mut msg = format!("Restored {} file{}", out.restored.len(), if out.restored.len() == 1 { "" } else { "s" });
        if !out.skipped_conflict.is_empty() {
            msg.push_str(&format!(", kept {} you changed", out.skipped_conflict.len()));
        }
        if let Some((p, e)) = out.failed.first() {
            msg.push_str(&format!("; could not restore {}: {e}", p.display()));
        }
        let from: u64 = menu.anchor.trim_start_matches('u').parse().unwrap_or(u64::MAX);
        menu.done = Some(msg);
        // Cards for this turn and later ones no longer describe the disk.
        let stale: Vec<(usize, String)> = self
            .transcript
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it {
                Item::Edited { anchor } if anchor.trim_start_matches('u').parse::<u64>().is_ok_and(|n| n >= from) => Some((i, anchor.clone())),
                _ => None,
            })
            .collect();
        for (i, a) in stale {
            if let Some(c) = self.edited.get_mut(&a) {
                c.state = CardState::Rewound;
            }
            self.transcript.touch_item(i);
        }
        cx.notify();
    }

    fn anchor_item(&self, anchor: &str) -> Option<usize> {
        self.user_anchors.iter().find_map(|(ix, a)| (a == anchor).then_some(*ix))
    }

    fn confirm_rewind(&mut self, files: bool, cx: &mut Context<Self>) {
        if let Some(m) = self.rewind.as_mut() {
            m.confirm = Some(files);
        }
        cx.notify();
    }

    fn run_conversation_rewind(&mut self, files: bool, cx: &mut Context<Self>) {
        let Some(anchor) = self.rewind.as_ref().map(|m| m.anchor.clone()) else { return };
        match self.rewind_conversation(&anchor, files) {
            Ok(note) => {
                self.rewind = None;
                self.transcript.push_notice(Notice::Info(note));
            }
            Err(e) => {
                if let Some(m) = self.rewind.as_mut() {
                    m.confirm = None;
                    m.done = Some(e);
                }
            }
        }
        cx.notify();
    }

    /// Drop the conversation from message `anchor` on: restore files (optional, never over your own changes), cut the
    /// rows, forget the later checkpoints, and arrange for the next spawn to fork the session just before that message.
    fn rewind_conversation(&mut self, anchor: &str, files: bool) -> Result<String, String> {
        if self.busy() {
            return Err("Wait for the turn to finish first.".into());
        }
        let n: u64 = anchor.trim_start_matches('u').parse().map_err(|_| "Unknown message.".to_owned())?;
        let ix = self.anchor_item(anchor).ok_or("This message is not part of this session's checkpoints.")?;
        // Where the CLI continues from: the last assistant message of the latest earlier turn that had one.
        let at = (1..n).rev().find_map(|k| self.turn_end.get(&k).cloned());
        let sid = self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty());
        if at.is_some() && sid.is_none() {
            return Err("No session id yet, so the conversation cannot be forked.".into());
        }
        let mut note = format!("Conversation rewound to before message {n}");
        if files {
            if let Some(cp) = self.checkpoints.as_ref() {
                let out = cp.apply(&cp.plan_rewind(anchor), &HashSet::new());
                note.push_str(&format!("; restored {} file{}", out.restored.len(), if out.restored.len() == 1 { "" } else { "s" }));
                if !out.skipped_conflict.is_empty() {
                    note.push_str(&format!(", kept {} you changed", out.skipped_conflict.len()));
                }
            }
        }
        if let Some(cp) = self.checkpoints.as_mut() {
            let _ = cp.truncate_from(anchor);
            let _ = cp.gc();
        }
        // Stop the old process and ignore anything it still has queued.
        self.session = None;
        let w = self.waker.clone();
        self.queue = EventQueue::new(move || w.wake());
        self.transcript.truncate_items(ix);
        self.user_anchors.retain(|k, _| *k < ix);
        self.edited.retain(|a, _| a.trim_start_matches('u').parse::<u64>().is_ok_and(|k| k < n));
        self.turn_end.retain(|k, _| *k < n);
        self.open_edits.clear();
        self.scan_from = self.scan_from.min(ix);
        self.turns = n - 1;
        self.turn_active = false;
        self.deny_open = false;
        match at {
            Some(u) => {
                self.resume = sid;
                self.resume_at = Some(u);
            }
            None => {
                // Rewinding to before the first message: a brand-new session.
                self.resume = None;
                self.resume_at = None;
                self.transcript.init = None;
            }
        }
        Ok(note)
    }

    fn open_edit(&mut self, anchor: &str, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.rewind = None;
        self.editing = Some(EditState { anchor: anchor.to_owned(), restore_files: true });
        self.edit_composer.update(cx, |c, cx| c.set_text(text, cx));
        w.focus(&self.edit_composer.focus_handle(cx));
        cx.notify();
    }

    /// Save and resend: the conversation continues from just before the edited message, with the new text.
    fn save_edit(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(e) = self.editing.as_ref() else { return };
        if text.is_empty() || self.busy() {
            return;
        }
        let (anchor, files) = (e.anchor.clone(), e.restore_files);
        match self.rewind_conversation(&anchor, files) {
            Ok(note) => {
                self.editing = None;
                self.edit_composer.update(cx, |c, cx| c.clear(cx));
                self.transcript.push_notice(Notice::Info(note));
                self.submit(text, cx);
            }
            Err(msg) => self.transcript.push_notice(Notice::Error(msg)),
        }
        cx.notify();
    }

    fn edit_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let e = self.editing.as_ref()?;
        let on = e.restore_files;
        let toggle = div()
            .id("edit-files")
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py(px(3.))
            .rounded_lg()
            .text_xs()
            .cursor_pointer()
            .text_color(if on { theme::text() } else { theme::dim() })
            .hover(|s| s.bg(theme::surface()))
            .child(switch(on))
            .child("Restore files Claude changed")
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editing.as_mut() {
                    e.restore_files = !e.restore_files;
                }
                cx.notify();
            }));
        Some(bottom_card(
            self.settings.width.px(),
            "edit-in",
            theme::accent(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Edit message"))
                .child(div().text_xs().text_color(theme::dim()).child("Everything after this message is dropped and the conversation continues from before it, in a forked session. Files you changed yourself are never overwritten."))
                .child(div().w_full().px_3().py_2().rounded_lg().bg(theme::code_bg()).border_1().border_color(theme::border()).child(self.edit_composer.clone()))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(ui::button("edit-save", "Save and resend", Kind::Primary).on_click(cx.listener(|this, _, _, cx| {
                            let t = this.edit_composer.read(cx).text().trim().to_owned();
                            this.save_edit(t, cx)
                        })))
                        .child(ui::button("edit-cancel", "Cancel", Kind::Secondary).on_click(cx.listener(|this, _, w, cx| {
                            this.editing = None;
                            w.focus(&this.composer.focus_handle(cx));
                            cx.notify();
                        })))
                        .child(div().flex_1())
                        .child(toggle),
                ),
        ))
    }

    fn rewind_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.rewind.as_ref()?;
        let n = m.conflicts.len();
        let name = |p: &PathBuf| p.strip_prefix(&self.cwd).unwrap_or(p).display().to_string();
        let summary = match (&m.done, m.changing) {
            (Some(d), _) => d.clone(),
            (None, 0) => "No file changes to restore after this message.".to_owned(),
            (None, c) => format!("{c} file{} will be restored to how {} was before this message.", if c == 1 { "" } else { "s" }, if c == 1 { "it" } else { "they" }),
        };
        let mut row = div().flex().flex_wrap().items_center().gap_2();
        if let (None, Some(files)) = (&m.done, m.confirm) {
            let ask = format!(
                "{}{} message{} will be removed from this conversation. Continue?",
                if files { format!("{} file{} will be restored, ", m.changing, if m.changing == 1 { "" } else { "s" }) } else { String::new() },
                m.messages,
                if m.messages == 1 { "" } else { "s" }
            );
            row = row
                .child(div().w_full().text_sm().text_color(theme::warn()).child(ask))
                .child(ui::button("rw-ok", "Confirm", Kind::Danger).on_click(cx.listener(move |this, _, _, cx| this.run_conversation_rewind(files, cx))))
                .child(ui::button("rw-back", "Back", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(m) = this.rewind.as_mut() {
                        m.confirm = None;
                    }
                    cx.notify();
                })));
        } else if m.done.is_none() {
            if m.changing > 0 {
                row = row.child(ui::button("rw-files", if n > 0 { "Restore files, keep my changes" } else { "Restore files" }, Kind::Primary).on_click(cx.listener(|this, _, _, cx| this.apply_rewind(false, cx))));
                if n > 0 {
                    row = row.child(ui::button("rw-force", format!("Restore all, overwrite {n} changed"), Kind::Danger).on_click(cx.listener(|this, _, _, cx| this.apply_rewind(true, cx))));
                }
            }
            row = row
                .child(ui::button("rw-conv", "Restore conversation", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| this.confirm_rewind(false, cx))))
                .child(ui::button("rw-both", "Restore both", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| this.confirm_rewind(true, cx))));
        }
        if m.confirm.is_none() || m.done.is_some() {
            row = row.child(ui::button("rw-close", if m.done.is_some() { "Close" } else { "Cancel" }, Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                this.rewind = None;
                cx.notify();
            })));
        }
        Some(bottom_card(
            self.settings.width.px(),
            "rewind-in",
            theme::accent(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Rewind to this message"))
                .child(div().text_sm().child(summary))
                .children((n > 0 && m.done.is_none()).then(|| div().text_xs().text_color(theme::warn()).child(format!("Changed since Claude wrote them: {}", m.conflicts.iter().map(&name).collect::<Vec<_>>().join(", ")))))
                .children((m.cannot > 0).then(|| div().text_xs().text_color(theme::warn()).child(format!("{} file{} too large to snapshot and cannot be restored.", m.cannot, if m.cannot == 1 { " is" } else { "s are" }))))
                .children(m.done.is_none().then(|| div().text_xs().text_color(theme::dim()).child("Restoring the conversation continues in a new forked session; the original stays in your history. Edits made by Bash commands are not tracked.")))
                .child(row),
        ))
    }

    fn answer_permission(&mut self, d: Decision, cx: &mut Context<Self>) {
        let Some(p) = self.transcript.permissions.first().cloned() else { return };
        ccx_log::info!("permission answered tool={} request={} decision={}", p.tool_name, p.request_id, match &d { Decision::Allow => "allow", Decision::AllowWith(_) => "allow-with", Decision::AllowForSession => "allow-session", Decision::AllowSetMode(_) => "allow-set-mode", Decision::Deny(_) => "deny" });
        // Snapshot before the allow goes out: after it the tool may run at once.
        if !matches!(d, Decision::Deny(_)) {
            self.track_edit(&p.tool_use_id, &p.tool_name, &p.input);
        }
        self.transcript.resolve_permission(&p.request_id);
        self.deny_open = false;
        if let Some(s) = &self.session {
            let r = match &d {
                Decision::Allow => s.allow_tool(&p.request_id, &p.input),
                Decision::AllowWith(v) => s.allow_tool(&p.request_id, v),
                Decision::AllowForSession => s.allow_tool_for_session(&p.request_id, &p.input, &p.suggestions),
                Decision::AllowSetMode(m) => s.allow_tool_for_session(&p.request_id, &p.input, &[plan::set_mode_update(*m)]),
                Decision::Deny(m) => s.deny_tool(&p.request_id, if m.is_empty() { DENY_DEFAULT } else { m }),
            };
            if let Err(e) = r {
                self.transcript.push_notice(Notice::Error(format!("Could not send the decision: {e}")));
            }
        }
        if let Decision::AllowSetMode(m) = d {
            // Plan approved: the CLI leaves plan mode for the chosen one; keep the picker (and the remembered choice) in step.
            self.mode = m;
            self.remember_choices();
        }
        if matches!(d, Decision::AllowForSession) {
            // The CLI now runs in the mode the user just chose; show it rather than let the picker disagree.
            for m in p.suggestions.iter().filter_map(suggestion_mode).filter_map(PermissionMode::from_str) {
                self.mode = m;
            }
        }
        self.deny_composer.update(cx, |c, cx| c.clear(cx));
        cx.notify();
    }

    /// Diff for an Edit/Write/MultiEdit input, cached per tool call.
    fn preview(&mut self, id: &str, name: &str, input: &Value) -> Option<Rc<EditPreview>> {
        self.previews.entry(id.to_owned()).or_insert_with(|| preview_for_tool(name, input).map(Rc::new)).clone()
    }

    /// Once per frame: take everything the reader threads queued, apply it, and sync the list with one `splice`.
    fn pump(&mut self, cx: &mut Context<Self>) {
        self.pump_accounts();
        if let Some(p) = self.pending_auto.take() {
            self.submit(p, cx);
        }
        let was_active = self.turn_active;
        self.pump_session();
        let ended = was_active && !self.turn_active;
        self.pump_parked();
        self.drain_outboxes(cx);
        self.shell_tick();
        self.limit_tick(cx);
        if std::mem::take(&mut self.saved_new) {
            self.saved_stale = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(1500)).await;
                let _ = this.update(cx, |t, cx| t.refresh_saved(cx));
            })
            .detach();
        }
        if std::mem::take(&mut self.saved_stale) {
            self.refresh_saved(cx);
        }
        if ended {
            // A turn spent usage: re-read cswap too (live figures already arrived via `rate_limit_event`).
            self.accounts.refresh_if_older(Duration::from_secs(30));
            self.hot_check(cx);
        }
    }

    /// Drain the parked sessions too: events must not pile up, and a background turn keeps going. Each one is swapped
    /// in for the duration of the call, so it runs exactly the code the visible session runs.
    fn pump_parked(&mut self) {
        if self.parked.is_empty() {
            return;
        }
        let mut parked = std::mem::take(&mut self.parked);
        for p in parked.iter_mut() {
            swap_live!(self, p);
            let was = self.turn_active;
            self.pump_session();
            // A background turn ended: the sidebar shows an unread dot until the user opens the session.
            if was && !self.turn_active {
                self.unread = true;
            }
            swap_live!(self, p);
        }
        self.parked = parked;
    }

    /// The per-session half of `pump`: apply queued events, sync checkpoints, finish the turn, splice the list.
    fn pump_session(&mut self) {
        let had_id = self.transcript.init.as_ref().is_some_and(|i| !i.session_id.is_empty());
        for ev in self.queue.drain() {
            self.last_active = Instant::now();
            if let SessionEvent::Proto(p) = &ev {
                if let (Event::Assistant(_), None, Some(u)) = (&p.event, &p.parent_tool_use_id, &p.uuid) {
                    self.turn_end.insert(self.turns, u.clone());
                }
                // Plan usage is per account: any session's figures update the panel at once, except a session that
                // still runs under the previous account after a switch.
                if let Event::RateLimit(r) = &p.event {
                    if !self.accounts.on_old_account(self.uid) {
                        self.accounts.observe(r);
                    }
                }
            }
            self.outbox_observe(&ev);
            self.transcript.apply(&ev);
        }
        if !had_id && self.transcript.init.as_ref().is_some_and(|i| !i.session_id.is_empty()) {
            self.saved_new = true;
        }
        self.sync_checkpoints();
        if self.turn_active && !self.busy() {
            self.finalize_turn();
            self.outbox.ended = true;
        }
        self.limit_observe();
        self.restart_if_due();
        if let Some(s) = self.transcript.end_frame() {
            let mut d = s.old.start;
            // A new tool row can add the run caption to the tool row before it: re-measure that one too.
            if d < self.transcript.items.len() && matches!(self.transcript.items[d], Item::Tool(_)) {
                while d > 0 && matches!(self.transcript.items[d - 1], Item::Tool(_) | Item::Thinking { .. }) {
                    d -= 1;
                }
            }
            let old_total = *self.starts.last().unwrap();
            // Committed blocks of the first dirty text item never change; keep their measured rows.
            let keep = match (self.snap.get(d), self.transcript.items.get(d)) {
                (Some(&(rows, committed)), Some(Item::Text { .. })) => committed.min(rows),
                _ => 0,
            };
            // The old last row carried the tail padding; re-measure it too.
            let from = (self.starts.get(d).copied().unwrap_or(old_total) + keep).min(old_total.saturating_sub(1));
            self.snap.truncate(d);
            self.starts.truncate(d + 1);
            for it in &self.transcript.items[d..] {
                let r = rows_for(it);
                self.snap.push(r);
                self.starts.push(self.starts.last().unwrap() + r.0);
            }
            let new_total = *self.starts.last().unwrap();
            // Top-aligned lists don't follow the tail by themselves: keep following if we were at the bottom.
            let at_end = self.list.max_offset_for_scrollbar().height + self.list.scroll_px_offset_for_scrollbar().y <= px(4.);
            self.list.splice(from..old_total, new_total - from);
            if at_end {
                self.list.scroll_to(ListOffset { item_ix: usize::MAX, offset_in_item: px(0.) });
            }
        }
    }

    // ---- rendering -----------------------------------------------------------------------------------------------

    fn render_row(&mut self, ix: usize, _w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let item_ix = self.starts.partition_point(|&s| s <= ix) - 1;
        let block_ix = ix - self.starts[item_ix];
        // Cached per tool call; the cache hit path allocates nothing (no input JSON clone, no id String).
        let preview = match &self.transcript.items[item_ix] {
            Item::Tool(t) if t.expanded => match (self.previews.get(t.id.as_str()), &t.input) {
                (Some(p), _) => p.clone(),
                (None, Some(input)) => {
                    let p = preview_for_tool(&t.name, input).map(Rc::new);
                    self.previews.insert(t.id.clone(), p.clone());
                    p
                }
                (None, None) => None,
            },
            _ => None,
        };
        if self.tool_hidden(item_ix) {
            return div().into_any_element();
        }
        let inner: AnyElement = match &self.transcript.items[item_ix] {
            Item::User { text } => {
                let anchor = self.user_anchors.get(&item_ix).cloned();
                let g = format!("user-{item_ix}");
                let copied = self.copied.is_some_and(|(i, t)| i == item_ix && t.elapsed() < Duration::from_millis(1500));
                let action = |id: (&'static str, usize), label: &'static str| {
                    div()
                        .id(id)
                        .flex_none()
                        .px_2()
                        .py(px(2.))
                        .rounded_md()
                        .text_xs()
                        .text_color(theme::dim())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::panel()).text_color(theme::text()))
                        .active(|s| s.opacity(0.7))
                        .child(label)
                };
                let t_copy = text.clone();
                let mut actions = div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .invisible()
                    .group_hover(g.clone(), |s| s.visible())
                    .when(copied, |d| d.visible())
                    .child(action(("copy-msg", item_ix), if copied { "✓ Copied" } else { "⧉ Copy" }).when(copied, |d| d.text_color(theme::ok())).on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(t_copy.clone()));
                        this.copied = Some((item_ix, Instant::now()));
                        cx.notify();
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_millis(1600)).await;
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    })));
                if let Some(a) = anchor {
                    let (a1, t) = (a.clone(), text.clone());
                    actions = actions
                        .child(action(("edit", item_ix), "✎ Edit").on_click(cx.listener(move |this, _, w, cx| this.open_edit(&a1, &t, w, cx))))
                        .child(action(("rewind", item_ix), "↺ Rewind").on_click(cx.listener(move |this, _, _, cx| this.open_rewind(&a, cx))));
                }
                div()
                    .group(g)
                    .w_full()
                    .pt_3()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_1()
                    .child(
                        div()
                            .max_w(relative(0.85))
                            .px_4()
                            .py_2p5()
                            .rounded_2xl()
                            .bg(theme::user_bg())
                            .child(select::text((ix, 0), StyledText::new(text.clone()), text.clone().into())),
                    )
                    .child(actions)
                    .into_any_element()
            }
            Item::Text { md, nested, .. } => {
                let nested = *nested;
                let c = md.committed().len();
                let block = if block_ix < c { Some(&*md.committed()[block_ix]) } else { md.tail().get(block_ix - c) };
                match block {
                    Some(b) => div().w_full().px_1().when(nested, |d| d.text_color(theme::dim())).child(render_one(b, ix)).into_any_element(),
                    None => div().into_any_element(),
                }
            }
            Item::Thinking { text } => {
                let live = self.busy() && item_ix + 1 == self.transcript.items.len();
                let open = self.thinking_open.contains(&item_ix);
                // Summaries arrive as light markdown ("**Heading**" then prose); show them as plain prose.
                let shown = SharedString::from(text.replace("**", "").trim().to_owned());
                let words = shown.split_whitespace().count();
                // The API can omit thinking text (only a signature arrives): then there is nothing to open.
                let empty = words == 0;
                let open = open && !empty;
                let tail: String = shown.chars().rev().take(120).collect::<Vec<_>>().into_iter().rev().collect();
                let t = shown.clone();
                let label: AnyElement = if live {
                    ui::breathing(div().flex_none().child("Thinking…"), ("think-live", item_ix)).into_any_element()
                } else if empty {
                    div().flex_none().child("Thought").into_any_element()
                } else {
                    div().flex_none().child(format!("Thought  ·  {words} word{}", if words == 1 { "" } else { "s" })).into_any_element()
                };
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_xs()
                    .text_color(theme::dim())
                    .child(
                        div()
                            .id(("think", item_ix))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded_lg()
                            .when(!empty, |d| d.cursor_pointer().hover(|s| s.bg(theme::panel()).text_color(theme::text())))
                            .child(label)
                            .children((live && !open).then(|| div().flex_1().min_w_0().truncate().italic().child(tail.replace('\n', " "))))
                            .children((!empty).then(|| div().flex_none().w(px(10.)).child(if open { "▾" } else { "▸" })))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if empty {
                                    return;
                                }
                                if !this.thinking_open.remove(&item_ix) {
                                    this.thinking_open.insert(item_ix);
                                }
                                // Re-measure this row.
                                let r = this.starts[item_ix];
                                this.list.splice(r..r + 1, 1);
                                cx.notify();
                            })),
                    )
                    .children(open.then(|| {
                        // The bar is exactly as tall as the text: no vertical padding, a line height that fits text_xs.
                        div().ml_3().pl_3().border_l_2().border_color(theme::border()).italic().line_height(rems(1.15)).child(select::text((ix, 0), StyledText::new(t.clone()), t))
                    }))
                    .into_any_element()
            }
            Item::Tool(t) => {
                let row = self.tool_row(item_ix, t, preview.as_deref(), cx);
                match self.run_header(item_ix, cx) {
                    Some(h) => {
                        let collapsed = !self.runs_open.contains(&item_ix);
                        // A collapsed run still shows what its tools looked at, like the official app.
                        let strip = collapsed.then(|| {
                            let (a, b) = self.run_bounds(item_ix);
                            let tools = self.transcript.items[a..=b].iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None });
                            self.image_strip(item_ix, tools, 24., cx)
                        }).flatten();
                        div().w_full().flex().flex_col().gap_1().child(h).children((!collapsed).then_some(row)).children(strip).into_any_element()
                    }
                    None => row,
                }
            }
            Item::Edited { anchor } => {
                let a = anchor.clone();
                self.edited_card(item_ix, &a, cx)
            }
            Item::Notice(Notice::Error(_)) if self.limit_row() == Some(item_ix) => self.limit_card(cx),
            Item::Notice(n) => {
                let (t, c, glyph) = match n {
                    Notice::Info(t) => (t.clone(), theme::dim(), "ℹ"),
                    Notice::Error(t) => (t.clone(), theme::danger(), "⚠"),
                };
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .py_1()
                    .child(
                        div()
                            .max_w_full()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_3()
                            .py(px(3.))
                            .rounded_lg()
                            .bg(c.opacity(0.1))
                            .border_1()
                            .border_color(c.opacity(0.35))
                            .text_xs()
                            .text_color(c)
                            .child(div().flex_none().child(glyph))
                            .child(t),
                    )
                    .into_any_element()
            }
        };
        let item = &self.transcript.items[item_ix];
        let nested = match item {
            Item::Text { nested, .. } => *nested,
            Item::Tool(t) => t.nested,
            _ => false,
        };
        // The first row of each reply gets a small "ccx" byline.
        let byline = block_ix == 0
            && !nested
            && item_ix > 0
            && matches!(self.transcript.items[item_ix - 1], Item::User { .. })
            && matches!(item, Item::Text { .. } | Item::Thinking { .. } | Item::Tool(_));
        let stamp = (block_ix == 0 && !nested && !matches!(item, Item::Tool(_) | Item::Edited { .. }))
            .then(|| self.transcript.times.get(item_ix).map(|t| ccx_log::local_hm(*t)))
            .flatten();
        let row = div()
            .w_full()
            .max_w(px(self.settings.width.px()))
            .when(nested, |d| d.pl_6().border_l_2().border_color(theme::border()))
            .when(byline, |d| d.pt_1())
            .child(inner);
        // Times sit in a gutter at the far left of the transcript, level with the row's first line, so they never push
        // the message down. The gutter is mirrored on the right to keep the column centred.
        let user = matches!(item, Item::User { .. });
        let outer = div()
            .relative()
            .w_full()
            .flex()
            .justify_center()
            .px(px(STAMP_GUTTER))
            .py(px(3.))
            // Breathing room between the end of the conversation and the composer (and whatever sits above it).
            .when(ix + 1 == *self.starts.last().unwrap(), |d| d.pb(px(TAIL_PAD)))
            .children(stamp.map(|t| div().absolute().left_3().top(px(if user { 22. } else { 6. })).text_xs().text_color(theme::dim()).opacity(0.8).child(t)));
        if item_ix >= self.live_from && item_ix + 4 >= self.transcript.items.len() {
            outer.child(ui::enter(row, ("row-in", ix), 360, 8.)).into_any_element()
        } else {
            outer.child(row).into_any_element()
        }
    }

    /// First and last item index of the run of consecutive tool calls that item `ix` belongs to.
    fn run_bounds(&self, ix: usize) -> (usize, usize) {
        let items = &self.transcript.items;
        // Thinking between tool calls belongs to the run; a run starts and ends on a tool.
        let is_tool = |i: usize| matches!(items.get(i), Some(Item::Tool(_)));
        let in_run = |i: usize| matches!(items.get(i), Some(Item::Tool(_) | Item::Thinking { .. }));
        let mut a = ix;
        while a > 0 && in_run(a - 1) {
            a -= 1;
        }
        while !is_tool(a) {
            a += 1;
        }
        let mut b = ix;
        while in_run(b + 1) {
            b += 1;
        }
        while !is_tool(b) {
            b -= 1;
        }
        (a, b)
    }

    /// True for a tool or thinking row inside a collapsed run (every row of the run but its header row).
    fn tool_hidden(&self, ix: usize) -> bool {
        if !matches!(self.transcript.items.get(ix), Some(Item::Tool(_) | Item::Thinking { .. })) {
            return false;
        }
        let items = &self.transcript.items;
        let in_run = |i: usize| matches!(items.get(i), Some(Item::Tool(_) | Item::Thinking { .. }));
        let mut s = ix;
        while s > 0 && in_run(s - 1) {
            s -= 1;
        }
        // First tool of the block; thinking before it stays visible.
        let Some(first) = (s..=ix).find(|&i| matches!(items[i], Item::Tool(_))) else { return false };
        if first >= ix || self.runs_open.contains(&first) {
            return false;
        }
        let (_, last) = self.run_bounds(first);
        ix <= last
    }

    /// Summary of a run of tool calls: "Read 4 files, ran 2 commands", in the present tense with a spinner while
    /// a call is still running. None unless `ix` is the first tool of a run of two or more.
    fn run_summary(&self, ix: usize) -> Option<(String, bool)> {
        if !matches!(self.transcript.items.get(ix), Some(Item::Tool(_))) {
            return None;
        }
        let (a, b) = self.run_bounds(ix);
        if a != ix || b == a {
            return None;
        }
        let (mut reads, mut searches, mut cmds, mut edits, mut other) = (0, 0, 0, 0, 0);
        let mut live = false;
        for it in &self.transcript.items[a..=b] {
            let Item::Tool(t) = it else { continue };
            live |= matches!(t.status, ToolStatus::Running) && self.busy();
            match t.name.as_str() {
                "Read" => reads += 1,
                "Grep" | "Glob" | "WebSearch" | "ToolSearch" => searches += 1,
                "Bash" | "PowerShell" => cmds += 1,
                "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => edits += 1,
                _ => other += 1,
            }
        }
        let plural = |c: usize, one: &str, many: &str| format!("{c} {}", if c == 1 { one } else { many });
        let (read, search, run, edit, used) = if live { ("Reading", "running", "running", "making", "using") } else { ("Read", "ran", "ran", "made", "used") };
        let mut parts = Vec::new();
        if reads > 0 { parts.push(format!("{read} {}", plural(reads, "file", "files"))); }
        if searches > 0 { parts.push(format!("{search} {}", plural(searches, "search", "searches"))); }
        if cmds > 0 { parts.push(format!("{run} {}", plural(cmds, "command", "commands"))); }
        if edits > 0 { parts.push(format!("{edit} {}", plural(edits, "edit", "edits"))); }
        if other > 0 { parts.push(format!("{used} {}", plural(other, "other tool", "other tools"))); }
        let mut text = parts.join(", ");
        if let Some(c) = text.get(..1) { text = c.to_uppercase() + &text[1..]; }
        if live { text.push('…'); }
        Some((text, live))
    }

    /// The clickable header above a run of tool calls; clicking collapses or expands the run's cards.
    fn run_header(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, live) = self.run_summary(ix)?;
        let (_, end) = self.run_bounds(ix);
        let collapsed = !self.runs_open.contains(&ix);
        let lead: AnyElement = if live {
            ui::spinner(("run-spin", ix), theme::accent()).into_any_element()
        } else {
            div().flex_none().child("✓").text_color(theme::ok()).into_any_element()
        };
        Some(
            div()
                .id(("run-head", ix))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_lg()
                .text_xs()
                .text_color(theme::dim())
                .cursor_pointer()
                .hover(|s| s.bg(theme::panel()).text_color(theme::text()))
                .child(lead)
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(div().flex_none().w(px(10.)).child(if collapsed { "▸" } else { "▾" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.runs_open.remove(&ix) {
                        this.runs_open.insert(ix);
                    }
                    // Re-measure every row of the run: the cards after the header appear or vanish.
                    let (from, to) = (this.starts[ix], this.starts[(end + 1).min(this.starts.len() - 1)]);
                    this.list.splice(from..to, to - from);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn jump_pill(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.list.item_count() == 0 {
            return None;
        }
        let away = self.list.max_offset_for_scrollbar().height + self.list.scroll_px_offset_for_scrollbar().y;
        (away > px(240.)).then(|| {
            div().absolute().bottom_3().w_full().flex().justify_center().child(ui::enter(
                div()
                    .id("jump-latest")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_4()
                    .py_1p5()
                    .rounded_full()
                    .cursor_pointer()
                    .text_xs()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .text_color(theme::text())
                    .shadow(theme::elevation(2))
                    .hover(|s| s.border_color(theme::accent()))
                    .active(|s| s.opacity(0.8))
                    .child("↓")
                    .child("Jump to latest")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let n = this.list.item_count();
                        this.list.scroll_to_reveal_item(n.saturating_sub(1));
                        cx.notify();
                    })),
                "jump-in",
                260,
                10.,
            ))
        })
    }

    /// Context window size: what the CLI reported at the end of a turn (`modelUsage.contextWindow`, often 1M), else
    /// the last size any session reported, else a guess from the model id. A hard-coded 200K made 293K look "over".
    fn context_window(&self) -> u64 {
        if self.transcript.context_window > 0 {
            LAST_WINDOW.with(|w| w.set(self.transcript.context_window));
            return self.transcript.context_window;
        }
        let known = LAST_WINDOW.with(|w| w.get());
        if known > 0 {
            return known;
        }
        let m = self.transcript.init.as_ref().map_or("", |i| i.model.as_str());
        if m.contains("[1m]") || m.contains("-1m") { 1_000_000 } else { 200_000 }
    }

    /// Share of the context window the latest prompt filled, 0.0 to 1.0 (None before the first reply).
    fn context_fraction(&self) -> Option<f32> {
        (self.transcript.context_tokens > 0).then(|| (self.transcript.context_tokens as f32 / self.context_window() as f32).min(1.0))
    }

    fn tool_row(&self, item_ix: usize, t: &ToolItem, preview: Option<&EditPreview>, cx: &mut Context<Self>) -> AnyElement {
        let (label, color) = match t.status {
            ToolStatus::Running => ("Running", theme::accent()),
            ToolStatus::AwaitingPermission if t.name == ask::ASK_TOOL => ("Needs your answer", theme::warn()),
            ToolStatus::AwaitingPermission if t.name == plan::PLAN_TOOL => ("Plan ready for review", theme::warn()),
            ToolStatus::AwaitingPermission => ("Needs approval", theme::warn()),
            ToolStatus::Done => ("Done", theme::ok()),
            ToolStatus::Error => ("Error", theme::danger()),
            ToolStatus::Aborted => ("Stopped", theme::dim()),
        };
        let (glyph, gcolor) = tool_glyph(&t.name);
        let status: AnyElement = match t.status {
            ToolStatus::Running if self.busy() => div().flex().flex_none().items_center().gap_1().text_xs().text_color(color).child(ui::spinner(("tool-spin", item_ix), color)).child(label).into_any_element(),
            ToolStatus::AwaitingPermission => div().flex_none().text_xs().text_color(color).child(label).into_any_element(),
            ToolStatus::Done => div().flex_none().text_xs().text_color(color).child("✓").into_any_element(),
            _ => div().flex_none().px_1p5().rounded_md().bg(color.opacity(0.12)).text_xs().text_color(color).child(label).into_any_element(),
        };
        let detail = t.result.as_deref().filter(|_| t.status == ToolStatus::Error && !t.expanded).and_then(|r| r.lines().next()).map(str::to_owned);
        // Collapsed calls are one slim line, like the "Thought" and run-summary rows; the card frame only appears when
        // the call is open or waiting for a decision.
        let framed = t.expanded || t.status == ToolStatus::AwaitingPermission;
        let header = div()
            .id(("tool", item_ix))
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .child(div().w(px(if framed { 22. } else { 16. })).flex_none().flex().justify_center().text_color(gcolor).child(glyph))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).when(!framed, |d| d.text_color(theme::text())).child(t.name.clone()))
            .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme::dim()).font_family(ui::MONO).child(t.summary.clone()))
            .children(preview.map(|p| tool_card::counts(&p.diff)))
            .child(status)
            .child(div().flex_none().w(px(10.)).text_xs().text_color(theme::dim()).child(if t.expanded { "▾" } else { "▸" }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.transcript.toggle_tool(item_ix);
                cx.notify();
            }));
        let body = t.expanded.then(|| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .pt_1()
                .pl(px(30.))
                .child(tool_card::input_body(&t.name, t.input.as_ref(), preview))
                .children(t.result.as_deref().map(|r| tool_card::result_body(r, t.status == ToolStatus::Error)))
        });
        let card = div().id(("tool-card", item_ix)).w_full().flex().flex_col();
        let card = if framed {
            card.gap_1()
                .pl_1p5()
                .pr_3()
                .py(px(5.))
                .rounded_xl()
                .border_1()
                .text_sm()
                .bg(theme::panel())
                .border_color(if t.status == ToolStatus::AwaitingPermission { theme::warn().opacity(0.5) } else { theme::border() })
                .hover(|s| s.bg(theme::surface()))
        } else {
            card.px_2().py(px(2.)).rounded_lg().text_xs().text_color(theme::dim()).hover(|s| s.bg(theme::panel()))
        };
        let strip = self.image_strip(item_ix, [t], if framed { 30. } else { 24. }, cx);
        card.child(header)
            .children(detail.map(|d| div().pl(px(if framed { 30. } else { 24. })).text_xs().text_color(theme::danger()).truncate().child(d)))
            .children(body)
            .children(strip)
            .into_any_element()
    }

    /// Home state before the first message: the mark, a greeting, the folder, starter prompts and the main shortcuts.
    fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.cwd.display().to_string());
        let starters: [(&'static str, &'static str, &'static str, Hsla); 4] = [
            ("◧", "Explain this codebase", "Give me a tour of how this project is put together and where to start reading.", theme::dim()),
            ("⌕", "Hunt for bugs", "Look through the code I changed recently for likely bugs and explain each one.", theme::dim()),
            ("✎", "Write tests", "Find the least-tested module in this project and add focused tests for it.", theme::dim()),
            ("✦", "Review my changes", "Review my uncommitted changes and suggest concrete improvements.", theme::dim()),
        ];
        let cards = starters.into_iter().enumerate().map(|(i, (glyph, title, prompt, color))| {
            ui::enter_staggered(
                div()
                    .id(("starter", i))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_xl()
                    .cursor_pointer()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::border())
                    .hover(|s| s.bg(theme::surface()))
                    .active(|s| s.opacity(0.8))
                    .min_w_0()
                    // The title takes the row's remaining width so it wraps inside the card instead of being clipped
                    // by its own single-line measurement; the glyph never shrinks.
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(div().flex_none().text_color(color).child(glyph))
                            .child(div().flex_1().min_w_0().line_height(rems(1.35)).font_weight(FontWeight::SEMIBOLD).child(title)),
                    )
                    .child(div().text_xs().text_color(theme::dim()).child(prompt))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.composer.update(cx, |c, cx| c.set_text(prompt, cx));
                        w.focus(&this.composer.focus_handle(cx));
                    })),
                ("starter-in", i),
                700,
                0.25 + i as f32 * 0.1,
                10.,
            )
        });
        let home = div()
            .id("home")
            .size_full()
            .track_scroll(&self.scrolls.home)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_6()
            .px_6()
            .py_6()
            .child(ui::enter(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(ui::brand_mark(40.))
                    .child(div().pt_2().text_xl().font_weight(FontWeight::SEMIBOLD).child("What are we building today?"))
                    .child(div().text_color(theme::dim()).child(format!("in {env}"))),
                "home-hero",
                560,
                14.,
            ))
            .child(div().w_full().max_w(px(600.)).grid().grid_cols(2).gap_2().children(cards));
        div().relative().size_full().child(home).child(ui::scrollbar("home", self.scrolls.home.clone()))
    }

    /// Recompute the `/` or `@` menu from the composer text and cursor.
    fn refresh_menu(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let next = menu::detect(&text, cursor).and_then(|t| {
            let items: Vec<String> = match t.kind {
                menu::Kind::Slash => {
                    // The CLI reports its commands only once a process is running; show the built-ins until then.
                    let fallback: Vec<String>;
                    let cmds = if self.transcript.commands.is_empty() {
                        fallback = menu::BUILTIN_COMMANDS.iter().map(|c| c.to_string()).collect();
                        &fallback
                    } else {
                        &self.transcript.commands
                    };
                    menu::rank(&t.query, cmds, 8).into_iter().cloned().collect()
                }
                menu::Kind::File => match self.files.lock() {
                    Ok(f) => menu::rank(&t.query, f.iter(), 8).into_iter().cloned().collect(),
                    Err(_) => vec![],
                },
            };
            (!items.is_empty()).then(|| {
                // Keep the highlighted row when the same trigger is refined.
                let sel = self.menu.as_ref().filter(|m| m.trigger.start == t.start && m.trigger.kind == t.kind).map_or(0, |m| m.sel.min(items.len() - 1));
                MenuState { trigger: t, items, sel }
            })
        });
        let open = next.is_some();
        if self.menu.is_some() || open {
            self.menu = next;
            self.composer.update(cx, |c, _| c.menu_open = open);
            cx.notify();
        }
    }

    fn menu_key(&mut self, k: crate::composer::MenuKey, cx: &mut Context<Self>) {
        use crate::composer::MenuKey::*;
        let Some(m) = self.menu.as_mut() else { return };
        match k {
            Up => m.sel = (m.sel + m.items.len() - 1) % m.items.len(),
            Down => m.sel = (m.sel + 1) % m.items.len(),
            Accept => {
                let ix = m.sel;
                return self.accept_menu(ix, cx);
            }
        }
        cx.notify();
    }

    fn accept_menu(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(m) = self.menu.take() else { return };
        let Some(choice) = m.items.get(ix) else { return };
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let (new_text, new_cursor) = menu::apply(&text, &m.trigger, cursor, choice);
        self.composer.update(cx, |c, cx| {
            c.menu_open = false;
            c.apply_edit(&new_text, new_cursor, cx);
        });
        self.refresh_menu(cx);
    }

    fn menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        let slash = m.trigger.kind == menu::Kind::Slash;
        let (title, kind) = if slash { ("Commands", "menu-slash") } else { ("Files", "menu-file") };
        let rows = m.items.iter().enumerate().map(|(i, it)| {
            let on = i == m.sel;
            let label = if slash { format!("/{it}") } else { it.clone() };
            div()
                .id(("menu", i))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(5.))
                .rounded_lg()
                .cursor_pointer()
                .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
                .when(!on, |d| d.text_color(theme::text()))
                .active(|s| s.opacity(0.7))
                .child(div().flex_1().min_w_0().truncate().when(!slash, |d| d.font_family(ui::MONO).text_xs()).child(label))
                .children(on.then(|| div().flex_none().text_xs().text_color(theme::dim()).child("↵")))
                // The highlight follows the mouse as well as the arrow keys.
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        if let Some(m) = this.menu.as_mut() {
                            if m.sel != i {
                                m.sel = i;
                                cx.notify();
                            }
                        }
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.accept_menu(i, cx)))
        });
        Some(
            div().w_full().flex().justify_center().px_6().pb_1().child(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p_1p5()
                    .rounded_xl()
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .shadow(theme::elevation(2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .pb_1()
                            .child(ui::label(title)),
                    )
                    .children(rows)
                    .with_animation(kind, Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |el, d| el.opacity(d).relative().top(px((1.0 - d) * 6.0))),
            ),
        )
    }

    fn cycle_mode(&mut self, cx: &mut Context<Self>) {
        let all = PermissionMode::ALL;
        let i = all.iter().position(|m| *m == self.mode).unwrap_or(0);
        self.set_mode(all[(i + 1) % all.len()], cx);
    }

    /// Start over with an empty conversation in `cwd` (the next message spawns claude there). The session being left is
    /// parked, not killed, when it has a process or conversation of its own.
    fn new_session(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        let cwd = ccx_history::canonical(&cwd);
        self.worktree = false;
        self.stash_draft(cx);
        let mut fresh = self.blank_live(cwd.clone());
        swap_live!(self, fresh);
        self.park(fresh);
        self.after_switch(cx);
        cx.notify();
    }

    fn blank_live(&mut self, cwd: PathBuf) -> LiveSession {
        let uid = self.next_uid;
        self.next_uid += 1;
        let w = self.waker.clone();
        let transcript = Transcript::new(Some(Highlighter::spawn(move || w.wake())));
        let w = self.waker.clone();
        let list = ListState::new(0, ListAlignment::Top, px(800.));
        list.set_scroll_handler(|_, window, _| window.refresh());
        LiveSession {
            uid,
            transcript,
            list,
            session: None,
            queue: EventQueue::new(move || w.wake()),
            model: self.model,
            effort: self.effort,
            ultracode: self.ultracode,
            mode: self.mode,
            turn_started: None,
            resume: None,
            snap: Vec::new(),
            starts: vec![0],
            checkpoints: None,
            turns: 0,
            open_edits: Vec::new(),
            tracked: HashSet::new(),
            scan_from: 0,
            turn_active: false,
            edited: HashMap::new(),
            user_anchors: HashMap::new(),
            rewind: None,
            turn_end: HashMap::new(),
            resume_at: None,
            editing: None,
            thinking_open: HashSet::new(),
            runs_open: HashSet::new(),
            live_from: 0,
            copied: None,
            previews: HashMap::new(),
            attachments: Vec::new(),
            deny_open: false,
            cwd,
            last_active: Instant::now(),
            unread: false,
            limit: None,
            outbox: Default::default(),
        }
    }

    /// Keep a session the user just left, or drop it (killing its process) when it has nothing of its own.
    fn park(&mut self, old: LiveSession) {
        if old.worth_keeping() {
            self.parked.push(old);
        }
    }

    /// Window-level follow-up after the visible session changed.
    fn after_switch(&mut self, cx: &mut Context<Self>) {
        self.unread = false;
        select::clear();
        self.state.last_env = Some(self.cwd.clone());
        self.save_state();
        self.all_sessions = None;
        self.env_menu = false;
        self.menu = None;
        self.pop = None;
        self.renaming = None;
        self.rename_live = false;
        self.session_menu = None;
        self.confirm_close = None;
        self.load_draft(cx);
        self.refresh_saved(cx);
    }

    /// Show the live session `uid`; the one on screen is parked.
    fn switch_to(&mut self, uid: u64, cx: &mut Context<Self>) {
        if uid == self.uid {
            return;
        }
        let Some(ix) = self.parked.iter().position(|p| p.uid == uid) else { return };
        self.stash_draft(cx);
        let mut other = self.parked.remove(ix);
        swap_live!(self, other);
        self.park(other);
        self.after_switch(cx);
        cx.notify();
    }

    /// Close a live session (its process tree is killed). Busy or permission-waiting ones need a second press.
    fn close_live(&mut self, uid: u64, cx: &mut Context<Self>) {
        let status = if uid == self.uid { Some(LiveStatus::of(&self.transcript, &self.session)) } else { self.parked.iter().find(|p| p.uid == uid).map(|p| p.status()) };
        let Some(status) = status else { return };
        if matches!(status, LiveStatus::Working | LiveStatus::NeedsPermission | LiveStatus::Background) && self.confirm_close != Some(uid) {
            self.confirm_close = Some(uid);
            cx.notify();
            return;
        }
        self.confirm_close = None;
        if uid == self.uid {
            self.stash_draft(cx);
            let mut next = match self.parked.pop() {
                Some(p) => p,
                None => {
                    let cwd = self.cwd.clone();
                    self.blank_live(cwd)
                }
            };
            swap_live!(self, next); // `next` now holds the closed session and is dropped here
            self.after_switch(cx);
        } else {
            self.parked.retain(|p| p.uid != uid);
        }
        cx.notify();
    }

    /// Dot for a session in the sidebar, like Claude Code's: needs permission, working, or finished but unread.
    /// None for a quiet session the user has seen.
    fn session_dot(status: LiveStatus, unread: bool) -> Option<(Hsla, bool, &'static str)> {
        match status {
            LiveStatus::NeedsPermission => Some((theme::warn(), true, "Needs permission")),
            LiveStatus::Working => Some((theme::accent(), true, "Working")),
            _ if unread => Some((theme::link(), false, "Finished, not viewed yet")),
            LiveStatus::Background => Some((theme::accent(), false, "Background tasks running")),
            _ => None,
        }
    }

    /// Status and unread flag of the live session that has saved-session id `id`, if any.
    fn live_by_session_id(&self, id: &str) -> Option<(LiveStatus, bool)> {
        if self.current_session_id().as_deref() == Some(id) {
            return Some((LiveStatus::of(&self.transcript, &self.session), false));
        }
        self.parked.iter().find(|p| p.session_id().as_deref() == Some(id)).map(|p| (p.status(), p.unread))
    }

    /// Every live session as (uid, status, title, folder), oldest first; the visible one is `self.uid`.
    fn live_rows(&self) -> Vec<(u64, LiveStatus, String, PathBuf)> {
        let title_of = |t: &Transcript, id: Option<String>| self.title_for(t, id);
        let mut rows: Vec<_> = self.parked.iter().map(|p| (p.uid, p.status(), title_of(&p.transcript, p.session_id()), p.cwd.clone())).collect();
        rows.push((self.uid, LiveStatus::of(&self.transcript, &self.session), title_of(&self.transcript, self.current_session_id()), self.cwd.clone()));
        rows.sort_by_key(|r| r.0);
        rows
    }

    /// Most urgent status among the live sessions of `folder` that have a process (for the folder picker badge).
    fn folder_status(&self, folder: &PathBuf) -> Option<LiveStatus> {
        let cur = (self.cwd == *folder).then(|| LiveStatus::of(&self.transcript, &self.session));
        cur.into_iter().chain(self.parked.iter().filter(|p| p.cwd == *folder).map(|p| p.status())).filter(|s| *s != LiveStatus::Stopped).min()
    }

    /// Make room for one more process: stop the least recently active idle parked session until under the cap.
    /// `false` when the cap is reached and every other process is working or waiting for a permission.
    fn make_room(&mut self) -> bool {
        loop {
            let alive = self.parked.iter().filter(|p| p.alive()).count();
            if alive + 1 <= self.max_live {
                return true;
            }
            let victim = self.parked.iter_mut().filter(|p| p.stoppable()).min_by_key(|p| p.last_active);
            match victim {
                Some(p) => p.session = None, // Drop kills the process; the transcript stays and resumes later
                None => return false,
            }
        }
    }

    /// Stop the CLI process when it has been idle past the limit (never while busy or awaiting a permission). The
    /// transcript and session id stay, so the next message respawns with `--resume`. Applies to every live session.
    fn idle_tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.idle_check();
        let mut parked = std::mem::take(&mut self.parked);
        for p in parked.iter_mut() {
            swap_live!(self, p);
            changed |= self.idle_check();
            swap_live!(self, p);
        }
        self.parked = parked;
        if changed {
            cx.notify();
        }
    }

    fn idle_check(&mut self) -> bool {
        let (Some(limit), Some(s)) = (self.opts.idle_exit, self.session.as_ref()) else { return false };
        if idle_exit_due(s.is_alive(), s.is_busy(), !self.transcript.permissions.is_empty(), !self.transcript.background.is_empty(), self.last_active.elapsed(), limit) {
            self.session = None; // Drop kills the process tree
            return true;
        }
        false
    }

    /// The session's name: ours, else the CLI's (rename or generated title), and only then the first prompt.
    fn title_for(&self, t: &Transcript, id: Option<String>) -> String {
        id.and_then(|id| self.state.names.get(&id).or_else(|| self.cli_names.get(&id)).cloned())
            .or_else(|| t.ai_title.clone())
            .unwrap_or_else(|| title_from(t))
    }

    /// In SDK mode the CLI never names a session by itself, so ask it once per transcript, on the first message of a
    /// session that has no name yet (a resumed session that already has one is left alone). The CLI saves the
    /// answer to the session file, and `Transcript::ai_title` shows it right away.
    fn request_title(&mut self, prompt: &str) {
        if self.transcript.title_requested || self.transcript.ai_title.is_some() {
            return;
        }
        let named = self.current_session_id().is_some_and(|id| self.state.names.contains_key(&id) || self.cli_names.contains_key(&id));
        if named || prompt.trim().is_empty() {
            return;
        }
        let Some(s) = &self.session else { return };
        // A resumed session is described by its own first prompt, not by the latest message.
        let first = self.transcript.items.iter().find_map(|i| if let Item::User { text } = i { Some(text.clone()) } else { None });
        let description = first.unwrap_or_else(|| prompt.to_owned());
        match s.generate_title(&description) {
            Ok(()) => self.transcript.title_requested = true,
            Err(e) => ccx_log::warn!("title request failed: {e}"),
        }
    }

    /// Re-read the CLI's name of every live session from its history file.
    fn refresh_cli_names(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return; // tests must never read the real history
        }
        let Some(dir) = ccx_history::LocalBackend::default_dir() else { return };
        let ids: Vec<String> = self.parked.iter().filter_map(|p| p.session_id()).chain(self.current_session_id()).collect();
        let mut changed = false;
        for id in ids {
            if let Some(name) = ccx_history::session_name(&dir, &id) {
                if self.cli_names.get(&id) != Some(&name) {
                    self.cli_names.insert(id, name);
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Id of the session shown now (a resumed one, or the one the CLI reported).
    fn current_session_id(&self) -> Option<String> {
        self.resume.clone().or_else(|| self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()))
    }

    fn start_rename(&mut self, id: String, current: String, w: &mut Window, cx: &mut Context<Self>) {
        self.rename_composer.update(cx, |c, cx| c.set_text(&current, cx));
        self.renaming = Some(id);
        w.focus(&self.rename_composer.focus_handle(cx));
        cx.notify();
    }

    /// Our own name for a session (an empty name goes back to the CLI's title). History files are never edited.
    fn finish_rename(&mut self, name: String, cx: &mut Context<Self>) {
        self.rename_live = false;
        if let Some(id) = self.renaming.take() {
            self.state.rename(&id, &name);
            self.save_state();
        }
        cx.notify();
    }

    fn save_state(&self) {
        if cfg!(test) {
            return; // tests must never touch the real %APPDATA%
        }
        if let Some(p) = ccx_history::State::default_path() {
            if let Err(e) = self.state.save(&p) {
                ccx_log::error!("could not save state: {e:?}");
            }
        }
    }

    fn toggle_pin(&mut self, env: &PathBuf, cx: &mut Context<Self>) {
        self.state.toggle_pin(&ccx_history::Environment::from_path(env));
        self.save_state();
        let cur = std::mem::take(&mut self.envs);
        self.envs = self.ordered_envs(cur);
        cx.notify();
    }

    /// Pinned folders first (in pin order), then the rest in their given order.
    fn ordered_envs(&self, envs: Vec<PathBuf>) -> Vec<PathBuf> {
        let pinned = |p: &PathBuf| self.state.pinned.contains(p);
        let mut out: Vec<PathBuf> = self.state.pinned.iter().filter(|p| p.exists()).cloned().collect();
        for p in envs {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        // Keep unpinned entries after pinned ones without disturbing their order.
        let (a, b): (Vec<_>, Vec<_>) = out.into_iter().partition(|p| pinned(p));
        a.into_iter().chain(b).collect()
    }

    /// Debounced, cancellable full-text search over every saved session.
    fn on_search_changed(&mut self, cx: &mut Context<Self>) {
        let q = self.search.read(cx).text().trim().to_owned();
        self.search_cancel.store(true, Ordering::Relaxed);
        self.search_gen += 1;
        let gen = self.search_gen;
        if q.is_empty() {
            self.search_hits.clear();
            self.searching = false;
            self.all_sessions = None;
            cx.notify();
            return;
        }
        self.searching = true;
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = cancel.clone();
        let cached = self.all_sessions.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            if this.read_with(cx, |t, _| t.search_gen != gen).unwrap_or(true) {
                return;
            }
            let (hits, all) = cx
                .background_executor()
                .spawn(async move {
                    let all = cached.unwrap_or_else(|| Arc::new(ccx_history::LocalBackend::default_dir().map(|d| ccx_history::scan_dir(&d)).unwrap_or_default()));
                    (ccx_history::search(&all, &q, &cancel), all)
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                if t.search_gen == gen {
                    t.all_sessions = Some(all);
                    t.search_hits = hits;
                    t.searching = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// List this environment's saved sessions on a background thread (reads only file heads and tails).
    fn refresh_saved(&mut self, cx: &mut Context<Self>) {
        let cwd = self.cwd.clone();
        let archived = self.state.archived.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn({
                    let cwd = cwd.clone();
                    async move {
                        use ccx_history::Backend;
                        let Some(dir) = ccx_history::LocalBackend::default_dir() else { return Vec::new() };
                        let all = ccx_history::LocalBackend::new(dir).sessions(Some(&ccx_history::Environment::from_path(&cwd)));
                        // 30 recent and up to 30 archived, so archiving never empties the recent list.
                        let (mut old, mut v): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| archived.contains(&s.id));
                        v.truncate(30);
                        old.truncate(30);
                        v.extend(old);
                        v
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.cwd == cwd {
                    this.saved = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Open a saved session: start clean in its folder, show its text history, and `--resume` it on the next message.
    fn open_saved(&mut self, info: ccx_history::SessionInfo, cx: &mut Context<Self>) {
        if self.current_session_id().as_deref() == Some(info.id.as_str()) && self.turns > 0 {
            return;
        }
        if let Some(uid) = self.parked.iter().find(|p| p.session_id().as_deref() == Some(info.id.as_str())).map(|p| p.uid) {
            return self.switch_to(uid, cx);
        }
        let keep = self.saved.clone();
        self.new_session(info.env.id.clone(), cx);
        self.saved = keep;
        load_history_into(&mut self.transcript, &info.path);
        self.live_from = self.transcript.items.len();
        self.resume = Some(info.id);
        self.outbox = Default::default();
        self.load_draft(cx);
        cx.notify();
    }

    fn pick_environment(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Open folder".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| this.new_session(p, cx));
                }
            }
        })
        .detach();
    }

    fn toggle_env_menu(&mut self, cx: &mut Context<Self>) {
        self.env_menu = !self.env_menu;
        if self.env_menu {
            // Scanning every saved session is slow; show the current folder at once and fill the rest in off-thread.
            self.envs = vec![self.cwd.clone()];
            self.envs_loading = true;
            let cwd = self.cwd.clone();
            let pinned = self.state.pinned.clone();
            cx.spawn(async move |this, cx| {
                let envs = cx
                    .background_executor()
                    .spawn(async move {
                        let mut envs: Vec<PathBuf> = pinned.into_iter().filter(|p| p.exists()).collect();
                        
                        if !envs.contains(&cwd) {
                            envs.insert(0, cwd);
                        }
                        if let Some(dir) = ccx_history::LocalBackend::default_dir() {
                            for p in ccx_history::recent_dirs(&dir, 12) {
                                if !envs.contains(&p) {
                                    envs.push(p);
                                }
                            }
                        }
                        
                        envs
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.env_menu {
                        this.envs = envs;
                    }
                    this.envs_loading = false;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    // ---- rebuild and relaunch ------------------------------------------------------------------------------------

    /// A turn just ended: with `--hot`, rebuild if Claude changed ccx's source during it.
    fn hot_check(&mut self, cx: &mut Context<Self>) {
        if !self.opts.hot || self.hot.building {
            return;
        }
        if hot::workspace_root().is_some_and(|r| hot::source_stamp(&r) > self.hot.stamp) {
            self.rebuild(cx);
        }
    }

    /// Build in the background; on success start the new exe resuming this session and quit, on failure keep running.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        if self.hot.building {
            return;
        }
        if self.busy() {
            self.transcript.push_notice(Notice::Info("Wait for the current turn to finish, then rebuild.".into()));
            return cx.notify();
        }
        let Some(root) = hot::workspace_root() else {
            self.transcript.push_notice(Notice::Error("ccx's source folder is not on disk, so it cannot rebuild itself.".into()));
            return cx.notify();
        };
        self.hot.building = true;
        self.hot.stamp = hot::source_stamp(&root);
        self.transcript.push_notice(Notice::Info("Rebuilding ccx… (this window keeps working until the build succeeds)".into()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx.background_executor().spawn(async move { hot::build(&root) }).await;
            let _ = this.update(cx, |this, cx| this.rebuilt(r, cx));
        })
        .detach();
    }

    fn rebuilt(&mut self, r: Result<(), String>, cx: &mut Context<Self>) {
        self.hot.building = false;
        match r {
            Ok(()) => {
                let h = hot::Handoff { cwd: self.cwd.clone(), session: self.current_session_id(), bounds: self.hot.bounds };
                match hot::relaunch(&h) {
                    Ok(()) => cx.quit(),
                    Err(e) => self.transcript.push_notice(Notice::Error(format!("Built, but could not relaunch: {e}"))),
                }
            }
            Err(errors) => {
                self.transcript.push_notice(Notice::Error(format!("Rebuild failed; still running the old build.
{errors}")));
                if self.opts.hot && !self.busy() {
                    if self.hot.fixes < hot::MAX_AUTO_FIXES {
                        self.hot.fixes += 1;
                        self.submit(hot::fix_prompt(&errors), cx);
                    } else {
                        self.transcript.push_notice(Notice::Info(format!("Stopped after {} failed builds. Fix the errors or press Ctrl+Shift+R to retry.", hot::MAX_AUTO_FIXES)));
                        self.hot.fixes = 0;
                    }
                }
            }
        }
        cx.notify();
    }

    /// After a relaunch: show the old conversation's text and `--resume` it on the next message.
    fn restore_session(&mut self, id: String, cx: &mut Context<Self>) {
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn({
                    let (id, cwd) = (id.clone(), cwd.clone());
                    async move {
                        use ccx_history::Backend;
                        let dir = ccx_history::LocalBackend::default_dir()?;
                        ccx_history::LocalBackend::new(dir).sessions(Some(&ccx_history::Environment::from_path(&cwd))).into_iter().find(|s| s.id == id)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(info) = found {
                    load_history_into(&mut this.transcript, &info.path);
                }
                this.live_from = this.transcript.items.len();
                this.resume = Some(id);
                this.outbox = Default::default();
                this.load_draft(cx);
                this.transcript.push_notice(Notice::Info("Relaunched with the new build.".into()));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_theme(&mut self, m: theme::Mode, cx: &mut Context<Self>) {
        self.settings.theme = m;
        theme::set_mode(m);
        self.settings.save();
        cx.notify();
    }

    /// Thin drag handle on a panel edge. Straddles the border without taking layout space.
    fn resize_handle(&self, id: &'static str, which: Resize, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.resizing == Some(which);
        div()
            .id(id)
            .flex_none()
            .w(px(7.))
            .mx(px(-3.5))
            .h_full()
            .relative()
            .cursor_col_resize()
            .child(div().absolute().top_0().bottom_0().left(px(3.)).w(px(1.5)).bg(if active { theme::accent() } else { theme::border().opacity(0.0) }))
            .hover(|s| s.bg(theme::accent().opacity(0.25)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                this.resizing = Some(which);
                cx.stop_propagation();
                cx.notify();
            }))
    }

    fn drag_resize(&mut self, ev: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        use crate::settings::{CONTEXT_W, SIDEBAR_W};
        let Some(which) = self.resizing else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.end_resize(cx);
            return;
        }
        // Panel widths are stored unzoomed; window coordinates are real pixels.
        let z = ui::zoom();
        let total = f32::from(window.bounds().size.width) / z;
        let x = f32::from(ev.position.x) / z;
        // The transcript always keeps at least 360 px.
        match which {
            Resize::Sidebar => {
                let other = if self.settings.context_open { self.settings.context_w } else { 0.0 };
                self.settings.sidebar_w = x.clamp(SIDEBAR_W.0, SIDEBAR_W.2.min((total - 360.0 - other).max(SIDEBAR_W.0)));
            }
            Resize::Context => {
                let other = if self.settings.sidebar_open { self.settings.sidebar_w } else { 0.0 };
                self.settings.context_w = (total - x).clamp(CONTEXT_W.0, CONTEXT_W.2.min((total - 360.0 - other).max(CONTEXT_W.0)));
            }
        }
        cx.notify();
    }

    fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            self.settings.save();
            cx.notify();
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_open = !self.settings.sidebar_open;
        self.settings.save();
        cx.notify();
    }

    /// Left rail: brand, the current session (status dot: working / needs permission / idle) grouped under its
    /// environment, and the appearance switch. Saved-session history is added by M4 through the same list shape.
    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.live_rows();
        let waiting = rows.iter().filter(|r| r.1 == LiveStatus::NeedsPermission).count();
        let env = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.cwd.display().to_string());
        let searching = !self.search.read(cx).text().trim().is_empty();
        // Rows for the session list: (session, optional second line). Search hits show the snippet and their folder.
        let shown: Vec<(ccx_history::SessionInfo, Option<String>)> = if searching {
            self.search_hits.iter().map(|h| (h.session.clone(), Some(format!("{} · {}", h.session.env.name(), h.snippet)))).collect()
        } else {
            self.saved.iter().filter(|s| self.state.is_archived(&s.id) == self.show_archived).map(|s| (s.clone(), None)).collect()
        };
        let archived_here = self.saved.iter().filter(|s| self.state.is_archived(&s.id)).count();
        let dark = self.settings.theme == theme::Mode::Dark;
        let cur_uid = self.uid;
        div()
            .children(self.session_menu_view(cx))
            .w(px(self.settings.sidebar_w))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .pt_3()
            .bg(theme::sidebar())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .child(div().flex().items_center().gap_2().child(ui::brand_mark(18.)).child(div().font_weight(FontWeight::BOLD).child("ccx")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                ui::icon_button("sb-theme", if dark { "☾" } else { "☼" }, false)
                                    .tooltip(ui::tip("Switch theme  ·  Ctrl+Shift+L"))
                                    .on_click(cx.listener(move |this, _, _, cx| this.set_theme(if dark { theme::Mode::Light } else { theme::Mode::Dark }, cx))),
                            )
                            .child(ui::icon_button("sb-collapse", "⇤", false).tooltip(ui::tip("Hide sidebar  ·  Ctrl+B")).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))),
                    ),
            )
            .child(
                ui::button("new-session", "+  New session", Kind::Secondary)
                    .w_full()
                    .justify_start()
                    .py_1p5()
                    .tooltip(ui::tip("New session  ·  Ctrl+N"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let cwd = this.cwd.clone();
                        this.new_session(cwd, cx)
                    })),
            )
            .child(
                div()
                    .id("env-toggle")
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_lg()
                    .cursor_pointer()
                    .when(self.env_menu, |d| d.bg(theme::panel()))
                    .hover(|s| s.bg(theme::panel()))
                    .active(|s| s.opacity(0.7))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(env)).child(div().truncate().text_xs().text_color(theme::dim()).child(self.cwd.display().to_string())))
                    .child(div().flex_none().text_xs().text_color(theme::dim()).child(if self.env_menu { "▴" } else { "▾" }))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_env_menu(cx))),
            )
            .children(self.env_menu.then(|| {
                div()
                    .id("env-list")
                    .w_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .id("env-browse")
                            .w_full()
                            .flex_none()
                            .px_2()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .rounded_lg()
                            .border_1()
                            .border_dashed()
                            .border_color(theme::border())
                            .text_color(theme::dim())
                            .hover(|s| s.text_color(theme::text()).border_color(theme::accent()))
                            .child("＋  Open another folder…")
                            .on_click(cx.listener(|this, _, _, cx| this.pick_environment(cx))),
                    )
                    .child(div().relative().w_full().flex_none().child(
                        div()
                            .id("env-scroll").track_scroll(&self.scrolls.env)
                            .w_full()
                            .flex_none()
                            .max_h(px(300.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .children(self.envs.iter().enumerate().map(|(i, p)| {
                        let cur = *p == self.cwd;
                        let pinned = self.state.pinned.contains(p);
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
                        let (p2, p3) = (p.clone(), p.clone());
                        div()
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .rounded_lg()
                            .overflow_hidden()
                            .bg(if cur { theme::accent_bg() } else { theme::panel() })
                            .child(
                                div()
                                    .id(("env", i))
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_1p5()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme::accent_bg()))
                                    .active(|s| s.opacity(0.7))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .children(self.folder_status(p).map(|st| ui::dot(("env-dot", i), st.color(), matches!(st, LiveStatus::Working | LiveStatus::NeedsPermission))))
                                            .child(div().truncate().text_color(if cur { theme::accent() } else { theme::text() }).child(name)),
                                    )
                                    .child(div().truncate().text_xs().text_color(theme::dim()).child(p.display().to_string()))
                                    .on_click(cx.listener(move |this, _, _, cx| this.new_session(p2.clone(), cx))),
                            )
                            .child(
                                div()
                                    .id(("env-pin", i))
                                    .flex_none()
                                    .px_2()
                                    .cursor_pointer()
                                    .text_color(if pinned { theme::accent() } else { theme::dim() })
                                    .hover(|s| s.text_color(theme::accent()))
                                    .child(if pinned { "★" } else { "☆" })
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_pin(&p3, cx))),
                            )
                    }))
                    ).child(ui::scrollbar("env", self.scrolls.env.clone())))
                    .children(self.envs_loading.then(|| {
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(theme::dim())
                            .child("Loading recent folders…")
                            .with_animation("env-loading", Animation::new(Duration::from_millis(1100)).repeat().with_easing(pulsating_between(0.4, 1.0)), |el, d| el.opacity(d))
                    }))
                    .with_animation("env-open", Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()), |el, d| el.opacity(d))
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(waiting > 0, |d| d.child(div().px_2().text_xs().text_color(theme::warn()).child(format!("{waiting} need{} permission", if waiting == 1 { "s" } else { "" }))))
                    .children(rows.iter().enumerate().map(|(i, (uid, st, title, folder))| {
                        let uid = *uid;
                        let cur = uid == cur_uid;
                        let folder_name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.display().to_string());
                        let shared = rows.iter().filter(|r| r.3 == *folder && r.1 != LiveStatus::Stopped).count() > 1 && *st != LiveStatus::Stopped;
                        let closing = self.confirm_close == Some(uid);
                        let sid = self.live_session_id(uid);
                        if self.rename_live && sid.is_some() && self.renaming == sid {
                            return div()
                                .id(("live", i))
                                .flex_none()
                                .p_1p5()
                                .rounded_lg()
                                .bg(theme::panel())
                                .border_1()
                                .border_color(theme::accent())
                                .child(self.rename_composer.clone())
                                .child(div().text_xs().text_color(theme::dim()).child("Enter saves, empty resets, Esc cancels"));
                        }
                        let mtitle = title.clone();
                        div()
                            .id(("live", i))
                            .group(format!("live-row-{i}"))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2p5()
                            .py_2()
                            .rounded_lg()
                            .cursor_pointer()
                            .bg(if cur { theme::panel() } else { theme::sidebar() })
                            .hover(|d| d.bg(theme::panel()))
                            .child({
                                let unread = !cur && self.parked.iter().any(|p| p.uid == uid && p.unread);
                                let (c, pulse) = Self::session_dot(*st, unread).map_or((st.color(), false), |(c, p, _)| (c, p));
                                ui::dot(("live-dot", i), c, pulse)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().font_weight(if cur { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(title.clone()))
                                    .child({
                                        let unread = !cur && matches!(*st, LiveStatus::Idle | LiveStatus::Background) && self.parked.iter().any(|p| p.uid == uid && p.unread);
                                        let label = if unread { "Done, unread" } else { st.label() };
                                        div().truncate().text_xs().text_color(if shared { theme::warn() } else { theme::dim() }).child(format!("{label}  ·  {folder_name}{}", if shared { "  ·  shared folder" } else { "" }))
                                    }),
                            )
                            .child(
                                div()
                                    .id(("live-close", i))
                                    .flex_none()
                                    .px_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(if closing { theme::danger() } else { theme::dim() })
                                    .when(!closing, |d| d.invisible().group_hover(format!("live-row-{i}"), |d| d.visible()))
                                    .hover(|d| d.text_color(theme::danger()))
                                    .child(if closing { "Close?" } else { "×" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_live(uid, cx)
                                    })),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.switch_to(uid, cx)))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_session_menu(e.position, sid.clone(), Some(uid), mtitle.clone(), cx)
                            }))
                    })),
            )
            .child(div().relative().w_full().flex_1().min_h_0().flex().flex_col().child(
                div()
                    .id("saved-scroll").track_scroll(&self.scrolls.saved)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().flex().items_center().gap_2().px_2().py_1p5().rounded_lg().bg(theme::panel()).child(div().text_color(theme::dim()).child("⌕")).child(div().flex_1().min_w_0().child(self.search.clone())))
                    .child(div().flex().items_center().justify_between().px_2().pt_2().text_xs().text_color(theme::dim()).child(if searching {
                        if self.searching { "Searching…".to_owned() } else if self.search_hits.is_empty() { "No matches".to_owned() } else { format!("{} matches, all folders", self.search_hits.len()) }
                    } else if self.show_archived {
                        "Archived sessions".to_owned()
                    } else if shown.is_empty() {
                        "No saved sessions here".to_owned()
                    } else {
                        "Recent sessions".to_owned()
                    }).children((!searching && (archived_here > 0 || self.show_archived)).then(|| {
                        div()
                            .id("saved-archived-toggle")
                            .cursor_pointer()
                            .hover(|d| d.text_color(theme::accent()))
                            .child(if self.show_archived { "← Recent".to_owned() } else { format!("Archived ({archived_here})") })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_archived = !this.show_archived;
                                cx.notify();
                            }))
                    })))
                    .children(shown.into_iter().enumerate().map(|(i, (s, extra))| {
                        let info = s.clone();
                        let title = self.state.display_title(&s.id, &s.title).to_owned();
                        if !self.rename_live && self.renaming.as_deref() == Some(s.id.as_str()) {
                            return div()
                                .id(("saved", i))
                                .w_full()
                                .p_1p5()
                                .rounded_lg()
                                .bg(theme::panel())
                                .border_1()
                                .border_color(theme::accent())
                                .child(self.rename_composer.clone())
                                .child(div().text_xs().text_color(theme::dim()).child("Enter saves, empty resets, Esc cancels"));
                        }
                        let (rid, rtitle) = (s.id.clone(), title.clone());
                        let (mid, mtitle) = (s.id.clone(), title.clone());
                        let dot = self.live_by_session_id(&s.id).and_then(|(st, unread)| Self::session_dot(st, unread));
                        div()
                            .id(("saved", i))
                            .group(format!("saved-row-{i}"))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_1()
                            .rounded_lg()
                            .hover(|d| d.bg(theme::panel()))
                            .child(
                                div()
                                    .id(("saved-open", i))
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .active(|d| d.opacity(0.7))
                                    .child(div().flex().items_center().gap_1p5().min_w_0().children(dot.map(|(c, pulse, tip)| div().id(("saved-dot", i)).flex_none().tooltip(ui::tip(tip)).child(ui::dot(("saved-dot-in", i), c, pulse)))).child(div().flex_1().min_w_0().truncate().text_sm().child(title)))
                                    .children(extra.map(|e| div().truncate().text_xs().text_color(theme::dim()).child(e)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.search.update(cx, |c, cx| c.clear(cx));
                                        this.open_saved(info.clone(), cx)
                                    })),
                            )
                            .child(
                                div()
                                    .id(("saved-rename", i))
                                    .flex_none()
                                    .px_2()
                                    .cursor_pointer()
                                    .text_color(theme::dim())
                                    .invisible()
                                    .group_hover(format!("saved-row-{i}"), |d| d.visible())
                                    .hover(|d| d.text_color(theme::accent()))
                                    .child("✎")
                                    .on_click(cx.listener(move |this, _, w, cx| this.start_rename(rid.clone(), rtitle.clone(), w, cx))),
                            )
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_session_menu(e.position, Some(mid.clone()), None, mtitle.clone(), cx)
                            }))
                    })),
            ).child(ui::scrollbar("saved", self.scrolls.saved.clone())))
    }

    /// A toolbar pill that opens a popover; `on` highlights it while its popover is open.
    fn chip(&self, id: &'static str, glyph: &'static str, glyph_color: Hsla, label: String, on: bool, enabled: bool) -> Stateful<Div> {
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap_1p5()
            .px_2()
            .py(px(3.))
            .rounded_lg()
            .text_xs()
            .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
            .when(!on, |d| d.text_color(theme::dim()))
            .child(div().text_color(glyph_color).child(glyph))
            .child(label)
            .child(div().text_color(theme::dim()).child(if on { "▴" } else { "▾" }));
        if enabled { d.cursor_pointer().hover(|s| s.bg(theme::surface()).text_color(theme::text())).active(|s| s.opacity(0.7)) } else { d.opacity(0.5) }
    }

    /// Chips for the composer toolbar: model, effort and permission mode (never skip-permissions, hard rule 5).
    /// Each opens a popover (`pop_view`) instead of cycling.
    /// Calls `f` with what the CLI picks when ccx passes no `--model` / `--effort` (settings files are re-read at most
    /// every 3 seconds, or when the working folder changes).
    fn with_cli_defaults<R>(&self, f: impl FnOnce(&crate::cli_defaults::CliDefaults) -> R) -> R {
        let mut c = self.cli_defaults.borrow_mut();
        if !c.as_ref().is_some_and(|(at, cwd, _)| at.elapsed() < Duration::from_secs(3) && *cwd == self.cwd) {
            let extra: Vec<(String, String)> = self.settings.env.iter().cloned().chain(self.opts.env.iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))).collect();
            let d = crate::cli_defaults::CliDefaults::load(&self.cwd, &crate::cli_defaults::Env { extra: &extra });
            *c = Some((Instant::now(), self.cwd.clone(), d));
        }
        f(&c.as_ref().unwrap().2)
    }

    /// The model the CLI runs: the pick, else what the running CLI reported, else env / settings (None: the account
    /// default, not known until the CLI starts).
    fn effective_model(&self) -> Option<String> {
        self.model.map(str::to_owned).or_else(|| self.transcript.init.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty())).or_else(|| self.with_cli_defaults(|d| d.model.clone()))
    }

    /// (effort the CLI runs at, forced by `CLAUDE_CODE_EFFORT_LEVEL`). None when it depends on a model not known yet.
    fn effective_effort(&self) -> (Option<String>, bool) {
        let model = self.effective_model();
        self.with_cli_defaults(|d| match (&d.effort_env, self.effort) {
            (Some(e), _) => (Some(e.clone()), true),
            (None, Some(e)) => (Some(e.to_owned()), false),
            (None, None) => (d.effort(model.as_deref()), false),
        })
    }

    fn status_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.busy();
        let model_label = match MODELS.iter().find(|(_, m)| *m == self.model) {
            Some((l, Some(_))) => l.to_string(),
            _ => self.effective_model().map_or("Default".into(), |m| format!("Default · {}", crate::cli_defaults::model_name(&m))),
        };
        let effort_label = match (self.effective_effort(), self.effort) {
            ((Some(e), true), _) => format!("{} · env", effort_name(&e)),
            (_, Some(e)) => effort_name(e),
            ((Some(e), false), None) => format!("Auto · {}", effort_name(&e)),
            ((None, _), None) => "Auto".into(),
        };
        let effort_label = if self.ultracode { format!("{effort_label} · Ultracode") } else { effort_label };
        let (mg, mc) = mode_glyph(self.mode);
        let toggle = |p: Pop| {
            move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.pop = if this.pop == Some(p) { None } else { Some(p) };
                cx.notify();
            }
        };
        // Wraps onto a second line in a narrow column instead of being clipped.
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(self.chip("chip-model", "◈", theme::dim(), model_label, self.pop == Some(Pop::Model), !busy).tooltip(ui::tip("Model and version")).on_click(cx.listener(toggle(Pop::Model))))
            .child(self.chip("chip-effort", "◔", if self.ultracode { theme::accent() } else { theme::dim() }, effort_label, self.pop == Some(Pop::Effort), !busy).tooltip(ui::tip("Effort and Ultracode")).on_click(cx.listener(toggle(Pop::Effort))))
            .child(self.chip("chip-mode", mg, mc, self.mode.label().to_owned(), self.pop == Some(Pop::Mode), true).tooltip(ui::tip("Permission mode  ·  Shift+Tab")).on_click(cx.listener(toggle(Pop::Mode))))
            .children(self.worktree_chip(cx))
    }

    /// The Worktree toggle. Offered for a session that has not started yet, in a git repository; afterwards it only
    /// shows whether this session was started in a worktree.
    fn worktree_chip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let fresh = self.session.is_none() && self.turns == 0 && self.resume.is_none() && self.transcript.items.is_empty();
        if !in_git_repo(&self.cwd) || (!fresh && !self.worktree) {
            return None;
        }
        let tip = if fresh { "Run this session in its own git worktree (.claude/worktrees). Applies when the first message is sent." } else { "This session runs in its own git worktree" };
        let chip = self.chip("chip-worktree", "⎇", if self.worktree { theme::accent() } else { theme::dim() }, if self.worktree { "Worktree on".into() } else { "Worktree".into() }, self.worktree, fresh).tooltip(ui::tip(tip));
        Some(if fresh {
            chip.on_click(cx.listener(|this, _, _, cx| {
                this.worktree = !this.worktree;
                ccx_log::info!("worktree toggle -> {}", this.worktree);
                cx.notify();
            }))
        } else {
            chip
        })
    }

    /// The open model / effort / mode popover, shown just above the composer.
    fn pop_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // The mode picker stays usable mid-turn; model and effort wait for the turn to end.
        let which = self.pop.filter(|p| *p == Pop::Mode || !self.busy())?;
        type Act = Box<dyn Fn(&mut ChatView, &mut Context<ChatView>)>;
        // (glyph, glyph colour, label, second line, selected, action)
        let rows: Vec<(&'static str, Hsla, String, Option<String>, bool, Act)> = match which {
            Pop::Model => {
                // What "Default" resolves to: the running CLI's report, else env / settings.
                let default_now = self.transcript.init.as_ref().map(|i| i.model.clone()).filter(|m| !m.is_empty() && self.model.is_none()).or_else(|| self.with_cli_defaults(|d| d.model.clone()));
                MODELS
                    .iter()
                    .map(|(l, m)| {
                        let m = *m;
                        let sub = match m {
                            None => Some(default_now.as_deref().map_or("Your account's default (shown once the CLI starts)".to_owned(), |d| format!("The CLI picks {}", crate::cli_defaults::model_name(d)))),
                            Some(id) if !id.starts_with("claude-") => Some("Always the newest version".to_owned()),
                            _ => None,
                        };
                        ("◈", theme::dim(), l.to_string(), sub, self.model == m, Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.set_model(m, cx)) as Act)
                    })
                    .collect()
            }
            Pop::Effort => {
                let model = self.effective_model();
                let auto_now = self.with_cli_defaults(|d| d.effort(model.as_deref()));
                EFFORTS
                    .iter()
                    .map(|(l, e, d)| {
                        let e = *e;
                        let sub = match (e, &auto_now) {
                            (None, Some(a)) => format!("The CLI picks {} for this model", effort_name(a)),
                            (None, None) => "The model's default (shown once the CLI starts)".to_owned(),
                            _ => d.to_string(),
                        };
                        ("◔", theme::dim(), l.to_string(), Some(sub), self.effort == e, Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.set_effort(e, cx)) as Act)
                    })
                    .collect()
            }
            Pop::Mode => PermissionMode::ALL
                .iter()
                .map(|mm| {
                    let mm = *mm;
                    let (g, c) = mode_glyph(mm);
                    (g, c, mm.label().to_string(), Some(mm.hint().to_string()), self.mode == mm, Box::new(move |t: &mut Self, cx: &mut Context<Self>| t.set_mode(mm, cx)) as Act)
                })
                .collect(),
        };
        let title = match which {
            Pop::Model => "Model",
            Pop::Effort => "Effort",
            Pop::Mode => "Permission mode",
        };
        let items = rows.into_iter().enumerate().map(|(i, (g, c, label, sub, on, act))| {
            div()
                .id(("pop", i))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(6.))
                .rounded_lg()
                .cursor_pointer()
                .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
                .when(!on, |d| d.text_color(theme::text()))
                .hover(|s| s.bg(theme::accent_bg()))
                .active(|s| s.opacity(0.7))
                .child(div().w(px(16.)).flex_none().text_color(c).child(g))
                .child(div().flex_1().min_w_0().flex().flex_col().child(label).children(sub.map(|t| div().text_xs().text_color(theme::dim()).child(t))))
                .child(div().flex_none().text_color(theme::accent()).child(if on { "✓" } else { "" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    act(this, cx);
                    this.pop = None;
                    cx.notify();
                }))
        });
        // Ultracode is a switch next to the effort levels, not one of them (it stays on at any level).
        let ultracode = (which == Pop::Effort).then(|| {
            div()
                .id("pop-ultracode")
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .mt_1()
                .px_2()
                .py(px(6.))
                .rounded_lg()
                .border_t_1()
                .border_color(theme::border())
                .cursor_pointer()
                .hover(|s| s.bg(theme::accent_bg()))
                .active(|s| s.opacity(0.7))
                .child(div().w(px(16.)).flex_none().text_color(theme::accent()).child("✦"))
                .child(div().flex_1().min_w_0().flex().flex_col().child("Ultracode").child(div().text_xs().text_color(theme::dim()).child("Applies at the next message")))
                .child(switch(self.ultracode))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_ultracode(cx)))
        });
        // A zero-height anchor just above the composer: the popover floats over the transcript (absolute, growing
        // upwards) instead of taking layout space, so opening it never pushes the chat up.
        Some(
            div().w_full().h_0().relative().child(div().absolute().bottom_0().left_0().right_0().flex().justify_center().px_6().pb_1().child(
                div().w_full().max_w(px(self.settings.width.px())).flex().child(
                    div()
                        .id("pop-card")
                        .occlude()
                        .w(px(290.))
                        .max_h(px(380.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .p_1p5()
                        .rounded_xl()
                        .bg(theme::surface())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(2))
                        .child(div().flex_none().flex().items_center().justify_between().px_2().pb_1().child(ui::label(title)).children((which == Pop::Mode).then(|| ui::kbd("Shift+Tab"))))
                        .children((which == Pop::Effort).then(|| self.with_cli_defaults(|d| d.effort_env.clone())).flatten().map(|e| {
                            div().flex_none().px_2().pb_1().text_xs().text_color(theme::warn()).child(format!("CLAUDE_CODE_EFFORT_LEVEL={e} is set and overrides the level picked here."))
                        }))
                        .child(div().relative().flex().flex_col().min_h_0().child(div().id("pop-scroll").track_scroll(&self.scrolls.pop).flex().flex_col().gap(px(2.)).min_h_0().overflow_y_scroll().children(items)).child(ui::scrollbar("pop", self.scrolls.pop.clone())))
                        .children(ultracode)
                        .with_animation(
                            match which {
                                Pop::Model => "pop-model",
                                Pop::Effort => "pop-effort",
                                Pop::Mode => "pop-mode",
                            },
                            Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                            |el, d| el.opacity(d).relative().top(px((1.0 - d) * 6.0)),
                        ),
                ),
            )),
        )
    }

    /// The task checklist of the newest `TodoWrite`: (status, text shown). In-progress items show their `activeForm`.
    fn todos(&self) -> Vec<(String, String)> {
        let list = self.transcript.items.iter().rev().find_map(|i| match i {
            Item::Tool(t) if t.name == "TodoWrite" => t.input.as_ref().and_then(|v| v.get("todos")).and_then(Value::as_array),
            _ => None,
        });
        list.map(|a| {
            a.iter()
                .filter_map(|t| {
                    let status = t.get("status")?.as_str()?.to_owned();
                    let text = if status == "in_progress" { t.get("activeForm").or_else(|| t.get("content")) } else { t.get("content") }?.as_str()?.to_owned();
                    Some((status, text))
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// Recompute the disk-based tips when the session, turn count or folder changed, or every 30 s.
    fn refresh_tips(&mut self) {
        let n = self.transcript.items.len();
        let fresh = self.tips_key.as_ref().is_some_and(|(u, t, c, len, at)| *u == self.uid && *t == self.turns && *c == self.cwd && *len == n && at.elapsed() < Duration::from_secs(30));
        if fresh {
            return;
        }
        let mut out = Vec::new();
        let mem: Vec<(PathBuf, u64)> = crate::tips::memory_files(&self.cwd).into_iter().filter_map(|p| Some((p.clone(), std::fs::metadata(&p).ok()?.len()))).collect();
        out.extend(crate::tips::bulky_memory(&mem));
        let mut paths: Vec<&PathBuf> = self.edited.values().flat_map(|c| c.files.iter().map(|f| &f.0)).collect();
        paths.sort();
        paths.dedup();
        let files: Vec<(PathBuf, usize)> = paths.into_iter().take(40).filter_map(|p| Some((p.clone(), crate::tips::line_count(p)?))).collect();
        out.extend(crate::tips::long_files(&files));
        // Usage guidance from this session's tool calls (recomputed when the transcript grows, not every frame).
        let tools: Vec<crate::tips::ToolUse> = self
            .transcript
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Tool(t) => Some(crate::tips::ToolUse {
                    id: &t.id,
                    name: &t.name,
                    input: t.input.as_ref(),
                    result_len: t.result.as_ref().map_or(0, |r| r.len()),
                    failed: t.status == ToolStatus::Error,
                }),
                _ => None,
            })
            .collect();
        out.extend(crate::tips::failed_run(&tools));
        out.extend(crate::tips::repeated_reads(&tools));
        out.extend(crate::tips::big_output(&tools));
        out.extend(crate::tips::subagents(&tools));
        self.tips_static = out;
        self.tips_key = Some((self.uid, self.turns, self.cwd.clone(), n, Instant::now()));
    }

    /// Every current tip: the message being typed, context fill, then the cached disk-based ones.
    fn current_tips(&self, cx: &App) -> Vec<crate::tips::Tip> {
        let mut v: Vec<crate::tips::Tip> = Vec::new();
        v.extend(crate::tips::long_message(self.composer.read(cx).text()));
        v.extend(crate::tips::context(self.context_fraction()));
        let idle = if self.busy() { None } else { self.transcript.last_result_at.map(|t| t.elapsed()) };
        v.extend(crate::tips::cache_cold(idle, self.transcript.context_tokens, self.turns));
        v.extend(self.pace_tip());
        v.extend(self.tips_static.iter().cloned());
        v.retain(|t| !self.tips_dismissed.contains(&t.key));
        v
    }

    /// The 5-hour pace hint: only on a heavy model or high effort, where there is something lighter to switch to.
    fn pace_tip(&self) -> Option<crate::tips::Tip> {
        let l = self.accounts.limit(accounts::FIVE_HOUR)?;
        let now = SystemTime::now();
        if l.has_reset(now) {
            return None;
        }
        let model = self.effective_model().unwrap_or_default();
        let heavy = if model.contains("opus") || model.contains("fable") {
            Some(crate::cli_defaults::model_name(&model))
        } else {
            self.effective_effort().0.filter(|e| matches!(e.as_str(), "high" | "xhigh" | "max")).map(|e| format!("{e} effort"))
        };
        let n = accounts::epoch(now);
        crate::tips::limit_pace(Some(l.pct), l.resets_at.map(|r| r.saturating_sub(n)), l.resets_at, heavy.as_deref())
    }

    fn dismiss_tip(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.tips_dismissed.contains(&key) {
            self.tips_dismissed.push(key);
        }
        if !cfg!(test) {
            if let Some(p) = crate::tips::dismissed_path() {
                if let Err(e) = crate::tips::save_dismissed(&p, &self.tips_dismissed) {
                    ccx_log::warn!("could not save dismissed tips: {e}");
                }
            }
        }
        if self.current_tips(cx).is_empty() {
            self.tips_open = None;
        }
        cx.notify();
    }

    /// The list opened from the tips chip: every tip in full, each with Dismiss.
    fn tips_popover(&self, pos: Point<Pixels>, tips: &[crate::tips::Tip], cx: &mut Context<Self>) -> impl IntoElement {
        let rows = tips.iter().enumerate().map(|(i, t)| {
            let key = t.key.clone();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_lg()
                .bg(theme::panel())
                .child(div().flex().gap_1p5().child(div().flex_none().text_color(if t.warn { theme::warn() } else { theme::dim() }).child(if t.warn { "⚠" } else { "💡" })).child(div().flex_1().min_w_0().child(t.text.clone())))
                .child(
                    div().flex().justify_end().child(
                        ui::button(("tip-dismiss", i), "Dismiss", Kind::Ghost)
                            .text_xs()
                            .tooltip(ui::tip("Hide this tip; it comes back only for something new"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dismiss_tip(key.clone(), cx);
                            })),
                    ),
                )
        });
        let card = div()
            .id("tips-popover")
            .occlude()
            .w(px(380.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2()
            .rounded_xl()
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .shadow(theme::elevation(2))
            .text_xs()
            .child(div().px_1().text_color(theme::dim()).child("Ways to save usage and time in this session"))
            .children(rows)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tips_open = None;
                this.tips_closed_at = Some(Instant::now());
                cx.notify();
            }));
        deferred(anchored().position(pos).snap_to_window_with_margin(px(8.)).child(card)).with_priority(2)
    }

    /// Elapsed time of the running turn ("42s", "3m 05s"), for the header.
    fn turn_elapsed(&self) -> Option<String> {
        self.turn_started.filter(|_| self.busy()).map(|t| {
            let s = t.elapsed().as_secs();
            if s >= 60 { format!("{}m {:02}s", s / 60, s % 60) } else { format!("{s}s") }
        })
    }

    /// Above the composer, like Claude Code's footer: the background tasks still running (Bash `run_in_background`,
    /// background agents). Shown whether or not a turn is running, since they outlive it. Static (no spinner): a task
    /// can run for hours and a looping animation would keep the window redrawing the whole time.
    fn background_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        const SHOWN: usize = 4;
        let tasks = &self.transcript.background;
        if tasks.is_empty() || !self.session.as_ref().is_some_and(|s| s.is_alive()) {
            return None;
        }
        let n = tasks.len();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(theme::dim())
            .child(div().w(px(12.)).flex_none().text_color(theme::accent()).child("◉"))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(theme::text()).child(format!("{n} background task{}", if n == 1 { "" } else { "s" })))
            .child(div().flex_1().min_w_0().truncate().child(if self.busy() { "" } else { "running after the turn ended" }));
        let rows = tasks.iter().take(SHOWN).map(|t| {
            let id = t.task_id.clone();
            div()
                .id(SharedString::from(format!("bg-task-{id}")))
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .rounded_md()
                .cursor_pointer()
                .hover(|d| d.bg(theme::accent().opacity(0.08)))
                .tooltip(ui::tip("View output"))
                .on_click(cx.listener(move |this, _, _, cx| this.open_bg_output(&id, cx)))
                .child(div().w(px(12.)).flex_none())
                .child(div().flex_none().text_xs().text_color(theme::dim()).font_family(ui::MONO).child(bg_output::kind_label(&t.task_type)))
                .child(div().flex_1().min_w_0().truncate().child(if t.description.is_empty() { t.task_id.clone() } else { t.description.clone() }))
                .child(div().flex_none().text_xs().text_color(theme::dim()).child("view ›"))
        });
        let more = (n > SHOWN).then(|| div().pl(px(20.)).text_xs().text_color(theme::dim()).child(format!("and {} more", n - SHOWN)));
        Some(
            div().w_full().flex().justify_center().px_6().pb_1().child(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px_3()
                    .py(px(7.))
                    .rounded_xl()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::accent().opacity(0.15))
                    .child(head)
                    .children(rows)
                    .children(more),
            ),
        )
    }

    /// Above the composer: the task checklist (collapsible), only when Claude keeps one. What Claude is doing and the
    /// elapsed time live in the header, so there is no separate status card. Stays after the turn only while the
    /// checklist still has open items.
    fn activity_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let busy = self.busy();
        let todos = self.todos();
        let done = todos.iter().filter(|(s, _)| s == "completed").count();
        if todos.is_empty() || (!busy && done == todos.len()) {
            return None;
        }
        let waiting = !self.transcript.permissions.is_empty();
        let collapsed = self.todos_collapsed;
        let head_label = if busy {
            todos.iter().find(|(s, _)| s == "in_progress").map(|(_, t)| t.clone()).unwrap_or_else(|| "Tasks".to_owned())
        } else {
            "Paused".to_owned()
        };
        let head = div()
            .id("activity-head")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(7.))
            .when(!todos.is_empty(), |d| d.cursor_pointer())
            .child(if busy && !waiting { ui::spinner("act-spin", theme::accent()).into_any_element() } else { div().w(px(12.)).flex_none().text_color(theme::warn()).child("◐").into_any_element() })
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(if waiting { theme::warn() } else { theme::text() }).child(if busy && !waiting { format!("{head_label}…") } else { head_label }))
            .children((!todos.is_empty()).then(|| div().flex_none().text_xs().text_color(theme::dim()).child(format!("{done} of {} done", todos.len()))))
            .children((!todos.is_empty()).then(|| div().flex_none().w(px(10.)).text_xs().text_color(theme::dim()).child(if collapsed { "▸" } else { "▾" })))
            .on_click(cx.listener(|this, _, _, cx| {
                this.todos_collapsed = !this.todos_collapsed;
                cx.notify();
            }));
        let list = (!collapsed && !todos.is_empty()).then(|| {
            div().flex().flex_col().gap(px(5.)).px_3().pt_1().pb_2p5().border_t_1().border_color(theme::border()).children(todos.iter().enumerate().map(|(i, (st, text))| {
                let (mark, text_el): (AnyElement, Div) = match st.as_str() {
                    "completed" => (div().w(px(14.)).flex_none().text_color(theme::ok()).child("✓").into_any_element(), div().text_color(theme::dim()).line_through().child(text.clone())),
                    "in_progress" if busy && !waiting => (div().w(px(14.)).flex_none().child(ui::spinner(("todo-spin", i), theme::accent())).into_any_element(), div().font_weight(FontWeight::MEDIUM).child(text.clone())),
                    "in_progress" => (div().w(px(14.)).flex_none().text_color(theme::accent()).child("◐").into_any_element(), div().font_weight(FontWeight::MEDIUM).child(text.clone())),
                    _ => (div().w(px(14.)).flex_none().text_color(theme::dim()).child("○").into_any_element(), div().text_color(theme::text()).child(text.clone())),
                };
                div().flex().items_start().gap_2().text_sm().child(mark).child(text_el.flex_1().min_w_0())
            }))
        });
        Some(
            div().w_full().flex().justify_center().px_6().pb_1().child(ui::enter(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .flex_col()
                    .rounded_xl()
                    .overflow_hidden()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::accent().opacity(if busy { 0.35 } else { 0.15 }))
                    .child(head)
                    .children(list),
                "activity-card",
                200,
                8.,
            )),
        )
    }

    /// What the session is doing right now, for the top bar while busy.
    fn activity_label(&self) -> String {
        if !self.transcript.permissions.is_empty() {
            return "Waiting for approval".into();
        }
        match self.transcript.items.last() {
            Some(Item::Thinking { .. }) => "Thinking".into(),
            Some(Item::Tool(t)) if t.status == ToolStatus::Running => format!("Running {}", t.name),
            Some(Item::Text { .. }) => "Writing".into(),
            _ => "Working".into(),
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.cwd.display().to_string());
        let busy = self.busy();
        let title = self.title_for(&self.transcript, self.current_session_id());
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .h(px(46.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .px_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .children((!self.settings.sidebar_open).then(|| ui::icon_button("hdr-sidebar", "☰", false).tooltip(ui::tip("Show sidebar  ·  Ctrl+B")).on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))))
                            .child(div().pl_1().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                            .when(!self.settings.sidebar_open, |d| d.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(theme::panel())
                                    .border_1()
                                    .border_color(theme::border())
                                    .text_xs()
                                    .text_color(theme::dim())
                                    .child(env),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_none()
                            .children((busy && self.transcript.permissions.is_empty()).then(|| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2()
                                    .text_xs()
                                    .text_color(theme::accent())
                                    .child(ui::spinner("hdr-spin", theme::accent()))
                                    .child(ui::breathing(div().child(format!("{}…", self.activity_label())), "hdr-working"))
                                    .children(self.turn_elapsed().map(|e| div().text_color(theme::dim()).child(e)))
                            }))
                            .children(self.pending_badge())
                            .child(ui::icon_button("hdr-context", "◫", self.settings.context_open).tooltip(ui::tip("Context panel  ·  Ctrl+Shift+B")).on_click(cx.listener(|this, _, _, cx| this.toggle_context(cx))))
                            .child(ui::icon_button("hdr-settings", "⚙", self.settings_open).tooltip(ui::tip("Settings  ·  Ctrl+,")).on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)))),
                    ),
            )
            .child(div().w_full().h(px(2.)).relative().child(div().absolute().bottom_0().w_full().h(px(1.)).bg(theme::border())).children(busy.then(|| ui::activity_bar("hdr-activity"))))
    }

    fn toggle_context(&mut self, cx: &mut Context<Self>) {
        self.settings.context_open = !self.settings.context_open;
        self.settings.save();
        cx.notify();
    }

    fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        self.pop = None;
        self.settings_search.update(cx, |c, cx| c.clear(cx));
        cx.notify();
    }

    /// Set the UI zoom (percent). Row heights change, so every transcript list is measured again, keeping the
    /// visible one at the same item.
    fn set_zoom(&mut self, pct: u32, cx: &mut Context<Self>) {
        let pct = crate::settings::clamp_zoom(pct as f64);
        if pct == self.settings.zoom {
            return;
        }
        self.settings.zoom = pct;
        ui::set_zoom(pct as f32 / 100.0);
        let top = self.list.logical_scroll_top();
        self.list.reset(self.list.item_count());
        self.list.scroll_to(ListOffset { item_ix: top.item_ix, offset_in_item: gpui::px(0.) });
        for p in &self.parked {
            p.list.reset(p.list.item_count());
            p.list.scroll_to(ListOffset { item_ix: usize::MAX, offset_in_item: gpui::px(0.) });
        }
        self.settings.save();
        cx.notify();
    }

    fn zoom_step(&mut self, dir: i32, cx: &mut Context<Self>) {
        let step = crate::settings::ZOOM.2 as i32;
        self.set_zoom((self.settings.zoom as i32 + dir * step).max(0) as u32, cx);
    }

    fn set_fps(&mut self, fps: u32, cx: &mut Context<Self>) {
        self.settings.fps = fps;
        ui::set_fps(fps);
        self.settings.save();
        cx.notify();
    }

    fn set_width(&mut self, w: crate::settings::Width, cx: &mut Context<Self>) {
        self.settings.width = w;
        self.settings.save();
        cx.notify();
    }

    /// Right panel: Environment (project, path) and Context (model, plan usage, last turn), Outputs and Changes.
    fn context_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let card = |t: &str| div().flex().flex_col().gap_2().pb_4().border_b_1().border_color(theme::border()).child(ui::label(t));
        let row = |k: &str, v: String| div().flex().items_baseline().justify_between().gap_2().child(div().flex_none().text_color(theme::dim()).child(k.to_owned())).child(div().min_w_0().truncate().child(v));
        let bar = |label: &str, frac: f32| {
            let f = frac.clamp(0.0, 1.0);
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(div().flex().justify_between().child(div().text_color(theme::dim()).child(label.to_owned())).child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{:.0}%", f * 100.0))))
                .child(ui::bar(f, 6.))
        };
        let env = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ctx = card("Context")
            .children(self.context_fraction().map(|f| {
                let used = self.transcript.context_tokens;
                div().flex().flex_col().gap_1().child(bar("Context window", f)).child(div().text_color(theme::dim()).child(format!("{} of {} tokens", human(used), human(self.context_window()))))
            }))
            // The active account's 5-hour and weekly limits, side by side, updated live from any running session.
            .child(self.plan_usage())
            .child(row("Model", self.transcript.init.as_ref().map_or("not started".into(), |i| crate::cli_defaults::model_name(&i.model))))
            .child(row("Effort", self.effective_effort().0.map_or("model default".into(), |e| effort_name(&e))))
            .child(row("Mode", self.mode.label().to_owned()))
            .children(self.transcript.last_result.as_ref().map(|r| row("Last turn", format!("${:.3} · {:.1}s", r.total_cost_usd, r.duration_ms as f64 / 1000.0))));
        let panel = div()
            .id("context-panel")
            .size_full()
            .track_scroll(&self.scrolls.context)
            .overflow_y_scroll()
            .bg(theme::sidebar())
            .border_l_1()
            .border_color(theme::border())
            .text_xs()
            .child(ui::enter(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_4()
                    .child(
                        card("Environment")
                            // Wraps rather than truncating: `truncate()` here collapsed the name to just "…".
                            .child(div().w_full().min_w_0().text_sm().font_weight(FontWeight::SEMIBOLD).child(env))
                            .child(div().w_full().min_w_0().text_color(theme::dim()).child(self.cwd.display().to_string()))
                            .child(self.remote_row(cx)),
                    )
                    .child(ctx)
                    .children(self.accounts_card(cx))
                    .child(self.outputs_section(&card))
                    .child(self.changes_section(&card))
                    .children(self.improvements_section(&card, cx))
                    .children(self.processes_section(&card)),
                "ctx-in",
                300,
                8.,
            ));
        div().relative().w(px(self.settings.context_w)).h_full().flex_none().child(panel).child(ui::scrollbar("context", self.scrolls.context.clone()))
    }

    /// Files this session changed, newest card last, merged per path (from the Edited-files cards).
    fn changed_files(&self) -> Vec<(PathBuf, usize, usize)> {
        let mut out: Vec<(PathBuf, usize, usize)> = Vec::new();
        let mut cards: Vec<(&String, &EditedCard)> = self.edited.iter().collect();
        cards.sort_by_key(|(a, _)| a.trim_start_matches('u').parse::<u64>().unwrap_or(0));
        for (_, c) in cards {
            for (p, a, r) in &c.files {
                match out.iter_mut().find(|(q, _, _)| q == p) {
                    Some(e) => {
                        e.1 += a;
                        e.2 += r;
                    }
                    None => out.push((p.clone(), *a, *r)),
                }
            }
        }
        out
    }

    fn outputs_section(&self, head: &dyn Fn(&str) -> Div) -> Div {
        let files = self.changed_files();
        let body = if files.is_empty() {
            div().text_color(theme::dim()).child("Files this session writes appear here.")
        } else {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .children(files.iter().take(8).map(|(p, _, _)| {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let rel = p.strip_prefix(&self.cwd).map(|r| r.display().to_string()).unwrap_or_else(|_| p.display().to_string());
                    div().w_full().min_w_0().flex().flex_col().child(div().w_full().truncate().child(name)).child(div().w_full().truncate().text_color(theme::dim()).child(rel))
                }))
                .children((files.len() > 8).then(|| div().text_color(theme::dim()).child(format!("+{} more", files.len() - 8))))
        };
        head("Outputs").child(body)
    }

    fn changes_section(&self, head: &dyn Fn(&str) -> Div) -> Div {
        let files = self.changed_files();
        let (a, r) = files.iter().fold((0, 0), |(a, r), (_, x, y)| (a + x, r + y));
        let body = if files.is_empty() {
            div().text_color(theme::dim()).child("No edits yet.")
        } else {
            let f = if a + r == 0 { 0.5 } else { a as f32 / (a + r) as f32 };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_base().font_weight(FontWeight::BOLD).text_color(theme::ok()).child(format!("+{a}")))
                        .child(div().text_base().font_weight(FontWeight::BOLD).text_color(theme::danger()).child(format!("−{r}")))
                        .child(div().text_color(theme::dim()).child(format!("in {} {}", files.len(), if files.len() == 1 { "file" } else { "files" }))),
                )
                .child(div().w_full().h(px(6.)).flex().rounded_full().overflow_hidden().bg(theme::danger().opacity(0.85)).child(div().h_full().w(relative(f)).bg(theme::ok())))
        };
        head("Changes").child(body)
    }

    /// Settings modal: left nav (only Appearance has content yet) with a search box, rows of label + description + control.
    fn settings_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.settings_open {
            return None;
        }
        let q = self.settings_search.read(cx).text().trim().to_lowercase();
        let dark = self.settings.theme == theme::Mode::Dark;
        let theme_ctl = ui::segmented(vec![("set-dark", "☾  Dark", dark), ("set-light", "☼  Light", !dark)], false, |i| {
            let m = if i == 0 { theme::Mode::Dark } else { theme::Mode::Light };
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_theme(m, cx)))
        });
        let width_ctl = ui::segmented(
            crate::settings::Width::ALL.iter().enumerate().map(|(i, w)| (["set-w-narrow", "set-w-medium", "set-w-wide"][i], ["Narrow", "Medium", "Wide"][i], self.settings.width == *w)).collect(),
            false,
            |i| {
                let w = crate::settings::Width::ALL[i];
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_width(w, cx)))
            },
        );
        let zoom = self.settings.zoom;
        let zoom_ctl = div()
            .flex()
            .items_center()
            .gap_1()
            .child(ui::icon_button("set-zoom-out", "−", false).tooltip(ui::tip("Zoom out  ·  Ctrl+-")).on_click(cx.listener(|t, _, _, cx| t.zoom_step(-1, cx))))
            .child(
                div()
                    .id("set-zoom-reset")
                    .w(px(52.))
                    .flex()
                    .justify_center()
                    .font_family(ui::MONO)
                    .cursor_pointer()
                    .tooltip(ui::tip("Reset to 100 %  ·  Ctrl+0"))
                    .on_click(cx.listener(|t, _, _, cx| t.set_zoom(100, cx)))
                    .child(format!("{zoom} %")),
            )
            .child(ui::icon_button("set-zoom-in", "+", false).tooltip(ui::tip("Zoom in  ·  Ctrl+=")).on_click(cx.listener(|t, _, _, cx| t.zoom_step(1, cx))));
        const FPS_IDS: [&str; 4] = ["set-fps-30", "set-fps-60", "set-fps-120", "set-fps-144"];
        const FPS_LABELS: [&str; 4] = ["30", "60", "120", "144"];
        let fps_ctl = ui::segmented(
            crate::settings::FPS.iter().enumerate().map(|(i, f)| (FPS_IDS[i], FPS_LABELS[i], self.settings.fps == *f)).collect(),
            false,
            |i| {
                let f = crate::settings::FPS[i];
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_fps(f, cx)))
            },
        );
        let open = self.settings.context_open;
        let panel_ctl = ui::segmented(vec![("set-ctx-on", "Shown", open), ("set-ctx-off", "Hidden", !open)], false, |i| {
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                if t.settings.context_open != (i == 0) {
                    t.toggle_context(cx)
                }
            }))
        });
        // On/off switches stored in settings.json; they apply to sessions started afterwards.
        let switch = |id_on: &'static str, id_off: &'static str, on: bool, set: fn(&mut crate::settings::Settings, bool)| {
            let c: &Context<Self> = &*cx;
            ui::segmented(vec![(id_on, "On", on), (id_off, "Off", !on)], false, move |i| {
                Box::new(c.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                    set(&mut t.settings, i == 0);
                    t.settings.save();
                    cx.notify();
                }))
            })
        };
        let eff_ctl = switch("set-eff-on", "set-eff-off", self.settings.efficiency, |s, v| s.efficiency = v);
        let think_ctl = switch("set-think-on", "set-think-off", self.settings.thinking_summaries, |s, v| s.thinking_summaries = v);
        let page = self.settings_page;
        let rows: Vec<(&str, &str, AnyElement)> = if page == SettingsPage::Accounts { self.accounts_settings_rows(cx) } else if page == SettingsPage::Window { self.window_settings_rows(cx) } else { vec![
            ("Theme", "Dark is the default. Ctrl+Shift+L switches.", theme_ctl.into_any_element()),
            ("Zoom", "Scales the whole interface. Ctrl+= / Ctrl+- / Ctrl+0.", zoom_ctl.into_any_element()),
            ("Transcript width", "How wide the conversation column is.", width_ctl.into_any_element()),
            ("Animation frame rate", "Frames per second for spinners and the activity glow while Claude works.", fps_ctl.into_any_element()),
            ("Context panel", "Environment and usage on the right. Ctrl+Shift+B toggles.", panel_ctl.into_any_element()),
            ("Efficiency guidance", "A short guide in Claude's system prompt: trust output over misleading exit codes, fetch cut-off output, get line ranges right. New sessions.", eff_ctl.into_any_element()),
            ("Thinking summaries", "Show what Claude thought in the Thought rows (otherwise the API sends no thinking text). New sessions.", think_ctl.into_any_element()),
        ] };
        let shown: Vec<AnyElement> = rows
            .into_iter()
            .filter(|(l, d, _)| q.is_empty() || l.to_lowercase().contains(&q) || d.to_lowercase().contains(&q))
            .map(|(l, d, ctl)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .py_3()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(div().flex_1().min_w_0().flex().flex_col().gap_0p5().child(div().font_weight(FontWeight::SEMIBOLD).child(l)).child(div().text_xs().text_color(theme::dim()).child(d)))
                    .child(div().flex_none().child(ctl))
                    .into_any_element()
            })
            .collect();
        let empty = shown.is_empty();
        let nav = |label: &'static str, p: Option<SettingsPage>, cx: &mut Context<Self>| {
            let on = p == Some(page);
            div()
                .id(label)
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(5.))
                .rounded_lg()
                .when(on, |d| d.bg(theme::panel()).text_color(theme::text()).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(theme::dim()))
                .when(p.is_none(), |d| d.opacity(0.55))
                .when(p.is_some(), |d| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    this.settings_page = p.unwrap();
                    cx.notify();
                })))
                .child(label)
        };
        let scrim = if theme::mode() == theme::Mode::Dark { hsla(0., 0., 0., 0.5) } else { hsla(0., 0., 0., 0.22) };
        Some(
            div()
                .id("settings-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(scrim)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)))
                .child(ui::enter(
                    div()
                        .id("settings-card")
                        .w(px(780.))
                        .max_w_full()
                        .h(px(500.))
                        .max_h_full()
                        .flex()
                        .rounded_2xl()
                        .overflow_hidden()
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(3))
                        // Clicks inside the card must not reach the scrim.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .id("settings-nav")
                                .w(px(210.))
                                .flex_none()
                                .h_full()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .bg(theme::sidebar())
                                .border_r_1()
                                .border_color(theme::border())
                                .child(div().mb_2().flex().items_center().gap_2().px_2().py_1p5().rounded_lg().bg(theme::panel()).border_1().border_color(theme::border()).child(div().text_color(theme::dim()).child("⌕")).child(div().flex_1().min_w_0().child(self.settings_search.clone())))
                                .child(nav("Appearance", Some(SettingsPage::Appearance), cx))
                                .child(nav("Accounts", Some(SettingsPage::Accounts), cx))
                                .child(nav("Window", Some(SettingsPage::Window), cx))
                                .children(["Usage", "Notifications", "Privacy", "Plugins", "Code", "About"].map(|l| nav(l, None, cx))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .flex_col()
                                .pt_5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_none()
                                        .justify_between()
                                        .items_center()
                                        .px_5()
                                        .pb_2()
                                        .child(div().text_xl().font_weight(FontWeight::BOLD).child(match page { SettingsPage::Accounts => "Accounts", SettingsPage::Window => "Window", SettingsPage::Appearance => "Appearance" }))
                                        .child(ui::icon_button("settings-close", "✕", false).tooltip(ui::tip("Close  ·  Esc")).on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)))),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .child(
                                            div()
                                                .id("settings-rows")
                                                .track_scroll(&self.scrolls.settings)
                                                .size_full()
                                                .overflow_y_scroll()
                                                .px_5()
                                                .pb_5()
                                                .children(shown)
                                                .children(empty.then(|| div().py_4().text_color(theme::dim()).child("No settings match your search."))),
                                        )
                                        .child(ui::scrollbar("settings", self.scrolls.settings.clone())),
                                ),
                        ),
                    "settings-in",
                    280,
                    14.,
                )),
        )
    }

    /// "N awaiting approval", shown whenever a permission is pending, wherever the transcript is scrolled to.
    fn pending_badge(&self) -> Option<Div> {
        let n = self.transcript.permissions.len();
        (n > 0).then(|| {
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(2.))
                .rounded_full()
                .bg(theme::warn().opacity(0.14))
                .border_1()
                .border_color(theme::warn().opacity(0.5))
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::warn())
                .child(ui::dot("badge-dot", theme::warn(), true))
                .child(format!("{n} awaiting approval"))
        })
    }

    fn permission_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.ask_showing() || self.plan_showing() {
            return None;
        }
        let p = self.transcript.permissions.first()?.clone();
        let more = self.transcript.permissions.len() - 1;
        let preview = self.preview(&p.tool_use_id, &p.tool_name, &p.input);
        let summary = ccx_session::transcript::summarize(&p.tool_name, Some(&p.input));
        let session_label = (!p.suggestions.is_empty()).then(|| suggestions_label(&p.suggestions));
        let (glyph, gcolor) = tool_glyph(&p.tool_name);
        let mut buttons = div().flex().flex_wrap().items_center().gap_2().child(ui::button("perm-allow", "Allow once", Kind::Primary).on_click(cx.listener(|this, _, w, cx| {
            this.answer_permission(Decision::Allow, cx);
            w.focus(&this.composer.focus_handle(cx));
        })));
        if let Some(l) = session_label {
            buttons = buttons.child(ui::button("perm-session", l, Kind::Secondary).on_click(cx.listener(|this, _, w, cx| {
                this.answer_permission(Decision::AllowForSession, cx);
                w.focus(&this.composer.focus_handle(cx));
            })));
        }
        buttons = buttons
            .child(ui::button("perm-deny", "Deny", Kind::Danger).on_click(cx.listener(|this, _, w, cx| {
                this.answer_permission(Decision::Deny(String::new()), cx);
                w.focus(&this.composer.focus_handle(cx));
            })))
            .child(ui::button("perm-deny-msg", if self.deny_open { "Cancel message" } else { "Deny with message…" }, Kind::Ghost).on_click(cx.listener(|this, _, w, cx| {
                this.deny_open = !this.deny_open;
                let h = if this.deny_open { this.deny_composer.focus_handle(cx) } else { this.composer.focus_handle(cx) };
                w.focus(&h);
                cx.notify();
            })));
        Some(bottom_card(
            self.settings.width.px(),
            ElementId::Name(format!("perm-in-{}", p.request_id).into()),
            theme::warn(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_color(gcolor).child(glyph))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Allow {}?", p.tool_name)))
                        .children((more > 0).then(|| div().px_2().rounded_full().bg(theme::surface()).text_xs().text_color(theme::dim()).child(format!("+{more} more waiting"))))
                        .child(div().flex_1()),
                )
                .children(p.decision_reason.clone().map(|r| div().text_xs().text_color(theme::dim()).child(r)))
                .children((preview.is_none() && !summary.is_empty()).then(|| div().text_xs().font_family(ui::MONO).text_color(theme::dim()).child(summary)))
                .child(div().max_h(px(260.)).overflow_hidden().child(tool_card::input_body(&p.tool_name, Some(&p.input), preview.as_deref())))
                .child(buttons)
                .children(self.deny_open.then(|| div().w_full().px_3().py_2().rounded_lg().bg(theme::code_bg()).border_1().border_color(theme::border()).child(self.deny_composer.clone()))),
        ))
    }

}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(ui::rem_size());
        let b = window.bounds();
        self.hot.bounds = Some([f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]);
        self.renders += 1;
        self.pump(cx);
        self.ask_sync(cx);
        self.plan_sync(cx);
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            if self.opts.stats {
                eprintln!("[ccx] first frame {:?} after process start", self.opts.started.elapsed());
            }
        }
        let busy = self.busy();
        let title = self.title_for(&self.transcript, self.current_session_id());
        let title = if busy { format!("{title} (working) — ccx") } else { format!("{title} — ccx") };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        let list = list(self.list.clone(), cx.processor(|this: &mut Self, ix: usize, w: &mut Window, cx: &mut Context<Self>| this.render_row(ix, w, cx))).size_full();

        let focused = self.composer.focus_handle(cx).is_focused(window);
        let ready = !self.composer.read(cx).text().trim().is_empty();
        let action_button = if busy {
            div()
                .id("stop")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded_full()
                .cursor_pointer()
                .bg(theme::danger().opacity(0.14))
                .border_1()
                .border_color(theme::danger())
                .hover(|s| s.bg(theme::danger().opacity(0.28)))
                .active(|s| s.opacity(0.7))
                .tooltip(ui::tip("Stop  ·  Esc"))
                .child(div().size(px(10.)).rounded(px(2.)).bg(theme::danger()))
                .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)))
        } else {
            div()
                .id("send")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded_full()
                .cursor_pointer()
                .text_base()
                .font_weight(FontWeight::BOLD)
                .when(ready, |d| d.bg(theme::accent()).text_color(theme::on_accent()).hover(|s| s.opacity(0.9)))
                .when(!ready, |d| d.bg(theme::surface()).border_1().border_color(theme::border()).text_color(theme::dim()))
                .active(|s| s.opacity(0.75))
                .tooltip(ui::tip("Send  ·  Enter"))
                .child("↑")
                .on_click(cx.listener(|this, _, w, cx| {
                    let text = this.composer.read(cx).text().to_owned();
                    if !text.trim().is_empty() {
                        this.composer.update(cx, |c, cx| c.clear(cx));
                        this.submit(text, cx);
                    }
                    w.focus(&this.composer.focus_handle(cx));
                }))
        };
        let ctx_frac = self.context_fraction();
        let plan = self.plan_usage_short();
        let ctx_meter = (ctx_frac.is_some() || plan.is_some()).then(|| {
            let tint = |high: bool, warn: bool| if high { theme::danger() } else if warn { theme::warn() } else { theme::dim() };
            div()
                .id("ctx-chip")
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(3.))
                .rounded_lg()
                .cursor_pointer()
                .text_xs()
                .hover(|s| s.bg(theme::surface()))
                .tooltip(ui::tip("Context window used, and the account's 5-hour and weekly plan limits  ·  opens the panel"))
                .children(ctx_frac.map(|f| {
                    div().flex().items_center().gap_1p5().text_color(tint(f > 0.9, f > 0.7)).child(div().w(px(36.)).child(ui::bar(f, 4.))).child(format!("{:.0}%", f * 100.0))
                }))
                .children(ctx_frac.and(plan.as_ref()).map(|_| div().text_color(theme::border()).child("|")))
                .children(plan.map(|(s, worst)| div().text_color(tint(worst >= 90.0, worst >= 75.0)).child(s)))
                .on_click(cx.listener(|this, _, _, cx| if !this.settings.context_open { this.toggle_context(cx) }))
        });

        self.refresh_tips();
        let tips = self.current_tips(cx);
        let tips_chip = (!tips.is_empty()).then(|| {
            let warn = tips.iter().any(|t| t.warn);
            let color = if warn { theme::warn() } else { theme::dim() };
            let text = tips.iter().map(|t| format!("• {}", t.text)).collect::<Vec<_>>().join("\n") + "\n\nClick to dismiss tips one by one.";
            let popover = self.tips_open.map(|pos| self.tips_popover(pos, &tips, cx));
            div()
                .id("tips-chip")
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    let just_closed = this.tips_closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(200));
                    this.tips_open = if this.tips_open.is_some() || just_closed { None } else { Some(e.position) };
                    cx.notify();
                }))
                .children(popover)
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(3.))
                .rounded_lg()
                .text_xs()
                .text_color(color)
                .hover(|s| s.bg(theme::surface()))
                .when(self.tips_open.is_none(), |d| d.tooltip(ui::tip_owned(text)))
                .child(if warn { "⚠" } else { "💡" })
                .child(if tips.len() == 1 { "1 tip".to_owned() } else { format!("{} tips", tips.len()) })
        });
        let sidebar = self.settings.sidebar_open.then(|| self.sidebar(cx));
        let context = self.settings.context_open.then(|| self.context_panel(cx));
        div()
            .size_full()
            .relative()
            .flex()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_sm()
            .font_family("Segoe UI")
            .on_action(cx.listener(|this, _: &Interrupt, w, cx| {
                if this.lightbox.take().is_some() {
                    cx.notify();
                } else if this.bg_view.as_ref().is_some_and(|v| v.uid == this.uid) {
                    this.close_bg_output(cx);
                } else if this.ask_showing() {
                    this.ask_decline(w, cx);
                } else if this.plan_showing() {
                    this.plan_escape(w, cx);
                } else if this.limit_card_open() {
                    this.limit_dismiss(cx);
                } else if this.session_menu.take().is_some() {
                    cx.notify();
                } else if this.renaming.take().is_some() {
                    this.rename_live = false;
                    cx.notify();
                } else if this.settings_open {
                    this.toggle_settings(cx);
                    w.focus(&this.composer.focus_handle(cx));
                } else if this.pop.take().is_some() {
                    cx.notify();
                } else if this.menu.take().is_some() {
                    this.composer.update(cx, |c, _| c.menu_open = false);
                    cx.notify();
                } else {
                    this.interrupt(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Rebuild, _, cx| this.rebuild(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_step(1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_step(-1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.set_zoom(100, cx)))
            .on_action(cx.listener(|this, _: &CycleMode, _, cx| this.cycle_mode(cx)))
            .on_action(cx.listener(|this, _: &FocusComposer, w, cx| w.focus(&this.composer.focus_handle(cx))))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ToggleContext, _, cx| this.toggle_context(cx)))
            .on_action(cx.listener(|this, _: &ToggleSettings, w, cx| {
                this.toggle_settings(cx);
                let h = if this.settings_open { this.settings_search.focus_handle(cx) } else { this.composer.focus_handle(cx) };
                w.focus(&h);
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| {
                let next = if this.settings.theme == theme::Mode::Dark { theme::Mode::Light } else { theme::Mode::Dark };
                this.set_theme(next, cx)
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, w, cx| this.drag_resize(ev, w, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| {
                select::end_drag();
                this.end_resize(cx)
            }))
            // Transcript selection: a click on no text clears it; Ctrl+C copies it (the composer passes Ctrl+C on when it
            // has no selection of its own).
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _: &MouseDownEvent, _, cx| {
                if select::root_mouse_down() {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|_, _: &crate::composer::Copy, _, cx| {
                if let Some(t) = select::selected_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                }
            }))
            .children(sidebar)
            .children(self.settings.sidebar_open.then(|| self.resize_handle("rs-sidebar", Resize::Sidebar, cx)))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(self.header(cx))
            .child(div().flex_1().min_h_0().w_full().relative().child(if self.list.item_count() == 0 { self.empty_state(cx).into_any_element() } else { list.into_any_element() }).children((self.list.item_count() > 0).then(|| ui::scrollbar("transcript", self.list.clone()))).children(self.jump_pill(cx)))
            .children(self.background_card(cx))
            .children(self.activity_card(cx))
            .children(self.limit_banner(cx))
            .children(self.ask_modal(cx))
            .children(self.plan_card(cx))
            .children(self.permission_bar(cx))
            .children(self.rewind_bar(cx))
            .children(self.edit_bar(cx))
            .children(self.outbox_view(cx))
            .children(self.menu_view(cx))
            .children(self.pop_view(cx))
            .child(
                div().w_full().flex().justify_center().px_6().pt_4().pb_4().child(
                    div()
                        .w_full()
                        .max_w(px(self.settings.width.px()))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_3()
                        .pt_3()
                        .pb_2()
                        .rounded_2xl()
                        .bg(theme::panel())
                        .border_1()
                        .border_color(if focused { theme::accent().opacity(0.4) } else { theme::border() })
                        .shadow(theme::elevation(1))
                        .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add_attachments(paths.paths().iter().cloned(), cx)))
                        .children(self.attachment_chips(cx))
                        .child(div().px_1().child(self.composer.clone()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(ui::icon_button("attach", "+", false).text_base().tooltip(ui::tip("Attach files  ·  or drop / paste")).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))))
                                .child(self.status_chips(cx))
                                .children(tips_chip)
                                .children(ctx_meter)
                                .child(action_button),
                        ),
                ),
            )
            )
            .children(self.settings.context_open.then(|| self.resize_handle("rs-context", Resize::Context, cx)))
            .children(context)
            .children(self.settings_modal(cx))
            .children(self.bg_output_view(cx))
            .children(self.lightbox_view(cx))
    }
}

/// Card that sits above the composer (permission, edit, rewind): coloured top strip, glow, slide-in.
fn bottom_card(width: f32, id: impl Into<ElementId>, color: Hsla, content: impl IntoElement) -> impl IntoElement {
    div().w_full().flex().justify_center().px_6().pb_2().child(ui::enter(
        div()
            .w_full()
            .max_w(px(width))
            .flex()
            .flex_col()
            .rounded_xl()
            .overflow_hidden()
            .bg(theme::panel())
            .border_1()
            .border_color(color.opacity(0.4))
            .shadow(theme::elevation(1))
            .child(div().p_3().child(content)),
        id,
        300,
        12.,
    ))
}

/// A small on/off switch drawing.
fn switch(on: bool) -> Div {
    div()
        .w(px(26.))
        .h(px(15.))
        .flex_none()
        .flex()
        .items_center()
        .p(px(2.))
        .rounded_full()
        .when(on, |d| d.justify_end().bg(theme::gradient(90.)))
        .when(!on, |d| d.bg(theme::border()))
        .child(div().size(px(11.)).rounded_full().bg(hsla(0., 0., 1., 1.)))
}

/// Icon and tint for a tool name.
fn tool_glyph(name: &str) -> (&'static str, Hsla) {
    let g = match name {
        "Read" => "◧",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "✎",
        "Bash" | "PowerShell" => "❯",
        "Grep" | "Glob" | "ToolSearch" => "⌕",
        "WebSearch" | "WebFetch" => "◎",
        "Task" | "Agent" => "✦",
        "TodoWrite" => "☰",
        _ => "◆",
    };
    (g, theme::dim())
}

/// Icon and tint for a permission mode.
fn mode_glyph(m: PermissionMode) -> (&'static str, Hsla) {
    match m {
        PermissionMode::Default => ("◐", theme::dim()),
        PermissionMode::AcceptEdits => ("✎", theme::dim()),
        PermissionMode::Plan => ("☰", theme::dim()),
        PermissionMode::Auto => ("◉", theme::accent()),
    }
}


/// 41800 -> "41.8K", 1000000 -> "1M".
fn human(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}K", n as f64 / 1e3).replace(".0K", "K"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

/// Same shape as the M1 prototype's messages: heading, paragraph, list, code block, closing paragraph.
pub fn sample_md(i: usize) -> String {
    format!(
        "## Reply {i}\n\nHere is **bold** text and `inline_code()` for message {i}. Lorem ipsum dolor sit amet, \
consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam.\n\n\
- first item with `code`\n- second item with **emphasis**\n- third item\n\n\
```rust\nfn main() {{\n    let v: Vec<u32> = (0..{i}).collect();\n    println!(\"{{}}\", v.len());\n}}\n```\n\n\
Closing paragraph that wraps across a few lines so heights vary between messages, number {i}.\n"
    )
}

#[allow(dead_code)]
fn _assert_block_is_send(_: &Block) {}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro; the harness attribute must be the std one
    use std::time::Duration;

    /// Typing `/re` opens the command menu, Down moves the highlight, and accepting writes `/cmd ` into the composer.
    /// Typing a non-trigger closes it again, and Enter then goes back to sending.
    #[gpui::test]
    fn slash_menu_opens_navigates_and_accepts(cx: &mut TestAppContext) {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        cx.executor().allow_parking();
        let opts = Arc::new(Options {
            claude: exe,
            cwd: std::env::temp_dir(),
            env: vec![],
            model: None,
            mode: PermissionMode::Default,
            auto_prompt: None,
            load_rows: 0,
            stats: false,
            exit_after: None,
            idle_exit: None,
            started: Instant::now(),
            hot: false,
            resume_session: None,
            bounds: None,
        });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        view.update(cx, |v, _| v.transcript.commands = vec!["init".into(), "review".into(), "security-review".into()]);
        composer.update(cx, |c, cx| c.apply_edit("/re", 3, cx));
        cx.run_until_parked();
        let items = view.read_with(cx, |v, _| v.menu.as_ref().map(|m| m.items.clone()));
        assert_eq!(items, Some(vec!["review".to_owned(), "security-review".to_owned()]));
        assert!(composer.read_with(cx, |c, _| c.menu_open));
        view.update(cx, |v, cx| v.menu_key(crate::composer::MenuKey::Down, cx));
        view.update(cx, |v, cx| v.menu_key(crate::composer::MenuKey::Accept, cx));
        cx.run_until_parked();
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "/security-review ");
        assert!(view.read_with(cx, |v, _| v.menu.is_none()), "a finished token closes the menu");
        assert!(!composer.read_with(cx, |c, _| c.menu_open));
    }

    /// The settings modal opens and closes, its search box takes text, and the model popover applies a choice.
    #[gpui::test]
    fn settings_modal_and_chip_popovers(cx: &mut TestAppContext) {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        cx.executor().allow_parking();
        let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| v.toggle_settings(cx));
        let search = view.read_with(cx, |v, _| v.settings_search.clone());
        search.update(cx, |c, cx| c.apply_edit("width", 5, cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.settings_open));
        view.update(cx, |v, cx| v.set_width(crate::settings::Width::Wide, cx));
        assert_eq!(view.read_with(cx, |v, _| v.settings.width), crate::settings::Width::Wide);
        view.update(cx, |v, cx| v.toggle_settings(cx));
        assert!(!view.read_with(cx, |v, _| v.settings_open));
        view.update(cx, |v, cx| {
            v.pop = Some(Pop::Model);
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| v.set_model(Some("haiku"), cx));
        assert_eq!(view.read_with(cx, |v, _| v.model), Some("haiku"));
    }

    #[test]
    fn human_sizes() {
        assert_eq!((human(87), human(41_800), human(200_000), human(1_000_000)), ("87".into(), "41.8K".into(), "200K".into(), "1M".into()));
    }

    /// The run caption appears once, on the first tool of a run of two or more, and counts by kind.
    #[gpui::test]
    fn tool_runs_get_one_caption(cx: &mut TestAppContext) {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        cx.executor().allow_parking();
        let opts = Arc::new(Options { claude: exe, cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, _| {
            v.transcript.push_user("go");
            for (i, n) in ["Read", "Read", "Grep", "Bash"].iter().enumerate() {
                v.transcript.apply_tool_for_test(&format!("t{i}"), n);
            }
            assert_eq!(v.run_summary(1).map(|r| r.0), Some("Read 2 files, ran 1 search, ran 1 command".to_owned()));
            assert_eq!(v.run_summary(2), None);
            assert_eq!(v.run_summary(0), None);
            // Runs start collapsed: every tool row but the first (which carries the header) is hidden.
            assert_eq!((1..=4).map(|i| v.tool_hidden(i)).collect::<Vec<_>>(), [false, true, true, true]);
            // Expanding the run shows them all.
            v.runs_open.insert(1);
            assert_eq!((1..=4).map(|i| v.tool_hidden(i)).collect::<Vec<_>>(), [false; 4]);
            assert_eq!(v.context_fraction(), None);
            v.transcript.context_tokens = 50_000;
            assert_eq!(v.context_fraction(), Some(0.25));
        });
    }

    /// A permission request that lands while the user is typing must not touch the half-written message or steal focus:
    /// the card only appears, and approval needs a click.
    #[gpui::test]
    fn permission_arriving_while_typing_keeps_text_and_focus(cx: &mut TestAppContext) {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        assert!(exe.exists(), "build mock-claude first: cargo build -p mock-claude ({exe:?})");
        cx.executor().allow_parking();
        let opts = Arc::new(Options {
            claude: exe,
            cwd: std::env::temp_dir(),
            env: vec![("MOCK_CLAUDE_SCENARIO".into(), "perm_edit".into())],
            model: None,
            mode: PermissionMode::Default,
            auto_prompt: Some("edit it".into()),
            load_rows: 0,
            stats: false,
            exit_after: None,
            idle_exit: None,
            started: Instant::now(),
            hot: false,
            resume_session: None,
            bounds: None,
        });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        cx.update(|window, cx| window.focus(&composer.focus_handle(cx)));
        composer.update(cx, |c, cx| c.set_text("half-written thought", cx));

        let end = Instant::now() + Duration::from_secs(20);
        while view.read_with(cx, |v, _| v.transcript.permissions.is_empty()) {
            assert!(Instant::now() < end, "no permission request arrived");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
        }

        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "half-written thought");
        cx.update(|window, cx| {
            assert!(composer.focus_handle(cx).is_focused(window), "the permission card must not take focus");
        });
        view.read_with(cx, |v, _| {
            assert!(!v.deny_open, "the deny-message box must stay closed");
            assert_eq!(v.transcript.permissions.len(), 1, "still waiting for an explicit click");
        });
    }

    /// Ctrl+V with only an image on the clipboard queues it as an attachment and leaves the text alone;
    /// with text on the clipboard it pastes text as before.
    #[gpui::test]
    fn renaming_a_saved_session_uses_our_own_state(cx: &mut TestAppContext) {
        let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            v.state.names.clear();
            v.renaming = Some("abc".into());
            v.finish_rename("  My name ".into(), cx);
            assert_eq!(v.state.display_title("abc", "cli title"), "My name");
            assert!(v.renaming.is_none());
            v.renaming = Some("abc".into());
            v.finish_rename("".into(), cx);
            assert_eq!(v.state.display_title("abc", "cli title"), "cli title");
        });
    }

    /// The session menu archives, unarchives and deletes saved sessions (tests never touch the real history files).
    #[gpui::test]
    fn session_menu_archives_and_deletes(cx: &mut TestAppContext) {
        let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            let info = ccx_history::SessionInfo { id: "zz-menu".into(), path: PathBuf::new(), env: ccx_history::Environment::from_path(&std::env::temp_dir()), title: "one".into(), renamed: false, last_prompt: None, modified: std::time::SystemTime::now(), bytes: 0 };
            v.saved = vec![info];
            v.open_session_menu(gpui::point(px(10.), px(10.)), Some("zz-menu".into()), None, "one".into(), cx);
            assert!(v.session_menu.as_ref().is_some_and(|m| m.live.is_none()));
            v.set_archived("zz-menu", true, cx);
            assert!(v.state.is_archived("zz-menu"));
            v.set_archived("zz-menu", false, cx);
            assert!(!v.state.is_archived("zz-menu"));
            v.state.rename("zz-menu", "Named");
            v.state.set_archived("zz-menu", true);
            v.delete_session("zz-menu".into(), cx);
            assert!(v.saved.is_empty() && !v.state.is_archived("zz-menu") && !v.state.names.contains_key("zz-menu"));
        });
    }

    /// Picking a model, effort, Ultracode or mode is remembered for new sessions and the next launch.
    #[gpui::test]
    fn composer_choices_are_remembered(cx: &mut TestAppContext) {
        let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        view.update(cx, |v, cx| {
            v.set_model(Some("claude-opus-5-5"), cx);
            v.set_effort(Some("high"), cx);
            v.toggle_ultracode(cx);
            v.set_mode(PermissionMode::Plan, cx);
            let s = &v.settings;
            assert_eq!((s.model.as_deref(), s.effort.as_deref(), s.ultracode, s.mode), (Some("claude-opus-5-5"), Some("high"), true, PermissionMode::Plan));
            let back = crate::settings::Settings::from_bytes(&s.to_bytes());
            assert_eq!((back.model, back.effort, back.ultracode, back.mode), (s.model.clone(), s.effort.clone(), true, PermissionMode::Plan));
            // A new session starts with the same choices.
            v.new_session(std::env::temp_dir(), cx);
            assert_eq!((v.model, v.effort, v.ultracode, v.mode), (Some("claude-opus-5-5"), Some("high"), true, PermissionMode::Plan));
        });
    }

    #[test]
    fn idle_exit_rule() {
        let (m, h) = (Duration::from_secs(60), Duration::from_secs(600));
        assert!(idle_exit_due(true, false, false, false, h, h));
        assert!(!idle_exit_due(true, false, false, false, m, h), "not idle long enough");
        assert!(!idle_exit_due(true, true, false, false, h, h), "never while busy");
        assert!(!idle_exit_due(true, false, true, false, h, h), "never while a permission is pending");
        assert!(!idle_exit_due(true, false, false, true, h, h), "never while a background task runs");
        assert!(!idle_exit_due(false, false, false, false, h, h), "already gone");
    }

    /// With the mock: after a finished turn and a long idle the process is stopped, and the next message respawns it.
    #[gpui::test]
    fn idle_process_is_stopped_and_respawned(cx: &mut TestAppContext) {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        assert!(exe.exists(), "build mock-claude first: cargo build -p mock-claude ({exe:?})");
        cx.executor().allow_parking();
        let opts = Arc::new(Options {
            claude: exe,
            cwd: std::env::temp_dir(),
            env: vec![("MOCK_CLAUDE_SCENARIO".into(), "simple".into())],
            model: None,
            mode: PermissionMode::Default,
            auto_prompt: Some("hi".into()),
            load_rows: 0,
            stats: false,
            exit_after: None,
            idle_exit: Some(Duration::from_secs(600)),
            started: Instant::now(),
            hot: false,
            resume_session: None,
            bounds: None,
        });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
            if view.read_with(cx, |v, _| v.session.is_some() && !v.busy() && v.turns == 1 && !v.turn_active) {
                break;
            }
            assert!(Instant::now() < end, "turn never finished");
        }
        // Not idle long enough: the process stays.
        view.update(cx, |v, cx| v.idle_tick(cx));
        assert!(view.read_with(cx, |v, _| v.session.is_some()));
        // Pretend ten minutes passed.
        view.update(cx, |v, cx| {
            v.last_active = Instant::now() - Duration::from_secs(601);
            v.idle_tick(cx);
        });
        assert!(view.read_with(cx, |v, _| v.session.is_none()), "idle process should be stopped");
        // The next message respawns it (resuming the same session id).
        view.update(cx, |v, cx| v.submit("again".into(), cx));
        assert!(view.read_with(cx, |v, _| v.session.as_ref().is_some_and(|s| s.is_alive())));
    }

    fn multi_opts(scenario: &str, auto: Option<&str>) -> Arc<Options> {
        let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("mock-claude.exe");
        assert!(exe.exists(), "build mock-claude first: cargo build -p mock-claude ({exe:?})");
        Arc::new(Options {
            claude: exe,
            cwd: std::env::temp_dir(),
            env: vec![("MOCK_CLAUDE_SCENARIO".into(), scenario.into())],
            model: None,
            mode: PermissionMode::Default,
            auto_prompt: auto.map(str::to_owned),
            load_rows: 0,
            stats: false,
            exit_after: None,
            idle_exit: None,
            started: Instant::now(),
            hot: false,
            resume_session: None,
            bounds: None,
        })
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ccx-multi-{name}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Pump until `done` holds (all sessions, visible and parked, are drained by `pump`).
    fn wait_for(view: &Entity<ChatView>, cx: &mut VisualTestContext, what: &str, done: impl Fn(&ChatView) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !view.read_with(cx, |v, _| done(v)) {
            assert!(Instant::now() < end, "timed out waiting for: {what}");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
            view.update(cx, |v, cx| v.pump(cx));
        }
    }

    /// A permission request arrives in a session the user already left: it shows as "needs permission" on its row,
    /// nothing is allowed or denied for them, and switching back shows the same card untouched.
    #[gpui::test]
    fn background_session_keeps_its_permission_card(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("perm_edit", Some("edit it"))));
        let a = view.read_with(cx, |v, _| v.uid);
        // Leave A before its permission request has been read.
        view.update(cx, |v, cx| v.new_session(folder("b"), cx));
        let b = view.read_with(cx, |v, _| v.uid);
        assert_ne!(a, b);
        assert_eq!(view.read_with(cx, |v, _| v.parked.len()), 1, "a running session is parked, not killed");
        wait_for(&view, cx, "permission in the background session", |v| v.parked.iter().any(|p| p.uid == a && !p.transcript.permissions.is_empty()));
        view.read_with(cx, |v, _| {
            assert!(v.transcript.permissions.is_empty(), "B must not see A's request");
            let rows = v.live_rows();
            assert_eq!(rows.iter().find(|r| r.0 == a).unwrap().1, LiveStatus::NeedsPermission);
            assert_eq!(v.folder_status(&v.parked[0].cwd), Some(LiveStatus::NeedsPermission));
        });
        view.update(cx, |v, cx| v.switch_to(a, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.uid, a);
            assert_eq!(v.transcript.permissions.len(), 1, "still pending, untouched");
            assert!(v.busy());
        });
    }

    /// Opening a saved session that is already live switches to it instead of loading it again.
    #[gpui::test]
    fn live_sessions_switch_and_close(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
        let a = view.read_with(cx, |v, _| v.uid);
        view.update(cx, |v, cx| v.submit("one".into(), cx));
        wait_for(&view, cx, "turn A", |v| v.turns == 1 && !v.turn_active && !v.busy() && v.current_session_id().is_some());
        let a_id = view.read_with(cx, |v, _| v.current_session_id().unwrap());
        view.update(cx, |v, cx| v.new_session(folder("b"), cx));
        view.update(cx, |v, cx| v.submit("two".into(), cx));
        wait_for(&view, cx, "turn B", |v| v.turns == 1 && !v.turn_active && !v.busy());
        assert_eq!(view.read_with(cx, |v, _| v.live_rows().len()), 2);
        // A is idle in the background and its process is still there.
        assert!(view.read_with(cx, |v, _| v.parked[0].alive() && v.parked[0].status() == LiveStatus::Idle));
        view.update(cx, |v, cx| v.open_saved(ccx_history::SessionInfo { id: a_id.clone(), path: PathBuf::new(), env: ccx_history::Environment::from_path(&std::env::temp_dir()), title: "one".into(), renamed: false, last_prompt: None, modified: std::time::SystemTime::now(), bytes: 0 }, cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.uid, a, "already live: switched, not reloaded");
            assert_eq!(v.live_rows().len(), 2);
        });
        // Closing the visible one shows the other; an idle one closes on the first press.
        view.update(cx, |v, cx| v.close_live(a, cx));
        view.read_with(cx, |v, _| {
            assert_ne!(v.uid, a);
            assert_eq!(v.live_rows().len(), 1);
        });
    }

    /// The cap stops the least recently active idle session, and never a busy or permission-waiting one.
    #[gpui::test]
    fn live_cap_stops_idle_sessions_only(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("simple", None)));
        view.update(cx, |v, _| v.max_live = 2);
        for (n, name) in ["a", "b", "c"].iter().enumerate() {
            if n > 0 {
                view.update(cx, |v, cx| v.new_session(folder(name), cx));
            }
            view.update(cx, |v, cx| v.submit(format!("hi {name}"), cx));
            wait_for(&view, cx, "turn", |v| v.turns == 1 && !v.turn_active && !v.busy());
            std::thread::sleep(Duration::from_millis(5));
        }
        view.read_with(cx, |v, _| {
            let alive = v.parked.iter().filter(|p| p.alive()).count() + v.session.is_some() as usize;
            assert_eq!(alive, 2, "cap of two processes");
            assert!(!v.parked[0].alive(), "the oldest idle session was stopped");
            assert_eq!(v.parked[0].status(), LiveStatus::Stopped);
            assert!(v.parked[1].alive());
        });

        // Now every other process is waiting for a permission: a new one cannot start.
        let (view2, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("perm_edit", Some("edit"))));
        view2.update(cx, |v, _| v.max_live = 1);
        wait_for(&view2, cx, "permission", |v| !v.transcript.permissions.is_empty());
        view2.update(cx, |v, cx| v.new_session(folder("d"), cx));
        view2.update(cx, |v, cx| v.submit("more".into(), cx));
        view2.read_with(cx, |v, _| {
            assert!(v.session.is_none(), "no process started past the cap");
            assert!(v.parked[0].alive() && v.parked[0].status() == LiveStatus::NeedsPermission, "the waiting one is untouched");
        });
    }

    #[gpui::test]
    fn pasting_an_image_queues_an_attachment(cx: &mut TestAppContext) {
        cx.update(crate::composer::bind_keys);
        let opts = Arc::new(Options { claude: "unused".into(), cwd: std::env::temp_dir(), env: vec![], model: None, mode: PermissionMode::Default, auto_prompt: None, load_rows: 0, stats: false, exit_after: None, idle_exit: None, started: Instant::now(), hot: false, resume_session: None, bounds: None });
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        let composer = view.read_with(cx, |v, _| v.composer.clone());
        cx.update(|window, cx| window.focus(&composer.focus_handle(cx)));
        let png = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/red.png")).unwrap();
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png.clone()))));
        cx.simulate_keystrokes("ctrl-v");
        view.read_with(cx, |v, _| assert_eq!(v.attachments, vec![Attachment::Pasted { mime: "image/png", bytes: png, n: 1 }]));
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("plain".into())));
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(composer.read_with(cx, |c, _| c.text().to_owned()), "plain");
        view.read_with(cx, |v, _| assert_eq!(v.attachments.len(), 1));
    }

    fn opts_with(scenario: &str, auto: &str, extra: &[(&str, String)]) -> Arc<Options> {
        let mut o = Arc::try_unwrap(multi_opts(scenario, Some(auto))).ok().unwrap();
        o.env.extend(extra.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
        Arc::new(o)
    }

    /// Read on a PNG: the tool row carries the decoded image, the cache turns it into a drawable one with its real
    /// size, and the lightbox opens and closes with Esc.
    #[gpui::test]
    fn tool_result_images_are_shown(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("image", Some("look at the screenshot"))));
        let has_image = |v: &ChatView| v.transcript.items.iter().any(|i| matches!(i, Item::Tool(t) if !t.images.is_empty()));
        wait_for(&view, cx, "image tool result", |v| has_image(v) && !v.busy());
        let (w, h) = view.read_with(cx, |v, _| {
            let t = v.transcript.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
            let shown = v.images.get(&t.id, &t.images);
            assert_eq!(shown.len(), 1);
            (shown[0].w, shown[0].h)
        });
        assert_eq!((w, h), (240, 150));
        view.update(cx, |v, cx| {
            let t = v.transcript.items.iter().find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).unwrap();
            let s = v.images.get(&t.id, &t.images);
            v.lightbox = Some(images::Lightbox { image: s[0].image.clone(), w, h });
            cx.notify();
        });
        cx.run_until_parked();
        cx.dispatch_action(Interrupt);
        view.read_with(cx, |v, _| assert!(v.lightbox.is_none(), "Esc closes the full-size view first"));
    }

    /// AskUserQuestion opens the question modal (not the Allow card) and the picks go back as `updatedInput.answers`.
    #[gpui::test]
    fn ask_user_question_answers_reach_the_cli(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let log = std::env::temp_dir().join(format!("ccx-ask-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let opts = opts_with("ask", "set up the service", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        wait_for(&view, cx, "question", |v| !v.transcript.permissions.is_empty());
        view.update(cx, |v, cx| v.ask_sync(cx));
        view.update_in(cx, |v, w, cx| {
            assert!(v.ask_showing());
            assert!(v.permission_bar(cx).is_none(), "the generic Allow card stays hidden");
            let a = v.ask.as_mut().unwrap();
            assert_eq!(a.qs.len(), 2);
            assert!(a.pick(0));
            a.tab = 1;
            a.pick(1);
            a.pick(2);
            v.ask_submit(w, cx);
        });
        wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
        let sent = std::fs::read_to_string(&log).unwrap();
        let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        let resp = &r["response"]["response"];
        assert_eq!(resp["behavior"], "allow");
        assert_eq!(resp["updatedInput"]["answers"], serde_json::json!({"Which database should the service use?": "Postgres", "Which extras do you want?": "Metrics, Docs"}));
        assert!(resp["updatedInput"]["questions"].is_array(), "original input kept");
        view.read_with(cx, |v, _| assert!(v.ask.is_none()));
    }

    /// ExitPlanMode opens the plan card (not the Allow card); approving sends an allow that switches the session to the
    /// picked mode, and the mode picker follows.
    #[gpui::test]
    fn plan_approval_sets_the_mode(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let log = std::env::temp_dir().join(format!("ccx-plan-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let opts = opts_with("plan", "plan a health endpoint", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        wait_for(&view, cx, "plan", |v| !v.transcript.permissions.is_empty());
        view.update(cx, |v, cx| v.plan_sync(cx));
        view.update_in(cx, |v, w, cx| {
            assert!(v.plan_showing());
            assert!(v.permission_bar(cx).is_none(), "the generic Allow card stays hidden");
            assert!(!v.plan.as_ref().unwrap().md.is_empty());
            v.plan_approve(PermissionMode::AcceptEdits, w, cx);
        });
        wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
        let sent = std::fs::read_to_string(&log).unwrap();
        let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        let resp = &r["response"]["response"];
        assert_eq!(resp["behavior"], "allow");
        assert_eq!(resp["updatedPermissions"], serde_json::json!([{"type":"setMode","mode":"acceptEdits","destination":"session"}]));
        view.read_with(cx, |v, _| assert!(v.plan.is_none() && v.mode == PermissionMode::AcceptEdits));
    }

    /// "Keep planning" denies with the user's feedback and leaves the mode alone.
    #[gpui::test]
    fn plan_feedback_keeps_planning(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let log = std::env::temp_dir().join(format!("ccx-plan-fb-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let opts = opts_with("plan", "plan a health endpoint", &[("MOCK_CLAUDE_RESPONSES_LOG", log.display().to_string())]);
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, opts));
        wait_for(&view, cx, "plan", |v| !v.transcript.permissions.is_empty());
        view.update(cx, |v, cx| v.plan_sync(cx));
        let mode = view.read_with(cx, |v, _| v.mode);
        view.update_in(cx, |v, w, cx| v.plan_keep_planning("use /healthz instead".into(), w, cx));
        wait_for(&view, cx, "turn end", |v| !v.busy() && v.transcript.last_result.is_some());
        let sent = std::fs::read_to_string(&log).unwrap();
        let r: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        let resp = &r["response"]["response"];
        assert_eq!(resp["behavior"], "deny");
        assert!(resp["message"].as_str().unwrap().contains("use /healthz instead"));
        view.read_with(cx, |v, _| assert!(v.plan.is_none() && v.mode == mode));
    }

    /// A turn refused by a usage limit opens the modal and sends nothing by itself; once the user picks auto-continue
    /// and the reset has passed, "Continue" goes out once, and a turn that then succeeds clears the state.
    #[gpui::test]
    fn usage_limit_offers_auto_continue(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (view, cx) = cx.add_window_view(|window, cx| ChatView::new(window, cx, multi_opts("limit,simple", Some("do the thing"))));
        wait_for(&view, cx, "limit hit", |v| v.limit.is_some() && !v.busy());
        view.read_with(cx, |v, _| {
            let l = v.limit.as_ref().unwrap();
            assert!(l.modal && !l.auto, "the modal offers, nothing is armed");
            assert_eq!(l.hit.kind, "five_hour");
            assert!(l.hit.resets_at.is_some());
        });
        for _ in 0..5 {
            view.update(cx, |v, cx| v.pump(cx));
        }
        view.read_with(cx, |v, _| assert_eq!(v.turns, 1, "not armed: nothing is resent"));
        view.update(cx, |v, cx| {
            v.limit_arm(true, cx);
            // Pretend the window reset a while ago.
            let l = v.limit.as_mut().unwrap();
            l.since -= 600;
            l.hit.resets_at = Some(accounts::epoch(SystemTime::now()) - 300);
        });
        wait_for(&view, cx, "auto-continue turn", |v| v.turns == 2 && !v.busy() && v.transcript.last_result.as_ref().is_some_and(|r| !r.is_error));
        view.read_with(cx, |v, _| {
            assert!(v.transcript.items.iter().any(|i| matches!(i, Item::User { text } if text == limit::CONTINUE_TEXT)));
            assert!(v.limit.is_none(), "a successful turn clears the limit");
        });
    }
}
