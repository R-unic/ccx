//! The composer's `/` and `@` menu.

use super::*;

/// Rows the `/` and `@` menu shows at once; the rest are reached by scrolling.
const VISIBLE_ROWS: f32 = 8.;
/// Fixed row height in rems: the virtualised list lays every row out at the height of the first.
const ROW_REMS: f32 = 2.;

impl ChatView {
    /// Index `root` off the UI thread; the result is dropped if the shared index has since moved to another directory.
    pub(super) fn index_files_for(files: &Arc<std::sync::Mutex<(PathBuf, Vec<String>)>>, root: PathBuf) {
        let files = files.clone();
        std::thread::spawn(move || {
            let list = menu::index_files(&root);
            if let Ok(mut f) = files.lock() {
                if f.0 == root {
                    f.1 = list;
                }
            }
        });
    }

    /// Recompute the `/` or `@` menu from the composer text and cursor.
    pub(super) fn refresh_menu(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let trigger = menu::detect(&text, cursor);
        // Library prompts are re-read each time the menu opens, so a file added by hand shows up at once.
        if self.menu.is_none() && trigger.as_ref().is_some_and(|t| t.kind == menu::Kind::Slash) {
            self.prompts = crate::prompts::dir().map(|d| crate::prompts::load(&d)).unwrap_or_default();
        }
        let next = trigger.and_then(|t| {
            let mut n_prompts = 0;
            let items: Vec<String> = match t.kind {
                menu::Kind::Slash => {
                    // The CLI reports its commands only once a process is running; show the built-ins until then.
                    let fallback: Vec<String>;
                    let cmds = if !self.transcript.commands.is_empty() {
                        &self.transcript.commands
                    } else if self.agent == ccx_session::Agent::Codex {
                        fallback = ccx_session::CODEX_COMMANDS.iter().map(|c| c.0.to_owned()).collect();
                        &fallback
                    } else {
                        let mut f: Vec<String> = menu::BUILTIN_COMMANDS.iter().map(|c| c.to_string()).collect();
                        // Skills on disk are known before any process runs, so the first `/` already lists them.
                        let home = ccx_config::scope::home_dir().unwrap_or_default();
                        for s in ccx_config::inventory::skills(&home, &self.cwd) {
                            if !f.contains(&s.name) {
                                f.push(s.name);
                            }
                        }
                        fallback = f;
                        &fallback
                    };
                    let mine: Vec<String> = crate::prompts::for_env(&self.prompts, &self.cwd).iter().map(|p| p.name.clone()).collect();
                    let mut v: Vec<String> = menu::rank(&t.query, mine.iter()).into_iter().cloned().collect();
                    n_prompts = v.len();
                    // A command with the same name as a prompt stays reachable: the prompt row is the library's.
                    v.extend(menu::rank(&t.query, cmds).into_iter().filter(|c| !v.contains(c)).cloned().collect::<Vec<_>>());
                    v
                }
                menu::Kind::File => {
                    let stale = self.files.lock().is_ok_and(|f| f.0 != self.cwd);
                    if stale {
                        if let Ok(mut f) = self.files.lock() {
                            *f = (self.cwd.clone(), Vec::new());
                        }
                        Self::index_files_for(&self.files, self.cwd.clone());
                    }
                    match self.files.lock() {
                        Ok(f) => menu::rank(&t.query, f.1.iter()).into_iter().cloned().collect(),
                        Err(_) => vec![],
                    }
                }
            };
            (!items.is_empty()).then(|| {
                // The highlight and scroll position hold while the query does; a new query starts at its best match.
                let kept = self.menu.as_ref().filter(|m| m.trigger == t).map(|m| m.sel.min(items.len() - 1));
                if kept.is_none() {
                    self.scrolls.menu.scroll_to_item(0, ScrollStrategy::Top);
                }
                let sel = kept.unwrap_or(0);
                MenuState { trigger: t, items, sel, n_prompts }
            })
        });
        let open = next.is_some();
        if self.menu.is_some() || open {
            self.menu = next;
            self.composer.update(cx, |c, _| c.menu_open = open);
            cx.notify();
        }
    }

