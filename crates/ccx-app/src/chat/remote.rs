//! Remote Control: the Environment card switch and its state.

use super::*;

impl ChatView {
    /// Turn Remote Control on or off. With no live process the choice is kept and applied when the session starts
    /// (the process is spawned on the first message), and again whenever it is respawned.
    pub(super) fn toggle_remote(&mut self, cx: &mut Context<Self>) {
        let on = !self.transcript.remote.wanted;
        if on && self.lacks_prompt_hook() {
            self.restart_with_prompt_hook();
            cx.notify();
            return;
        }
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

    /// Started without the new-session hook (it only rides along while Remote Control is on): restart the process
    /// with `--resume` so a `ccx new` prompt from the phone is caught. The new process turns Remote Control on as it
    /// starts. `resume` stays unset: our own process just wrote the transcript, and the "written elsewhere" check would
    /// take that for another app; the spawn resumes the transcript's session id.
    fn restart_with_prompt_hook(&mut self) {
        ccx_log::info!("remote control: restarting uid={} to add the new-session hook", self.uid);
        self.stop_session();
        self.transcript.remote.wanted = true;
        self.transcript.remote.error = None;
        self.ensure_session();
    }

    /// Remote Control was turned on while the process could not be restarted (see `holds_work`): restart it as soon
    /// as it can be, so `ccx new` works from then on. Runs once per frame for the visible session and, through
    /// `pump_parked`, for each parked one.
    pub(super) fn add_prompt_hook_when_idle(&mut self) {
        if self.transcript.remote.wanted && !self.preparing && self.lacks_prompt_hook() {
            self.restart_with_prompt_hook();
        }
    }

    /// A live process without the new-session hook while that setting is on, and safe to restart (a restart would
    /// lose nothing, see `holds_work`). A busy process keeps Remote Control without the hook until it is idle
    /// (`add_prompt_hook_when_idle`). Never when the hook command cannot be built, since every restart would then come
    /// up without it again.
    fn lacks_prompt_hook(&self) -> bool {
        self.settings.rc_new_session
            && !self.holds_work()
            && self.session.as_ref().is_some_and(|s| s.is_alive() && s.config.prompt_hook.is_none())
            && crate::new_session::hook_command(&self.settings).is_some()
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
        let supported = self.agent.capabilities().remote_control;
        let switch = ui::toggle("remote-toggle", on)
            .tooltip(ui::tip(if supported { "Continue this session from claude.ai or the Claude phone app" } else { "Remote Control is only available for Claude sessions" }))
            .when(!supported, |s| s.opacity(0.4))
            .on_click(cx.listener(move |this, _, _, cx| if supported { this.toggle_remote(cx) }));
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
                            .child(ui::ellipsis(url))
                            .on_click(move |_, _, cx| cx.open_url(&open)),
                    )
                    .child(ui::button("remote-copy", "⧉", ui::Kind::Ghost).text_xs().tooltip(ui::tip("Copy link")).on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))))
            }))
            .children(rc.error.clone().map(|e| div().text_color(theme::danger()).child(e)))
    }
}
