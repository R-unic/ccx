//! The agent's `AskUserQuestion` call as a modal, like the official app, instead of an "Allow AskUserQuestion?" card.
//!
//! Wire format (checked in the CLI 2.1.336 bundle): the CLI asks through the normal `can_use_tool` permission request
//! with `input.questions = [{question, header, options: [{label, description}], multiSelect}]`. The answer is an
//! *allow* whose `updatedInput` is the original input plus `answers: {<question text>: <label>}`; several labels of a
//! multi-select question are joined with ", ", and free text ("Other") is sent as the label. Declining is a deny.
//!
//! Codex's questions come in the same shape (`ccx_proto::codex`). One it asked without waiting is an offer
//! (`PendingPermission::is_offer`): the answer joins the turn still running, or is sent as the next message.

use super::*;
use serde_json::Map;

pub(super) const ASK_TOOL: &str = "AskUserQuestion";
/// Added to every ChatGPT session's instructions: its question tool returns at once, and left alone it waits a few
/// seconds and picks for the person.
pub(super) const CODEX_PROMPT: &str = "\
# Questions to the person (from the ccx app)
- `request_user_input_async` does not wait: the answer comes later, as a message. Never answer your own question or take \
silence for a choice, and do not sleep waiting for it. Go on only with work no answer could change; when none is left, \
end your turn.
";
const DECLINED: &str = "The user declined to answer the question(s). Continue without the answers, or ask in plain text.";

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Question {
    pub header: String,
    pub question: String,
    /// (label, description)
    pub options: Vec<(String, String)>,
    pub multi: bool,
}