    pub(super) fn menu_key(&mut self, k: crate::composer::MenuKey, cx: &mut Context<Self>) {
        use crate::composer::MenuKey::*;
        let Some(m) = self.menu.as_mut() else { return };
        let old = m.sel;
        match k {
            Up => m.sel = (m.sel + m.items.len() - 1) % m.items.len(),
            Down => m.sel = (m.sel + 1) % m.items.len(),
            Accept => return self.accept_menu(old, cx),
        }
        // Scroll only as far as needed to keep the highlight in view, wrap-around included.
        self.scrolls.menu.scroll_to_item(m.sel, if m.sel > old { ScrollStrategy::Bottom } else { ScrollStrategy::Top });
        cx.notify();
    }

    pub(super) fn accept_menu(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(m) = self.menu.take() else { return };
        let Some(choice) = m.items.get(ix) else { return };
        if ix < m.n_prompts {
            let name = choice.clone();
            return self.insert_prompt(&name, &m.trigger, cx);
        }
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let (new_text, new_cursor) = menu::apply(&text, &m.trigger, cursor, choice);
        self.composer.update(cx, |c, cx| {
            c.menu_open = false;
            c.apply_edit(&new_text, new_cursor, cx);
        });
        self.refresh_menu(cx);
    }

    fn menu_row(&self, i: usize, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        let it = m.items.get(i)?;
        let slash = m.trigger.kind == menu::Kind::Slash;
        let on = i == m.sel;
        let is_prompt = slash && i < m.n_prompts;
        let desc = if is_prompt {
            self.prompts.iter().find(|p| &p.name == it).map(|p| p.description.clone()).filter(|d| !d.is_empty())
        } else if slash {
            let own = || (self.agent == ccx_session::Agent::Codex).then(|| ccx_session::CODEX_COMMANDS.iter().find(|c| c.0 == it).map(|c| c.1.to_owned())).flatten();
            self.transcript.command_notes.get(it).cloned().or_else(own)
        } else {
            None
        };
        let label = if is_prompt { format!("★ {it}") } else if slash { format!("/{it}") } else { it.clone() };
        let row = div()
            .id(("menu", i))
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded(ui::radius(8.))
            .cursor_pointer()
            .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
            .when(!on, |d| d.text_color(theme::text()))
            .active(|s| s.opacity(0.7))
            .child(div().flex_1().min_w_0().truncate().when(!slash, |d| d.font_family(ui::MONO).text_xs()).child(if is_prompt { ui::spaced_glyph(&label, 12., if on { theme::accent() } else { theme::text() }) } else { ui::ellipsis(label).into_any_element() }))
            .children(desc.map(|d| div().flex_none().max_w(px(260.)).truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(d))))
            .children(on.then(|| ui::glyph("↵", 12., theme::dim())))
            // The highlight follows the mouse as well as the arrow keys.
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    if let Some(m) = this.menu.as_mut() {
                        if m.sel != i {
                            m.sel = i;
                            cx.notify();
                        }
                    }
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.accept_menu(i, cx)));
        Some(div().w_full().h(rems(ROW_REMS)).py(px(1.)).child(row))
    }

    pub(super) fn menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        let slash = m.trigger.kind == menu::Kind::Slash;
        let (title, kind) = if slash { (if m.n_prompts > 0 { "Prompts and commands" } else { "Commands" }, "menu-slash") } else { ("Files", "menu-file") };
        // Virtualised: the file list can run to thousands of rows.
        let rows = uniform_list("menu-rows", m.items.len(), cx.processor(|this, range: std::ops::Range<usize>, _, cx| range.filter_map(|i| this.menu_row(i, cx)).collect::<Vec<_>>()))
            .track_scroll(self.scrolls.menu.clone())
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .w_full()
            .max_h(rems(ROW_REMS * VISIBLE_ROWS));
        let bar = ui::scrollbar("menu", self.scrolls.menu.0.borrow().base_handle.clone());
        let card = div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p_1p5()
                    .rounded(ui::radius(12.))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .shadow(theme::elevation(2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .pb_1()
                            .child(ui::label(title)),
                    )
                    .child(div().relative().child(rows).child(bar));
        let card = self.click_away(
            card,
            |t| t.menu.is_some(),
            |t, cx| {
                t.menu = None;
                t.composer.update(cx, |c, _| c.menu_open = false);
            },
            cx,
        );
        Some(div().w_full().flex().justify_center().px_6().pb_1().child(card.with_animation(kind, Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |el, d| el.opacity(d).relative().top(px((1.0 - d) * 6.0)))))
    }
}
