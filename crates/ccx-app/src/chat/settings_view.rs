//! The settings modal and the window settings it changes (zoom, frame rate, width).

use super::*;

/// Nav order of the settings modal (`NAV_GROUPS` flattened).
pub(super) const SETTINGS_PAGES: [SettingsPage; 12] = [
    SettingsPage::Appearance,
    SettingsPage::Window,
    SettingsPage::Notifications,
    SettingsPage::Code,
    SettingsPage::Accounts,
    SettingsPage::Usage,
    SettingsPage::Permissions,
    SettingsPage::Extensions,
    SettingsPage::Plugins,
    SettingsPage::Privacy,
    SettingsPage::Help,
    SettingsPage::About,
];

/// The nav's headings, each with how many of `SETTINGS_PAGES` sit under it.
const NAV_GROUPS: [(&str, usize); 4] = [("General", 3), ("{agent}", 4), ("Extend", 2), ("ccx", 3)];

/// The heading of the card that starts at the row labelled `label`. Other rows stay in the card above them.
pub(super) fn section_start(page: SettingsPage, label: &str) -> Option<&'static str> {
    use SettingsPage::*;
    Some(match (page, label) {
        (Appearance, "Theme") => "Colours",
        (Appearance, "Theme file") => "Theme file",
        (Appearance, "Zoom") => "Size and layout",
        (Appearance, "12-hour clock") => "Time",
        (Appearance, "Entrance animations") => "Motion",
        (Window, "Close button") => "Tray",
        (Window, "Discord Rich Presence") => "Discord",
        (Window, "New session from Remote Control (experimental)") => "Remote Control",
        (Notifications, "Notify when {agent} finishes") => "Notifications",
        (Code, "Default model") => "New sessions",
        (Code, "Live session limit") => "Sessions",
        (Code, "Short skill list") => "Context size",
        (Code, "Efficiency guidance") => "Replies and composer",
        (Code, "Environment variables") => "Environment",
        (Accounts, "Check every") => "Auto-switch",
        (Accounts, "This folder prefers") => "This folder",
        (Accounts, "Reset to cswap defaults") => "Reset",
        (Usage, "Token history") => "History and search",
        (Usage, "Plan limits") => "Limits and current session",
        (Permissions, "Add a rule") => "New rule",
        (Permissions, "Mode and problems" | "Recent calls that ran without asking") => "Activity",
        (Permissions, "Deny") => "Rules",
        (Extensions, "Add or change") => "Manage",
        (Extensions, "Instructions cost") => "Instructions",
        (Extensions, "Skills on disk") => "Skills, hooks and servers",
        (Plugins, "Nothing loaded yet" | "Plugins") => "Loaded in this session",
        (Plugins, "Tools") => "Tools and output",
        (Privacy, "Stored by ccx") => "On this computer",
        (Privacy, "Credentials") => "Credentials and telemetry",
        (Privacy, "Link previews") => "Network",
        (Help, "Keyboard shortcuts") => "Using ccx",
        (Help, "Editing settings.json") => "Configuration",
        (Help, "Documentation") => "More",
        (About, "ccx") => "Versions",
        (About, "Keep {cli}, cswap and ccx updated") => "Updates",
        (About, "Settings file") => "Files",
        (About, "Legal notices") => "Legal",
        _ => return None,
    })
}

/// Small dim heading over a nav group or a card.
fn heading(text: &str) -> Div {
    div().px_2().text_xs().font_weight(FontWeight::BOLD).text_color(theme::dim()).child(ccx_session::agent::expand(text).to_uppercase())
}

fn setting_row(label: &str, desc: &str, ctl: AnyElement) -> Div {
    // `{agent}`, `{cli}` and `{product}` are the active agent's wording (`ccx_session::agent`).
    let (label, desc) = (ccx_session::agent::expand(label), ccx_session::agent::expand(desc));
    div()
        .flex()
        .items_center()
        .flex_wrap()
        .justify_between()
        .gap_x_6()
        .gap_y_2()
        .px_4()
        .py_3()
        // The text keeps a readable minimum width; a wide control wraps below it instead of squeezing it.
        .child(div().flex_1().min_w(px(260.)).flex().flex_col().gap_0p5().child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(label)).child(div().text_xs().text_color(theme::dim()).child(desc)))
        .child(div().flex_none().max_w_full().child(ctl))
}

