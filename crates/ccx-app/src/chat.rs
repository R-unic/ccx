//! The single-session chat view: header pickers, virtualized transcript, permission bar, composer, status line.

use crate::attach::{Attachment, Thumb};
use crate::composer::{Composer, ComposerEvent};
use crate::md_view::{self, render_one};
use crate::select;
use crate::theme;
use crate::tool_card;
use crate::ui::{self, px, Kind};
use crate::menu;
use ccx_checkpoint::{edit_paths, Checkpoints, Status};
use ccx_diff::{diff_text, preview_for_tool, EditPreview};
use ccx_md::{Block, Highlighter};
use ccx_session::transcript::{codex_choice, suggestion_mode, suggestions_label};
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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

mod accounts;
mod onboarding;
mod ask;
mod plan;
mod bg_output;
mod images;
mod toasts;
mod switcher;
use accounts::AccountsState;

actions!(ccx, [ToggleSearch, ToggleUsage, Interrupt, Quit, ToggleSidebar, ToggleTheme, CycleMode, FocusComposer, ToggleSettings, ToggleContext, NewSession, NextSession, PrevSession, NextAttention, CloseSession, Rebuild, ZoomIn, ZoomOut, ZoomReset, ToggleDictation, OpenPrompts, ToggleSwitcher, ToggleTerminal, PermAllow, PermAllowSession, PermAlways, PermDeny, PermDenyMessage]);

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
    /// `LiveSession::uid` of the session on screen; wakes from other sessions are rate limited (`wake_for`).
    visible: AtomicU64,
    base: Instant,
    /// Milliseconds after `base` of the last background wake that went through.
    bg_last: AtomicU64,
    bg_deferred: AtomicBool,
}

/// Background sessions wake the UI at most this often; the visible session and everything else wake at once.
const BG_WAKE_GAP: Duration = Duration::from_millis(150);

impl Waker {
    fn new(tx: async_channel::Sender<()>) -> Self {
        Self { tx, pending: AtomicBool::new(false), visible: AtomicU64::new(0), base: Instant::now(), bg_last: AtomicU64::new(0), bg_deferred: AtomicBool::new(false) }
    }

    fn wake(&self) {
        if !self.pending.swap(true, Ordering::SeqCst) {
            crate::frame_stats::wake();
            let _ = self.tx.try_send(());
        }
    }

    /// A wake from session `uid`'s reader thread. A parked session streaming at full speed would otherwise cause a
    /// redraw per frame for nothing the user can see; its events wait in the queue for at most `BG_WAKE_GAP`, and a
    /// pump of the visible session drains them earlier anyway.
    fn wake_for(self: &Arc<Self>, uid: u64) {
        if uid == self.visible.load(Ordering::Relaxed) {
            return self.wake();
        }
        let now = self.base.elapsed().as_millis() as u64;
        let gap = BG_WAKE_GAP.as_millis() as u64;
        if now.saturating_sub(self.bg_last.load(Ordering::Relaxed)) >= gap {
            self.bg_last.store(now, Ordering::Relaxed);
            self.wake();
        } else if !self.bg_deferred.swap(true, Ordering::SeqCst) {
            let w = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(BG_WAKE_GAP);
                w.bg_deferred.store(false, Ordering::SeqCst);
                w.bg_last.store(w.base.elapsed().as_millis() as u64, Ordering::Relaxed);
                w.wake();
            });
        }
    }

    /// A highlighter for session `uid`'s transcript. Its results wake the UI under the same limit as its events.
    fn highlighter(self: &Arc<Self>, uid: u64) -> Highlighter {
        let w = self.clone();
        Highlighter::spawn(move || w.wake_for(uid))
    }
}

/// (label, value for `--model`). Full names pin a version; the bare aliases follow the newest one.
const MODELS: [(&str, Option<&str>); 14] = [
    ("Default", None),
    ("Fable 5.2", Some("claude-fable-5-2")),
    ("Opus 5.6", Some("claude-opus-5-6")),
    ("Sonnet 5.6", Some("claude-sonnet-5-6")),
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

/// "xhigh" -> "Extra high"; unknown levels are shown as given (Codex's `minimal` and `none` get a capital).
fn effort_name(e: &str) -> String {
    match e {
        "minimal" => return "Minimal".into(),
        "none" => return "None".into(),
        "ultra" => return "Ultra".into(),
        _ => {}
    }
    EFFORTS.iter().find(|(_, v, _)| *v == Some(e)).map_or_else(|| e.to_owned(), |(l, _, _)| l.to_string())
}

/// Which panel edge is being dragged.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resize {
    Sidebar,
    Context,
    Terminal,
}

/// State of one "Edited N files" card.
struct EditedCard {
    /// (path, lines added, lines removed) per changed file.
    files: Vec<(PathBuf, usize, usize)>,
    /// The change to each file (same order as `files`), with context lines, for the expandable rows.
    diffs: Vec<ccx_diff::EditPreview>,
    /// Indexes into `files` whose diff is shown.
    open: std::collections::HashSet<usize>,
    /// The file list is shown; the card starts collapsed to its header.
    expanded: bool,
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
    /// Allow, and let Codex keep a rule for commands like this one.
    AllowAlways,
    /// Approve an `ExitPlanMode` plan and continue in this mode.
    AllowSetMode(PermissionMode),
    Deny(String),
}

const DENY_DEFAULT: &str = "The user denied this tool use.";
/// Space under the last transcript row, so the conversation never ends flush against the composer.
const TAIL_PAD: f32 = 96.;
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
    /// The first `n_prompts` items are library prompts (X1), the rest slash commands.
    n_prompts: usize,
}

/// Rebuild-and-relaunch state (see `hot.rs`).
struct HotState {
    building: bool,
    /// Set to stop the build in flight (it kills cargo and puts the running exe back).
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Newest source mtime already built (or being built).
    stamp: std::time::SystemTime,
    /// Failed builds handed back to Claude in a row.
    fixes: u8,
    /// Window rectangle, refreshed every frame, for the next process to reopen at.
    bounds: Option<[f32; 4]>,
    /// Claude asked for a rebuild (`reload` file); it starts once the turn has ended.
    requested: bool,
    /// That request came from Claude, so a failed build goes back to it like with `--hot`.
    from_claude: bool,
    /// Claude's request is waiting for the user to approve it (Ctrl+Shift+R); nothing builds until they do.
    awaiting: bool,
    /// A build succeeded while turns were still running: the new exe is in place, and the relaunch waits for idle.
    built: Option<Duration>,
}

/// Pages of the settings modal, in nav order (`settings_pages.rs`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Appearance,
    Accounts,
    Window,
    Usage,
    Notifications,
    Privacy,
    Plugins,
    Permissions,
    Extensions,
    Code,
    Help,
    About,
}

