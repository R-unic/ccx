//! The background-tasks card above the composer, the task checklist card, and the window header.

use super::*;

/// "42s", "3m 05s", "2h 07m".
pub(super) fn format_elapsed(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        3600.. => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
        60.. => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{s}s"),
    }
}

/// The background card's title: agents are counted apart from other tasks.
fn background_title(agents: usize, others: usize) -> String {
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (agents, others) {
        (0, o) => count(o, "background task"),
        (a, 0) => format!("{} running", count(a, "agent")),
        (a, o) => format!("{} running  ·  {}", count(a, "agent"), count(o, "background task")),
    }
}

/// What "always" means for a ChatGPT session.
const CODEX_RULE_TIP: &str = "\"Always allow\" is Codex's own rule: it holds in every project, for commands that start this way.";

/// The suggestions the "for this session" button applies: Claude's all together, or the one Codex choice that lasts so long.
pub(super) fn for_session(s: &[Value]) -> &[Value] {
    if s.iter().any(|v| v["type"] == "codex") { codex_choice(s, "session").map_or(&[], std::slice::from_ref) } else { s }
}

impl ChatView {
    /// Elapsed time of the running turn ("42s", "3m 05s"), for the header.
    pub(super) fn turn_elapsed(&self) -> Option<String> {
        self.turn_started.filter(|_| self.busy()).map(|t| format_elapsed(t.elapsed()))
    }

    /// How long background task `task_id` has been running, if its start is known.
    pub(super) fn task_elapsed(&self, task_id: &str) -> Option<String> {
        self.transcript.background_since.get(task_id).map(|t| format_elapsed(t.elapsed().unwrap_or_default()))
    }

