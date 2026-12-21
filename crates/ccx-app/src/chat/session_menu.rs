//! Right-click menu on a sidebar session (live or saved): rename, archive, copy id, show in Explorer, close, and
//! delete. Delete sends the CLI's history file (and its `<id>/` side folder) to the Recycle Bin, and a ChatGPT
//! conversation to Codex's own archive, so both can be undone.

use super::*;

pub(super) struct SessionMenu {
    /// Where the right click happened (window coordinates).
    pos: Point<Pixels>,
    /// The CLI's session id; `None` for a live session that has not started yet.
    id: Option<String>,
    /// The live session (`LiveSession::uid`) when the row is one.
    pub(super) live: Option<u64>,
    title: String,
    /// "Delete" was clicked once; the second click deletes.
    confirm_delete: bool,
}

impl ChatView {
    /// Right click on a row: `live` is the live session's uid for rows in the live list (saved rows find their live
    /// twin, if any, by session id).
    pub(super) fn open_session_menu(&mut self, pos: Point<Pixels>, id: Option<String>, live: Option<u64>, title: String, cx: &mut Context<Self>) {
        let live = live.or_else(|| id.as_deref().and_then(|i| self.live_uid_of(i)));
        self.session_menu = Some(SessionMenu { pos, id, live, title, confirm_delete: false });
        self.pop = None;
        cx.notify();
    }

    /// The live session showing saved session `id`, if any.
    fn live_uid_of(&self, id: &str) -> Option<u64> {
        if self.current_session_id().as_deref() == Some(id) {
            return Some(self.uid);
        }
        self.parked.iter().find(|p| p.session_id().as_deref() == Some(id)).map(|p| p.uid)
    }

    pub(super) fn live_status(&self, uid: u64) -> Option<LiveStatus> {
        if uid == self.uid {
            return Some(LiveStatus::of(&self.transcript, &self.session, self.turn_active));
        }
        self.parked.iter().find(|p| p.uid == uid).map(|p| p.status())
    }

    /// CLI session id of the live session `uid`.
    pub(super) fn live_session_id(&self, uid: u64) -> Option<String> {
        if uid == self.uid {
            return self.current_session_id();
        }
        self.parked.iter().find(|p| p.uid == uid).and_then(|p| p.session_id())
    }

    /// The agent the live session `uid` drives.
    pub(super) fn live_agent(&self, uid: u64) -> ccx_session::Agent {
        if uid == self.uid {
            return self.agent;
        }
        self.parked.iter().find(|p| p.uid == uid).map_or(self.agent, |p| p.agent)
    }

    pub(super) fn set_archived(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        self.state.set_archived(id, on);
        self.save_state();
        // Archived sessions are listed separately, so the list needs both groups again.
        self.refresh_saved(cx);
        cx.notify();
    }

