//! Tool card bodies and the diff view. Plain data in, GPUI elements out; the chat view owns state and callbacks.

use crate::theme;
use ccx_diff::{EditPreview, FileDiff, Kind};
use gpui::*;
#[allow(unused_imports)]
use crate::ui::px;
use serde_json::Value;

/// Lines shown before "Show N more lines". Cards are collapsed by default, so this only bounds an expanded card.
const MAX_LINES: usize = 120;
/// Lines shown once a diff is expanded; bounds the cost of a frame.
const MAX_EXPANDED_LINES: usize = 3000;

/// What the user did to one diff. Kept outside the element tree so it survives the row scrolling out of view.
#[derive(Clone, Default)]
struct DiffState {
    expanded: bool,
    scroll: ScrollHandle,
}

thread_local! {
    static DIFFS: std::cell::RefCell<std::collections::HashMap<u64, DiffState>> = Default::default();
}

fn diff_state(key: u64) -> DiffState {
    DIFFS.with(|d| d.borrow_mut().entry(key).or_default().clone())
}

fn mono() -> &'static str {
    crate::ui::MONO
}

fn changed_bg(kind: Kind) -> Hsla {
    match kind {
        Kind::Added => rgba(0x7fc47f55).into(),
        Kind::Removed => rgba(0xe5746a55).into(),
        Kind::Context => rgba(0x00000000).into(),
    }
}

fn line_bg(kind: Kind) -> Hsla {
    match kind {
        Kind::Added => rgba(0x7fc47f1a).into(),
        Kind::Removed => rgba(0xe5746a1a).into(),
        Kind::Context => rgba(0x00000000).into(),
    }
}

/// "+3 −1" style counts.
pub fn counts(d: &FileDiff) -> impl IntoElement {
    div()
        .flex()
        .gap_1()
        .text_xs()
        .font_family(mono())
        .child(div().text_color(theme::ok()).child(format!("+{}", d.added)))
        .child(div().text_color(theme::danger()).child(format!("−{}", d.removed)))
}

/// `key` tells this diff apart from every other one on screen (it owns the scroll position and the expanded flag).
pub fn diff_view(key: &str, p: &EditPreview) -> AnyElement {
    let d = &p.diff;
    if d.too_large {
        return div().text_xs().text_color(theme::tool_text()).child(format!("Change too large to preview (+{} −{} lines).", d.added, d.removed)).into_any_element();
    }
    if d.hunks.is_empty() {
        return div().text_xs().text_color(theme::tool_text()).child("No changes.").into_any_element();
    }
    let key = crate::ui::scroll_key(&format!("{key}\u{0}{}", p.path));
    let state = diff_state(key);
    let limit = if state.expanded { MAX_EXPANDED_LINES } else { MAX_LINES };
    let mut shown = 0usize;
    let total: usize = d.hunks.iter().map(|h| h.lines.len()).sum();
    let mut rows: Vec<AnyElement> = Vec::new();
    'outer: for (hi, h) in d.hunks.iter().enumerate() {
        if hi > 0 {
            rows.push(div().px_2().text_xs().text_color(theme::tool_text()).child("⋯").into_any_element());
        }
        for l in &h.lines {
            if shown >= limit {
                break 'outer;
            }
            shown += 1;
            let marker = match l.kind {
                Kind::Added => "+",
                Kind::Removed => "−",
                Kind::Context => " ",
            };
            let no = l.new_no.or(l.old_no).map(|n| n.to_string()).unwrap_or_default();
            let mut text = div().flex_1().whitespace_nowrap().flex().child(div().w(px(12.)).flex_none().text_color(theme::tool_text()).child(marker));
            for s in &l.spans {
                let mut seg = div().flex_none().child(s.text.replace(' ', "\u{a0}"));
                if s.changed {
                    seg = seg.bg(changed_bg(l.kind));
                }
                text = text.child(seg);
            }
            rows.push(
                div()
                    .w_full()
                    .flex()
                    .bg(line_bg(l.kind))
                    .child(div().w(px(40.)).flex_none().px_1().text_right().text_color(theme::tool_text()).child(no))
                    .child(text)
                    .into_any_element(),
            );
        }
    }
    // Long lines scroll sideways (Shift+wheel, touchpad or the bar); rows are as wide as the longest line.
    let mut body = div().id(("diff-scroll", key)).w_full().flex().overflow_x_scroll().track_scroll(&state.scroll).child(div().flex_none().min_w_full().flex().flex_col().children(rows));
    // A plain vertical wheel must keep scrolling the transcript, not slide the diff.
    body.style().restrict_scroll_to_axis = Some(true);
    let toggle = (total > MAX_LINES).then(|| {
        let label = if !state.expanded {
            format!("▸ Show {} more lines", total - shown)
        } else if total > shown {
            format!("▾ Show less ({} lines past the preview limit)", total - shown)
        } else {
            "▾ Show less".to_owned()
        };
        expand_toggle(key, label)
    });
    div()
        .w_full()
        .flex()
        .flex_col()
        .py_1()
        .rounded(crate::ui::radius(8.))
        .overflow_hidden()
        .bg(theme::tool_bg())
        .border_1()
        .border_color(theme::tool_border())
        .text_xs()
        .font_family(mono())
        .child(div().relative().w_full().child(body).child(crate::ui::hscrollbar(key, state.scroll.clone())))
        .children(toggle)
        .into_any_element()
}

