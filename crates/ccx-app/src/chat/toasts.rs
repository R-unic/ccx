//! Window-level toasts: app notifications (rebuild, theme, settings, session cap) that belong to ccx, not to the
//! conversation that happened to be on screen, so they never become transcript rows.

use super::*;

/// How long an information toast stays. Errors stay until dismissed.
const INFO_FOR: Duration = Duration::from_secs(6);
/// Oldest toasts are dropped past this many.
const MAX_TOASTS: usize = 4;
/// Longest text drawn; the Copy button still takes all of it.
const SHOWN_LINES: usize = 12;
const SHOWN_CHARS: usize = 900;

/// Key shared by every rebuild status, so each one replaces the last.
pub(super) const REBUILD_TOAST: &str = "rebuild";
/// The `Rebuild` binding (main.rs) as shown on a keycap.
const REBUILD_KEYS: &str = "Ctrl+Shift+R";

pub(super) struct Toast {
    id: u64,
    key: Option<&'static str>,
    pub notice: Notice,
    /// What the rebuild keybind does from here ("to cancel"), drawn after its keycap.
    hint: Option<&'static str>,
    born: Instant,
}

#[derive(Default)]
pub(super) struct Toasts {
    pub list: Vec<Toast>,
    next: u64,
}

impl Toasts {
    fn push(&mut self, key: Option<&'static str>, notice: Notice) {
        // The same key, or the very same message again, replaces the old toast instead of stacking.
        self.list.retain(|t| !(key.is_some() && t.key == key) && t.notice != notice);
        if let Notice::Error(s) = &notice {
            ccx_log::health::record(ccx_log::health::ERROR_SHOWN, s, 1);
        }
        self.next += 1;
        self.list.push(Toast { id: self.next, key, notice, hint: None, born: Instant::now() });
        let extra = self.list.len().saturating_sub(MAX_TOASTS);
        self.list.drain(..extra);
    }

    /// Drop information toasts that have been up long enough; `hold` keeps those with that key. True if any went.
    fn expire(&mut self, now: Instant, hold: Option<&'static str>) -> bool {
        let before = self.list.len();
        self.list.retain(|t| matches!(t.notice, Notice::Error(_)) || (hold.is_some() && t.key == hold) || now.duration_since(t.born) < INFO_FOR);
        before != self.list.len()
    }
}

/// `text` cut to what a toast can hold.
fn shown(text: &str) -> String {
    let mut out: String = text.lines().take(SHOWN_LINES).collect::<Vec<_>>().join("\n");
    if let Some((i, _)) = out.char_indices().nth(SHOWN_CHARS) {
        out.truncate(i);
    }
    if out.len() < text.trim_end().len() {
        out.push('…');
    }
    out
}

impl ChatView {
    /// Show an app notification. The caller notifies the view.
    pub(super) fn toast(&mut self, n: Notice) {
        self.toasts.push(None, n);
    }

    /// A rebuild status; it replaces the previous one.
    pub(super) fn toast_rebuild(&mut self, n: Notice) {
        self.toasts.push(Some(REBUILD_TOAST), n);
    }

    /// [`Self::toast_rebuild`] with the rebuild keybind under the text; `does` says what pressing it does.
    pub(super) fn toast_rebuild_keys(&mut self, n: Notice, does: &'static str) {
        self.toast_rebuild(n);
        if let Some(t) = self.toasts.list.last_mut() {
            t.hint = Some(does);
        }
    }

    /// Called by the file watch (~0.7 s). The rebuild status stays while the build or the pending restart lasts.
    pub(super) fn expire_toasts(&mut self, cx: &mut Context<Self>) {
        let hold = (self.hot.building || self.hot.built.is_some()).then_some(REBUILD_TOAST);
        if self.toasts.expire(Instant::now(), hold) {
            cx.notify();
        }
    }

