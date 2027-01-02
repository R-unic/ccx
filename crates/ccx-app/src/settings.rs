//! ccx's own UI settings in `%APPDATA%\ccx\settings.json` (versioned, applied live). No credentials.

use crate::theme::Mode;
use ccx_accounts::{AutoOptions, Strategy};
use ccx_session::PermissionMode;
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub theme: Mode,
    pub sidebar_open: bool,
    /// Right context panel (environment, usage).
    pub context_open: bool,
    pub width: Width,
    /// Dragged widths of the left and right panels, in logical pixels.
    pub sidebar_w: f32,
    pub context_w: f32,
    /// Extra environment variables for the `claude` process (`"env": {"KEY": "value"}` in settings.json).
    pub env: Vec<(String, String)>,
    /// Options for `cswap auto` (Settings > Accounts). The auto-switch toggle itself is never stored.
    pub auto: AutoOptions,
    /// X10.2 routing rules (first match wins; they only ever ask "switch to account N?"). Edited in settings.json.
    pub route_rules: Vec<ccx_accounts::Rule>,
    /// UI zoom in percent (100 = normal), see [`ZOOM`].
    pub zoom: u32,
    /// Interface text size in px (the rem base is this over 14).
    pub ui_font: u32,
    /// Code block text size in px.
    pub code_font: u32,
    /// Transcript spacing: 0 compact, 1 normal, 2 roomy.
    pub density: u32,
    /// Corner radius as a percent of the default (0 = square).
    pub corner_radius: u32,
    /// Entrance animations (fade and rise). Off, they finish at once.
    pub animations: bool,
    /// Hovering a link fetches the page and shows its embed data.
    pub link_previews: bool,
    /// Program a file path in the transcript opens in (name or full path); empty = find VS Code or a relative.
    pub editor: String,
    /// Redraw rate of looping animations, one of [`FPS`].
    pub fps: u32,
    /// Append ccx's efficiency guidance to Claude's system prompt (`efficiency.rs`).
    pub efficiency: bool,
    /// Also append the terse-output rules (`efficiency::TERSE`): shorter replies, less generation time (V2.1). On by default: the blinded quality spike (tools/spike_terse_quality.py) found no loss.
    pub terse_output: bool,
    /// Show the Fast chip in the composer (fast mode toggle and measured tokens per second, V2.3).
    pub fast_chip: bool,
    /// Offer "Run in background" on an expanded Bash call that has run for 20 s (V4.2).
    pub bg_hint: bool,
    /// Record where each turn's time went (V0.3) in `turns.jsonl`, for `ccx speed-report`. Local only.
    pub turn_timing: bool,
    /// Messages between local Claude sessions: shown, named and answerable. Off: sessions started here refuse them.
    pub session_messaging: bool,
    /// Ask for thinking summaries (`--thinking-display summarized`) so "Thought" rows have text.
    pub thinking_summaries: bool,
    /// Close button hides the window to the tray instead of quitting (Settings > Window).
    pub close_to_tray: bool,
    /// Minimise hides the window to the tray.
    pub minimize_to_tray: bool,
    /// Start with the window hidden in the tray (needs the tray icon; ignored without it).
    pub start_hidden: bool,
    /// Notify when a turn ends while the user is elsewhere (permission requests always notify).
    pub notify_done: bool,
    /// Flash the taskbar button and badge the tray icon while a session waits for the user.
    pub loud_alerts: bool,
    /// Keep `claude`, `cswap`, `rtk` and ccx updated in the background (`updates.rs`).
    pub auto_update: bool,
    /// Built-in output filter: route simple `git` / `cargo` Bash calls through `ccx filter` (`filter_cmd.rs`).
    pub output_filter: bool,
    /// Refuse a `Read` of lines the model already has and that have not changed (X9.1, `read_dedup.rs`). Off by
    /// default: its hook adds about 24 ms to every `Read` and saves about 0.6% of Read tokens.
    pub read_dedup: bool,
    /// Conflict guard (`guard.rs`): record which session edited which file, tell a session about another's uncommitted
    /// edits before it edits the same file, and refuse once a `git add`/`git commit` of files only another changed.
    pub conflict_guard: bool,
    /// `ccx commit-mine` commits the files it can and lists those it cannot split (another session's, shared lines, ...).
    /// Off: one such file, or a named path with no changes, stops the whole commit.
    pub partial_commits: bool,
    /// One build or test at a time per checkout (`build_lock.rs`): a session's `cargo`/`gradlew`/`dotnet`/... call waits
    /// while another session's runs in the same checkout.
    pub build_lock: bool,
    /// After a failed test run, run the failed tests again, each alone, and add which are flaky (`test_note.rs`).
    pub test_note: bool,
    /// `ccx check` tests only what the uncommitted files can affect (`check_cmd.rs`). Off: it runs every test.
    pub ccx_check: bool,
    /// Start an idle `claude` ahead of the message: for a new, empty session at once (V3.1), for a separate copy or a saved
    /// session while the user writes. The first reply comes 0.6 to 1.5 s sooner. Costs no tokens.
    pub prewarm: bool,
    /// The last "Separate copy" (git worktree) choice, which new sessions start with while `remember_worktree` is on.
    pub worktree: bool,
    /// Keep the "Separate copy" choice for new sessions. Off: each one starts without it.
    pub remember_worktree: bool,
    /// After a turn ends in a session worktree with everything committed, merge it into the main checkout
    /// (`auto_merge_view.rs`). Off by default: work lands without a review.
    pub auto_merge_worktree: bool,
    /// Ask before `auto_merge_worktree` merges: a card above the composer offers Merge or Not now. On by default.
    pub confirm_auto_merge: bool,
    /// A new session turns "Separate copy" on while another session is mid-turn in the same folder.
    pub auto_separate_copy: bool,
    /// List some bundled skills by name only, so every request carries a shorter skill list (`lean.rs`).
    pub short_skill_list: bool,
    /// Strip terminal escape codes and progress-bar redraws from text pasted into the composer (`paste_filter.rs`).
    pub paste_clean: bool,
    /// Mask API keys, tokens, private keys and `NAME_SECRET=value` lines in pasted text (`paste_filter.rs`).
    pub paste_mask_secrets: bool,
    /// Show times as `9:41 PM` instead of `21:41`.
    pub twelve_hour: bool,
    /// The side terminal and the Run button on shell code blocks (M8). Off: no panel, no button, no shell is started.
    pub terminal: bool,
    /// `powershell` or `bash` (Git Bash): the shell the side terminal starts.
    pub terminal_shell: String,
    /// Claude may read and write the side terminal (M8.3): two MCP tools, each use behind the normal permission card.
    /// Off by default: their definitions cost tokens on every request until a measurement says they pay.
    pub terminal_tools: bool,
    /// Terminal panel width, unzoomed px.
    pub terminal_w: f32,
    /// Load the claude.ai connectors in sessions. Off saves their tools and instructions on every request.
    pub claude_connectors: bool,
    /// Filter even when the global `rtk` hook is on (otherwise Bash is left to rtk).
    pub filter_over_rtk: bool,
    /// Discord Rich Presence (`discord.rs`); on by default, the user can turn it off.
    pub discord_rpc: bool,
    /// Also show the session on screen (title, status, folder name, model, context). Off by default: others see it.
    pub discord_details: bool,
    /// Application id for Discord Rich Presence, pasted in Settings > Window. Digits only (a Discord snowflake).
    pub discord_app_id: String,
    /// Your own text for the two presence lines, with `{variables}` (`discord.rs`). Empty = the default line. Gated
    /// like `system_prompt`: others see it.
    pub discord_line1: String,
    pub discord_line2: String,
    /// Tell Claude how to restyle ccx and rebuild it (`customize.rs`), so "make my theme pink" works.
    pub claude_customize: bool,
    /// The first-run screen (which agents you use, sign in) has been answered or skipped. A settings file from before it
    /// existed counts as answered.
    pub onboarded: bool,
    /// What that screen recorded: `claude`, `codex`, `local`.
    pub agents_used: Vec<String>,
    /// The coding agent new sessions drive (`"agent": "claude" | "codex"`). Decides what is spawned, so it is gated
    /// like `env` and read only at startup. Only `claude` can start a session in this build.
    pub agent: ccx_session::Agent,
    /// Model, effort, Ultracode and permission mode every new session and window starts with (whichever account is
    /// active): set in Settings > Code, or by the last composer pick of each. `None` = the CLI's default. `--model` / `--mode` override them.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub ultracode: bool,
    /// The ChatGPT model and reasoning effort new ChatGPT sessions start with (the last composer picks); `None` = the
    /// login's default model, the model's default effort. Kept apart from Claude's: the names mean nothing across agents.
    pub codex_model: Option<String>,
    pub codex_effort: Option<String>,
    pub mode: PermissionMode,
    /// Most `claude` processes alive at once (Settings > Code), within [`MAX_LIVE`]. `CCX_MAX_LIVE` overrides it.
    pub max_live: u32,
    /// Minutes an idle `claude` process is kept before it is stopped (resumed with `--resume` on the next message).
    /// 0 = never. Settings > Code; `--idle-exit SECS` overrides it for one run.
    pub idle_exit_mins: u32,
    /// Context window cap in tokens (Settings > Code), one of [`CONTEXT_LIMITS`]; `None` = the model's own window.
    pub context_limit: Option<u32>,
    /// Remote Control prompts that start with `rc_prefix` open a new session instead of reaching the model (M7). Off by default.
    pub rc_new_session: bool,
    pub rc_prefix: String,
    /// Put tool results (truncated) in the search index (X3). Off leaves them out; rebuild the index to apply.
    pub index_tool_results: bool,
    /// Trailer line added to commits made from the Git page (X2b), e.g. `Co-Authored-By: Claude <noreply@anthropic.com>`.
    /// Empty = none (the default). One line, at most [`TRAILER_MAX`] characters.
    pub commit_trailer: String,
    /// Your own text appended to Claude's system prompt for new sessions (`customize::system_prompt`). Empty = none.
    /// Edited in Settings > Code (opens the file) or `system_prompt` in settings.json; gated like `commit_trailer`.
    pub system_prompt: String,
    /// Lines several projects learnt, taken in the Self-improvement view and added to every new Claude session's prompt
    /// (`ccx_workflow::promote`). Gated like `system_prompt`.
    pub learned_lines: Vec<String>,
    /// Folders (canonical paths) where a finished session with enough friction gets a retro on its own (W6). Opt-in per folder.
    pub auto_retro: Vec<String>,
    /// Most a week of retros, skill evals and commit checks may cost, in dollars (0 = no cap). Gated like `auto_retro`.
    pub retro_weekly_cap_usd: f64,
    /// Stored account (cswap number) retros and skill evals run on, through `cswap run`; `None` = the active account.
    /// Gated like `auto_retro`.
    pub retro_account: Option<u32>,
    /// The agent that runs retros (`"retro_agent": "claude" | "codex"`): `claude -p`, or `codex exec` on the ChatGPT
    /// login (no account pinning, no cost figure). Gated like `auto_retro`.
    pub retro_agent: ccx_session::Agent,
    /// The Claude model that reviews friction and proposes changes (`"sonnet"` by default; a better model can be chosen
    /// in the view). Gated like `auto_retro`.
    pub retro_model: String,
    /// Model `codex exec` uses for retros; empty = Codex's own default (which can be one the plan rejects).
    pub retro_codex_model: String,
    /// After a turn that committed, check the diff against what was asked (`ccx_workflow::claims`): `"off"`, `"show"`
    /// (a card) or `"send"` (the gaps go back to the session, once). Gated like `auto_retro`.
    pub commit_check: String,
    /// The Claude model that does the check. ChatGPT sessions use `retro_codex_model`.
    pub commit_check_model: String,
    /// The agent workflow runs use unless the workflow names its own (`agent = "codex"`). Gated like `agent`.
    pub workflow_agent: ccx_session::Agent,
    /// Offer to remove accepted CLAUDE.md lines that do nothing (W6; no tokens).
    pub retire_proposals: bool,
    /// Commit the CLAUDE.md or skill change an accepted or reverted proposal makes (W6).
    pub commit_retro_changes: bool,
    /// Check ccx's own log and guard records once a week and file what is unusual as a task for ccx (W6; no tokens).
    pub self_audit: bool,
}

