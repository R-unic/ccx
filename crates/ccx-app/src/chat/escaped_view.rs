//! "Fixed within days" in the Self-improvement view: bugs that got past the work in this folder, traced from git
//! (`ccx_workflow::escaped`), the weekly share of changes that needed a fix, and a retro of one case.

use super::improve::{dollars, RETRO_BUDGET_USD};
use super::improve_view::{empty, panel, tile};
use super::*;
use ccx_workflow::escaped::{self, Escape, Report, DAYS, WEEKS};
use ccx_workflow::inbox::Inbox;

/// Escaped bugs listed, newest fix first.
const SHOWN: usize = 5;
const TITLE: &str = "Fixed after shipping";

#[derive(Default)]
pub(super) struct Escapes {
    /// The folder traced and what was found there (`None` = not a git repository).
    pub(super) found: Option<(PathBuf, Option<Report>)>,
    pub(super) loading: bool,
    /// The fix whose retro waits for its second click.
    confirm: Option<String>,
}

/// What [`super::improve::Improve::running`] holds while the retro of a fix runs.
fn running_key(fix: &str) -> String {
    format!("fix:{fix}")
}

/// The traced fixes of code at most [`DAYS`] old, newest first.
fn quick(r: &Report) -> impl Iterator<Item = &Escape> {
    r.escapes.iter().filter(|e| e.age_s() <= DAYS * 86_400)
}

/// The headline figure: the newest week whose changes have all had [`DAYS`] days, as "14%" and what it is of.
fn headline(r: &Report) -> Option<(String, String)> {
    let w = r.weeks[0];
    Some((format!("{:.0}%", w.percent()?), format!("{} of {} changes {DAYS} to {} days old", w.fixed, w.work, DAYS + 7)))
}

