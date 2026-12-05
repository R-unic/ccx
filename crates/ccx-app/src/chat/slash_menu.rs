//! The composer's `/` and `@` menu.

use super::*;

impl ChatView {
    /// Recompute the `/` or `@` menu from the composer text and cursor.
    pub(super) fn refresh_menu(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let next = menu::detect(&text, cursor).and_then(|t| {
            let items: Vec<String> = match t.kind {
                menu::Kind::Slash => {
                    // The CLI reports its commands only once a process is running; show the built-ins until then.
                    let fallback: Vec<String>;
                    let cmds = if self.transcript.commands.is_empty() {
                        fallback = menu::BUILTIN_COMMANDS.iter().map(|c| c.to_string()).collect();
                        &fallback
                    } else {
                        &self.transcript.commands
                    };
                    menu::rank(&t.query, cmds, 8).into_iter().cloned().collect()
                }
                menu::Kind::File => match self.files.lock() {
                    Ok(f) => menu::rank(&t.query, f.iter(), 8).into_iter().cloned().collect(),
                    Err(_) => vec![],
                },
            };
            (!items.is_empty()).then(|| {
                // Keep the highlighted row when the same trigger is refined.
                let sel = self.menu.as_ref().filter(|m| m.trigger.start == t.start && m.trigger.kind == t.kind).map_or(0, |m| m.sel.min(items.len() - 1));
                MenuState { trigger: t, items, sel }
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
        match k {
            Up => m.sel = (m.sel + m.items.len() - 1) % m.items.len(),
            Down => m.sel = (m.sel + 1) % m.items.len(),
            Accept => {
                let ix = m.sel;
                return self.accept_menu(ix, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn accept_menu(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(m) = self.menu.take() else { return };
        let Some(choice) = m.items.get(ix) else { return };
        let (text, cursor) = self.composer.read_with(cx, |c, _| (c.text().to_owned(), c.cursor_index()));
        let (new_text, new_cursor) = menu::apply(&text, &m.trigger, cursor, choice);
        self.composer.update(cx, |c, cx| {
            c.menu_open = false;
            c.apply_edit(&new_text, new_cursor, cx);
        });
        self.refresh_menu(cx);
    }

    pub(super) fn menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        let slash = m.trigger.kind == menu::Kind::Slash;
        let (title, kind) = if slash { ("Commands", "menu-slash") } else { ("Files", "menu-file") };
        let rows = m.items.iter().enumerate().map(|(i, it)| {
            let on = i == m.sel;
            let label = if slash { format!("/{it}") } else { it.clone() };
            div()
                .id(("menu", i))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(5.))
                .rounded_lg()
                .cursor_pointer()
                .when(on, |d| d.bg(theme::accent_bg()).text_color(theme::accent()))
                .when(!on, |d| d.text_color(theme::text()))
                .active(|s| s.opacity(0.7))
                .child(div().flex_1().min_w_0().truncate().when(!slash, |d| d.font_family(ui::MONO).text_xs()).child(label))
                .children(on.then(|| div().flex_none().text_xs().text_color(theme::dim()).child("↵")))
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
                .on_click(cx.listener(move |this, _, _, cx| this.accept_menu(i, cx)))
        });
        Some(
            div().w_full().flex().justify_center().px_6().pb_1().child(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .p_1p5()
                    .rounded_xl()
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
                    .children(rows)
                    .with_animation(kind, Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |el, d| el.opacity(d).relative().top(px((1.0 - d) * 6.0))),
            ),
        )
    }
}
