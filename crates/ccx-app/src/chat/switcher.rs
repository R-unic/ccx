//! Ctrl+K quick switcher: type a few letters of a session's name or folder and jump to it. Lists the live sessions
//! first (with their status), then this folder's recent saved sessions that have no process yet.

use super::*;
use crate::composer::MenuKey;

pub(super) struct SwitcherUi {
    pub open: bool,
    pub input: Option<Entity<Composer>>,
    pub sel: usize,
}

impl SwitcherUi {
    pub fn new() -> Self {
        SwitcherUi { open: false, input: None, sel: 0 }
    }
}

#[derive(Clone)]
pub(super) enum Target {
    Live(u64),
    Saved(Box<ccx_history::SessionInfo>),
}

#[derive(Clone)]
pub(super) struct Entry {
    pub target: Target,
    pub title: String,
    pub folder: String,
    /// "Working", "Needs permission", ... for a live session that is not idle.
    pub note: Option<&'static str>,
    pub current: bool,
}

/// True when every whitespace-separated word of `query` occurs in `hay` (case-insensitive). An empty query matches.
pub(super) fn matches_query(hay: &str, query: &str) -> bool {
    let hay = hay.to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

fn folder_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

impl ChatView {
    pub(super) fn toggle_switcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.switcher.open {
            return self.close_switcher(w, cx);
        }
        if self.switcher.input.is_none() {
            let input = cx.new(|cx| Composer::new(cx, "Jump to a session   (part of its name or folder)"));
            cx.subscribe_in(&input, w, |this, _, ev: &ComposerEvent, w, cx| match ev {
                ComposerEvent::Changed => {
                    this.switcher.sel = 0;
                    cx.notify();
                }
                ComposerEvent::Menu(MenuKey::Up) => this.switcher_move(-1, cx),
                ComposerEvent::Menu(MenuKey::Down) => this.switcher_move(1, cx),
                ComposerEvent::Menu(MenuKey::Accept) | ComposerEvent::Submit(_) => this.switcher_accept(w, cx),
                _ => {}
            })
            .detach();
            self.switcher.input = Some(input);
        }
        self.switcher.open = true;
        self.switcher.sel = 0;
        if let Some(input) = self.switcher.input.clone() {
            input.update(cx, |c, cx| {
                c.set_text("", cx);
                c.menu_open = true;
            });
            w.focus(&input.focus_handle(cx));
        }
        self.refresh_saved(cx);
        cx.notify();
    }

    pub(super) fn close_switcher(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.switcher.open = false;
        if let Some(i) = &self.switcher.input {
            i.update(cx, |c, _| c.menu_open = false);
        }
        w.focus(&self.composer.focus_handle(cx));
        cx.notify();
    }

    /// Live sessions, then saved ones without a process, filtered by the typed words.
    pub(super) fn switcher_entries(&self, cx: &App) -> Vec<Entry> {
        let query = self.switcher.input.as_ref().map(|i| i.read(cx).text().to_owned()).unwrap_or_default();
        let mut out: Vec<Entry> = self
            .live_rows()
            .into_iter()
            .map(|(uid, status, title, cwd)| Entry { target: Target::Live(uid), title, folder: folder_name(&cwd), note: Self::session_dot(status, false).map(|d| d.2), current: uid == self.uid })
            .collect();
        for s in &self.saved {
            if self.live_by_session_id(&s.id).is_some() || self.state.archived.contains(&s.id) {
                continue;
            }
            let title = self.state.names.get(&s.id).or_else(|| self.cli_names.get(&s.id)).cloned().unwrap_or_else(|| s.title.clone());
            out.push(Entry { target: Target::Saved(Box::new(s.clone())), title, folder: folder_name(&self.cwd), note: None, current: false });
        }
        out.retain(|e| matches_query(&format!("{} {}", e.title, e.folder), &query));
        out
    }

    fn switcher_move(&mut self, d: i32, cx: &mut Context<Self>) {
        let n = self.switcher_entries(cx).len();
        if n > 0 {
            self.switcher.sel = (self.switcher.sel as i32 + d).rem_euclid(n as i32) as usize;
            cx.notify();
        }
    }

    fn switcher_accept(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.switcher_entries(cx).get(self.switcher.sel).cloned() else { return };
        self.switcher_go(e.target, w, cx);
    }

    pub(super) fn switcher_go(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        self.switcher.open = false;
        if let Some(i) = &self.switcher.input {
            i.update(cx, |c, _| c.menu_open = false);
        }
        // The switcher input is no longer rendered; without moving focus back, key bindings (Ctrl+K included)
        // stop reaching this view.
        w.focus(&self.composer.focus_handle(cx));
        match target {
            Target::Live(uid) => self.switch_to(uid, cx),
            Target::Saved(info) => self.open_saved(*info, cx),
        }
        cx.notify();
    }

    pub(super) fn switcher_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.switcher.open {
            return None;
        }
        let input = self.switcher.input.clone()?;
        let entries = self.switcher_entries(cx);
        let empty = entries.is_empty();
        let rows = entries.into_iter().enumerate().map(|(i, e)| {
            let target = e.target.clone();
            div()
                .id(("switch", i))
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(ui::radius(8.))
                .cursor_pointer()
                .when(i == self.switcher.sel, |d| d.bg(theme::surface()))
                .hover(|s| s.bg(theme::surface()))
                .on_click(cx.listener(move |t, _, w, cx| t.switcher_go(target.clone(), w, cx)))
                .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(e.title)))
                .children(e.note.map(|n| div().flex_none().text_xs().text_color(theme::accent()).child(n)))
                .children(e.current.then(|| div().flex_none().text_xs().text_color(theme::dim()).child("open now")))
                .child(div().flex_none().text_xs().text_color(theme::dim()).child(e.folder))
        });
        Some(
            div()
                .id("switcher-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .justify_center()
                .pt(px(90.))
                .px_4()
                .bg(gpui::black().opacity(0.35))
                .on_click(cx.listener(|t, _, w, cx| t.close_switcher(w, cx)))
                .child(ui::enter(
                    div()
                        .id("switcher-card")
                        .w(px(560.))
                        .max_w_full()
                        .max_h(px(440.))
                        .flex()
                        .flex_col()
                        .rounded(ui::radius(16.))
                        .overflow_hidden()
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(3))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().flex().items_center().gap_2().px_4().py_3().border_b_1().border_color(theme::border()).child(ui::glyph("⇄", 16., theme::dim())).child(div().flex_1().min_w_0().child(input)))
                        .child(div().id("switcher-results").flex_1().min_h_0().overflow_y_scroll().p_2().flex().flex_col().gap_0p5().children(rows).children(empty.then(|| div().p_3().text_color(theme::dim()).child("No session matches."))))
                        .child(div().flex().justify_end().px_4().py_2().border_t_1().border_color(theme::border()).text_xs().text_color(theme::dim()).child("↑↓ choose  ·  Enter open  ·  Esc close")),
                    "switcher-in",
                    160,
                    6.,
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro

    #[test]
    fn every_word_must_match_in_any_order_ignoring_case() {
        assert!(matches_query("Fix login bug  ccx", ""));
        assert!(matches_query("Fix login bug  ccx", "LOGIN ccx"));
        assert!(matches_query("Fix login bug  ccx", "bug fix"));
        assert!(!matches_query("Fix login bug  ccx", "login docs"));
    }
}