impl ChatView {
    /// Trace the folder's recent fixes off the UI thread. The first look at a repository takes some seconds; finished
    /// traces are kept in `%APPDATA%\ccx\escaped.json`.
    pub(super) fn escapes_load(&mut self, cx: &mut Context<Self>) {
        if self.improve_ui.escapes.loading {
            return;
        }
        self.improve_ui.escapes.loading = true;
        self.improve_ui.escapes.confirm = None;
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| {
            let folder = cwd.clone();
            let report = cx
                .background_executor()
                .spawn(async move {
                    if cfg!(test) {
                        return None;
                    }
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
                    escaped::scan(&ccx_history::project_of(&folder), now, escaped::default_cache().as_deref())
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.improve_ui.escapes.loading = false;
                t.improve_ui.escapes.found = Some((cwd, report));
                cx.notify();
            });
        })
        .detach();
    }

    fn escapes_report(&self) -> Option<&Report> {
        self.improve_ui.escapes.found.as_ref().filter(|(folder, _)| *folder == self.cwd).and_then(|(_, r)| r.as_ref())
    }

    pub(super) fn escapes_tile(&self) -> Option<Div> {
        let (value, of) = headline(self.escapes_report()?)?;
        Some(tile(&format!("Fixed within {DAYS} days"), value, Some(of), None))
    }

    /// "What would have caught it?": one retro of one escaped bug. The first click only asks.
    pub(super) fn run_escape_retro(&mut self, escape: Escape, cx: &mut Context<Self>) {
        let key = running_key(&escape.fix.hash);
        if self.improve.running.contains(&key) {
            return;
        }
        if self.improve_ui.escapes.confirm.as_deref() != Some(escape.fix.hash.as_str()) {
            self.improve_ui.escapes.confirm = Some(escape.fix.hash);
            return cx.notify();
        }
        self.improve_ui.escapes.confirm = None;
        let (Some(inbox_path), Some(history)) = (Inbox::default_path(), ccx_history::LocalBackend::default_dir()) else { return };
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
        self.toast(Notice::Info(format!("Looking at what would have caught {} (one short {} run)…", escape.fix.short(), agent.name())));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    let sessions = escaped::project_sessions(&history, &folder);
                    escaped::retro_escape(&folder, &escape, &sessions, &inbox_path, tasks.as_deref(), &*run).map(|r| (r, Inbox::load(&inbox_path)))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.improve.running.remove(&key);
                match r {
                    Ok((rep, inbox)) => {
                        this.improve.inbox = inbox;
                        this.ccx_tasks.reload();
                        let cost = dollars(rep.cost_usd, 3).map(|c| format!(" ({c})")).unwrap_or_default();
                        let found = match rep.added + rep.tasks {
                            0 => "nothing would reasonably have caught it".to_owned(),
                            n => format!("{n} suggestion{} to review", if n == 1 { "" } else { "s" }),
                        };
                        let blind = if rep.session_found { "" } else { " The session that wrote the change was not found, so what it was asked is missing." };
                        this.toast(Notice::Info(format!("Escaped bug reviewed: {found}{cost}.{blind}")));
                    }
                    Err(e) => {
                        ccx_log::warn!("retro of an escaped bug failed: {e}");
                        this.toast(Notice::Error(format!("Retro failed: {e}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The weekly trend and the newest escaped bugs. `None` outside a git repository.
    pub(super) fn escapes_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Some(r) = self.escapes_report() else {
            return self.improve_ui.escapes.loading.then(|| panel(TITLE).child(ui::loading("Tracing recent fixes in git").text_xs()));
        };
        let mut p = panel(TITLE);
        if r.escapes.is_empty() {
            return Some(p.child(empty(&format!("No `fix` commit in the last {WEEKS} weeks changed earlier lines."))));
        }
        let weeks: Vec<(usize, escaped::Week)> = r.weeks.iter().copied().enumerate().filter(|(_, w)| w.work > 0).rev().collect();
        if !weeks.is_empty() {
            let max = weeks.iter().filter_map(|(_, w)| w.percent()).fold(1.0_f32, f32::max);
            let bars = weeks.iter().map(|(ago, w)| {
                let pct = w.percent().unwrap_or(0.0);
                let when = match ago {
                    0 => "newest week".to_owned(),
                    1 => "1 week earlier".to_owned(),
                    n => format!("{n} weeks earlier"),
                };
                div()
                    .id(("imp-week", *ago))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_end()
                    .gap_1()
                    .tooltip(ui::tip_owned(format!("{when}: {} of {} changes fixed within {DAYS} days", w.fixed, w.work)))
                    .child(div().text_xs().text_color(theme::dim()).child(format!("{pct:.0}%")))
                    .child(div().w_full().h(px((pct / max * 36.0).max(2.0))).rounded(ui::radius(3.)).bg(theme::warn().opacity(0.8)))
            });
            p = p.child(div().text_xs().text_color(theme::dim()).child(format!("Share of each week's changes that a fix corrected within {DAYS} days, older to newer."))).child(div().w_full().flex().items_end().gap_2().children(bars));
        }
        let listed: Vec<&Escape> = quick(r).take(SHOWN).collect();
        if listed.is_empty() {
            return Some(p.child(empty(&format!("No fix of code at most {DAYS} days old."))));
        }
        for (i, e) in listed.into_iter().enumerate() {
            let action: AnyElement = if self.improve.running.contains(&running_key(&e.fix.hash)) {
                empty("Reviewing…").into_any_element()
            } else if self.improve.inbox.escape_reviewed(&e.fix.hash) {
                empty("Reviewed").into_any_element()
            } else {
                let asking = self.improve_ui.escapes.confirm.as_deref() == Some(e.fix.hash.as_str());
                let claude = self.settings.retro_agent == ccx_session::Agent::Claude;
                let label = match (asking, claude) {
                    (true, true) => format!("Run (≤${RETRO_BUDGET_USD:.2})"),
                    (true, false) => "Run".to_owned(),
                    (false, _) => "What would have caught it?".to_owned(),
                };
                let one = e.clone();
                ui::button(("imp-escape", i), label, if asking { Kind::Primary } else { Kind::Ghost })
                    .tooltip(ui::tip_owned(format!("One short {} run given what was asked, the change and the fix. Its suggestions wait for your review.", self.settings.retro_agent.name())))
                    .on_click(cx.listener(move |t, _, _, cx| t.run_escape_retro(one.clone(), cx)))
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
                            .child(div().w_full().min_w_0().line_clamp(2).child(e.fix.subject.clone()))
                            .child(div().w_full().min_w_0().line_clamp(2).text_xs().text_color(theme::dim()).child(format!("{} after {} {}", e.age(), e.origin.short(), e.origin.subject))),
                    )
                    .child(div().flex_none().child(action)),
            );
        }
        Some(p.child(empty("Traced from git alone, no tokens. A fix that only adds lines cannot be traced.")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ccx_workflow::escaped::{Commit, Week};
    // `super::*` brings gpui's `test` attribute with it.
    use core::prelude::v1::test;

    fn escape(age_days: u64) -> Escape {
        let commit = |at_s: u64, s: &str| Commit { hash: format!("{s:0<40}"), at_s, subject: s.into() };
        Escape { fix: commit(age_days * 86_400 + 100, "fix: it"), origin: commit(100, "feat: it"), lines: 1, files: vec![] }
    }

    #[test]
    fn only_quick_fixes_are_listed_and_the_newest_settled_week_leads() {
        let mut weeks = [Week::default(); WEEKS];
        let none = Report { escapes: vec![], weeks, fixes: 0 };
        assert_eq!(headline(&none), None);
        weeks[0] = Week { work: 50, fixed: 7 };
        let r = Report { escapes: vec![escape(1), escape(9), escape(3)], weeks, fixes: 3 };
        assert_eq!(quick(&r).count(), 2);
        assert_eq!(headline(&r), Some(("14%".into(), "7 of 50 changes 3 to 10 days old".into())));
    }
}
