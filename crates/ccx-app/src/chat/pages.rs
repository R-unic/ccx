//! Full-size pages for Accounts, Git and Workflows. Sidebar buttons open each; the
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

    pub(super) fn toggle_accounts_page(&mut self, cx: &mut Context<Self>) {
        self.accounts.open = !self.accounts.open;
        cx.notify();
    }

    pub(super) fn accounts_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.accounts.open {
            return None;
        }
        let body = self.accounts_card(cx).map_or_else(|| div().text_color(theme::dim()).child("No account manager (cswap) found."), |c| div().child(c));
        Some(page_frame(cx, "accounts-page", "Accounts", String::new(), body, |t, cx| t.toggle_accounts_page(cx)))
    }

    /// Bottom-left sidebar buttons that open the Accounts, Git and Workflows pages.
    pub(super) fn page_buttons(&self, cx: &mut Context<Self>) -> Div {
        let (_, running) = self.workflows.counts();
        let btn = |id: &'static str, label: String, on: bool| div().id(id).flex_1().min_w_0().truncate().text_center().text_xs().px_2().py_1p5().rounded_lg().cursor_pointer().text_color(theme::sidebar_text()).bg(if on { theme::panel() } else { theme::sidebar() }).hover(|s| s.bg(theme::hover_bg())).child(label);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .pt_2()
            .border_t_1()
            .border_color(theme::sidebar_border())
            .child(btn("sb-accounts", "Accounts".into(), self.accounts.open).on_click(cx.listener(|t, _, _, cx| t.toggle_accounts_page(cx))))
            .child(btn("sb-git", "Git".into(), self.git.open).on_click(cx.listener(|t, _, _, cx| t.toggle_git_page(cx))))
            .child(btn("sb-workflows", if running > 0 { format!("Workflows ({running})") } else { "Workflows".into() }, self.workflows.open).on_click(cx.listener(|t, _, _, cx| t.toggle_workflows_page(cx))))
    }
}
