//! "Keeps coming back" in the Self-improvement view: failures met in several sessions of this folder, found locally
//! (`ccx_workflow::failures`), and one retro of one of them given every example.

use super::improve::{dollars, RETRO_BUDGET_USD};
use super::improve_view::{empty, panel};
use super::*;
use ccx_workflow::failures::{self, kind_words, Failure};
use ccx_workflow::inbox::{Decided, Inbox};

/// Failures listed, most widespread first.
const SHOWN: usize = 4;
const TITLE: &str = "Keeps coming back";

#[derive(Default)]
pub(super) struct Recurrences {
    /// The folder looked at and what was found there, reviewed or not.
    pub(super) found: Option<(PathBuf, Vec<Failure>)>,
    pub(super) loading: bool,
    /// The failure whose retro waits for its second click.
    confirm: Option<String>,
}

/// What [`super::improve::Improve::running`] holds while the retro of a failure runs.
fn running_key(key: &str) -> String {
    format!("failure:{key}")
}

/// "2 of 3 accepted from failure retros, 5 of 12 from session retros", once a failure retro's proposal was decided.
fn compared((failure, session): (Decided, Decided)) -> Option<String> {
    let of = |d: Decided| format!("{} of {}", d.accepted, d.decided);
    (failure.decided > 0).then(|| format!("Accepted so far: {} from these, {} from session retros.", of(failure), of(session)))
}

impl ChatView {
    /// Look through the folder's recent sessions off the UI thread (no tokens).
    pub(super) fn failures_load(&mut self, cx: &mut Context<Self>) {
        if self.improve_ui.failures.loading {
            return;
        }
        self.improve_ui.failures.loading = true;
        self.improve_ui.failures.confirm = None;
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let folder = cwd.clone();
            let found = cx
                .background_executor()
                .spawn(async move {
                    if cfg!(test) {
                        return Vec::new();
                    }
                    ccx_history::LocalBackend::default_dir().map(|d| failures::in_folder(&d, &folder)).unwrap_or_default()
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.improve_ui.failures.loading = false;
                t.improve_ui.failures.found = Some((cwd, found));
                cx.notify();
            });
        })
        .detach();
    }

    /// "Review all examples": one retro of one failure. The first click only asks.
    pub(super) fn run_failure_retro(&mut self, failure: Failure, cx: &mut Context<Self>) {
        let key = running_key(&failure.key);
        if self.improve.running.contains(&key) {
            return;
        }
        if self.improve_ui.failures.confirm.as_deref() != Some(failure.key.as_str()) {
            self.improve_ui.failures.confirm = Some(failure.key);
            return cx.notify();
        }
        self.improve_ui.failures.confirm = None;
        let Some(inbox_path) = Inbox::default_path() else { return };
        let (run, agent) = self.retro_runner();
        if agent == ccx_session::Agent::Claude {
            if let Err(e) = self.spend_gate(RETRO_BUDGET_USD) {
                self.toast(Notice::Error(format!("Retro not started: {e}")));
                return cx.notify();
            }
        }
        let folder = ccx_history::project_of(&self.cwd);
        let tasks = super::ccx_tasks_view::retro_target();
        self.improve.running.insert(key.clone());
        self.toast(Notice::Info(format!("Reviewing {} examples of one failure (one short {} run)…", failure.examples.len(), agent.name())));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move { failures::retro_failure(&folder, &failure, &inbox_path, tasks.as_deref(), &*run).map(|r| (r, Inbox::load(&inbox_path))) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.improve.running.remove(&key);
                match r {
                    Ok((rep, inbox)) => {
                        this.improve.inbox = inbox;
                        this.ccx_tasks.reload();
                        let cost = dollars(rep.cost_usd, 3).map(|c| format!(" ({c})")).unwrap_or_default();
                        let found = match rep.added + rep.tasks {
                            0 => "nothing new to propose".to_owned(),
                            n => format!("{n} suggestion{} to review", if n == 1 { "" } else { "s" }),
                        };
                        this.toast(Notice::Info(format!("Recurring failure reviewed: {found}{cost}.")));
                    }
                    Err(e) => {
                        ccx_log::warn!("retro of a recurring failure failed: {e}");
                        this.toast(Notice::Error(format!("Retro failed: {e}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The failures still to be looked at. `None` when there are none and nothing to compare.
    pub(super) fn failures_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = &self.improve_ui.failures;
        let Some((_, found)) = state.found.as_ref().filter(|(folder, _)| *folder == self.cwd) else {
            return state.loading.then(|| panel(TITLE).child(ui::loading("Looking through recent sessions").text_xs()));
        };
        let open = failures::open(found.clone(), &self.improve.inbox, &self.cwd);
        let rate = compared(self.improve.inbox.decided());
        if open.is_empty() && rate.is_none() {
            return None;
        }
        let mut p = panel(TITLE);
        if open.is_empty() {
            p = p.child(empty("No failure is waiting for a retro of its own."));
        }
        for (i, f) in open.into_iter().take(SHOWN).enumerate() {
            let (example, rule) = (f.examples.first().cloned(), f.broken_rule.clone());
            let what = match f.broken_rule {
                Some(_) => format!("{} in {} sessions, though CLAUDE.md has a rule against it", kind_words(f.kind), f.sessions),
                None => format!("{}, in {} of the last {} sessions", kind_words(f.kind), f.sessions, f.scanned),
            };
            let action: AnyElement = if self.improve.running.contains(&running_key(&f.key)) {
                empty("Reviewing…").into_any_element()
            } else {
                let asking = state.confirm.as_deref() == Some(f.key.as_str());
                let label = match (asking, self.settings.retro_agent) {
                    (true, ccx_session::Agent::Claude) => format!("Run (≤${RETRO_BUDGET_USD:.2})"),
                    (true, _) => "Run".to_owned(),
                    (false, _) if f.broken_rule.is_some() => "Make it a check".to_owned(),
                    (false, _) => "Review all examples".to_owned(),
                };
                ui::button(("imp-failure", i), label, if asking { Kind::Primary } else { Kind::Ghost })
                    .tooltip(ui::tip_owned(format!("One short {} run given {} examples of this failure. Its suggestions wait for your review.", self.settings.retro_agent.name(), f.examples.len())))
                    .on_click(cx.listener(move |t, _, _, cx| t.run_failure_retro(f.clone(), cx)))
                    .into_any_element()
            };
            p = p.child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().w_full().min_w_0().child(what))
                            .children(rule.map(|r| div().w_full().min_w_0().line_clamp(2).text_xs().child(r)))
                            .children(example.map(|e| div().w_full().min_w_0().line_clamp(2).text_xs().text_color(theme::dim()).child(format!("{} → {}", e.context, e.excerpt)))),
                    )
                    .child(div().flex_none().child(action)),
            );
        }
        Some(p.children(rate.map(|r| empty(&r))).child(empty("Found in your saved sessions, no tokens. Corrections and interrupts stay with each session's retro.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // `super::*` brings gpui's `test` attribute with it.
    use core::prelude::v1::test;

    #[test]
    fn the_rates_are_compared_once_a_failure_retro_was_decided() {
        let d = |accepted, decided| Decided { accepted, decided };
        assert_eq!(compared((d(0, 0), d(5, 12))), None);
        assert_eq!(compared((d(2, 3), d(5, 12))).unwrap(), "Accepted so far: 2 of 3 from these, 5 of 12 from session retros.");
    }
}
