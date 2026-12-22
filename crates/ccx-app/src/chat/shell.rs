//! W3/W4 (`docs/design/automation.md`): tray icon, close/minimise to tray, notifications while the window is
//! hidden or in the background, a second launch handed to this one, and the Processes card in the context panel.
//!
//! GPUI only renders a visible, non-minimised window, and the session queues are drained from `render`. So while
//! the window is hidden the wake-up task calls `pump` itself (see `ChatView::new`), and background turns, queues and
//! permission requests keep moving.

use super::*;
use ccx_tray::{window as win, Tray, TrayEvent};
use std::cell::RefCell;
use std::sync::Mutex;

/// One row of the Processes card.
pub(super) struct ProcRow {
    title: String,
    pid: u32,
    count: usize,
    bytes: u64,
}

/// The Processes card's rows for the given (title, pid) session roots: ccx's own row first, then one per root.
fn process_rows(roots: Vec<(String, u32)>) -> Vec<ProcRow> {
    let mut rows: Vec<ProcRow> = roots
        .into_iter()
        .map(|(title, pid)| {
            let (count, bytes) = ccx_proc::tree::tree_usage(pid);
            ProcRow { title, pid, count, bytes }
        })
        .collect();
    // ccx itself: its whole tree minus the session trees listed above (helpers, git, shells, ...).
    let (all_count, all_bytes) = ccx_proc::tree::tree_usage(std::process::id());
    let (s_count, s_bytes) = rows.iter().fold((0, 0u64), |(c, b), r| (c + r.count, b + r.bytes));
    rows.insert(0, ProcRow { title: "ccx".into(), pid: std::process::id(), count: all_count.saturating_sub(s_count), bytes: all_bytes.saturating_sub(s_bytes) });
    rows
}

#[derive(Default)]
pub(super) struct Shell {
    /// The main window, once known (never in tests).
    pub hwnd: Option<isize>,
    pub tray: Option<Tray>,
    /// Sessions that needed a permission / were working at the last check (to notice changes).
    waiting: HashSet<u64>,
    working: HashSet<u64>,
    /// Sessions working or running background tasks: a turn only counts as finished once both are over.
    active: HashSet<u64>,
    /// Session to open when the last balloon is clicked.
    balloon_uid: Option<u64>,
    /// The "still running in the tray" hint was shown.
    hinted: bool,
    /// Processes card: (taken at, rows), refreshed at most every few seconds while the card is unfolded.
    procs: RefCell<Option<(Instant, Vec<ProcRow>)>>,
    /// The refresh thread's result, taken into `procs` by the next frame.
    procs_ready: Arc<Mutex<Option<Vec<ProcRow>>>>,
    /// A refresh thread is running.
    procs_busy: Arc<AtomicBool>,
}

