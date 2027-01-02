//! Settings pages beyond Appearance, Accounts and Window: Usage, Notifications, Privacy, Plugins (read-only), Code and
//! About. Each returns rows of (label, description, control) for `settings_modal`.

use super::*;
use std::path::Path;

/// Re-read the Privacy page's disk sizes at most this often (walking `checkpoints\` is not free).
const STORED_TTL: Duration = Duration::from_secs(10);
/// Stop counting a folder after this many entries (the size then shows as "at least").
const WALK_CAP: usize = 20_000;

/// One thing ccx keeps on disk, for Settings > Privacy.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct StoredItem {
    pub label: &'static str,
    /// `None` when it does not exist yet.
    pub bytes: Option<u64>,
    /// The folder walk stopped at [`WALK_CAP`] entries.
    pub partial: bool,
}

/// `CCX_MAX_LIVE`, when set to a positive number, overrides Settings > Code.
pub(super) fn max_live_env() -> Option<usize> {
    std::env::var("CCX_MAX_LIVE").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0)
}

/// `%APPDATA%\ccx`.
fn data_dir() -> Option<PathBuf> {
    crate::settings::Settings::path().and_then(|p| p.parent().map(Path::to_path_buf))
}

/// Total size of a file or folder, and whether the walk hit [`WALK_CAP`].
fn size_of(p: &Path) -> Option<(u64, bool)> {
    let meta = std::fs::symlink_metadata(p).ok()?;
    if !meta.is_dir() {
        return Some((meta.len(), false));
    }
    let (mut total, mut seen, mut stack) = (0u64, 0usize, vec![p.to_path_buf()]);
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > WALK_CAP {
                return Some((total, true));
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    Some((total, false))
}

pub(super) fn fmt_bytes(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{:.0} KB", n as f64 / 1024.0),
        n => format!("{n} B"),
    }
}

/// Everything under `%APPDATA%\ccx` that ccx writes, with its size.
fn stored_items(dir: &Path, logs: Option<PathBuf>) -> Vec<StoredItem> {
    let mut items: Vec<(&'static str, PathBuf)> = vec![
        ("Settings", dir.join("settings.json")),
        ("Folders, names, pins", dir.join("state.json")),
        ("Unsent drafts and queues", dir.join("drafts.json")),
        ("File checkpoints (rewind)", dir.join("checkpoints")),
        ("Improvements inbox", dir.join("improvements.json")),
        ("Tasks for ccx", dir.join("ccx_tasks.json")),
        ("Dismissed tips", dir.join("dismissed-tips.json")),
        ("Update checks", dir.join("updates.json")),
        ("Files from No folder chats", dir.join("chat")),
    ];
    items.push(("Logs", logs.unwrap_or_else(|| dir.join("logs"))));
    items
        .into_iter()
        .map(|(label, path)| {
            let s = size_of(&path);
            StoredItem { label, bytes: s.map(|s| s.0), partial: s.is_some_and(|s| s.1) }
        })
        .collect()
}

/// Log files other than the one being written (`ccx.log`), for "Clear old logs".
fn old_logs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.file_name().is_some_and(|n| n != "ccx.log")).collect()).unwrap_or_default()
}

/// A short list of names for a read-only row: the first few, then "+N more".
fn name_list(names: &[String], show: usize) -> String {
    let mut s = names.iter().take(show).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > show {
        s.push_str(&format!(", +{} more", names.len() - show));
    }
    s
}

/// Settings > Help, in the order people meet them. The full list with notes is in `docs/settings.md`.
const SHORTCUTS: &[(&[&str], &str)] = &[
    (&["Ctrl+N"], "New session"),
    (&["Ctrl+K"], "Jump to a session"),
    (&["Ctrl+Tab", "Ctrl+Shift+Tab"], "Next / previous session"),
    (&["Ctrl+J"], "Next session that needs you"),
    (&["Ctrl+W"], "Close this session"),
    (&["Ctrl+Shift+F"], "Search every session"),
    (&["Ctrl+L"], "Focus the message box"),
    (&["Shift+Tab"], "Next permission mode"),
    (&["Esc"], "Stop the turn, or close what is open"),
    (&["Ctrl+Shift+P"], "Saved prompts and commands"),
    (&["Ctrl+Shift+D"], "Dictate"),
    (&["Ctrl+B"], "Sidebar"),
    (&["Ctrl+Shift+B"], "Context panel"),
    (&["Ctrl+`"], "Terminal"),
    (&["Ctrl+Shift+U"], "Token usage"),
    (&["Ctrl+,"], "Settings"),
    (&["Ctrl+Shift+L"], "Dark / light"),
    (&["Ctrl+=", "Ctrl+-", "Ctrl+0"], "Zoom in, out, reset"),
    (&["Ctrl+Shift+R"], "Rebuild and relaunch"),
    (&["Ctrl+Q"], "Quit"),
];

impl ChatView {
    pub(super) fn set_max_live(&mut self, n: u32, cx: &mut Context<Self>) {
        let n = n.clamp(crate::settings::MAX_LIVE.0, crate::settings::MAX_LIVE.2);
        self.settings.max_live = n;
        if max_live_env().is_none() {
            self.max_live = n as usize;
        }
        self.settings.save();
        cx.notify();
    }

