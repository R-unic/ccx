//! A turn that fails on a plan usage limit: a modal that says which limit and when it resets, with a checkbox to
//! continue automatically at the reset, and a slim banner with the same checkbox above the composer while it waits.
//! Before that, the CLI may let Claude wrap up past the limit; [`ChatView::grace_banner`] says so while it lasts. A turn
//! that ends that way succeeded but may have left work, so it holds the queue and gets the banner (no modal).
//!
//! The checkbox starts ticked for every new hit: ccx sends "Continue" once the window has reset (plus a short grace)
//! unless the user unticks it. If that attempt hits a limit again (say the weekly one), it stays ticked for the new
//! reset, up to [`MAX_ATTEMPTS`] tries. Unticking is per session and per hit; it is never remembered across runs.

use super::accounts::{at_when, countdown, epoch, when};
use super::*;
use ccx_session::transcript::{Grace, LimitHit};

/// Wait this long after the reported reset before continuing (window edges are not exact).
const GRACE_SECS: u64 = 30;
/// With no reset time reported anywhere, try again this often.
const RETRY_SECS: u64 = 15 * 60;
/// Automatic continues per armed limit before giving up and showing the modal again.
pub(super) const MAX_ATTEMPTS: u32 = 4;
pub(super) const CONTINUE_TEXT: &str = "Continue";
const CHECKBOX_LABEL: &str = "Continue at reset";

/// The wrap-up banner's line. `reset` is the formatted reset time, when known.
fn grace_text(g: &Grace, busy: bool, reset: Option<String>) -> String {
    let label = g.label();
    let line = match (busy, g.credits) {
        (true, false) => format!("Past your {label}  ·  Claude is wrapping up"),
        (true, true) => format!("Past your {label}  ·  wrapping up, then usage credits"),
        (false, false) => format!("You've reached your {label}  ·  Claude was wrapping up past it"),
        (false, true) => format!("You've reached your {label}  ·  more work uses usage credits"),
    };
    match reset {
        Some(r) => format!("{line}  ·  resets {r}"),
        None => line,
    }
}

pub(super) struct LimitState {
    pub hit: LimitHit,
    /// `ChatView::turns` when the hit was seen: one state per failed turn.
    pub turn: u64,
    /// Unix seconds when the hit was seen.
    pub since: u64,
    pub modal: bool,
    /// Continue automatically at the reset (the checkbox).
    pub auto: bool,
    pub attempts: u32,
}

impl LimitState {
    /// When the window resets: the CLI's own figure, else the account figure for the same window (from cswap or another
    /// session's `rate_limit_event`).
    fn resets_at(&self, fallback: Option<u64>) -> Option<u64> {
        self.hit.resets_at.or(fallback)
    }

    /// Unix seconds when auto-continue fires.
    pub(super) fn fire_at(&self, fallback: Option<u64>) -> u64 {
        match self.resets_at(fallback) {
            Some(r) => r.max(self.since) + GRACE_SECS,
            None => self.since + RETRY_SECS,
        }
    }
}

impl ChatView {
    fn limit_fallback(&self) -> Option<u64> {
        let l = self.limit.as_ref()?;
        let kind = if l.hit.kind.is_empty() { accounts::FIVE_HOUR } else { l.hit.kind.as_str() };
        self.accounts.limit(self.uid, kind).and_then(|x| x.resets_at)
    }

    /// After each pump of a session: turn a new limit failure into state, and drop it once a later turn went through.
    pub(super) fn limit_observe(&mut self) {
        if self.turn_active {
            return;
        }
        match (&self.transcript.limit_hit, &mut self.limit) {
            (Some(_), Some(st)) if st.turn == self.turns => {}
            (Some(hit), prev) => {
                // Armed until it has tried enough. A hit while already armed opens no new modal.
                let attempts = prev.as_ref().map_or(0, |p| p.attempts);
                let auto = attempts < MAX_ATTEMPTS;
                let waiting = auto && prev.as_ref().is_some_and(|p| p.auto);
                *prev = Some(LimitState { hit: hit.clone(), turn: self.turns, since: epoch(SystemTime::now()), modal: !waiting && !hit.wrapped_up, auto, attempts });
                self.limit_remeasure();
            }
            (None, Some(st)) if self.turns > st.turn => {
                self.limit = None;
                self.limit_remeasure();
            }
            _ => {}
        }
    }

