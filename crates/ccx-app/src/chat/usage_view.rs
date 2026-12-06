//! Token analytics (X4): a history overlay over the `usage` table of `ccx-index`.
//!
//! Tokens only. The CLI's history carries no dollar figures, and plan usage is never converted to dollars, so there is
//! no "API-equivalent" number anywhere. The Credits strip stays empty and says why until a credit-billed turn can be
//! told apart from plan usage (see docs/05-feature-plan.md, X4).

use super::search_view::fmt_n;
use super::*;
use ccx_index::{DayRow, GroupBy, Hit, Index, Totals, TurnRow};

#[derive(Clone, Default)]
pub(super) struct UsageData {
    pub total: Totals,
    /// One entry per calendar day of the range, oldest first, days without usage as zero.
    pub days: Vec<DayRow>,
    pub by_model: Vec<(String, Totals)>,
    pub by_env: Vec<(String, Totals)>,
    pub by_session: Vec<(String, Totals)>,
    pub top: Vec<TurnRow>,
}

pub(super) struct UsageUi {
    pub open: bool,
    pub range_days: u32,
    /// Leave cache reads out of the bars (they dwarf everything else).
    pub hide_cache_read: bool,
    pub data: Option<UsageData>,
    pub loading: bool,
    pub error: Option<String>,
}

impl UsageUi {
    pub fn new() -> Self {
        UsageUi { open: false, range_days: 30, hide_cache_read: true, data: None, loading: false, error: None }
    }
}

pub(super) fn now_secs() -> i64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Fill the gaps so the chart has one column per day. `since` and `until` are epoch seconds.
pub(super) fn fill_days(rows: Vec<DayRow>, since: i64, until: i64) -> Vec<DayRow> {
    let mut out = Vec::new();
    let mut d = since - since.rem_euclid(86_400);
    while d <= until {
        let name = ccx_index::day_string(d);
        out.push(rows.iter().find(|r| r.day == name).cloned().unwrap_or(DayRow { day: name, totals: Totals::default() }));
        d += 86_400;
    }
    out
}

impl ChatView {
    pub(super) fn toggle_usage(&mut self, cx: &mut Context<Self>) {
        self.usage.open = !self.usage.open;
        if self.usage.open {
            if self.idx.version == 0 {
                self.index_update(cx);
            }
            self.usage_load(cx);
        }
        cx.notify();
    }