pub struct ChatView {
    opts: Arc<Options>,
    hot: HotState,
    /// App notifications drawn over the window (`toasts.rs`).
    toasts: toasts::Toasts,
    /// Modification time of `theme.json` as last applied.
    theme_stamp: Option<std::time::SystemTime>,
    /// Modification time of `settings.json` as last looked at (hand edits and Claude's edits apply live).
    settings_stamp: Option<std::time::SystemTime>,
    /// Git awareness (`git_view.rs`).
    git: git_view::GitUi,
    /// Cross-session search overlay, the history indexer behind it, and the token-history overlay (X3, X4).
    gsearch: search_view::SearchUi,
    /// Ctrl+K quick switcher (`switcher.rs`).
    switcher: switcher::SwitcherUi,
    idx: search_view::IndexUi,
    usage: usage_view::UsageUi,
    menu: Option<MenuState>,
    /// X1 prompt library, read from `%APPDATA%\ccx\prompts` when the `/` menu opens.
    prompts: Vec<crate::prompts::Prompt>,
    /// The message box holds a library prompt marked `heavy`; X8 pre-flight treats it as a heavy send.
    heavy_prompt: bool,
    /// The Prompts page is showing (`prompt_lib.rs`).
    prompts_open: bool,
    /// Project file index for `@` mentions, filled by a background thread.
    /// `@` file index and the directory it was built for; rebuilt when the session's `cwd` differs.
    files: Arc<std::sync::Mutex<(PathBuf, Vec<String>)>>,
    /// Working folder ("environment") of the current session; starts as `opts.cwd`, changed by `new_session`.
    cwd: PathBuf,
    env_menu: bool,
    /// The environment list is being read from disk on a background thread.
    envs_loading: bool,
    /// Environments offered in the picker: the current one, then folders with CLI history, most recent first.
    envs: Vec<PathBuf>,
    /// Pinned and recently used folders offered on the start screen (filled off-thread).
    recent_folders: Vec<PathBuf>,
    /// Saved CLI sessions of the current environment, newest first (read-only history, filled off-thread).
    saved: Vec<ccx_history::SessionInfo>,
    /// The folder `saved` lists, and whether that list has been read yet (else the sidebar says it is loading).
    saved_for: PathBuf,
    saved_loaded: bool,
    /// How many saved ChatGPT threads to list per folder, and whether the server has more than that for `saved_for`.
    codex_limit: u32,
    codex_more: bool,
    /// Lists of other folders, so switching to one shows it at once while it is re-read.
    saved_cache: HashMap<PathBuf, Vec<ccx_history::SessionInfo>>,
    /// A turn ended (here or in a parked session) since `saved` was read: the sidebar list is re-read on the next frame.
    saved_stale: bool,
    /// A session (here or parked) just got its id from the CLI, so its history file now exists: the sidebar list is
    /// re-read on the next frame and once more shortly after, in case the CLI writes the file a moment late.
    saved_new: bool,
    /// X6: MCP servers this session has disconnected (`chat/mcp_off.rs`); saved under the session id.
    mcp_off: std::collections::BTreeSet<String>,
    /// Servers of `mcp_off` already asked to disconnect on the running process, so each is asked once.
    mcp_off_sent: std::collections::BTreeSet<String>,
    /// ccx's own state (pinned folders, last folder, session names) in `%APPDATA%\ccx\state.json`.
    state: ccx_history::State,
    /// Saved session being renamed in the sidebar, and its text box.
    renaming: Option<String>,
    /// The rename box shows in the live list (the session is not in the saved list yet).
    rename_live: bool,
    rename_composer: Entity<Composer>,
    /// Folder whose variables are open in the panel editor (`env_vars.rs`), the editor, and its last parse error.
    env_editing: Option<PathBuf>,
    /// Context-panel cards the user (or the default) has folded down to their header.
    collapsed_cards: std::collections::HashSet<&'static str>,
    env_composer: Entity<Composer>,
    env_error: Option<String>,
    /// Open right-click menu on a sidebar session.
    session_menu: Option<session_menu::SessionMenu>,
    /// The saved list shows archived sessions instead of recent ones.
    show_archived: bool,
    /// The saved-session list shows only sessions with an unsent draft.
    drafts_only: bool,
    /// Sidebar search over every saved session (all folders).
    search: Entity<Composer>,
    search_cancel: Arc<AtomicBool>,
    search_gen: u64,
    searching: bool,
    search_hits: Vec<ccx_history::SearchHit>,
    all_sessions: Option<Arc<Vec<ccx_history::SessionInfo>>>,
    /// Session id the user was already warned about (another app is writing to it); a second send goes ahead.
    elsewhere_warned: Option<String>,
    /// Where the CLI saves sessions (`~/.claude/projects`), for what it writes there and not to stdout.
    projects_dir: Option<PathBuf>,
    /// Uid of the idle session the user was told would be stopped to make room; a second send confirms.
    evict_warned: Option<u64>,
    /// Sessions (by uid) whose process restarts for changed settings once its running work is done.
    restart_pending: HashSet<u64>,
    /// Last time the CLI process did or was asked to do something (idle-exit clock).
    last_active: Instant,
    unread: bool,
    /// Advice that needs disk reads (bulky CLAUDE.md, long edited files), refreshed per turn: key (uid, turns, cwd, when).
    /// (session uid, turns, folder, transcript length, computed at): when the cached tips were computed.
    tips_key: Option<(u64, u64, PathBuf, usize, Instant)>,
    tips_static: Vec<crate::tips::Tip>,
    /// The disk-based tips (bulky instructions), computed off the UI thread.
    tips_disk: crate::lazy::Lazy<(PathBuf, u64), Vec<crate::tips::Tip>>,
    /// Dismissed tip keys (persisted, see `tips::dismissed_path`).
    tips_dismissed: Vec<String>,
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
    /// Voice dictation into the composer (`dictation.rs`).
    dictation: dictation::DictationUi,
    /// Button under the pointer, and the one it just left (eases out), for hover animation: name and session uid (0 for the composer).
    hot_btn: Option<(&'static str, u64)>,
    cooled_btn: Option<(&'static str, u64)>,
    /// Edit/Write diffs, computed once per tool call when first shown.
    previews: HashMap<String, Option<Rc<EditPreview>>>,
    session: Option<Session>,
    queue: Arc<EventQueue>,
    waker: Arc<Waker>,
    accounts: AccountsState,
    /// X7: the Branches card's tree (loaded in the background when the context panel is open).
    branches: branches_view::BranchesState,
    /// "Separate copy" toggle: this session runs in its own git worktree (`claude --worktree`). A new session starts
    /// with the last choice (`Settings::worktree_default`); only offered in a git repository, before the first message.
    worktree: bool,
    /// The user flipped the toggle in this session, so ccx no longer turns it on for them.
    copy_picked: bool,
    /// ccx turned it on because another session was working in this folder.
    copy_for_busy: bool,
    /// The coding agent this session drives, fixed once its process has started (`agent` setting for new sessions).
    agent: ccx_session::Agent,
    model: Option<&'static str>,
    effort: Option<&'static str>,
    ultracode: bool,
    /// Fast mode picked in the Fast chip for this session; `None` = whatever the CLI reports (its own settings).
    fast: Option<bool>,
    mode: PermissionMode,
    /// `--model` / `--mode` of this launch (`defaults.rs`).
    launch: defaults::LaunchFlags,
    /// When the turn in flight was sent (for the elapsed time on the activity card).
    turn_started: Option<Instant>,
    /// Panel edge being dragged, if any.
    resizing: Option<Resize>,
    /// Scroll state of the scrollable panes that are not the transcript list (for their scrollbars).
    scrolls: Scrolls,
    /// Last title given to the OS window.
    window_title: String,
    /// The CLI's own name for each live session (its rename, else its generated title), by session id; polled from the
    /// history files so the top bar, window title and session list show the name rather than the first prompt.
    cli_names: HashMap<String, String>,
    /// What `publish_peers` last wrote for the conflict guard's hooks, so an unchanged list is not written again.
    peers_published: std::cell::RefCell<String>,
    /// Saved session id -> size of its history file when last shown, to notice writes made elsewhere.
    history_seen: HashMap<String, u64>,
    /// Session id to `--resume` on the next spawn (after a model/mode change or a crash).
    resume: Option<String>,
    pending_auto: Option<String>,
    renders: u64,
    first_frame_logged: bool,
    /// The transcript pane as its own cached view (`transcript_view.rs`): a caret blink redraws the composer only.
    transcript_view: Entity<transcript_view::TranscriptView>,
    /// Set when this view itself was notified since the last render (as opposed to a child such as the composer).
    self_notified: bool,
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
    /// Attachments are being read and downscaled on a worker; the message is not sent yet, so the turn is not over.
    preparing: bool,
    edited: HashMap<String, EditedCard>,
    /// Item index of each user message sent from here -> its checkpoint anchor.
    user_anchors: HashMap<usize, String>,
    /// Item index of a user message -> the images attached to it (thumbnails under the text).
    user_images: images::UserImages,
    rewind: Option<RewindMenu>,
    /// Last assistant uuid seen in each turn (turn number -> uuid): the points `--resume-session-at` can continue from.
    turn_end: HashMap<u64, String>,
    /// Set by a conversation rewind; the next spawn resumes the session forked at this assistant uuid.
    resume_at: Option<String>,
    /// X7: set with `resume_at`: the session and message the next process forks from. Once the CLI reports the new
    /// session's id, the pair is written to `State::forks`.
    pending_fork: Option<(String, String)>,
    editing: Option<EditState>,
    edit_composer: Entity<Composer>,
    /// Open status-row popover (model or permission mode).
    pop: Option<Pop>,
    /// What Ollama had installed when the model picker was last opened (`None`: never asked).
    local_probe: Option<crate::local_models::Probe>,
    /// Model picker groups (by heading) the user has folded away.
    model_folded: Vec<String>,
    /// A background task is refreshing `local_probe` while the model list is open.
    local_polling: bool,
    /// The models the Codex login can use (`None`: not asked yet), read on a worker thread when the picker opens.
    codex_models: Option<Vec<ccx_proto::codex::CodexModel>>,
    /// A background read of `codex_models` is running.
    codex_listing: bool,
    /// ChatGPT was used in this run of ccx. Until then nothing starts a `codex` process (`use_codex` sets it).
    codex_used: bool,
    /// The ChatGPT model picked for this session (`None`: the thread's own, or the login's default for a new one).
    codex_model: Option<String>,
    /// The reasoning effort picked for Codex sessions (`None`: the model's default). Kept apart from the Claude
    /// `effort`, whose levels (`max`) Codex rejects; only used while the model lists it.
    codex_effort: Option<String>,
    /// The ChatGPT login this session runs on (`State::codex_logins`; 0 is Codex's own). Fixed once it has a thread.
    codex_login: u32,
    /// ChatGPT logins: what Codex last said about each (`chatgpt_logins.rs`).
    logins: chatgpt_logins::Logins,
    /// The first-run card (`onboarding.rs`).
    onboard: onboarding::Onboard,
    /// What the CLI picks for model and effort when ccx leaves them unset: (read at, for cwd, result). Re-read every few seconds.
    cli_defaults: std::cell::RefCell<Option<(Instant, PathBuf, crate::cli_defaults::CliDefaults)>>,
    /// The composer chips are too wide for their row in this frame: shorter labels, no chevrons (`status_chips`).
    chips_compact: std::cell::Cell<bool>,
    /// Too tight even for the short labels: the chips are icons only, their tooltips say the rest.
    chips_bare: std::cell::Cell<bool>,
    settings_open: bool,
    /// The id of the settings dropdown that is expanded, if any (see `dropdown.rs`).
    dropdown_open: Option<&'static str>,
    /// The last mouse press began outside the open dropdown or popover (`click_away`).
    pressed_outside: bool,
    /// Which page of the settings modal is showing.
    settings_page: SettingsPage,
    settings_search: Entity<Composer>,
    /// Settings > Window: where the Discord application id is pasted.
    discord_id_input: Entity<Composer>,
    /// Settings > Window: the custom Discord presence lines.
    discord_line_inputs: [Entity<Composer>; 2],
    system_prompt_input: Entity<Composer>,
    /// Settings > Privacy: what ccx keeps on disk, (read at, rows); re-read at most every few seconds while shown.
    privacy_files: crate::lazy::Lazy<(), (Vec<settings_pages::StoredItem>, Vec<PathBuf>)>,
    /// Saved sessions another app wrote to a moment ago, looked up on a worker (the sidebar must not touch disk per frame).
    elsewhere: crate::lazy::Lazy<Vec<String>, Vec<String>>,
    /// Permission rule editor and extension inventory state (`config_ui.rs`).
    cfg: config_ui::ConfigUi,
    /// Thinking rows (by item index) the user expanded.
    thinking_open: HashSet<usize>,
    /// Tool runs (by item index of their first tool) the user expanded; runs start collapsed to their summary header.
    runs_open: HashSet<usize>,
    /// The task lists of the transcript, oldest first, for their cards (`sync_task_lists`).
    task_lists: Vec<crate::task_list::Checklist>,
    /// Task cards (by item index) the user collapsed to their summary line.
    tasks_collapsed: HashSet<usize>,
    /// Task cards (by item index) where the user opened the folded finished tasks.
    tasks_unfolded: HashSet<usize>,
    /// The build that handed this session over still had its list pinned: it stays there until the next turn. History
    /// lacks the rows (edit card, notices) that held it, so it would otherwise read as settled.
    keep_list_pinned: bool,
    /// Items from this index on arrived live and get an entrance animation (history and synthetic rows do not).
    live_from: usize,
    /// "Copied" feedback on a user message: (item index, when).
    copied: Option<(usize, Instant)>,
    /// The reply under the pointer, as (session uid, list row, since when): its token count fades in beside it.
    hovered_reply: Option<(u64, usize, Instant)>,
    /// The reply whose count is fading out: the one the pointer just left, and when.
    left_reply: Option<(u64, usize, Instant)>,
    /// Calls whose "Run in background" was just clicked: the button shows as pending until the result lands.
    bg_asked: HashSet<String>,
    /// Id of the session shown now (`LiveSession::uid`); the per-session fields above belong to it.
    uid: u64,
    next_uid: u64,
    /// Other live sessions, parked with their own process and queue. Swapped in by `switch_to`.
    parked: Vec<LiveSession>,
    /// Session whose close button was pressed once while busy or waiting for a permission (second press closes).
    confirm_close: Option<u64>,
    /// Order of the live-session rows (uids) the user dragged them into; rows not listed follow by uid.
    live_order: Vec<u64>,
    /// Quit was asked for while sessions were busy: the "Quit anyway?" banner is up (a second Ctrl+Q confirms).
    confirm_quit: bool,
    /// The files the shown session's tools have named, for bare file names in the transcript; kept until the session or
    /// its number of rows changes.
    linked_files: ((u64, usize), Rc<Vec<PathBuf>>),
    /// Most `claude` processes alive at once; creating another stops the least recently active idle one.
    max_live: usize,
    /// Stop an idle `claude` after this long; `None` = never. Starts from `opts.idle_exit`, changed in Settings > Code.
    idle_exit: Option<Duration>,
    /// The idle-exit timer loop is running (it ends by itself once `idle_exit` is `None`).
    idle_loop: bool,
    /// Messages queued behind the current turn (per session, see `outbox.rs`).
    outbox: outbox::Outbox,
    /// See `LiveSession::offer`.
    offer: crate::handoff::Offer,
    /// See `LiveSession::check`.
    check: commit_check::CheckState,
    /// Where commit checks are recorded; none in tests unless one sets it.
    check_log: Option<PathBuf>,
    /// This session's shell (per session, swapped by `swap_live!`; `terminal.rs`).
    term: Option<terminal::TermSlot>,
    /// The terminal panel is shown (for the session on screen).
    terminal_open: bool,
    /// "New session from Remote Control" requests and the sessions waiting for their URL (`rc_spawn.rs`).
    rc_new: crate::new_session::Host,
    /// Listener for Claude's terminal tools, started when the first session that gets them spawns (`terminal_mcp.rs`).
    term_mcp: Option<crate::term_mcp::Server>,
    /// Listener for the peers tools (messages between sessions), started when the first session that gets them spawns.
    peers_mcp: Option<crate::peers_mcp::Server>,
    /// Who may message whom and what waits for whom (`peers_broker.rs`).
    broker: ccx_session::broker::Broker,
    /// (sender, recipient) pairs on different projects that may now write: refused once, or answering (`peers_broker.rs`).
    cross_project: std::collections::HashSet<(String, String)>,
    /// Numbers the tool calls waiting on a terminal, so each one's timer finds its own.
    term_call_seq: u64,
    /// Waits for sessions of this window, ended when those go quiet (`peers_watch.rs`).
    peer_watch: peers_watch::Watch,
    /// Unsent drafts and queues of every session, mirrored to `%APPDATA%/ccx/drafts.json`.
    drafts: ccx_history::Drafts,
    drafts_flush_pending: bool,
    /// Tray icon, window handle and notification state (`shell.rs`).
    shell: shell::Shell,
    /// Self-improvement inbox and running retros (`improve.rs`).
    improve: improve::Improve,
    improve_ui: improve_view::ImproveUi,
    /// What ccx itself should handle, from retros, rejected proposals and its own records (`ccx_tasks_view.rs`).
    ccx_tasks: ccx_tasks_view::CcxTasks,
    /// Workflow definitions and runs (`workflows.rs`).
    workflows: workflows::Workflows,
    /// Session worktrees whose merge was skipped, to try again when something may have cleared the way; kept when the
    /// session is closed (`auto_merge_view.rs`).
    merge_waiting: Vec<PathBuf>,
    /// Whether `merge_waiting` is kept in `state.json`: not in a mock or test run, which must not merge real work.
    merges_kept: bool,
    /// A turn ended since the last look at `merge_waiting`.
    merge_retry: bool,
    /// Index into this session's sent prompts while walking back with Up (`recall_prompt`).
    recall: Option<usize>,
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
    agent: ccx_session::Agent,
    model: Option<&'static str>,
    codex_model: Option<String>,
    codex_effort: Option<String>,
    codex_login: u32,
    effort: Option<&'static str>,
    ultracode: bool,
    /// Fast mode picked in the Fast chip for this session; `None` = whatever the CLI reports (its own settings).
    fast: Option<bool>,
    mode: PermissionMode,
    /// See the field of the same name on `ChatView`.
    worktree: bool,
    copy_picked: bool,
    copy_for_busy: bool,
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
    /// Attachments are being read and downscaled on a worker; the message is not sent yet, so the turn is not over.
    preparing: bool,
    edited: HashMap<String, EditedCard>,
    user_anchors: HashMap<usize, String>,
    user_images: images::UserImages,
    rewind: Option<RewindMenu>,
    turn_end: HashMap<u64, String>,
    resume_at: Option<String>,
    pending_fork: Option<(String, String)>,
    editing: Option<EditState>,
    thinking_open: HashSet<usize>,
    /// Tool runs (by item index of their first tool) the user expanded; runs start collapsed to their summary header.
    runs_open: HashSet<usize>,
    task_lists: Vec<crate::task_list::Checklist>,
    tasks_collapsed: HashSet<usize>,
    tasks_unfolded: HashSet<usize>,
    keep_list_pinned: bool,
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
    /// M10.1: the handoff offered at the end of a task, per session.
    offer: crate::handoff::Offer,
    /// The commit check's state: what it found and what it has looked at (`commit_check.rs`).
    check: commit_check::CheckState,
    /// The session's shell; it lives and dies with the session, not with the panel.
    term: Option<terminal::TermSlot>,
    /// X6: see the field of the same name on `ChatView`.
    mcp_off: std::collections::BTreeSet<String>,
    mcp_off_sent: std::collections::BTreeSet<String>,
}

/// Exchange every per-session field of `$a` and `$b` (same names on both).
macro_rules! swap_live {
    ($a:expr, $b:expr) => {
        swap_live!(@ $a, $b; uid, transcript, list, session, queue, agent, model, effort, codex_model, codex_effort, codex_login, ultracode, fast, mode, worktree, copy_picked, copy_for_busy, turn_started, resume, snap, starts, checkpoints, turns, open_edits, tracked, scan_from, turn_active, preparing, edited, user_anchors, user_images, rewind, turn_end, resume_at, pending_fork, editing, thinking_open, runs_open, task_lists, tasks_collapsed, tasks_unfolded, keep_list_pinned, live_from, copied, previews, attachments, deny_open, cwd, last_active, unread, limit, outbox, offer, check, term, mcp_off, mcp_off_sent)
    };
    (@ $a:expr, $b:expr; $($f:ident),*) => { $( std::mem::swap(&mut $a.$f, &mut $b.$f); )* };
}

// After `swap_live!`, which they use (macro_rules scoping is textual).
mod session_ctl;
mod auto_merge_view;
mod mcp_off;
mod peers_view;
mod defaults;
mod dropdown;
mod remote;
mod attachments;
mod dictation;
mod rewind;
mod mention_tip;
mod rows;
mod agent_row;
mod shell_edit;
mod slash_menu;
mod prompt_lib;
mod live;
mod terminal;
mod terminal_mcp;
mod peers_broker;
mod peers_watch;
mod handover;
mod history;
mod hot_reload;
mod git_view;
mod branches_view;
mod chatgpt_history;
mod chatgpt_logins;
mod search_view;
mod usage_view;
mod improve_view;
mod escaped_view;
mod failures_view;
mod ccx_tasks_view;
mod pages;
mod sidebar;
mod chips;
mod tips_view;
mod ledger_view;
mod context_view;
mod cards;
mod panel;
mod settings_view;
mod render;
mod transcript_view;
mod outbox;
mod handoff_view;
mod commit_check;
mod rc_spawn;
mod shell;
mod improve;
mod workflows;
mod env_vars;
mod settings_pages;
mod config_ui;
mod greeting;
mod start;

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
            LiveStatus::NeedsPermission => "Needs you",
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
    /// `turn_active` stays true from submit until the UI has applied the turn's last event, so it covers the window
    /// where the process already cleared `busy` (on `result`) but the transcript has not caught up: no false "Idle".
    fn of(transcript: &Transcript, session: &Option<Session>, turn_active: bool) -> Self {
        if !transcript.permissions.is_empty() || !transcript.held.is_empty() {
            LiveStatus::NeedsPermission
        } else if session.as_ref().is_some_and(|s| s.is_busy() || (turn_active && s.is_alive())) {
            LiveStatus::Working
        } else if session.as_ref().is_some_and(|s| s.is_alive()) {
            // A tool card still running counts too: the CLI's background-task list can lag or miss a command.
            if has_running_work(transcript) { LiveStatus::Background } else { LiveStatus::Idle }
        } else {
            LiveStatus::Stopped
        }
    }
}

impl LiveSession {
    fn status(&self) -> LiveStatus {
        LiveStatus::of(&self.transcript, &self.session, self.turn_active)
    }
    fn alive(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.is_alive())
    }
    /// Worth keeping when the user leaves it: a process is running, or the user has sent something from here. A process
    /// that only waits for the next message of a saved session is not (`resume` is set until that message).
    fn worth_keeping(&self) -> bool {
        (self.alive() && (self.resume.is_none() || self.transcript.remote.wanted)) || self.turns > 0
    }
    /// A new session the user has sent nothing from: not a saved one that was opened, and not reachable from a phone.
    fn unsent(&self) -> bool {
        self.turns == 0 && self.resume.is_none() && self.live_from == 0 && !self.transcript.remote.wanted
    }
    fn session_id(&self) -> Option<String> {
        self.resume.clone().or_else(|| self.transcript.init.as_ref().map(|i| i.session_id.clone()).filter(|s| !s.is_empty()))
    }
    /// Stopping is allowed only for a quiet process: never one that is working or waiting for a permission.
    fn stoppable(&self) -> bool {
        self.alive() && self.status() == LiveStatus::Idle && !has_running_work(&self.transcript) && !self.transcript.background_busy()
    }
}

