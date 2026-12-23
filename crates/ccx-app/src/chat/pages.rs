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
        .bg(theme::scrim())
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
                .rounded(ui::radius(16.))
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
                        .child(div().min_w_0().flex().items_baseline().gap_2().child(div().flex_none().text_base().font_weight(FontWeight::SEMIBOLD).child(title.to_owned())).child(div().min_w_0().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(sub))))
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

/// A bordered block that groups one subject on a page.
pub(super) fn card() -> Div {
    div().flex().flex_col().gap_3().p_4().rounded(ui::radius(12.)).bg(theme::panel()).border_1().border_color(theme::border())
}

/// A small tinted pill (state of a row: "Active", "stale", "↑2").
pub(super) fn chip(text: impl Into<SharedString>, color: Hsla) -> Div {
    div().flex_none().px_2().py(px(1.)).rounded_full().bg(color.opacity(0.14)).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(color).child(text.into())
}

/// A tinted one-message strip: errors, results, things in progress.
pub(super) fn banner(glyph: &'static str, color: Hsla, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(ui::radius(8.))
        .bg(color.opacity(0.1))
        .border_1()
        .border_color(color.opacity(0.35))
        .child(ui::glyph(glyph, 14., color))
        .child(div().flex_1().min_w_0().child(text.into()))
}

/// Centred icon, title and explanation for a page or card with nothing to list.
pub(super) fn empty(glyph: &'static str, color: Hsla, title: &'static str, sub: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .py_8()
        .child(ui::glyph_tile(glyph, color, 40.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().text_xs().text_color(theme::dim()).child(sub))
}

/// The dialogs that cover the window. Each is opened by its own flag; [`ChatView::only_dialog`] keeps them to one at a time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialog {
    Settings,
    Accounts,
    Git,
    Workflows,
    Prompts,
    Branches,
    Improve,
    Usage,
    Search,
    Switcher,
}

impl ChatView {
    /// Escape for whatever dialog is open: first its dropdown, then the dialog. False when none is open, so Escape can go
    /// on to what lies below (and only then stop the turn).
    pub(super) fn close_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let open = self.settings_open || self.accounts.open || self.git.open || self.workflows.open || self.prompts_open || self.branches.open || self.improve_ui.open || self.usage.open || self.gsearch.open || self.switcher.open;
        if !open {
            return false;
        }
        if self.dropdown_open.take().is_none() {
            self.only_dialog(None, cx);
            w.focus(&self.composer.focus_handle(cx));
        }
        cx.notify();
        true
    }

    /// Close every dialog but `keep`, which is about to open: a shortcut pressed inside one must not stack a second on
    /// top of it or open one out of sight below.
    pub(super) fn only_dialog(&mut self, keep: impl Into<Option<Dialog>>, cx: &mut Context<Self>) {
        use Dialog::*;
        let keep = keep.into();
        self.pop = None;
        self.dropdown_open = None;
        self.settings_open &= keep == Some(Settings);
        self.accounts.open &= keep == Some(Accounts);
        self.git.open &= keep == Some(Git);
        self.workflows.open &= keep == Some(Workflows);
        self.prompts_open &= keep == Some(Prompts);
        self.usage.open &= keep == Some(Usage);
        self.improve_ui.open &= keep == Some(Improve);
        if self.branches.open && keep != Some(Branches) {
            self.toggle_branches_page(cx);
        }
        // Their inputs take the arrow keys for the result list only while the dialog is up.
        if self.gsearch.open && keep != Some(Search) {
            self.gsearch.open = false;
            if let Some(i) = &self.gsearch.input {
                i.update(cx, |c, _| c.menu_open = false);
            }
        }
        if self.switcher.open && keep != Some(Switcher) {
            self.switcher.open = false;
            if let Some(i) = &self.switcher.input {
                i.update(cx, |c, _| c.menu_open = false);
            }
        }
    }

    pub(super) fn toggle_git_page(&mut self, cx: &mut Context<Self>) {
        self.git.open = !self.git.open;
        if self.git.open {
            self.only_dialog(Dialog::Git, cx);
            self.git.stamp = None;
            self.git_refresh(cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_workflows_page(&mut self, cx: &mut Context<Self>) {
        self.workflows.open = !self.workflows.open;
        if self.workflows.open {
            self.only_dialog(Dialog::Workflows, cx);
        }
        cx.notify();
    }

    pub(super) fn git_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.git.open {
            return None;
        }
        let body = self.git_section(cx).unwrap_or_else(|| empty("⎇", theme::dim(), "Not a git repository", "Open a folder that is under git to see its changes here."));
        let sub = crate::no_folder::label(&self.cwd);
        Some(page_frame(cx, "git-page", "Git", sub, body, |t, cx| t.toggle_git_page(cx)))
    }

    pub(super) fn workflows_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.workflows.open {
            return None;
        }
        let body = self.workflows_section(&plain, cx).unwrap_or_else(div);
        let sub = crate::no_folder::label(&self.cwd);
        Some(page_frame(cx, "workflows-page", "Workflows", sub, body, |t, cx| t.toggle_workflows_page(cx)))
    }

    pub(super) fn toggle_accounts_page(&mut self, cx: &mut Context<Self>) {
        self.accounts.open = !self.accounts.open;
        if self.accounts.open {
            self.only_dialog(Dialog::Accounts, cx);
            self.accounts_page_opened();
        }
        cx.notify();
    }

    pub(super) fn accounts_page(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.accounts.open {
            return None;
        }
        let body = self.accounts_page_body(cx);
        let sub = self.accounts_page_sub();
        Some(page_frame(cx, "accounts-page", "Accounts", sub, body, |t, cx| t.toggle_accounts_page(cx)))
    }

    /// Bottom-left sidebar buttons that open the Accounts, Git and Workflows pages.
    pub(super) fn page_buttons(&self, cx: &mut Context<Self>) -> Div {
        let (_, running) = self.workflows.counts();
        // SVG icons (assets.rs); the open page gets a panel background and accent tint.
        let btn = |id: &'static str, icon: &'static str, tip: String, on: bool, dot: bool| {
            div()
                .id(id)
                .relative()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .py_1p5()
                .rounded(ui::radius(8.))
                .cursor_pointer()
                .bg(if on { theme::panel() } else { theme::sidebar() })
                .hover(|s| s.bg(theme::hover_bg()))
                .tooltip(ui::tip_owned(tip))
                .child(svg().path(icon).size(px(18.)).flex_none().text_color(if on { theme::accent() } else { theme::sidebar_dim() }))
                .children(dot.then(|| div().absolute().top(px(5.)).right(px(14.)).size(px(7.)).rounded_full().bg(theme::accent())))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .pt_2()
            .border_t_1()
            .border_color(theme::sidebar_border())
            .child(btn("sb-accounts", "icons/accounts.svg", "Accounts".into(), self.accounts.open, false).on_click(cx.listener(|t, _, _, cx| t.toggle_accounts_page(cx))))
            .child(btn("sb-git", "icons/git.svg", "Git".into(), self.git.open, false).on_click(cx.listener(|t, _, _, cx| t.toggle_git_page(cx))))
            .child(btn("sb-workflows", "icons/workflows.svg", if running > 0 { format!("Workflows ({running} running)") } else { "Workflows".into() }, self.workflows.open, running > 0).on_click(cx.listener(|t, _, _, cx| t.toggle_workflows_page(cx))))
    }
}