    /// Above the composer, like Claude Code's footer: the background tasks still running (Bash `run_in_background`,
    /// background agents). Shown whether or not a turn is running, since they outlive it. Static (no spinner): a task
    /// can run for hours and a looping animation would keep the window redrawing the whole time.
    pub(super) fn background_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        const SHOWN: usize = 3;
        let tasks = &self.transcript.background;
        if tasks.is_empty() {
            return None;
        }
        let n = tasks.len();
        // Agents first, so one is never hidden behind "and N more".
        let mut tasks: Vec<_> = tasks.iter().collect();
        tasks.sort_by_key(|t| bg_output::kind_label(&t.task_type) != "agent");
        let agents = tasks.iter().filter(|t| bg_output::kind_label(&t.task_type) == "agent").count();
        let head = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .text_color(theme::dim())
            .child(div().w(px(12.)).flex_none().child(ui::glyph(if agents > 0 { "⚇" } else { "◉" }, 12., theme::accent())))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(if agents > 0 { theme::accent() } else { theme::text() }).child(background_title(agents, n - agents)))
            .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(if self.busy() { "" } else { "running after the turn ended" })));
        let rows = tasks.into_iter().take(SHOWN).map(|t| {
            let id = t.task_id.clone();
            let stop = self.stop_task_button(format!("bg-stop-{id}"), &t.task_id, cx);
            div()
                .id(SharedString::from(format!("bg-task-{id}")))
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .rounded(ui::radius(6.))
                .cursor_pointer()
                .hover(|d| d.bg(theme::accent().opacity(0.08)))
                .tooltip(ui::tip_owned(if t.description.trim().is_empty() { "View output".to_string() } else { format!("View output\n{}", t.description.trim()) }))
                .on_click(cx.listener(move |this, _, _, cx| this.open_bg_output(&id, cx)))
                .child(div().w(px(12.)).flex_none())
                .child({
                    let kind = bg_output::kind_label(&t.task_type);
                    let color = if kind == "agent" { theme::accent() } else { theme::dim() };
                    div().flex_none().text_xs().text_color(color).font_family(ui::MONO).child(kind)
                })
                .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis({
                    // First line only: a multi-line command would otherwise stretch the row past one line.
                    let first = t.description.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
                    if first.is_empty() { t.task_id.clone() } else { first.to_string() }
                })))
                .children(self.task_elapsed(&t.task_id).map(|e| div().flex_none().text_xs().text_color(theme::dim()).child(e)))
                .child(div().flex_none().text_xs().text_color(theme::dim()).child("view ›"))
                .children(stop)
        }).collect::<Vec<_>>();
        let more = (n > SHOWN).then(|| div().pl(px(20.)).text_xs().text_color(theme::dim()).child(format!("and {} more", n - SHOWN)));
        Some(
            div().w_full().flex().justify_center().px_6().pb_1().child(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .max_h(px(130.))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px_3()
                    .py(px(7.))
                    .rounded(ui::radius(12.))
                    .bg(theme::card_bg())
                    .border_1()
                    .border_color(theme::accent().opacity(0.15))
                    .child(head)
                    .children(rows)
                    .children(more),
            ),
        )
    }

    /// Index of the list pinned above the composer: the newest one, while it is current.
    pub(super) fn pinned_list(&self) -> Option<usize> {
        self.task_lists.last().filter(|l| l.pinned()).map(|_| self.task_lists.len() - 1)
    }

    /// Re-read the task lists after the transcript changed. A card in the chat can sit far above the changed tail, so one
    /// that changed, appeared or left for the pinned spot is re-measured (the row at the top of the view is left alone:
    /// splicing it would jump, and it is measured anyway).
    pub(super) fn sync_task_lists(&mut self) {
        let was = self.pinned_list().map(|n| self.task_lists[n].at);
        let mut lists = crate::task_list::Checklist::all(&self.transcript.items);
        if self.turn_active || self.busy() {
            self.keep_list_pinned = false;
        }
        let idle = !self.keep_list_pinned && !self.busy() && !self.turn_active &&!super::has_running_work(&self.transcript) && crate::task_list::Checklist::ends_with_reply(&self.transcript.items);
        if let Some(l) = lists.last_mut() {
            l.settled = idle;
        }
        let old = std::mem::replace(&mut self.task_lists, lists);
        let now = self.pinned_list().map(|n| self.task_lists[n].at);
        for l in &self.task_lists {
            let moved = (was == Some(l.at)) != (now == Some(l.at));
            let changed = now != Some(l.at) && old.iter().any(|o| o.at == l.at && o.items != l.items);
            if moved || changed {
                if let Some(&row) = self.starts.get(l.at) {
                    if row < self.list.item_count() && self.list.logical_scroll_top().item_ix != row {
                        self.list.splice(row..row + 1, 1);
                    }
                }
            }
        }
    }

    /// The card of a list that is over, in the chat where Claude started it.
    pub(super) fn task_card(&self, item_ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let n = self.task_lists.binary_search_by_key(&item_ix, |l| l.at).ok()?;
        (self.pinned_list() != Some(n)).then(|| self.checklist(n, false, cx))
    }

    /// The current list, held above the composer and updated in place.
    pub(super) fn pinned_task_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let card = self.checklist(self.pinned_list()?, true, cx);
        Some(div().w_full().flex().justify_center().px_6().pt_1().child(div().w_full().max_w(px(self.settings.width.px())).child(card)))
    }

    /// Whether something is still working through the current list: a turn, or a background task, whose end (and the
    /// moment after it) brings a turn of its own.
    pub(super) fn tasks_working(&self) -> bool {
        self.busy() || self.transcript.background_busy()
    }

    /// One collapsible checklist.
    fn checklist(&self, n: usize, pinned: bool, cx: &mut Context<Self>) -> AnyElement {
        let list = &self.task_lists[n];
        let item_ix = list.at;
        let (done, total) = (list.done(), list.items.len());
        // Only the newest list can still be worked on.
        let latest = n + 1 == self.task_lists.len();
        let waiting = latest && self.agent_waits();
        let running = latest && list.open() && self.tasks_working() && !waiting;
        let collapsed = self.tasks_collapsed.contains(&item_ix);
        let folded = list.foldable();
        let unfolded = self.tasks_unfolded.contains(&item_ix);
        let (label, mark, color) = if done == total {
            ("Tasks".to_owned(), "✓", theme::ok())
        } else if running {
            let current = list.items.iter().find(|(s, _)| s == "in_progress").map_or("Tasks", |(_, t)| t.as_str());
            (format!("{current}…"), "◐", theme::accent())
        } else if list.cancelled {
            ("Stopped".to_owned(), "◐", theme::dim())
        } else if list.settled {
            ("Left open".to_owned(), "◐", theme::dim())
        } else if latest {
            ("Paused".to_owned(), "◐", theme::warn())
        } else {
            ("Tasks".to_owned(), "◐", theme::dim())
        };
        let head = div()
            .id(("task-head", item_ix))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py(px(7.))
            .cursor_pointer()
            .child(if running { ui::spinner(("task-spin", item_ix), theme::accent()).into_any_element() } else { div().w(px(12.)).flex_none().child(ui::glyph(mark, 12., color)).into_any_element() })
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(if waiting { theme::warn() } else { theme::text() }).child(ui::ellipsis(label)))
            .child(div().flex_none().text_xs().text_color(theme::dim()).child(format!("{done} of {total} done")))
            .child(div().flex_none().w(px(10.)).text_xs().text_color(theme::dim()).child(ui::glyph(if collapsed { "▸" } else { "▾" }, 10., theme::dim())))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.tasks_collapsed.remove(&item_ix) {
                    this.tasks_collapsed.insert(item_ix);
                }
                this.task_card_resized(item_ix, pinned);
                cx.notify();
            }));
        // The line that stands for the finished tasks folded away, and opens or closes them.
        let fold = (folded > 0).then(|| {
            div()
                .id(("task-fold", item_ix))
                .debug_selector(|| "task-fold".into())
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(theme::dim())
                .cursor_pointer()
                .child(div().w(px(14.)).flex_none().child(ui::glyph(if unfolded { "▾" } else { "▸" }, 10., theme::dim())))
                .child(if unfolded { "Hide earlier done".to_owned() } else { format!("{folded} earlier done") })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.tasks_unfolded.remove(&item_ix) {
                        this.tasks_unfolded.insert(item_ix);
                    }
                    this.task_card_resized(item_ix, pinned);
                    cx.notify();
                }))
        });
        let body = (!collapsed).then(|| {
            // Pinned, a long list scrolls instead of squeezing the chat.
            div().id(("task-body", item_ix)).when(pinned, |d| d.max_h(px(200.)).overflow_y_scroll()).flex().flex_col().gap(px(5.)).px_3().pt_1().pb_2p5().border_t_1().border_color(theme::card_border()).children(fold).children(list.items.iter().enumerate().skip(if unfolded { 0 } else { folded }).map(|(i, (st, text))| {
                let (mark, text_el): (AnyElement, Div) = match st.as_str() {
                    "completed" => (div().w(px(14.)).flex_none().child(ui::glyph("✓", 13., theme::ok())).into_any_element(), div().text_color(theme::dim()).line_through().child(text.clone())),
                    "in_progress" if running => (div().w(px(14.)).flex_none().child(ui::spinner(("task-item-spin", item_ix * 1000 + i), theme::accent())).into_any_element(), div().font_weight(FontWeight::MEDIUM).child(text.clone())),
                    "in_progress" => (div().w(px(14.)).flex_none().child(ui::glyph("◐", 13., theme::accent())).into_any_element(), div().font_weight(FontWeight::MEDIUM).child(text.clone())),
                    // Started, then left for another task.
                    "set_aside" => (div().w(px(14.)).flex_none().child(ui::glyph("◐", 13., theme::dim())).into_any_element(), div().text_color(theme::text()).child(text.clone())),
                    _ => (div().w(px(14.)).flex_none().child(ui::glyph("○", 13., theme::dim())).into_any_element(), div().text_color(theme::text()).child(text.clone())),
                };
                // The mark's box is one text line tall and centres the mark, so it lines up with the first line when the text wraps.
                let line = rems(1.25);
                div()
                    .flex()
                    .flex_none()
                    .items_start()
                    .gap_2()
                    .text_sm()
                    .line_height(line)
                    .child(div().flex_none().h(line).flex().items_center().child(mark))
                    .child(text_el.flex_1().min_w_0())
            }))
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(ui::radius(12.))
            .overflow_hidden()
            .bg(theme::card_bg())
            .border_1()
            .border_color(theme::accent().opacity(if running { 0.35 } else { 0.15 }))
            .child(head)
            .children(body)
            .into_any_element()
    }

    /// A task card's height changed: a pinned one takes room from the chat, one in the chat is a row of it.
    fn task_card_resized(&self, item_ix: usize, pinned: bool) {
        if pinned {
            // Stay at the bottom if we were there.
            if self.at_bottom() {
                self.list.scroll_to(ListOffset { item_ix: usize::MAX, offset_in_item: px(0.) });
            }
        } else {
            let r = self.starts[item_ix];
            rows::splice_keeping_top(&self.list, r..r + 1, 1);
        }
    }

    /// The agent is stopped on the person. Not while it works on beside a question it asked without waiting.
    fn agent_waits(&self) -> bool {
        let p = &self.transcript.permissions;
        !p.is_empty() && !(self.busy() && p.iter().all(|p| p.is_offer()))
    }

    /// What the session is doing right now, for the top bar while busy.
    pub(super) fn activity_label(&self) -> String {
        if self.agent_waits() {
            return "Waiting for approval".into();
        }
        if self.transcript.status == "compacting" {
            return "Compacting context".into();
        }
        match self.transcript.items.last() {
            Some(Item::Thinking { .. }) => "Thinking".into(),
            Some(Item::Tool(t)) if t.status == ToolStatus::Running => format!("Running {}", t.name),
            Some(Item::Text { .. }) => "Writing".into(),
            _ => "Working".into(),
        }
    }

    pub(super) fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let env = crate::no_folder::label(&self.cwd);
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
                            .child(div().pl_1().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(title)))
                            .children(self.branch_chip(cx))
                            .when(!self.settings.sidebar_open, |d| d.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(theme::card_bg())
                                    .border_1()
                                    .border_color(theme::card_border())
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
                            .children((busy && !self.agent_waits()).then(|| {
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
                            .children(self.settings.terminal.then(|| ui::icon_button("hdr-terminal", ">_", self.terminal_open).tooltip(ui::tip("Terminal  ·  Ctrl+`")).on_click(cx.listener(|this, _, w, cx| this.toggle_terminal(w, cx)))))
                            .child(ui::icon_button("hdr-context", "◫", self.settings.context_open).tooltip(ui::tip("Context panel  ·  Ctrl+Shift+B")).on_click(cx.listener(|this, _, _, cx| this.toggle_context(cx))))
                            .child(ui::icon_button("hdr-settings", "⚙", self.settings_open).tooltip(ui::tip("Settings  ·  Ctrl+,")).on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)))),
                    ),
            )
            .child(div().w_full().h(px(2.)).relative().child(div().absolute().bottom_0().w_full().h(px(1.)).bg(theme::border())).children(busy.then(|| ui::activity_bar("hdr-activity"))))
    }

    /// "N waiting for you", shown whenever a permission is pending, wherever the transcript is scrolled to.
    pub(super) fn pending_badge(&self) -> Option<Div> {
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
                .child(format!("{n} waiting for you"))
        })
    }

    /// The "always allow" rule for the first waiting permission, if one applies.
    fn always_suggestion(&self) -> Option<ccx_config::rules::Suggestion> {
        // Claude Code's own rule files: Codex never reads them and offers its own rule instead (`codex_choice`).
        let p = self.transcript.permissions.first().filter(|_| self.agent == ccx_session::Agent::Claude)?;
        (!matches!(p.tool_name.as_str(), "AskUserQuestion" | "ExitPlanMode") && !crate::term_mcp::is_write_tool(&p.tool_name)).then(|| ccx_config::rules::suggest(&p.tool_name, &p.input)).flatten()
    }

    /// True while the permission card is on screen, so its shortcuts act only then.
    fn perm_card_showing(&self) -> bool {
        !self.transcript.permissions.is_empty() && !self.ask_showing() && !self.plan_showing()
    }

    pub(super) fn perm_allow(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.perm_card_showing() {
            return;
        }
        self.answer_permission(Decision::Allow, cx);
        w.focus(&self.composer.focus_handle(cx));
    }

    pub(super) fn perm_allow_session(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.perm_card_showing() || self.transcript.permissions.first().is_none_or(|p| for_session(&p.suggestions).is_empty()) {
            return;
        }
        self.answer_permission(Decision::AllowForSession, cx);
        w.focus(&self.composer.focus_handle(cx));
    }

    pub(super) fn perm_always(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.perm_card_showing() {
            return;
        }
        if self.transcript.permissions.first().is_some_and(|p| codex_choice(&p.suggestions, "always").is_some()) {
            self.answer_permission(Decision::AllowAlways, cx);
            return w.focus(&self.composer.focus_handle(cx));
        }
        let Some(s) = self.always_suggestion() else { return };
        match self.always_allow(&s.rule, cx) {
            Ok(()) => {
                self.transcript.push_notice(Notice::Info(format!("Always allowed in this folder: {} ({}). Undo it in Settings > Permissions.", s.rule, s.covers)));
                self.answer_permission(Decision::Allow, cx);
            }
            Err(e) => self.toast(Notice::Error(format!("Could not save the rule: {e}"))),
        }
        w.focus(&self.composer.focus_handle(cx));
    }

    pub(super) fn perm_deny(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.perm_card_showing() {
            return;
        }
        self.answer_permission(Decision::Deny(String::new()), cx);
        w.focus(&self.composer.focus_handle(cx));
    }

    pub(super) fn perm_deny_message(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.perm_card_showing() {
            return;
        }
        self.deny_open = !self.deny_open;
        let ask = format!("Tell {} what to do instead", self.agent.name());
        self.deny_composer.update(cx, |c, cx| c.set_placeholder(ask, cx));
        let h = if self.deny_open { self.deny_composer.focus_handle(cx) } else { self.composer.focus_handle(cx) };
        w.focus(&h);
        cx.notify();
    }

    pub(super) fn permission_bar(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.ask_showing() || self.plan_showing() {
            return None;
        }
        let p = self.transcript.permissions.first()?.clone();
        self.note_prompted(&p.tool_use_id);
        let more = self.transcript.permissions.len() - 1;
        let preview = self.preview(&p.tool_use_id, &p.tool_name, &p.input);
        // A message's body already names who it goes to.
        let summary = if tool_card::is_message(&p.tool_name) { String::new() } else { ccx_session::transcript::summarize(&p.tool_name, Some(&p.input)) };
        let risk = ccx_session::transcript::risk_note(&p.tool_name, Some(&p.input));
        let session = for_session(&p.suggestions);
        let session_label = (!session.is_empty()).then(|| suggestions_label(session));
        let (glyph, gcolor) = tool_glyph(&p.tool_name);
        let mut buttons = div().flex().flex_wrap().items_center().gap_2().child(ui::button("perm-allow", "Allow", Kind::Primary).child(ui::kbd_on_accent("Alt+Y")).on_click(cx.listener(|this, _, w, cx| this.perm_allow(w, cx))));
        if let Some(l) = session_label {
            buttons = buttons.child(ui::button("perm-session", l, Kind::Secondary).child(ui::kbd("Alt+S")).on_click(cx.listener(|this, _, w, cx| this.perm_allow_session(w, cx))));
        }
        let codex_rule = codex_choice(&p.suggestions, "always");
        if let Some(l) = codex_rule.map(|r| suggestions_label(std::slice::from_ref(r))) {
            buttons = buttons.child(ui::button("perm-always", l, Kind::Secondary).child(ui::kbd("Alt+A")).tooltip(ui::tip(CODEX_RULE_TIP)).on_click(cx.listener(|this, _, w, cx| this.perm_always(w, cx))));
        }
        let always = self.always_suggestion();
        if let Some(s) = always.clone() {
            buttons = buttons.child(ui::button("perm-always", "Always allow in this folder", Kind::Secondary).child(ui::kbd("Alt+A")).tooltip(ui::tip_owned(format!("Writes {} to .claude/settings.local.json ({})", s.rule, s.covers))).on_click(cx.listener(|this, _, w, cx| this.perm_always(w, cx))));
        }
        buttons = buttons
            .child(ui::button("perm-deny", "Don't allow", Kind::Danger).child(ui::kbd("Alt+N")).on_click(cx.listener(|this, _, w, cx| this.perm_deny(w, cx))))
            .child(ui::button("perm-deny-msg", if self.deny_open { "Cancel".to_owned() } else { format!("Tell {} what to do instead", self.agent.name()) }, Kind::Ghost).child(ui::kbd("Alt+M")).on_click(cx.listener(|this, _, w, cx| this.perm_deny_message(w, cx))));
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
                        .child(ui::glyph(glyph, 16., gcolor))
                        .child(div().id(ElementId::Name(format!("perm-title-{}", p.request_id).into())).min_w_0().font_weight(FontWeight::SEMIBOLD).tooltip(ui::tip_owned(format!("Tool: {}", p.tool_name))).child(ccx_session::transcript::permission_title(self.agent.name(), &p.tool_name, Some(&p.input))))
                        .children((more > 0).then(|| div().px_2().rounded_full().bg(theme::surface()).text_xs().text_color(theme::dim()).child(format!("+{more} more waiting"))))
                        .child(div().flex_1()),
                )
                .children(risk.map(|r| div().text_xs().text_color(theme::warn()).child(r)))
                .children(always.map(|s| div().text_xs().text_color(theme::dim()).child(format!("\"Always allow\" remembers this for this folder: {}. Undo it in Settings > Permissions.", s.covers))))
                .children(codex_rule.map(|_| div().text_xs().text_color(theme::dim()).child(CODEX_RULE_TIP)))
                .children(p.decision_reason.clone().map(|r| div().text_xs().text_color(theme::dim()).child(r)))
                .children((preview.is_none() && !summary.is_empty()).then(|| div().text_xs().font_family(ui::MONO).text_color(theme::dim()).child(summary)))
                .child(div().id(ElementId::Name(format!("perm-body-{}", p.request_id).into())).max_h(px(260.)).overflow_y_scroll().child(tool_card::input_body(&p.request_id, &p.tool_name, Some(&p.input), preview.as_deref())))
                .child(buttons)
                .children(self.deny_open.then(|| div().w_full().px_3().py_2().rounded(ui::radius(8.)).bg(theme::code_bg()).border_1().border_color(theme::border()).child(self.deny_composer.clone()))),
        ))
    }
}
