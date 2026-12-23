//! Token analytics (X4): a history overlay over the `usage` table of `ccx-index`.
//!
//! Tokens only. The CLI's history carries no dollar figures, and plan usage is never converted to dollars, so there is
//! no "API-equivalent" number anywhere. The Credits strip stays empty and says why until a credit-billed turn can be
//! told apart from plan usage (see docs/design/features.md, X4).

use super::search_view::fmt_n;
use super::*;
use ccx_index::{DayRow, ExtraUsage, GroupBy, Hit, Index, Totals, TurnRow};

#[derive(Clone, Default)]
pub(super) struct UsageData {
    pub total: Totals,
    /// One entry per calendar day of the range, oldest first, days without usage as zero.
    pub days: Vec<DayRow>,
    pub by_model: Vec<(String, Totals)>,
    pub by_env: Vec<(String, Totals)>,
    pub by_session: Vec<(String, Totals)>,
    pub top: Vec<TurnRow>,
    pub saved: Savings,
    /// Retro and skill eval runs in the range: (label, runs, tokens). Already part of the totals above.
    pub own_runs: Vec<(&'static str, u64, Totals)>,
}

/// The label of a background run's kind in the tables.
fn run_label(what: &str) -> &'static str {
    if what == ccx_usage::RUN_SKILL_EVAL {
        "Skill evals"
    } else {
        "Retros"
    }
}

