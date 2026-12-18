//! The Accounts card in the context panel, its auto-switch controls, the Settings > Accounts rows, and
//! restarting sessions after a switch.

use super::*;
use crate::chat::dropdown::DropOpt;

impl ChatView {
    /// Called from `pump`: applies results and, for every live session that ran under the old account, restarts the
    /// process once it is quiet.
    pub(in crate::chat) fn pump_accounts(&mut self) {
        self.accounts.drain();
        for n in std::mem::take(&mut self.accounts.notes) {
            self.toast(Notice::Info(n));
        }
        self.pump_branches();
        if let Some(n) = self.accounts.queued_switch {
            if self.unfinished_count() == 0 {
                // Sessions pinned to `n` run their own copy of its login: they stop before it becomes the default one.
                let pinned = self.accounts.isolated_on(n);
                if pinned.is_empty() {
                    ccx_log::info!("accounts: starting the queued switch to #{n}");
                    self.accounts.evicting = None;
                    self.accounts.start_switch(n);
                } else if self.accounts.evicting != Some(n) {
                    ccx_log::info!("accounts: stopping {} session(s) pinned to #{n} before switching to it", pinned.len());
                    self.accounts.evicting = Some(n);
                }
            }
        }
    }

    /// The confirmed "switch now": sessions pinned to `n` stop at once, cutting off a running turn (two copies of one
    /// login can sign each other out), and the switch starts without waiting for anything.
    pub(in crate::chat) fn switch_now(&mut self, n: u32) {
        if self.accounts.switching.is_some() {
            return;
        }
        for uid in self.accounts.isolated_on(n) {
            self.with_session(uid, |this| this.restart_now());
        }
        self.accounts.evicting = None;
        self.accounts.start_switch(n);
    }

    /// Per-session half (runs for the visible session and, swapped in, for each parked one): moves the process to the
    /// account the session wants. A busy session finishes its turn first; a permission card or held message is never
    /// dropped.
    pub(in crate::chat) fn restart_if_due(&mut self) {
        let alive = self.session.as_ref().is_some_and(|s| s.is_alive());
        if !alive {
            self.accounts.set_running(self.uid, None);
            return;
        }
        // A process started before the first account list (or taken over without a record) runs on what was active
        // then: the first active account seen, or its own `cswap run` pin.
        if self.accounts.running(self.uid).is_none() {
            let pinned = self.session.as_ref().and_then(|s| s.config.effective_pin()).map(|p| Run { account: p.account, isolated: true });
            let run = pinned.or_else(|| self.accounts.active_number().map(|a| Run { account: a, isolated: false }));
            self.accounts.set_running(self.uid, run);
        }
        let run = self.accounts.running(self.uid);
        let evict = run.is_some_and(|r| r.isolated && self.accounts.evicting == Some(r.account));
        if !evict && !self.accounts.restart_due(self.uid) {
            return;
        }
        if self.busy() || self.turn_active || !self.transcript.permissions.is_empty() || !self.transcript.held.is_empty() {
            return;
        }
        // Killing the process kills its background shells and agents, and ends a wait for another session: leave it
        // running on the old account and move the session over on the user's next message instead
        // (`restart_before_send`). A switch the user confirmed to this session's pinned account cannot wait for that.
        if self.holds_work() && !evict {
            return;
        }
        self.restart_now();
    }

    /// Called when the user sends: a session whose process runs on another account than it wants moves first, even
    /// with background tasks running (sending is the user's say-so). Never interrupts a working turn.
    pub(in crate::chat) fn restart_before_send(&mut self) {
        if self.accounts.restart_due(self.uid) && self.session.as_ref().is_some_and(|s| s.is_alive() && !s.is_busy()) {
            self.restart_now();
        }
    }

    fn restart_now(&mut self) {
        let wanted = self.accounts.wanted(self.uid);
        ccx_log::info!("accounts: restarting session uid={} to run on {wanted:?}", self.uid);
        let moved = self.accounts.running(self.uid).zip(wanted).is_some_and(|(r, w)| r.account != w.account);
        self.stop_session(); // the next message respawns with --resume
        self.accounts.set_running(self.uid, None);
        // Nothing sent yet: no history or cache to speak of. Warm again, on the wanted account.
        if self.worktree_choosable() {
            self.outbox.prewarm_seen = false;
            return;
        }
        if moved {
            self.transcript.grace = None; // it was the previous account's limit
        }
        let text = match wanted {
            Some(w) if moved => format!("This session moves to account #{} on your next message and keeps its history. Its prompt cache starts cold there, so that turn reads the whole context again.", w.account),
            // Same account, other launch: a pin to the account that became (or stopped being) the default login.
            _ => "The account changed. This session restarts on your next message and keeps its history.".to_owned(),
        };
        self.transcript.push_notice(Notice::Info(text));
    }