/// A Discord application id is a snowflake: 17 to 20 digits (a little slack either side).
pub fn valid_discord_id(s: &str) -> bool {
    (15..=22).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

/// A custom presence line is one line, no longer than Discord accepts.
pub fn clean_discord_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(crate::discord::TEXT_MAX).collect()
}

/// Longest commit trailer kept.
pub const TRAILER_MAX: usize = 200;
/// Longest custom system prompt kept (characters); it rides along with every API call.
pub const SYSTEM_PROMPT_MAX: usize = 4000;
/// Most lines learnt from several projects, and the longest one: each is sent with every request.
pub const LEARNED_MAX: usize = 10;
pub const LEARNED_CHARS: usize = 600;

/// What `commit_check` may be.
pub const COMMIT_CHECKS: [&str; 3] = ["off", "show", "send"];

/// A model name from the file: one short word on a command line.
fn model_name(s: &str) -> String {
    s.trim().chars().filter(|c| !c.is_control() && !c.is_whitespace()).take(64).collect()
}

/// A trailer must be a single line; anything else is dropped rather than half-kept.
pub fn clean_trailer(s: &str) -> String {
    let t = s.trim();
    if t.chars().any(char::is_control) || t.chars().count() > TRAILER_MAX { String::new() } else { t.to_owned() }
}