fn code_block(text: String) -> Div {
    div().w_full().px_3().py_2().rounded(crate::ui::radius(8.)).bg(theme::tool_bg()).border_1().border_color(theme::tool_border()).text_xs().font_family(mono()).child(text)
}

/// The first `max` lines of `s` and how many lines that leaves out.
fn clip_lines(s: &str, max: usize) -> (String, usize) {
    let mut lines = s.lines();
    let kept = lines.by_ref().take(max).collect::<Vec<_>>().join("\n");
    (kept, lines.count())
}

/// A code block that shows `max` lines, with a toggle for the rest. `key` owns the expanded flag.
fn long_block(key: &str, text: &str, max: usize, style: impl Fn(Div) -> Div) -> AnyElement {
    let key = crate::ui::scroll_key(key);
    let expanded = diff_state(key).expanded;
    let (shown, left) = clip_lines(text, if expanded { MAX_EXPANDED_LINES } else { max });
    let hidden = clip_lines(text, max).1;
    let block = style(code_block(shown));
    if hidden == 0 {
        return block.into_any_element();
    }
    let label = match (expanded, left) {
        (false, _) => format!("▸ Show {hidden} more lines"),
        (true, 0) => "▾ Show less".to_owned(),
        (true, n) => format!("▾ Show less ({n} lines past the preview limit)"),
    };
    div().w_full().flex().flex_col().child(block).child(expand_toggle(key, label)).into_any_element()
}

/// The "Show N more lines" / "Show less" line under a clipped block or diff.
fn expand_toggle(key: u64, label: String) -> Stateful<Div> {
    div().id(("show-more", key)).px_2().text_xs().text_color(theme::tool_text()).cursor_pointer().hover(|s| s.text_color(theme::text())).child(label).on_click(move |_, window, cx| {
        cx.stop_propagation();
        DIFFS.with(|d| {
            let mut d = d.borrow_mut();
            let s = d.entry(key).or_default();
            s.expanded = !s.expanded;
        });
        window.refresh();
    })
}