/// One titled card per section, its rows split by hairlines. A search keeps only matching rows (a page or section
/// name matches all of its rows), drops cards left empty and names the page in each heading.
fn section_cards(page: SettingsPage, rows: Vec<(&'static str, &'static str, AnyElement)>, q: &str) -> Vec<AnyElement> {
    let mut sections: Vec<(&'static str, Vec<Div>)> = Vec::new();
    let mut title = "";
    for (label, desc, ctl) in rows {
        title = section_start(page, label).unwrap_or(title);
        if !q.is_empty() && ![page_title(page), title, label, desc].iter().any(|t| ccx_session::agent::expand(t).to_lowercase().contains(q)) {
            continue;
        }
        let row = setting_row(label, desc, ctl);
        match sections.last_mut() {
            Some((t, list)) if *t == title => list.push(row.border_t_1().border_color(theme::divider())),
            _ => sections.push((title, vec![row])),
        }
    }
    sections
        .into_iter()
        .map(|(title, list)| {
            let title = if q.is_empty() { title.to_owned() } else { format!("{} · {title}", page_title(page)) };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_7()
                .child(heading(&title))
                .child(div().flex().flex_col().rounded(ui::radius(12.)).bg(theme::card_bg()).border_1().border_color(theme::card_border()).children(list))
                .into_any_element()
        })
        .collect()
}

/// The settings reference section that covers a page (GitHub heading anchors in `docs/settings.md`).
fn docs_url(p: SettingsPage) -> String {
    let anchor = match p {
        SettingsPage::Appearance => "theme-file",
        SettingsPage::Accounts => "settingsjson",
        SettingsPage::Window => "discord-rich-presence",
        SettingsPage::Help => "keyboard-shortcuts",
        SettingsPage::About => "where-things-live",
        _ => "settings-pages-ctrl",
    };
    format!("https://github.com/R-unic/ccx/blob/master/docs/settings.md#{anchor}")
}

fn page_title(p: SettingsPage) -> &'static str {
    match p {
        SettingsPage::Appearance => "Appearance",
        SettingsPage::Accounts => "Accounts",
        SettingsPage::Window => "Window",
        SettingsPage::Usage => "Usage",
        SettingsPage::Notifications => "Notifications",
        SettingsPage::Privacy => "Privacy",
        SettingsPage::Plugins => "Plugins",
        SettingsPage::Permissions => "Permissions",
        SettingsPage::Extensions => "Extensions",
        SettingsPage::Code => "Code",
        SettingsPage::Help => "Help",
        SettingsPage::About => "About",
    }
}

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

    /// Apply the look settings and measure every transcript list again (spacing and text size change row heights).
    pub(super) fn apply_look(&mut self, cx: &mut Context<Self>) {
        self.settings.apply_look();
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
        if self.settings.width == w {
            return;
        }
        self.settings.width = w;
        self.settings.save();
        cx.notify();
    }

    /// Settings modal: left nav with a search box, rows of label + description + control.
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
        // A slider made of one hit cell per step: press or drag across cells to pick one.
        use crate::settings::Width;
        let cur = self.settings.width;
        let cells = (Width::MAX - Width::MIN) / Width::STEP + 1;
        let width_ctl = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div().flex().w(px(220.)).h(px(22.)).items_center().children((0..cells).map(|i| {
                    let w = Width(Width::MIN + i * Width::STEP);
                    let (filled, thumb) = (w.0 <= cur.0, w == cur);
                    div()
                        .id(("set-width-step", i as usize))
                        .flex_1()
                        .h_full()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .child(div().w_full().h(px(if thumb { 14. } else { 4. })).rounded_full().bg(if filled { theme::accent() } else { theme::border() }))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |t, _: &MouseDownEvent, _, cx| t.set_width(w, cx)))
                        .on_mouse_move(cx.listener(move |t, ev: &MouseMoveEvent, _, cx| {
                            if ev.pressed_button == Some(MouseButton::Left) {
                                t.set_width(w, cx);
                            }
                        }))
                })),
            )
            .child(div().w(px(64.)).font_family(ui::MONO).child(format!("{} px", cur.0)));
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
        let stepper = |id: &'static str, val: u32, lo: u32, hi: u32, cx: &mut Context<Self>, set: fn(&mut crate::settings::Settings, u32)| {
            let dn = cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                set(&mut t.settings, val.saturating_sub(1).clamp(lo, hi));
                t.apply_look(cx);
            });
            let up = cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                set(&mut t.settings, (val + 1).clamp(lo, hi));
                t.apply_look(cx);
            });
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(ui::icon_button((id, 0usize), "−", false).on_click(dn))
                .child(div().w(px(44.)).flex().justify_center().text_sm().child(format!("{val} px")))
                .child(ui::icon_button((id, 1usize), "+", false).on_click(up))
        };
        let ui_font_ctl = stepper("set-ui-font", self.settings.ui_font, crate::settings::UI_FONT.0, crate::settings::UI_FONT.1, cx, |s, v| s.ui_font = v);
        let code_font_ctl = stepper("set-code-font", self.settings.code_font, crate::settings::CODE_FONT.0, crate::settings::CODE_FONT.1, cx, |s, v| s.code_font = v);
        let density_ctl = ui::segmented(
            crate::settings::DENSITY.iter().enumerate().map(|(i, _)| (["set-dens-0", "set-dens-1", "set-dens-2"][i], ["Compact", "Normal", "Roomy"][i], self.settings.density == i as u32)).collect(),
            false,
            |i| {
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                    t.settings.density = i as u32;
                    t.apply_look(cx);
                }))
            },
        );
        let radius_ctl = ui::segmented(
            crate::settings::RADIUS.iter().enumerate().map(|(i, r)| (["set-rad-0", "set-rad-1", "set-rad-2", "set-rad-3", "set-rad-4"][i], ["Square", "Subtle", "Default", "Round", "Rounder"][i], self.settings.corner_radius == *r)).collect(),
            false,
            |i| {
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                    t.settings.corner_radius = crate::settings::RADIUS[i];
                    t.apply_look(cx);
                }))
            },
        );
        let anim_ctl = ui::toggle("set-anim", self.settings.animations).on_click(cx.listener(|t, _, _, cx| {
            t.settings.animations = !t.settings.animations;
            t.apply_look(cx);
        }));
        let clock_ctl = ui::toggle("set-twelve-hour", self.settings.twelve_hour).on_click(cx.listener(|t, _, _, cx| {
            t.settings.twelve_hour = !t.settings.twelve_hour;
            t.apply_look(cx);
        }));
        let open = self.settings.context_open;
        let panel_ctl = ui::toggle("set-ctx", open).on_click(cx.listener(|t, _, _, cx| t.toggle_context(cx)));
        let low = crate::theme_file::low_contrast();
        let low_ctl = ui::toggle("set-lowcontrast", low).on_click(cx.listener(move |t, _, _, cx| t.set_low_contrast(!low, cx)));
        let current = crate::theme_file::accent();
        let swatches = div().flex().flex_wrap().justify_end().gap_1p5().max_w(px(222.)).children(crate::theme_file::PRESETS.iter().enumerate().map(|(i, (name, rgb))| {
            let (name, rgb) = (*name, *rgb);
            let on = current == Some(rgb) || (current.is_none() && i == 0);
            div()
                .id(("set-accent", i))
                .size(px(22.))
                .rounded_full()
                .bg(gpui::rgb(rgb))
                .cursor_pointer()
                .border_2()
                .border_color(if on { theme::text() } else { theme::border() })
                .hover(|s| s.opacity(0.85))
                .tooltip(ui::tip(name))
                .on_click(cx.listener(move |t, _, _, cx| t.set_accent((i != 0).then_some(rgb), cx)))
        }));
        let file_ctl = div()
            .flex()
            .gap_2()
            .child(ui::button("set-theme-open", "Show file", ui::Kind::Secondary).text_xs().on_click(cx.listener(|_, _, _, _| {
                if let Some(p) = crate::theme_file::path() {
                    // The file may not exist yet: open its folder then.
                    ccx_tray::files::reveal(&p).or_else(|_| p.parent().map_or(Ok(()), ccx_tray::files::reveal)).ok();
                }
            })))
            .child(ui::button("set-theme-reset", "Reset", ui::Kind::Ghost).text_xs().when(current.is_none(), |b| b.opacity(0.5)).on_click(cx.listener(|t, _, _, cx| t.reset_theme(cx))));
        let saved = crate::theme_store::list();
        let can_undo = crate::theme_store::can_undo();
        let active = crate::theme_store::active();
        let saved_ctl = div()
            .flex()
            .flex_col()
            .items_end()
            .gap_1()
            .children(saved.iter().enumerate().map(|(i, n)| {
                let (a, d, c) = (n.clone(), n.clone(), n.clone());
                let label = if active.as_deref() == Some(n.as_str()) { format!("● {n}") } else { n.clone() };
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ui::button(("set-theme-apply", i), label, ui::Kind::Secondary).text_xs().tooltip(ui::tip("Apply this theme")).on_click(cx.listener(move |t, _, _, cx| t.apply_saved_theme(&a, cx))))
                    .child(ui::icon_button(("set-theme-copy", i), "⧉", false).tooltip(ui::tip("Copy this theme's JSON to share")).on_click(move |_, _, cx| {
                        if let Some(t) = crate::theme_store::export(&c) {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(t));
                        }
                    }))
                    .child(ui::icon_button(("set-theme-del", i), "×", false).tooltip(ui::tip("Delete this saved theme")).on_click(cx.listener(move |_, _, _, cx| {
                        crate::theme_store::delete(&d);
                        cx.notify();
                    })))
            }))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(ui::button("set-theme-save", "Save current", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.save_theme_copy(cx))))
                    .child(ui::button("set-theme-import", "Import file", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.import_theme_file(cx))))
                    .child(ui::button("set-theme-paste", "Paste", ui::Kind::Ghost).text_xs().tooltip(ui::tip("Import theme JSON from the clipboard")).on_click(cx.listener(|t, _, _, cx| t.import_theme_clipboard(cx)))),
            );
        let undo_ctl = ui::button("set-theme-undo", "Undo", ui::Kind::Secondary).text_xs().when(!can_undo, |b| b.opacity(0.5)).on_click(cx.listener(|t, _, _, cx| t.undo_theme(cx)));
        let customize_ctl = ui::toggle("set-customize", self.settings.claude_customize).on_click(cx.listener(|t, _, _, cx| {
            t.settings.claude_customize = !t.settings.claude_customize;
            t.settings.save();
            cx.notify();
        }));
        let page = self.settings_page;
        let searching = !q.is_empty();
        let mut appearance: Vec<(&str, &str, AnyElement)> = vec![
            ("Theme", "Dark is the default. Ctrl+Shift+L switches.", theme_ctl.into_any_element()),
            ("Accent colour", "Buttons, links and highlights. Orange is the default.", swatches.into_any_element()),
            ("Allow low contrast", "Use theme.json colours exactly as written. Off, ccx nudges text that would be hard to read (4.5:1).", low_ctl.into_any_element()),
            ("Theme file", "theme.json in the data folder sets any colour and applies live. {agent} can write it: ask \"make my theme pink\".", file_ctl.into_any_element()),
            ("Undo theme change", "Every change to theme.json, by {agent} or by you, keeps the previous file (last 50).", undo_ctl.into_any_element()),
            ("Theme bank", "Saved copies of theme.json (themes folder). Click one to apply it (● = in use), ⧉ copies it to share, Import file or Paste adds one without applying it.", saved_ctl.into_any_element()),
            ("{agent} can restyle ccx", "Tells {agent} where theme.json is and how to ask ccx to rebuild itself (\"hot reload ccx\") and start a follow-up session. Costs about 350 cached tokens per request. New sessions.", customize_ctl.into_any_element()),
            ("Zoom", "Scales the whole interface. Ctrl+= / Ctrl+- / Ctrl+0.", zoom_ctl.into_any_element()),
            ("Interface text size", "In px (14 is the default). Scales spacing set in rems too.", ui_font_ctl.into_any_element()),
            ("Code text size", "Text inside code blocks, in px.", code_font_ctl.into_any_element()),
            ("Density", "Spacing between transcript rows.", density_ctl.into_any_element()),
            ("Transcript width", "How wide the conversation column is. Drag the slider.", width_ctl.into_any_element()),
            ("Corner radius", "How round buttons, cards and boxes are.", radius_ctl.into_any_element()),
            ("Context panel", "Environment and usage on the right. Ctrl+Shift+B toggles.", panel_ctl.into_any_element()),
            ("12-hour clock", "Show message times as 9:41 PM instead of 21:41.", clock_ctl.into_any_element()),
            ("Entrance animations", "Fade-and-rise when new rows appear. Off, they appear at once.", anim_ctl.into_any_element()),
            ("Animation frame rate", "Frames per second for spinners and the activity glow while {agent} works.", fps_ctl.into_any_element()),
        ];
        // A search looks through every page; without one only the selected page is built.
        let mut shown = Vec::new();
        for p in SETTINGS_PAGES.into_iter().filter(|p| searching || *p == page) {
            let rows = match p {
                SettingsPage::Appearance => std::mem::take(&mut appearance),
                SettingsPage::Accounts => self.accounts_settings_rows(cx),
                SettingsPage::Window => self.window_settings_rows(cx),
                SettingsPage::Usage => self.usage_settings_rows(cx),
                SettingsPage::Notifications => self.notification_settings_rows(cx),
                SettingsPage::Privacy => self.privacy_settings_rows(cx),
                SettingsPage::Plugins => self.plugin_settings_rows(cx),
                SettingsPage::Permissions => self.permission_settings_rows(cx),
                SettingsPage::Extensions => self.extension_settings_rows(cx),
                SettingsPage::Code => self.code_settings_rows(cx),
                SettingsPage::Help => self.help_settings_rows(),
                SettingsPage::About => self.about_settings_rows(cx),
            };
            shown.extend(section_cards(p, rows, &q));
        }
        let empty = shown.is_empty();
        let nav = |p: SettingsPage, cx: &mut Context<Self>| {
            let label = page_title(p);
            // Results span every page, so none is marked while searching.
            let on = p == page && !searching;
            div()
                .id(label)
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(4.))
                .text_sm()
                .rounded(ui::radius(8.))
                .when(on, |d| d.bg(theme::selected_bg()).text_color(theme::text()).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.text_color(theme::dim()).hover(|s| s.bg(theme::hover_bg()).text_color(theme::text())))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings_page = p;
                    this.settings_search.update(cx, |c, cx| c.clear(cx));
                    cx.notify();
                }))
                .child(label)
        };
        let mut pages = SETTINGS_PAGES.into_iter();
        let nav_groups: Vec<Div> = NAV_GROUPS
            .iter()
            .map(|&(title, n)| div().flex().flex_col().gap_0p5().pt_5().child(heading(title).pb_1()).children(pages.by_ref().take(n).map(|p| nav(p, cx))))
            .collect();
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
                        .w(px(920.))
                        .max_w_full()
                        .h(px(640.))
                        .max_h_full()
                        .flex()
                        .rounded(ui::radius(16.))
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
                                .p_3()
                                .bg(theme::sidebar())
                                // `overflow_hidden` does not clip to the card's curve: follow it, inside its 1px border.
                                .rounded_tl((ui::radius(16.) - gpui::px(1.)).max(gpui::px(0.)))
                                .rounded_bl((ui::radius(16.) - gpui::px(1.)).max(gpui::px(0.)))
                                .border_r_1()
                                .border_color(theme::border())
                                .child(div().flex().flex_none().items_center().gap_2().px_2().py_1p5().rounded(ui::radius(8.)).bg(theme::panel()).border_1().border_color(theme::border()).child(ui::glyph("⌕", 16., theme::dim())).child(div().flex_1().min_w_0().child(self.settings_search.clone())))
                                .children(nav_groups),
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
                                        .pb_3()
                                        .border_b_1()
                                        .border_color(theme::divider())
                                        .child(div().text_xl().font_weight(FontWeight::BOLD).child(if searching { "Search results" } else { page_title(page) }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .children((!searching).then(|| ui::button("settings-docs", "Docs", ui::Kind::Ghost).text_xs().tooltip(ui::tip("Open this section of the settings reference")).on_click(move |_, _, cx| cx.open_url(&docs_url(page)))))
                                                .child(ui::icon_button("settings-close", "✕", false).tooltip(ui::tip("Close  ·  Esc")).on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx)))),
                                        ),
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
                                                .pb_6()
                                                .children(shown)
                                                .children(empty.then(|| div().py_6().flex().justify_center().text_color(theme::dim()).child("No settings match your search."))),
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
