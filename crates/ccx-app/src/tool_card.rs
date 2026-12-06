//! Tool card bodies and the diff view. Plain data in, GPUI elements out; the chat view owns state and callbacks.

use crate::theme;
use ccx_diff::{EditPreview, FileDiff, Kind};
use gpui::*;
#[allow(unused_imports)]
use crate::ui::px;
use serde_json::Value;

/// Lines shown before "… N more lines". Cards are collapsed by default, so this only bounds an expanded card.
const MAX_LINES: usize = 120;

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

pub fn diff_view(p: &EditPreview) -> AnyElement {
    let d = &p.diff;
    if d.too_large {
        return div().text_xs().text_color(theme::tool_text()).child(format!("Change too large to preview (+{} −{} lines).", d.added, d.removed)).into_any_element();
    }
    if d.hunks.is_empty() {
        return div().text_xs().text_color(theme::tool_text()).child("No changes.").into_any_element();
    }
    let mut shown = 0usize;
    let total: usize = d.hunks.iter().map(|h| h.lines.len()).sum();
    let mut rows: Vec<AnyElement> = Vec::new();
    'outer: for (hi, h) in d.hunks.iter().enumerate() {
        if hi > 0 {
            rows.push(div().px_2().text_xs().text_color(theme::tool_text()).child("⋯").into_any_element());
        }
        for l in &h.lines {
            if shown >= MAX_LINES {
                break 'outer;
            }
            shown += 1;
            let marker = match l.kind {
                Kind::Added => "+",
                Kind::Removed => "−",
                Kind::Context => " ",
            };
            let no = l.new_no.or(l.old_no).map(|n| n.to_string()).unwrap_or_default();
            let mut text = div().flex_1().min_w_0().whitespace_nowrap().overflow_hidden().flex().child(div().w(px(12.)).flex_none().text_color(theme::tool_text()).child(marker));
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
    if total > shown {
        rows.push(div().px_2().text_xs().text_color(theme::tool_text()).child(format!("… {} more lines", total - shown)).into_any_element());
    }
    div().w_full().flex().flex_col().py_1().rounded(crate::ui::radius(8.)).overflow_hidden().bg(theme::tool_bg()).border_1().border_color(theme::tool_border()).text_xs().font_family(mono()).children(rows).into_any_element()
}

fn code_block(text: String) -> Div {
    div().w_full().px_3().py_2().rounded(crate::ui::radius(8.)).bg(theme::tool_bg()).border_1().border_color(theme::tool_border()).text_xs().font_family(mono()).child(text)
}

fn clip_lines(s: &str, max: usize) -> String {
    let mut out: Vec<&str> = s.lines().take(max + 1).collect();
    let more = out.len() > max;
    out.truncate(max);
    let mut t = out.join("\n");
    if more {
        t.push_str("\n…");
    }
    t
}

/// The body of an expanded tool card (also used for the permission card): a diff for edits, the command for shell
/// tools, the formatted input for everything else (the generic JSON card for unknown tools).
pub fn input_body(name: &str, input: Option<&Value>, preview: Option<&EditPreview>) -> AnyElement {
    if let Some(p) = preview {
        return div().w_full().flex().flex_col().gap_1().child(div().flex().gap_2().text_xs().child(div().font_family(mono()).text_color(theme::tool_text()).child(p.path.clone())).child(counts(&p.diff))).child(diff_view(p)).into_any_element();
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
        "Task" | "Agent" if str_field(v, "prompt").is_some() => {
            let head = [str_field(v, "subagent_type"), str_field(v, "description")].into_iter().flatten().collect::<Vec<_>>().join(": ");
            let mut d = div().w_full().flex().flex_col().gap_1();
            if !head.is_empty() {
                d = d.child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(head));
            }
            d.child(code_block(clip_lines(str_field(v, "prompt").unwrap_or(""), 24)).font_family(".SystemUIFont")).into_any_element()
        }
        _ => code_block(clip_lines(&serde_json::to_string_pretty(v).unwrap_or_default(), 24)).into_any_element(),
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
            let val = div().child(t.to_owned());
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

/// Tool output, clipped.
pub fn result_body(text: &str, is_error: bool) -> AnyElement {
    let t = clip_lines(text, 30);
    if t.trim().is_empty() {
        return div().into_any_element();
    }
    code_block(t).text_color(if is_error { theme::danger() } else { theme::tool_text() }).into_any_element()
}
