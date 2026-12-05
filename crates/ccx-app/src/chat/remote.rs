//! Remote Control: the Environment card switch and its state.

use super::*;

impl ChatView {
    /// Turn Remote Control on or off. With no live process the choice is kept and applied when the session starts
    /// (the process is spawned on the first message), and again whenever it is respawned.
    pub(super) fn toggle_remote(&mut self, cx: &mut Context<Self>) {
        let on = !self.transcript.remote.wanted;
        match self.session.as_ref().filter(|s| s.is_alive()) {
            Some(s) => match s.set_remote_control(on) {
                Ok(id) => self.transcript.remote.requested(id, on),
                Err(e) => self.transcript.remote.error = Some(format!("Could not change Remote Control: {e}")),
            },
            None => {
                self.transcript.remote.wanted = on;
                self.transcript.remote.error = None;
            }
        }
        cx.notify();
    }

    /// Environment card row: Remote Control switch, its state, the link to continue elsewhere and any error.
    pub(super) fn remote_row(&self, cx: &mut Context<Self>) -> Div {
        let rc = &self.transcript.remote;
        let on = rc.wanted;
        let color = match rc.state.as_str() {
            "connected" => theme::ok(),
            "failed" => theme::danger(),
            _ => theme::dim(),
        };
        let switch = ui::button("remote-toggle", if on { "Turn off" } else { "Turn on" }, if on { ui::Kind::Secondary } else { ui::Kind::Ghost })
            .text_xs()
            .tooltip(ui::tip("Continue this session from claude.ai or the Claude phone app"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_remote(cx)));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().flex().flex_col().min_w_0().child(div().text_color(theme::dim()).child("Remote control")).child(div().text_color(color).child(rc.label())))
                    .child(switch),
            )
            .children(rc.url.clone().filter(|_| on).map(|url| {
                let (open, copy) = (url.clone(), url.clone());
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("remote-url")
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(theme::accent())
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(url)
                            .on_click(move |_, _, cx| cx.open_url(&open)),
                    )
                    .child(ui::button("remote-copy", "⧉", ui::Kind::Ghost).text_xs().tooltip(ui::tip("Copy link")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))))
            }))
            .children(rc.error.clone().map(|e| div().text_color(theme::danger()).child(e)))
    }
}
