//! Left sidebar, panel resizing and the theme switch.

use super::*;

/// Drag payload for reordering a live-session row (by uid).
#[derive(Clone)]
struct LiveDrag(u64);

/// Drag payload for reordering a recent-session row (by session id).
#[derive(Clone)]
struct SavedDrag(String);

/// The ghost shown under the pointer while a session row is dragged.
struct RowGhost(String);

impl Render for RowGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().rounded_md().bg(theme::panel()).border_1().border_color(theme::accent()).text_sm().max_w(px(260.)).truncate().child(self.0.clone())
    }
}

/// How long ago a saved session was last written, as short as the row's side slot: `now`, `5m`, `3h`, `2d`, `6w`, `2y`.
fn age(modified: SystemTime, now: SystemTime) -> String {
    let s = now.duration_since(modified).unwrap_or_default().as_secs();
    match s {
        0..=59 => "now".into(),
        60..=3_599 => format!("{}m", s / 60),
        3_600..=86_399 => format!("{}h", s / 3_600),
        86_400..=1_209_599 => format!("{}d", s / 86_400),
        1_209_600..=31_535_999 => format!("{}w", s / 604_800),
        _ => format!("{}y", s / 31_536_000),
    }
}

/// The date group of a session last written on local day `day`, seen on local day `today`: its place among the
/// groups (newest first) and its heading.
fn day_group(day: i64, today: i64) -> (u8, &'static str) {
    match today - day {
        ..=0 => (0, "Today"),
        1 => (1, "Yesterday"),
        2..=7 => (2, "Previous 7 days"),
        8..=30 => (3, "Previous 30 days"),
        _ => (4, "Older"),
    }
}

/// The generic mark on a session row for its agent (no vendor logos).
fn agent_mark(a: ccx_session::Agent) -> &'static str {
    match a {
        ccx_session::Agent::Claude => "\u{25C6}",
        ccx_session::Agent::Codex => "\u{25B2}",
    }
}

/// The agent a saved session ran on: Claude unless ccx recorded another (older sessions have no record).
fn saved_agent(state: &ccx_history::State, id: &str) -> ccx_session::Agent {
    saved_agent_of(state, id).unwrap_or(ccx_session::Agent::Claude)
}

/// The recorded agent of a saved session, `None` for Claude or an unknown key.
fn saved_agent_of(state: &ccx_history::State, id: &str) -> Option<ccx_session::Agent> {
    state.agent_key(id).and_then(ccx_session::Agent::from_key)
}

/// Marks are only worth the room once more than one agent is in play: the first-run picks name two, or a live row
/// already runs something other than Claude.
fn show_agent_marks(used: &[String], live: impl IntoIterator<Item = ccx_session::Agent>) -> bool {
    let both = ["claude", "codex"].iter().all(|k| used.iter().any(|u| u == k));
    both || live.into_iter().any(|a| a != ccx_session::Agent::Claude)
}

/// The heading to draw above each row, from each row's group: only where the group changes.
fn headings(groups: impl IntoIterator<Item = &'static str>) -> Vec<Option<&'static str>> {
    let mut last = "";
    groups.into_iter().map(|g| (std::mem::replace(&mut last, g) != g).then_some(g)).collect()
}

/// A recent-session row with its group heading, if it starts a group.
fn headed(heading: Option<&'static str>, row: Stateful<Div>) -> Div {
    div().w_full().flex_none().flex().flex_col().children(heading.map(|h| div().px_2().pt_2().pb_0p5().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme::sidebar_dim()).child(h))).child(row)
}

impl ChatView {
    pub(super) fn set_theme(&mut self, m: theme::Mode, cx: &mut Context<Self>) {
        self.settings.theme = m;
        theme::set_mode(m);
        self.settings.save();
        cx.notify();
    }

    /// Appearance > Accent colour: write it to `theme.json` (`None` = back to the built-in accent) and apply it now.
    pub(super) fn set_accent(&mut self, accent: Option<u32>, cx: &mut Context<Self>) {
        self.apply_theme_file(crate::theme_file::write_accent(accent), cx);
    }

    /// Appearance > Allow low contrast: write the flag to `theme.json` and apply it now.
    pub(super) fn set_low_contrast(&mut self, on: bool, cx: &mut Context<Self>) {
        self.apply_theme_file(crate::theme_file::write_low_contrast(on), cx);
    }

