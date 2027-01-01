//! The Accounts page laid out per provider: a Claude section (Anthropic logins, several through cswap) and a ChatGPT
//! section (Codex's own login and any extra ones, `chatgpt_logins.rs`), each with its own status, sign-in and notes.
//! Nothing is shared between the two but the frame; a ChatGPT login is never listed among, or switched like, Claude
//! accounts.

use super::*;
use crate::chat::onboarding::{tool_status, Detected, Tool};

/// One provider's heading: name, what its login is, and a state chip.
fn heading(name: &'static str, what: &'static str, chip: Div) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().font_weight(FontWeight::SEMIBOLD).text_base().child(name))
        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(what.to_owned())))
        .child(chip)
}

/// "Signed in" / "Not signed in" / "Not installed" as a chip.
fn state_chip(t: Option<Tool>) -> Div {
    match t {
        None => pages::chip("Checking…", theme::dim()),
        Some(Tool { installed: false, .. }) => pages::chip("Not installed", theme::dim()),
        Some(Tool { signed_in: true, .. }) => pages::chip("Signed in", theme::ok()),
        Some(_) => pages::chip("Not signed in", theme::warn()),
    }
}

impl ChatView {
    /// The buttons of ChatGPT login `id`: Sign in (and the device-code variant) when signed out, Cancel while waiting,
    /// Sign out when signed in. All of them are the Codex CLI's own commands, run in that login's folder.
    fn chatgpt_buttons(&self, id: u32, signed_in: Option<bool>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let n = id as usize;
        if self.provider_signing_login() == Some(id) {
            let cancel = self.provider_cancel_flag();
            return vec![ui::button(("chatgpt-cancel", n), "Cancel", ui::Kind::Ghost)
                .on_click(cx.listener(move |_, _, _, cx| {
                    if let Some(c) = &cancel {
                        c.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    cx.notify();
                }))
                .into_any_element()];
        }
        let busy = self.provider_signing("claude") || self.provider_signing("codex") || self.provider_signing_out();
        if signed_in == Some(true) {
            let tip = if id == 0 { "Runs `codex logout`: Codex removes its own login. This login is then unavailable here until you sign in again." } else { "Runs `codex logout` in this login's folder: Codex removes the login and keeps its conversations." };
            let label = if self.provider_signing_out() && self.provider_login() == id { "Signing out…" } else { "Sign out" };
            return vec![ui::button(("chatgpt-signout", n), label, ui::Kind::Ghost)
                .when(busy, |b| b.opacity(0.5))
                .tooltip(ui::tip(tip))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.provider_sign_out(id);
                    cx.notify();
                }))
                .into_any_element()];
        }
        vec![
            ui::button(("chatgpt-device", n), "Use a code", ui::Kind::Ghost)
                .when(busy, |b| b.opacity(0.5))
                .tooltip(ui::tip("Sign in with a one-time code instead of the browser redirect (`codex login --device-auth`). Use it when the browser cannot reach this machine."))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.provider_sign_in_login(id, true);
                    cx.notify();
                }))
                .into_any_element(),
            ui::button(("chatgpt-signin", n), "Sign in", ui::Kind::Primary)
                .when(busy, |b| b.opacity(0.5))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.provider_sign_in_login(id, false);
                    cx.notify();
                }))
                .into_any_element(),
        ]
    }

    /// While Codex's sign-in waits for the browser: what to do, with the page and the one-time code it printed.
    fn chatgpt_sign_in_hint(&self, mut card: Div) -> Div {
        let hint = self.provider_hint();
        let msg = if hint.device_code.is_some() { "On the page below, enter this one-time code to finish signing in. It works from any browser." } else { "Finish signing in in your browser. If the page did not open, use the link below." };
        card = card.child(div().text_xs().text_color(theme::dim()).child(msg));
        if let Some(code) = hint.device_code {
            let copy = code.clone();
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_base().child(code))
                    .child(ui::button("chatgpt-copy-code", "Copy code", ui::Kind::Ghost).text_xs().on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())))),
            );
        }
        if let Some(url) = hint.url {
            let (open, copy) = (url.clone(), url.clone());
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(theme::link()).child(ui::ellipsis(url)))
                    .child(ui::button("chatgpt-open-link", "Open", ui::Kind::Ghost).text_xs().on_click(move |_, _, cx| cx.open_url(&open)))
                    .child(ui::button("chatgpt-copy-link", "Copy link", ui::Kind::Ghost).text_xs().on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone())))),
            );
        }
        card
    }

    /// One ChatGPT login: who is signed in with plan and usage, whether new sessions use it, and its buttons.
    fn chatgpt_login_card(&self, id: u32, codex: Option<Tool>, cx: &mut Context<Self>) -> Div {
        let status = self.login_status(id);
        // Until ChatGPT is in use `codex` is not started, so who is signed in is unknown.
        let unchecked = !self.codex_used && codex.is_some_and(|t| t.installed);
        // Codex's own login: whether `codex` is installed and signed in comes from the CLI itself.
        let (line, signed_in) = match (id, codex) {
            _ if unchecked => ("Not checked: Codex is not started until you use ChatGPT".to_owned(), None),
            (0, None) => ("Checking…".to_owned(), None),
            (0, Some(t)) if !t.installed || !t.signed_in => (tool_status(t, "Install Codex (`npm i -g @openai/codex`) to use ChatGPT here"), Some(t.signed_in)),
            (0, Some(_)) if status.as_ref().is_none_or(|s| s.account.is_none() && s.error.is_none()) => ("Signed in".to_owned(), Some(true)),
            _ => (chatgpt_logins::status_line(status.as_ref()), self.login_signed_in(id).or((id == 0).then_some(true))),
        };
        let default = self.state.codex_login(self.state.codex_login_default).map_or(0, |l| l.id) == id;
        let n = id as usize;
        let use_here = if default {
            pages::chip("New sessions", theme::ok()).into_any_element()
        } else {
            ui::button(("chatgpt-default", n), "Use for new sessions", ui::Kind::Secondary)
                .tooltip(ui::tip("New ChatGPT sessions start on this login. A session can still pick another before its first message."))
                .on_click(cx.listener(move |this, _, _, cx| this.set_default_login(id, cx)))
                .into_any_element()
        };
        // The ✕ of a Claude account card; the first click arms it, the second removes.
        let remove = (id > 0).then(|| {
            let tip = ui::tip("Moves this login's folder, with the login and the conversations Codex kept there, to the Recycle Bin.");
            let click = cx.listener(move |this, _, _, cx| this.remove_chatgpt_login(id, cx));
            if self.logins.remove_armed == Some(id) {
                ui::button(("chatgpt-remove", n), "Remove? Click again", ui::Kind::Danger).tooltip(tip).on_click(click).into_any_element()
            } else {
                ui::icon_button(("chatgpt-remove", n), "✕", false).tooltip(tip).on_click(click).into_any_element()
            }
        });
        let title = div().flex().items_baseline().gap_1p5().child(div().font_weight(FontWeight::SEMIBOLD).child(self.login_label(id))).children((id == 0).then(|| div().text_xs().text_color(theme::dim()).child("the codex CLI's own")));
        let installed = codex.is_some_and(|t| t.installed);
        let mut card = pages::card().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().flex().flex_col().child(title).child(div().min_w_0().truncate().text_xs().text_color(theme::dim()).child(ui::ellipsis(line))))
                .children(installed.then_some(use_here))
                .children(if !installed {
                    vec![]
                } else if unchecked {
                    vec![ui::button(("chatgpt-check", n), "Check sign-in", ui::Kind::Secondary)
                        .tooltip(ui::tip("Asks Codex who is signed in, which starts it"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.use_codex(cx);
                            this.refresh_logins();
                        }))
                        .into_any_element()]
                } else {
                    self.chatgpt_buttons(id, signed_in, cx)
                })
                .children(remove),
        );
        let waiting = self.provider_signing_login() == Some(id);
        if waiting {
            card = self.chatgpt_sign_in_hint(card);
        }
        if let Some(e) = self.provider_error().filter(|_| self.provider_login() == id && (waiting || signed_in != Some(true))) {
            card = card.child(pages::banner("⚠", theme::warn(), ccx_log::clip(&e, 200).to_string()));
        }
        card
    }

    /// Opening the page asks the CLIs again, so a login done in a terminal shows up.
    pub(in crate::chat) fn accounts_page_opened(&self) {
        self.provider_recheck();
        if self.codex_used {
            self.refresh_logins();
        }
    }

    /// Subtitle of the page: counts per provider.
    pub(in crate::chat) fn accounts_page_sub(&self) -> String {
        let claude = match self.accounts.account_count() {
            0 => None,
            1 => Some("1 Claude account".to_owned()),
            n => Some(format!("{n} Claude accounts")),
        };
        let own = self.provider_tools().is_some_and(|d| d.codex.signed_in);
        let chatgpt = match usize::from(own) + self.state.codex_logins.iter().filter(|l| self.login_signed_in(l.id) == Some(true)).count() {
            0 => None,
            1 => Some("1 ChatGPT login".to_owned()),
            n => Some(format!("{n} ChatGPT logins")),
        };
        [claude, chatgpt].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }

    /// Body of the Accounts page: one section per provider, Claude first.
    pub(in crate::chat) fn accounts_page_body(&self, cx: &mut Context<Self>) -> Div {
        let tools = self.provider_tools();
        div().flex().flex_col().gap_6().child(self.claude_section(tools.as_ref(), cx)).child(self.chatgpt_section(tools.as_ref(), cx))
    }

    fn claude_section(&self, tools: Option<&Detected>, cx: &mut Context<Self>) -> Div {
        let claude = tools.map(|d| d.claude);
        let body = match self.accounts_card(cx) {
            Some(c) => div().child(c),
            // No cswap: the one login `claude` itself holds.
            None => {
                let t = claude;
                let status = match t {
                    None => "Checking…".to_owned(),
                    Some(t) => tool_status(t, "Install Claude Code to use it here"),
                };
                let signed_out = t.is_some_and(|t| t.installed && !t.signed_in);
                let mut card = pages::card().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().flex_1().min_w_0().flex().flex_col().child(div().font_weight(FontWeight::SEMIBOLD).child("Claude login")).child(div().text_xs().text_color(theme::dim()).child(status)))
                        .children(signed_out.then(|| self.provider_sign_in_buttons("claude", "Sign in", 0, cx)).into_iter().flatten()),
                );
                if self.provider_signing("claude") {
                    card = card.child(div().text_xs().text_color(theme::dim()).child("Finish signing in in your browser. If it shows a code, copy it and click Paste code."));
                }
                card = card.child(div().text_xs().text_color(theme::dim()).child("Install cswap to add more Claude accounts, see plan usage per account and switch between them."));
                div().child(card)
            }
        };
        let offer = self.install_offer(tools, cx).map(|o| pages::card().child(o));
        div().flex().flex_col().gap_2().child(heading("Claude", "Anthropic login · several accounts through cswap", state_chip(claude))).child(body).children(offer)
    }

    fn chatgpt_section(&self, tools: Option<&Detected>, cx: &mut Context<Self>) -> Div {
        let codex = tools.map(|d| d.codex);
        let chip = if tools.is_some_and(Detected::codex_unchecked) { pages::chip("Not checked", theme::dim()) } else { state_chip(codex) };
        let mut col = div().flex().flex_col().gap_2().child(heading("ChatGPT", "OpenAI logins through Codex · each keeps its own conversations", chip));
        for id in self.chatgpt_login_ids() {
            col = col.child(self.chatgpt_login_card(id, codex, cx));
        }
        if codex.is_some_and(|t| t.installed) {
            let busy = self.provider_signing("claude") || self.provider_signing("codex") || self.provider_signing_out();
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child("Another ChatGPT login gets a folder of its own under ccx's settings, where Codex keeps that login and its conversations; ccx never reads it. A session runs on the login picked before its first message."))
                    .child(ui::button("chatgpt-add", "Add a login", ui::Kind::Secondary).when(busy, |b| b.opacity(0.5)).on_click(cx.listener(|this, _, _, cx| {
                        if !(this.provider_signing("claude") || this.provider_signing("codex") || this.provider_signing_out()) {
                            this.add_chatgpt_login(cx);
                        }
                    }))),
            );
        }
        col
    }
}
