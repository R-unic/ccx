//! Full-size pages for Git and Workflows. The context panel keeps a one-line summary and a button for each; the
//! files, commit flow, worktree actions, workflow list and runs live here, with room to read them.

use super::*;

/// The shared frame: a scrim that closes on click, and a titled, scrolling card.
pub(super) fn page_frame(cx: &mut Context<ChatView>, id: &'static str, title: &str, sub: String, body: Div, close: fn(&mut ChatView, &mut Context<ChatView>)) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("{id}-scrim")))
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .bg(gpui::black().opacity(0.35))
        .on_click(cx.listener(move |t, _, _, cx| close(t, cx)))
        .child(ui::enter(
            div()
                .id(SharedString::from(format!("{id}-card")))
                .w(px(720.))
                .max_w_full()
                .h(px(600.))
                .max_h_full()
                .flex()
                .flex_col()
                .rounded_2xl()
                .overflow_hidden()
                .bg(theme::bg())
                .border_1()
                .border_color(theme::border())
                .shadow(theme::elevation(3))
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_5()
                        .py_3()
                        .border_b_1()
                        .border_color(theme::border())
                        .child(div().flex().items_baseline().gap_2().child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title.to_owned())).child(div().text_xs().text_color(theme::dim()).child(sub)))
                        .child(ui::icon_button(SharedString::from(format!("{id}-close")), "✕", false).on_click(cx.listener(move |t, _, _, cx| close(t, cx)))),
                )
                .child(div().id(SharedString::from(format!("{id}-body"))).flex_1().min_h_0().overflow_y_scroll().p_5().text_sm().child(body)),
            id,
            160,
            6.,
        ))
}

/// A plain column for a section body rendered without its panel card header.
pub(super) fn plain(_title: &str) -> Div {
    div().flex().flex_col().gap_3()
}

impl ChatView {
    pub(super) fn toggle_git_page(&mut self, cx: &mut Context<Self>) {
        self.git.open = !self.git.open;
        if self.git.open {
            self.git.stamp = None;
            self.git_refresh(cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_workflows_page(&mut self, cx: &mut Context<Self>) {
        self.workflows.open = !self.workflows.open;
        cx.notify();
    }

    pub(super) fn git_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.git.open {
            return None;
        }
        let body = self.git_section(&plain, cx).unwrap_or_else(|| div().text_color(theme::dim()).child("This folder is not a git repository."));
        let sub = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Some(page_frame(cx, "git-page", "Git", sub, body, |t, cx| t.toggle_git_page(cx)))
    }

    pub(super) fn workflows_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.workflows.open {
            return None;
        }
        let body = self.workflows_section(&plain, cx).unwrap_or_else(div);
        let sub = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Some(page_frame(cx, "workflows-page", "Workflows", sub, body, |t, cx| t.toggle_workflows_page(cx)))
    }

    /// Context-panel stand-in for the Git page: branch, dirty count, and a button.
    pub(super) fn git_summary(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.git.status.as_ref()?;
        let dirty = s.entries.len();
        let line = if dirty == 0 { "clean".to_owned() } else { format!("{dirty} changed file{}", if dirty == 1 { "" } else { "s" }) };
        Some(
            head("Git")
                .child(div().flex().items_center().justify_between().gap_2().child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(s.label())).child(div().flex_none().text_color(if dirty == 0 { theme::dim() } else { theme::warn() }).child(line)))
                .child(div().flex().child(ui::button("git-open", "Open Git", Kind::Ghost).on_click(cx.listener(|t, _, _, cx| t.toggle_git_page(cx))))),
        )
    }

    /// Context-panel stand-in for the Workflows page.
    pub(super) fn workflows_summary(&self, head: &dyn Fn(&str) -> Div, cx: &mut Context<Self>) -> Div {
        let (defs, running) = self.workflows.counts();
        let line = if running > 0 { format!("{defs} available · {running} running") } else { format!("{defs} available") };
        head("Workflows").child(div().text_color(theme::dim()).child(line)).child(div().flex().child(ui::button("wf-open-page", "Open Workflows", Kind::Ghost).on_click(cx.listener(|t, _, _, cx| t.toggle_workflows_page(cx)))))
    }
}