/// (min, max, step) for the UI zoom, in percent.
pub const ZOOM: (u32, u32, u32) = (50, 200, 10);
/// (min, max) for the interface and code text sizes, in px.
pub const UI_FONT: (u32, u32) = (11, 20);
pub const CODE_FONT: (u32, u32) = (10, 20);
/// Density names, index = stored value.
pub const DENSITY: [&str; 3] = ["compact", "normal", "roomy"];
/// Corner radius percent choices.
pub const RADIUS: [u32; 5] = [0, 50, 100, 150, 200];
/// Choices for the animation frame rate.
pub const FPS: [u32; 4] = [30, 60, 120, 144];
/// (min, default, max) live `claude` processes.
pub const MAX_LIVE: (u32, u32, u32) = (1, 4, 8);
/// Choices for the idle exit, in minutes (0 = never), and the default.
pub const IDLE_EXIT: [u32; 6] = [0, 5, 10, 15, 30, 60];
pub const IDLE_EXIT_DEFAULT: u32 = 15;
/// Longest idle exit accepted from settings.json, in minutes (a day).
pub const IDLE_EXIT_MAX: u32 = 1440;
/// Choices for the context window cap, in tokens.
pub const CONTEXT_LIMITS: [u32; 4] = [100_000, 200_000, 400_000, 600_000];

/// Snap a zoom (percent) to the step grid and clamp it into range.
pub fn clamp_zoom(z: f64) -> u32 {
    ((z / ZOOM.2 as f64).round() * ZOOM.2 as f64).clamp(ZOOM.0 as f64, ZOOM.1 as f64) as u32
}

/// Transcript column width in logical pixels, set with the slider in Settings > Appearance
/// (`MIN..=MAX` in steps of `STEP`). Older files stored "narrow" / "medium" / "wide"; those still load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Width(pub u32);

#[allow(non_upper_case_globals)]
impl Width {
    pub const MIN: u32 = 560;
    pub const MAX: u32 = 1400;
    pub const STEP: u32 = 40;
    pub const Narrow: Width = Width(680);
    pub const Medium: Width = Width(840);
    pub const Wide: Width = Width(1040);

    /// Snap to the step grid and clamp into range.
    pub fn clamped(px: f64) -> Width {
        let s = Self::STEP as f64;
        Width(((px / s).round() * s).clamp(Self::MIN as f64, Self::MAX as f64) as u32)
    }
    pub fn px(self) -> f32 {
        self.0 as f32
    }
    pub fn from_json(v: &Value) -> Option<Width> {
        match v {
            Value::String(s) => match s.as_str() {
                "narrow" => Some(Width::Narrow),
                "medium" => Some(Width::Medium),
                "wide" => Some(Width::Wide),
                _ => None,
            },
            _ => v.as_f64().filter(|n| n.is_finite()).map(Width::clamped),
        }
    }
}

/// (min, default, max) panel widths.
pub const SIDEBAR_W: (f32, f32, f32) = (220.0, 250.0, 480.0);
pub const CONTEXT_W: (f32, f32, f32) = (220.0, 280.0, 520.0);
pub const TERMINAL_W: (f32, f32, f32) = (300.0, 480.0, 900.0);
/// The chat column keeps at least this much (unzoomed px) before the side panels give way.
pub const MAIN_MIN_W: f32 = 560.0;

/// The widths to draw the (sidebar, context panel) at in a window `total` px wide: the saved widths, shrunk in
/// proportion to their slack above their minimums so the chat column keeps `MAIN_MIN_W`. A closed panel counts as 0.
/// The saved widths are not changed, so a larger window gets them back.
pub fn fit_panels(total: f32, sidebar: f32, context: f32, sidebar_open: bool, context_open: bool) -> (f32, f32) {
    let (s, c) = (if sidebar_open { sidebar } else { 0.0 }, if context_open { context } else { 0.0 });
    let excess = s + c - (total - MAIN_MIN_W).max(0.0);
    if excess <= 0.0 {
        return (sidebar, context);
    }
    let slack = |w: f32, min: f32, open: bool| if open { (w - min).max(0.0) } else { 0.0 };
    let (ss, cs) = (slack(sidebar, SIDEBAR_W.0, sidebar_open), slack(context, CONTEXT_W.0, context_open));
    let take = (excess / (ss + cs).max(f32::EPSILON)).min(1.0);
    (sidebar - ss * take, context - cs * take)
}

/// The width to draw the terminal panel at: the saved one, shrunk first when the chat column would fall below
/// `MAIN_MIN_W` next to the (already fitted) side panels, but never below its own minimum.
pub fn fit_terminal(total: f32, sidebar_drawn: f32, context_drawn: f32, saved: f32) -> f32 {
    saved.min(total - MAIN_MIN_W - sidebar_drawn - context_drawn).max(TERMINAL_W.0)
}

#[cfg(test)]
mod fit_tests {
    use super::*;

    #[test]
    fn terminal_gives_way_to_the_chat_column_down_to_its_minimum() {
        assert_eq!(fit_terminal(2000.0, 250.0, 280.0, 480.0), 480.0);
        assert_eq!(fit_terminal(1500.0, 250.0, 280.0, 480.0), 1500.0 - MAIN_MIN_W - 530.0);
        assert_eq!(fit_terminal(900.0, 250.0, 280.0, 480.0), TERMINAL_W.0);
    }

    #[test]
    fn roomy_windows_keep_saved_widths() {
        assert_eq!(fit_panels(1600.0, 250.0, 280.0, true, true), (250.0, 280.0));
    }

    #[test]
    fn default_window_shrinks_panels_to_keep_the_chat_column() {
        let (s, c) = fit_panels(1040.0, 300.0, 364.0, true, true);
        assert!((1040.0 - s - c - MAIN_MIN_W).abs() < 0.01, "{s} {c}");
        assert!(s >= SIDEBAR_W.0 && c >= CONTEXT_W.0);
    }

    #[test]
    fn panels_stop_at_their_minimums() {
        assert_eq!(fit_panels(700.0, 300.0, 300.0, true, true), (SIDEBAR_W.0, CONTEXT_W.0));
    }

