//! Right context panel: Usage tips, Environment, Context, Outputs and Changes.

use super::*;

const FOLDABLE: [&str; 10] = ["Usage tips", "Environment", "Context", "Accounts", "Git", "Branches", "Changes", "Improvements", "Workflows", "Processes"];

impl ChatView {
    fn toggle_card(&mut self, key: &'static str, cx: &mut Context<Self>) {
        if !self.collapsed_cards.remove(key) {
            self.collapsed_cards.insert(key);
        }
        cx.notify();
    }

    pub(super) fn toggle_context(&mut self, cx: &mut Context<Self>) {
        self.settings.context_open = !self.settings.context_open;
        self.settings.save();
        cx.notify();
    }

    /// Right panel: Environment (project, path) and Context (model, plan usage, last turn), Outputs and Changes.
    pub(super) fn context_panel(&self, width: f32, tips:&[crate::tips::Tip], cx: &mut Context<Self>) -> impl IntoElement {
        // Every card folds to its header on click; a folded card is clipped to that one line.
        let me = cx.entity();
        let card = |t: &str| {
            let key: &'static str = FOLDABLE.iter().copied().find(|k| t.starts_with(k)).unwrap_or("");
            let folded = self.collapsed_cards.contains(key);
            let me = me.clone();
            let head = div()
                .id(SharedString::from(format!("fold-{t}")))
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .child(div().w(px(10.)).child(ui::glyph(if folded { "▸" } else { "▾" }, 10., theme::dim())))
                .child(ui::label(t))
                .on_click(move |_, _, cx| me.update(cx, |this, cx| this.toggle_card(key, cx)));
            let c = div().flex().flex_col().gap_2().pb_4().border_b_1().border_color(theme::border()).child(head);
            if folded { c.max_h(px(22.)).pb_0().overflow_hidden() } else { c }
        };
        let row = |k: &str, v: String| div().flex().items_baseline().justify_between().gap_2().child(div().flex_none().text_color(theme::dim()).child(k.to_owned())).child(div().min_w_0().truncate().child(ui::ellipsis(v)));
        let bar = |label: &str, frac: f32| {
            let f = frac.clamp(0.0, 1.0);
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(div().flex().justify_between().child(div().text_color(theme::dim()).child(label.to_owned())).child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{:.0}%", f * 100.0))))
                .child(ui::bar(f, 6.))
        };
        let env = crate::no_folder::label(&self.cwd);
        // A local model has no plan limits, cost or context meter worth showing: only the model row stays.
        let local = self.is_local_model();
        let chatgpt = self.agent == ccx_session::Agent::Codex;
        let split = if local { None } else { self.context_breakdown() };
        let breakdown = split.is_some();
        let ctx = card("Context")
            .children(self.context_fraction().filter(|_| !local).map(|f| {
                let used = self.transcript.context_tokens;
                // The breakdown below draws the same share by category; a second bar above it would only repeat it.
                let head = if breakdown { row("Context window", format!("{:.0}%", f * 100.0)) } else { bar("Context window", f) };
                div().flex().flex_col().gap_1().child(head).child(div().text_color(theme::dim()).child(format!("{} of {} tokens", human(used), human(self.context_window()))))
            }))
            .children(split)
            // The active account's 5-hour and weekly limits, side by side, updated live from any running session.
            .children((!local).then(|| self.plan_usage()))
            .child(row("Model", format!("{} · {}", if chatgpt { self.codex_model_name() } else { self.transcript.init.as_ref().map(|i| crate::cli_defaults::model_name(&i.model)) }.unwrap_or_else(|| "not started".into()), self.effective_effort().0.map_or("default".into(), |e| effort_name(&e)))))
            .children(self.transcript.last_result.as_ref().filter(|_| !local).map(|r| {
                // A ChatGPT plan reports no price: only the time.
                let took = format!("{:.1}s", r.duration_ms as f64 / 1000.0);
                row("Last turn", if chatgpt { took } else { format!("${:.3} · {took}", r.total_cost_usd) })
            }))
            // Token ledger: session tokens, cache hits, cost, output-filter savings (`ledger_view.rs`).
            .children(if local { Vec::new() } else { self.ledger_rows() });
        let panel = div()
            .id("context-panel")
            .size_full()
            .track_scroll(&self.scrolls.context)
            .overflow_y_scroll()
            .bg(theme::sidebar())
            .border_l_1()
            .border_color(theme::sidebar_border())
            .text_xs()
            .child(ui::enter(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_4()
                    // First, so the chip's tip badge lands on them without scrolling.
                    .children((!tips.is_empty()).then(|| card("Usage tips").children(self.tip_rows(tips, cx))))
                    .child(
                        card("Environment")
                            // Wraps rather than truncating: the whole folder path matters here.
                            .child(div().w_full().min_w_0().text_sm().font_weight(FontWeight::SEMIBOLD).child(env))
                            .child(div().w_full().min_w_0().text_color(theme::dim()).child(crate::no_folder::detail(&self.cwd)))
                            .child(self.env_vars_row(cx))
                            .children(self.agent.capabilities().remote_control.then(|| self.remote_row(cx))),
                    )
                    .child(ctx)
                    .children(self.branches_section(&card, cx))
                    .child(self.changes_section(&card, cx))
                    .children(self.improvements_section(&card, cx))
                    .children(self.processes_section(&card)),
                "ctx-in",
                300,
                8.,
            ));
        div().relative().w(px(width)).h_full().flex_none().child(panel).child(ui::scrollbar("context", self.scrolls.context.clone()))
    }

    /// Files this session changed, newest card last, merged per path (from the Edited-files cards).
    pub(super) fn changed_files(&self) -> Vec<(PathBuf, usize, usize)> {
        let mut out: Vec<(PathBuf, usize, usize)> = Vec::new();
        let mut cards: Vec<(&String, &EditedCard)> = self.edited.iter().collect();
        cards.sort_by_key(|(a, _)| a.trim_start_matches('u').parse::<u64>().unwrap_or(0));
        for (_, c) in cards {
            for (p, a, r) in &c.files {
                match out.iter_mut().find(|(q, _, _)| q == p) {
                    Some(e) => {
                        e.1 += a;
                        e.2 += r;
                    }
                    None => out.push((p.clone(), *a, *r)),
                }
            }
        }
        out
    }

    /// The changed files, each searchable across sessions (folded into the Changes card).
    fn changed_file_list(&self, files: &[(PathBuf, usize, usize)], cx: &mut Context<Self>) -> Div {
        let rows = files.iter().take(8).enumerate().map(|(i, (p, _, _))| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let rel = p.strip_prefix(&self.cwd).map(|r| r.display().to_string()).unwrap_or_else(|_| p.display().to_string());
            let q = format!("kind:tool_use file:{name}");
            div()
                .id(("out-file", i))
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_bg()))
                .tooltip(ui::tip("Search every session that used this file"))
                .on_click(cx.listener(move |t, _, w, cx| t.toggle_search(Some(&q), w, cx)))
                .child(div().truncate().child(ui::ellipsis(name)))
                .child(div().truncate().text_color(theme::dim()).child(ui::ellipsis(rel)))
        });
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .children(rows.collect::<Vec<_>>())
            .children((files.len() > 8).then(|| div().text_color(theme::dim()).child(format!("+{} more", files.len() - 8))))
    }

    pub(super) fn changes_section(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Div {
        let files = self.changed_files();
        let (a, r) = files.iter().fold((0, 0), |(a, r), (_, x, y)| (a + x, r + y));
        let body = if files.is_empty() {
            div().text_color(theme::dim()).child("No edits yet.")
        } else {
            let f = if a + r == 0 { 0.5 } else { a as f32 / (a + r) as f32 };
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_base().font_weight(FontWeight::BOLD).text_color(theme::ok()).child(format!("+{a}")))
                        .child(div().text_base().font_weight(FontWeight::BOLD).text_color(theme::danger()).child(format!("−{r}")))
                        .child(div().text_color(theme::dim()).child(format!("in {} {}", files.len(), if files.len() == 1 { "file" } else { "files" }))),
                )
                .child(div().w_full().h(px(6.)).flex().rounded_full().overflow_hidden().bg(theme::danger().opacity(0.85)).child(div().h_full().w(relative(f)).bg(theme::ok())))
                .child(self.changed_file_list(&files, cx))
        };
        head("Changes").child(body)
    }
}
