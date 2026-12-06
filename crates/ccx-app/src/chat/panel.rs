//! Right context panel: Environment, Context, Outputs and Changes.

use super::*;

impl ChatView {
    pub(super) fn toggle_context(&mut self, cx: &mut Context<Self>) {
        self.settings.context_open = !self.settings.context_open;
        self.settings.save();
        cx.notify();
    }

    /// Right panel: Environment (project, path) and Context (model, plan usage, last turn), Outputs and Changes.
    pub(super) fn context_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let card = |t: &str| div().flex().flex_col().gap_2().pb_4().border_b_1().border_color(theme::border()).child(ui::label(t));
        let row = |k: &str, v: String| div().flex().items_baseline().justify_between().gap_2().child(div().flex_none().text_color(theme::dim()).child(k.to_owned())).child(div().min_w_0().truncate().child(v));
        let bar = |label: &str, frac: f32| {
            let f = frac.clamp(0.0, 1.0);
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(div().flex().justify_between().child(div().text_color(theme::dim()).child(label.to_owned())).child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{:.0}%", f * 100.0))))
                .child(ui::bar(f, 6.))
        };
        let env = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ctx = card("Context")
            .children(self.context_fraction().map(|f| {
                let used = self.transcript.context_tokens;
                div().flex().flex_col().gap_1().child(bar("Context window", f)).child(div().text_color(theme::dim()).child(format!("{} of {} tokens", human(used), human(self.context_window()))))
            }))
            // The active account's 5-hour and weekly limits, side by side, updated live from any running session.
            .child(self.plan_usage())
            .child(row("Model", self.transcript.init.as_ref().map_or("not started".into(), |i| crate::cli_defaults::model_name(&i.model))))
            .child(row("Effort", self.effective_effort().0.map_or("model default".into(), |e| effort_name(&e))))
            .child(row("Mode", self.mode.label().to_owned()))
            .children(self.transcript.last_result.as_ref().map(|r| row("Last turn", format!("${:.3} · {:.1}s", r.total_cost_usd, r.duration_ms as f64 / 1000.0))))
            // Token ledger: session tokens, cache hits, cost, output-filter savings (`ledger_view.rs`).
            .children(self.ledger_rows());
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
                    .child(
                        card("Environment")
                            // Wraps rather than truncating: `truncate()` here collapsed the name to just "…".
                            .child(div().w_full().min_w_0().text_sm().font_weight(FontWeight::SEMIBOLD).child(env))
                            .child(div().w_full().min_w_0().text_color(theme::dim()).child(self.cwd.display().to_string()))
                            .child(self.env_vars_row(cx))
                            .child(self.remote_row(cx)),
                    )
                    .child(ctx)
                    .children(self.accounts_card(cx))
                    .children(self.git_section(&card, cx))
                    .child(self.outputs_section(&card, cx))
                    .child(self.changes_section(&card))
                    .children(self.workflows_section(&card, cx))
                    .children(self.improvements_section(&card, cx))
                    .children(self.processes_section(&card)),
                "ctx-in",
                300,
                8.,
            ));
        div().relative().w(px(self.settings.context_w)).h_full().flex_none().child(panel).child(ui::scrollbar("context", self.scrolls.context.clone()))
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

    pub(super) fn outputs_section(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Div {
        let files = self.changed_files();
        let body = if files.is_empty() {
            div().text_color(theme::dim()).child("Files this session writes appear here.")
        } else {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .children(files.iter().take(8).enumerate().map(|(i, (p, _, _))| {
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
                        .hover(|s| s.bg(theme::surface()))
                        .tooltip(ui::tip("Search every session that used this file"))
                        .on_click(cx.listener(move |t, _, w, cx| t.toggle_search(Some(&q), w, cx)))
                        .child(div().w_full().truncate().child(name))
                        .child(div().w_full().truncate().text_color(theme::dim()).child(rel))
                }))
                .children((files.len() > 8).then(|| div().text_color(theme::dim()).child(format!("+{} more", files.len() - 8))))
        };
        head("Outputs").child(body)
    }

    pub(super) fn changes_section(&self, head: &dyn Fn(&str) -> Div) -> Div {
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
        };
        head("Changes").child(body)
    }
}
