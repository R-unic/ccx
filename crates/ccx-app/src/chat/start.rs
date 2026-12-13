//! The start screen before the first message: which folder Claude works in, an Options section and example tasks.

use super::*;
use std::path::Path;

/// Folders offered as buttons, the current one included.
const FOLDERS_SHOWN: usize = 4;
const SEPARATE_COPY: &str = "Work on a separate copy";
const SEPARATE_COPY_WHY: &str = "Claude's changes stay in a copy of this project, apart from your files, until you merge them.";

/// The folder buttons: the current folder, then the others in their given order (pinned, then recent).
fn folder_choices(current: &Path, others: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = vec![current.to_path_buf()];
    for p in others {
        if out.len() == FOLDERS_SHOWN {
            break;
        }
        if !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

use crate::no_folder::label as folder_name;

/// Button labels: the folder's name, with its parent's in front when two buttons would otherwise read the same.
fn folder_labels(folders: &[PathBuf]) -> Vec<String> {
    let names: Vec<String> = folders.iter().map(|p| folder_name(p)).collect();
    folders
        .iter()
        .zip(&names)
        .map(|(p, name)| match p.parent() {
            Some(parent) if names.iter().filter(|n| *n == name).count() > 1 => format!("{}/{name}", folder_name(parent)),
            _ => name.clone(),
        })
        .collect()
}

impl ChatView {
    /// Read the pinned and recently used folders off-thread, for the start screen's buttons.
    pub(super) fn load_recent_folders(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let pinned = self.state.pinned.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let mut out: Vec<PathBuf> = pinned.into_iter().filter(|p| p.exists()).collect();
                    if let Some(dir) = ccx_history::LocalBackend::default_dir() {
                        for p in ccx_history::recent_dirs(&dir, 12) {
                            if !out.contains(&p) {
                                out.push(p);
                            }
                        }
                    }
                    out
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.recent_folders != found {
                    this.recent_folders = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn folder_row(&self, cx: &mut Context<Self>) -> Div {
        let chat = crate::no_folder::is(&self.cwd);
        // "No folder" has its own button, so it never takes a recent folder's place.
        let recent: Vec<PathBuf> = self.recent_folders.iter().filter(|p| !crate::no_folder::is(p)).cloned().collect();
        let folders = folder_choices(&self.cwd, &recent);
        let labels = folder_labels(&folders);
        let buttons = folders.into_iter().zip(labels).enumerate().map(|(i, (path, label))| {
            let current = i == 0;
            let full = crate::no_folder::detail(&path);
            div()
                .id(("start-folder", i))
                .flex()
                .items_center()
                .gap_2()
                .max_w(px(220.))
                .px_3()
                .py(px(6.))
                .rounded(ui::radius(8.))
                .border_1()
                .border_color(if current { theme::accent().opacity(0.6) } else { theme::border() })
                .bg(if current { theme::accent_bg() } else { theme::panel() })
                .cursor_pointer()
                .hover(|s| s.border_color(theme::accent().opacity(0.5)))
                .active(|s| s.opacity(0.8))
                .tooltip(ui::tip_owned(full))
                .children(current.then(|| ui::glyph("✓", 12., theme::accent())))
                .child(div().min_w_0().truncate().child(ui::ellipsis(label)))
                .when(!current, |d| d.on_click(cx.listener(move |this, _, w, cx| {
                    this.new_session(path.clone(), cx);
                    w.focus(&this.composer.focus_handle(cx));
                })))
        });
        let mut items: Vec<AnyElement> = buttons.map(|b| b.into_any_element()).collect();
        if !chat {
            items.push(
                ui::button("start-no-folder", crate::no_folder::LABEL, ui::Kind::Ghost)
                    .tooltip(ui::tip("Just chat with Claude, without a project"))
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.new_chat(cx);
                        w.focus(&this.composer.focus_handle(cx));
                    }))
                    .into_any_element(),
            );
        }
        items.push(ui::button("start-choose", "Choose a folder", ui::Kind::Ghost).on_click(cx.listener(|this, _, _, cx| this.pick_environment(cx))).into_any_element());
        // Explicit rows instead of flex-wrap: a wrapping container reported a one-row height, so the Options header
        // below it overlapped the buttons.
        let mut rows = div().flex_none().w_full().max_w(px(600.)).flex().flex_col().items_center().gap_2();
        let mut it = items.into_iter().peekable();
        while it.peek().is_some() {
            rows = rows.child(div().flex_none().max_w_full().flex().justify_center().items_center().gap_2().children(it.by_ref().take(3)));
        }
        rows
    }

    /// Choices most people can leave alone, folded under "Options". Only git projects have one so far.
    fn start_options(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !in_git_repo(&self.cwd) || !self.worktree_choosable() {
            return None;
        }
        // A choice that is on stays visible.
        let open = self.start_options_open || self.worktree;
        let header = div()
            .id("start-options")
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .rounded(ui::radius(6.))
            .text_xs()
            .text_color(theme::dim())
            .cursor_pointer()
            .hover(|s| s.bg(theme::hover_bg()))
            .child(if open { "▾ Options" } else { "▸ Options" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.start_options_open = !this.start_options_open;
                cx.notify();
            }));
        let separate_copy = open.then(|| {
            div()
                .id("start-separate-copy")
                .w_full()
                .max_w(px(420.))
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(ui::radius(10.))
                .bg(theme::panel())
                .border_1()
                .border_color(theme::border())
                .cursor_pointer()
                .hover(|s| s.bg(theme::surface()))
                .tooltip(ui::tip("Uses a git worktree (.claude/worktrees). Applies when the first message is sent."))
                .child(div().flex_1().min_w_0().flex().flex_col().child(SEPARATE_COPY).child(div().text_xs().text_color(theme::dim()).child(SEPARATE_COPY_WHY)))
                .child(switch(self.worktree))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_worktree(cx)))
        });
        Some(div().flex_none().w_full().flex().flex_col().items_center().gap_2().child(header).children(separate_copy))
    }

    /// Home state before the first message: the mark, the folder question, Options and example tasks.
    pub(super) fn empty_state(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chat = crate::no_folder::is(&self.cwd);
        let starters = greeting::starters(self.uid, in_git_repo(&self.cwd), chat);
        let cards = starters.into_iter().enumerate().map(|(i, (glyph, title, prompt))| {
            ui::enter_staggered(
                div()
                    .id(("starter", i))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded(ui::radius(12.))
                    .cursor_pointer()
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::border())
                    .hover(|s| s.bg(theme::surface()).border_color(theme::accent().opacity(0.5)))
                    .active(|s| s.opacity(0.8))
                    .min_w_0()
                    // The title takes the row's remaining width so it wraps inside the card instead of being clipped
                    // by its own single-line measurement; the glyph never shrinks. The glyph's box is one title line tall
                    // and centres the icon, so it lines up with the first line of the title even when the title wraps.
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(div().flex_none().h(rems(1.35)).flex().items_center().child(ui::glyph(glyph, 16., theme::accent())))
                            .child(div().flex_1().min_w_0().line_height(rems(1.35)).font_weight(FontWeight::SEMIBOLD).child(title)),
                    )
                    .child(div().pl_5().text_xs().line_height(rems(1.2)).text_color(theme::dim()).child(prompt))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.composer.update(cx, |c, cx| c.set_text(prompt, cx));
                        w.focus(&this.composer.focus_handle(cx));
                    })),
                ("starter-in", i),
                700,
                0.25 + i as f32 * 0.1,
                10.,
            )
        });
        let cards: Vec<_> = cards.collect();
        let home = div()
            .id("home")
            .size_full()
            .track_scroll(&self.scrolls.home)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_5()
            .px_6()
            .py_6()
            .child(ui::enter(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(ui::brand_mark(40.))
                    .child(div().pt_2().text_xl().font_weight(FontWeight::SEMIBOLD).child(if chat { "Chat with Claude, no folder needed" } else { "Which folder should Claude work in?" })),
                "home-hero",
                560,
                14.,
            ))
            .child(self.folder_row(cx))
            .children(self.start_options(cx))
            .child(div().w_full().max_w(px(600.)).flex().flex_col().gap_2().child(ui::label(if chat { "Try asking" } else { "Try a task" })).child(div().w_full().grid().grid_cols(2).gap_2().children(cards)));
        div().relative().size_full().child(home).child(ui::scrollbar("home", self.scrolls.home.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn current_folder_comes_first_and_is_not_repeated() {
        let p = |s: &str| PathBuf::from(s);
        let others = [p("a"), p("here"), p("b"), p("c"), p("d")];
        assert_eq!(folder_choices(&p("here"), &others), [p("here"), p("a"), p("b"), p("c")]);
        assert_eq!(folder_choices(&p("here"), &[]), [p("here")]);
    }

    #[test]
    fn folders_with_one_name_are_told_apart_by_their_parent() {
        let folders = [PathBuf::from("a/work"), PathBuf::from("b/work"), PathBuf::from("b/ccx")];
        assert_eq!(folder_labels(&folders), ["a/work", "b/work", "ccx"]);
    }
}