    /// Sizes of what ccx stores and the old log files, read on a worker thread: the first frame shows "…" rows, the
    /// next shows the numbers (walking `checkpoints\` can take long on a big folder or a slow disk).
    fn stored(&self) -> (Vec<StoredItem>, Vec<PathBuf>) {
        let w = self.waker.clone();
        self.privacy_files
            .get(&(), STORED_TTL, move || w.wake(), || {
                let items = data_dir().map(|d| stored_items(&d, ccx_log::default_dir())).unwrap_or_default();
                let old = ccx_log::default_dir().as_deref().map(old_logs).unwrap_or_default();
                (items, old)
            })
            .unwrap_or_default()
    }

    /// Text block for a control column: wraps inside a fixed width so long values do not push the label away.
    pub(super) fn info(lines: Vec<String>) -> AnyElement {
        // Short values hug the right edge like the other controls. Values long enough to wrap read left-aligned as one
        // block: right-aligned wrapped text has a ragged left edge that is hard to read.
        let wraps = lines.iter().any(|l| l.chars().count() > 44);
        // Short values size to their text so the description keeps the room; long ones get a fixed column to wrap in.
        let col = div().flex().flex_col().gap_0p5();
        let col = if wraps { col.w(px(300.)).items_start() } else { col.max_w(px(300.)).items_end() };
        col.children(lines.into_iter().map(|l| {
            let line = div().max_w_full().text_xs().child(l);
            if wraps { line } else { line.text_right() }
        }))
        .into_any_element()
    }

    pub(super) fn reveal(p: &std::path::Path) {
        if let Err(e) = ccx_tray::files::reveal(p) {
            ccx_log::warn!("could not open Explorer: {e}");
        }
    }

