//! Context usage breakdown in the context panel: every category of the CLI's `/context` report (see
//! `transcript/usage.rs`). Until the CLI has answered, an estimate from the total prompt size: the smallest prompt
//! seen is the fixed part, the rest is the conversation.

use super::*;
use ccx_session::{RowKind, UsageRow};

/// Token split of the context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Breakdown {
    pub fixed: u64,
    pub messages: u64,
    pub free: u64,
}

pub(super) fn breakdown(used: u64, baseline: u64, window: u64) -> Breakdown {
    let used = used.min(window);
    let fixed = baseline.min(used);
    Breakdown { fixed, messages: used - fixed, free: window - used }
}

/// (name, tokens, colour, inside the window, drawn in the bar: all but the free space, which is the track)
type Part = (String, u64, Hsla, bool, bool);

/// Largest share of the window first. Deferred schemas sit outside it: after the in-window rows, largest first.
fn sort_by_share(parts: &mut [Part]) {
    parts.sort_by_key(|p| (!p.3, std::cmp::Reverse(p.1)));
}

/// Bar and legend colour of a row: fixed for the well-known ids, else cycled by position.
fn row_color(r: &UsageRow, i: usize) -> Hsla {
    match (r.kind, r.id.as_str()) {
        (RowKind::Free, _) => theme::border(),
        (RowKind::Buffer, _) => theme::dim(),
        (_, "system_prompt") => theme::accent(),
        (_, "system_tools") => theme::accent_2(),
        (_, "memory_files") => theme::danger(),
        (_, "skills") => theme::warn(),
        (_, "messages") => theme::ok(),
        (_, "mcp_tools" | "mcp_instructions") => theme::link(),
        _ => [theme::accent_2(), theme::link(), theme::warn(), theme::ok(), theme::danger()][i % 5],
    }
}

impl ChatView {
    /// The stacked bar and a legend with every category the CLI reports (system prompt, tools, MCP, agents, memory
    /// files, skills, messages, compaction buffer, free space), like `/context`. Before the CLI has answered, the
    /// three-part estimate from the prompt size; nothing before the first reply gives one.
    pub(super) fn context_breakdown(&self) -> Option<Div> {
        let t = &self.transcript;
        let mut detail = Vec::new();
        if let Some(i) = &t.init {
            let n = |count: usize, one: &str| format!("{count} {one}{}", if count == 1 { "" } else { "s" });
            detail.push(n(i.tools.len(), "tool"));
            if !i.mcp_servers.is_empty() {
                detail.push(format!("{} MCP", i.mcp_servers.len()));
            }
            if !i.skills.is_empty() {
                detail.push(n(i.skills.len(), "skill"));
            }
            if !i.agents.is_empty() {
                detail.push(n(i.agents.len(), "agent"));
            }
        }
        let (window, mut parts, estimated): (u64, Vec<Part>, bool) = match &t.context_usage {
            Some(u) if u.max > 0 => {
                let rows = u.rows.iter().enumerate().filter(|(_, r)| r.tokens > 0).map(|(i, r)| (r.name.clone(), r.tokens, row_color(r, i), r.kind != RowKind::Deferred, r.kind == RowKind::Used || r.kind == RowKind::Buffer));
                (u.max, rows.collect(), false)
            }
            _ => {
                let window = self.context_window();
                if t.context_tokens == 0 || window == 0 {
                    return None;
                }
                let b = breakdown(t.context_tokens, t.baseline_context, window);
                let parts = vec![
                    ("System, tools and memory".to_owned(), b.fixed, theme::accent(), true, true),
                    ("Messages".to_owned(), b.messages, theme::ok(), true, true),
                    ("Free space".to_owned(), b.free, theme::border(), true, false),
                ];
                (window, parts, true)
            }
        };
        sort_by_share(&mut parts);
        let seg = |tokens: u64, c: Hsla| div().h_full().flex_none().w(relative(tokens as f32 / window as f32)).bg(c);
        let legend = parts.iter().map(|(name, tokens, c, inside, _)| {
            let dot = div().size(px(8.)).flex_none().rounded_full();
            let dot = if *inside { dot.bg(*c) } else { dot.border_1().border_color(*c) };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(dot)
                .child(div().flex_1().min_w_0().truncate().text_color(theme::dim()).child(ui::ellipsis(name.clone())))
                .child(div().flex_none().when(!*inside, |d| d.text_color(theme::dim())).child(if *inside { format!("{} · {:.1}%", human(*tokens), *tokens as f32 / window as f32 * 100.0) } else { human(*tokens) }))
        });
        // The bar shows everything in the window except the free space, which is the track behind it.
        let bar: Vec<(u64, Hsla)> = parts.iter().filter(|p| p.4).map(|p| (p.1, p.2)).collect();
        let note = if estimated { " · split is estimated" } else { "" };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().w_full().h(px(8.)).flex().rounded_full().overflow_hidden().bg(theme::border()).children(bar.into_iter().map(|(tokens, c)| seg(tokens, c))))
                .children(legend)
                .children((!detail.is_empty() || estimated).then(|| div().text_color(theme::dim()).child(format!("Loaded: {}{note}", detail.join(", "))))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn rows_are_sorted_by_share_with_deferred_last() {
        let part = |name: &str, tokens, inside| (name.to_owned(), tokens, Hsla::default(), inside, inside);
        let mut parts = vec![part("a", 1, true), part("deferred", 50, false), part("b", 9, true), part("c", 3, true)];
        sort_by_share(&mut parts);
        assert_eq!(parts.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["b", "c", "a", "deferred"]);
    }

    #[test]
    fn splits_sum_to_the_window() {
        let b = breakdown(60_000, 20_000, 200_000);
        assert_eq!(b, Breakdown { fixed: 20_000, messages: 40_000, free: 140_000 });
        assert_eq!(b.fixed + b.messages + b.free, 200_000);
    }

    #[test]
    fn baseline_above_used_and_overflow_are_clamped() {
        assert_eq!(breakdown(10_000, 20_000, 200_000), Breakdown { fixed: 10_000, messages: 0, free: 190_000 });
        assert_eq!(breakdown(300_000, 20_000, 200_000), Breakdown { fixed: 20_000, messages: 180_000, free: 0 });
    }
}