/// "Waiting for <name>" while the session has an idle subscription outstanding.
fn waiting_label(t: &Transcript) -> Option<String> {
    let mut names = t.waiting_for();
    let first = names.next()?;
    Some(match names.count() {
        0 => format!("Waiting for {first}"),
        more => format!("Waiting for {first} and {more} more"),
    })
}

/// Outcome of making room for one more process under the session cap.
enum Room {
    Ready,
    /// Another session would have to be stopped: the user was told which, and must send again to confirm.
    Asked,
    Full,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pop {
    Model,
    Effort,
    Mode,
    Account,
    /// The ChatGPT login of a new session (`chatgpt_logins.rs`).
    Login,
}

/// True when `dir` or a parent has a `.git` entry (a folder, or a file for a worktree). No git process is spawned.
fn in_git_repo(dir: &std::path::Path) -> bool {
    // The no-folder one is under the user's profile, which may itself be a repository: it is never a project.
    !crate::no_folder::is(dir) && dir.ancestors().any(|d| d.join(".git").exists())
}

/// Last-resort session title (no name yet): the first prompt, else "New session".
fn title_from(t: &Transcript) -> String {
    t.items
        .iter()
        .find_map(|i| if let Item::User { text } = i { Some(text.lines().next().unwrap_or("").trim().to_owned()) } else { None })
        .filter(|t| !t.is_empty())
        // Only bounds a huge first line: where the title is drawn, it is cut to the room there is.
        .map(|t| if t.chars().count() > 200 { format!("{}…", t.chars().take(200).collect::<String>()) } else { t })
        .unwrap_or_else(|| "New session".into())
}

/// Fill a transcript from a saved session file: messages and tool calls, in order. Returns its last reply, where going
/// back to before the first new message continues from.
fn load_history_into(t: &mut Transcript, user_images: &mut images::UserImages, path: &std::path::Path) -> Option<String> {
    load_history_into_max(t, user_images, path, 800);
    ccx_history::last_reply(path)
}

/// A saved user turn: the person's own words, or messages from other sessions that ccx passed on as one.
fn push_saved_user(t: &mut Transcript, text: &str) {
    match ccx_session::broker::unframe(text) {
        Some(rows) => rows.iter().for_each(|m| t.push_peer(m)),
        None => t.push_user(text),
    }
}

/// How many entries "load everything" means (a search jump to a message older than the usual window).
const FULL_HISTORY: usize = 200_000;

fn load_history_into_max(t: &mut Transcript, user_images: &mut images::UserImages, path: &std::path::Path, max: usize) {
    for (at, e, shown) in ccx_history::load_history_with_images(path, max) {
        t.saved_at = at.map(|ms| std::time::UNIX_EPOCH + Duration::from_millis(ms));
        match e {
            ccx_history::HistoryEntry::Message(ccx_history::Role::User, text) => {
                images::attach_saved(user_images, t.items.len(), &shown);
                push_saved_user(t, &text);
            }
            ccx_history::HistoryEntry::Message(ccx_history::Role::Assistant, text) => t.push_history_text(&text),
            ccx_history::HistoryEntry::Thinking(text) => t.push_history_thinking(text),
            ccx_history::HistoryEntry::Peer(m) => t.push_peer(&m),
            ccx_history::HistoryEntry::Tool { id, name, input, result, is_error } => {
                t.push_history_tool(&id, &name, input, result, is_error);
                t.set_history_images(shown);
            }
        }
    }
    t.saved_at = None;
    // Tasks the session started elsewhere (e.g. plain Claude Code) and that have not reported finishing.
    let pending = ccx_history::pending_tasks(path);
    ccx_log::info!("history {}: {} unfinished background task(s)", path.display(), pending.len());
    for p in pending {
        t.task_outputs.insert(p.task_id.clone(), p.output_path);
        if let Some(ms) = p.started {
            t.background_since.insert(p.task_id.clone(), std::time::UNIX_EPOCH + Duration::from_millis(ms));
        }
        t.background_from_file.insert(p.task_id.clone());
        t.background.push(ccx_proto::BackgroundTask { task_id: p.task_id, task_type: "local_bash".into(), description: p.description });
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
    menu: UniformListScrollHandle,
}

/// Anything a stopped process would cut off: a pending permission, a background task, or a tool call still running.
/// Pruning (idle exit and the live-session cap) checks this on top of the status, so no task is ever killed with it.
fn has_running_work(t: &Transcript) -> bool {
    !t.permissions.is_empty() || !t.held.is_empty() || !t.background.is_empty() || t.items.iter().rev().take(64).any(|i| matches!(i, Item::Tool(c) if matches!(c.status, ToolStatus::Running | ToolStatus::AwaitingPermission)))
}

/// How recently a saved session's file must have been written for us to assume another app (the Claude Code desktop
/// app or a terminal) is running it. An idle session in another app writes nothing, so this only catches active ones.
const ELSEWHERE_WINDOW: Duration = Duration::from_secs(90);

fn written_recently(modified: std::time::SystemTime, now: std::time::SystemTime, window: Duration) -> bool {
    now.duration_since(modified).map_or(true, |age| age <= window)
}

/// The idle-exit rule: only a live, quiet process (not mid-turn, no permission waiting, no background task running,
/// since stopping the process kills its tasks) that has been idle for `limit`. Never with Remote Control on: the
/// process is what a phone connects to.
fn idle_exit_due(alive: bool, busy: bool, awaiting_permission: bool, background: bool, remote: bool, idle_for: Duration, limit: Duration) -> bool {
    alive && !busy && !awaiting_permission && !background && !remote && idle_for >= limit
}

impl ChatView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, opts: Arc<Options>) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let waker = Arc::new(Waker::new(tx));
        let highlighter = waker.highlighter(0);
        let w3 = waker.clone();
        crate::updates::set_waker(move || w3.wake());
        let w3 = waker.clone();
        let queue = EventQueue::new(move || w3.wake_for(0));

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