/// The questions in an `AskUserQuestion` input (malformed entries are skipped).
pub(super) fn questions(input: &Value) -> Vec<Question> {
    let s = |v: &Value| v.as_str().unwrap_or("").to_owned();
    input["questions"]
        .as_array()
        .map(|qs| {
            qs.iter()
                .filter(|q| q["question"].is_string())
                .map(|q| Question {
                    header: s(&q["header"]),
                    question: s(&q["question"]),
                    options: q["options"].as_array().map(|o| o.iter().map(|o| (s(&o["label"]), s(&o["description"]))).filter(|(l, _)| !l.is_empty()).collect()).unwrap_or_default(),
                    multi: q["multiSelect"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The `(question, answer)` pairs in an `AskUserQuestion` result, which reads
/// `User has answered your questions: "Q"="A", "Q2"="A2". You can now continue ...`. Empty when it doesn't match.
pub(super) fn answers_from_result(result: &str) -> Vec<(String, String)> {
    let Some((_, mut rest)) = result.split_once(": \"") else { return Vec::new() };
    let mut out = Vec::new();
    loop {
        let Some((q, after)) = rest.split_once("\"=\"") else { break };
        let end = after.find("\", \"").map(|i| (i, 4)).or_else(|| after.find("\". ").map(|i| (i, 3))).or_else(|| after.strip_suffix("\".").or(after.strip_suffix('"')).map(|a| (a.len(), after.len() - a.len())));
        let Some((i, skip)) = end else { break };
        out.push((q.to_owned(), after[..i].to_owned()));
        if skip == 4 {
            rest = &after[i + skip..];
        } else {
            break;
        }
    }
    out
}

/// What the user has picked so far, per question.
pub(super) struct AskState {
    pub request_id: String,
    pub qs: Vec<Question>,
    pub tab: usize,
    pub picks: Vec<Vec<usize>>,
    pub other_on: Vec<bool>,
    pub other_text: Vec<String>,
}

impl AskState {
    pub(super) fn new(request_id: &str, qs: Vec<Question>) -> Self {
        let n = qs.len();
        Self { request_id: request_id.to_owned(), qs, tab: 0, picks: vec![Vec::new(); n], other_on: vec![false; n], other_text: vec![String::new(); n] }
    }

    /// The answer to question `i`, or `None` while it has none.
    pub(super) fn answer(&self, i: usize) -> Option<String> {
        let q = &self.qs[i];
        let mut parts: Vec<String> = q.options.iter().enumerate().filter(|(j, _)| self.picks[i].contains(j)).map(|(_, (l, _))| l.clone()).collect();
        let other = self.other_text[i].trim();
        if self.other_on[i] && !other.is_empty() {
            parts.push(other.to_owned());
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// The answers as a chat message: the bare answer for one question, `question: answer` lines for several.
    pub(super) fn reply_text(&self) -> String {
        let lines: Vec<String> = self.qs.iter().enumerate().filter_map(|(i, q)| self.answer(i).map(|a| if self.qs.len() == 1 { a } else { format!("{}: {a}", q.question) })).collect();
        lines.join("\n")
    }

    /// A copy of the answer-relevant state, for checking readiness against not-yet-saved text.
    fn clone_answers_view(&self) -> Self {
        Self { request_id: self.request_id.clone(), qs: self.qs.clone(), tab: self.tab, picks: self.picks.clone(), other_on: self.other_on.clone(), other_text: self.other_text.clone() }
    }

    pub(super) fn complete(&self) -> bool {
        (0..self.qs.len()).all(|i| self.answer(i).is_some())
    }

    /// `input` plus `answers`, for the allow response. `None` until every question has an answer.
    pub(super) fn updated_input(&self, input: &Value) -> Option<Value> {
        let mut answers = Map::new();
        for (i, q) in self.qs.iter().enumerate() {
            answers.insert(q.question.clone(), Value::String(self.answer(i)?));
        }
        let mut v = input.clone();
        v.as_object_mut()?.insert("answers".into(), Value::Object(answers));
        Some(v)
    }

    /// Click on option `j` of the current question. Returns true when a single-choice pick should move on.
    pub(super) fn pick(&mut self, j: usize) -> bool {
        let t = self.tab;
        if self.qs[t].multi {
            match self.picks[t].iter().position(|&p| p == j) {
                Some(k) => {
                    self.picks[t].remove(k);
                }
                None => self.picks[t].push(j),
            }
            false
        } else {
            self.picks[t] = vec![j];
            self.other_on[t] = false;
            true
        }
    }
}

impl ChatView {
    /// Keep `self.ask` in step with the first pending permission: built when an `AskUserQuestion` request comes first,
    /// dropped when it is gone.
    pub(super) fn ask_sync(&mut self, cx: &mut Context<Self>) {
        let p = self.transcript.permissions.first().filter(|p| p.tool_name == ASK_TOOL);
        match (p, &self.ask) {
            (Some(p), Some(a)) if a.request_id == p.request_id => {}
            (Some(p), _) => {
                let qs = questions(&p.input);
                if qs.is_empty() {
                    // Nothing we can show as a form: the ordinary permission card handles it.
                    self.ask = None;
                    return;
                }
                self.ask = Some(AskState::new(&p.request_id, qs));
                self.ask_other.update(cx, |c, cx| c.clear(cx));
            }
            (None, Some(_)) => self.ask = None,
            (None, None) => {}
        }
    }

    pub(super) fn ask_showing(&self) -> bool {
        self.ask.is_some()
    }

    fn ask_goto(&mut self, tab: usize, cx: &mut Context<Self>) {
        let text = self.ask_other.read(cx).text().to_owned();
        let Some(a) = self.ask.as_mut() else { return };
        let old = a.tab;
        a.other_text[old] = text;
        a.tab = tab.min(a.qs.len() - 1);
        let next = a.other_text[a.tab].clone();
        self.ask_other.update(cx, |c, cx| c.set_text(&next, cx));
        cx.notify();
    }

    /// Whether the primary button (Next / Submit) can go ahead. The "Other" box is only copied into `other_text` on
    /// save, so this judges with its live text; otherwise the button stays dead while the answer is being typed.
    pub(super) fn ask_ready(&self, cx: &App) -> bool {
        let Some(a) = self.ask.as_ref() else { return false };
        let mut cur = a.clone_answers_view();
        cur.other_text[a.tab] = self.ask_other.read(cx).text().to_owned();
        if a.tab + 1 == a.qs.len() { cur.complete() } else { cur.answer(a.tab).is_some() || a.qs[a.tab].multi }
    }

    /// Store the "Other" text box into the state (it lives in a shared composer).
    fn ask_save_other(&mut self, cx: &mut Context<Self>) {
        let text = self.ask_other.read(cx).text().to_owned();
        if let Some(a) = self.ask.as_mut() {
            let t = a.tab;
            a.other_text[t] = text;
        }
    }

    /// Next question, or send the answers from the last one.
    pub(super) fn ask_advance(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ask_save_other(cx);
        let Some(a) = self.ask.as_ref() else { return };
        if a.tab + 1 < a.qs.len() {
            let t = a.tab + 1;
            self.ask_goto(t, cx);
        } else if a.complete() {
            self.ask_submit(w, cx);
        }
    }

    pub(super) fn ask_submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ask_save_other(cx);
        let Some(p) = self.transcript.permissions.first() else { return };
        let Some((v, reply)) = self.ask.as_ref().filter(|a| a.request_id == p.request_id).and_then(|a| Some((a.updated_input(&p.input)?, a.reply_text()))) else { return };
        self.ask = None;
        if p.is_offer() {
            // Nobody waits for this answer: it joins the turn still running, or is the next message.
            let id = p.request_id.clone();
            if !self.steer_offer(&id, &reply) {
                self.send_typed(reply, cx);
            } else {
                self.transcript.push_user(&reply);
                cx.notify();
            }
            return w.focus(&self.composer.focus_handle(cx));
        }
        // Show the answer as the user's own message; the CLI already gets it through the tool result.
        self.transcript.push_user(&reply);
        self.answer_permission(Decision::AllowWith(v), cx);
        w.focus(&self.composer.focus_handle(cx));
    }

    pub(super) fn ask_decline(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.ask = None;
        let offer = self.transcript.permissions.first().filter(|p| p.is_offer()).map(|p| p.request_id.clone());
        // A turn still running is told, or it goes on waiting for the answer.
        if offer.is_some_and(|id| self.steer_offer(&id, DECLINED)) {
            self.transcript.push_notice(Notice::Info("Question skipped".into()));
            cx.notify();
        } else {
            self.answer_permission(Decision::Deny(DECLINED.into()), cx);
        }
        w.focus(&self.composer.focus_handle(cx));
    }

    /// Hand `text` to the running turn as the answer to the open question `id`, and put its card away. `false` when no
    /// turn takes it.
    fn steer_offer(&mut self, id: &str, text: &str) -> bool {
        let taken = self.busy() && self.session.as_ref().is_some_and(|s| s.steer_text(text).unwrap_or(false));
        if taken {
            ccx_log::info!("question answered into the running turn uid={}", self.uid);
            self.transcript.close_offers(Some(id));
        }
        taken
    }

    pub(super) fn ask_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let a = self.ask.as_ref()?;
        let n = a.qs.len();
        let q = &a.qs[a.tab];
        let last = a.tab + 1 == n;

        let tabs = (n > 1).then(|| {
            div().flex().flex_wrap().gap_1p5().children(a.qs.iter().enumerate().map(|(i, qq)| {
                let on = i == a.tab;
                let done = a.answer(i).is_some();
                let label = if qq.header.is_empty() { format!("Question {}", i + 1) } else { qq.header.clone() };
                div()
                    .id(("ask-tab", i))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2p5()
                    .py(px(3.))
                    .rounded_full()
                    .text_xs()
                    .cursor_pointer()
                    .border_1()
                    .when(on, |d| d.bg(theme::accent_bg()).border_color(theme::accent().opacity(0.6)).text_color(theme::text()).font_weight(FontWeight::SEMIBOLD))
                    .when(!on, |d| d.border_color(theme::border()).text_color(theme::dim()).hover(|s| s.bg(theme::panel())))
                    .children(done.then(|| ui::glyph("✓", 12., theme::ok())))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_goto(i, cx)))
            }))
        });

        let indicator = |sel: bool, multi: bool| {
            let base = div().flex_none().mt(px(2.)).size(px(16.)).flex().items_center().justify_center().border_1();
            let base = if multi { base.rounded(px(4.)) } else { base.rounded_full() };
            if sel {
                let base = base.border_color(theme::accent());
                if multi {
                    base.bg(theme::accent()).text_color(theme::on_accent()).text_xs().font_weight(FontWeight::BOLD).child(ui::glyph("✓", 11., theme::on_accent()))
                } else {
                    base.child(div().size(px(8.)).rounded_full().bg(theme::accent()))
                }
            } else {
                base.border_color(theme::dim().opacity(0.7))
            }
        };
        let row = |id: ElementId, sel: bool, multi: bool| {
            div()
                .id(id)
                .w_full()
                .flex()
                .items_start()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(ui::radius(12.))
                .border_1()
                .cursor_pointer()
                .when(sel, |d| d.bg(theme::accent_bg()).border_color(theme::accent().opacity(0.7)))
                .when(!sel, |d| d.bg(theme::bg()).border_color(theme::border()).hover(|s| s.bg(theme::hover_bg()).border_color(theme::accent().opacity(0.35))))
                .active(|s| s.opacity(0.8))
                .child(indicator(sel, multi))
        };

        let mut options = div().flex().flex_col().gap_2();
        for (j, (label, desc)) in q.options.iter().enumerate() {
            let sel = a.picks[a.tab].contains(&j);
            options = options.child(
                row(ElementId::Name(format!("ask-opt-{}-{j}", a.tab).into()), sel, q.multi)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(label.clone()))
                            .children((!desc.is_empty()).then(|| div().text_xs().text_color(theme::dim()).child(desc.clone()))),
                    )
                    .child(div().flex_none().text_xs().text_color(theme::dim()).opacity(0.7).child(format!("{}", j + 1)))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        let advance = this.ask.as_mut().is_some_and(|a| a.pick(j));
                        if advance {
                            this.ask_advance(w, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        let other_on = a.other_on[a.tab];
        options = options.child(
            row(ElementId::Name(format!("ask-other-{}", a.tab).into()), other_on, q.multi)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Other"))
                        .child(if other_on {
                            div().w_full().px_2().py_1p5().rounded(ui::radius(8.)).bg(theme::code_bg()).border_1().border_color(theme::border()).child(self.ask_other.clone()).into_any_element()
                        } else {
                            div().text_xs().text_color(theme::dim()).child("Type your own answer").into_any_element()
                        }),
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    let Some(a) = this.ask.as_mut() else { return };
                    let t = a.tab;
                    let on = !(a.other_on[t] && a.qs[t].multi);
                    a.other_on[t] = on;
                    if on && !a.qs[t].multi {
                        a.picks[t].clear();
                    }
                    if on {
                        w.focus(&this.ask_other.focus_handle(cx));
                    }
                    cx.notify();
                })),
        );

        let ready = self.ask_ready(cx);
        let primary = ui::button("ask-next", if last { if n > 1 { "Submit answers" } else { "Submit" } } else { "Next" }, Kind::Primary)
            .when(!ready, |b| b.opacity(0.45).cursor_default())
            .on_click(cx.listener(move |this, _, w, cx| {
                if this.ask_ready(cx) {
                    this.ask_advance(w, cx)
                }
            }));
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(theme::border())
            .child(ui::button("ask-decline", "Decline", Kind::Ghost).tooltip(ui::tip_owned(format!("Tell {} you won't answer  ·  Esc", self.agent.name()))).on_click(cx.listener(|this, _, w, cx| this.ask_decline(w, cx))))
            .child(div().flex_1())
            .children((a.tab > 0).then(|| {
                let back = a.tab - 1;
                ui::button("ask-back", "Back", Kind::Secondary).on_click(cx.listener(move |this, _, _, cx| this.ask_goto(back, cx)))
            }))
            .child(primary);

        // Sits above the composer like the permission card; its body scrolls so the transcript keeps some room.
        Some(
            div().w_full().flex().justify_center().px_6().pb_2().child(ui::enter(
                div()
                    .id("ask-card")
                    .w_full()
                    .max_w(px(self.settings.width.px()))
                    .max_h(px(440.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(ui::radius(12.))
                    .bg(theme::panel())
                    .border_1()
                    .border_color(theme::accent().opacity(0.4))
                    .shadow(theme::elevation(1))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(ui::glyph_tile("?", theme::accent(), 30.))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{} has a question", self.agent.name())))
                                    .child(div().text_xs().text_color(theme::dim()).child(if n > 1 { format!("Question {} of {n}", a.tab + 1) } else { format!("Your answer goes straight back to {}", self.agent.name()) })),
                            ),
                    )
                    .children(tabs)
                    .child(
                        div()
                            .id("ask-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(q.question.clone()))
                            .child(div().text_xs().text_color(theme::dim()).child(if q.multi { "Pick any that apply" } else { "Pick one" }))
                            .child(options),
                    )
                    .child(footer),
                "ask-in",
                260,
                12.,
            )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    fn input() -> Value {
        json!({"questions":[
            {"question":"Which database?","header":"DB","multiSelect":false,"options":[{"label":"Postgres","description":"Relational"},{"label":"SQLite","description":"File"}]},
            {"question":"Which extras?","header":"Extras","multiSelect":true,"options":[{"label":"Auth","description":""},{"label":"Logs","description":""}]}
        ]})
    }

    #[test]
    fn answers_go_back_keyed_by_question_text() {
        let qs = questions(&input());
        assert_eq!(qs.len(), 2);
        assert!(qs[1].multi && !qs[0].multi);
        let mut a = AskState::new("r1", qs);
        assert!(a.updated_input(&input()).is_none());
        assert!(a.pick(1)); // single choice moves on
        a.tab = 1;
        assert!(!a.pick(0));
        assert!(!a.pick(1));
        assert!(!a.pick(0)); // toggled off again
        a.other_on[1] = true;
        a.other_text[1] = "  Metrics ".into();
        let v = a.updated_input(&input()).unwrap();
        assert_eq!(v["answers"], json!({"Which database?": "SQLite", "Which extras?": "Logs, Metrics"}));
        assert_eq!(v["questions"], input()["questions"], "the original input is kept");
    }

    #[test]
    fn reply_reads_like_a_chat_message() {
        let mut a = AskState::new("r1", questions(&input()));
        a.pick(1);
        a.tab = 1;
        a.pick(0);
        assert_eq!(a.reply_text(), "Which database?: SQLite\nWhich extras?: Auth");
        let one = json!({"questions":[{"question":"Which?","header":"Q","multiSelect":false,"options":[{"label":"Yes","description":""}]}]});
        let mut a = AskState::new("r2", questions(&one));
        a.pick(0);
        assert_eq!(a.reply_text(), "Yes");
    }

    #[test]
    fn parses_answers_from_the_result_text() {
        let r = "User has answered your questions: \"Which database?\"=\"SQLite\", \"Which extras?\"=\"Logs, Metrics\". You can now continue with the user's answers in mind.";
        assert_eq!(answers_from_result(r), vec![("Which database?".into(), "SQLite".into()), ("Which extras?".into(), "Logs, Metrics".into())]);
        assert!(answers_from_result("The user declined").is_empty());
    }

    #[test]
    fn other_without_text_is_not_an_answer() {
        let mut a = AskState::new("r", questions(&input()));
        a.other_on[0] = true;
        assert!(a.answer(0).is_none());
        assert!(questions(&json!({"questions":"nope"})).is_empty());
    }
}