    /// Plan usage of the active account for the Context card: the 5-hour and weekly windows side by side, each with
    /// its live countdown, plus where the figures came from and how old they are.
    pub(in crate::chat) fn plan_usage(&self) -> Div {
        let now = SystemTime::now();
        let wins = self.usage_windows();
        let own = self.agent.capabilities().cswap_accounts;
        if wins.iter().all(|w| w.2.is_none()) {
            return div().text_xs().text_color(theme::dim()).child("Plan usage appears after the first reply.");
        }
        let col = |label: String, l: Option<Limit>, used: Option<(f64, Option<u64>)>| {
            let (pct, mut sub) = match l {
                None => (None, "no data yet".to_string()),
                Some(l) if l.has_reset(now) => (Some(0.0), "reset".to_string()),
                Some(l) => (Some(l.pct), l.resets_at.map_or(String::new(), |r| {
                    let n = epoch(now);
                    format!("resets in {}\n{}", countdown(r.saturating_sub(n)), when(r, n))
                })),
            };
            // What this session drew from the window since it started on this account.
            if let Some((pts, _)) = used.filter(|_| pct.is_some()) {
                let amount = if pts < 0.05 { "0%".to_string() } else if pts < 1.0 { format!("{pts:.1}%") } else { format!("{pts:.0}%") };
                sub = format!("this session {amount}\n{sub}");
            }
            let c = match pct {
                Some(p) if p >= 90.0 => theme::danger(),
                Some(p) if p >= 75.0 => theme::warn(),
                _ => theme::text(),
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap_1()
                        .child(div().min_w_0().truncate().text_color(theme::dim()).child(ui::ellipsis(label)))
                        .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).text_color(c).child(pct.map_or("–".into(), |p| format!("{p:.0}%")))),
                )
                .child(ui::bar(pct.map_or(0.0, |p| (p / 100.0) as f32), 6.))
                .child(sub.split('\n').fold(div().min_w_0().flex().flex_col().text_color(theme::dim()), |d, line| d.child(div().min_w_0().child(line.to_string()))))
        };
        // Age of the older of the two figures shown; "live" when both came from a session in the last minute or so.
        let shown: Vec<Limit> = wins.iter().filter_map(|w| w.2).collect();
        let oldest = shown.iter().map(|l| now.duration_since(l.seen).map_or(0.0, |d| d.as_secs_f64())).fold(0.0, f64::max);
        let all_live = shown.iter().all(|l| l.live);
        let source = match (all_live, oldest) {
            (true, s) if s < 90.0 => "live".to_string(),
            (_, s) => format!("updated {}", age_label(s)),
        };
        let who = if own { self.accounts.session_number(self.uid).map(|n| format!("Account #{n} · ")).unwrap_or_default() } else { format!("{} · ", self.agent.name()) };
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .child(div().text_color(theme::dim()).child("Plan usage"))
                    .child(div().min_w_0().truncate().text_color(if oldest > ccx_accounts::STALE_AFTER_SECS { theme::warn() } else { theme::dim() }).child(ui::ellipsis(format!("{who}{source}")))),
            )
            .child(div().flex().gap_3().children(wins.into_iter().map(|(long, _, l, kind)| col(long, l, kind.filter(|_| own).and_then(|k| self.accounts.session_used(self.uid, k))))))
    }

    /// The (at most two) plan windows to show, as `(card label, chip label, figure, cswap kind)`. Claude: the
    /// account's 5-hour and weekly figures. Other agents: the windows the agent itself reported on this session,
    /// shortest first and named by their length (a free ChatGPT plan has one 30-day window), never an account's.
    pub(in crate::chat) fn usage_windows(&self) -> Vec<(String, String, Option<Limit>, Option<&'static str>)> {
        if self.agent.capabilities().cswap_accounts {
            return vec![
                ("5-hour".into(), "5h".into(), self.accounts.limit(self.uid, FIVE_HOUR), Some(FIVE_HOUR)),
                ("Weekly".into(), "7d".into(), self.accounts.limit(self.uid, SEVEN_DAY), Some(SEVEN_DAY)),
            ];
        }
        let mins = |kind: &str| match kind {
            FIVE_HOUR => 300,
            SEVEN_DAY => 10_080,
            k => k.strip_suffix('m').and_then(|m| m.parse().ok()).unwrap_or(u64::MAX),
        };
        let mut ws: Vec<_> = self.transcript.rate_limits.values().filter(|w| w.utilization.is_some()).collect();
        ws.sort_by_key(|w| mins(&w.kind));
        ws.into_iter()
            .take(2)
            .map(|w| {
                let m = mins(&w.kind);
                let (long, short) = match m {
                    300 => ("5-hour".to_owned(), "5h".to_owned()),
                    10_080 => ("Weekly".to_owned(), "7d".to_owned()),
                    u64::MAX => (w.kind.clone(), w.kind.clone()),
                    m if m % 1440 == 0 => (format!("{}-day", m / 1440), format!("{}d", m / 1440)),
                    m if m % 60 == 0 => (format!("{}-hour", m / 60), format!("{}h", m / 60)),
                    m => (format!("{m}-minute"), format!("{m}m")),
                };
                let l = Limit { pct: (w.utilization.unwrap_or(0.0) * 100.0).clamp(0.0, 100.0), resets_at: w.resets_at, seen: SystemTime::now(), live: true };
                (long, short, Some(l), None)
            })
            .collect()
    }

    /// Compact "5h 12% · 7d 95%" for the status-row chip; `None` without data.
    pub(in crate::chat) fn plan_usage_short(&self) -> Option<(String, f64)> {
        let now = SystemTime::now();
        let parts: Vec<(String, f64)> = self.usage_windows().into_iter().filter_map(|(_, short, l, _)| l.map(|l| (short, if l.has_reset(now) { 0.0 } else { l.pct }))).collect();
        let worst = parts.iter().map(|p| p.1).reduce(f64::max)?;
        Some((parts.iter().map(|(k, p)| format!("{k} {p:.0}%")).collect::<Vec<_>>().join(" · "), worst))
    }

    /// Body of the Accounts page: one card per account, then adding one and auto-switch.
    pub(in crate::chat) fn accounts_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let a = &self.accounts;
        a.cswap.as_ref()?;
        // X10.1: advice only. Accounts with stale or missing figures are never candidates (and never shown as 0%).
        let advice = (a.account_count() > 1).then(|| match a.best() {
            Some(b) if b.is_active => format!("Best for the next task: #{} (already active), {}", b.number, b.reason),
            Some(b) => format!("Best for the next task: #{}, {}", b.number, b.reason),
            None => "Best for the next task: unknown (usage figures are stale or missing)".to_owned(),
        });
        let toolbar = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(advice.unwrap_or_else(|| "Plan usage per account".to_owned())))
            .child(ui::icon_button("acc-refresh", "↻", a.loading).tooltip(ui::tip("Refresh (cswap caches usage; it can be a few minutes old)")).on_click(cx.listener(|this, _, _, cx| {
                this.accounts.refresh_force();
                cx.notify();
            })));
        let mut page = div().flex().flex_col().gap_3().child(toolbar);
        if let Some(e) = &a.error {
            page = page.child(pages::banner("⚠", theme::danger(), ccx_log::clip(e, 160).to_string()));
        }
        if let Some(n) = a.switching {
            page = page.child(pages::banner("↻", theme::accent(), format!("Switching to #{n}…")));
        }
        if let Some(n) = a.removing {
            page = page.child(pages::banner("↻", theme::accent(), format!("Removing #{n}…")));
        }
        if a.running.keys().any(|u| a.restart_due(*u)) {
            page = page.child(pages::banner("ℹ", theme::warn(), "Running sessions restart on their next message (a working one finishes first)."));
        }
        if let Some(n) = a.evicting {
            page = page.child(pages::banner("↻", theme::accent(), format!("Stopping the sessions pinned to #{n} before switching to it…")));
        }
        // After a failed turn the user decides: nothing is ever resent automatically.
        if self.transcript.last_result.as_ref().is_some_and(|r| r.is_error) && !self.busy() {
            page = page.child(
                pages::banner("⚠", theme::warn(), "The last turn ended with an error. After switching account you can pick up where it stopped.").child(ui::button("acc-continue", "Continue", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    this.submit("Continue".into(), cx);
                }))),
            );
        }
        match &a.list {
            None if a.error.is_none() => {
                page = page.child(ui::loading("Loading accounts"));
                for i in 0..2 {
                    page = page.child(pages::card().child(ui::skeleton(i).h(px(14.)).w(relative(0.5))).child(ui::skeleton(i + 1).h(px(6.)).w_full()).child(ui::skeleton(i + 2).h(px(6.)).w_full()));
                }
            }
            None => {}
            Some(l) if l.accounts.is_empty() => page = page.child(pages::card().child(pages::empty("ℹ", theme::dim(), "No accounts yet", "cswap does not manage any account. Log one in below."))),
            Some(l) => {
                for acc in &l.accounts {
                    page = page.child(self.account_row(acc, cx));
                }
            }
        }
        page = page.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    ui::button("acc-login", if a.logging_in { "Cancel sign-in (waiting…)" } else { "+ Log in another account" }, Kind::Secondary)
                        .tooltip(ui::tip("Runs `cswap login` and opens the sign-in page in your browser: sign in to another account and add it. The active account stays. Click again while waiting to cancel."))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.accounts.logging_in {
                                this.accounts.cancel_login();
                            } else {
                                this.accounts.start_login(None);
                            }
                            cx.notify();
                        })),
                )
                .children(a.logging_in.then(|| paste_code_button("acc-paste-code", cx)))
                .children(a.last_switch.as_ref().map(|s| div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(s.clone()))),
        );
        Some(page.child(self.auto_row(cx)))
    }

    /// Runs `cswap login <n>` for an account whose login expired (the popover row and the Accounts card).
    pub(super) fn sign_in_again(&self, id: (&'static str, usize), n: u32, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let label = if self.accounts.logging_in { "Signing in…" } else { "Sign in again" };
        ui::button(id, label, Kind::Secondary)
            .tooltip(ui::tip("Runs `cswap login` for this account and opens the sign-in page in your browser. The active account stays."))
            .on_click(cx.listener(move |this, _, _, cx| {
                // The row under it opens the switch confirmation; this button must not also trigger that.
                cx.stop_propagation();
                this.accounts.start_login(Some(n));
                cx.notify();
            }))
    }

    fn account_row(&self, acc: &Account, cx: &mut Context<Self>) -> impl IntoElement {
        let n = acc.number;
        let now = SystemTime::now();
        // An account a session runs on shows the freshest figure (a running session's live one beats cswap's cache).
        let pick = |kind: &str, w: Option<&ccx_accounts::UsageWindow>| {
            if acc.active || self.accounts.live.contains_key(&n) {
                self.accounts.limit_of(n, kind)
            } else {
                w.map(|w| Limit { pct: w.pct, resets_at: w.resets_epoch(), seen: now, live: false })
            }
        };
        let meter = |label: &'static str, l: Option<Limit>| {
            l.map(|l| {
                let reset = l.has_reset(now);
                let pct = if reset { 0.0 } else { l.pct };
                let left = if reset {
                    "reset".to_string()
                } else {
                    l.resets_at.map(|r| format!("resets {} · in {}", when(r, epoch(now)), countdown(r.saturating_sub(epoch(now))))).unwrap_or_default()
                };
                let color = match pct {
                    p if p >= 90.0 => theme::danger(),
                    p if p >= 75.0 => theme::warn(),
                    _ => theme::text(),
                };
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .justify_between()
                            .child(div().text_xs().text_color(theme::dim()).child(label))
                            .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(color).child(format!("{pct:.0}%"))),
                    )
                    .child(ui::bar((pct / 100.0) as f32, 6.))
                    .child(div().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(left)))
            })
        };
        // cswap reports the subscription's status but no renewal or end date, so only a non-active state is worth a word.
        let lapsed = acc.plan_expired || (!acc.subscription.is_empty() && acc.subscription != "active");
        let stale = acc.stale() && !(acc.active && !self.accounts.live.is_empty()); // live session figures replace a stale cache
        let best = self.accounts.best().is_some_and(|b| b.number == n && self.accounts.account_count() > 1);
        let forecast = (!acc.stale()).then(|| self.accounts.forecast_line(acc)).flatten();
        let expired = acc.login_expired(epoch(now));
        let mut notes = Vec::new();
        if lapsed {
            let what = if acc.plan_expired { "expired".to_string() } else { acc.subscription.replace('_', " ") };
            notes.push(format!("subscription {what}"));
        }
        if expired {
            notes.push("login expired: sign in again to use this account".to_owned());
            notes.extend(acc.usage_age_secs.map(|s| format!("usage as of {}", age_label(s))));
        } else if stale {
            notes.push(format!("stale{}", acc.usage_age_secs.map(|s| format!(" ({})", age_label(s))).unwrap_or_default()));
            // Not a dead login: Claude Code renews the access token on the account's next use.
            if acc.usage_status == "token_expired" {
                notes.push("access token expired, renewed on next use".to_owned());
            }
            notes.extend(acc.usage_error.clone());
        }
        let initial: String = acc.email.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
        let avatar = div()
            .flex_none()
            .size(px(34.))
            .flex()
            .items_center()
            .justify_center()
            // Segoe's line box has more room above a capital than below, so centring the box leaves the letter 1px low.
            .pb(px(2.))
            .rounded_full()
            .font_weight(FontWeight::SEMIBOLD)
            .when(acc.active,|d| d.bg(theme::gradient(135.)).text_color(theme::on_accent()))
            .when(!acc.active, |d| d.bg(theme::dim().opacity(0.16)).text_color(theme::dim()))
            .child(initial);
        let head = div()
            .flex()
            .items_center()
            .gap_3()
            .child(avatar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(ui::ellipsis(acc.email.clone())))
                    .child(div().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(format!("#{n}{}{}", if acc.plan.is_empty() { "" } else { " · " }, acc.plan)))),
            )
            .children(best.then(|| pages::chip("Best next", theme::accent())))
            .children(expired.then(|| pages::chip("Login expired", theme::danger())))
            .children(expired.then(|| self.sign_in_again(("acc-relogin", n as usize), n, cx)))
            .child(if acc.active {
                pages::chip("Active", theme::ok()).into_any_element()
            } else {
                ui::button(("acc-switch", n as usize), "Switch", Kind::Secondary)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.accounts.request_switch(n);
                        cx.notify();
                    }))
                    .into_any_element()
            })
            // The active account cannot be removed here: switch away first.
            .children((!acc.active).then(|| {
                ui::icon_button(("acc-remove", n as usize), "✕", self.accounts.removing.is_some())
                    .tooltip(ui::tip("Remove this account from cswap (asks first)"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.accounts.confirm = Some(Confirm::Remove(n));
                        cx.notify();
                    }))
            }));
        let meters: Vec<Div> = [meter("5-hour window", pick(FIVE_HOUR, acc.five_hour.as_ref())), meter("Weekly window", pick(SEVEN_DAY, acc.seven_day.as_ref()))].into_iter().flatten().collect();
        pages::card()
            .gap_2()
            .p_3()
            .when(acc.active, |d| d.border_color(theme::accent().opacity(0.6)))
            .child(head)
            .children((!meters.is_empty()).then(|| div().flex().gap_5().children(meters)))
            .children((!notes.is_empty()).then(|| div().text_xs().text_color(if expired { theme::danger() } else { theme::warn() }).child(notes.join(" · "))))
            .children(forecast.map(|f| div().text_xs().text_color(theme::dim()).child(f)))
    }

    /// The "are you sure?" modal for a pending switch / auto-switch: a centred card over a scrim, above every page.
    pub(in crate::chat) fn confirm_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let c = self.accounts.confirm?;
        let title = match c {
            Confirm::Auto => "Turn on auto-switch?",
            Confirm::Switch(_) => "Switch account?",
            Confirm::Remove(_) => "Remove account?",
        };
        let scrim = if theme::mode() == theme::Mode::Dark { hsla(0., 0., 0., 0.5) } else { hsla(0., 0., 0., 0.22) };
        Some(
            div()
                .id("confirm-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(scrim)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.accounts.confirm = None;
                    cx.notify();
                }))
                .child(ui::enter(
                    div()
                        .id("confirm-card")
                        .w(px(440.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded(ui::radius(16.))
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(3))
                        // Clicks inside the card must not reach the scrim.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(self.confirm_box(c, cx)),
                    "confirm-in",
                    200,
                    10.,
                )),
        )
    }

    fn confirm_box(&self, c: Confirm, cx: &mut Context<Self>) -> impl IntoElement {
        let (text, yes): (String, Box<dyn Fn(&mut ChatView)>) = match c {
            Confirm::Switch(n) => {
                let mut text = switch_text(n, self.live_session_count(), self.live_context_tokens(), self.unfinished_count());
                if self.accounts.login_expired(n) {
                    text = format!("The login of account #{n} has expired: sign in to it again first, or its turns will fail.\n\n{text}");
                }
                let pinned = self.pinned_titles(n);
                if !pinned.is_empty() {
                    text = format!("{text}\n\n{}", pinned_stop_text(n, &pinned));
                }
                (text, Box::new(move |this: &mut ChatView| this.switch_now(n)))
            }
            Confirm::Remove(n) => (
                remove_text(n, self.accounts.list.as_ref().and_then(|l| l.get(n)).map(|a| a.email.as_str())),
                Box::new(move |this: &mut ChatView| this.accounts.start_remove(n)),
            ),
            Confirm::Auto => (
                "Auto-switch is experimental: a real switch has not been verified end to end. It runs `cswap auto --json` and can change your active account by itself when one nears its limit. Rotating accounts around usage limits may put the accounts at risk under Anthropic's terms. \"Watch only\" evaluates and reports but never switches.".into(),
                Box::new(|this: &mut ChatView| {
                    let o = this.settings.auto.clone();
                    this.accounts.start_auto(false, &o)
                }),
            ),
        };
        let opts = matches!(c, Confirm::Auto).then(|| div().text_color(theme::dim()).child(format!("Options: {}  (change them in Settings > Accounts)", describe(&self.settings.auto))));
        let mut row = div().flex().gap_2();
        // A session still working would move accounts before it is done: waiting is offered first.
        let wait = match c {
            Confirm::Switch(n) if self.unfinished_count() > 0 => Some(n),
            _ => None,
        };
        if let Some(n) = wait {
            row = row.child(ui::button("acc-after-turns", "Switch when idle", Kind::Primary).on_click(cx.listener(move |this, _, _, cx| {
                this.accounts.queue_switch(n);
                cx.notify();
            })));
        }
        let label = match c {
            Confirm::Auto => "Turn on",
            Confirm::Switch(_) if wait.is_some() => "Switch now",
            Confirm::Switch(_) => "Switch",
            Confirm::Remove(_) => "Remove",
        };
        row = row.child(ui::button("acc-confirm", label, Kind::Danger).on_click(cx.listener(move |this, _, _, cx| {
            yes(this);
            cx.notify();
        })));
        if matches!(c, Confirm::Auto) {
            row = row.child(ui::button("acc-watch", "Watch only", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                let o = this.settings.auto.clone();
                this.accounts.start_auto(true, &o);
                cx.notify();
            })));
        }
        row = row.child(ui::button("acc-cancel", "Cancel", Kind::Ghost).on_click(cx.listener(|this, _, _, cx| {
            this.accounts.confirm = None;
            cx.notify();
        })));
        div().flex().flex_col().gap_3().child(div().child(text)).children(opts).child(row)
    }

    fn auto_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.accounts.auto.is_some();
        let state = match (on, self.accounts.auto_dry_run) {
            (true, true) => "Watching only: reports, never switches.",
            (true, false) => "On: switches when an account nears its limit.",
            _ => "Off. Turning it on asks first.",
        };
        pages::card()
            .id("acc-auto")
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.accounts.auto.is_some() {
                    this.accounts.stop_auto();
                } else {
                    this.accounts.confirm = Some(Confirm::Auto);
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().flex().items_center().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).child("Auto-switch")).child(pages::chip("experimental", theme::warn())))
                            .child(div().text_xs().text_color(if on { theme::accent() } else { theme::dim() }).child(state)),
                    )
                    .child(ui::toggle("acc-auto-switch", on)),
            )
            .children(self.accounts.auto_last.as_ref().map(|s| div().text_xs().text_color(theme::dim()).child(s.clone())))
    }
}

