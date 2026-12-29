//! The row of a call that starts another agent: an accented card that stays on screen, saying which agent it is and
//! whether it is still working.

use super::*;
use ccx_session::transcript::{background_agent_id, memory_op, spawn, Spawn};

/// Where the agent a call started stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum AgentState<'a> {
    NeedsApproval,
    /// The call is still open: its agent is working inside this turn.
    Working,
    /// The call returned at once and the agent is still on the CLI's background list, under this task id.
    Background(&'a str),
    /// A background agent that is off that list.
    Ended,
    Finished,
    /// Codex returns when the agent has started and says nothing more about it here.
    Started,
    Failed,
    Stopped,
}

pub(super) fn agent_state<'a>(status: ToolStatus, result: Option<&'a str>, running: &[ccx_proto::BackgroundTask], codex: bool) -> AgentState<'a> {
    match status {
        ToolStatus::AwaitingPermission => AgentState::NeedsApproval,
        ToolStatus::Running => AgentState::Working,
        ToolStatus::Error => AgentState::Failed,
        ToolStatus::Aborted => AgentState::Stopped,
        ToolStatus::Done if codex => AgentState::Started,
        ToolStatus::Done => match result.and_then(background_agent_id) {
            Some(id) if running.iter().any(|t| t.task_id == id) => AgentState::Background(id),
            Some(_) => AgentState::Ended,
            None => AgentState::Finished,
        },
    }
}

/// Calls whose row never folds into a collapsed run: a new agent and a memory write must not go unnoticed.
pub(super) fn stays_visible(t: &ToolItem) -> bool {
    spawn(&t.name, t.input.as_ref()).is_some() || memory_op(&t.name, t.input.as_ref()).is_some()
}

fn title(state: AgentState) -> &'static str {
    match state {
        AgentState::NeedsApproval => "Spawn an agent?",
        AgentState::Failed => "Agent failed",
        AgentState::Stopped => "Agent stopped",
        _ => "Spawned agent",
    }
}

fn chip(text: &str, color: Hsla) -> Div {
    div().flex_none().max_w(px(180.)).truncate().px_1p5().rounded(ui::radius(6.)).bg(color.opacity(0.14)).text_xs().text_color(color).child(ui::ellipsis(text.to_owned()))
}

impl ChatView {
    /// The header of an agent card, between nothing and the open/closed chevron.
    pub(super) fn agent_header(&self, item_ix: usize, t: &ToolItem, s: &Spawn) -> Vec<AnyElement> {
        let state = agent_state(t.status, t.result.as_deref(), &self.transcript.background, self.agent == ccx_session::Agent::Codex);
        let live = |color: Hsla, text: String| div().flex().flex_none().items_center().gap_1().text_xs().text_color(color).child(ui::spinner(("agent-spin", item_ix), color)).child(text).into_any_element();
        let timed = |label: &str, time: Option<String>| time.map_or_else(|| label.to_owned(), |t| format!("{label}  ·  {t}"));
        let status = match state {
            AgentState::Working if self.tools_in_flight() => live(theme::accent(), timed("Working", Some(super::cards::format_elapsed(t.started.elapsed())))),
            AgentState::Working => chip("Running", theme::dim()).into_any_element(),
            // No spinner: it can work for a long time and a looping animation would keep the window redrawing.
            AgentState::Background(id) => chip(&timed("Working in background", self.task_elapsed(id)), theme::accent()).into_any_element(),
            AgentState::NeedsApproval => chip("Needs approval", theme::warn()).into_any_element(),
            AgentState::Finished => div().flex().flex_none().items_center().gap_1().text_xs().text_color(theme::ok()).child(ui::glyph("✓", 12., theme::ok())).child("Finished").into_any_element(),
            AgentState::Ended => chip("Ended", theme::dim()).into_any_element(),
            AgentState::Started => chip("Started", theme::accent()).into_any_element(),
            AgentState::Failed => chip("Error", theme::danger()).into_any_element(),
            AgentState::Stopped => chip("Stopped", theme::dim()).into_any_element(),
        };
        let mut parts = vec![
            div().w(px(22.)).flex_none().flex().justify_center().child(ui::glyph("⚇", 15., theme::accent())).into_any_element(),
            div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(theme::accent()).child(title(state)).into_any_element(),
        ];
        parts.extend(s.kind.map(|k| chip(k, theme::accent()).into_any_element()));
        parts.push(div().flex_1().min_w_0().truncate().text_color(theme::text()).child(ui::ellipsis(s.description.unwrap_or_default().to_owned())).into_any_element());
        parts.extend(s.model.map(|m| chip(m, theme::dim()).into_any_element()));
        parts.push(status);
        parts
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in `gpui::test`, which shadows the std `#[test]`.
    use super::{agent_state, AgentState, ToolStatus};

    #[test]
    fn a_background_agent_is_working_until_it_leaves_the_task_list() {
        let notice = "Async agent launched successfully.\nagentId: a1 (internal)";
        let running = [ccx_proto::BackgroundTask { task_id: "a1".into(), task_type: "local_agent".into(), description: "review".into() }];
        assert_eq!(agent_state(ToolStatus::Done, Some(notice), &running, false), AgentState::Background("a1"));
        assert_eq!(agent_state(ToolStatus::Done, Some(notice), &[], false), AgentState::Ended);
        assert_eq!(agent_state(ToolStatus::Done, Some("All good."), &running, false), AgentState::Finished);
        assert_eq!(agent_state(ToolStatus::Done, Some(""), &[], true), AgentState::Started);
        assert_eq!(agent_state(ToolStatus::Running, None, &[], false), AgentState::Working);
    }
}