        // Looping animations (spinners, pulses) draw from a clock. `render` chains vsync frames while one is live; this
        // slow ticker only restarts the chain when the flag is still set (a live element first drawn by a child view).
        cx.spawn(async move |this, cx| loop {
            // Unfocused or minimised: frames are frozen on purpose (see `render`), so poll slowly and never redraw.
            let wait = if ui::window_active() { ui::frame_interval().max(Duration::from_millis(33)) } else { Duration::from_millis(500) };
            cx.background_executor().timer(wait).await;
            if ui::window_active() && ui::take_live() && this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        })
        .detach();

        // The running time on background tasks. Between turns nothing else redraws, so tick once a second while the
        // session on screen has a task and the window can be seen. Also tick while something waits for background work
        // to be over: the settle time after a task ends passes without any event to wake us. A task listed from the
        // history file is also checked here, as nothing else reports that it ended or was killed.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let tick = this.update(cx, |this, cx| {
                if this.transcript.drop_ended_file_tasks(|path| ccx_history::task_running(std::path::Path::new(path))) {
                    cx.notify();
                }
                if this.waiting_to_act() {
                    if this.shell_hidden() {
                        this.pump(cx);
                    }
                    cx.notify();
                } else if ui::window_active() && !this.transcript.background_since.is_empty() {
                    cx.notify();
                }
            });
            if tick.is_err() {
                break;
            }
        })
        .detach();

        let files: Arc<std::sync::Mutex<(PathBuf, Vec<String>)>> = Arc::new(std::sync::Mutex::new((opts.cwd.clone(), Vec::new())));
        Self::index_files_for(&files, opts.cwd.clone());
        let composer = cx.new(|cx| {
            // The first session's uid is 0.
            let mut c = Composer::new(cx, greeting::placeholder(0, crate::no_folder::is(&opts.cwd)));
            c.filter_paste = true;
            c
        });
        cx.subscribe(&composer, |this, _, ev: &ComposerEvent, cx| match ev {
            ComposerEvent::Submit(text) => {
                if this.busy() {
                    // A turn (or a pending permission) is in progress: queue the message behind it (`outbox.rs`).
                    this.enqueue(text.clone(), cx);
                } else {
                    this.send_typed(text.clone(), cx)
                }
            }
            ComposerEvent::Changed => {
                this.refresh_menu(cx);
                this.note_writing(cx);
                this.schedule_flush(cx);
            }
            ComposerEvent::Menu(k) => this.menu_key(*k, cx),
            ComposerEvent::History(d) => this.recall_prompt(*d, cx),
            ComposerEvent::QueueMove(d) => this.queue_step(*d, cx),
            ComposerEvent::PasteImage(mime, bytes) => {
                this.pasted += 1;
                let n = this.pasted;
                let thumb = images::attached(mime, bytes.clone(), None).map(|s| (s.image, s.w, s.h));
                this.attachments.push(Attachment::pasted(mime, bytes.clone(), n, thumb));
                this.expect_message(cx);
            }
            ComposerEvent::PasteFiltered(n) => this.toast(Notice::Info(n.clone())),
        })
        .detach();
        let edit_composer = cx.new(|cx| {
            let mut c = Composer::new(cx, "Edit your message");
            c.filter_paste = true;
            c
        });
        cx.subscribe(&edit_composer, |this, _, ev: &ComposerEvent, cx| match ev {
            ComposerEvent::Submit(text) => this.save_edit(text.trim().to_owned(), cx),
            ComposerEvent::PasteFiltered(n) => this.toast(Notice::Info(n.clone())),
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
        cx.observe(&ask_other, |_, _, cx| cx.notify()).detach();
        let plan_feedback =cx.new(|cx| Composer::new(cx, "What should Claude change in the plan?"));
        cx.subscribe_in(&plan_feedback, window, |this, _, ev: &ComposerEvent, w, cx| {
            if let ComposerEvent::Submit(text) = ev {
                this.plan_keep_planning(text.clone(), w, cx);
            }
        })
        .detach();
        let deny_composer = cx.new(|cx| Composer::new(cx, "Tell Claude what to do instead"));
        cx.subscribe(&deny_composer, |this, _, ev: &ComposerEvent, cx| match ev {
            ComposerEvent::Submit(text) => this.deny_with_message(text.trim().to_owned(), cx),
            _ => {}
        })
        .detach();
        let settings_search = cx.new(|cx| Composer::new(cx, "Search settings"));
        cx.subscribe(&settings_search, |this, _, ev: &ComposerEvent, cx| {
            if matches!(ev, ComposerEvent::Changed) {
                this.scrolls.settings.set_offset(gpui::Point::default());
                cx.notify()
            }
        })
        .detach();
        let discord_id_input = cx.new(|cx| {
            let mut c = Composer::new(cx, "Paste the application id");
            c.set_text(&crate::settings::Settings::load().discord_app_id, cx);
            c
        });
        cx.subscribe(&discord_id_input, |this, input, ev: &ComposerEvent, cx| {
            if matches!(ev, ComposerEvent::Changed) {
                let t = input.read(cx).text().trim().to_owned();
                // Save a valid id as soon as it is pasted; clearing the box clears it. Half-typed text is left alone.
                if (crate::settings::valid_discord_id(&t) || t.is_empty()) && t != this.settings.discord_app_id {
                    this.set_window_setting(|s| s.discord_app_id = t, cx);
                }
                cx.notify();
            }
        })
        .detach();
        let discord_line_inputs = [0, 1].map(|i| {
            let input = cx.new(|cx| {
                let mut c = Composer::new(cx, ["Default: {title}", "Default: {status} · {project} · {model}"][i]);
                let s = crate::settings::Settings::load();
                c.set_text(&[s.discord_line1, s.discord_line2][i], cx);
                c
            });
            cx.subscribe(&input, move |this, input, ev: &ComposerEvent, cx| {
                if matches!(ev, ComposerEvent::Changed) {
                    let t = crate::settings::clean_discord_line(input.read(cx).text());
                    let saved = if i == 0 { &this.settings.discord_line1 } else { &this.settings.discord_line2 };
                    if t != *saved {
                        this.set_window_setting(|s| *if i == 0 { &mut s.discord_line1 } else { &mut s.discord_line2 } = t, cx);
                    }
                    cx.notify();
                }
            })
            .detach();
            input
        });
        let system_prompt_input = cx.new(|cx| {
            let mut c = Composer::new(cx, "Instructions added to the agent's system prompt");
            c.enter_newline = true;
            c.set_text(&crate::settings::Settings::load().system_prompt, cx);
            c
        });
        cx.subscribe(&system_prompt_input, |this, input, ev: &ComposerEvent, cx| {
            if matches!(ev, ComposerEvent::Changed) {
                let t: String = input.read(cx).text().trim().chars().take(crate::settings::SYSTEM_PROMPT_MAX).collect();
                if t != this.settings.system_prompt {
                    this.set_window_setting(|s| s.system_prompt = t, cx);
                }
                cx.notify();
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
        let env_composer = cx.new(|cx| Composer::new(cx, "KEY=value"));
        cx.subscribe(&env_composer, |this, _, ev: &ComposerEvent, cx| {
            if let ComposerEvent::Submit(text) = ev {
                this.finish_env_edit(text.clone(), cx)
            }
        })
        .detach();
        let cfg = config_ui::ConfigUi::new(cx);
        let search = cx.new(|cx| Composer::new(cx, "Search sessions"));
        cx.subscribe(&search, |this, _, ev: &ComposerEvent, cx| {
            if matches!(ev, ComposerEvent::Changed) {
                this.on_search_changed(cx)
            }
        })
        .detach();
        // Animations stop while the window is inactive (see `render`); resume them the moment it is active again.
        cx.observe_window_activation(window, |_, _, cx| cx.notify()).detach();
        // Anything that notifies this view may change the transcript; a child's notify (the caret blink) does not.
        let weak_chat = cx.weak_entity();
        // The Run button on shell code blocks reaches this view through a global.
        let run_chat = cx.weak_entity();
        cx.set_global(md_view::RunHandler(Rc::new(move |info, code, w, cx| {
            let (info, code) = (info.to_owned(), code.to_owned());
            let _ = run_chat.update(cx, |this, cx| this.run_in_terminal(&info, &code, w, cx));
        })));
        let diagram_chat = cx.entity().downgrade();
        cx.set_global(md_view::DiagramHandler(Rc::new(move |png, w, h, _, cx| {
            let _ = diagram_chat.update(cx, |this, cx| {
                this.lightbox = Some(images::Lightbox::new(png, w, h).labelled(Some("Mermaid diagram".into())));
                cx.notify();
            });
        })));
        let transcript_view_entity = cx.new(|_| transcript_view::TranscriptView::new(weak_chat));
        cx.observe(&cx.entity(), |this, _, cx| {
            this.self_notified = true;
            this.transcript_view.update(cx, |_, cx| cx.notify());
        })
        .detach();
        if opts.idle_exit.is_some() {
            Self::spawn_idle_loop(cx);
        }
        // The `stat` calls (theme, settings, git) run on a worker thread: a slow disk or antivirus scan must not stall a frame.
        cx.spawn(async move |this, cx| loop {
            let Ok(input) = this.read_with(cx, |this, _| this.watch_input()) else { break };
            let probe = cx.background_executor().spawn(async move { hot_reload::probe(input) }).await;
            if this.update(cx, |this, cx| this.watch_apply(probe, cx)).is_err() {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(700)).await;
        })
        .detach();
        cx.spawn(async move |this, cx| loop {
            if this.update(cx, |this, cx| {
                this.refresh_cli_names(cx);
                this.refresh_open_history(cx);
            }).is_err() {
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

        if opts.stats {
            crate::frame_stats::enable();
        }
        if opts.stats || opts.exit_after.is_some() {
            let o = opts.clone();
            cx.spawn(async move |this, cx| {
                let mut last = (Instant::now(), 0u64);
                loop {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    let Ok(r) = this.read_with(cx, |t, _| (t.renders, t.transcript.items.len())) else { break };
                    if o.stats {
                        let dt = last.0.elapsed().as_secs_f32();
                        eprintln!("[ccx] t={:>5.1}s renders/s={:>5.1} rows={} {}", o.started.elapsed().as_secs_f32(), (r.0 - last.1) as f32 / dt, r.1, crate::frame_stats::take_line(dt));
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
            dictation: Default::default(),
            hot_btn: None,
            cooled_btn: None,
            previews: HashMap::new(),
            session: None,
            queue,
            accounts: AccountsState::new(waker.clone()),
            branches: Default::default(),
            worktree: false,
            copy_picked: false,
            copy_for_busy: false,
            waker,
            agent: ccx_session::agent::active(),
            model: defaults::model_id(opts.model.as_deref()),
            effort: None,
            ultracode: false,
            fast: None,
            mode: opts.mode,
            launch: Default::default(),
            turn_started: None,
            resizing: None,
            scrolls: Scrolls::default(),
            window_title: String::new(),
            cli_names: HashMap::new(),
            peers_published: Default::default(),
            history_seen: HashMap::new(),
            resume: None,
            pending_auto: opts.auto_prompt.clone(),
            renders: 0,
            first_frame_logged: false,
            transcript_view: transcript_view_entity,
            self_notified: false,
            snap: Vec::new(),
            starts: vec![0],
            menu: None,
            prompts: vec![],
            heavy_prompt: false,
            prompts_open: false,
            files,
            settings: crate::settings::Settings::load(),
            checkpoints: None,
            turns: 0,
            open_edits: Vec::new(),
            tracked: HashSet::new(),
            scan_from: 0,
            turn_active: false,
            preparing: false,
            edited: HashMap::new(),
            user_anchors: HashMap::new(),
            user_images: HashMap::new(),
            rewind: None,
            turn_end: HashMap::new(),
            resume_at: None,
            pending_fork: None,
            editing: None,
            edit_composer,
            pop: None,
            local_probe: None,
            model_folded: Vec::new(),
            local_polling: false,
            codex_models: None,
            codex_listing: false,
            codex_used: false,
            codex_model: None,
            codex_effort: None,
            codex_login: 0,
            logins: Default::default(),
            onboard: Default::default(),
            cli_defaults: Default::default(),
            chips_compact: Default::default(),
            chips_bare: Default::default(),
            thinking_open: HashSet::new(),
            runs_open: HashSet::new(),
            task_lists: Vec::new(),
            tasks_collapsed: HashSet::new(),
            tasks_unfolded: HashSet::new(),
            keep_list_pinned: false,
            live_from,
            copied: None,
            hovered_reply: None,
            left_reply: None,
            bg_asked: HashSet::new(),
            settings_open: false,
            dropdown_open: None,
            pressed_outside: false,
            settings_page: SettingsPage::Appearance,
            settings_search,
            discord_id_input,
            discord_line_inputs,
            system_prompt_input,
            privacy_files: Default::default(),
            elsewhere: Default::default(),
            cfg,
            cwd: opts.cwd.clone(),
            env_menu: false,
            envs_loading: false,
            envs: Vec::new(),
            recent_folders: Vec::new(),
            saved: Vec::new(),
            saved_for: PathBuf::new(),
            saved_loaded: false,
            codex_limit: chatgpt_history::CODEX_PAGE,
            codex_more: false,
            saved_cache: HashMap::new(),
            saved_stale: false,
            saved_new: false,
            mcp_off: Default::default(),
            mcp_off_sent: Default::default(),
            state: ccx_history::State::default_path().and_then(|p| ccx_history::State::load(&p).ok()).unwrap_or_default(),
            search,
            renaming: None,
            rename_live: false,
            env_editing: None,
            collapsed_cards: ["Workflows", "Processes", "Branches"].into_iter().collect(),
            env_composer,
            env_error: None,
            rename_composer,
            session_menu: None,
            show_archived: false,
            drafts_only: false,
            search_cancel: Arc::new(AtomicBool::new(false)),
            search_gen: 0,
            searching: false,
            search_hits: Vec::new(),
            all_sessions: None,
            elsewhere_warned: None,
            projects_dir: ccx_history::LocalBackend::default_dir(),
            evict_warned: None,
            restart_pending: HashSet::new(),
            last_active: Instant::now(),
            unread: false,
            tips_key: None,
            tips_static: Vec::new(),
            tips_disk: Default::default(),
            tips_dismissed: if cfg!(test) { Vec::new() } else { crate::tips::dismissed_path().map(|p| crate::tips::load_dismissed(&p)).unwrap_or_default() },
            uid: 0,
            next_uid: 1,
            parked: Vec::new(),
            confirm_close: None,
            live_order: Vec::new(),
            confirm_quit: false,
            linked_files: Default::default(),
            images: Default::default(),
            lightbox: None,
            bg_view: None,
            ask: None,
            ask_other,
            plan: None,
            plan_feedback,
            limit: None,
            outbox: Default::default(),
            offer: Default::default(),
            check: Default::default(),
            check_log: commit_check::default_log(),
            term: None,
            terminal_open: false,
            rc_new: Default::default(),
            term_mcp: None,
            peers_mcp: None,
            broker: ccx_session::broker::Broker::new(true),
            cross_project: Default::default(),
            term_call_seq: 0,
            peer_watch: Default::default(),
            drafts: if cfg!(test) { Default::default() } else { ccx_history::Drafts::default_path().map(|p| ccx_history::Drafts::load(&p)).unwrap_or_default() },
            drafts_flush_pending: false,
            shell: Default::default(),
            improve: improve::Improve::load(),
            improve_ui: improve_view::ImproveUi::default(),
            ccx_tasks: ccx_tasks_view::CcxTasks::load(),
            workflows: Default::default(),
            merge_waiting: Vec::new(),
            merges_kept: !cfg!(test) && !opts.claude.file_stem().is_some_and(|s| s == "mock-claude"),
            merge_retry: false,
            recall: None,
            max_live: settings_pages::max_live_env().unwrap_or(crate::settings::Settings::load().max_live as usize),
            idle_exit: opts.idle_exit,
            idle_loop: opts.idle_exit.is_some(),
            // main() already loaded theme.json; start from its stamp so the first watcher tick is not a "change".
            theme_stamp: crate::theme_file::path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok()),
            settings_stamp: None,
            git: git_view::GitUi::new(),
            gsearch: search_view::SearchUi::new(),
            switcher: switcher::SwitcherUi::new(),
            idx: { let mut i = search_view::IndexUi::new(); i.include_tool_results = crate::settings::Settings::load().index_tool_results; i },
            usage: usage_view::UsageUi::new(),
            hot: HotState { building: false, cancel: Default::default(), stamp: std::time::SystemTime::now(), fixes: 0, bounds: None, requested: false, from_claude: false, awaiting: false, built: None },
            toasts: Default::default(),
            opts,
        };
        if !cfg!(test) {
            // Model and mode come in through `opts` (main.rs applies the saved ones unless flags override them).
            this.effort = defaults::effort_id(this.settings.effort.as_deref());
            this.ultracode = this.settings.ultracode;
            (this.codex_model, this.codex_effort) = (this.settings.codex_model.clone(), this.settings.codex_effort.clone());
            this.codex_login = Some(this.state.codex_login_default).filter(|n| this.state.codex_login(*n).is_some()).unwrap_or(0);
        }
        if this.merges_kept {
            this.merge_waiting = this.state.merge_waiting.clone();
        }
        this.worktree = this.settings.worktree_default();
        this.launch = defaults::LaunchFlags::of(&this.opts, &this.settings);
        this.refresh_saved(cx);
        this.load_recent_folders(cx);
        this.watch_self_audit(cx);
        Self::clear_early_copies();
        if !cfg!(test) && !this.opts.claude.file_stem().is_some_and(|s| s == "mock-claude") {
            if let Some(dir) = crate::new_session::default_dir() {
                this.start_new_session_server(&dir);
            }
        }
        this.init_shell(window, cx);
        let adopted = if cfg!(test) { Vec::new() } else { hot::take_adopted() };
        if !this.adopt_sessions(adopted, cx) {
            this.load_draft(cx);
        }
        if let Some(id) = this.opts.resume_session.clone() {
            this.restore_session(id, cx);
        }
        if !cfg!(test) {
            for (id, cwd) in hot::parked_from_args() {
                this.restore_parked(id, cwd, cx);
            }
        }
        this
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
            .rounded(ui::radius(12.))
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

/// Icon and tint for a tool name.
fn tool_glyph(name: &str) -> (&'static str, Hsla) {
    let g = match name {
        "Read" => "◧",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "✎",
        "Bash" | "PowerShell" => "❯",
        "Grep" | "Glob" | "ToolSearch" => "⌕",
        "WebSearch" | "WebFetch" => "◎",
        "Task" | "Agent" | "SendAgentInput" | "WaitForAgent" | "ResumeAgent" | "CloseAgent" => "⚇",
        "TodoWrite" | "ListAgents" => "☰",
        "SendMessage" => "✉",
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
mod tests;
#[cfg(test)]
mod chatgpt_tests;
#[cfg(test)]
mod early_tests;
