//! The window: sidebar, transcript, the cards above the composer, the composer, and the panels.

use super::*;

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::stall::step("draw");
        let _frame = crate::frame_stats::time(crate::frame_stats::Span::Render);
        window.set_rem_size(ui::rem_size());
        // A looping animation drew last frame: schedule the next one on the display's vsync. A timer can't do this
        // evenly (Windows timers tick every ~15.6 ms, so a 16.6 ms timer lands on every second tick: ~30 fps).
        // Unfocused or minimized windows stop looping animations (spinners, glow, pulses): they sit frozen on the last
        // frame at zero frame cost, and the activation observer in `new` redraws when focus returns.
        let active = window.is_window_active();
        ui::set_window_active(active);
        // A frame that only redrew a child (the caret blink) reused the transcript's paint, so it didn't mark rows as
        // animated; leave the flag for the next real frame instead of dropping the animation chain.
        let blink_only = ui::take_blink_only() && !self.self_notified;
        self.self_notified = false;
        if !blink_only && ui::take_live() && active {
            window.request_animation_frame();
        }
        let b = window.bounds();
        self.hot.bounds = Some([f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)]);
        self.renders += 1;
        self.pump(cx);
        let _build = crate::stall::work("draw: build");
        self.ask_sync(cx);
        self.plan_sync(cx);
        if !self.first_frame_logged {
            self.first_frame_logged = true;
            // A restart after a rebuild waits for the old window, so its time says nothing about a start.
            if self.opts.bounds.is_none() {
                ccx_log::health::record(ccx_log::health::STARTUP, "", self.opts.started.elapsed().as_millis() as u64);
            }
            if self.opts.stats {
                eprintln!("[ccx] first frame {:?} after process start", self.opts.started.elapsed());
            }
        }
        self.link_files();
        let busy = self.busy();
        let title = self.title_for(&self.transcript, self.current_session_id());
        let title = if busy { format!("{title} (working) — ccx") } else { format!("{title} — ccx") };
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }

        self.composer.update(cx, |c, cx| c.set_queueing(busy, cx));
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
                .into_any_element()
        } else {
            let send = div()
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
                .when(ready, |d| d.bg(theme::accent()).text_color(theme::on_accent()).shadow(theme::glow(0.6)).hover(|s| s.shadow(theme::glow(1.0))))
                .when(!ready, |d| d.bg(theme::surface()).border_1().border_color(theme::border()).text_color(theme::dim()))
                .active(|s| s.opacity(0.75))
                .tooltip(ui::tip("Send  ·  Enter"))
                .child(ui::glyph("↑", 16., if ready { theme::on_accent() } else { theme::dim() }))
                .on_hover(cx.listener(|this, h: &bool, _, cx| this.set_hot_btn(("send", 0), *h, cx)))
                .on_click(cx.listener(|this, _, w, cx| {
                    let text = this.composer.read(cx).text().to_owned();
                    if !text.trim().is_empty() {
                        this.composer.update(cx, |c, cx| c.clear(cx));
                        this.send_typed(text, cx);
                    }
                    w.focus(&this.composer.focus_handle(cx));
                }));
            let (hot, fading) = self.btn_fx(("send", 0));
            ui::hover_fx(send, ["send-out", "send-in"], hot, fading, move |el, d| {
                let el = el.relative().top(px(-1.5 * d));
                if ready { el.opacity(1. - 0.12 * d) } else { el.text_color(theme::text().opacity(0.4 + 0.6 * d)).border_color(theme::accent().opacity(0.6 * d)) }
            })
        };
        // A local model has no plan limits, cost or usage tips, so none of that is shown.
        let local = self.is_local_model();
        let ctx_frac = if local { None } else { self.context_fraction() };
        let plan = if local { None } else { self.plan_usage_short() };
        self.refresh_tips();
        let tips = if local { Vec::new() } else { self.current_tips(cx) };
        let tip_count = tips.len();
        // The notification for tips waiting in the context panel.
        let tip_badge = (tip_count > 0).then(|| {
            let warn = tips.iter().any(|t| t.warn);
            let color = if warn { theme::warn() } else { theme::accent() };
            div().flex().items_center().gap_1().px_1p5().rounded_full().bg(color.opacity(0.15)).text_color(color).child(ui::glyph(if warn { "⚠" } else { "💡" }, 12., color)).child(if tip_count == 1 { "1 tip".to_owned() } else { format!("{tip_count} tips") })
        });
        // About how wide the meter is, with the gap before it: padding, the context bar, the plan limits, the tips badge.
        let meter_w = if ctx_frac.is_some() || plan.is_some() || tip_count > 0 {
            24.0 + if ctx_frac.is_some() { 80.0 } else { 0.0 } + plan.as_ref().map_or(0.0, |p| p.iter().map(|(s, _)| s.chars().count() as f32 * 6.0 + 12.0).sum()) + if tip_count > 0 { 62.0 } else { 0.0 }
        } else {
            0.0
        };
        let ctx_meter = (ctx_frac.is_some() || plan.is_some() || tip_count > 0).then(|| {
            div()
                .id("ctx-chip")
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(3.))
                .rounded(ui::radius(8.))
                .cursor_pointer()
                .text_xs()
                .hover(|s| s.bg(theme::hover_bg()))
                .tooltip(ui::tip(if tip_count > 0 { "Usage tips are waiting in the context panel  ·  opens them" } else { "Context window used, and the account's plan usage limits (each named by its window length)  ·  opens the panel" }))
                .children(ctx_frac.map(|f| {
                    div().flex().items_center().gap_1p5().text_color(ui::level_color(f64::from(f) * 100.0, theme::dim())).child(div().w(px(36.)).child(ui::bar(f, 4.))).child(format!("{:.0}%", f * 100.0))
                }))
                .children(ctx_frac.and(plan.as_ref()).map(|_| div().text_color(theme::border()).child("|")))
                .children(plan.into_iter().flatten().map(|(s, pct)| div().text_color(ui::level_color(pct, theme::dim())).child(s)))
                .children(tip_badge)
                .on_click(cx.listener(move |this, _, _, cx| if tip_count > 0 {
                    this.show_tips(cx)
                } else if !this.settings.context_open {
                    this.toggle_context(cx)
                }))
        });

        // Narrow windows shrink the side panels so the chat column keeps its scale (saved widths are untouched).
        let (sidebar_w, context_w) = crate::settings::fit_panels(
            f32::from(window.bounds().size.width) / ui::zoom(),
            self.settings.sidebar_w,
            self.settings.context_w,
            self.settings.sidebar_open,
            self.settings.context_open,
        );
        let sidebar = self.settings.sidebar_open.then(|| self.sidebar(sidebar_w, cx));
        let context = self.settings.context_open.then(|| self.context_panel(context_w, &tips, cx));
        let term_w = crate::settings::fit_terminal(
            f32::from(window.bounds().size.width) / ui::zoom(),
            if self.settings.sidebar_open { sidebar_w } else { 0.0 },
            if self.settings.context_open { context_w } else { 0.0 },
            self.settings.terminal_w,
        );
        // A plan waiting for review takes the terminal's place (and width) until it is answered.
        let dock = self.plan_panel(term_w, cx).or_else(|| self.terminal_panel(term_w, cx));
        // The chips' row: the composer column (24 px each side of the window column), less the box's padding and the
        // meter beside them.
        let column = f32::from(window.bounds().size.width) / ui::zoom()
            - if self.settings.sidebar_open { sidebar_w } else { 0.0 }
            - if self.settings.context_open { context_w } else { 0.0 }
            - if dock.is_some() { term_w } else { 0.0 };
        let chips_room = (column - 48.0).min(self.settings.width.px()) - 26.0 - meter_w;
        div()
            .size_full()
            .relative()
            .flex()
            .bg(theme::chat_bg())
            .text_color(theme::text())
            .text_sm()
            .font_family(ui::SANS)
            .on_action(cx.listener(|this, _: &Interrupt, w, cx| {
                if this.confirm_quit {
                    this.confirm_quit = false;
                    cx.notify();
                } else if this.hot.awaiting {
                    this.hot.awaiting = false;
                    cx.notify();
                } else if this.lightbox.take().is_some() {
                    cx.notify();
                } else if this.bg_view.as_ref().is_some_and(|v| v.uid == this.uid) {
                    this.close_bg_output(cx);
                } else if this.close_dialog(w, cx) {
                    // It covers the cards below, so it goes before them.
                } else if this.confirm_close == Some(this.uid) {
                    // Calls off a Ctrl+W on a busy session, and must not answer its card or stop its turn.
                    this.confirm_close = None;
                    cx.notify();
                } else if this.ask_showing() {
                    this.ask_decline(w, cx);
                } else if this.plan_showing() {
                    this.plan_escape(w, cx);
                } else if this.limit_card_open() {
                    this.limit_dismiss(cx);
                } else if this.session_menu.take().is_some() {
                    cx.notify();
                } else if this.env_editing.is_some() {
                    this.cancel_env_edit(cx);
                } else if this.renaming.take().is_some() {
                    this.rename_live = false;
                    cx.notify();
                } else if this.pop.take().is_some() {
                    cx.notify();
                } else if this.menu.take().is_some() {
                    this.composer.update(cx, |c, _| c.menu_open = false);
                    cx.notify();
                } else {
                    this.interrupt(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Quit, _, cx| this.request_quit(cx)))
            .on_action(cx.listener(|this, _: &Rebuild, _, cx| {
                if !this.cancel_rebuild(cx) {
                    this.rebuild(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSearch, w, cx| this.toggle_search(None, w, cx)))
            .on_action(cx.listener(|this, _: &ToggleSwitcher, w, cx| this.toggle_switcher(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleUsage, w, cx| {
                this.toggle_usage(cx);
                // It may have replaced a dialog whose input had the focus.
                w.focus(&this.composer.focus_handle(cx));
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_step(1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_step(-1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.set_zoom(100, cx)))
            .on_action(cx.listener(|this, _: &NextSession, _, cx| this.step_session(1, cx)))
            .on_action(cx.listener(|this, _: &PrevSession, _, cx| this.step_session(-1, cx)))
            .on_action(cx.listener(|this, _: &NextAttention, _, cx| this.jump_to_attention(cx)))
            .on_action(cx.listener(|this, _: &CloseSession, w, cx| this.close_focused(w, cx)))
            .on_action(cx.listener(|this, _: &CycleMode, _, cx| this.cycle_mode(cx)))
            .on_action(cx.listener(|this, _: &FocusComposer, w, cx| w.focus(&this.composer.focus_handle(cx))))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ToggleContext, _, cx| this.toggle_context(cx)))
            .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| this.toggle_terminal(w, cx)))
            .on_action(cx.listener(|this, _: &OpenPrompts, w, cx| this.open_prompts(w, cx)))
            .on_action(cx.listener(|this, _: &ToggleDictation, _, cx| this.toggle_dictation(cx)))
            .on_action(cx.listener(|this, _: &PermAllow, w, cx| this.perm_allow(w, cx)))
            .on_action(cx.listener(|this, _: &PermAllowSession, w, cx| this.perm_allow_session(w, cx)))
            .on_action(cx.listener(|this, _: &PermAlways, w, cx| this.perm_always(w, cx)))
            .on_action(cx.listener(|this, _: &PermDeny, w, cx| this.perm_deny(w, cx)))
            .on_action(cx.listener(|this, _: &PermDenyMessage, w, cx| this.perm_deny_message(w, cx)))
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
            // With an image open full size, Ctrl+C copies it, ahead of any text selected behind it.
            .capture_action(cx.listener(|this, _: &crate::composer::Copy, _, cx| {
                if let Some(image) = this.lightbox.as_ref().map(|lb| lb.image()) {
                    cx.stop_propagation();
                    this.copy_image(image, cx);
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
            .child(div().flex_1().min_h_0().w_full().relative().child(AnyView::from(self.transcript_view.clone()).cached(StyleRefinement::default().size_full())))
            .children(self.quit_banner(cx))
            .children(self.background_card(cx))
            .children(self.limit_banner(cx))
            .children(self.grace_banner())
            .children(self.handoff_card(cx))
            .children(self.check_card(cx))
            .children(self.route_banner(cx))
            .children(self.merge_ask_card(cx))
            .children(self.ask_modal(cx))
            .children(self.permission_bar(cx))
            .children(self.held_card(cx))
            .children(self.rewind_bar(cx))
            .children(self.edit_bar(cx))
            .children(self.outbox_view(cx))
            .children(self.pinned_task_card(cx))
            .children(self.menu_view(cx))
            .children(self.pop_view(cx))
            .children(self.account_pop(cx))
            .child(
                div().w_full().flex().justify_center().px_6().pt_4().pb_8().child(
                    div()
                        .w_full()
                        .max_w(px(self.settings.width.px()))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            // The message box: attachments, then attach / input / dictate / send on one row.
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded(ui::radius(16.))
                                .bg(theme::composer_bg())
                                .border_1()
                                .border_color(if focused { theme::accent().opacity(0.4) } else { theme::composer_border() })
                                .shadow(if focused { theme::glow_lifted(0.45) } else { theme::elevation(1) })
                                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add_attachments(paths.paths().iter().cloned(), cx)))
                                .children(self.attachment_chips(cx))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_end()
                                        .gap_1()
                                        .child(self.glyph_button_fx("attach", ui::icon_button_plain("attach", "+", false).mb(px(2.)).text_base().tooltip(ui::tip("Attach files  ·  or drop / paste")).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))), false, cx))
                                        .child(div().flex_1().min_w_0().min_h(px(32.)).flex().items_center().px_1().child(div().flex_1().min_w_0().child(self.composer.clone())))
                                        .child(self.glyph_button_fx(
                                            "dictate",
                                            ui::icon_button_plain("dictate", "", self.dictation.active())
                                                .mb(px(2.))
                                                .child(svg().path("icons/mic.svg").size(px(16.)).flex_none().text_color(if self.dictation.active() { theme::accent() } else { theme::dim() }))
                                                .tooltip(ui::tip(if self.dictation.active() { "Stop dictation  ·  Ctrl+Shift+D" } else { "Dictate  ·  Ctrl+Shift+D" }))
                                                .on_click(cx.listener(|this, _, _, cx| this.toggle_dictation(cx))),
                                            self.dictation.active(),
                                            cx,
                                        ))
                                        .child(action_button),
                                )
                                .children(self.dictation_line(cx)),
                        )
                        .child(
                            // Chips and the usage meter in their own box.
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded(ui::radius(16.))
                                .bg(theme::composer_bg())
                                .border_1()
                                .border_color(theme::composer_border())
                                .shadow(theme::elevation(1))
                                .child(div().flex_1().min_w_0().flex().child(self.status_chips(chips_room, cx)))
                                .children(ctx_meter),
                        ),
                ),
            )
            )
            .children(dock.is_some().then(|| self.resize_handle("rs-terminal", Resize::Terminal, cx)))
            .children(dock)
            .children(self.settings.context_open.then(|| self.resize_handle("rs-context", Resize::Context, cx)))
            .children(context)
            .children(self.settings_modal(cx))
            .children(self.bg_output_view(cx))
            .children(self.lightbox_view(window, cx))
            .children(self.usage_overlay(cx))
            .children(self.improve_overlay(cx))
            .children(self.git_page(cx))
            .children(self.workflows_page(cx))
            .children(self.accounts_page(cx))
            .children(self.prompts_page(cx))
            .children(self.branches_page(cx))
            .children(self.confirm_modal(cx))
            .children(self.rebuild_modal(cx))
            .children(self.search_overlay(cx))
            .children(self.switcher_overlay(cx))
            .children(self.toast_stack(cx))
    }
}

