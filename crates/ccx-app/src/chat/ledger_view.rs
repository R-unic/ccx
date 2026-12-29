//! Token-ledger rows of the Context card: this session's tokens, cache hit rate and cost (exact, from the CLI's
//! `result` lines) and the output filter's savings (an estimate, from `%APPDATA%\ccx\ledger.jsonl`).

use super::*;

/// Filter savings read from the ledger file at most this often (the panel renders every frame while open).
const REFRESH: Duration = Duration::from_secs(5);

/// The last 24 hours of filter runs, cached across frames and windows.
fn filter_summary_24h(codex: bool) -> ccx_usage::FilterSummary {
    static CACHE: std::sync::Mutex<Option<(Instant, ccx_usage::FilterSummary, ccx_usage::FilterSummary)>> = std::sync::Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, all, codex_only)) = g.as_ref() {
        if at.elapsed() < REFRESH {
            return if codex { codex_only.clone() } else { all.clone() };
        }
    }
    let (all, codex_only) = if cfg!(test) {
        (ccx_usage::FilterSummary::default(), ccx_usage::FilterSummary::default()) // tests must never read the real %APPDATA%
    } else {
        ccx_usage::default_path().map(|p| {
            let entries = ccx_usage::read(&p);
            let since = ccx_usage::now().saturating_sub(24 * 3600);
            (ccx_usage::filter_summary(&entries, since), ccx_usage::filter_summary_for_agent(&entries, since, "codex"))
        }).unwrap_or_default()
    };
    *g = Some((Instant::now(), all.clone(), codex_only.clone()));
    if codex { codex_only } else { all }
}

/// Refused reads of the last 24 hours (count, estimated bytes, the latest few), cached like the filter summary.
fn read_dedup_24h() -> (u64, u64, Vec<(u64, String, u64)>) {
    static CACHE: std::sync::Mutex<Option<(Instant, (u64, u64, Vec<(u64, String, u64)>))>> = std::sync::Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, s)) = g.as_ref() {
        if at.elapsed() < REFRESH {
            return s.clone();
        }
    }
    let s = if cfg!(test) {
        Default::default()
    } else {
        ccx_usage::default_path().map(|p| ccx_usage::read_dedup_summary(&ccx_usage::read(&p), ccx_usage::now().saturating_sub(24 * 3600), 3)).unwrap_or_default()
    };
    *g = Some((Instant::now(), s.clone()));
    s
}

/// The Read-dedup row (X9.1): state, what it kept out of the context (an estimate) and the latest refused paths, so a
/// surprising answer can be traced.
pub(super) fn read_dedup_line(on: bool, (n, bytes, _recent): &(u64, u64, Vec<(u64, String, u64)>)) -> String {
    if !on {
        return "off".to_owned();
    }
    if *n == 0 {
        return "on".to_owned();
    }
    format!("on · {n} skipped · {} saved (~{} tokens)", super::settings_pages::fmt_bytes(*bytes), human(ccx_usage::est_tokens_for("read", *bytes)))
}

/// `(label, value)` pairs for the Context card: the session's token figures and the output filter's savings. `priced`: the agent reports what a turn costs (a ChatGPT
/// plan does not, so only the turns are counted).
pub(super) fn ledger_lines(ledger: &ccx_usage::SessionLedger, priced: bool, filter_status: &str, saved: &ccx_usage::FilterSummary) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if !ledger.turns.is_empty() {
        let t = ledger.totals();
        out.push(("Tokens", format!("{} in · {} out", human(t.input + t.cache_write), human(t.output))));
        if let Some(r) = ledger.cache_hit_rate() {
            out.push(("Cache", format!("{:.0}% hit · {}", r * 100.0, human(t.cache_read))));
        }
        let n = ledger.turns.len();
        out.push(if priced { ("Cost", format!("${:.3} · {n} turn{}", t.cost_usd, if n == 1 { "" } else { "s" })) } else { ("Turns", n.to_string()) });
    }
    let filter = if saved.runs == 0 {
        filter_status.to_owned()
    } else {
        format!("{filter_status} · {} saved (~{} tokens)", super::settings_pages::fmt_bytes(saved.saved_bytes()), human(saved.est_tokens_saved()))
    };
    out.push(("Output filter", filter));
    out
}

impl ChatView {
    pub(super) fn ledger_rows(&self) -> Vec<AnyElement> {
        let row = |k: &str, v: String| div().flex().items_baseline().justify_between().gap_2().child(div().flex_none().text_color(theme::dim()).child(k.to_owned())).child(div().min_w_0().truncate().child(ui::ellipsis(v)));
        let claude = self.agent == ccx_session::Agent::Claude;
        let lines = ledger_lines(&self.transcript.ledger, claude, crate::filter_cmd::status(&self.settings), &filter_summary_24h(!claude));
        let mut rows: Vec<AnyElement> = lines.into_iter().map(|(k, v)| row(k, v).into_any_element()).collect();
        // Read dedup works on Claude's Read tool; Codex reads files through its shell.
        if !claude {
            return rows;
        }
        let dedup = read_dedup_24h();
        let mut r = row("Read dedup", read_dedup_line(self.settings.read_dedup, &dedup)).id("ctx-read-dedup");
        if self.settings.read_dedup && dedup.0 > 0 {
            let mut tip = "Reads refused in the last 24 h (estimated savings). Latest:".to_string();
            for (_, p, _) in &dedup.2 {
                tip.push_str(&format!("
{p}"));
            }
            r = r.tooltip(ui::tip_owned(tip));
        }
        rows.push(r.into_any_element());
        rows
    }
}

#[cfg(test)]
mod ledger_tests {
    use super::*;
    use core::prelude::v1::test; // `gpui::*` also exports a `test` macro

    #[test]
    fn read_dedup_row_states_and_counts() {
        assert_eq!(read_dedup_line(false, &Default::default()), "off");
        assert_eq!(read_dedup_line(true, &Default::default()), "on");
        let r = (2, 8000, vec![(9, "C:/p/b.rs".to_owned(), 4000), (8, "C:\\p\\a.rs".to_owned(), 4000)]);
        assert_eq!(read_dedup_line(true, &r), "on · 2 skipped · 8 KB saved (~2.3K tokens)");
    }

    #[test]
    fn rows_show_exact_session_figures_and_estimated_savings() {
        let mut l = ccx_usage::SessionLedger::default();
        let none = ccx_usage::FilterSummary::default();
        assert_eq!(ledger_lines(&l, true, "on", &none), vec![("Output filter", "on".to_owned())]);
        l.push(ccx_usage::TurnUsage { input: 4, output: 153, cache_write: 17_843, cache_read: 45_120, cost_usd: 0.0041, duration_ms: 1 });
        let mut saved = ccx_usage::FilterSummary::default();
        saved.add(&ccx_usage::FilterRun { ts: 0, filter: "git-log".into(), raw_bytes: 40_000, filtered_bytes: 8_000, exit: 0, agent: None, session: None });
        assert_eq!(ledger_lines(&l, false, "on", &none)[2], ("Turns", "1".to_owned()), "a ChatGPT plan has no price per turn");
        let rows = ledger_lines(&l, true, "on", &saved);
        let get = |k: &str| rows.iter().find(|r| r.0 == k).map(|r| r.1.clone()).unwrap();
        assert_eq!(get("Cache"), "72% hit · 45.1K");
        assert_eq!(get("Cost"), "$0.004 · 1 turn");
        assert!(get("Output filter").contains("saved"), "{}", get("Output filter"));
    }
}