/// The body of an expanded tool card (also used for the permission card): a diff for edits, the command for shell
/// tools, the formatted input for everything else (the generic JSON card for unknown tools).
pub fn input_body(key: &str, name: &str, input: Option<&Value>, preview: Option<&EditPreview>) -> AnyElement {
    if let Some(p) = preview {
        return div().w_full().flex().flex_col().gap_1().child(div().flex().gap_2().text_xs().child(div().min_w_0().font_family(mono()).text_color(theme::tool_text()).child(p.path.clone())).child(counts(&p.diff))).child(diff_view(key, p)).into_any_element();
    }
    let Some(v) = input else { return div().text_xs().text_color(theme::tool_text()).child("Waiting for input…").into_any_element() };
    match name {
        // Plan mode's plan: Markdown, as the plan card showed it (only parsed while the card is expanded).
        "ExitPlanMode" if v.get("plan").and_then(Value::as_str).is_some_and(|p| !p.trim().is_empty()) => {
            let mut md = ccx_md::IncrementalMd::from_text(v["plan"].as_str().unwrap_or("").trim(), None);
            md.finish();
            let blocks: Vec<&ccx_md::Block> = md.committed().iter().map(|b| &**b).chain(md.tail().iter()).collect();
            div().w_full().flex().flex_col().gap_1().children(blocks.into_iter().enumerate().map(|(i, b)| crate::md_view::render_one(b, (1 << 32) + 4096 + i))).into_any_element()
        }
        "Bash" | "PowerShell" if v.get("command").and_then(Value::as_str).is_some() => {
            let mut d = div().w_full().flex().flex_col().gap_1().child(code_block(format!("$ {}", v["command"].as_str().unwrap_or(""))));
            if let Some(desc) = v.get("description").and_then(Value::as_str) {
                d = d.child(div().text_xs().text_color(theme::tool_text()).child(desc.to_owned()));
            }
            d.into_any_element()
        }
        "Read" if str_field(v, "file_path").is_some() => {
            let mut d = labelled(v, &[("file", "file_path")], true);
            if let Some(r) = read_range(v) {
                d = d.child(note(r));
            }
            d.into_any_element()
        }
        "Grep" if str_field(v, "pattern").is_some() => {
            let mut d = div().w_full().flex().flex_col().gap_1().child(code_block(format!("/{}/", str_field(v, "pattern").unwrap_or(""))));
            let opts = grep_options(v);
            if !opts.is_empty() {
                d = d.child(note(opts));
            }
            d.into_any_element()
        }
        "Glob" if str_field(v, "pattern").is_some() => {
            let mut d = div().w_full().flex().flex_col().gap_1().child(code_block(str_field(v, "pattern").unwrap_or("").to_owned()));
            if let Some(p) = str_field(v, "path") {
                d = d.child(note(format!("in {p}")));
            }
            d.into_any_element()
        }
        // The CLI repeats the message under several keys; show it once, in full.
        "SendMessage" if str_field(v, "message").is_some() => {
            let mut d = div().w_full().flex().flex_col().gap_1();
            if let Some(to) = str_field(v, "to") {
                d = d.child(note(format!("to {to}")));
            }
            d.child(code_block(str_field(v, "message").unwrap_or("").to_owned())).into_any_element()
        }
        "Task" | "Agent" if str_field(v, "prompt").is_some() => {
            let head = [str_field(v, "subagent_type"), str_field(v, "description")].into_iter().flatten().collect::<Vec<_>>().join(": ");
            let mut d = div().w_full().flex().flex_col().gap_1();
            if !head.is_empty() {
                d = d.child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(head));
            }
            d.child(long_block(&format!("{key}-prompt"), str_field(v, "prompt").unwrap_or(""), 24, |b| b.font_family(".SystemUIFont"))).into_any_element()
        }
        _ => long_block(&format!("{key}-input"), &serde_json::to_string_pretty(v).unwrap_or_default(), 24, |b| b),
    }
}

fn str_field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn note(text: String) -> Div {
    div().text_xs().text_color(theme::tool_text()).child(text)
}