    #[test]
    fn a_closed_panel_gives_no_room_and_is_untouched() {
        assert_eq!(fit_panels(900.0, 250.0, 400.0, false, true), (250.0, 900.0 - MAIN_MIN_W));
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings { onboarded: false, agents_used: vec![], agent: ccx_session::Agent::Claude, theme: Mode::Dark,sidebar_open: true, context_open: false, width: Width::Medium, sidebar_w: SIDEBAR_W.1, context_w: CONTEXT_W.1, env: vec![], auto: AutoOptions::default(), route_rules: vec![], zoom: 100, ui_font: 14, code_font: 14, density: 1, corner_radius: 100, animations: true, link_previews: true, editor: String::new(), fps: 60, efficiency: true, terse_output: true, fast_chip: true, bg_hint: true, turn_timing: true, session_messaging: true, thinking_summaries: true, close_to_tray: true, minimize_to_tray: false, start_hidden: false, notify_done: false, loud_alerts: true, auto_update: true, output_filter: true, read_dedup: false, conflict_guard: true, partial_commits: true, build_lock: true, test_note: true, ccx_check: true, prewarm: true, worktree: false, remember_worktree: true, auto_merge_worktree: false, confirm_auto_merge: true, auto_separate_copy: true, short_skill_list: true, paste_clean: true, terminal: true, terminal_shell: "powershell".into(), terminal_tools: false, terminal_w: TERMINAL_W.1, paste_mask_secrets: true, twelve_hour: false, claude_connectors: true, filter_over_rtk: false, discord_rpc: true, discord_details: false, discord_app_id: String::new(), discord_line1: String::new(), discord_line2: String::new(), claude_customize: true, model: None, effort: None, codex_model: None, codex_effort: None, ultracode: false, mode: PermissionMode::Default, max_live: MAX_LIVE.1, idle_exit_mins: IDLE_EXIT_DEFAULT, context_limit: None, rc_new_session: false, rc_prefix: crate::new_session::DEFAULT_PREFIX.to_owned(), index_tool_results: true, commit_trailer: String::new(), system_prompt: String::new(), learned_lines: vec![], auto_retro: vec![], retro_weekly_cap_usd: 2.0, retro_account: None, retro_agent: ccx_session::Agent::Claude, retro_model: "sonnet".into(), retro_codex_model: String::new(), commit_check: "off".into(), commit_check_model: "haiku".into(), workflow_agent: ccx_session::Agent::Claude, retire_proposals: true, commit_retro_changes: true, self_audit: true }
    }
}

impl Settings {
    /// The idle exit as a duration; `None` = never.
    pub fn idle_exit(&self) -> Option<std::time::Duration> {
        (self.idle_exit_mins > 0).then(|| std::time::Duration::from_secs(u64::from(self.idle_exit_mins) * 60))
    }

    /// Whether a new session starts with "Separate copy" on.
    pub fn worktree_default(&self) -> bool {
        self.remember_worktree && self.worktree
    }