/// Stepper helpers for Settings > Accounts. The first press starts from cswap's own default, then moves within its range.
pub(in crate::chat) fn step_interval(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::INTERVAL;
    let c = o.interval.unwrap_or(60);
    o.interval = Some(if up { (c + 15).min(hi) } else { c.saturating_sub(15).max(lo) });
}
pub(in crate::chat) fn step_threshold(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::THRESHOLD;
    let c = o.threshold.unwrap_or(90.0);
    o.threshold = Some(if up { (c + 5.0).min(hi) } else { (c - 5.0).max(lo) });
}
pub(in crate::chat) fn step_weekly(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::WEEKLY;
    let c = o.weekly_threshold.or(o.threshold).unwrap_or(90.0);
    o.weekly_threshold = Some(if up { (c + 5.0).min(hi) } else { (c - 5.0).max(lo) });
}
pub(in crate::chat) fn step_cooldown(o: &mut AutoOptions, up: bool) {
    let (lo, hi) = crate::settings::COOLDOWN;
    let c = o.cooldown.unwrap_or(300);
    o.cooldown = Some(if up { (c + 60).min(hi) } else { c.saturating_sub(60).max(lo) });
}

/// The remove confirmation: what goes (cswap's stored login) and what stays (the account itself).
/// "Paste code": sends the clipboard text to the running sign-in, for the page that shows a code instead of
/// handing it back to the CLI itself.
pub(super) fn paste_code_button(id: &'static str, cx: &mut Context<ChatView>) -> gpui::Stateful<Div> {
    ui::button(id, "Paste code", Kind::Secondary)
        .tooltip(ui::tip("If the sign-in page shows an authentication code, copy it and click here to send it to the sign-in."))
        .on_click(cx.listener(|this, _, _, cx| {
            if let Some(code) = cx.read_from_clipboard().and_then(|i| i.text()).filter(|t| !t.trim().is_empty()) {
                this.accounts.send_login_code(code);
            }
            cx.notify();
        }))
}

