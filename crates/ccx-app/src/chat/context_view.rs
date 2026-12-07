//! Context usage breakdown in the context panel: how the window splits into what every session carries (system prompt,
//! tools, memory, skills), the conversation so far, and what is still free. The CLI reports only the total prompt
//! size, so the split is an estimate: the smallest prompt seen is the fixed part, the rest is the conversation.

use super::*;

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

impl ChatView {
    /// The stacked bar and legend, or nothing before the first reply gives a prompt size.
    pub(super) fn context_breakdown(&self) -> Option<Div> {
        let t = &self.transcript;
        let window = self.context_window();
        if t.context_tokens == 0 || window == 0 {
            return None;
        }
        let b = breakdown(t.context_tokens, t.baseline_context, window);
        let parts = [("System, tools and memory", b.fixed, theme::accent()), ("Messages", b.messages, theme::ok()), ("Free space", b.free, theme::border())];
        let seg = |tokens: u64, c: Hsla| div().h_full().flex_none().w(relative(tokens as f32 / window as f32)).bg(c);
        let legend = parts.iter().map(|(name, tokens, c)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().size(px(8.)).flex_none().rounded_full().bg(*c))
                .child(div().flex_1().min_w_0().truncate().text_color(theme::dim()).child(*name))
                .child(div().flex_none().child(format!("{} · {:.1}%", human(*tokens), *tokens as f32 / window as f32 * 100.0)))
        });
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
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().w_full().h(px(8.)).flex().rounded_full().overflow_hidden().bg(theme::border()).children(parts.iter().take(2).map(|(_, tokens, c)| seg(*tokens, *c))))
                .children(legend)
                .children((!detail.is_empty()).then(|| div().text_color(theme::dim()).child(format!("Loaded: {} · split is estimated", detail.join(", "))))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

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