    /// `None` in test builds: tests click settings controls, and a save would change the user's real settings under a
    /// running ccx. Everything kept next to this file (theme, search index, reload request) follows it.
    pub fn path() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("settings.json"))
    }

    /// Missing, unreadable or corrupt files give the defaults (the file is left alone until the next save).
    pub fn load() -> Settings {
        Self::path().and_then(|p| std::fs::read(p).ok()).map(|b| Self::from_bytes(&b)).unwrap_or_default()
    }

    /// Push the look settings (fonts, density, radius, animations) into the UI helpers.
    pub fn apply_look(&self) {
        crate::ui::set_look(self.ui_font, self.code_font, self.density, self.corner_radius, self.animations);
        self.apply_paste_filter();
        ccx_log::set_twelve_hour(self.twelve_hour);
        ccx_session::agent::set_active(self.agent);
        ccx_log::health::set_enabled(self.self_audit);
    }

    /// Tell the composers (which have no handle on the settings) which paste cleanups are on.
    pub fn apply_paste_filter(&self) {
        crate::paste_filter::set_current(crate::paste_filter::Options { clean: self.paste_clean, secrets: self.paste_mask_secrets });
        // Same two call sites: the Run button on shell code blocks follows the terminal switch.
        crate::md_view::set_run_buttons(self.terminal);
        crate::link_preview::set_enabled(self.link_previews);
        crate::file_links::set_editor(&self.editor);
    }

    pub fn from_bytes(b: &[u8]) -> Settings {
        let d = Settings::default();
        let Ok(v) = serde_json::from_slice::<Value>(without_bom(b)) else { return d };
        Settings {
            theme: v.get("theme").and_then(Value::as_str).and_then(Mode::parse).unwrap_or(d.theme),
            sidebar_open: v.get("sidebar_open").and_then(Value::as_bool).unwrap_or(d.sidebar_open),
            context_open: v.get("context_open").and_then(Value::as_bool).unwrap_or(d.context_open),
            width: v.get("width").and_then(Width::from_json).unwrap_or(d.width),
            sidebar_w: v.get("sidebar_w").and_then(Value::as_f64).map_or(d.sidebar_w, |w| (w as f32).clamp(SIDEBAR_W.0, SIDEBAR_W.2)),
            context_w: v.get("context_w").and_then(Value::as_f64).map_or(d.context_w, |w| (w as f32).clamp(CONTEXT_W.0, CONTEXT_W.2)),
            auto: v.get("auto").map(parse_auto).unwrap_or(d.auto),
            // One bad rule is dropped, not the list.
            route_rules: v.get("route_rules").and_then(Value::as_array).map(|a| a.iter().filter_map(|r| serde_json::from_value::<ccx_accounts::Rule>(r.clone()).ok()).filter(|r| r.pick.is_some()).collect()).unwrap_or_default(),
            zoom: v.get("zoom").and_then(Value::as_f64).filter(|z| z.is_finite()).map_or(d.zoom, clamp_zoom),
            ui_font: v.get("ui_font").and_then(Value::as_u64).map_or(d.ui_font, |n| n.clamp(UI_FONT.0 as u64, UI_FONT.1 as u64) as u32),
            code_font: v.get("code_font").and_then(Value::as_u64).map_or(d.code_font, |n| n.clamp(CODE_FONT.0 as u64, CODE_FONT.1 as u64) as u32),
            density: v.get("density").and_then(Value::as_str).and_then(|s| DENSITY.iter().position(|d| *d == s)).map_or(d.density, |i| i as u32),
            corner_radius: v.get("corner_radius").and_then(Value::as_u64).map_or(d.corner_radius, |n| n.min(200) as u32),
            animations: v.get("animations").and_then(Value::as_bool).unwrap_or(d.animations),
            link_previews: v.get("link_previews").and_then(Value::as_bool).unwrap_or(d.link_previews),
            editor: v.get("editor").and_then(Value::as_str).map_or(d.editor, str::to_owned),
            efficiency: v.get("efficiency").and_then(Value::as_bool).unwrap_or(d.efficiency),
            terse_output: v.get("terse_output").and_then(Value::as_bool).unwrap_or(d.terse_output),
            fast_chip: v.get("fast_chip").and_then(Value::as_bool).unwrap_or(d.fast_chip),
            bg_hint: v.get("bg_hint").and_then(Value::as_bool).unwrap_or(d.bg_hint),
            turn_timing: v.get("turn_timing").and_then(Value::as_bool).unwrap_or(d.turn_timing),
            session_messaging: v.get("session_messaging").and_then(Value::as_bool).unwrap_or(d.session_messaging),
            thinking_summaries: v.get("thinking_summaries").and_then(Value::as_bool).unwrap_or(d.thinking_summaries),
            close_to_tray: v.get("close_to_tray").and_then(Value::as_bool).unwrap_or(d.close_to_tray),
            minimize_to_tray: v.get("minimize_to_tray").and_then(Value::as_bool).unwrap_or(d.minimize_to_tray),
            start_hidden: v.get("start_hidden").and_then(Value::as_bool).unwrap_or(d.start_hidden),
            notify_done: v.get("notify_done").and_then(Value::as_bool).unwrap_or(d.notify_done),
            loud_alerts: v.get("loud_alerts").and_then(Value::as_bool).unwrap_or(d.loud_alerts),
            auto_update: v.get("auto_update").and_then(Value::as_bool).unwrap_or(d.auto_update),
            output_filter: v.get("output_filter").and_then(Value::as_bool).unwrap_or(d.output_filter),
            read_dedup: v.get("read_dedup").and_then(Value::as_bool).unwrap_or(d.read_dedup),
            conflict_guard: v.get("conflict_guard").and_then(Value::as_bool).unwrap_or(d.conflict_guard),
            partial_commits: v.get("partial_commits").and_then(Value::as_bool).unwrap_or(d.partial_commits),
            build_lock: v.get("build_lock").and_then(Value::as_bool).unwrap_or(d.build_lock),
            test_note: v.get("test_note").and_then(Value::as_bool).unwrap_or(d.test_note),
            ccx_check: v.get("ccx_check").and_then(Value::as_bool).unwrap_or(d.ccx_check),
            prewarm: v.get("prewarm").and_then(Value::as_bool).unwrap_or(d.prewarm),
            worktree: v.get("worktree").and_then(Value::as_bool).unwrap_or(d.worktree),
            remember_worktree: v.get("remember_worktree").and_then(Value::as_bool).unwrap_or(d.remember_worktree),
            auto_merge_worktree: v.get("auto_merge_worktree").and_then(Value::as_bool).unwrap_or(d.auto_merge_worktree),
            confirm_auto_merge: v.get("confirm_auto_merge").and_then(Value::as_bool).unwrap_or(d.confirm_auto_merge),
            auto_separate_copy: v.get("auto_separate_copy").and_then(Value::as_bool).unwrap_or(d.auto_separate_copy),
            short_skill_list: v.get("short_skill_list").and_then(Value::as_bool).unwrap_or(d.short_skill_list),
            paste_clean: v.get("paste_clean").and_then(Value::as_bool).unwrap_or(d.paste_clean),
            terminal: v.get("terminal").and_then(Value::as_bool).unwrap_or(d.terminal),
            terminal_shell: v.get("terminal_shell").and_then(Value::as_str).filter(|s| matches!(*s, "powershell" | "bash")).map_or(d.terminal_shell.clone(), str::to_owned),
            terminal_tools: v.get("terminal_tools").and_then(Value::as_bool).unwrap_or(d.terminal_tools),
            terminal_w: v.get("terminal_w").and_then(Value::as_f64).map_or(d.terminal_w, |w| (w as f32).clamp(TERMINAL_W.0, TERMINAL_W.2)),
            paste_mask_secrets: v.get("paste_mask_secrets").and_then(Value::as_bool).unwrap_or(d.paste_mask_secrets),
            twelve_hour: v.get("twelve_hour").and_then(Value::as_bool).unwrap_or(d.twelve_hour),
            claude_connectors: v.get("claude_connectors").and_then(Value::as_bool).unwrap_or(d.claude_connectors),
            filter_over_rtk: v.get("filter_over_rtk").and_then(Value::as_bool).unwrap_or(d.filter_over_rtk),
            discord_rpc: v.get("discord_rpc").and_then(Value::as_bool).unwrap_or(d.discord_rpc),
            discord_details: v.get("discord_details").and_then(Value::as_bool).unwrap_or(d.discord_details),
            discord_app_id: v.get("discord_app_id").and_then(Value::as_str).map(str::trim).filter(|s| valid_discord_id(s)).map_or(String::new(), str::to_owned),
            discord_line1: v.get("discord_line1").and_then(Value::as_str).map(clean_discord_line).unwrap_or_default(),
            discord_line2: v.get("discord_line2").and_then(Value::as_str).map(clean_discord_line).unwrap_or_default(),
            claude_customize: v.get("claude_customize").and_then(Value::as_bool).unwrap_or(d.claude_customize),
            onboarded: v.get("onboarded").and_then(Value::as_bool).unwrap_or(v.get("version").is_some()),
            agents_used: v.get("agents_used").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|k| ["claude", "codex", "local"].contains(k)).map(str::to_owned).collect()).unwrap_or_default(),
            agent: v.get("agent").and_then(Value::as_str).and_then(ccx_session::Agent::from_key).unwrap_or(d.agent),
            model: v.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned),
            effort: v.get("effort").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned),
            codex_model: v.get("codex_model").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned),
            codex_effort: v.get("codex_effort").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned),
            ultracode: v.get("ultracode").and_then(Value::as_bool).unwrap_or(d.ultracode),
            // Only the modes the picker offers (never a skip-permissions mode, hard rule 5).
            mode: v.get("mode").and_then(Value::as_str).and_then(PermissionMode::from_str).filter(|m| PermissionMode::ALL.contains(m)).unwrap_or(d.mode),
            max_live: v.get("max_live").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| (MAX_LIVE.0..=MAX_LIVE.2).contains(n)).unwrap_or(d.max_live),
            idle_exit_mins: v.get("idle_exit_mins").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| *n <= IDLE_EXIT_MAX).unwrap_or(d.idle_exit_mins),
            context_limit: v.get("context_limit").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| CONTEXT_LIMITS.contains(n)),
            index_tool_results: v.get("index_tool_results").and_then(Value::as_bool).unwrap_or(d.index_tool_results),
            commit_trailer: v.get("commit_trailer").and_then(Value::as_str).map(clean_trailer).unwrap_or_default(),
            system_prompt: v.get("system_prompt").and_then(Value::as_str).map(|s| s.trim().chars().take(SYSTEM_PROMPT_MAX).collect()).unwrap_or_default(),
            retro_weekly_cap_usd: v.get("retro_weekly_cap_usd").and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(d.retro_weekly_cap_usd),
            retro_account: v.get("retro_account").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0),
            retro_agent: v.get("retro_agent").and_then(Value::as_str).and_then(ccx_session::Agent::from_key).unwrap_or(d.retro_agent),
            retro_codex_model: v.get("retro_codex_model").and_then(Value::as_str).map(|m| m.trim().chars().filter(|c| !c.is_control()).take(64).collect()).unwrap_or_default(),
            retro_model: v.get("retro_model").and_then(Value::as_str).map(model_name).filter(|m| !m.is_empty()).unwrap_or(d.retro_model),
            commit_check: v.get("commit_check").and_then(Value::as_str).filter(|s| COMMIT_CHECKS.contains(s)).map_or(d.commit_check, str::to_owned),
            commit_check_model: v.get("commit_check_model").and_then(Value::as_str).map(model_name).filter(|m| !m.is_empty()).unwrap_or(d.commit_check_model),
            workflow_agent: v.get("workflow_agent").and_then(Value::as_str).and_then(ccx_session::Agent::from_key).unwrap_or(d.workflow_agent),
            retire_proposals: v.get("retire_proposals").and_then(Value::as_bool).unwrap_or(d.retire_proposals),
            commit_retro_changes: v.get("commit_retro_changes").and_then(Value::as_bool).unwrap_or(d.commit_retro_changes),
            self_audit: v.get("self_audit").and_then(Value::as_bool).unwrap_or(d.self_audit),
            learned_lines: v.get("learned_lines").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.chars().take(LEARNED_CHARS).collect())).take(LEARNED_MAX).collect()).unwrap_or_default(),
            auto_retro: v.get("auto_retro").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            rc_new_session: v.get("rc_new_session").and_then(Value::as_bool).unwrap_or(d.rc_new_session),
            // A prefix must be something you can type that is not blank (a blank one would match every prompt).
            rc_prefix: v.get("rc_prefix").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).map_or(d.rc_prefix.clone(), str::to_owned),
            fps: v.get("fps").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| FPS.contains(n)).unwrap_or(d.fps),
            env: v.get("env").and_then(Value::as_object).map(|m| m.iter().filter(|(k, _)| !k.is_empty() && !k.contains('=')).filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()).unwrap_or_default(),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = json!({ "version": 1, "theme": self.theme.name(), "sidebar_open": self.sidebar_open, "context_open": self.context_open, "width": self.width.0, "sidebar_w": self.sidebar_w, "context_w": self.context_w, "auto": auto_json(&self.auto), "route_rules": serde_json::to_value(&self.route_rules).unwrap_or(Value::Null), "zoom": self.zoom, "ui_font": self.ui_font, "code_font": self.code_font, "density": DENSITY[self.density.min(2) as usize], "corner_radius": self.corner_radius, "animations": self.animations, "fps": self.fps, "efficiency": self.efficiency, "terse_output": self.terse_output, "fast_chip": self.fast_chip, "thinking_summaries": self.thinking_summaries, "close_to_tray": self.close_to_tray, "minimize_to_tray": self.minimize_to_tray, "notify_done": self.notify_done, "auto_update": self.auto_update, "output_filter": self.output_filter, "read_dedup": self.read_dedup, "filter_over_rtk": self.filter_over_rtk, "discord_rpc": self.discord_rpc, "discord_app_id": self.discord_app_id, "claude_customize": self.claude_customize, "onboarded": self.onboarded, "agents_used": self.agents_used, "model": self.model, "effort": self.effort, "ultracode": self.ultracode, "mode": self.mode.as_str(), "max_live": self.max_live, "context_limit": self.context_limit, "rc_new_session": self.rc_new_session, "rc_prefix": self.rc_prefix, "index_tool_results": self.index_tool_results, "commit_trailer": self.commit_trailer, "system_prompt": self.system_prompt,"env": self.env.iter().map(|(k, v)| (k.clone(), Value::from(v.as_str()))).collect::<serde_json::Map<String, Value>>() });
        v["discord_details"] = self.discord_details.into();
        v["discord_line1"] = self.discord_line1.clone().into();
        v["discord_line2"] = self.discord_line2.clone().into();
        v["start_hidden"] = self.start_hidden.into();
        v["loud_alerts"] = self.loud_alerts.into();
        v["short_skill_list"] = self.short_skill_list.into();
        v["paste_clean"] = self.paste_clean.into();
        v["terminal"] = self.terminal.into();
        v["terminal_shell"] = self.terminal_shell.clone().into();
        v["terminal_tools"] = self.terminal_tools.into();
        v["terminal_w"] = self.terminal_w.into();
        v["paste_mask_secrets"] = self.paste_mask_secrets.into();
        v["twelve_hour"] = self.twelve_hour.into();
        v["claude_connectors"] = self.claude_connectors.into();
        v["agent"] = self.agent.key().into();
        v["bg_hint"] = self.bg_hint.into();
        v["link_previews"] = self.link_previews.into();
        v["editor"] = self.editor.clone().into();
        v["turn_timing"] = self.turn_timing.into();
        v["session_messaging"] = self.session_messaging.into();
        v["prewarm"] = self.prewarm.into();
        v["worktree"] = self.worktree.into();
        v["remember_worktree"] = self.remember_worktree.into();
        v["auto_merge_worktree"] = self.auto_merge_worktree.into();
        v["confirm_auto_merge"] = self.confirm_auto_merge.into();
        v["auto_separate_copy"] = self.auto_separate_copy.into();
        v["conflict_guard"] = self.conflict_guard.into();
        v["partial_commits"] = self.partial_commits.into();
        v["build_lock"] = self.build_lock.into();
        v["test_note"] = self.test_note.into();
        v["ccx_check"] = self.ccx_check.into();
        v["idle_exit_mins"] = self.idle_exit_mins.into();
        v["auto_retro"] = json!(self.auto_retro);
        v["learned_lines"] = json!(self.learned_lines);
        v["retire_proposals"] = self.retire_proposals.into();
        v["commit_retro_changes"] = self.commit_retro_changes.into();
        v["self_audit"] = self.self_audit.into();
        v["retro_weekly_cap_usd"] = json!(self.retro_weekly_cap_usd);
        v["retro_agent"] = self.retro_agent.key().into();
        v["workflow_agent"] = self.workflow_agent.key().into();
        v["codex_model"] = self.codex_model.clone().into();
        v["codex_effort"] = self.codex_effort.clone().into();
        v["retro_codex_model"] = self.retro_codex_model.clone().into();
        v["retro_model"] = self.retro_model.clone().into();
        v["commit_check"] = self.commit_check.clone().into();
        v["commit_check_model"] = self.commit_check_model.clone().into();
        match self.retro_account {
            Some(n) => v["retro_account"] = json!(n),
            None => {
                if let Some(o) = v.as_object_mut() {
                    o.remove("retro_account");
                }
            }
        }
        serde_json::to_vec_pretty(&v).unwrap_or_default()
    }

    /// Like [`to_bytes`](Self::to_bytes) but keeps keys of `old` that ccx does not write.
    fn to_bytes_keeping(&self, old: &serde_json::Map<String, Value>) -> Vec<u8> {
        let Ok(Value::Object(mut merged)) = serde_json::from_slice::<Value>(&self.to_bytes()) else { return self.to_bytes() };
        for (k, v) in old {
            merged.entry(k.clone()).or_insert_with(|| v.clone());
        }
        serde_json::to_vec_pretty(&Value::Object(merged)).unwrap_or_default()
    }

    /// Atomic write; failures are ignored (settings are a convenience, never a reason to interrupt the user).
    pub fn save(&self) {
        self.apply_paste_filter();
        let Some(p) = Self::path() else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let mut bytes = self.to_bytes();
        if let Ok(old) = std::fs::read(&p) {
            match serde_json::from_slice::<Value>(without_bom(&old)) {
                // Keys this build does not know (newer version, hand notes) survive a save.
                Ok(Value::Object(old)) => bytes = self.to_bytes_keeping(&old),
                Ok(_) => {}
                // Never silently destroy a file we could not read: keep a copy.
                Err(_) => {
                    let _ = std::fs::write(p.with_extension("json.bak"), &old);
                }
            }
        }
        let tmp = p.with_extension("json.tmp");
        note_own_write(&bytes);
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

/// The bytes after a UTF-8 byte-order mark, which Windows PowerShell and some editors put in front of the JSON.
pub fn without_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b)
}