pub(super) fn remove_text(n: u32, email: Option<&str>) -> String {
    let who = email.filter(|e| !e.is_empty()).map_or(format!("account #{n}"), |e| format!("#{n} ({e})"));
    format!("Runs `cswap remove {n}`: cswap forgets {who} and deletes its saved login. The account itself is not affected; you can add it again with \"Log in another account\".")
}

/// What a switch to `n` does to the sessions pinned to it: they stop, since two copies of one login can sign each
/// other out.
pub(super) fn pinned_stop_text(n: u32, titles: &[String]) -> String {
    let names = titles.iter().map(|t| format!("\u{201c}{}\u{201d}", ccx_log::clip(t, 40))).collect::<Vec<_>>().join(", ");
    format!("Stops {names} (pinned to #{n}) until the next message.")
}

/// What a switch to `n` does and costs. `live`: live `claude` processes; `context`: tokens they hold; `unfinished`:
/// those mid-turn, waiting for a permission or running background tasks. Each process moves to the new login at its
/// next request (seen in transcripts: a `credential_org` change seconds after `cswap switch`, mid-turn, with "can't use
/// thinking from another organization"), not when ccx restarts it.
pub(super) fn switch_text(n: u32, live: usize, context: u64, unfinished: usize) -> String {
    let mut s = format!("Changes every terminal and session to #{n}.");
    if live > 0 {
        let size = if context >= 1_000 { format!(" (~{}k tokens)", (context + 500) / 1000) } else { String::new() };
        let (noun, verb_s, their) = if live == 1 { ("session", "s", "its") } else { ("sessions", "", "their") };
        s.push_str(&format!(" {live} running {noun} re-read{verb_s} {their} context{size} uncached."));
    }
    if unfinished > 0 {
        s.push_str(&format!(" {unfinished} {} still working: switching now can cut that work off.", if unfinished == 1 { "is" } else { "are" }));
    }
    s
}