    /// The stack in the top right corner, above every page.
    pub(super) fn toast_stack(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.toasts.list.is_empty() {
            return None;
        }
        Some(div().absolute().top(px(52.)).right(px(16.)).w(px(380.)).max_w_full().flex().flex_col().gap_2().children(self.toasts.list.iter().map(|t| {
            let id = t.id;
            let rebuild = t.key == Some(REBUILD_TOAST);
            let (glyph, color, text, title) = match &t.notice {
                Notice::Info(s) => (if rebuild { "↻" } else { "ℹ" }, theme::accent(), s, rebuild.then_some("Rebuild")),
                Notice::Warn(s) => ("⚠", theme::warn(), s, None),
                Notice::Error(s) => ("⚠", theme::danger(), s, Some(if rebuild { "Rebuild failed" } else { "Error" })),
            };
            let copy = matches!(t.notice, Notice::Error(_)).then(|| {
                let full = text.clone();
                ui::icon_button(("toast-copy", id as usize), "⧉", false).tooltip(ui::tip("Copy")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(full.clone())))
            });
            // A spinner while the build runs; it is only built then, so an idle toast asks for no frames. Its braille
            // frames use only the top three of the cell's four dot rows, so it is nudged down to look centred.
            let tile = if rebuild && self.hot.building {
                div().flex().flex_none().items_center().justify_center().size(px(30.)).rounded(px(9.)).bg(color.opacity(0.1)).child(div().relative().top(px(2.)).child(ui::spinner(("toast-spin", id as usize), color)))
            } else {
                ui::glyph_tile(glyph, color, 30.)
            };
            let hint = t.hint.map(|does| div().flex().items_center().gap_1p5().mt_1().text_color(theme::dim()).child(ui::kbd(REBUILD_KEYS)).child(does));
            let content = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_xs()
                .children(title.map(|t| div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t)))
                .child({
                    let short = shown(text);
                    // A cut toast shows the rest on hover.
                    let full = (short != text.trim_end()).then(|| text.to_string());
                    div().id(("toast-text", id as usize)).when(title.is_some(), |d| d.text_color(theme::dim())).when_some(full, |d, full| d.tooltip(ui::tip_owned(full))).child(short)
                })
                .children(hint);
            ui::enter(
                div()
                    .id(("toast", id as usize))
                    .occlude()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_3()
                    .rounded(ui::radius(12.))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(color.opacity(0.3))
                    .shadow(theme::elevation(3))
                    .child(tile)
                    .child(content)
                    .child(div().flex().flex_none().children(copy).child(ui::icon_button(("toast-close", id as usize), "✕", false).tooltip(ui::tip("Dismiss")).on_click(cx.listener(move |this, _, _, cx| {
                        this.toasts.list.retain(|t| t.id != id);
                        cx.notify();
                    })))),
                ("toast-in", id as usize),
                200,
                8.,
            )
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn texts(t: &Toasts) -> Vec<&Notice> {
        t.list.iter().map(|t| &t.notice).collect()
    }

    #[test]
    fn keyed_toasts_replace_and_only_information_expires() {
        let mut t = Toasts::default();
        t.push(Some(REBUILD_TOAST), Notice::Info("Rebuilding".into()));
        t.push(None, Notice::Error("bad".into()));
        t.push(Some(REBUILD_TOAST), Notice::Info("Built".into()));
        assert_eq!(texts(&t), [&Notice::Error("bad".into()), &Notice::Info("Built".into())]);
        let later = Instant::now() + INFO_FOR * 2;
        assert!(!t.expire(later, Some(REBUILD_TOAST)), "held while the build lasts");
        assert!(t.expire(later, None));
        assert_eq!(texts(&t), [&Notice::Error("bad".into())]);
    }

    #[test]
    fn the_stack_is_bounded_and_long_text_is_cut() {
        let mut t = Toasts::default();
        for i in 0..MAX_TOASTS + 3 {
            t.push(None, Notice::Info(i.to_string()));
        }
        assert_eq!(t.list.len(), MAX_TOASTS);
        assert_eq!(shown("short\n"), "short\n".trim_end());
        assert!(shown(&"x\n".repeat(40)).ends_with('…'));
        assert_eq!(shown(&"é".repeat(2000)).chars().count(), SHOWN_CHARS + 1);
    }
}