    pub(super) fn usage_load(&mut self, cx: &mut Context<Self>) {
        if self.usage.loading {
            return;
        }
        self.usage.loading = true;
        let db = self.idx.db.clone();
        let days = self.usage.range_days;
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move {
                    if !db.exists() {
                        return Ok(UsageData::default());
                    }
                    let now = now_secs();
                    let since = now - i64::from(days) * 86_400;
                    let ix = Index::open(&db).map_err(|e| e.to_string())?;
                    let e = |e: ccx_index::Error| e.to_string();
                    Ok::<_, String>(UsageData {
                        total: ix.usage_total(since).map_err(e)?,
                        days: fill_days(ix.usage_by_day(since).map_err(e)?, since, now),
                        by_model: ix.usage_by(GroupBy::Model, since, 6).map_err(e)?,
                        by_env: ix.usage_by(GroupBy::Env, since, 6).map_err(e)?,
                        by_session: ix.usage_by(GroupBy::Session, since, 6).map_err(e)?,
                        top: ix.top_turns(since, 10).map_err(e)?,
                    })
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.usage.loading = false;
                match r {
                    Ok(d) => {
                        t.usage.data = Some(d);
                        t.usage.error = None;
                    }
                    Err(e) => t.usage.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn usage_set_range(&mut self, days: u32, cx: &mut Context<Self>) {
        self.usage.range_days = days;
        self.usage_load(cx);
        cx.notify();
    }

    fn usage_open_turn(&mut self, t: &TurnRow, cx: &mut Context<Self>) {
        let hit = Hit { session: t.session.clone(), env: t.env.clone(), env_name: t.env_name.clone(), ts: t.ts, role: "assistant".into(), kind: String::new(), tool: String::new(), uuid: t.uuid.clone(), snippet: String::new() };
        self.usage.open = false;
        self.open_hit(&hit, cx);
    }

    fn usage_table(&self, title: &str, rows: &[(String, Totals)]) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(ui::label(title))
            .children(rows.iter().map(|(n, t)| {
                let n = if n.len() > 22 { format!("{}…", n.chars().take(22).collect::<String>()) } else { n.clone() };
                div().flex().justify_between().gap_2().text_xs().child(div().min_w_0().truncate().child(if n.is_empty() { "unknown".to_owned() } else { n })).child(div().flex_none().font_family(ui::MONO).text_color(theme::dim()).child(fmt_n(t.all())))
            }))
            .children(rows.is_empty().then(|| div().text_xs().text_color(theme::dim()).child("Nothing in this range.")))
    }

    pub(super) fn usage_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.usage.open {
            return None;
        }
        let u = &self.usage;
        let range = u.range_days;
        let ranges = [7u32, 30, 90];
        let seg = ui::segmented(
            vec![("us-r7", "7 days", range == 7), ("us-r30", "30 days", range == 30), ("us-r90", "90 days", range == 90)],
            false,
            |i| {
                let d = ranges[i];
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| t.usage_set_range(d, cx)))
            },
        );
        let hide = u.hide_cache_read;
        let seg2 = ui::segmented(
            vec![("us-all", "All tokens", !hide), ("us-nocache", "Without cache reads", hide)],
            false,
            |i| {
                let h = i == 1;
                Box::new(cx.listener(move |t: &mut Self, _: &ClickEvent, _, cx| {
                    t.usage.hide_cache_read = h;
                    cx.notify();
                }))
            },
        );
        let colors = [("New input", theme::link()), ("Cache write", theme::accent_2()), ("Cache read", theme::dim().opacity(0.6)), ("Output", theme::accent())];
        let body: AnyElement = match (&u.data, &u.error) {
            (_, Some(e)) => div().p_4().text_color(theme::danger()).child(e.clone()).into_any_element(),
            (None, _) => div().p_4().text_color(theme::dim()).child(if self.idx.running { "Reading your history for the first time. This runs in the background and can take a minute for large histories." } else { "Loading…" }).into_any_element(),
            (Some(d), _) if d.total.messages == 0 => div().p_4().text_color(theme::dim()).child(if self.idx.running { "Indexing history…" } else { "No usage recorded in this range. If you expected some, check Settings > Usage > Search index." }).into_any_element(),
            (Some(d), _) => {
                let seg_vals = |t: &Totals| [t.input, t.cache_write, if hide { 0 } else { t.cache_read }, t.output];
                let max = d.days.iter().map(|r| seg_vals(&r.totals).iter().sum::<u64>()).max().unwrap_or(1).max(1);
                let h = 120.0_f32;
                let n = d.days.len().max(1);
                let bars = d.days.iter().enumerate().map(|(i, r)| {
                    let vals = seg_vals(&r.totals);
                    let tip = format!("{}  ·  {} messages\nnew input {}  ·  cache write {}  ·  cache read {}  ·  output {}", r.day, r.totals.messages, fmt_n(r.totals.input), fmt_n(r.totals.cache_write), fmt_n(r.totals.cache_read), fmt_n(r.totals.output));
                    div()
                        .id(("us-bar", i))
                        .flex_1()
                        .min_w(px(2.))
                        .h(px(h))
                        .flex()
                        .flex_col()
                        .justify_end()
                        .gap(px(0.))
                        .tooltip(ui::tip_owned(tip))
                        .children(vals.iter().zip(colors.iter()).rev().map(|(v, (_, c))| div().w_full().h(px((*v as f32 / max as f32 * h).max(if *v > 0 { 1.0 } else { 0.0 }))).bg(*c)))
                });
                let t = &d.total;
                let first = d.days.first().map(|r| r.day.clone()).unwrap_or_default();
                let last = d.days.last().map(|r| r.day.clone()).unwrap_or_default();
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x_6()
                            .gap_y_1()
                            .children([
                                ("Total", fmt_n(t.all())),
                                ("New input", fmt_n(t.input)),
                                ("Output", fmt_n(t.output)),
                                ("Cache read", fmt_n(t.cache_read)),
                                ("Cache write", fmt_n(t.cache_write)),
                                ("Cache hit rate", t.cache_hit_rate().map_or("n/a".into(), |r| format!("{:.0}%", r * 100.0))),
                                ("API messages", fmt_n(t.messages)),
                            ].map(|(k, v)| div().flex().flex_col().child(div().text_xs().text_color(theme::dim()).child(k)).child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(v)))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().flex().items_center().justify_between().child(ui::label("Tokens per day")).child(div().flex().gap_3().text_xs().children(colors.iter().filter(|(n, _)| !(hide && *n == "Cache read")).map(|(n, c)| div().flex().items_center().gap_1().child(div().size(px(8.)).rounded_sm().bg(*c)).child(*n)))))
                            .child(div().w_full().h(px(h)).flex().items_end().gap(px(if n > 45 { 1. } else { 3. })).border_b_1().border_color(theme::border()).children(bars))
                            .child(div().flex().justify_between().text_xs().text_color(theme::dim()).child(first).child(last)),
                    )
                    .child(div().flex().gap_6().child(self.usage_table("By model", &d.by_model)).child(self.usage_table("By environment", &d.by_env)).child(self.usage_table("By session", &d.by_session)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(ui::label("Heaviest API messages"))
                            .children(d.top.iter().enumerate().map(|(i, tr)| {
                                let tr2 = tr.clone();
                                div()
                                    .id(("us-top", i))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_2()
                                    .py(px(3.))
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .hover(|s| s.bg(theme::surface()))
                                    .tooltip(ui::tip("Open this session"))
                                    .on_click(cx.listener(move |t, _, _, cx| t.usage_open_turn(&tr2, cx)))
                                    .child(div().w(px(70.)).flex_none().text_color(theme::dim()).child(ccx_index::day_string(tr.ts)))
                                    .child(div().flex_1().min_w_0().truncate().child(format!("{}  ·  {}", tr.env_name, tr.model)))
                                    .child(div().flex_none().font_family(ui::MONO).child(format!("{} total  ·  {} new  ·  {} out", fmt_n(tr.totals.all()), fmt_n(tr.totals.input + tr.totals.cache_write), fmt_n(tr.totals.output))))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(ui::label("Credits"))
                            .child(div().text_xs().text_color(theme::dim()).child("No credit-billed turns recorded. ccx cannot yet tell a turn paid with usage credits (or an API key) from plan usage, so it shows no dollar figures rather than guess.")),
                    )
                    .into_any_element()
            }
        };
        let status = match (&self.idx.last, self.idx.running, self.idx.messages) {
            (_, true, _) => "Indexing…".to_owned(),
            (Some(Err(e)), _, _) => format!("Index error: {e}"),
            (_, _, Some(n)) => format!("{} messages indexed. Local only, never uploaded.", fmt_n(n)),
            _ => "Index not built yet.".into(),
        };
        Some(
            div()
                .id("usage-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::black().opacity(0.35))
                .on_click(cx.listener(|t, _, _, cx| t.toggle_usage(cx)))
                .child(ui::enter(
                    div()
                        .id("usage-card")
                        .w(px(860.))
                        .max_w_full()
                        .h(px(600.))
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .rounded_2xl()
                        .overflow_hidden()
                        .bg(theme::bg())
                        .border_1()
                        .border_color(theme::border())
                        .shadow(theme::elevation(3))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .px_5()
                                .py_3()
                                .border_b_1()
                                .border_color(theme::border())
                                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child("Token history"))
                                .child(div().flex().items_center().gap_2().child(seg2).child(seg).child(ui::icon_button("us-close", "✕", false).on_click(cx.listener(|t, _, _, cx| t.toggle_usage(cx))))),
                        )
                        .child(div().id("usage-body").flex_1().min_h_0().overflow_y_scroll().p_5().child(body))
                        .child(div().flex().justify_between().items_center().px_5().py_2().border_t_1().border_color(theme::border()).text_xs().text_color(theme::dim()).child(status).child(ui::button("us-rebuild", "Rebuild index", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.index_rebuild(cx))))),
                    "usage-in",
                    160,
                    6.,
                )),
        )
    }
}