/// One line for the confirmation box.
pub(super) fn describe(o: &AutoOptions) -> String {
    let mut p = vec![];
    if let Some(i) = o.interval {
        p.push(format!("every {i} s"));
    }
    if let Some(t) = o.threshold {
        p.push(format!("5h at {t:.0}%"));
    }
    if let Some(t) = o.weekly_threshold {
        p.push(format!("7d at {t:.0}%"));
    }
    if let Some(c) = o.cooldown {
        p.push(format!("cooldown {c} s"));
    }
    if let Some(s) = o.strategy {
        p.push(format!("strategy {}", s.flag()));
    }
    if p.is_empty() { "cswap defaults".into() } else { p.join(", ") }
}

impl ChatView {
    /// A dropdown of the auto-switch strategies, each with a one-line explanation.
    fn strategy_dropdown(&self, current: Option<Strategy>, cx: &mut Context<Self>) -> AnyElement {
        let shown = current.unwrap_or(Strategy::Best);
        let options = Strategy::ALL.into_iter().map(|s| DropOpt::new(s.label(), Some(s.describe()), s == shown)).collect();
        let head = format!("{}{}", shown.label(), if current.is_none() { " (default)" } else { "" });
        self.dropdown("set-acc-strat", head, options, cx, |this, i, cx| {
            this.settings.auto.strategy = Some(Strategy::ALL[i]);
            this.settings.save();
            cx.notify();
        })
    }

