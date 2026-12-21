//! Plan mode's `ExitPlanMode` tool as a plan review sidebar, beside the chat like the terminal, instead of an "Allow
//! ExitPlanMode?" card.
//!
//! Wire format (checked in the CLI 2.1.336 bundle): when Claude is done planning it calls `ExitPlanMode`, which the
//! CLI asks about through the normal `can_use_tool` permission request. The plan is `input.plan` (Markdown); newer
//! CLIs may leave it out and point at the plan file with `input.planFilePath` instead. Approving is an *allow*; its
//! `updatedPermissions: [{type: "setMode", mode, destination: "session"}]` picks the mode the session continues in
//! (the same shape the CLI itself suggests for "allow edits for this session"). Change and Cancel are both a deny: its
//! message carries the user's feedback, or says the plan was cancelled.
//!
//! A Codex plan ends its turn, so it is an offer (`PendingPermission::is_offer`) and every answer is a message: approving
//! leaves plan mode and says so in the words Codex's own app uses, a change is sent as typed.

use super::*;
use ccx_md::IncrementalMd;

pub(super) const PLAN_TOOL: &str = "ExitPlanMode";
const KEEP_PLANNING: &str = "The user wants to keep planning and did not approve the plan yet. Stay in plan mode: ask what they would like changed, or refine the plan and present it again.";
/// What approving a Codex plan sends: the message Codex's own "Yes, implement this plan" sends.
const IMPLEMENT: &str = "Implement the plan.";
const CANCELLED: &str = "The user cancelled this plan. Do not carry it out and do not propose another one yet. Stop here and wait for their next message.";
/// Selection keys of the plan's text: far above any transcript row, so they never collide with list rows, yet small
/// enough for `md_view`, which multiplies ids by 64 per nesting level.
const ROW_BASE: usize = 1 << 32;