impl ChatView {
    /// Records which button the pointer is over; the one it left eases out.
    pub(super) fn set_hot_btn(&mut self, name: (&'static str, u64), hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.hot_btn = Some(name);
            self.cooled_btn = None;
        } else if self.hot_btn == Some(name) {
            self.hot_btn = None;
            self.cooled_btn = Some(name);
        }
        cx.notify();
    }

    /// (hovered, easing out) for a button.
    pub(super) fn btn_fx(&self, name: (&'static str, u64)) -> (bool, bool) {
        (self.hot_btn == Some(name), self.cooled_btn == Some(name))
    }

    /// A composer icon button whose hover look (background, colour, a small lift) eases in and out.
    fn glyph_button_fx(&self, name: &'static str, btn: Stateful<Div>, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let (hot, fading) = self.btn_fx((name, 0));
        let ids = if name == "attach" { ["attach-out", "attach-in"] } else { ["dictate-out", "dictate-in"] };
        let btn = btn.on_hover(cx.listener(move |this, h: &bool, _, cx| this.set_hot_btn((name, 0), *h, cx)));
        ui::hover_fx(btn, ids, hot, fading, move |el, d| {
            let el = el.relative().top(px(-1.5 * d)).text_color(theme::text().opacity(0.55 + 0.45 * d));
            if on { el } else { el.bg(theme::hover_bg().opacity(d)) }
        })
    }
}