    /// The account numbers a folder can prefer.
    fn account_numbers(&self) -> Vec<u32> {
        self.accounts.list.as_ref().map(|l| l.accounts.iter().map(|a| a.number).collect()).unwrap_or_default()
    }

    /// A dropdown of the folder's preferred account: none, then each account number.
    fn folder_pref_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let env = ccx_history::Environment::from_path(&self.cwd);
        let cur = self.state.preferred_account(&env);
        let nums = self.account_numbers();
        if nums.len() < 2 {
            return div().text_color(theme::dim()).child("needs two or more accounts").into_any_element();
        }
        let mut options = vec![DropOpt::new("none", None, cur.is_none())];
        options.extend(nums.iter().map(|n| DropOpt::new(format!("#{n}"), None, cur == Some(*n))));
        let shown = cur.map_or("none".to_owned(), |n| format!("#{n}"));
        self.dropdown("set-acc-pref", shown, options, cx, |this, i, cx| {
            // Index 0 is "none"; the rest follow the account list.
            let next = i.checked_sub(1).and_then(|i| this.account_numbers().get(i).copied());
            let env = ccx_history::Environment::from_path(&this.cwd);
            this.state.set_preferred_account(&env, next);
            this.save_state();
            cx.notify();
        })
    }

    /// Rows of the Settings > Accounts page: label, description, control.
    pub(in crate::chat) fn accounts_settings_rows(&self, cx: &mut Context<Self>) -> Vec<(&'static str, &'static str, AnyElement)> {
        let o = self.settings.auto.clone();
        let stepper = |id: &'static str, value: String, step: fn(&mut AutoOptions, bool), cx: &mut Context<Self>| {
            let mut row = div().flex().items_center().gap_2();
            for (i, glyph) in ["-", "+"].into_iter().enumerate() {
                let up = i == 1;
                if up {
                    row = row.child(div().min_w(px(64.)).flex().justify_center().child(value.clone()));
                }
                row = row.child(ui::button((id, i), glyph, Kind::Ghost).py(px(1.)).on_click(cx.listener(move |this, _, _, cx| {
                    step(&mut this.settings.auto, up);
                    this.settings.save();
                    cx.notify();
                })));
            }
            row.into_any_element()
        };
        let dflt = || "default".to_string();
        vec![
            ("Check every", "How often auto-switch polls (15-600 s). cswap's default is 60.", stepper("set-acc-int", o.interval.map_or_else(dflt, |v| format!("{v} s")), step_interval, cx)),
            ("5h switch threshold", "Switch when the active account's 5-hour window reaches this (40-99%). Default 90.", stepper("set-acc-thr", o.threshold.map_or_else(dflt, |v| format!("{v:.0}%")), step_threshold, cx)),
            ("7d switch threshold", "Separate line for the weekly windows (50-99%). Default: the 5h threshold.", stepper("set-acc-wk", o.weekly_threshold.map_or_else(dflt, |v| format!("{v:.0}%")), step_weekly, cx)),
            ("Cooldown", "Minimum time between automatic switches (60-3600 s). Default 300.", stepper("set-acc-cd", o.cooldown.map_or_else(dflt, |v| format!("{v} s")), step_cooldown, cx)),
            (
                "Strategy",
                "Which account auto-switch moves to (and, for the use-up strategies, when). Pick one from the list.",
                self.strategy_dropdown(o.strategy, cx),
            ),
            ("This folder prefers", "When a session starts here on another account, ccx asks once whether to switch. It never switches by itself.", self.folder_pref_control(cx)),
            (
                "Reset to cswap defaults",
                "Auto-switch itself is always off at start. These only apply when you turn it on.",
                ui::button("set-acc-reset", "Reset", Kind::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.auto = AutoOptions::default();
                    this.dropdown_open = None;
                    this.settings.save();
                    cx.notify();
                })).into_any_element(),
            ),
        ]
    }
}