/// The plan of an `ExitPlanMode` input: `plan`, else the file at `planFilePath`.
pub(super) fn plan_text(input: &Value) -> Option<String> {
    if let Some(p) = input["plan"].as_str().map(str::trim).filter(|p| !p.is_empty()) {
        return Some(p.to_owned());
    }
    let path = input["planFilePath"].as_str().filter(|p| !p.is_empty())?;
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// The `updatedPermissions` that switch the session to `mode` when the plan is approved.
pub(super) fn set_mode_update(mode: PermissionMode) -> Value {
    serde_json::json!({ "type": "setMode", "mode": mode.as_str(), "destination": "session" })
}

/// Modes the user can continue in after approving, the most careful first: it is the primary button (never
/// skip-permissions, hard rule 5).
pub(super) const APPROVE_MODES: [(PermissionMode, &str, &str); 3] = [
    (PermissionMode::Default, "Approve", "Starts, and asks before it changes a file (ask before edits mode)"),
    (PermissionMode::AcceptEdits, "Approve and allow edits", "Starts and changes files without asking (accept edits mode)"),
    (PermissionMode::Auto, "Approve in Auto mode", "Starts in Auto mode"),
];

/// The plan under review: the first pending permission.
pub(super) struct PlanState {
    pub request_id: String,
    pub md: IncrementalMd,
    pub path: Option<String>,
    /// The "Change" feedback box is open.
    pub feedback_open: bool,
}

impl ChatView {
    /// Keep `self.plan` in step with the first pending permission: built when an `ExitPlanMode` request comes first,
    /// dropped when it is gone.
    pub(super) fn plan_sync(&mut self, cx: &mut Context<Self>) {
        let p = self.transcript.permissions.first().filter(|p| p.tool_name == PLAN_TOOL);
        match (p, &self.plan) {
            (Some(p), Some(s)) if s.request_id == p.request_id => {}
            (Some(p), _) => {
                // Nothing to review (no plan text, no readable file): the ordinary permission card handles it.
                self.plan = plan_text(&p.input).map(|text| {
                    let mut md = IncrementalMd::from_text(&text, None);
                    md.finish();
                    PlanState { request_id: p.request_id.clone(), md, path: p.input["planFilePath"].as_str().map(str::to_owned), feedback_open: false }
                });
                let ask = format!("What should {} change in the plan?", self.agent.name());
                self.plan_feedback.update(cx, |c, cx| {
                    c.clear(cx);
                    c.set_placeholder(ask, cx);
                });
            }
            (None, Some(_)) => self.plan = None,
            (None, None) => {}
        }
    }

    pub(super) fn plan_showing(&self) -> bool {
        self.plan.is_some()
    }

    pub(super) fn plan_approve(&mut self, mode: PermissionMode, w: &mut Window, cx: &mut Context<Self>) {
        if self.plan.take().is_none() {
            return;
        }
        ccx_log::info!("plan approved, continuing in {}", mode.as_str());
        if self.offered() {
            self.set_mode(mode, cx);
            self.send_typed(IMPLEMENT.to_owned(), cx);
        } else {
            self.answer_permission(Decision::AllowSetMode(mode), cx);
        }
        w.focus(&self.composer.focus_handle(cx));
    }

    /// The plan under review ended its turn: nothing waits for the answer.
    fn offered(&self) -> bool {
        self.transcript.permissions.first().is_some_and(|p| p.is_offer())
    }

    /// Deny with the feedback (or a default "keep planning" note when there is none).
    pub(super) fn plan_keep_planning(&mut self, feedback: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.plan.take().is_none() {
            return;
        }
        let f = feedback.trim();
        if self.offered() {
            // No feedback: the plan is put away and the box is open for the next thought, still in plan mode.
            if f.is_empty() {
                self.transcript.close_offers(None);
            } else {
                self.send_typed(f.to_owned(), cx);
            }
            self.plan_feedback.update(cx, |c, cx| c.clear(cx));
            return w.focus(&self.composer.focus_handle(cx));
        }
        let msg = if f.is_empty() { KEEP_PLANNING.to_owned() } else { format!("The user did not approve the plan yet. Stay in plan mode and revise it. Their feedback: {f}") };
        self.answer_permission(Decision::Deny(msg), cx);
        self.plan_feedback.update(cx, |c, cx| c.clear(cx));
        w.focus(&self.composer.focus_handle(cx));
    }

    /// Turn the plan down altogether.
    pub(super) fn plan_cancel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.plan.take().is_none() {
            return;
        }
        self.answer_permission(Decision::Deny(CANCELLED.to_owned()), cx);
        self.plan_feedback.update(cx, |c, cx| c.clear(cx));
        w.focus(&self.composer.focus_handle(cx));
    }

    /// Esc: close the feedback box if open, else open it (the plan is never dismissed by accident).
    pub(super) fn plan_escape(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.plan.as_mut() else { return };
        p.feedback_open = !p.feedback_open;
        let h = if p.feedback_open { self.plan_feedback.focus_handle(cx) } else { self.composer.focus_handle(cx) };
        w.focus(&h);
        cx.notify();
    }

    /// The review panel, in the terminal's place at the right of the chat until the plan is answered.
    pub(super) fn plan_panel(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.plan.as_ref()?;
        let blocks: Vec<AnyElement> = p
            .md
            .committed()
            .iter()
            .map(|b| &**b)
            .chain(p.md.tail().iter())
            .enumerate()
            .map(|(i, b)| crate::md_view::render_narrow(b, ROW_BASE + i))
            .collect();
        let more = self.transcript.permissions.len() - 1;

        let mut approve = div().flex().flex_wrap().items_center().gap_2();
        let modes = PermissionMode::modes_for(self.agent);
        for (i, (mode, label, tip)) in APPROVE_MODES.iter().filter(|m| modes.contains(&m.0)).enumerate() {
            let mode = *mode;
            let kind = if i == 0 { Kind::Primary } else { Kind::Secondary };
            approve = approve.child(ui::button(("plan-approve", i), *label, kind).tooltip(ui::tip(tip)).on_click(cx.listener(move |this, _, w, cx| this.plan_approve(mode, w, cx))));
        }
        let footer = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(approve)
                    .child(div().flex_1())
                    .child(
                        ui::button("plan-change", "Change", Kind::Secondary)
                            .tooltip(ui::tip_owned(format!("Tell {} what to change  ·  Esc", self.agent.name())))
                            .on_click(cx.listener(|this, _, w, cx| this.plan_escape(w, cx))),
                    )
                    .child(
                        ui::button("plan-cancel", "Cancel", Kind::Ghost)
                            .tooltip(ui::tip_owned(format!("Turn this plan down. {} stops and waits for you.", self.agent.name())))
                            .on_click(cx.listener(|this, _, w, cx| this.plan_cancel(w, cx))),
                    ),
            )
            .children(p.feedback_open.then(|| {
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(div().flex_1().min_w_0().px_3().py_2().rounded(ui::radius(8.)).bg(theme::code_bg()).border_1().border_color(theme::border()).child(self.plan_feedback.clone()))
                    .child(ui::button("plan-send-feedback", "Send feedback", Kind::Secondary).on_click(cx.listener(|this, _, w, cx| {
                        let text = this.plan_feedback.read(cx).text().to_owned();
                        this.plan_keep_planning(text, w, cx);
                    })))
            }));

        // The plan file's path is detail: it stays one hover away.
        let tip = p.path.clone();
        Some(
            div()
                .id("plan-panel")
                .flex_none()
                .w(ui::px(width))
                .h_full()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .border_l_1()
                .border_color(theme::divider())
                .bg(theme::panel())
                .font_family(ui::SANS)
                .child(
                    div()
                        .id("plan-header")
                        .when_some(tip, |d, path| d.tooltip(ui::tip_owned(path)))
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(ui::glyph_tile("☰", theme::accent(), 30.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{}'s plan: review before it starts", self.agent.name())))
                                .child(div().text_xs().text_color(theme::dim()).truncate().child("Nothing changes until you approve.")),
                        )
                        .children((more > 0).then(|| div().flex_none().px_2().rounded_full().bg(theme::surface()).text_xs().text_color(theme::dim()).child(format!("+{more} more waiting")))),
                )
                .child(
                    div()
                        .id("plan-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_3()
                        .py_2()
                        .rounded(ui::radius(8.))
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(blocks),
                )
                .child(footer)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    #[test]
    fn plan_comes_from_input_or_its_file() {
        assert_eq!(plan_text(&json!({"plan": "  # Plan\n\n1. Do it  "})).as_deref(), Some("# Plan\n\n1. Do it"));
        assert!(plan_text(&json!({"plan": "   "})).is_none());
        let f = std::env::temp_dir().join(format!("ccx-plan-test-{}.md", std::process::id()));
        std::fs::write(&f, "# From file\n").unwrap();
        assert_eq!(plan_text(&json!({"planFilePath": f.to_string_lossy()})).as_deref(), Some("# From file"));
        let _ = std::fs::remove_file(&f);
        assert!(plan_text(&json!({"planFilePath": f.to_string_lossy()})).is_none());
    }

    #[test]
    fn approval_sets_the_mode_for_the_session() {
        assert_eq!(set_mode_update(PermissionMode::AcceptEdits), json!({"type":"setMode","mode":"acceptEdits","destination":"session"}));
        assert!(APPROVE_MODES.iter().all(|(m, _, _)| *m != PermissionMode::Plan));
    }
}