    /// Appearance > Reset theme: delete `theme.json`.
    pub(super) fn reset_theme(&mut self, cx: &mut Context<Self>) {
        self.apply_theme_file(crate::theme_file::reset(), cx);
    }

    /// Appearance > Undo: put back the theme file as it was before the last change.
    pub(super) fn undo_theme(&mut self, cx: &mut Context<Self>) {
        let r = crate::theme_store::undo().and_then(|()| crate::theme_file::reload().map(|_| ()));
        if let Err(e) = r {
            self.transcript.push_notice(Notice::Error(e));
        }
        self.theme_stamp = crate::theme_file::path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
        cx.notify();
    }

    /// Appearance > Saved themes: save the current theme under the next free "Theme N".
    pub(super) fn save_theme_copy(&mut self, cx: &mut Context<Self>) {
        let taken = crate::theme_store::list();
        let name = (1..).map(|n| format!("Theme {n}")).find(|n| !taken.contains(n)).unwrap_or_default();
        if let Err(e) = crate::theme_store::save_current(&name) {
            self.transcript.push_notice(Notice::Error(e));
        }
        cx.notify();
    }

    /// Appearance > Saved themes > Import file: pick a theme `.json` and add it to the bank (not applied).
    pub(super) fn import_theme_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import theme".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.first() {
                    let r = crate::theme_store::import_file(p);
                    let _ = this.update(cx, |this, cx| {
                        if let Err(e) = r {
                            this.transcript.push_notice(Notice::Error(e));
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// Appearance > Saved themes > Paste: import theme JSON from the clipboard.
    pub(super) fn import_theme_clipboard(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|i| i.text()).unwrap_or_default();
        if let Err(e) = crate::theme_store::import_text("", &text) {
            self.transcript.push_notice(Notice::Error(e));
        }
        cx.notify();
    }

    pub(super) fn apply_saved_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        let r = crate::theme_store::apply(name).and_then(|()| crate::theme_file::reload().map(|_| ()));
        if let Err(e) = r {
            self.transcript.push_notice(Notice::Error(e));
        }
        self.theme_stamp = crate::theme_file::path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
        cx.notify();
    }

    fn apply_theme_file(&mut self, written: Result<(), String>, cx: &mut Context<Self>) {
        crate::theme_store::note_change();
        let r = written.and_then(|()| crate::theme_file::reload());
        if let Err(e) = r {
            self.transcript.push_notice(Notice::Error(e));
        }
        // The watcher would see the new mtime on its next tick; record it so the change is not applied twice.
        self.theme_stamp = crate::theme_file::path().and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok());
        cx.notify();
    }