impl ChatView {
    /// Find the window handle, start the tray, and route the close button. Skipped in tests.
    pub(super) fn init_shell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workflows_init(cx);
        if cfg!(test) {
            return;
        }
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let hwnd = match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => return,
        };
        self.shell.hwnd = Some(hwnd);
        win::install_minimize_hook(hwnd);
        win::set_minimize_to_tray(self.settings.minimize_to_tray);

        let (tx, rx) = async_channel::unbounded::<TrayEvent>();
        match Tray::start(1, "ccx", move |e| {
            let _ = tx.try_send(e);
        }) {
            Ok(t) => {
                t.set_badge(self.settings.loud_alerts);
                self.shell.tray = Some(t);
                // Start in the tray: only with an icon to bring the window back.
                if self.settings.start_hidden {
                    win::hide(hwnd);
                }
            }
            Err(e) => ccx_log::warn!("tray icon unavailable: {e}"),
        }
        cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_tray(ev, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| weak.update(cx, |this, cx| this.should_close(cx)).unwrap_or(true));
        // Remove the icon before the process ends (a crash leaves it until the user hovers it; Windows then drops it).
        cx.on_app_quit(|this, cx| {
            this.flush_drafts(cx);
            this.shell.tray = None;
            async {}
        })
        .detach();
    }

    /// Close button: hide to the tray (default) or quit.
    fn should_close(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(hwnd), Some(tray)) = (self.shell.hwnd, self.shell.tray.as_ref()) else { return true };
        if !self.settings.close_to_tray {
            // Closing the window quits: warn first when sessions are busy.
            if !self.confirm_quit && !self.busy_sessions().is_empty() {
                self.request_quit(cx);
                return false;
            }
            return true;
        }
        win::hide(hwnd);
        if !self.shell.hinted {
            self.shell.hinted = true;
            tray.notify("ccx is still running", "Sessions keep working in the background. Quit from the tray icon or with Ctrl+Q. Settings > Window changes this.");
        }
        self.flush_drafts(cx);
        false
    }

    /// Sessions that would lose work if ccx quit now: working, waiting for a permission, or with background tasks.
    pub(super) fn busy_sessions(&self) -> Vec<(String, LiveStatus)> {
        self.live_rows().into_iter().filter(|r| matches!(r.1, LiveStatus::Working | LiveStatus::NeedsPermission | LiveStatus::Background)).map(|r| (r.2, r.1)).collect()
    }

    /// Quit now, or (first time, with busy sessions) bring the window up with the "Quit anyway?" banner.
    /// Asking again while the banner is up quits.
    pub(super) fn request_quit(&mut self, cx: &mut Context<Self>) {
        if self.confirm_quit || self.busy_sessions().is_empty() {
            self.flush_drafts(cx);
            cx.quit();
            return;
        }
        self.confirm_quit = true;
        self.show_window();
        cx.notify();
    }

    /// Banner listing what is still running, with "Quit anyway" and "Keep running".
    pub(super) fn quit_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.confirm_quit {
            return None;
        }
        let busy = self.busy_sessions();
        if busy.is_empty() {
            return None;
        }
        let what = |s: LiveStatus| match s {
            LiveStatus::NeedsPermission => "waiting for permission",
            LiveStatus::Working => "working",
            _ => "background tasks running",
        };
        let mut lines: Vec<String> = busy.iter().take(5).map(|(t, s)| format!("• {t}: {}", what(*s))).collect();
        if busy.len() > 5 {
            lines.push(format!("• and {} more", busy.len() - 5));
        }
        let head = if busy.len() == 1 { "1 session is still running".to_owned() } else { format!("{} sessions are still running", busy.len()) };
        Some(
            div()
                .flex_none()
                .w_full()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .border_1()
                .border_color(theme::warn().opacity(0.6))
                .bg(theme::panel())
                .child(div().flex().items_center().gap_1p5().font_weight(FontWeight::SEMIBOLD).child(ui::glyph("⚠", 14., theme::warn())).child(format!("{head}. Quit ccx anyway?")))
                .child(div().text_color(theme::dim()).child(lines.join("\n")))
                .child(div().text_xs().text_color(theme::dim()).child("Quitting stops their processes and background tasks; unfinished turns are lost."))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(ui::button("quit-anyway", "Quit anyway", ui::Kind::Danger).on_click(cx.listener(|this, _, _, cx| this.request_quit(cx))))
                        .child(ui::button("quit-cancel", "Keep running", ui::Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_quit = false;
                            cx.notify();
                        }))),
                ),
        )
    }

    /// Window not drawn (hidden to the tray or minimised): GPUI will not render, so pump from the wake-up task.
    pub(super) fn shell_hidden(&self) -> bool {
        self.shell.hwnd.is_some_and(|h| !win::is_drawn(h))
    }

    pub(super) fn show_window(&self) {
        if let Some(h) = self.shell.hwnd {
            win::show(h);
        }
    }

    fn on_tray(&mut self, ev: TrayEvent, cx: &mut Context<Self>) {
        ccx_log::info!("tray event {ev:?}");
        match ev {
            TrayEvent::Show => {}
            TrayEvent::NewSession => {
                let cwd = self.cwd.clone();
                self.new_session(cwd, cx);
            }
            TrayEvent::OpenPermission => {
                let first = self.live_rows().into_iter().find(|r| r.1 == LiveStatus::NeedsPermission).map(|r| r.0);
                if let Some(uid) = first {
                    self.switch_to(uid, cx);
                }
            }
            TrayEvent::PauseQueues => {
                self.pause_all_queues();
                cx.notify();
                return;
            }
            TrayEvent::ResumeQueues => {
                self.resume_all_queues(cx);
                return;
            }
            TrayEvent::BalloonClicked => {
                if let Some(uid) = self.shell.balloon_uid.take() {
                    self.switch_to(uid, cx);
                }
            }
            TrayEvent::Quit => {
                self.request_quit(cx);
                return;
            }
            TrayEvent::Forwarded(args) => {
                // A second `ccx.exe --cwd DIR` opens a new session there; plain `ccx.exe` just shows the window.
                let cwd = args.iter().position(|a| a == "--cwd").and_then(|i| args.get(i + 1)).map(PathBuf::from).filter(|p| p.is_dir());
                if let Some(dir) = cwd {
                    let dir = ccx_history::canonical(&dir);
                    if dir != self.cwd || self.turns > 0 {
                        self.new_session(dir, cx);
                    }
                }
            }
        }
        self.show_window();
        cx.notify();
    }

    /// After every pump: tray tooltip and permission count, and balloons for what the user is not looking at.
    pub(super) fn shell_tick(&mut self) {
        // claude / cswap updated in the background: say so once (running sessions keep their version).
        for r in crate::updates::take_updated() {
            ccx_log::info!("notify: {}", r.line());
            if let Some(tray) = &self.shell.tray {
                tray.notify(&r.line(), match r.tool { crate::updates::Tool::Claude => "New sessions use the new version.", crate::updates::Tool::Ccx => "Restart ccx to run it.", _ => "" });
            }
        }
        let rows = self.live_rows();
        let waiting: HashSet<u64> = rows.iter().filter(|r| r.1 == LiveStatus::NeedsPermission).map(|r| r.0).collect();
        let working: HashSet<u64> = rows.iter().filter(|r| r.1 == LiveStatus::Working).map(|r| r.0).collect();
        if let Some(tray) = &self.shell.tray {
            let (active, paused) = self.queue_counts();
            tray.set_activity(rows.iter().filter(|r| r.1 == LiveStatus::Working).count(), active, paused);
        }
        crate::discord::publish((self.settings.discord_rpc && self.settings.discord_details).then(|| self.presence(&rows, working.len())));
        let active: HashSet<u64> = rows.iter().filter(|r| matches!(r.1, LiveStatus::Working | LiveStatus::Background)).map(|r| r.0).collect();
        if waiting == self.shell.waiting && working == self.shell.working && active == self.shell.active {
            return;
        }
        let looking = self.shell.hwnd.is_some_and(win::is_foreground);
        if let Some(h) = self.shell.hwnd {
            match flash_change(&self.shell.waiting, &waiting, looking, self.settings.loud_alerts) {
                Some(true) => win::flash(h),
                Some(false) => win::stop_flash(h),
                None => {}
            }
        }
        if let Some(tray) = &self.shell.tray {
            let tip = match (waiting.len(), working.len()) {
                (0, 0) => "ccx".to_owned(),
                (0, w) => format!("ccx · {w} working"),
                (p, 0) => format!("ccx · {p} need{} permission", if p == 1 { "s" } else { "" }),
                (p, w) => format!("ccx · {p} need{} permission, {w} working", if p == 1 { "s" } else { "" }),
            };
            tray.set_status(&tip, waiting.len());
            if !looking {
                let title_of = |uid: u64| rows.iter().find(|r| r.0 == uid).map(|r| r.2.clone()).unwrap_or_default();
                if let Some(&uid) = waiting.difference(&self.shell.waiting).next() {
                    ccx_log::info!("notify: permission needed uid={uid}");
                    let title = if self.only_held(uid) { "A message from another session is waiting".to_owned() } else { format!("{} needs your permission", self.live_agent(uid).name()) };
                    tray.notify(&title, &title_of(uid));
                    self.shell.balloon_uid = Some(uid);
                } else if self.settings.notify_done {
                    let done = self.shell.active.difference(&active).find(|u| !waiting.contains(u) && rows.iter().any(|r| r.0 == **u));
                    if let Some(&uid) = done {
                        let queued = self.outbox_paused_of(uid);
                        let name = self.live_agent(uid).name();
                        let title = if queued { format!("{name} finished; the queue is paused") } else { format!("{name} finished") };
                        ccx_log::info!("notify: turn finished uid={uid}");
                        tray.notify(&title, &title_of(uid));
                        self.shell.balloon_uid = Some(uid);
                    }
                }
            }
        }
        self.shell.waiting = waiting;
        self.shell.working = working;
        self.shell.active = active;
    }

    /// The session on screen, for Discord Rich Presence.
    fn presence(&self, rows: &[(u64, LiveStatus, String, PathBuf)], working: usize) -> crate::discord::Presence {
        let current = rows.iter().find(|r| r.0 == self.uid);
        let status = match current.map(|r| r.1) {
            Some(LiveStatus::NeedsPermission) => crate::discord::NEEDS_APPROVAL,
            Some(LiveStatus::Working) => "Working",
            Some(LiveStatus::Background) => "Running tasks",
            _ => "Idle",
        };
        let model = self.transcript.init.as_ref().map(|i| i.model.as_str()).filter(|m| !m.is_empty()).or(self.model);
        crate::discord::Presence {
            title: current.map_or_else(String::new, |r| r.2.clone()),
            status,
            project: crate::no_folder::label(&self.cwd),
            model: model.map_or_else(String::new, crate::cli_defaults::model_name),
            sessions: rows.len(),
            working,
        }
    }

    /// Sessions with queued messages: (sending, paused), the current one and the parked ones.
    pub(super) fn queue_counts(&self) -> (usize, usize) {
        let all = std::iter::once(&self.outbox).chain(self.parked.iter().map(|p| &p.outbox)).filter(|o| !o.items.is_empty());
        all.fold((0, 0), |(a, p), o| if o.paused.is_some() { (a, p + 1) } else { (a + 1, p) })
    }

    /// Tray "Pause all queues": hold every queue that has messages. A turn in flight is not touched.
    pub(super) fn pause_all_queues(&mut self) {
        for o in std::iter::once(&mut self.outbox).chain(self.parked.iter_mut().map(|p| &mut p.outbox)) {
            if !o.items.is_empty() && o.paused.is_none() {
                o.paused = Some("paused from the tray");
            }
        }
    }

    /// Tray "Resume all queues": parked sessions send on their own once unpaused; the current one is nudged.
    pub(super) fn resume_all_queues(&mut self, cx: &mut Context<Self>) {
        for p in self.parked.iter_mut() {
            p.outbox.paused = None;
            p.outbox.hold_until = None;
        }
        self.resume_queue(cx);
    }

    fn outbox_paused_of(&self, uid: u64) -> bool {
        if uid == self.uid {
            self.outbox.paused.is_some()
        } else {
            self.parked.iter().any(|p| p.uid == uid && p.outbox.paused.is_some())
        }
    }

    pub(super) fn set_window_setting(&mut self, f: impl FnOnce(&mut crate::settings::Settings), cx: &mut Context<Self>) {
        f(&mut self.settings);
        win::set_minimize_to_tray(self.settings.minimize_to_tray);
        if let Some(tray) = &self.shell.tray {
            tray.set_badge(self.settings.loud_alerts);
        }
        if let Some(h) = self.shell.hwnd.filter(|_| !self.settings.loud_alerts) {
            win::stop_flash(h);
        }
        self.settings.save();
        cx.notify();
    }

    /// Settings > Window.
    pub(super) fn window_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let s = &self.settings;
        let close = ui::segmented(vec![("set-close-tray", "Hide to tray", s.close_to_tray), ("set-close-quit", "Quit", !s.close_to_tray)], false, |i| {
            Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.set_window_setting(|s| s.close_to_tray = i == 0, cx)))
        });
        let min = ui::toggle("set-min", s.minimize_to_tray).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.minimize_to_tray = !s.minimize_to_tray, cx)));
        let hidden = ui::toggle("set-start-hidden", s.start_hidden).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.start_hidden = !s.start_hidden, cx)));
        let rpc = ui::toggle("set-rpc", s.discord_rpc).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.discord_rpc = !s.discord_rpc, cx)));
        let details = ui::toggle("set-rpc-details", s.discord_details).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.discord_details = !s.discord_details, cx)));
        let typed = self.discord_id_input.read(cx).text().trim().to_owned();
        let rpc_id = crate::discord::app_id(&s.discord_app_id).is_some();
        let (id_note, id_ok) = if typed.is_empty() {
            (if rpc_id { "Using the built-in id" } else { "No built-in id in this build" }, rpc_id)
        } else if crate::settings::valid_discord_id(&typed) {
            ("Saved", true)
        } else {
            ("Not an application id: it is 17 to 20 digits", false)
        };
        let id_box = div().w(px(300.)).flex().flex_col().items_end().gap_1().child(div().w_full().px_2().py_1().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border()).child(self.discord_id_input.clone())).child(div().text_xs().text_color(if id_ok { theme::dim() } else { theme::warn() }).child(id_note));
        // What each line would say right now, so a typo in a variable shows before anyone else sees it.
        let rows = self.live_rows();
        let working = rows.iter().filter(|r| r.1 == LiveStatus::Working).count();
        let shown = s.discord_details.then(|| self.presence(&rows, working));
        let custom = [s.discord_line1.clone(), s.discord_line2.clone()];
        let preview = crate::discord::lines(shown.as_ref(), &custom);
        let [line1, line2] = [(0, preview.0), (1, preview.1)].map(|(i, text)| {
            let needs_details = !s.discord_details && crate::discord::uses_variables(&custom[i]);
            let note = if needs_details { "Variables need \"Show session details\" on; showing the default".to_owned() } else { format!("Shows: {text}") };
            div().w(px(360.)).flex().flex_col().items_end().gap_1().child(div().w_full().px_2().py_1().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border()).child(self.discord_line_inputs[i].clone())).child(div().max_w_full().text_xs().text_color(if needs_details { theme::warn() } else { theme::dim() }).child(note)).into_any_element()
        });
        let rc = ui::toggle("set-rc-new", s.rc_new_session).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.rc_new_session = !s.rc_new_session, cx)));
        vec![
            ("Close button", "Hide to tray keeps sessions running; quit from the tray icon or Ctrl+Q.", close.into_any_element()),
            ("Minimise to tray", "Minimising hides the window; click the tray icon to bring it back.", min.into_any_element()),
            ("Start hidden in the tray", "ccx starts with its window hidden; click the tray icon to show it. Sessions started by a workflow schedule or a queue keep running. Ignored when the tray icon is unavailable.", hidden.into_any_element()),
            ("Discord Rich Presence", "Shows \"Coding with agents in ccx\" and the elapsed time on your Discord profile. Needs the Discord desktop app running. Nothing to set up.", div().flex().flex_col().items_end().gap_1().child(rpc).child(div().text_xs().text_color(if rpc_id { theme::dim() } else { theme::warn() }).child(if rpc_id { "Ready" } else { "No application id in this build (see next row)" })).into_any_element()),
            ("Show session details in Discord", "Adds the session title, status, folder name, model and how many sessions are working. Anyone who can see your Discord activity sees them. Message text and full paths are never sent.", details.into_any_element()),
            ("Discord first line", "Your own text, or empty for the default. Variables: {title} {status} {project} {model} {sessions} (open) {working} (busy). Variables need session details on.", line1),
            ("Discord second line", "Same variables. A part between \u{b7} separators that comes out empty is left out. Applies within seconds.", line2),
            ("Custom Discord application id (optional)", "Leave empty. Only for builds without a built-in id, or to show your own application name after \"Playing\". Saves as you paste, applies within seconds.", id_box.into_any_element()),
            ("New session from Remote Control (experimental)", "A Remote Control message that starts with \"ccx new \" (change it with rc_prefix in settings.json) opens a fresh session here, same folder and permission mode, and replies with its link. Costs the original session no tokens. Applies to sessions started after you switch it.", rc.into_any_element()),
        ]
    }

    /// Settings > Notifications: the turn-finished switch.
    pub(super) fn notify_done_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.notify_done;
        ui::toggle("set-done", on).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.notify_done = !s.notify_done, cx))).into_any_element()
    }

    /// Settings > Notifications: the taskbar flash and tray badge switch.
    pub(super) fn loud_alerts_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.settings.loud_alerts;
        ui::toggle("set-loud", on).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.loud_alerts = !s.loud_alerts, cx))).into_any_element()
    }

    /// A balloon from the tray icon, to check that notifications reach the user. `false` without a tray (tests, or
    /// the icon could not be created).
    pub(super) fn test_notification(&self) -> bool {
        let Some(tray) = &self.shell.tray else { return false };
        tray.notify("Notifications work", &format!("ccx shows these when {} needs a permission or, if switched on, finishes a turn.", self.agent.name()));
        true
    }

    /// Settings > About: the auto-update switch, Check now, and the last results.
    pub(super) fn updates_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.settings;
        let upd = ui::toggle("set-upd", s.auto_update).on_click(cx.listener(|t, _, _, cx| t.set_window_setting(|s| s.auto_update = !s.auto_update, cx)));
        let status = crate::updates::status();
        let running = status.as_ref().is_some_and(|s| s.running);
        let lines: Vec<String> = match &status {
            None => vec!["Not available in this run (--mock).".into()],
            Some(s) if s.running => vec!["Checking for updates…".into()],
            Some(s) => {
                let mut l: Vec<String> = s.reports.iter().map(|r| r.line()).collect();
                l.push(match s.last_check.and_then(|t| t.elapsed().ok()) {
                    Some(d) if d.as_secs() < 60 => "Checked just now".into(),
                    Some(d) if d.as_secs() < 3600 => format!("Checked {} min ago", d.as_secs() / 60),
                    Some(d) if d.as_secs() < 86_400 => format!("Checked {} h ago", d.as_secs() / 3600),
                    Some(d) => format!("Checked {} days ago", d.as_secs() / 86_400),
                    None => "Not checked yet".into(),
                });
                l
            }
        };
        let updates = div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .child(
                div().flex().items_center().gap_2().child(upd).children(status.is_some().then(|| {
                    ui::button("set-upd-now", if running { "Checking…" } else { "Check now" }, ui::Kind::Secondary)
                        .text_xs()
                        .when(running, |b| b.opacity(0.5).cursor_default())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !running {
                                crate::updates::check_now();
                                cx.notify();
                            }
                        }))
                })),
            )
            .children(lines.into_iter().map(|l| div().text_xs().text_color(theme::dim()).child(l)));
        updates.into_any_element()
    }

    /// Processes card: each live session's `claude` tree with its process count and private bytes.
    ///
    /// Walking the process trees takes 20 to 100 ms with eight sessions, so it runs on its own thread; a frame only
    /// takes the finished result. A folded card shows its header only and walks nothing.
    pub(super) fn processes_section(&self, head: &dyn Fn(&str) -> Div) -> Option<Div> {
        if self.collapsed_cards.contains("Processes") {
            return Some(head("Processes"));
        }
        let mut cache = self.shell.procs.borrow_mut();
        if let Some(rows) = self.shell.procs_ready.lock().ok().and_then(|mut r| r.take()) {
            *cache = Some((Instant::now(), rows));
        }
        let stale = cache.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(3));
        if stale && !self.shell.procs_busy.swap(true, Ordering::SeqCst) {
            let mut roots: Vec<(String, u32)> = Vec::new();
            let mut add = |t: &Transcript, s: &Option<Session>, id: Option<String>| {
                if let Some(s) = s.as_ref().filter(|s| s.is_alive()) {
                    roots.push((self.title_for(t, id), s.pid()));
                }
            };
            add(&self.transcript, &self.session, self.current_session_id());
            for p in &self.parked {
                add(&p.transcript, &p.session, p.session_id());
            }
            let (ready, busy, waker) = (self.shell.procs_ready.clone(), self.shell.procs_busy.clone(), self.waker.clone());
            let spawned = std::thread::Builder::new().name("ccx-procs".into()).spawn({
                let (ready, busy) = (ready.clone(), busy.clone());
                move || {
                    let rows = process_rows(roots);
                    if let Ok(mut r) = ready.lock() {
                        *r = Some(rows);
                    }
                    busy.store(false, Ordering::SeqCst);
                    waker.wake();
                }
            });
            if spawned.is_err() {
                busy.store(false, Ordering::SeqCst);
            }
        }
        let rows = &cache.as_ref()?.1;
        if rows.is_empty() {
            return None;
        }
        let total: u64 = rows.iter().map(|r| r.bytes).sum();
        let mb = |b: u64| format!("{:.0} MB", b as f64 / 1_048_576.0);
        Some(
            head("Processes")
                .children(rows.iter().map(|r| {
                    div()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .gap_2()
                        .child(div().min_w_0().truncate().child(ui::ellipsis(r.title.clone())))
                        .child(div().flex_none().text_color(theme::dim()).child(format!("pid {} · {} proc · {}", r.pid, r.count, mb(r.bytes))))
                }))
                .child(div().text_color(theme::dim()).child(format!("Total {} (private bytes). The ccx row is ccx.exe plus its helper processes; the rest are the sessions' agents and what they run.", mb(total)))),
        )
    }
}