    /// Send "Continue" in this session if it is armed and the reset has passed. Called for the visible session and
    /// (swapped in) for each parked one.
    pub(super) fn limit_fire_if_due(&mut self, cx: &mut Context<Self>) {
        let fallback = self.limit_fallback();
        let Some(st) = self.limit.as_mut() else { return };
        if !st.auto || self.turn_active || self.session.as_ref().is_some_and(|s| s.is_busy()) || !self.transcript.permissions.is_empty() {
            return;
        }
        if epoch(SystemTime::now()) < st.fire_at(fallback) {
            return;
        }
        st.attempts += 1;
        st.modal = false;
        let attempt = st.attempts;
        self.limit_remeasure();
        ccx_log::info!("auto-continue after usage limit uid={} attempt={}", self.uid, attempt);
        self.limit_continue(cx);
    }

    /// Send "Continue". A queue held by a wrap-up is released with it, so it follows if this turn ends cleanly.
    fn limit_continue(&mut self, cx: &mut Context<Self>) {
        let held = self.outbox.paused == Some(outbox::WRAPPED_PAUSE);
        if held {
            self.outbox.paused = None;
        }
        if !self.submit(CONTINUE_TEXT.into(), cx) && held {
            self.outbox.paused = Some(outbox::WRAPPED_PAUSE);
        }
    }

    /// Hand the session off to account `n` and carry on at once: pin it there (the process moves with the next send,
    /// history kept, cache cold), drop the wait for the old account's reset and send "Continue". Nothing runs on `n`
    /// until the user clicks this.
    pub(super) fn limit_hand_off(&mut self, n: u32, cx: &mut Context<Self>) {
        ccx_log::info!("hand-off after usage limit uid={} to account {n}", self.uid);
        if let Some(st) = self.limit.as_mut() {
            st.auto = false;
            st.modal = false;
        }
        self.set_session_pin(Some(n));
        self.limit_remeasure();
        self.limit_continue(cx);
        cx.notify();
    }

    /// Every armed session, visible or parked.
    pub(super) fn limit_tick(&mut self, cx: &mut Context<Self>) {
        self.limit_fire_if_due(cx);
        if self.parked.iter().all(|p| !p.limit.as_ref().is_some_and(|l| l.auto)) {
            return;
        }
        let mut parked = std::mem::take(&mut self.parked);
        for p in parked.iter_mut().filter(|p| p.limit.as_ref().is_some_and(|l| l.auto)) {
            swap_live!(self, p);
            self.limit_fire_if_due(cx);
            swap_live!(self, p);
        }
        self.parked = parked;
    }

    pub(super) fn limit_arm(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(st) = self.limit.as_mut() {
            st.auto = on;
            ccx_log::info!("auto-continue {} uid={}", if on { "armed" } else { "cancelled" }, self.uid);
        }
        self.limit_remeasure();
        cx.notify();
    }

    fn limit_close(&mut self, cx: &mut Context<Self>) {
        if let Some(st) = self.limit.as_mut() {
            st.modal = false;
        }
        self.limit_remeasure();
        cx.notify();
    }

    pub(super) fn limit_card_open(&self) -> bool {
        self.limit.as_ref().is_some_and(|l| l.modal)
    }

    /// Esc on the modal.
    pub(super) fn limit_dismiss(&mut self, cx: &mut Context<Self>) {
        self.limit_close(cx)
    }