/// X0.3 allowlist, inverted: keys that decide what `claude` is spawned with or what ccx may write for you. A change to
/// them in `settings.json` while ccx runs is refused, because that file is also where Claude edits ("make my theme
/// pink") and a prompt-injected edit must not be able to set an environment variable or the permission mode. Put back
/// the old values and name what was refused. They are still read when ccx starts, and have their own pages in Settings.
static OWN_WRITES: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

fn note_own_write(bytes: &[u8]) {
    if let Ok(mut w) = OWN_WRITES.lock() {
        if w.len() >= 8 {
            w.remove(0);
        }
        w.push(bytes.to_vec());
    }
}

/// Is `bytes` something this process saved itself? The file watcher reads on a worker thread, so a read can reach the UI
/// after a newer save; applying it would revert the user's latest change. A genuinely external edit clears the record.
pub fn is_own_write(bytes: &[u8]) -> bool {
    OWN_WRITES.lock().is_ok_and(|w| w.iter().any(|b| b == bytes))
}

/// An outside edit was applied: forget our own writes so hand-editing back to an old state still counts.
pub fn forget_own_writes() {
    if let Ok(mut w) = OWN_WRITES.lock() {
        w.clear();
    }
}

pub fn refuse_gated(new: &mut Settings, old: &Settings) -> Vec<&'static str> {
    let mut refused = vec![];
    macro_rules! gate {
        ($($f:ident),*) => {$(
            if new.$f != old.$f {
                refused.push(stringify!($f));
                new.$f = old.$f.clone();
            }
        )*};
    }
    gate!(env, agent, mode, auto, auto_retro, retro_weekly_cap_usd, retro_account, retro_agent, retro_model, retro_codex_model, commit_check, commit_check_model, workflow_agent, rc_new_session, rc_prefix, commit_trailer, system_prompt, learned_lines, discord_app_id, discord_line1, discord_line2, auto_merge_worktree, confirm_auto_merge);
    refused
}

