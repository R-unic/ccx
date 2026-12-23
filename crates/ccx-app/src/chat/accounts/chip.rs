//! The account chip in the composer toolbar (which account this session runs on) and its popover: every account with
//! its usage, and a switch that goes through the same confirmation as the Accounts card.

use super::*;

/// "#2 · alice@example.com".
fn account_name(a: &Account) -> String {
    format!("#{}  {}", a.number, a.email)
}

/// "5h 12% · 7d 40%" from cswap's figures (the active account uses the freshest one instead).
fn usage_short(five: Option<Limit>, week: Option<Limit>) -> Option<(String, f64)> {
    let now = SystemTime::now();
    let pct = |l: Option<Limit>| l.map(|l| if l.has_reset(now) { 0.0 } else { l.pct });
    let (f, w) = (pct(five), pct(week));
    let worst = f.into_iter().chain(w).reduce(f64::max)?;
    let part = |k: &str, p: Option<f64>| p.map(|p| format!("{k} {p:.0}%"));
    Some((part("5h", f).into_iter().chain(part("7d", w)).collect::<Vec<_>>().join(" · "), worst))
}

impl ChatView {
    /// Which account this session runs on. Hidden without cswap or before its first list. Turns amber while the
    /// session still runs under the previous account after a switch.
    pub(in crate::chat) fn account_chip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let a = &self.accounts;
        a.cswap.as_ref()?;
        // cswap switches Claude accounts only: a ChatGPT session shows no account chip.
        if !self.agent.capabilities().cswap_accounts {
            return None;
        }
        let acc = a.session_account(self.uid)?;
        let old = a.restart_due(self.uid);
        let pinned = a.pin(self.uid);
        let failed = a.pin_failed.contains_key(&self.uid);
        let on = self.pop == Some(Pop::Account);
        let expired = a.login_expired(acc.number);
        let (label, color, tip) = match (a.switching, old) {
            (None, false) if expired => (format!("#{} login expired", acc.number), theme::danger(), format!("The login of account #{} ({}) has expired  ·  click to sign in again", acc.number, acc.email)),
            (_, _) if failed => (format!("#{} pinned", acc.number), theme::danger(), format!("This session's launch on account #{} failed; open to choose \"Follow active\"", acc.number)),
            (Some(n), _) if pinned.is_none() => (format!("#{} → #{n}…", acc.number), theme::accent(), "Switching account".to_owned()),
            (_, true) => (
                format!("#{} → #{}", acc.number, a.wanted(self.uid).map_or(acc.number, |w| w.account)),
                theme::warn(),
                format!("This session still runs on account #{} ({}) and moves on its next message", acc.number, acc.email),
            ),
            _ if pinned.is_some() => (format!("#{} pinned", acc.number), theme::accent(), format!("Pinned to account #{} ({}): a switch of the active account leaves this session alone  ·  click to change", acc.number, acc.email)),
            _ => (format!("#{}", acc.number), theme::ok(), format!("Running on account #{} ({})  ·  click to switch", acc.number, acc.email)),
        };
        let chip = self.chip("chip-account", "◉", color, label, on, true).tooltip(ui::tip_owned(tip)).on_click(cx.listener(|this, _, _, cx| {
            this.pop = if this.pop == Some(Pop::Account) { None } else { Some(Pop::Account) };
            if this.pop.is_some() {
                this.accounts.refresh_if_older(Duration::from_secs(60));
            }
            cx.notify();
        }));
        Some(if expired && !old { chip.text_color(theme::danger()) } else if old { chip.text_color(theme::warn()) } else { chip })
    }

    /// The account popover above the composer: the accounts with their usage; a click on another one asks to switch.
    pub(in crate::chat) fn account_pop(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.pop != Some(Pop::Account) {
            return None;
        }
        let a = &self.accounts;
        let list = a.list.as_ref()?;
        let mine = a.session_number(self.uid);
        let pinned = a.pin(self.uid);
        let can_pin = self.can_pin();
        let rows = list.accounts.iter().map(|acc| {
            let n = acc.number;
            let (five, week) = if acc.active || a.live.contains_key(&n) {
                (a.limit_of(n, FIVE_HOUR), a.limit_of(n, SEVEN_DAY))
            } else {
                let now = SystemTime::now();
                let l = |w: Option<&ccx_accounts::UsageWindow>| w.map(|w| Limit { pct: w.pct, resets_at: w.resets_epoch(), seen: now, live: false });
                (l(acc.five_hour.as_ref()), l(acc.seven_day.as_ref()))
            };
            let usage = usage_short(five, week);
            let expired = a.login_expired(n);
            let tint = usage.as_ref().map_or(theme::dim(), |(_, w)| if *w >= 90.0 { theme::danger() } else if *w >= 75.0 { theme::warn() } else { theme::dim() });
            let tint = if expired { theme::danger() } else { tint };
            let mut sub = acc.plan.clone();
            if let Some((u, _)) = &usage {
                sub = if sub.is_empty() { u.clone() } else { format!("{sub} · {u}") };
            }
            // An expired login explains old figures, so it replaces "stale".
            if let Some(word) = expired.then_some("login expired").or_else(|| acc.stale().then_some("stale")) {
                sub = format!("{sub}{}{word}", if sub.is_empty() { "" } else { " · " });
            }
            let is_best = a.best().is_some_and(|b| b.number == n) && list.accounts.len() > 1;
            let tag = match (acc.active, mine == Some(n)) {
                _ if pinned == Some(n) => "Pinned here",
                (true, true) => "Active",
                (true, false) => "Active · next message",
                (false, _) if a.queued_switch == Some(n) => "When sessions are idle",
                (false, true) => "This session",
                (false, false) if is_best => "Best next",
                (false, false) => "",
            };
            let pending = a.confirm == Some(Confirm::Switch(n)) || a.switching == Some(n) || a.queued_switch == Some(n);
            div()
                .id(("acc-pop", n as usize))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(6.))
                .rounded(ui::radius(8.))
                .when(acc.active, |d| d.bg(theme::accent_bg()))
                .when(pending, |d| d.border_1().border_color(theme::warn().opacity(0.6)))
                .when(!acc.active && a.switching.is_none(), |d| {
                    d.cursor_pointer().hover(|s| s.bg(theme::accent_bg())).active(|s| s.opacity(0.7)).on_click(cx.listener(move |this, _, _, cx| {
                        this.accounts.request_switch(n);
                        cx.notify();
                    }))
                })
                .child(div().w(px(16.)).flex_none().child(ui::dot(("acc-pop-dot", n as usize), if acc.active { theme::ok() } else { theme::dim() }, false)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(div().min_w_0().text_color(if acc.active { theme::accent() } else { theme::text() }).child(account_name(acc)))
                        .children((!sub.is_empty() || !tag.is_empty()).then(|| {
                            div()
                                .min_w_0()
                                .flex().flex_wrap()
                                .gap_2()
                                .text_xs()
                                .child(div().flex_1().min_w_0().text_color(tint).child(sub))
                                .child(div().flex_none().text_color(if acc.active { theme::ok() } else if tag == "Best next" { theme::accent() } else { theme::warn() }).child(tag))
                        })),
                )
                // X8: "This session" pins only this session here; "Everything" switches the active account.
                .children(expired.then(|| self.sign_in_again(("acc-pop-relogin", n as usize), n, cx).text_xs()))
                .children((can_pin && !expired && pinned != Some(n) && !(acc.active && pinned.is_none())).then(|| {
                    ui::button(("acc-pop-pin", n as usize), "This session", Kind::Ghost).text_xs().tooltip(ui::tip("Run only this session on this account (through `cswap run`). The active account and other sessions stay; this session restarts on its next message with a cold prompt cache.")).on_click(cx.listener(move |this, _, _, cx| {
                        // The row itself opens the switch confirmation; this button must not also trigger it.
                        cx.stop_propagation();
                        this.set_session_pin(Some(n));
                        cx.notify();
                    }))
                }))
                .children((!acc.active && a.switching.is_none()).then(|| {
                    ui::button(("acc-pop-switch", n as usize), if can_pin { "Everything" } else { "Switch" }, Kind::Ghost).text_xs().tooltip(ui::tip("Switch the active account to this one for every terminal and every session that is not pinned (asks first)")).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.accounts.request_switch(n);
                        cx.notify();
                    }))
                }))
        }).collect::<Vec<_>>();
        let status = a.switching.map(|n| format!("Switching to #{n}…")).or_else(|| a.restart_due(self.uid).then(|| "This session moves to the active account on its next message (a working turn finishes first).".to_owned())).or_else(|| a.last_switch.clone());
        // A pinned session can go back to following the active account.
        let follow = pinned.map(|p| {
            let note = if a.isolated_on(p).is_empty() { String::new() } else { "  cswap's auto-switch skips an account a pinned session runs on.".to_owned() };
            div().px_2().pt_1().flex().items_center().gap_2().text_xs().text_color(theme::dim()).child(div().flex_1().min_w_0().child(format!("This session is pinned to #{p}: switching the active account leaves it alone.{note}"))).child(ui::button("acc-pop-follow", "Follow active", Kind::Secondary).text_xs().on_click(cx.listener(|this, _, _, cx| {
                this.set_session_pin(None);
                cx.notify();
            })))
        });
        let login = ui::button("acc-pop-login", if a.logging_in { "Cancel sign-in (waiting…)" } else { "+ Log in another account" }, Kind::Secondary)
            .tooltip(ui::tip("Runs `cswap login` and opens the sign-in page in your browser: sign in to another account and add it. The active account stays. Click again while waiting to cancel."))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.accounts.logging_in {
                    this.accounts.cancel_login();
                } else {
                    this.accounts.start_login(None);
                }
                cx.notify();
            }));
        let paste_code = a.logging_in.then(|| super::view::paste_code_button("acc-pop-paste-code", cx));
        let manage = div()
            .id("acc-pop-manage")
            .flex_none()
            .mt_1()
            .px_2()
            .py(px(6.))
            .rounded(ui::radius(8.))
            .border_t_1()
            .border_color(theme::border())
            .text_xs()
            .text_color(theme::dim())
            .cursor_pointer()
            .hover(|s| s.bg(theme::accent_bg()).text_color(theme::text()))
            .child("Usage details and auto-switch")
            .on_click(cx.listener(|this, _, _, cx| {
                // Auto-switch lives in Settings > Accounts, not the context panel.
                this.settings_page = SettingsPage::Accounts;
                if !this.settings_open {
                    this.toggle_settings(cx);
                }
                this.pop = None;
                cx.notify();
            }));
        let card = div()
                        .id("acc-pop-card")
                        .occlude()
                        .w(px(460.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .p_1p5()
                        .rounded(ui::radius(12.))
                        .bg(theme::surface())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(2))
                        .child(div().flex_none().px_2().pb_1().child(ui::label("Account")))
                        .children(a.error.as_ref().map(|e| div().px_2().pb_1().text_xs().text_color(theme::danger()).child(ccx_log::clip(e, 160))))
                        .children(rows)
                        .children(follow)
                        .children(status.map(|s| div().px_2().pt_1().text_xs().text_color(if a.restart_due(self.uid) { theme::warn() } else { theme::dim() }).child(s)))
                        .child(div().px_2().pt_1().flex().items_center().gap_2().child(login).children(paste_code))
                        .child(manage);
        let card = self.click_away(card, |t| t.pop, |t, _| t.pop = None, cx).with_animation("pop-account", Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |el, d| el.opacity(d).relative().top(px((1.0 - d) * 6.0)));
        Some(
            div().w_full().h_0().relative().child(div().absolute().bottom_0().left_0().right_0().flex().justify_center().px_6().pb_1().child(
                div().w_full().max_w(px(self.settings.width.px())).flex().child(card),
            )),
        )
    }
}