    /// Thin drag handle on a panel edge. Straddles the border without taking layout space.
    pub(super) fn resize_handle(&self, id: &'static str, which: Resize, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.resizing == Some(which);
        div()
            .id(id)
            .flex_none()
            .w(px(7.))
            .mx(px(-3.5))
            .h_full()
            .relative()
            .cursor_col_resize()
            .child(div().absolute().top_0().bottom_0().left(px(3.)).w(px(1.5)).bg(if active { theme::accent() } else { theme::sidebar_border().opacity(0.0) }))
            .hover(|s| s.bg(theme::accent().opacity(0.25)))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                this.resizing = Some(which);
                cx.stop_propagation();
                cx.notify();
            }))
    }

    pub(super) fn drag_resize(&mut self, ev: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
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
        // The chat column keeps at least `MAIN_MIN_W`, the same floor `fit_panels` draws with.
        match which {
            Resize::Sidebar => {
                let other = if self.settings.context_open { self.settings.context_w } else { 0.0 };
                self.settings.sidebar_w = x.clamp(SIDEBAR_W.0, SIDEBAR_W.2.min((total - crate::settings::MAIN_MIN_W - other).max(SIDEBAR_W.0)));
            }
            Resize::Context => {
                let other = if self.settings.sidebar_open { self.settings.sidebar_w } else { 0.0 } + if self.terminal_shown() || self.plan_showing() { self.settings.terminal_w } else { 0.0 };
                self.settings.context_w = (total - x).clamp(CONTEXT_W.0, CONTEXT_W.2.min((total - crate::settings::MAIN_MIN_W - other).max(CONTEXT_W.0)));
            }
            Resize::Terminal => {
                let (s, c) = (if self.settings.sidebar_open { self.settings.sidebar_w } else { 0.0 }, if self.settings.context_open { self.settings.context_w } else { 0.0 });
                self.settings.terminal_w = (total - c - x).clamp(crate::settings::TERMINAL_W.0, crate::settings::TERMINAL_W.2.min((total - crate::settings::MAIN_MIN_W - s - c).max(crate::settings::TERMINAL_W.0)));
            }
        }
        cx.notify();
    }

    pub(super) fn end_resize(&mut self, cx: &mut Context<Self>) {
        if self.resizing.take().is_some() {
            self.settings.save();
            cx.notify();
        }
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_open = !self.settings.sidebar_open;
        self.settings.save();
        cx.notify();
    }

    /// Left rail: brand, the current session (status dot: working / needs you / idle) grouped under its
    /// environment, and the appearance switch. Saved-session history is added by M4 through the same list shape.
    pub(super) fn sidebar(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.live_rows();
        let elsewhere_ids = self.elsewhere_among(rows.iter().filter(|r| r.1 == LiveStatus::Stopped).filter_map(|r| self.live_session_id(r.0)).collect());
        let waiting = rows.iter().filter(|r| r.1 == LiveStatus::NeedsPermission).count();
        let project = self.project_folder();
        let env = crate::no_folder::label(&project);
        let chat = crate::no_folder::is(&project);
        let searching = !self.search.read(cx).text().trim().is_empty();
        // Rows for the session list: (session, optional second line). Search hits show the snippet and their folder.
        let mut shown: Vec<(ccx_history::SessionInfo, Option<String>)> = if searching {
            self.search_hits.iter().map(|h| (h.session.clone(), Some(format!("{} · {}", crate::no_folder::label(&h.session.env.id), h.snippet)))).collect()
        } else {
            self.ordered_saved().into_iter().filter(|s| self.state.is_archived(&s.id) == self.show_archived && (!self.drafts_only || self.drafts.get(&s.id).is_some())).map(|s| (s, None)).collect()
        };
        // Date groups, newest first; the sort is stable, so a dragged order holds within a group. Search hits are
        // ordered by relevance and get none.
        let now = SystemTime::now();
        let today = ccx_log::local_day(now);
        let group = |s: &ccx_history::SessionInfo| day_group(ccx_log::local_day(s.modified), today);
        let heads = if searching {
            vec![None; shown.len()]
        } else {
            shown.sort_by_key(|(s, _)| group(s).0);
            headings(shown.iter().map(|(s, _)| group(s).1))
        };
        let drafts_here = self.saved.iter().filter(|s| !self.state.is_archived(&s.id) && self.drafts.get(&s.id).is_some()).count();
        let archived_here = self.saved.iter().filter(|s| self.state.is_archived(&s.id)).count();
        let dark = self.settings.theme == theme::Mode::Dark;
        let cur_uid = self.uid;
        let show_marks = show_agent_marks(&self.settings.agents_used, rows.iter().map(|r| self.live_agent(r.0)).chain(self.state.agents.keys().filter_map(|id| saved_agent_of(&self.state, id))));
        div()
            .children(self.session_menu_view(cx))
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .pt_3()
            .bg(theme::sidebar())
            .border_r_1()
            .border_color(theme::sidebar_border())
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
                            .child(ui::icon_button("sb-prompts", "¶", self.prompts_open).tooltip(ui::tip("Prompt library  ·  Ctrl+Shift+P opens the / menu")).on_click(cx.listener(|this, _, _, cx| this.toggle_prompts_page(cx))))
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
                        let cwd = this.project_folder();
                        this.new_session(cwd, cx)
                    })),
            )
            .child({
                // The folder picker (head and list) is one box, so only a click outside both closes it.
                let picker = div().flex_none().flex().flex_col().gap_2().child(
                div()
                    .id("env-toggle")
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(ui::radius(8.))
                    .border_1()
                    .border_color(if self.env_menu { theme::accent().opacity(0.6) } else { theme::sidebar_border() })
                    .bg(theme::panel())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hover_bg()).border_color(theme::accent().opacity(0.6)))
                    .active(|s| s.opacity(0.7))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(env))).child(div().truncate().text_xs().text_color(theme::sidebar_dim()).child(ui::ellipsis(crate::no_folder::detail(&project)))))
                    .child(ui::glyph(if self.env_menu { "▴" } else { "▾" }, 12., theme::sidebar_dim()))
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
                            .id("env-no-folder")
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .px_2()
                            .py_1p5()
                            .rounded(ui::radius(8.))
                            .cursor_pointer()
                            .bg(if chat { theme::selected_bg() } else { theme::panel() })
                            .hover(|s| s.bg(theme::selected_bg()))
                            .active(|s| s.opacity(0.7))
                            .tooltip(ui::tip_owned(format!("Just chat with {}, without a project", self.settings.agent.name())))
                            .children(crate::no_folder::dir().and_then(|d| self.folder_status(&d.to_path_buf())).map(|st| ui::dot("env-chat-dot", st.color(), matches!(st, LiveStatus::Working | LiveStatus::NeedsPermission))))
                            .child(div().text_color(if chat { theme::accent() } else { theme::sidebar_text() }).child(crate::no_folder::LABEL))
                            .on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))),
                    )
                    .child(
                        div()
                            .id("env-browse")
                            .w_full()
                            .flex_none()
                            .px_2()
                            .py_1p5()
                            .rounded(ui::radius(6.))
                            .cursor_pointer()
                            .rounded(ui::radius(8.))
                            .border_1()
                            .border_dashed()
                            .border_color(theme::sidebar_border())
                            .text_color(theme::sidebar_dim())
                            .hover(|s| s.text_color(theme::sidebar_text()).border_color(theme::accent()))
                            .child("＋  Open another folder")
                            .on_click(cx.listener(|this, _, _, cx| this.pick_environment(cx))),
                    )
                    .child(div().relative().mr(rems(-0.75)).flex_none().child(
                        div()
                            .id("env-scroll").track_scroll(&self.scrolls.env)
                            .w_full()
                            .flex_none()
                            .max_h(px(300.))
                            .pr(rems(0.75))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .children(self.envs.iter().filter(|p| !crate::no_folder::is(p)).enumerate().map(|(i, p)| {
                        let cur = *p == project;
                        let pinned = self.state.pinned.contains(p);
                        let name = crate::no_folder::label(p);
                        let (p2, p3) = (p.clone(), p.clone());
                        // A separate copy listed under its repo is indented.
                        let nested = crate::no_folder::copy_of(p).is_some_and(|r| self.envs.contains(&r));
                        div()
                            .w_full()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .rounded(ui::radius(8.))
                            .overflow_hidden()
                            .when(nested, |d| d.ml_4().w_auto())
                            .bg(if cur { theme::selected_bg() } else { theme::panel() })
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
                                    .hover(|s| s.bg(theme::selected_bg()))
                                    .active(|s| s.opacity(0.7))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .children(self.folder_status(p).map(|st| ui::dot(("env-dot", i), st.color(), matches!(st, LiveStatus::Working | LiveStatus::NeedsPermission))))
                                            .child(div().truncate().text_color(if cur { theme::accent() } else { theme::sidebar_text() }).child(ui::ellipsis(name))),
                                    )
                                    .child(div().truncate().text_xs().text_color(theme::sidebar_dim()).child(ui::ellipsis(p.display().to_string())))
                                    .on_click(cx.listener(move |this, _, _, cx| this.new_session(p2.clone(), cx))),
                            )
                            .child(
                                div()
                                    .id(("env-pin", i))
                                    .flex_none()
                                    .px_2()
                                    .cursor_pointer()
                                    .text_color(if pinned { theme::accent() } else { theme::sidebar_dim() })
                                    .hover(|s| s.text_color(theme::accent()))
                                    .child(ui::glyph(if pinned { "★" } else { "☆" }, 14., if pinned { theme::accent() } else { theme::sidebar_dim() }))
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_pin(&p3, cx))),
                            )
                    }))
                    ).child(ui::scrollbar("env", self.scrolls.env.clone())))
                    .children(self.envs_loading.then(|| {
                        div().flex().flex_col().gap_2().px_2().py_1().children([0.7, 0.5, 0.6].into_iter().enumerate().map(|(i, w)| div().flex().items_center().gap_2().child(ui::skeleton(i).size(px(12.))).child(ui::skeleton(i).h(px(10.)).w(relative(w)))))
                    }))
                    .with_animation("env-open", Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()), |el, d| el.opacity(d))
            }));
                if self.env_menu { self.click_away(picker, |t| t.env_menu, |t, _| t.env_menu = false, cx) } else { picker }
            })
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(waiting > 0, |d| d.child(div().px_2().text_xs().text_color(theme::warn()).child(format!("{waiting} need{} you", if waiting == 1 { "s" } else { "" }))))
                    .children(rows.iter().enumerate().map(|(i, (uid, st, title, folder))| {
                        let uid = *uid;
                        let cur = uid == cur_uid;
                        let folder_name = crate::no_folder::label(folder);
                        // Chats share their scratch folder by design: nothing there to collide over.
                        let shared = !crate::no_folder::is(folder) && rows.iter().filter(|r| r.3 == *folder && r.1 != LiveStatus::Stopped).count() > 1 && *st != LiveStatus::Stopped;
                        let closing = self.confirm_close == Some(uid);
                        let sid = self.live_session_id(uid);
                        if self.rename_live && sid.is_some() && self.renaming == sid {
                            return div()
                                .id(("live", i))
                                .flex_none()
                                .p_1p5()
                                .rounded(ui::radius(8.))
                                .bg(theme::panel())
                                .border_1()
                                .border_color(theme::accent())
                                .child(self.rename_composer.clone())
                                .child(div().text_xs().text_color(theme::sidebar_dim()).child("Enter saves, empty resets, Esc cancels"));
                        }
                        let mtitle = title.clone();
                        // Not while it works: then what it does is the news.
                        let waits = matches!(*st, LiveStatus::Idle | LiveStatus::Background).then(|| self.waiting_label_of(uid)).flatten();
                        div()
                            .id(("live", i))
                            .group(format!("live-row-{i}"))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2p5()
                            .py_2()
                            .rounded(ui::radius(8.))
                            .cursor_pointer()
                            .bg(if cur { theme::panel() } else { theme::sidebar() })
                            .hover(|d| d.bg(theme::hover_bg()))
                            .child({
                                let unread = !cur && self.parked.iter().any(|p| p.uid == uid && p.unread);
                                let (c, pulse) = Self::session_dot(*st, unread).map_or((st.color(), false), |(c, p, _)| (c, p));
                                let dot = ui::dot(("live-dot", i), if waits.is_some() { theme::accent() } else { c }, pulse);
                                let agent = self.live_agent(uid);
                                let mark = show_marks.then(|| div().id(("live-agent", i)).text_xs().text_color(if cur { theme::text() } else { theme::sidebar_dim() }).tooltip(ui::tip(agent.name())).child(agent_mark(agent)));
                                div().flex().items_center().gap_1().child(dot).children(mark)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().font_weight(if cur { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(ui::ellipsis(title.clone())))
                                    .child({
                                        let unread = !cur && matches!(*st, LiveStatus::Idle | LiveStatus::Background) && self.parked.iter().any(|p| p.uid == uid && p.unread);
                                        let elsewhere = *st == LiveStatus::Stopped && sid.as_deref().is_some_and(|s| elsewhere_ids.iter().any(|e| e == s));
                                        let retro = !cur && sid.as_deref().is_some_and(|s| self.improve.is_suggested(s));
                                        let label = match &waits {
                                            Some(w) => w.as_str(),
                                            None if retro => "Done, retro suggested",
                                            None if unread => "Done, unread",
                                            None if elsewhere => "Running elsewhere",
                                            None => st.label(),
                                        };
                                        div().truncate().text_xs().text_color(if shared { theme::warn() } else { theme::sidebar_dim() }).child(ui::ellipsis(format!("{label}  ·  {folder_name}{}", if shared { "  ·  shared folder" } else { "" })))
                                    })
                                    // A line of its own: beside the label it would cut off the name waited for.
                                    .children(waits.is_some().then(|| {
                                        let key = ("unwait", uid);
                                        let button = div()
                                            .id(("live-unwait", i))
                                            .px_1p5()
                                            .mt(px(2.))
                                            .rounded(ui::radius(6.))
                                            .border_1()
                                            .border_color(theme::sidebar_dim().opacity(0.4))
                                            .cursor_pointer()
                                            .active(|d| d.opacity(0.7))
                                            .child("Stop waiting")
                                            .on_hover(cx.listener(move |this, h: &bool, _, cx| this.set_hot_btn(key, *h, cx)))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                // The button goes away with the wait, so no leave event follows.
                                                this.set_hot_btn(key, false, cx);
                                                this.stop_waiting(uid, cx)
                                            }));
                                        let (hot, fading) = self.btn_fx(key);
                                        div().flex().text_xs().text_color(theme::sidebar_dim()).child(ui::hover_fx(button, ["unwait-out", "unwait-in"], hot, fading, |el, d| {
                                            let el = el.relative().top(px(-d)).bg(theme::accent().opacity(0.18 * d));
                                            if d > 0.5 { el.border_color(theme::accent()).text_color(theme::accent()) } else { el }
                                        }))
                                    })),
                            )
                            .child(
                                div()
                                    .id(("live-close", i))
                                    .flex_none()
                                    .px_1()
                                    .text_xs()
                                    .cursor_pointer()
                                    .text_color(if closing { theme::danger() } else { theme::sidebar_dim() })
                                    .when(!closing, |d| d.invisible().group_hover(format!("live-row-{i}"), |d| d.visible()))
                                    .hover(|d| d.text_color(theme::danger()))
                                    .child(if closing { "Close?" } else { "×" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close_live(uid, cx)
                                    })),
                            )
                            .on_drag(LiveDrag(uid), {
                                let ghost = title.clone();
                                move |_, _, _, cx| cx.new(|_| RowGhost(ghost.clone()))
                            })
                            .drag_over::<LiveDrag>(|d, _, _, _| d.border_t_2().border_color(theme::accent()))
                            .on_drop(cx.listener(move |this, d: &LiveDrag, _, cx| this.move_live(d.0, uid, cx)))
                            .on_click(cx.listener(move |this, _, _, cx| this.switch_to(uid, cx)))
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_session_menu(e.position, sid.clone(), Some(uid), mtitle.clone(), cx)
                            }))
                    })),
            )
            .child(div().relative().mr(rems(-0.75)).flex_1().min_h_0().flex().flex_col().child(
                div()
                    .id("saved-scroll").track_scroll(&self.scrolls.saved)
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pr(rems(0.75))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().flex().items_center().gap_2().px_2().py_1p5().rounded(ui::radius(8.)).bg(theme::panel()).child(ui::glyph("⌕", 16., theme::sidebar_dim())).child(div().flex_1().min_w_0().child(self.search.clone())))
                    // The date headings below say enough when there is no message or filter to show here.
                    .children((searching || self.show_archived || self.drafts_only || shown.is_empty() || drafts_here > 0 || archived_here > 0).then(|| div().flex().items_center().justify_between().px_2().pt_2().text_xs().text_color(theme::sidebar_dim()).child(if searching && self.searching {
                        ui::loading("Searching").text_color(theme::sidebar_dim())
                    } else if !searching && !self.saved_loaded && shown.is_empty() {
                        ui::loading("Loading sessions").text_color(theme::sidebar_dim())
                    } else {
                        div().child(if searching {
                            if self.search_hits.is_empty() { "No matches".to_owned() } else { format!("{} matches, all folders", self.search_hits.len()) }
                        } else if self.show_archived {
                            "Archived sessions".to_owned()
                        } else if self.drafts_only && shown.is_empty() {
                            "No drafts here".to_owned()
                        } else if self.drafts_only {
                            "Sessions with a draft".to_owned()
                        } else if shown.is_empty() {
                            "No saved sessions here".to_owned()
                        } else {
                            "Recent sessions".to_owned()
                        })
                    }).child(div().flex().items_center().gap_2()
                        .children((!searching && !self.show_archived && (drafts_here > 0 || self.drafts_only)).then(|| {
                            div()
                                .id("saved-drafts-toggle")
                                .cursor_pointer()
                                .hover(|d| d.text_color(theme::accent()))
                                .child(ui::spaced_glyph(&if self.drafts_only { "← All".to_owned() } else { format!("Drafts ({drafts_here})") }, 12., if self.drafts_only { theme::accent() } else { theme::sidebar_dim() }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.drafts_only = !this.drafts_only;
                                    cx.notify();
                                }))
                        }))
                        .children((!searching && (archived_here > 0 || self.show_archived)).then(|| {
                            div()
                                .id("saved-archived-toggle")
                                .cursor_pointer()
                                .hover(|d| d.text_color(theme::accent()))
                                .child(ui::spaced_glyph(&if self.show_archived { "← Recent".to_owned() } else { format!("Archived ({archived_here})") }, 12., theme::sidebar_dim()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_archived = !this.show_archived;
                                    this.drafts_only = false;
                                    cx.notify();
                                }))
                        })))))
                    .children(shown.into_iter().zip(heads).enumerate().map(|(i, ((s, extra), head))| {
                        let info = s.clone();
                        let age = age(s.modified, now);
                        let title = self.state.display_title(&s.id, &s.title).to_owned();
                        if !self.rename_live && self.renaming.as_deref() == Some(s.id.as_str()) {
                            return headed(head, div()
                                .id(("saved", i))
                                .w_full()
                                .p_1p5()
                                .rounded(ui::radius(8.))
                                .bg(theme::panel())
                                .border_1()
                                .border_color(theme::accent())
                                .child(self.rename_composer.clone())
                                .child(div().text_xs().text_color(theme::sidebar_dim()).child("Enter saves, empty resets, Esc cancels")));
                        }
                        let (rid, rtitle) = (s.id.clone(), title.clone());
                        let (mid, mtitle) = (s.id.clone(), title.clone());
                        let dot = self.live_by_session_id(&s.id).and_then(|(st, unread)| Self::session_dot(st, unread));
                        let has_draft = self.drafts.get(&s.id).is_some();
                        let saved_agent = show_marks.then(|| saved_agent(&self.state, &s.id));
                        let retro = self.improve.is_suggested(&s.id);
                        // X8.1: which account this session ran under (numbers only), once there is more than one to tell apart.
                        // A ChatGPT session has a ChatGPT login instead, numbered as on the Accounts page.
                        let acct = if self.is_chatgpt(&s.id) {
                            (!self.state.codex_logins.is_empty()).then(|| vec![self.state.codex_login_of(&s.id) + 1])
                        } else {
                            (self.accounts.account_count() > 1).then(|| self.state.session_accounts(&s.id)).filter(|l| !l.is_empty())
                        };
                        let acct_label = acct.as_ref().map(|l| l.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join("→"));
                        // X8: pinned to an account, whatever account is active.
                        let pin = self.state.account_pin(&s.id).filter(|_| self.accounts.account_count() > 1);
                        let row = div()
                            .id(("saved", i))
                            .group(format!("saved-row-{i}"))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_1()
                            .rounded(ui::radius(8.))
                            .hover(|d| d.bg(theme::hover_bg()))
                            .when(!searching, |d| {
                                let (gid, tid, ghost) = (s.id.clone(), s.id.clone(), mtitle.clone());
                                d.on_drag(SavedDrag(gid), move |_, _, _, cx| cx.new(|_| RowGhost(ghost.clone())))
                                    .drag_over::<SavedDrag>(|d, _, _, _| d.border_t_2().border_color(theme::accent()))
                                    .on_drop(cx.listener(move |this, d: &SavedDrag, _, cx| this.move_saved(&d.0, &tid, cx)))
                            })
                            .child(
                                div()
                                    .id(("saved-open", i))
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_1()
                                    .cursor_pointer()
                                    .active(|d| d.opacity(0.7))
                                    .child(div().flex().items_center().gap_1p5().min_w_0().children(dot.map(|(c, pulse, tip)| div().id(("saved-dot", i)).flex_none().tooltip(ui::tip(tip)).child(ui::dot(("saved-dot-in", i), c, pulse)))).child(div().flex_1().min_w_0().truncate().text_sm().child(ui::ellipsis(title))).children(saved_agent.map(|a| div().id(("saved-agent", i)).flex_none().text_xs().text_color(theme::sidebar_dim()).tooltip(ui::tip(a.name())).child(agent_mark(a)))).children(acct_label.map(|l| div().id(("saved-acct", i)).flex_none().text_xs().text_color(theme::sidebar_dim()).tooltip(ui::tip("Account this session ran under")).child(l))).children(pin.map(|n| div().id(("saved-pin", i)).flex_none().text_xs().text_color(theme::accent()).tooltip(ui::tip_owned(format!("Pinned to account #{n}: runs on it whatever account is active"))).child(format!("◉{n}")))).children(retro.then(|| div().id(("saved-retro", i)).flex_none().tooltip(ui::tip("Retro suggested: this session had friction")).child(ui::glyph("↻", 13., theme::warn())))).children(has_draft.then(|| div().id(("saved-draft", i)).flex_none().text_xs().text_color(theme::sidebar_dim()).tooltip(ui::tip("Has an unsent draft")).child("✎"))))
                                    .children(extra.map(|e| div().truncate().text_xs().text_color(theme::sidebar_dim()).child(ui::ellipsis(e))))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.search.update(cx, |c, cx| c.clear(cx));
                                        this.open_saved(info.clone(), cx)
                                    })),
                            )
                            // The age, which gives way to the rename button while the row is hovered.
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .min_w(px(24.))
                                    .mr_1p5()
                                    .flex()
                                    .justify_end()
                                    .child(div().text_xs().text_color(theme::sidebar_dim()).group_hover(format!("saved-row-{i}"), |d| d.invisible()).child(age))
                                    .child(
                                        div()
                                            .id(("saved-rename", i))
                                            .absolute()
                                            .inset_0()
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .cursor_pointer()
                                            .invisible()
                                            .group_hover(format!("saved-row-{i}"), |d| d.visible())
                                            .child(ui::glyph("✎", 13., theme::sidebar_dim()))
                                            .on_click(cx.listener(move |this, _, w, cx| this.start_rename(rid.clone(), rtitle.clone(), w, cx))),
                                    ),
                            )
                            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_session_menu(e.position, Some(mid.clone()), None, mtitle.clone(), cx)
                            }));
                        headed(head, row)
                    }))
                    // Codex lists its threads a page at a time: the next page loads from the end of the list.
                    .children((!searching && !self.show_archived && self.codex_more).then(|| {
                        div()
                            .id("saved-codex-more")
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(ui::radius(8.))
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::hover_bg()))
                            .child(ui::spaced_glyph("Show older ChatGPT sessions", 12., theme::sidebar_dim()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.codex_limit += chatgpt_history::CODEX_PAGE;
                                this.refresh_saved(cx);
                            }))
                    }))
                    // Saved ChatGPT threads are asked of `codex`, which is not started until ChatGPT is used.
                    .children((!searching && self.offers_chatgpt_history()).then(|| {
                        div()
                            .id("saved-codex-show")
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(ui::radius(8.))
                            .cursor_pointer()
                            .hover(|d| d.bg(theme::hover_bg()))
                            .tooltip(ui::tip("Lists saved ChatGPT sessions, which starts Codex"))
                            .child(ui::spaced_glyph("Show ChatGPT sessions", 12., theme::sidebar_dim()))
                            .on_click(cx.listener(|this, _, _, cx| this.use_codex(cx)))
                    })),
            ).child(ui::scrollbar("saved", self.scrolls.saved.clone())))
            .child(self.page_buttons(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn ages_are_short_and_headings_appear_where_the_group_changes() {
        let now = std::time::UNIX_EPOCH + Duration::from_secs(100_000_000);
        let ago = |s: u64| age(now - Duration::from_secs(s), now);
        assert_eq!([ago(5), ago(300), ago(7_200), ago(3 * 86_400), ago(21 * 86_400), ago(800 * 86_400)], ["now", "5m", "2h", "3d", "3w", "2y"]);
        assert_eq!([day_group(10, 10), day_group(9, 10), day_group(3, 10), day_group(2, 10), day_group(0, 40)], [(0, "Today"), (1, "Yesterday"), (2, "Previous 7 days"), (3, "Previous 30 days"), (4, "Older")]);
        assert_eq!(headings(["Today", "Today", "Older"]), [Some("Today"), None, Some("Older")]);
    }

    #[test]
    fn agent_marks_show_only_with_two_agents() {
        use ccx_session::Agent::*;
        let both = vec!["claude".to_owned(), "codex".to_owned()];
        assert!(!show_agent_marks(&[], [Claude, Claude]));
        assert!(!show_agent_marks(&["claude".to_owned()], [Claude]));
        assert!(show_agent_marks(&both, [Claude]));
        assert!(show_agent_marks(&[], [Claude, Codex]));
        assert_ne!(agent_mark(Claude), agent_mark(Codex));
    }

    #[test]
    fn saved_rows_take_the_recorded_agent() {
        use ccx_session::Agent::*;
        let mut st = ccx_history::State::default();
        assert_eq!(saved_agent(&st, "old"), Claude);
        st.set_agent_key("x", "codex");
        assert_eq!(saved_agent(&st, "x"), Codex);
        assert_eq!(saved_agent_of(&st, "old"), None);
        st.agents.insert("y".into(), "nope".into());
        assert_eq!(saved_agent(&st, "y"), Claude, "an unknown key falls back to Claude");
    }
}