    /// Settings > Usage.
    pub(super) fn usage_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let _ = cx;
        let ctx = match self.context_fraction() {
            Some(f) => format!("{:.0}%  ·  {} of {} tokens", f * 100.0, human(self.transcript.context_tokens), human(self.context_window())),
            None => "No turn yet in this session".into(),
        };
        let last = self.transcript.last_result.as_ref().map_or_else(
            || vec!["No turn yet in this session".into()],
            |r| vec![format!("${:.3}  ·  {:.1} s  ·  {} API calls", r.total_cost_usd, r.duration_ms as f64 / 1000.0, r.num_turns), format!("{} in  ·  {} out tokens", human(r.input_tokens), human(r.output_tokens))],
        );
        let live = self.live_rows().len();
        let history_ctl = ui::button("set-usage-history", "Open token history", ui::Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| {
            t.settings_open = false;
            t.toggle_usage(cx);
        }));
        let tool_results_ctl = ui::toggle("set-index-results", self.settings.index_tool_results).on_click(cx.listener(|t, _, _, cx| {
            t.settings.index_tool_results = !t.settings.index_tool_results;
            t.settings.save();
            t.idx.include_tool_results = t.settings.index_tool_results;
            t.index_rebuild(cx);
            cx.notify();
        }));
        let index_status = match (&self.idx.last, self.idx.running, self.idx.messages) {
            (_, true, _) if self.idx.paused => "Pausing after this file…".to_owned(),
            (_, true, _) => "Indexing… (the first build can take a minute or two; searching works on what is done)".to_owned(),
            (_, false, n) if self.idx.paused => format!("Paused{}", n.map_or(String::new(), |n| format!("  ·  {n} messages so far"))),
            (Some(Err(e)), _, _) => format!("Error: {e}"),
            (_, _, Some(n)) => format!("{} messages{}", n, self.idx.db_bytes.map_or(String::new(), |b| format!("  ·  {:.0} MB", b as f64 / 1e6))),
            _ => "Not built yet".into(),
        };
        let rebuild_ctl = div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(Self::info(vec![index_status]))
            .child(
                div()
                    .flex()
                    .gap_1p5()
                    .children((self.idx.running && !self.idx.paused).then(|| ui::button("set-index-pause", "Pause", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.index_pause(cx)))))
                    .children(self.idx.paused.then(|| ui::button("set-index-resume", "Resume", ui::Kind::Secondary).text_xs().on_click(cx.listener(|t, _, _, cx| t.index_resume(cx)))))
                    .child(ui::button("set-index-rebuild", "Rebuild", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.index_rebuild(cx)))),
            );
        vec![
            ("Token history", "Tokens per day, by model, environment and session, and your heaviest API messages. Ctrl+Shift+U.", history_ctl.into_any_element()),
            ("Search index", "One local file (index.db in the data folder) that powers Ctrl+Shift+F search and the token history. Derived from the CLI's history, safe to delete, never uploaded.", rebuild_ctl.into_any_element()),
            ("Index tool results", "Include what tools returned (cut to 4 KB each) in search. Turning this off rebuilds the index.", tool_results_ctl.into_any_element()),
            ("Plan limits", "The active account's plan usage windows (such as 5h and 7d, or 30d), updated live from any running session.", div().w(px(300.)).child(self.plan_usage()).into_any_element()),
            ("Context window", "How full the current session's context is. {product} compacts it near the limit.", Self::info(vec![ctx])),
            ("Last turn", "Cost as the CLI reports it (an API-price estimate; plan usage is not billed per turn), time, and tokens.", Self::info(last)),
            ("Messages sent", "User messages sent in the current session from this window.", Self::info(vec![self.turns.to_string()])),
            ("Live sessions", "Running {cli} processes, against the limit in Settings > Code.", Self::info(vec![format!("{live} of {}", self.max_live)])),
        ]
    }

    /// Settings > Notifications.
    pub(super) fn notification_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let has_tray = self.shell.tray.is_some();
        let test = ui::button("set-notify-test", "Send a test", ui::Kind::Secondary)
            .text_xs()
            .when(!has_tray, |b| b.opacity(0.5).cursor_default())
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.test_notification() {
                    this.toast(Notice::Info("No tray icon in this run, so notifications are off.".into()));
                }
                cx.notify();
            }));
        vec![
            ("Notify when {agent} finishes", "A notification when a turn ends while you are elsewhere (window hidden or in the background).", self.notify_done_control(cx)),
            ("Permission requests", "Always notify when a session waits for your OK, so a background turn never stalls unseen.", Self::info(vec!["Always on".into()])),
            ("Louder alerts", "While a session waits for you, flash the taskbar button until you return and put a dot on the tray icon.", self.loud_alerts_control(cx)),
            ("Updates", "A notification when {cli}, cswap, rtk or ccx was updated in the background (Settings > About).", Self::info(vec![if self.settings.auto_update { "On with auto-update" } else { "Auto-update is off" }.into()])),
            ("Test", "Shows a notification from the tray icon. Windows Focus Assist can hide them.", test.into_any_element()),
        ]
    }

    /// Settings > Privacy.
    pub(super) fn privacy_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let (items, old) = self.stored();
        let total: u64 = items.iter().filter_map(|i| i.bytes).sum();
        let list = div()
            .w(px(300.))
            .flex()
            .flex_col()
            .gap_0p5()
            .text_xs()
            .children(items.iter().map(|i| {
                let size = match i.bytes {
                    None => "none".to_owned(),
                    Some(b) if i.partial => format!("≥ {}", fmt_bytes(b)),
                    Some(b) => fmt_bytes(b),
                };
                div().flex().justify_between().gap_2().child(div().text_color(theme::dim()).child(i.label)).child(div().font_family(ui::MONO).child(size))
            }))
            .child(div().flex().justify_between().gap_2().pt_1().font_weight(FontWeight::SEMIBOLD).child("Total").child(div().font_family(ui::MONO).child(fmt_bytes(total))));
        let open = ui::button("set-priv-open", "Open folder", ui::Kind::Secondary).text_xs().on_click(cx.listener(|_, _, _, _| {
            if let Some(p) = crate::settings::Settings::path() {
                Self::reveal(&p);
            }
        }));
        let logs = ccx_log::default_dir();
        let n = old.len();
        let clear = ui::button("set-priv-logs", if n == 0 { "No old logs".to_owned() } else { format!("Move {n} to Recycle Bin") }, ui::Kind::Secondary)
            .text_xs()
            .when(n == 0, |b| b.opacity(0.5).cursor_default())
            .on_click(cx.listener(move |this, _, _, cx| {
                let old = logs.as_deref().map(old_logs).unwrap_or_default();
                if old.is_empty() {
                    return;
                }
                let paths: Vec<&Path> = old.iter().map(PathBuf::as_path).collect();
                match ccx_tray::files::recycle(&paths) {
                    Ok(()) => ccx_log::info!("recycled {} old log files", paths.len()),
                    Err(e) => this.toast(Notice::Error(format!("Could not move the old logs: {e}"))),
                }
                this.privacy_files.forget();
                cx.notify();
            }));
        let telemetry = match self.transcript.init.as_ref() {
            None => vec!["Start a session to see".into()],
            Some(i) => {
                let on_off = |v: Option<bool>| v.map_or("not reported", |off| if off { "off" } else { "on" });
                vec![format!("Analytics: {}", on_off(i.analytics_disabled)), format!("Product feedback: {}", on_off(i.product_feedback_disabled))]
            }
        };
        let previews = ui::toggle("set-link-previews", self.settings.link_previews).on_click(cx.listener(|t, _, _, cx| {
            t.settings.link_previews = !t.settings.link_previews;
            t.settings.save();
            cx.notify();
        }));
        vec![
            ("Stored by ccx", "Everything ccx writes, all under %APPDATA%\\ccx on this computer. Nothing in it is sent anywhere by ccx.", list.into_any_element()),
            ("Data folder", "Opens %APPDATA%\\ccx in Explorer.", open.into_any_element()),
            ("Old logs", "Rotated log files. The current ccx.log stays. They go to the Recycle Bin, so they can be restored.", clear.into_any_element()),
            ("Credentials", "ccx never stores credentials and never opens ~/.claude.json. Account switching goes through cswap.", Self::info(vec!["None stored".into()])),
            ("{product} telemetry", "As the current session reports it. {product} decides this, not ccx: change it in {product}'s own settings.", Self::info(telemetry)),
            ("Link previews", "Resting the pointer on a link in a reply requests that page from this PC to show its title, description and picture. The site sees the request, including anything in the address. No cookies are sent, and local network addresses are never requested.", previews.into_any_element()),
        ]
    }

    /// Settings > Plugins: what the current session loaded (from `system/init`), and its MCP servers, which can be
    /// disconnected here.
    pub(super) fn plugin_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let mcp = ("MCP servers", "Disconnect the ones you do not use, so their tools and instructions stay out of the context. ccx remembers what you disconnect for this session and turns it off again when the session is resumed or restarted. Claude Code also saves the choice for the folder, and other running sessions keep theirs until restarted. Add or remove servers under Extensions.", self.mcp_server_list(cx).into_any_element());
        let Some(i) = self.transcript.init.as_ref() else {
            return vec![("Nothing loaded yet", "Plugins and skills show here once the current session has started. Send a message first.", Self::info(vec![])), mcp];
        };
        let none = || "None".to_owned();
        let plugins: Vec<String> = i.plugins.iter().map(|p| p.name.clone()).collect();
        let mcp_tools = i.tools.iter().filter(|t| t.starts_with("mcp__")).count();
        vec![
            ("Plugins", "{product} plugins in this session. Manage them with `{cli} plugin` in a terminal.", Self::info(vec![if plugins.is_empty() { none() } else { name_list(&plugins, 8) }])),
            mcp,
            ("Skills", "From ~/.claude/skills, the project's .claude/skills, and plugins.", Self::info(vec![format!("{} loaded", i.skills.len()), name_list(&i.skills, 6)])),
            ("Agents", "Subagent types {agent} can start.", Self::info(vec![if i.agents.is_empty() { none() } else { name_list(&i.agents, 8) }])),
            ("Tools", "Tools offered to the model, built-in and from MCP servers.", Self::info(vec![format!("{} tools, {mcp_tools} from MCP", i.tools.len())])),
            ("Slash commands", "Type / in the composer to use them.", Self::info(vec![format!("{} available", i.slash_commands.len())])),
            ("Output style", "Set in {product}'s settings (`outputStyle`).", Self::info(vec![if i.output_style.is_empty() { "default".into() } else { i.output_style.clone() }])),
        ]
    }

    /// One line per MCP server with its status and a Disconnect or Connect button; Refresh when none are known yet.
    fn mcp_server_list(&self, cx: &mut Context<Self>) -> Div {
        let servers = self.transcript.mcp_servers();
        let list = div().w(px(300.)).flex().flex_col().items_end().gap_1().text_xs();
        if servers.is_empty() {
            return list.child(ui::button("mcp-refresh", "Load servers", Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.load_mcp_servers(cx))));
        }
        let cost = crate::tips::cache_change_cost(crate::tips::CacheChange::McpServers, self.transcript.context_tokens, self.idle_for());
        let list = list.children(cost.map(|c| div().w_full().text_color(theme::warn()).child(c)));
        list.children(servers.iter().enumerate().map(|(ix, m)| {
            let color = match m.status.as_str() {
                "connected" => theme::ok(),
                "failed" | "error" => theme::danger(),
                _ => theme::dim(),
            };
            let enable = m.status == "disabled";
            let name = m.name.clone();
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .max_w_full()
                .child(div().min_w_0().truncate().child(ui::ellipsis(m.name.clone())))
                .child(div().flex_none().text_color(color).child(if m.status.is_empty() { "?".to_owned() } else { m.status.clone() }))
                .child(ui::button(("mcp-toggle", ix), if enable { "Connect" } else { "Disconnect" }, Kind::Ghost).flex_none().text_xs().on_click(cx.listener(move |t, _, _, cx| t.set_mcp_server(&name, enable, cx))))
        }))
    }

    /// Ask the session's process for its MCP servers, starting an idle one (no prompt, so no tokens) if needed.
    pub(super) fn load_mcp_servers(&mut self, cx: &mut Context<Self>) {
        if self.ensure_session() {
            if let Some(s) = &self.session {
                let _ = s.request_mcp_status();
            }
        }
        cx.notify();
    }

    pub(super) fn set_mcp_server(&mut self, server: &str, enabled: bool, cx: &mut Context<Self>) {
        if self.ensure_session() {
            match self.session.as_ref().map(|s| s.set_mcp_server(server, enabled)) {
                Some(Err(e)) => self.transcript.push_notice(Notice::Error(format!("Could not change the MCP server: {e}"))),
                Some(Ok(())) => self.note_mcp_toggle(server, enabled),
                None => {}
            }
        }
        cx.notify();
    }

    /// Settings > Code: how new sessions start.
    pub(super) fn code_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let switch = |id: &'static str, on: bool, set: fn(&mut crate::settings::Settings), cx: &mut Context<Self>| {
            ui::toggle(id, on)
                .on_click(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                    set(&mut t.settings);
                    t.settings.save();
                    cx.notify();
                }))
                .into_any_element()
        };
        let skills = switch("set-short-skills", self.settings.short_skill_list, |s| s.short_skill_list = !s.short_skill_list, cx);
        let paste_clean = switch("set-paste-clean", self.settings.paste_clean, |s| s.paste_clean = !s.paste_clean, cx);
        let terminal = switch("set-terminal", self.settings.terminal, |s| s.terminal = !s.terminal, cx);
        let git_bash = switch("set-terminal-bash", self.settings.terminal_shell == "bash", |s| s.terminal_shell = if s.terminal_shell == "bash" { "powershell".into() } else { "bash".into() }, cx);
        let terminal_tools = switch("set-terminal-tools", self.settings.terminal_tools, |s| s.terminal_tools = !s.terminal_tools, cx);
        let paste_mask = switch("set-paste-mask", self.settings.paste_mask_secrets, |s| s.paste_mask_secrets = !s.paste_mask_secrets, cx);
        let connectors = switch("set-connectors", self.settings.claude_connectors, |s| s.claude_connectors = !s.claude_connectors, cx);
        let eff = switch("set-eff", self.settings.efficiency, |s| s.efficiency = !s.efficiency, cx);
        let terse = switch("set-terse", self.settings.terse_output, |s| s.terse_output = !s.terse_output, cx);
        let fastchip = switch("set-fastchip", self.settings.fast_chip, |s| s.fast_chip = !s.fast_chip, cx);
        let bghint = switch("set-bghint", self.settings.bg_hint, |s| s.bg_hint = !s.bg_hint, cx);
        let timing = switch("set-timing", self.settings.turn_timing, |s| s.turn_timing = !s.turn_timing, cx);
        let messaging = switch("set-messaging", self.settings.session_messaging, |s| s.session_messaging = !s.session_messaging, cx);
        let remember_copy = switch("set-remember-worktree", self.settings.remember_worktree, |s| s.remember_worktree = !s.remember_worktree, cx);
        let auto_copy = switch("set-auto-copy", self.settings.auto_separate_copy, |s| s.auto_separate_copy = !s.auto_separate_copy, cx);
        let auto_merge = switch("set-auto-merge", self.settings.auto_merge_worktree, |s| s.auto_merge_worktree = !s.auto_merge_worktree, cx);
        let confirm_merge = switch("set-confirm-merge", self.settings.confirm_auto_merge, |s| s.confirm_auto_merge = !s.confirm_auto_merge, cx);
        let think = switch("set-think", self.settings.thinking_summaries, |s| s.thinking_summaries = !s.thinking_summaries, cx);
        let guard = switch("set-guard", self.settings.conflict_guard, |s| s.conflict_guard = !s.conflict_guard, cx);
        let partial = switch("set-partial-commits", self.settings.partial_commits, |s| s.partial_commits = !s.partial_commits, cx);
        let lock = switch("set-build-lock", self.settings.build_lock, |s| s.build_lock = !s.build_lock, cx);
        let test_note = switch("set-test-note", self.settings.test_note, |s| s.test_note = !s.test_note, cx);
        let checks = switch("set-ccx-check", self.settings.ccx_check, |s| s.ccx_check = !s.ccx_check, cx);
        let checks = div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(checks)
            .child(ui::button("set-ccx-check-rule", "Copy rule", ui::Kind::Ghost).text_xs().on_click(cx.listener(|_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(crate::check_cmd::RULE.to_owned())))));
        let check_opts = ["set-commit-check-off", "set-commit-check-show", "set-commit-check-send"].into_iter().zip(["Off", "Show", "Send back"]).zip(crate::settings::COMMIT_CHECKS).map(|((id, label), v)| (id, label, self.settings.commit_check == v)).collect();
        let commit_check = ui::segmented(check_opts, false, |i| {
            let v = crate::settings::COMMIT_CHECKS[i];
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                t.settings.commit_check = v.into();
                t.settings.save();
                cx.notify();
            }))
        });
        let out_filter = switch("set-output-filter", self.settings.output_filter, |s| s.output_filter = !s.output_filter, cx);
        let filter_rtk = switch("set-filter-over-rtk", self.settings.filter_over_rtk, |s| s.filter_over_rtk = !s.filter_over_rtk, cx);
        let dedup = switch("set-read-dedup", self.settings.read_dedup, |s| s.read_dedup = !s.read_dedup, cx);
        let ahead = switch("set-prewarm", self.settings.prewarm, |s| s.prewarm = !s.prewarm, cx);
        let s = &self.settings;
        let fixed = max_live_env();
        let cap = s.max_live;
        let (lo, hi) = (crate::settings::MAX_LIVE.0, crate::settings::MAX_LIVE.2);
        let stepper = match fixed {
            Some(n) => Self::info(vec![format!("{n}, set by CCX_MAX_LIVE")]),
            None => ui::stepper("set-live", cap.to_string(), (cap > lo, cap < hi), |up| {
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_max_live(if up { cap + 1 } else { cap.saturating_sub(1) }, cx)))
            })
            .into_any_element(),
        };
        // Marks the value in effect, which `--idle-exit` may have set to something outside the choices.
        const IDLE_IDS: [&str; 6] = ["set-idle-0", "set-idle-5", "set-idle-10", "set-idle-15", "set-idle-30", "set-idle-60"];
        const IDLE_LABELS: [&str; 6] = ["Never", "5 min", "10 min", "15 min", "30 min", "1 h"];
        let idle_opts = crate::settings::IDLE_EXIT.iter().enumerate().map(|(i, m)| (IDLE_IDS[i], IDLE_LABELS[i], self.idle_exit == (*m > 0).then(|| Duration::from_secs(u64::from(*m) * 60)))).collect();
        let idle_ctl = ui::segmented(idle_opts, false, |i| {
            let m = crate::settings::IDLE_EXIT[i];
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_idle_exit(m, cx)))
        });
        const LIMIT_IDS: [&str; 4] = ["set-ctxlim-100", "set-ctxlim-200", "set-ctxlim-400", "set-ctxlim-600"];
        const LIMIT_LABELS: [&str; 4] = ["100K", "200K", "400K", "600K"];
        let mut limit_opts: Vec<(&'static str, &'static str, bool)> = vec![("set-ctxlim-off", "Model", s.context_limit.is_none())];
        limit_opts.extend(crate::settings::CONTEXT_LIMITS.iter().enumerate().map(|(i, n)| (LIMIT_IDS[i], LIMIT_LABELS[i], s.context_limit == Some(*n))));
        let limit_ctl = ui::segmented(limit_opts, false, |i| {
            let v = i.checked_sub(1).map(|j| crate::settings::CONTEXT_LIMITS[j]);
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                t.settings.context_limit = v;
                t.settings.save();
                cx.notify();
            }))
        });
        let env_keys: Vec<String> = s.env.iter().map(|(k, _)| k.clone()).collect();
        let env = div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(Self::info(vec![if env_keys.is_empty() { "None".into() } else { name_list(&env_keys, 6) }]))
            .child(ui::button("set-code-env", "Show settings.json", ui::Kind::Ghost).text_xs().on_click(cx.listener(|_, _, _, _| {
                if let Some(p) = crate::settings::Settings::path() {
                    Self::reveal(&p);
                }
            })));
        let sys_box = div().w(px(360.)).flex().flex_col().items_end().gap_1().child(ui::field().child(self.system_prompt_input.clone())).child(div().text_xs().text_color(theme::dim()).child(format!("{} / {} characters", self.system_prompt_input.read(cx).text().trim().chars().count(), crate::settings::SYSTEM_PROMPT_MAX)));
        let agent_opts = ccx_session::Agent::ALL.iter().map(|a| (if *a == ccx_session::Agent::Claude { "set-agent-claude" } else { "set-agent-codex" }, if *a == ccx_session::Agent::Claude { "Claude" } else { "ChatGPT" }, s.agent == *a)).collect();
        let agent_ctl = ui::segmented(agent_opts, false, |i| {
            let a = ccx_session::Agent::ALL[i];
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_agent(a, cx)))
        });
        let mut rows = self.session_default_rows(cx);
        rows.push(("Coding agent", "Which agent new sessions use: Claude (Claude Code) or ChatGPT (Codex, signed in with your ChatGPT account). A session keeps its agent once it has started. Hooks, accounts, rewind and Remote Control are Claude only for now.", agent_ctl.into_any_element()));
        rows.extend([
            ("Live session limit", "Most {cli} processes at once (1-8). Starting another stops the least recently used idle one.", stepper),
            ("Stop idle sessions after", "A {cli} process with nothing running is stopped after this long to free memory; its history stays and the next message resumes it. Never with Remote Control on. Within an hour the prompt cache is usually still warm.", idle_ctl.into_any_element()),
            ("Start {agent} ahead", "Starts {cli} before your first message, so the first reply comes sooner: when a new session opens, and for a separate copy or a reopened session (Claude) when you begin to write. Spends no tokens until you send. A copy you leave without sending is removed again. Off: it starts when you send.", ahead),
            ("Context window limit", "Caps the context window {product} works with (it compacts near the cap) and the meter. New sessions; Model = the model's own window.", limit_ctl.into_any_element()),
            ("Remember separate copy", "New sessions in a git project start with your last \"Work on a separate copy\" choice. Off: each one starts without it.", remember_copy),
            ("Separate copy for a busy folder", "A new session starts on a separate copy while another session is working in the same folder. You can switch it back off before the first message.", auto_copy),
            ("Merge separate copies", "When {agent} finishes a turn on a separate copy with everything committed, ccx merges it into the branch your main folder is on, before you have reviewed it. On a conflict nothing is merged and {agent} is asked to resolve it.", auto_merge),
            ("Ask before merging", "Before merging a separate copy, ccx asks first (Merge or Not now). Off: it merges without asking. Only matters while \"Merge separate copies\" is on.", confirm_merge),
            ("Short skill list", "Lists a few bundled skills by name only, so every request is about 2,600 tokens smaller. {agent} can still use them. Skills you wrote or configured are not touched. New sessions.", skills),
            ("Mask secrets in pastes", "Replaces API keys, tokens, private keys and NAME_SECRET=value lines in text you paste with [masked: kind] before it can be sent. You are told when it happens; Ctrl+Z undoes it and Ctrl+Shift+V pastes the original.", paste_mask),
            ("Side terminal", "A shell beside the chat (Ctrl+`), one per session, started in the session's folder. Shell code blocks in replies get a Run button: it runs the block there and sends {agent} the command, exit code and filtered output. Nothing runs or is sent without a click.", terminal),
            ("{agent} may use the terminal", "Gives {agent} two tools, terminal_read and terminal_write, for this session's side terminal. It still asks before each use, with the exact command or keys. They add a few hundred tokens of tool definitions to every request, so they are off until you want them. Needs the side terminal and a shell already open in the session. New sessions.", terminal_tools),
            ("Terminal uses Git Bash", "Off: Windows PowerShell. On: Git for Windows' bash. Applies to shells started from now on.", git_bash),
            ("Clean terminal pastes", "Removes colour codes and progress-bar redraws from pasted terminal output, so they are not sent as tokens. Ctrl+Shift+V pastes the original.", paste_clean),
            ("claude.ai connectors", "Loads the connectors from your claude.ai account (Docs, Gmail and the like). Off: sessions cannot use them, and each request is about 2,000 tokens smaller or more. New sessions.", connectors),
            ("Efficiency guidance", "A short guide in {agent}'s system prompt: trust output over misleading exit codes, fetch cut-off output, get line ranges right. New sessions.", eff),
            ("Custom system prompt", "Your own instructions, added to the end of {agent}'s system prompt. Saved as you type; Enter adds a line. Costs tokens on every request (cached), so keep it short. New sessions.", sys_box.into_any_element()),
            ("Terse replies", "Asks {agent} to skip restating the request, recapping diffs and adding closing summaries, and to lead analysis answers with the conclusion. Code and thoroughness are never shortened. Applies to new sessions.", terse),
            ("Fast mode chip", "A Fast chip in the composer: switch {product}'s fast mode on or off for this session and see the measured output speed next to it.", fastchip),
            ("Background button", "Shows Run in background when you expand a command that has run for 20 seconds, so {agent} carries on while it finishes. {agent} is told where the output file is.", bghint),
            ("Turn timing", "Records where each turn's time went (model, tools, waiting for you) in turns.jsonl on this PC: numbers and tool names only. Run ccx speed-report to read it.", timing),
            ("Messages between sessions", "Show what other {agent} sessions on this PC send, name each session after its title, and ask you about held messages. Off: sessions refuse messages. Only a running session can receive one. New sessions.", messaging),
            ("Conflict guard", "Before {agent} edits a file another session has uncommitted changes in, it is told who and how to message them. A git add or commit that would take only another session's files is refused once (the same command again goes through). Spends no tokens unless it fires. New sessions.", guard),
            ("Partial commits", "When {agent} commits only its own changes (ccx commit-mine), files it cannot separate from another session's are left out and listed, and the rest is committed. Off: one such file stops the whole commit. Takes effect at once.", partial),
            ("One build at a time", "A build or test (cargo, gradlew, dotnet, npm, ...) waits while another session's runs in the same checkout, up to 10 minutes, and {agent} is told how long it waited. New sessions.", lock),
            ("Check failed tests again", "After a failed cargo test run, ccx runs the failed tests again, each alone (up to 15, 3 minutes), and tells {agent} which are flaky and which are real. Ignored tests are never run again. Claude sessions; new sessions.", test_note),
            ("ccx check", "A command that tests what your uncommitted files can affect and prints only real failures (cargo projects). {agent} uses it when the project's CLAUDE.md or AGENTS.md says so: Copy rule gives you the line. Off: it runs every test.", checks.into_any_element()),
            ("Check commits against the request", "After a turn that committed, one short extra run compares what you asked and what the commit messages claim with the diff, and speaks up only if something is missing. Show: a card offers to send it back to {agent}. Send back: it is sent by itself, once. About a tenth of a cent a turn with the default model.", commit_check.into_any_element()),
            ("Output filter", "Runs simple git, cargo and test-runner commands through ccx filter, which trims their output before {agent} reads it. The raw output is kept on disk. New sessions.", out_filter),
            ("Filter even with rtk", "Filter Bash output even when the global rtk hook is installed: ccx's filter then shortens the commands it knows, rtk the others. Off: Bash is left to rtk. New sessions.", filter_rtk),
            ("Read dedup", "Refuses a repeat Read of lines {agent} already has and that have not changed. That is rare (1 Read in 200) and its hook adds about 24 ms to every Read, so it is off by default. New sessions.", dedup),
            ("Thinking summaries", "Show what {agent} thought in the Thought rows (otherwise the API sends no thinking text). New sessions.", think),
            ("Environment variables", "For every session, from \"env\" in settings.json (values not shown). Per-folder variables are in the context panel.", env.into_any_element()),
        ]);
        if !s.learned_lines.is_empty() {
            let lines = s.learned_lines.iter().enumerate().map(|(i, line)| {
                let gone = line.clone();
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(div().min_w_0().flex_1().line_clamp(3).text_xs().child(line.clone()))
                    .child(div().flex_none().child(ui::button(("set-learned-remove", i), "Remove", ui::Kind::Ghost).text_xs().on_click(cx.listener(move |t: &mut Self, _, _, cx| {
                        t.settings.learned_lines.retain(|l| *l != gone);
                        t.settings.save();
                        cx.notify();
                    }))))
            });
            rows.push(("Lines for every project", "What several of your projects learnt, taken in the Self-improvement view and added to {agent}'s system prompt in every folder. Costs tokens on every request (cached). New sessions.", div().w(px(360.)).flex().flex_col().gap_2().children(lines).into_any_element()));
        }
        rows
    }

    /// Settings > About.
    pub(super) fn about_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let claude = self.transcript.init.as_ref().map(|i| i.version.clone()).filter(|v| !v.is_empty()).unwrap_or_else(|| "start a session to see".into());
        let path_row = |id: &'static str, p: Option<PathBuf>, cx: &mut Context<Self>| {
            let shown = p.as_ref().map_or("not available".into(), |p| p.display().to_string());
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap_1()
                .child(Self::info(vec![shown]))
                .children(p.map(|p| ui::button(id, "Show in Explorer", ui::Kind::Ghost).text_xs().on_click(cx.listener(move |_, _, _, _| Self::reveal(&p)))))
                .into_any_element()
        };
        let log = ccx_log::default_dir().map(|d| d.join("ccx.log"));
        vec![
            ("ccx", "A native desktop client for coding agents. Every reply comes from {agent}; ccx is only the window around the {cli} CLI (and cswap for Claude accounts).",Self::info(vec![format!("Version {}{}", env!("CARGO_PKG_VERSION"), if cfg!(debug_assertions) { " (debug build)" } else { "" })])),
            (
                "Source code",
                "ccx is open source. Issues and pull requests are welcome.",
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_1()
                    .child(Self::info(vec!["github.com/R-unic/ccx".into()]))
                    .child(ui::button("set-about-source", "Open on GitHub", ui::Kind::Ghost).text_xs().on_click(|_, _, cx| cx.open_url("https://github.com/R-unic/ccx")))
                    .into_any_element(),
            ),
            ("{product}", "The CLI version the current session runs.", Self::info(vec![claude])),
            ("Keep {cli}, cswap, rtk and ccx updated", "Runs `{cli} update` and `cswap upgrade`, and installs new releases of rtk (if you have it, and no package manager keeps it) and of ccx (installed copies whose source is unedited) from GitHub, in the background every 12 hours. Running sessions keep their version; new ones use the update; ccx needs a restart.", self.updates_control(cx)),
            ("Settings file", "Applied when ccx changes it. Hand edits and {agent}'s edits apply live.", path_row("set-about-settings", crate::settings::Settings::path(), cx)),
            ("Log file", "Raise the detail with --log debug or CCX_LOG=debug.", path_row("set-about-log", log, cx)),
            (
                "Legal notices",
                // Prose reads best as the row's own left-aligned text, not squeezed into the narrow value column.
                "Not affiliated with, endorsed by or sponsored by Anthropic. ccx is an independent, unofficial client for coding agents. Not affiliated with OpenAI either.\n\n\
                 \"Claude\" and \"Claude Code\" are trademarks of Anthropic, PBC; \"ChatGPT\", \"OpenAI\" and \"Codex\" are trademarks of OpenAI; \"Discord\" is a trademark of Discord Inc. Used only to describe compatibility.\n\n\
                 Provided \"as is\" under the MIT license, without warranty of any kind. The authors are not liable for any claim or damages arising from its use.\n\n\
                 You are responsible for following the terms of service and usage policies of Anthropic and any service you use it with, including when switching accounts.\n\n\
                 ccx runs locally and can run commands and edit files through {product} with the permissions you grant. Review what you approve.\n\n\
                 Built on open-source crates that carry their own licenses. These are the same notices as the README; the MIT license text is in the LICENSE file.",
                ui::button("set-about-license", "View license", ui::Kind::Ghost).text_xs().on_click(|_, _, cx| cx.open_url("https://github.com/R-unic/ccx/blob/master/LICENSE")).into_any_element(),
            ),
        ]
    }

    /// Settings > Help: the short version of `docs/settings.md`.
    pub(super) fn help_settings_rows(&self) -> Vec<(&'static str, &'static str, AnyElement)> {
        let l = |v: &[&str]| Self::info(v.iter().map(|s| (*s).to_owned()).collect());
        vec![
            ("Keyboard shortcuts", "Ctrl+Shift+R needs ccx started with --hot.", ui::shortcut_list(SHORTCUTS).into_any_element()),
            ("Composer", "Type / at the start of a message for slash commands, @ to mention a file (gitignore-aware).", l(&["/  commands", "@  files"])),
            ("Editing settings.json", "Hand edits and {agent}'s edits apply live. A file that does not parse is ignored; a bad value falls back to its default. Every key, range and default: docs/settings.md.", l(&["Open it from About > Settings file", "Asking an agent to edit it works too"])),
            ("Settings only in the file", "No switch in this window.", l(&["commit_trailer  line added to commits made from Git, e.g. Co-Authored-By", "rc_prefix  Remote Control new-session prefix", "env  variables for every session's process"])),
            ("Environment variables", "Read at launch.", l(&["CCX_LOG  log filter (debug)", "CCX_MAX_LIVE  live session limit", "CCX_DISCORD_APP_ID  Discord id (optional)", "CCX_NEW_PREFIX  Remote Control prefix", "CCX_CSWAP  path to cswap", "CCX_RAW  unfiltered ccx filter output"])),
            ("Command line", "Run ccx.exe with these. The full list is at the top of crates/ccx-app/src/main.rs.", l(&["--cwd DIR  --model  --mode", "--mock  no tokens, no real account", "--hot  rebuild and relaunch", "--log debug  more detail in the log", "--idle-exit SECS  (overrides Settings > Code, 0 = never)"])),
            ("Theme file", "theme.json in the data folder. Ask {agent}: \"make my theme pink\". Contrast floors always apply and ok / warn / danger cannot be changed.", l(&["Appearance > Theme file", "Appearance > Undo theme change"])),
            ("Documentation", "In the ccx repository: README.md and docs/. docs/settings.md is the settings reference.", l(&["docs/settings.md"])),
        ]
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in `gpui::test`, which would replace `#[test]`.
    use super::{fmt_bytes, name_list, old_logs, stored_items};

    #[test]
    fn sizes_lists_and_logs() {
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(2048), "2 KB");
        assert_eq!(fmt_bytes(3 << 20), "3.0 MB");
        assert_eq!(name_list(&["a".into(), "b".into(), "c".into()], 2), "a, b, +1 more");
        assert_eq!(name_list(&["a".into()], 2), "a");

        let dir = std::env::temp_dir().join(format!("ccx-settings-pages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::create_dir_all(dir.join("checkpoints").join("s1")).unwrap();
        std::fs::write(dir.join("settings.json"), b"{}").unwrap();
        std::fs::write(dir.join("checkpoints").join("s1").join("blob"), [0u8; 100]).unwrap();
        std::fs::write(dir.join("logs").join("ccx.log"), b"now").unwrap();
        std::fs::write(dir.join("logs").join("ccx.log.1"), b"old").unwrap();
        let items = stored_items(&dir, Some(dir.join("logs")));
        let get = |l: &str| items.iter().find(|i| i.label == l).unwrap().bytes;
        assert_eq!(get("Settings"), Some(2));
        assert_eq!(get("File checkpoints (rewind)"), Some(100));
        assert_eq!(get("Logs"), Some(6));
        assert_eq!(get("Unsent drafts and queues"), None);
        // The log being written is never offered for clearing.
        assert_eq!(old_logs(&dir.join("logs")), vec![dir.join("logs").join("ccx.log.1")]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
