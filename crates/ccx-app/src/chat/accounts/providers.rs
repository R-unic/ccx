//! The Accounts page laid out per provider: a Claude section (Anthropic logins, several through cswap) and a ChatGPT
//! section (OpenAI login through Codex, one per machine), each with its own status, sign-in and notes. Nothing is
//! shared between the two but the frame; a ChatGPT login is never listed among, or switched like, Claude accounts.

use super::*;
use crate::chat::onboarding::{tool_status, Detected, Tool};

/// One provider's heading: name, what its login is, and a state chip.
fn heading(name: &'static str, what: &'static str, chip: Div) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_1()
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
    /// Opening the page asks the CLIs again, so a login done in a terminal shows up.
    pub(in crate::chat) fn accounts_page_opened(&self) {
        self.provider_recheck();
    }

    /// Subtitle of the page: counts per provider.
    pub(in crate::chat) fn accounts_page_sub(&self) -> String {
        let claude = match self.accounts.account_count() {
            0 => None,
            1 => Some("1 Claude account".to_owned()),
            n => Some(format!("{n} Claude accounts")),
        };
        let chatgpt = self.provider_tools().filter(|d| d.codex.signed_in).map(|_| "ChatGPT signed in".to_owned());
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
        div().flex().flex_col().gap_2().child(heading("Claude", "Anthropic login · several accounts through cswap", state_chip(claude))).child(body)
    }

    fn chatgpt_section(&self, tools: Option<&Detected>, cx: &mut Context<Self>) -> Div {
        let codex = tools.map(|d| d.codex);
        let status = match codex {
            None => "Checking…".to_owned(),
            Some(t) => tool_status(t, "Install Codex (`npm i -g @openai/codex`) to use ChatGPT here"),
        };
        let signed_out = codex.is_some_and(|t| t.installed && !t.signed_in);
        let waiting = self.provider_signing("codex");
        let mut card = pages::card().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().flex().flex_col().child(div().font_weight(FontWeight::SEMIBOLD).child("ChatGPT login")).child(div().text_xs().text_color(theme::dim()).child(status)))
                .children(signed_out.then(|| self.provider_sign_in_buttons("codex", "Sign in", 1, cx)).into_iter().flatten()),
        );
        if waiting {
            card = card.child(div().text_xs().text_color(theme::dim()).child("Finish signing in in your browser. If it shows a code, copy it and click Paste code."));
        }
        if let Some(e) = self.provider_error().filter(|_| signed_out || waiting) {
            card = card.child(pages::banner("⚠", theme::warn(), ccx_log::clip(&e, 200).to_string()));
        }
        card = card.child(div().text_xs().text_color(theme::dim()).child("ChatGPT runs on the one login Codex holds. It has no account list or switching here, and ccx never reads the login. To change it, run `codex logout` in a terminal, then sign in again."));
        div().flex().flex_col().gap_2().child(heading("ChatGPT", "OpenAI login · one account through Codex", state_chip(codex))).child(card)
    }
}