    /// Stop the session if it is live, then move its history to the Recycle Bin (off the UI thread, retried briefly
    /// because the killed `claude` may hold the file for a moment). Sessions that are working or waiting are refused.
    pub(super) fn delete_session(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(uid) = self.live_uid_of(&id) {
            if matches!(self.live_status(uid), Some(LiveStatus::Working | LiveStatus::NeedsPermission | LiveStatus::Background)) {
                return;
            }
            self.confirm_close = Some(uid); // the menu's own confirmation already happened
            self.close_live(uid, cx);
        }
        self.saved.retain(|s| s.id != id);
        self.search_hits.retain(|h| h.session.id != id);
        self.all_sessions = None;
        if self.renaming.as_deref() == Some(id.as_str()) {
            self.renaming = None;
        }
        cx.notify();
        if cfg!(test) {
            self.state.forget(&id);
            return; // tests must never touch the real history
        }
        let codex = self.is_chatgpt(&id).then(|| self.codex_for(self.state.codex_login_of(&id)));
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn({
                    let id = id.clone();
                    async move {
                        if let Some(codex) = codex {
                            let codex = codex.ok_or_else(|| "`codex` was not found".to_owned())?;
                            return ccx_session::codex_history::archive(&codex, &id).map_err(|e| e.to_string());
                        }
                        let dir = ccx_history::LocalBackend::default_dir().ok_or_else(|| "the history folder was not found".to_owned())?;
                        let Some(file) = ccx_history::session_path(&dir, &id) else { return Ok(()) };
                        let side = file.with_extension("");
                        let mut last = String::new();
                        for _ in 0..10 {
                            match ccx_tray::files::recycle(&[&file, &side]) {
                                Ok(()) => return Ok(()),
                                Err(e) => last = e.to_string(),
                            }
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        Err(last)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(()) => {
                        ccx_log::info!("deleted session {id}");
                        this.state.forget(&id);
                        this.save_state();
                    }
                    Err(e) => {
                        ccx_log::error!("could not delete session {id}: {e}");
                        this.toast(Notice::Error(format!("Could not delete the session: {e}")));
                    }
                }
                this.refresh_saved(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reveal_session(&mut self, id: String) {
        let Some(dir) = ccx_history::LocalBackend::default_dir() else { return };
        match ccx_history::session_path(&dir, &id) {
            Some(p) => {
                if let Err(e) = ccx_tray::files::reveal(&p) {
                    ccx_log::warn!("could not open Explorer: {e}");
                }
            }
            None => self.transcript.push_notice(Notice::Info("This session has no history file yet.".into())),
        }
    }

    pub(super) fn session_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.session_menu.as_ref()?;
        type Act = Box<dyn Fn(&mut ChatView, &mut Window, &mut Context<ChatView>)>;
        let id = m.id.clone();
        let has_id = id.is_some();
        let archived = id.as_deref().is_some_and(|i| self.state.is_archived(i));
        let busy = m.live.and_then(|u| self.live_status(u)).is_some_and(|s| matches!(s, LiveStatus::Working | LiveStatus::NeedsPermission));
        let with_id = |f: fn(&mut ChatView, String, &mut Window, &mut Context<ChatView>)| -> Act {
            let id = id.clone();
            Box::new(move |t, w, cx| {
                if let Some(id) = id.clone() {
                    f(t, id, w, cx)
                }
            })
        };
        // (glyph, label, hint, enabled, danger, action)
        let mut rows: Vec<(&'static str, String, Option<&'static str>, bool, bool, Act)> = vec![
            ("✎", "Rename".into(), Some("Give this session a new title"), has_id, false, {
                let (title, live) = (m.title.clone(), m.live);
                let id = id.clone();
                Box::new(move |t, w, cx| {
                    if let Some(id) = id.clone() {
                        t.rename_live = live.is_some() && !t.saved.iter().any(|s| s.id == id) && !t.search_hits.iter().any(|h| h.session.id == id);
                        t.start_rename(id, title.clone(), w, cx)
                    }
                })
            }),
            (if archived { "↥" } else { "⇣" }, if archived { "Unarchive" } else { "Archive" }.into(), Some(if archived { "Move it back to the main session list" } else { "Hide it from the main list; it stays under Archived" }), has_id, false, if archived { with_id(|t, id, _, cx| t.set_archived(&id, false, cx)) } else { with_id(|t, id, _, cx| t.set_archived(&id, true, cx)) }),
            ("⧉", "Copy session ID".into(), Some("Copy the CLI session id to the clipboard"), has_id, false, with_id(|_, id, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(id)))),
        ];
        // Codex keeps its conversations itself: there is no file here to show.
        let chatgpt = id.as_deref().map_or_else(|| m.live.is_some_and(|u| self.live_agent(u) == ccx_session::Agent::Codex), |i| self.is_chatgpt(i));
        if !chatgpt {
            rows.push(("⌂", "Show in Explorer".into(), Some("Reveal its history file in Windows Explorer"), has_id, false, with_id(|t, id, _, _| t.reveal_session(id))));
        }
        let retro_running = id.as_deref().is_some_and(|i| self.improve.is_running(i));
        rows.push((
            "✦",
            if retro_running { "Retro running…".into() } else { "Run retro".into() },
            Some(if busy { "Wait for the turn to finish" } else { "Suggests improvements from this session's friction" }),
            has_id && !retro_running && !busy,
            false,
            with_id(|t, id, _, cx| t.run_retro(id, cx)),
        ));
        if let Some(uid) = m.live {
            rows.push(("×", "Close session".into(), Some("Stops its process; the history stays"), true, false, Box::new(move |t, _, cx| t.close_live(uid, cx))));
        }
        // Deleting stops the process, so background tasks hold it too.
        let running = busy || m.live.and_then(|u| self.live_status(u)) == Some(LiveStatus::Background);
        let delete_hint = match (running, chatgpt) {
            (true, _) => "Wait for it to finish or close it first",
            (false, true) => "Moves it to Codex's archive (`codex unarchive` brings it back)",
            (false, false) => "Moves its history to the Recycle Bin",
        };
        rows.push(("⌫", if m.confirm_delete { "Click again to delete".into() } else { "Delete".into() }, Some(delete_hint), has_id && !running, true, with_id(|t, id, _, cx| t.delete_session(id, cx))));
        let confirm = m.confirm_delete;
        let last = rows.len() - 1;
        let items = rows.into_iter().enumerate().map(|(i, (g, label, hint, enabled, danger, act))| {
            let color = if !enabled { theme::dim() } else if danger { theme::danger() } else { theme::text() };
            div()
                .id(("session-menu", i))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(5.))
                .rounded(ui::radius(8.))
                .text_sm()
                .text_color(color)
                .when_some(hint, |d, h| d.tooltip(ui::tip(h)))
                .when(i == last, |d| d.mt_1().border_t_1().border_color(theme::border()))
                .when(!enabled, |d| d.opacity(0.5))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(if danger { theme::danger().opacity(0.12) } else { theme::accent_bg() })).active(|s| s.opacity(0.7)))
                .child(div().w(px(16.)).flex_none().child(ui::glyph(g, 14., color)))
                .child(div().flex_1().min_w_0().flex().flex_col().child(label).children(hint.filter(|_| danger || !enabled).map(|h| div().text_xs().text_color(theme::dim()).child(h))))
                .when(enabled, |d| {
                    d.on_click(cx.listener(move |this, _, w, cx| {
                        cx.stop_propagation();
                        if i == last && !confirm {
                            if let Some(m) = this.session_menu.as_mut() {
                                m.confirm_delete = true;
                            }
                            return cx.notify();
                        }
                        this.session_menu = None;
                        act(this, w, cx);
                        cx.notify();
                    }))
                })
        });
        let card = div()
            .id("session-menu-card")
            .occlude()
            .w(px(230.))
            .flex()
            .flex_col()
            .gap(px(1.))
            .p_1p5()
            .rounded(ui::radius(12.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .shadow(theme::elevation(2))
            .child(div().flex_none().px_2().pb_1().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(m.title.clone())))
            .children(items)
            .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                // A right click on another row reopens the menu there; any other click elsewhere closes it.
                if e.button != MouseButton::Right {
                    this.session_menu = None;
                    cx.notify();
                }
            }))
            .with_animation("session-menu", Animation::new(Duration::from_millis(120)).with_easing(ease_out_quint()), |el, d| el.opacity(d));
        Some(deferred(anchored().position(m.pos).snap_to_window_with_margin(px(8.)).child(card)).with_priority(2))
    }
}