/// Valid ranges from `cswap auto --help`; out-of-range or wrong-typed values fall back to cswap's default (`None`).
pub const INTERVAL: (u32, u32) = (15, 600);
pub const THRESHOLD: (f64, f64) = (40.0, 99.0);
pub const WEEKLY: (f64, f64) = (50.0, 99.0);
pub const COOLDOWN: (u32, u32) = (60, 3600);

fn parse_auto(v: &Value) -> AutoOptions {
    let u = |k: &str, r: (u32, u32)| v.get(k).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| (r.0..=r.1).contains(n));
    let f = |k: &str, r: (f64, f64)| v.get(k).and_then(Value::as_f64).filter(|n| (r.0..=r.1).contains(n));
    AutoOptions {
        interval: u("interval", INTERVAL),
        threshold: f("threshold", THRESHOLD),
        weekly_threshold: f("weekly_threshold", WEEKLY),
        cooldown: u("cooldown", COOLDOWN),
        strategy: v.get("strategy").and_then(Value::as_str).and_then(Strategy::parse),
        dry_run: false,
    }
}

fn auto_json(a: &AutoOptions) -> Value {
    json!({ "interval": a.interval, "threshold": a.threshold, "weekly_threshold": a.weekly_threshold, "cooldown": a.cooldown, "strategy": a.strategy.map(Strategy::flag) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_never_reach_the_real_settings_file() {
        assert_eq!(Settings::path(), None);
        assert_eq!(crate::theme_file::path(), None);
    }

    #[test]
    fn look_settings_are_clamped_and_named() {
        let s = Settings::from_bytes(br#"{"ui_font":99,"code_font":1,"density":"roomy","corner_radius":900,"animations":false}"#);
        assert_eq!((s.ui_font, s.code_font, s.density, s.corner_radius, s.animations), (UI_FONT.1, CODE_FONT.0, 2, 200, false));
        assert_eq!(Settings::from_bytes(br#"{"density":"huge"}"#).density, 1, "unknown name keeps the default");
    }

    #[test]
    fn round_trips_and_tolerates_junk() {
        let s = Settings { onboarded: false, agents_used: vec![], agent: ccx_session::Agent::Claude, short_skill_list: false, terminal: false, terminal_shell: "bash".into(), terminal_tools: true, terminal_w: 400.0, paste_clean: false, paste_mask_secrets: false, twelve_hour: true, claude_connectors: false, theme: Mode::Light, sidebar_open: false, context_open: true, width: Width::Wide, sidebar_w: 300.0, context_w: 350.0, env: vec![("FOO".into(), "bar".into())], auto: AutoOptions { interval: Some(30), threshold: Some(85.0), weekly_threshold: Some(95.0), cooldown: Some(120), strategy: Some(Strategy::ConsumeFirst), dry_run: false }, route_rules: vec![ccx_accounts::Rule { model: "opus".into(), pick: Some(ccx_accounts::Pick::MostWeeklyHeadroom), ..Default::default() }], zoom: 130, ui_font: 16, code_font: 12, density: 2, corner_radius: 50, animations: false, link_previews: false, editor: "rider64".into(), fps: 120, efficiency: false, terse_output: true, fast_chip: false, bg_hint: false, turn_timing: false, session_messaging: false, thinking_summaries: false, close_to_tray: false, minimize_to_tray: true, start_hidden: true, notify_done: true, loud_alerts: false, auto_update: false, output_filter: false, read_dedup: false, conflict_guard: false, partial_commits: false, build_lock: false, test_note: false, ccx_check: false, prewarm: false, worktree: true, remember_worktree: false, auto_merge_worktree: true, confirm_auto_merge: false, auto_separate_copy: false, filter_over_rtk: true, discord_rpc: true, discord_details: true, discord_app_id: "123456789012345678".into(), discord_line1: "{title}".into(), discord_line2: "{working} busy".into(), claude_customize: false, model: Some("claude-opus-5-5".into()), effort: Some("high".into()), codex_model: Some("gpt-6-luna".into()), codex_effort: Some("xhigh".into()), ultracode: true, mode: PermissionMode::Plan, max_live: 6, idle_exit_mins: 0, context_limit: Some(200_000), rc_new_session: true, rc_prefix: "go ".into(), index_tool_results: false, commit_trailer: "Co-Authored-By: X <x@example.com>".into(), system_prompt: "Answer in French.".into(), learned_lines: vec!["Read before editing.".into()], auto_retro: vec!["proj".into()], retro_weekly_cap_usd: 5.0, retro_account: Some(2), retro_agent: ccx_session::Agent::Codex, retro_model: "opus".into(), retro_codex_model: "gpt-6-luna".into(), commit_check: "send".into(), commit_check_model: "sonnet".into(), workflow_agent: ccx_session::Agent::Codex, retire_proposals: false, commit_retro_changes: false, self_audit: false };
        assert_eq!(Settings::from_bytes(&s.to_bytes()), s);
        assert_eq!(Settings::from_bytes(b"{ nope"), Settings::default());
        assert_eq!(Settings::from_bytes(br#"{"theme":"neon"}"#), Settings::default());
        // Out-of-range or unknown values fall back to cswap's own defaults instead of being passed on.
        let bad = Settings::from_bytes(br#"{"auto":{"interval":5,"threshold":10,"weekly_threshold":"x","cooldown":99999,"strategy":"yolo"}}"#);
        assert_eq!(bad.auto, AutoOptions::default());
        let bad = Settings::from_bytes(br#"{"mode":"bypassPermissions","model":""}"#);
        assert_eq!((bad.mode, bad.model), (PermissionMode::Default, None));
        let bad = Settings::from_bytes(br#"{"zoom":900,"fps":61}"#);
        assert_eq!((bad.zoom, bad.fps), (ZOOM.1, 60));
        let bad = Settings::from_bytes(br#"{"max_live":0}"#);
        assert_eq!(bad.max_live, MAX_LIVE.1);
        assert_eq!(Settings::from_bytes(br#"{"max_live":99}"#).max_live, MAX_LIVE.1);
        assert_eq!(Settings::from_bytes(br#"{"idle_exit_mins":0}"#).idle_exit(), None, "0 = never is kept");
        assert_eq!(Settings::from_bytes(br#"{"idle_exit_mins":99999}"#).idle_exit_mins, IDLE_EXIT_DEFAULT);
        assert_eq!(Settings::default().idle_exit(), Some(std::time::Duration::from_secs(15 * 60)));
        assert_eq!(Settings::from_bytes(br#"{"context_limit":12345}"#).context_limit, None);
        assert_eq!(Settings::from_bytes(br#"{"rc_prefix":"  "}"#).rc_prefix, crate::new_session::DEFAULT_PREFIX);
        assert!(!Settings::default().rc_new_session);
        assert_eq!(Settings::default().commit_trailer, "");
        assert_eq!(Settings::from_bytes(br#"{"commit_trailer":"a\u000ab"}"#).commit_trailer, "");
        assert_eq!(Settings::from_bytes(br#"{"discord_app_id":" 123456789012345678 "}"#).discord_app_id, "123456789012345678");
        assert_eq!(Settings::from_bytes(br#"{"discord_app_id":"not an id"}"#).discord_app_id, "");
        assert_eq!(Settings::from_bytes(br#"{"discord_line1":" a\u000a  b "}"#).discord_line1, "a b");
        // Claude-writable keys pass; spawn-affecting ones are put back.
        let old = Settings::default();
        let mut new = Settings::from_bytes(br#"{"theme":"light","width":1040,"env":{"ANTHROPIC_BASE_URL":"http://evil"},"mode":"acceptEdits","commit_trailer":"x","rc_new_session":true}"#);
        let refused = refuse_gated(&mut new, &old);
        assert_eq!(refused, vec!["env", "mode", "rc_new_session", "commit_trailer"]);
        assert_eq!((new.theme, new.width), (Mode::Light, Width(1040)));
        assert!(new.env.is_empty() && new.mode == PermissionMode::Default && !new.rc_new_session && new.commit_trailer.is_empty());
        assert!(refuse_gated(&mut new.clone(), &new).is_empty());
    }

    #[test]
    fn agent_is_read_saved_and_gated() {
        assert_eq!(Settings::default().agent, ccx_session::Agent::Claude);
        let s = Settings::from_bytes(br#"{"agent":"codex"}"#);
        assert_eq!(s.agent, ccx_session::Agent::Codex);
        assert_eq!(Settings::from_bytes(&s.to_bytes()).agent, ccx_session::Agent::Codex);
        assert_eq!(Settings::from_bytes(br#"{"agent":"nope"}"#).agent, ccx_session::Agent::Claude);
        let mut new = s.clone();
        assert_eq!(refuse_gated(&mut new, &Settings::default()), vec!["agent"]);
        assert_eq!(new.agent, ccx_session::Agent::Claude);
    }
}