/// What the taskbar button should do when the set of waiting sessions changes: start flashing (a session newly waits
/// while the user is elsewhere), stop (nothing waits any more, e.g. answered from a phone), or leave it.
fn flash_change(before: &HashSet<u64>, now: &HashSet<u64>, looking: bool, on: bool) -> Option<bool> {
    if now.is_empty() {
        return (!before.is_empty()).then_some(false);
    }
    (on && !looking && now.difference(before).next().is_some()).then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn flashes_only_for_new_waits_the_user_cannot_see() {
        let set = |v: &[u64]| v.iter().copied().collect::<HashSet<u64>>();
        assert_eq!(flash_change(&set(&[]), &set(&[1]), false, true), Some(true));
        assert_eq!(flash_change(&set(&[1]), &set(&[1, 2]), false, true), Some(true));
        assert_eq!(flash_change(&set(&[]), &set(&[1]), true, true), None);
        assert_eq!(flash_change(&set(&[]), &set(&[1]), false, false), None);
        assert_eq!(flash_change(&set(&[1, 2]), &set(&[1]), false, true), None);
        assert_eq!(flash_change(&set(&[1]), &set(&[]), false, true), Some(false));
        assert_eq!(flash_change(&set(&[]), &set(&[]), false, true), None);
    }

    #[test]
    fn process_rows_list_ccx_first_then_each_session_root() {
        let me = std::process::id();
        let rows = process_rows(vec![("this test".into(), me)]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "ccx");
        assert_eq!((rows[1].title.as_str(), rows[1].pid), ("this test", me));
        assert!(rows[1].count >= 1 && rows[1].bytes > 0, "the test process counts itself");
    }
}