fn labelled(v: &Value, fields: &[(&str, &str)], mono_text: bool) -> Div {
    let mut d = div().w_full().flex().flex_col().gap_1();
    for (label, key) in fields {
        if let Some(t) = str_field(v, key) {
            let mut row = div().flex().gap_2().text_xs().child(div().text_color(theme::tool_text()).child((*label).to_owned()));
            let val = div().flex_1().min_w_0().child(t.to_owned());
            row = row.child(if mono_text { val.font_family(mono()) } else { val });
            d = d.child(row);
        }
    }
    d
}

/// "lines 11–60" / "from line 11" / "first 50 lines" for a Read input, `None` when the whole file is read.
pub fn read_range(v: &Value) -> Option<String> {
    let offset = v.get("offset").and_then(Value::as_u64);
    let limit = v.get("limit").and_then(Value::as_u64);
    match (offset, limit) {
        (Some(o), Some(l)) => Some(format!("lines {}–{}", o, o + l.saturating_sub(1))),
        (Some(o), None) => Some(format!("from line {o}")),
        (None, Some(l)) => Some(format!("first {l} lines")),
        (None, None) => None,
    }
}

/// One-line summary of the search scope and flags of a Grep input.
pub fn grep_options(v: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (key, label) in [("path", "in"), ("glob", "glob"), ("type", "type"), ("output_mode", "mode")] {
        if let Some(t) = str_field(v, key) {
            parts.push(format!("{label} {t}"));
        }
    }
    for (key, label) in [("-i", "ignore case"), ("multiline", "multiline")] {
        if v.get(key).and_then(Value::as_bool) == Some(true) {
            parts.push(label.to_owned());
        }
    }
    if let Some(n) = v.get("head_limit").and_then(Value::as_u64) {
        parts.push(format!("limit {n}"));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[core::prelude::v1::test]
    fn read_range_forms() {
        assert_eq!(read_range(&json!({"file_path": "a"})), None);
        assert_eq!(read_range(&json!({"offset": 11, "limit": 50})).as_deref(), Some("lines 11–60"));
        assert_eq!(read_range(&json!({"offset": 5})).as_deref(), Some("from line 5"));
        assert_eq!(read_range(&json!({"limit": 20})).as_deref(), Some("first 20 lines"));
    }

    #[core::prelude::v1::test]
    fn grep_options_summary() {
        let v = json!({"pattern": "x", "path": "src", "glob": "*.rs", "-i": true, "-n": true, "head_limit": 10});
        assert_eq!(grep_options(&v), "in src · glob *.rs · ignore case · limit 10");
        assert_eq!(grep_options(&json!({"pattern": "x"})), "");
    }
}

/// Tool output: the first lines, the rest on request. `key` as in [`input_body`].
pub fn result_body(key: &str, text: &str, is_error: bool) -> AnyElement {
    if text.trim().is_empty() {
        return div().into_any_element();
    }
    long_block(&format!("{key}-result"), text, 30, |b| b.text_color(if is_error { theme::danger() } else { theme::tool_text() }))
}

#[cfg(test)]
mod diff_tests {
    use super::{diff_state, diff_view, EditPreview};
    use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window};

    struct Card(&'static str, EditPreview);

    impl Render for Card {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(gpui::px(300.)).child(diff_view(self.0, &self.1))
        }
    }

    /// A line wider than the card must be reachable by scrolling; a short one must not scroll.
    #[gpui::test]
    fn long_diff_lines_scroll_sideways(cx: &mut TestAppContext) {
        for (key, text, scrolls) in [("long", "word ".repeat(100), true), ("short", "word".to_owned(), false)] {
            let p = EditPreview { path: "a.rs".into(), diff: ccx_diff::diff_text("", &text, 2), is_write: true };
            let (_, vcx) = cx.add_window_view(|_, _| Card(key, p));
            vcx.run_until_parked();
            let state = diff_state(crate::ui::scroll_key(&format!("{key}\u{0}a.rs")));
            assert_eq!(state.scroll.max_offset().width > gpui::px(0.), scrolls, "{key}");
        }
    }
}
