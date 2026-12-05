//! The settings modal and the window settings it changes (zoom, frame rate, width).

use super::*;

impl ChatView {
    pub(super) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        self.pop = None;
        self.settings_search.update(cx, |c, cx| c.clear(cx));
        cx.notify();
    }

    /// Set the UI zoom (percent). Row heights change, so every transcript list is measured again, keeping the
    /// visible one at the same item.
    pub(super) fn set_zoom(&mut self, pct: u32, cx: &mut Context<Self>) {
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

    pub(super) fn zoom_step(&mut self, dir: i32, cx: &mut Context<Self>) {
        let step = crate::settings::ZOOM.2 as i32;
        self.set_zoom((self.settings.zoom as i32 + dir * step).max(0) as u32, cx);
    }

    pub(super) fn set_fps(&mut self, fps: u32, cx: &mut Context<Self>) {
        self.settings.fps = fps;
        ui::set_fps(fps);
        self.settings.save();
        cx.notify();
    }

    pub(super) fn set_width(&mut self, w: crate::settings::Width, cx: &mut Context<Self>) {
        self.settings.width = w;
        self.settings.save();
        cx.notify();
    }

    /// Settings modal: left nav (only Appearance has content yet) with a search box, rows of label + description + control.
    pub(super) fn settings_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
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
}