/// The ledger's background runs at or after `since`: rows for the index, and the per-kind summary.
pub(super) fn own_runs(entries: &[ccx_usage::Entry], since: i64) -> (Vec<ExtraUsage>, Vec<(&'static str, u64, Totals)>) {
    let mut rows = Vec::new();
    let mut sum: std::collections::BTreeMap<&'static str, (u64, Totals)> = Default::default();
    for e in entries {
        let ccx_usage::Entry::Background { ts, what, model, runs, usage } = e else { continue };
        let ts = i64::try_from(*ts).unwrap_or(i64::MAX);
        if ts < since {
            continue;
        }
        let label = run_label(what);
        let totals = Totals { input: usage.input, output: usage.output, cache_read: usage.cache_read, cache_write: usage.cache_write, messages: 0 };
        let s = sum.entry(label).or_default();
        s.0 = s.0.saturating_add(*runs);
        s.1.input = s.1.input.saturating_add(totals.input);
        s.1.output = s.1.output.saturating_add(totals.output);
        s.1.cache_read = s.1.cache_read.saturating_add(totals.cache_read);
        s.1.cache_write = s.1.cache_write.saturating_add(totals.cache_write);
        rows.push(ExtraUsage { ts, model: model.clone(), env_name: "ccx self-improvement".into(), session: label.into(), totals });
    }
    (rows, sum.into_iter().map(|(k, (n, t))| (k, n, t)).collect())
}

/// What ccx kept out of the context in the range. Bytes and counts are exact (from the ledger file); tokens are
/// per-content-kind estimates of those bytes.
#[derive(Clone, Default)]
pub(super) struct Savings {
    pub filter: ccx_usage::FilterSummary,
    pub dedup_reads: u64,
    pub dedup_bytes: u64,
    pub dedup_tokens: u64,
    /// New sessions with a shortened skill list, and the description bytes they left out (once per session; every
    /// request in it does without them).
    pub skill_sessions: u64,
    pub skill_bytes: u64,
    pub skill_tokens: u64,
    /// Turns answered under the terse-reply rules and the estimated output tokens they did not write. Output, not
    /// context: kept out of the totals below.
    pub terse_turns: u64,
    pub terse_tokens: u64,
    /// Per-tag turn analytics for the range ([`ccx_usage::tag_stats`]).
    pub tags: Vec<ccx_usage::TagStat>,
}

impl Savings {
    pub fn load(since: i64) -> Savings {
        let Some(p) = ccx_usage::default_path() else { return Savings::default() };
        let entries = ccx_usage::read(&p);
        let since = since.max(0) as u64;
        let (dedup_reads, bytes, _) = ccx_usage::read_dedup_summary(&entries, since, 0);
        let (skill_sessions, skill_bytes) = ccx_usage::skill_list_summary(&entries, since);
        let (terse_turns, terse_bytes) = ccx_usage::terse_summary(&entries, since);
        Savings { tags: ccx_usage::tag_stats(&entries, since), terse_turns, terse_tokens: ccx_usage::terse_saved_tokens(terse_bytes), filter: ccx_usage::filter_summary(&entries, since), dedup_reads, dedup_bytes: bytes, dedup_tokens: ccx_usage::est_tokens_for("read", bytes), skill_sessions, skill_bytes, skill_tokens: ccx_usage::est_tokens_for("skill-list", skill_bytes) }
    }

    pub fn total_bytes(&self) -> u64 {
        self.filter.saved_bytes() + self.dedup_bytes + self.skill_bytes
    }

    pub fn total_tokens(&self) -> u64 {
        self.filter.est_tokens_saved() + self.dedup_tokens + self.skill_tokens
    }

    /// Everything saved, in tokens: kept out of the context plus output not written.
    pub fn all_tokens(&self) -> u64 {
        self.total_tokens() + self.terse_tokens
    }

    /// Saved tokens as a share of what would have entered the context without ccx (saved + new input + cache writes).
    pub fn share_of(&self, t: &Totals) -> Option<f64> {
        let saved = self.total_tokens();
        let would = saved + t.input + t.cache_write;
        (saved > 0 && would > 0).then(|| saved as f64 / would as f64)
    }
}

pub(super) struct UsageUi {
    pub open: bool,
    pub range_days: u32,
    /// Leave cache reads out of the bars (they dwarf everything else).
    pub hide_cache_read: bool,
    pub data: Option<UsageData>,
    pub loading: bool,
    /// A load was asked for while one was running (new range, newer index): run another when it ends.
    again: bool,
    pub error: Option<String>,
}

impl UsageUi {
    pub fn new() -> Self {
        UsageUi { open: false, range_days: 30, hide_cache_read: true, data: None, loading: false, again: false, error: None }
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
            self.only_dialog(pages::Dialog::Usage, cx);
            if self.idx.version == 0 {
                self.index_update(cx);
            }
            self.usage_load(cx);
        }
        cx.notify();
    }

    pub(super) fn usage_load(&mut self, cx: &mut Context<Self>) {
        if self.usage.loading {
            self.usage.again = true;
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
                    let ledger = if cfg!(test) { None } else { ccx_usage::default_path() };
                    let (rows, own) = own_runs(&ledger.map(|p| ccx_usage::background_runs(&p)).unwrap_or_default(), since);
                    ix.add_extra_usage(&rows).map_err(e)?;
                    Ok::<_, String>(UsageData {
                        total: ix.usage_total(since).map_err(e)?,
                        days: fill_days(ix.usage_by_day(since).map_err(e)?, since, now),
                        by_model: ix.usage_by(GroupBy::Model, since, 6).map_err(e)?,
                        by_env: ix.usage_by(GroupBy::Env, since, 6).map_err(e)?,
                        by_session: ix.usage_by(GroupBy::Session, since, 6).map_err(e)?,
                        top: ix.top_turns(since, 10).map_err(e)?,
                        saved: if cfg!(test) { Savings::default() } else { Savings::load(since) },
                        own_runs: own,
                    })
                })
                .await;
            let _ = this.update(cx, |t, cx| {
                t.usage.loading = false;
                // Figures for a range that is no longer picked are dropped, not shown under the new one.
                if t.usage.range_days == days {
                    match r {
                        Ok(d) => {
                            t.usage.data = Some(d);
                            t.usage.error = None;
                        }
                        Err(e) => t.usage.error = Some(e),
                    }
                }
                if std::mem::take(&mut t.usage.again) {
                    t.usage_load(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn usage_set_range(&mut self, days: u32, cx: &mut Context<Self>) {
        self.usage.range_days = days;
        self.usage_load(cx);
        cx.notify();
    }

    fn usage_open_turn(&mut self, t: &TurnRow, cx: &mut Context<Self>) {
        let hit = Hit { session: t.session.clone(), env: t.env.clone(), env_name: t.env_name.clone(), ts: t.ts, role: "assistant".into(), kind: String::new(), tool: String::new(), uuid: t.uuid.clone(), snippet: String::new() };
        self.usage.open = false;
        self.open_hit(&hit, cx);
    }

    /// A rounded panel with a title, used for every section of the page.
    fn usage_panel(title: &str) -> Div {
        div().flex().flex_col().gap_2().p_3().rounded(ui::radius(8.)).bg(theme::surface()).border_1().border_color(theme::border()).child(ui::label(title))
    }

    /// One figure with a caption; `accent` colours the number.
    fn usage_tile(caption: &str, value: String, sub: Option<String>, accent: Option<Hsla>) -> Div {
        div()
            .flex_1()
            .min_w(px(120.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .p_3()
            .rounded(ui::radius(8.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .child(div().text_xs().text_color(theme::dim()).child(caption.to_owned()))
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(accent.unwrap_or_else(theme::text)).child(value))
            .children(sub.map(|s| div().text_xs().text_color(theme::dim()).child(s)))
    }

    fn usage_table(&self, title: &str, rows: &[(String, Totals)]) -> Div {
        let max = rows.iter().map(|(_, t)| t.all()).max().unwrap_or(1).max(1);
        Self::usage_panel(title)
            .flex_1()
            .min_w_0()
            .children(rows.iter().map(|(n, t)| {
                let n = n.clone();
                let frac = t.all() as f32 / max as f32;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().flex().justify_between().gap_2().text_xs().child(div().min_w_0().truncate().child(ui::ellipsis(if n.is_empty() { "unknown".to_owned() } else { n }))).child(div().flex_none().font_family(ui::MONO).text_color(theme::dim()).child(fmt_n(t.all()))))
                    .child(div().w_full().h(px(4.)).rounded_full().bg(theme::border()).child(div().h_full().w(relative(frac.clamp(0.02, 1.0))).rounded_full().bg(theme::accent())))
            }))
            .children(rows.is_empty().then(|| div().text_xs().text_color(theme::dim()).child("Nothing in this range.")))
    }

    /// The page's own shape with placeholders for the figures, so nothing jumps when they arrive.
    fn usage_skeleton(note: &'static str) -> Div {
        let tiles = ["Total tokens", "New input", "Output", "Cache read", "Cache write", "Cache hit rate"].into_iter().enumerate().map(|(i, caption)| {
            div()
                .flex_1()
                .min_w(px(120.))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(ui::radius(8.))
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border())
                .child(div().text_xs().text_color(theme::dim()).child(caption))
                .child(ui::skeleton(i).h(px(20.)).w(px(64.)))
        });
        let bars = (0..30).map(|i| div().flex_1().child(ui::skeleton(i).w_full().h(px(28. + ((i * 37) % 23) as f32 * 4.))));
        let tables = ["By model", "By environment", "By session"].into_iter().map(|title| Self::usage_panel(title).flex_1().min_w_0().child(ui::skeleton_lines(&[0.9, 0.7, 0.55, 0.4])));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(ui::loading(note).text_sm())
            .child(div().flex().flex_wrap().gap_3().children(tiles))
            .child(Self::usage_panel("Tokens per day").child(div().w_full().h(px(120.)).flex().items_end().gap(px(3.)).border_b_1().border_color(theme::border()).children(bars)))
            .child(div().flex().gap_6().children(tables))
    }

    /// What ccx saved in the range: short skill list, output filter, read dedup and terse replies, all
    /// estimates. `filter` is the
    /// output filter's state: left to rtk, its tile would otherwise read as a filter that saves nothing.
    fn usage_savings(d: &UsageData, filter: &str) -> Div {
        let s = &d.saved;
        let none = s.all_tokens() == 0;
        let mut top: Vec<_> = s.filter.per_filter.iter().map(|(k, (runs, raw, filt))| { let saved = raw.saturating_sub(*filt); (k.clone(), *runs, saved, ccx_usage::est_tokens_for(k, saved)) }).collect();
        top.sort_by_key(|t| std::cmp::Reverse(t.2));
        let bytes = super::settings_pages::fmt_bytes;
        Self::usage_panel("Saved by ccx")
            .child(
                div().flex().flex_wrap().gap_3().children([
                    Self::usage_tile("Total saved", format!("≈{} tokens", fmt_n(s.all_tokens())), Some(format!("estimated · ≈{} context + ≈{} output", fmt_n(s.total_tokens()), fmt_n(s.terse_tokens))), Some(theme::accent())),
                    Self::usage_tile("Kept out of context", bytes(s.total_bytes()), Some(format!("≈{} tokens (estimated){}", fmt_n(s.total_tokens()), s.share_of(&d.total).map(|r| format!(" · ≈{:.0}% of what would have been sent", r * 100.0)).unwrap_or_default())), None),
                    Self::usage_tile("Short skill list", bytes(s.skill_bytes), Some(format!("{} sessions · ≈{} tokens, off every request in them", fmt_n(s.skill_sessions), fmt_n(s.skill_tokens))), None),
                    Self::usage_tile("Output filter", bytes(s.filter.saved_bytes()), Some(if filter == "left to rtk" && s.filter.runs == 0 { "left to rtk, which keeps its own count (rtk gain)".to_owned() } else { format!("{} commands trimmed · ≈{} tokens", fmt_n(s.filter.runs), fmt_n(s.filter.est_tokens_saved())) }), None),
                    Self::usage_tile("Read dedup", bytes(s.dedup_bytes), Some(format!("{} repeat reads skipped · ≈{} tokens", fmt_n(s.dedup_reads), fmt_n(s.dedup_tokens))), None),
                    Self::usage_tile("Terse replies", format!("≈{} tokens", fmt_n(s.terse_tokens)), Some(format!("less output (estimated) · {} turns", fmt_n(s.terse_turns))), None),
                ]),
            )
            .children((!top.is_empty()).then(|| {
                div().flex().flex_col().gap_1().text_xs().children(top.into_iter().take(4).map(|(name, runs, saved, tok)| {
                    div().flex().justify_between().gap_2().child(div().min_w_0().truncate().child(ui::ellipsis(format!("{name}  ·  {runs} run{}", if runs == 1 { "" } else { "s" })))).child(div().flex_none().font_family(ui::MONO).text_color(theme::dim()).child(format!("{} · ≈{} tok", bytes(saved), fmt_n(tok))))
                }))
            }))
            .child(div().text_xs().text_color(theme::dim()).child(if none { "Nothing saved in this range yet. Savings are recorded as sessions start, as replies are kept terse and as the output filter and read dedup run." } else { "Bytes and counts are from ccx's own ledger. Tokens are estimated from bytes (about 3 to 3.5 bytes per token) and are not part of the exact token counts above. The skill list is counted once per session, though every request in it is that much smaller. Terse replies is not measured on your turns: it applies the 18% cut from one small test to the reply text written, and is not part of \"Kept out of context\"." }))
    }

    /// Sessions that carried each tag against those that did not: turns, output tokens and cost per turn. Not a
    /// measurement of the tag: the sessions did different work.
    fn usage_tags(d: &UsageData) -> Div {
        let label = |tag: &str| match tag {
            ccx_usage::TAG_TERSE => "Terse replies",
            ccx_usage::TAG_REMOTE => "Remote Control",
            _ => "Retro suggested",
        };
        let side = |s: &ccx_usage::TagSide| match (s.output_per_turn(), s.cost_per_turn()) {
            (Some(o), Some(c)) => format!("{} sessions · {} turns · {} out/turn · ${c:.2}/turn", fmt_n(s.sessions), fmt_n(s.turns), fmt_n(o)),
            _ => "no turns".to_owned(),
        };
        let rows = d.saved.tags.iter().filter(|t| t.with.turns > 0).map(|t| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(label(&t.tag)))
                .child(div().flex().justify_between().gap_2().text_xs().child("With the tag").child(div().font_family(ui::MONO).text_color(theme::dim()).child(side(&t.with))))
                .child(div().flex().justify_between().gap_2().text_xs().child("Without").child(div().font_family(ui::MONO).text_color(theme::dim()).child(side(&t.without))))
        });
        Self::usage_panel("Sessions by tag")
            .children(rows.collect::<Vec<_>>())
            .child(div().text_xs().text_color(theme::dim()).child("Tags are recorded from now on (see `ccx tags`). A session counts as tagged if it ever had the tag. The two sides did different work, so differences show where to look, not what the tag caused."))
    }

    /// What ccx's own `claude` runs used, when there were any.
    fn usage_own_runs(d: &UsageData) -> Option<Div> {
        (!d.own_runs.is_empty()).then(|| {
            Self::usage_panel("Self-improvement runs")
                .children(d.own_runs.iter().map(|(label, runs, t)| {
                    div().flex().justify_between().gap_2().text_xs().child(format!("{label}  ·  {} run{}", fmt_n(*runs), if *runs == 1 { "" } else { "s" })).child(div().flex_none().font_family(ui::MONO).text_color(theme::dim()).child(format!("{} total  ·  {} new  ·  {} out", fmt_n(t.all()), fmt_n(t.input + t.cache_write), fmt_n(t.output))))
                }))
                .child(div().text_xs().text_color(theme::dim()).child("Agent runs ccx started itself. They are included in the totals above, and counted from now on: earlier runs kept no token counts."))
        })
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
            (None, _) => Self::usage_skeleton(if self.idx.running { "Reading your history for the first time. This runs in the background and can take a minute for large histories." } else { "Adding up your token history" }).into_any_element(),
            (Some(d), _) if d.total.messages == 0 && (self.idx.running || u.loading) => Self::usage_skeleton(if self.idx.running { "Indexing your history" } else { "Adding up your token history" }).into_any_element(),
            (Some(d), _) if d.total.messages == 0 => div().p_4().text_color(theme::dim()).child("No usage recorded in this range. If you expected some, check Settings > Usage > Search index.").into_any_element(),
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
                        div().flex().flex_wrap().gap_3().children([
                            Self::usage_tile("Total tokens", fmt_n(t.all()), Some(format!("{} API messages", fmt_n(t.messages))), None),
                            Self::usage_tile("New input", fmt_n(t.input), None, Some(colors[0].1)),
                            Self::usage_tile("Output", fmt_n(t.output), None, Some(colors[3].1)),
                            Self::usage_tile("Cache read", fmt_n(t.cache_read), None, None),
                            Self::usage_tile("Cache write", fmt_n(t.cache_write), None, Some(colors[1].1)),
                            Self::usage_tile("Cache hit rate", t.cache_hit_rate().map_or("n/a".into(), |r| format!("{:.0}%", r * 100.0)), None, None),
                        ]),
                    )
                    .child(Self::usage_savings(d, crate::filter_cmd::status(&self.settings)))
                    .child(Self::usage_tags(d))
                    .children(Self::usage_own_runs(d))
                    .child(
                        Self::usage_panel("Tokens per day")
                            .child(div().flex().items_center().justify_end().child(div().flex().gap_3().text_xs().children(colors.iter().filter(|(n, _)| !(hide && *n == "Cache read")).map(|(n, c)| div().flex().items_center().gap_1().child(div().size(px(8.)).rounded(ui::radius(4.)).bg(*c)).child(*n)))))
                            .child(div().w_full().h(px(h)).flex().items_end().gap(px(if n > 45 { 1. } else { 3. })).border_b_1().border_color(theme::border()).children(bars))
                            .child(div().flex().justify_between().text_xs().text_color(theme::dim()).child(first).child(last)),
                    )
                    .child(div().flex().gap_6().child(self.usage_table("By model", &d.by_model)).child(self.usage_table("By environment", &d.by_env)).child(self.usage_table("By session", &d.by_session)))
                    .child(
                        Self::usage_panel("Heaviest API messages")
                            .children(d.top.iter().enumerate().map(|(i, tr)| {
                                let tr2 = tr.clone();
                                div()
                                    .id(("us-top", i))
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .px_2()
                                    .py(px(3.))
                                    .rounded(ui::radius(6.))
                                    .cursor_pointer()
                                    .text_xs()
                                    .hover(|s| s.bg(theme::hover_bg()))
                                    .tooltip(ui::tip("Open this session"))
                                    .on_click(cx.listener(move |t, _, _, cx| t.usage_open_turn(&tr2, cx)))
                                    .child(div().w(px(70.)).flex_none().text_color(theme::dim()).child(ccx_index::day_string(tr.ts)))
                                    .child(div().flex_1().min_w_0().truncate().child(ui::ellipsis(format!("{}  ·  {}", tr.env_name, tr.model))))
                                    .child(div().flex_none().font_family(ui::MONO).child(format!("{} total  ·  {} new  ·  {} out", fmt_n(tr.totals.all()), fmt_n(tr.totals.input + tr.totals.cache_write), fmt_n(tr.totals.output))))
                            })),
                    )
                    .child(
                        Self::usage_panel("Credits")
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
                .bg(theme::scrim())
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
                        .rounded(ui::radius(16.))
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
                        .child(div().flex().justify_between().items_center().px_5().py_2().border_t_1().border_color(theme::border()).text_xs().text_color(theme::dim()).child(if self.idx.running { ui::loading(status) } else { div().child(status) }).child(ui::button("us-rebuild", "Rebuild index", ui::Kind::Ghost).text_xs().on_click(cx.listener(|t, _, _, cx| t.index_rebuild(cx))))),
                    "usage-in",
                    160,
                    6.,
                )),
        )
    }
}

#[cfg(test)]
mod own_run_tests {
    use super::own_runs;

    #[test]
    fn background_runs_in_range_are_summed_per_kind() {
        let run = |ts, what: &str, runs, output| ccx_usage::Entry::Background { ts, what: what.into(), model: "m".into(), runs, usage: ccx_usage::TurnUsage { output, ..Default::default() } };
        let (rows, sum) = own_runs(&[run(5, "retro", 1, 1), run(20, "retro", 1, 2), run(20, "retro", 0, 3), run(30, "skill_eval", 1, 4)], 10);
        assert_eq!(rows.len(), 3);
        assert_eq!(sum.iter().map(|(k, n, t)| (*k, *n, t.output)).collect::<Vec<_>>(), [("Retros", 1, 5), ("Skill evals", 1, 4)]);
    }
}