    /// Item index of the error notice the in-chat limit card replaces: the last error row, while the card is open.
    pub(super) fn limit_row(&self) -> Option<usize> {
        self.limit.as_ref().filter(|l| l.modal)?;
        self.transcript.items.iter().rposition(|i| matches!(i, Item::Notice(Notice::Error(_))))
    }

    /// Re-measure the row the card sits in (it changes height when the card opens or closes).
    pub(super) fn limit_remeasure(&mut self) {
        let Some(i) = self.transcript.items.iter().rposition(|i| matches!(i, Item::Notice(Notice::Error(_)))) else { return };
        let (Some(&a), Some(&b)) = (self.starts.get(i), self.starts.get(i + 1)) else { return };
        let at_end = self.list.max_offset_for_scrollbar().height + self.list.scroll_px_offset_for_scrollbar().y <= px(4.);
        self.list.splice(a..b, b - a);
        if at_end {
            self.list.scroll_to(ListOffset { item_ix: usize::MAX, offset_in_item: px(0.) });
        }
    }

    /// The usage-limit card, shown in the transcript in place of the turn's error notice.
    pub(super) fn limit_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(st) = self.limit.as_ref() else { return div().into_any_element() };
        let now = epoch(SystemTime::now());
        let resets = st.resets_at(self.limit_fallback());
        let label = st.hit.label();
        let title = format!("You've hit your {label}");
        let reset_line = match resets {
            Some(r) if r > now => format!("Resets {}  ·  in {}", when(r, now), countdown(r - now)),
            Some(_) => "The window has reset.".to_owned(),
            None => "The reset time wasn't reported. ccx can retry every 15 minutes.".to_owned(),
        };
        // The reset time, not the fire time: the short grace after it is an internal detail.
        let auto_label = match resets {
            Some(r) if r > now => format!("Continue automatically {}", at_when(r, now)),
            Some(_) => "Continue automatically".to_owned(),
            None => "Keep retrying automatically".to_owned(),
        };
        let auto = st.auto;
        let accounts = self.accounts.account_count();
        let five = self.accounts.limit(self.uid, accounts::FIVE_HOUR);
        let week = self.accounts.limit(self.uid, accounts::SEVEN_DAY);
        let meter = |name: &'static str, l: Option<accounts::Limit>| {
            l.map(|l| {
                let pct = if l.has_reset(SystemTime::now()) { 0.0 } else { l.pct };
                let color = ui::level_color(pct, theme::text());
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().flex().justify_between().text_xs().child(div().text_color(theme::dim()).child(name)).child(div().text_color(color).child(format!("{pct:.0}%"))))
                    .child(ui::bar((pct / 100.0) as f32, 6.))
            })
        };
        let meters = (five.is_some() || week.is_some()).then(|| div().flex().gap_4().children(meter("5-hour", five)).children(meter("Weekly", week)));
        let message = (!st.hit.message.is_empty() && !st.hit.message.starts_with("You've hit your")).then(|| st.hit.message.clone());

        div()
            .w_full()
            .py_1()
            .child(ui::enter(
                    div()
                        .id("limit-card")
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_5()
                        .rounded(ui::radius(16.))
                        .bg(theme::panel())
                        .border_1()
                        .border_color(theme::warn().opacity(0.45))
                        .shadow(theme::elevation(1))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap_3()
                                .child(ui::glyph_tile("◔", theme::warn(), 34.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(div().text_lg().font_weight(FontWeight::BOLD).child(title))
                                        .child(div().text_color(theme::dim()).child(reset_line))
                                        .children(message.map(|m| div().text_xs().text_color(theme::dim()).child(m))),
                                )
                                .child(ui::icon_button("limit-close", "✕", false).tooltip(ui::tip("Close  ·  Esc")).on_click(cx.listener(|this, _, _, cx| this.limit_close(cx)))),
                        )
                        .children(meters)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_3()
                                .rounded(ui::radius(12.))
                                .bg(theme::accent_bg())
                                .border_1()
                                .border_color(theme::accent().opacity(0.35))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::dim())
                                        .child(format!("ccx sends \u{201c}Continue\u{201d} in this conversation once the limit resets, so {} picks up where it stopped. Untick the box any time before then to stop it.", self.agent.name())),
                                )
                                .child(ui::checkbox("limit-auto", auto_label, auto).on_click(cx.listener(move |this, _, _, cx| this.limit_arm(!auto, cx)))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                // X8: the account with the most room takes only this session; the others stay.
                                .children(self.move_target().map(|n| {
                                    ui::button("limit-hand-off", format!("Hand off to #{n} and continue"), Kind::Primary).tooltip(ui::tip("Pins this session to that account (it runs through `cswap run`) and sends \u{201c}Continue\u{201d} there now, with the history kept and a cold prompt cache; the active account and other sessions stay")).on_click(cx.listener(move |this, _, _, cx| this.limit_hand_off(n, cx)))
                                }))
                                .children(self.move_target().map(|n| {
                                    ui::button("limit-move", format!("Move to #{n} only"), Kind::Secondary).tooltip(ui::tip("Pins this session to that account without continuing; the wait for the reset stays")).on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_session_pin(Some(n));
                                        this.limit_close(cx);
                                    }))
                                }))
                                .children((accounts > 1).then(|| {
                                    ui::button("limit-switch", "Switch account", Kind::Secondary).tooltip(ui::tip("Opens the Accounts card in the side panel")).on_click(cx.listener(|this, _, _, cx| {
                                        this.limit_close(cx);
                                        if !this.settings.context_open {
                                            this.toggle_context(cx);
                                        }
                                    }))
                                }))
                                .child(div().flex_1())
                                .child(ui::button("limit-later", "Close", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| this.limit_close(cx)))),
                        ),
                    ElementId::Name(format!("limit-in-{}", st.turn).into()),
                    280,
                    10.,
                ))
            .into_any_element()
    }

    /// Slim card above the composer while Claude is allowed to run past a used-up limit, mid-turn included.
    pub(super) fn grace_banner(&self) -> Option<impl IntoElement> {
        let g = self.transcript.grace.as_ref()?;
        let now = epoch(SystemTime::now());
        let busy = self.busy();
        // Once a turn is refused the limit card and banner take over.
        if g.resets_at.is_some_and(|r| r <= now) || (!busy && self.limit.is_some()) {
            return None;
        }
        let text = grace_text(g, busy, g.resets_at.map(|r| when(r, now)));
        let color = theme::warn();
        Some(
            div().w_full().flex().justify_center().px_6().pb_2().child(ui::enter(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded(ui::radius(12.))
                    .bg(theme::panel())
                    .border_1()
                    .border_color(color.opacity(0.45))
                    .shadow(theme::elevation(1))
                    .child(div().flex_none().child(ui::glyph("◔", 14., color)))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(ui::ellipsis(text))),
                "grace-bar",
                260,
                8.,
            )),
        )
    }

    /// Slim card above the composer while a limit is pending and the modal is closed: the countdown when armed, else
    /// when it resets, with the same checkbox.
    pub(super) fn limit_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let st = self.limit.as_ref().filter(|l| !l.modal || self.limit_row().is_none())?;
        if self.busy() {
            return None;
        }
        let now = epoch(SystemTime::now());
        let fallback = self.limit_fallback();
        let fire = st.fire_at(fallback);
        // Shown as the reset time when known (the grace after it is internal), else the next retry.
        let at = at_when(st.resets_at(fallback).filter(|r| *r > now).unwrap_or(fire), now);
        let label = st.hit.label();
        let (text, color) = if st.auto {
            let left = fire.saturating_sub(now);
            let tries = if st.attempts > 0 { format!("  ·  try {} of {MAX_ATTEMPTS}", st.attempts + 1) } else { String::new() };
            (format!("Continues automatically {at}  ·  in {}{tries}", countdown(left)), theme::accent())
        } else {
            let head = if st.hit.wrapped_up { "Claude wrapped up past your" } else { "You've hit your" };
            let r = st.resets_at(fallback).filter(|r| *r > now);
            (match r {
                Some(r) => format!("{head} {label}  ·  resets {}", when(r, now)),
                None => format!("{head} {label}"),
            }, theme::warn())
        };
        let auto = st.auto;
        // A wrap-up has no error row, so there is no card to go back to.
        let details = (!st.hit.wrapped_up).then(|| {
            ui::button("limit-details", "Details", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
                if let Some(l) = this.limit.as_mut() {
                    l.modal = true;
                }
                this.limit_remeasure();
                if let Some(r) = this.limit_row() {
                    this.list.scroll_to_reveal_item(this.starts[r]);
                }
                cx.notify();
            }))
        });
        // Pushed right, and onto a second line when the column is too narrow to leave the text readable.
        let buttons = div()
            .flex()
            .flex_none()
            .ml_auto()
            .items_center()
            .gap_1p5()
            .children(details)
            .children(self.move_target().map(|n| {
                ui::button("limit-bar-hand-off", format!("Hand off to #{n}"), Kind::Ghost).tooltip(ui::tip("Continue now on that account, keeping this session's history")).on_click(cx.listener(move |this, _, _, cx| this.limit_hand_off(n, cx)))
            }))
            .child(ui::button("limit-now", "Continue now", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| this.limit_continue(cx))))
            .child(ui::checkbox("limit-arm", CHECKBOX_LABEL, auto).on_click(cx.listener(move |this, _, _, cx| this.limit_arm(!auto, cx))));
        Some(
            div().w_full().flex().justify_center().px_6().pb_2().child(ui::enter(
                div()
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_1p5()
                    .py_1p5()
                    .rounded(ui::radius(12.))
                    .bg(theme::panel())
                    .border_1()
                    .border_color(color.opacity(0.45))
                    .shadow(theme::elevation(1))
                    .child(div().flex_none().text_color(color).child(if st.auto { ui::spinner("limit-spin", color).into_any_element() } else { ui::glyph("◔", 14., color) }))
                    .child(div().flex_1().min_w(px(240.)).truncate().text_sm().child(ui::ellipsis(text)))
                    .child(buttons),
                ElementId::Name(format!("limit-bar-{}", st.turn).into()),
                260,
                8.,
            )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn st(resets_at: Option<u64>) -> LimitState {
        LimitState { hit: LimitHit { kind: "five_hour".into(), resets_at, message: String::new(), wrapped_up: false }, turn: 1, since: 1_000, modal: true, auto: false, attempts: 0 }
    }

    #[test]
    fn the_wrap_up_line_says_what_happens_next() {
        let g = |credits| Grace { kind: "five_hour".into(), resets_at: None, credits };
        assert_eq!(grace_text(&g(false), true, Some("3pm".into())), "Past your 5-hour limit  ·  Claude is wrapping up  ·  resets 3pm");
        assert!(grace_text(&g(true), false, None).ends_with("more work uses usage credits"));
    }

    #[test]
    fn a_reset_on_another_day_is_not_said_with_at() {
        let now = epoch(SystemTime::now());
        assert!(!at_when(now + 3 * 86_400, now).starts_with("at "), "Thu 15:00");
        assert!(at_when(now, now).starts_with("at "), "at 15:00");
    }

    #[test]
    fn fires_after_the_reset_or_retries_without_one() {
        assert_eq!(st(Some(5_000)).fire_at(None), 5_000 + GRACE_SECS);
        assert_eq!(st(None).fire_at(Some(7_000)), 7_000 + GRACE_SECS, "account figure fills in");
        assert_eq!(st(None).fire_at(None), 1_000 + RETRY_SECS);
        assert_eq!(st(Some(500)).fire_at(None), 1_000 + GRACE_SECS, "a reset in the past fires right away");
    }
}
