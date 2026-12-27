//! Tool card bodies and the diff view. Plain data in, GPUI elements out; the chat view owns state and callbacks.

use crate::file_links;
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
    let lang = lang_for_path(&p.path);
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
            // Colour the whole line, then cut the colour runs along the span boundaries (spans are separate boxes).
            let line_text: String = l.spans.iter().map(|s| s.text.as_str()).collect();
            let runs = lang.map(|g| highlight(g, &line_text)).unwrap_or_default();
            let mut at = 0usize;
            for s in &l.spans {
                let (from, to) = (at, at + s.text.len());
                at = to;
                let hs = runs
                    .iter()
                    .filter(|(r, _)| r.start < to && r.end > from)
                    .map(|(r, c)| {
                        let (a, b) = (r.start.max(from) - from, r.end.min(to) - from);
                        (nbsp_text(&s.text[..a]).len()..nbsp_text(&s.text[..b]).len(), HighlightStyle { color: Some(*c), ..Default::default() })
                    })
                    .collect::<Vec<_>>();
                let mut seg = div().flex_none().child(StyledText::new(nbsp_text(&s.text)).with_highlights(hs));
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

/// A plain code block whose file paths are links; `id` must be unique on screen.
fn code_block(id: String, text: String) -> Div {
    code_frame().child(file_links::text(SharedString::from(id), text.into(), Vec::new()))
}

fn code_frame() -> Div {
    div().w_full().px_3().py_2().rounded(crate::ui::radius(8.)).bg(theme::tool_bg()).border_1().border_color(theme::tool_border()).text_xs().font_family(mono())
}

/// A code block with syntax colours and its indentation kept (spaces and tabs are not collapsed or trimmed).
fn highlighted_block(id: String, text: &str, runs: Vec<(std::ops::Range<usize>, Hsla)>) -> Div {
    let text = SharedString::from(indent_safe(text));
    let hs = runs.into_iter().map(|(r, c)| (r, HighlightStyle { color: Some(c), ..Default::default() })).collect::<Vec<_>>();
    code_frame().child(file_links::text(SharedString::from(id), text, hs))
}

/// Spaces become non-breaking ones and tabs four of them, so a diff line keeps its indent inside a flex box.
fn nbsp_text(s: &str) -> SharedString {
    s.replace('\t', "    ").replace(' ', "\u{a0}").into()
}

/// Tabs become four spaces so indents render at a steady width. Each tab grows the text by three bytes, so highlight
/// runs must be computed on this text, never on the original.
fn indent_safe(text: &str) -> String {
    text.replace('\t', "    ")
}

/// The syntax-highlighter language tag for a file path, `None` when the file type has no grammar.
pub fn lang_for_path(path: &str) -> Option<&'static str> {
    let ext = path.rsplit(['/', '\\']).next()?.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "rust",
        "py" | "pyw" => "python",
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => "js",
        "json" | "jsonc" => "json",
        "sh" | "bash" | "zsh" => "bash",
        "toml" => "toml",
        _ => return None,
    })
}

/// Highlight language for a tool's output, from its input: the file a Read opened, or the shell for command output.
pub fn result_lang(name: &str, input: Option<&Value>) -> Option<&'static str> {
    match name {
        "Read" => lang_for_path(input?.get("file_path")?.as_str()?),
        _ => None,
    }
}

const HL_CACHE: usize = 64;

thread_local! {
    static HL_ENGINE: std::cell::RefCell<ccx_md::Engine> = Default::default();
    static HL_CACHE_MAP: std::cell::RefCell<std::collections::HashMap<u64, std::rc::Rc<Vec<ccx_md::HlRun>>>> = Default::default();
}

/// Colour runs for `text` (byte ranges into it), computed on the UI thread. Only the lines a card shows come here
/// (at most `MAX_EXPANDED_LINES`, capped at `MAX_HIGHLIGHT_BYTES`), and results are cached by content so a repaint
/// costs a hash.
fn highlight(lang: &str, text: &str) -> Vec<(std::ops::Range<usize>, Hsla)> {
    use std::hash::{Hash, Hasher};
    if text.len() > ccx_md::MAX_HIGHLIGHT_BYTES || !ccx_md::Engine::supports(lang) {
        return Vec::new();
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (lang, text).hash(&mut h);
    let key = h.finish();
    let cached = HL_CACHE_MAP.with(|m| m.borrow().get(&key).cloned());
    let runs = cached.unwrap_or_else(|| {
        let runs = std::rc::Rc::new(HL_ENGINE.with(|e| e.borrow_mut().highlight(lang, text)).unwrap_or_default());
        HL_CACHE_MAP.with(|m| {
            let mut m = m.borrow_mut();
            if m.len() >= HL_CACHE {
                m.clear();
            }
            m.insert(key, runs.clone());
        });
        runs
    });
    runs.iter().filter(|r| (r.end as usize) <= text.len() && text.is_char_boundary(r.start as usize) && text.is_char_boundary(r.end as usize)).map(|r| (r.start as usize..r.end as usize, theme::token(r.token))).collect()
}

/// Splits `Read` output (`  12→code` or `  12<TAB>code`) into the line-number prefix and code of each line.
/// `None` unless every non-blank line has a prefix.
fn split_numbered(text: &str) -> Option<Vec<(&str, &str)>> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let digits = line.trim_start().bytes().take_while(u8::is_ascii_digit).count();
        let lead = line.len() - line.trim_start().len();
        let rest = &line[lead + digits..];
        let sep = rest.chars().next().filter(|c| matches!(c, '→' | '\t'));
        match sep {
            Some(c) if digits > 0 => {
                let cut = lead + digits + c.len_utf8();
                out.push((&line[..cut], &line[cut..]));
            }
            _ if line.trim().is_empty() => out.push(("", line)),
            _ => return None,
        }
    }
    Some(out)
}

/// The shown text with colour runs for `lang`. Numbered `Read` lines keep their prefix; only the code is coloured.
fn highlighted_text(lang: &str, text: &str) -> (String, Vec<(std::ops::Range<usize>, Hsla)>) {
    let Some(lines) = split_numbered(text) else {
        let shown = indent_safe(text);
        let runs = highlight(lang, &shown);
        return (shown, runs);
    };
    let code: String = lines.iter().map(|(_, c)| indent_safe(c)).collect::<Vec<_>>().join("\n");
    let runs = highlight(lang, &code);
    // Map each run from `code` to the display text, which has a prefix in front of every line; a run may span lines.
    let mut display = String::with_capacity(text.len());
    let mut starts: Vec<(usize, usize)> = Vec::with_capacity(lines.len()); // (offset in code, offset in display)
    let mut code_at = 0;
    for (i, (prefix, c)) in lines.iter().enumerate() {
        if i > 0 {
            display.push('\n');
        }
        display.push_str(prefix);
        starts.push((code_at, display.len()));
        let c = indent_safe(c);
        display.push_str(&c);
        code_at += c.len() + 1;
    }
    let mut mapped = Vec::with_capacity(runs.len());
    for (r, color) in runs {
        let first = starts.partition_point(|s| s.0 <= r.start).saturating_sub(1);
        for &(c0, d0) in &starts[first..] {
            if c0 >= r.end {
                break;
            }
            let line_len = display[d0..].find('\n').unwrap_or(display.len() - d0);
            let from = r.start.max(c0) - c0;
            let to = (r.end - c0).min(line_len);
            if from < to {
                mapped.push((d0 + from..d0 + to, color));
            }
        }
    }
    (display, mapped)
}

/// The first `max` lines of `s` and how many lines that leaves out.
fn clip_lines(s: &str, max: usize) -> (String, usize) {
    let mut lines = s.lines();
    let kept = lines.by_ref().take(max).collect::<Vec<_>>().join("\n");
    (kept, lines.count())
}

/// A code block that shows `max` lines, with a toggle for the rest. `key` owns the expanded flag.
fn long_block(key: &str, text: &str, max: usize, lang: Option<&str>, style: impl Fn(Div) -> Div) -> AnyElement {
    let id = format!("{key}-text");
    let key = crate::ui::scroll_key(key);
    let expanded = diff_state(key).expanded;
    let (shown, left) = clip_lines(text, if expanded { MAX_EXPANDED_LINES } else { max });
    let hidden = clip_lines(text, max).1;
    let block = match lang {
        Some(lang) => {
            let (display, runs) = highlighted_text(lang, &shown);
            style(highlighted_block(id, &display, runs))
        }
        None => style(code_block(id, indent_safe(&shown))),
    };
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
        let path = file_links::whole_link(SharedString::from(format!("{key}-path")), &p.path, p.path.clone());
        return div().w_full().flex().flex_col().gap_1().child(div().flex().gap_2().text_xs().child(div().min_w_0().flex().font_family(mono()).text_color(theme::tool_text()).child(path)).child(counts(&p.diff))).child(diff_view(key, p)).into_any_element();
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
            let cmd = indent_safe(v["command"].as_str().unwrap_or(""));
            let runs = highlight("bash", &cmd);
            // The "$ " prompt is two bytes in front of the command, so every run moves by two.
            let runs = runs.into_iter().map(|(r, c)| (r.start + 2..r.end + 2, c)).collect();
            let mut d = div().w_full().flex().flex_col().gap_1().child(highlighted_block(format!("{key}-command"), &format!("$ {cmd}"), runs));
            if let Some(desc) = v.get("description").and_then(Value::as_str) {
                d = d.child(div().text_xs().text_color(theme::tool_text()).child(desc.to_owned()));
            }
            d.into_any_element()
        }
        "Read" if str_field(v, "file_path").is_some() => {
            let mut d = labelled(key, v, &[("file", "file_path")], true);
            if let Some(r) = read_range(v) {
                d = d.child(note(r));
            }
            d.into_any_element()
        }
        "Grep" if str_field(v, "pattern").is_some() => {
            let mut d = div().w_full().flex().flex_col().gap_1().child(code_block(format!("{key}-pattern"), format!("/{}/", str_field(v, "pattern").unwrap_or(""))));
            let opts = grep_options(v);
            if !opts.is_empty() {
                d = d.child(note(String::new()).child(file_links::text(SharedString::from(format!("{key}-options")), opts.into(), Vec::new())));
            }
            d.into_any_element()
        }
        "Glob" if str_field(v, "pattern").is_some() => {
            let mut d = div().w_full().flex().flex_col().gap_1().child(code_block(format!("{key}-pattern"), str_field(v, "pattern").unwrap_or("").to_owned()));
            if let Some(p) = str_field(v, "path") {
                d = d.child(note(String::new()).child(file_links::text(SharedString::from(format!("{key}-in")), format!("in {p}").into(), Vec::new())));
            }
            d.into_any_element()
        }
        // The CLI repeats the message under several keys; show it once, in full.
        _ if is_message(name) && (message_text(v).is_some() || v["notify_when_idle"] == true) => {
            let mut d = div().w_full().flex().flex_col().gap_1();
            if let Some(to) = str_field(v, "to") {
                d = d.child(note(format!("to {to}")));
            }
            if v["notify_when_idle"] == true {
                d = d.child(note("and hear when it is idle again".to_owned()));
            }
            d.children(message_text(v).map(|t| code_block(format!("{key}-message"), t.to_owned()))).into_any_element()
        }
        "Task" | "Agent" if str_field(v, "prompt").is_some() => {
            let head = [str_field(v, "subagent_type"), str_field(v, "description")].into_iter().flatten().collect::<Vec<_>>().join(": ");
            let mut d = div().w_full().flex().flex_col().gap_1();
            if !head.is_empty() {
                d = d.child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(head));
            }
            d.child(long_block(&format!("{key}-prompt"), str_field(v, "prompt").unwrap_or(""), 24, None, |b| b.font_family(".SystemUIFont"))).into_any_element()
        }
        _ => long_block(&format!("{key}-input"), &serde_json::to_string_pretty(v).unwrap_or_default(), 24, Some("json"), |b| b),
    }
}

fn str_field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// Whether the tool sends a message to another session: Claude's own, or the one ccx gives either agent.
pub fn is_message(name: &str) -> bool {
    matches!(name, "SendMessage" | "mcp__ccx-peers__send_message")
}

/// The text of a message to another session: Claude's own tool calls it `message`, ccx's `text`.
fn message_text(v: &Value) -> Option<&str> {
    str_field(v, "message").or_else(|| str_field(v, "text"))
}

fn note(text: String) -> Div {
    div().text_xs().text_color(theme::tool_text()).children((!text.is_empty()).then_some(text))
}

fn labelled(id: &str, v: &Value, fields: &[(&str, &str)], mono_text: bool) -> Div {
    let mut d = div().w_full().flex().flex_col().gap_1();
    for (label, key) in fields {
        if let Some(t) = str_field(v, key) {
            let mut row = div().flex().gap_2().text_xs().child(div().text_color(theme::tool_text()).child((*label).to_owned()));
            let val = div().flex_1().min_w_0().flex().child(file_links::whole_link(SharedString::from(format!("{id}-{key}")), t, t.to_owned()));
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
    fn language_comes_from_the_file_extension() {
        assert_eq!(lang_for_path("C:\\a\\b.RS"), Some("rust"));
        assert_eq!(lang_for_path("x/y.tsx"), Some("js"));
        assert_eq!(lang_for_path("Makefile"), None);
        assert_eq!(result_lang("Read", Some(&json!({"file_path": "a.py"}))), Some("python"));
        assert_eq!(result_lang("Bash", Some(&json!({"command": "ls"}))), None);
    }

    #[core::prelude::v1::test]
    fn numbered_read_output_keeps_its_prefix_and_indent() {
        let text = "     1\tfn main() {\n     2\t\tlet x = 1;\n     3\t}";
        let (display, runs) = highlighted_text("rust", text);
        assert_eq!(display, "     1\tfn main() {\n     2\t    let x = 1;\n     3\t}");
        let word = |r: &std::ops::Range<usize>| &display[r.clone()];
        assert!(runs.iter().any(|(r, _)| word(r) == "fn"), "keyword coloured after the prefix");
        assert!(runs.iter().any(|(r, _)| word(r) == "let"), "second line shifted past its prefix and the expanded tab");
        assert!(runs.iter().all(|(r, _)| !word(r).contains('\n')));
    }

    #[core::prelude::v1::test]
    fn unnumbered_text_is_highlighted_as_is() {
        let (display, runs) = highlighted_text("json", "{\n\t\"a\": 1\n}");
        assert_eq!(display, "{\n    \"a\": 1\n}");
        assert!(runs.iter().any(|(r, _)| &display[r.clone()] == "1"));
    }

    #[core::prelude::v1::test]
    fn grep_options_summary() {
        let v = json!({"pattern": "x", "path": "src", "glob": "*.rs", "-i": true, "-n": true, "head_limit": 10});
        assert_eq!(grep_options(&v), "in src · glob *.rs · ignore case · limit 10");
        assert_eq!(grep_options(&json!({"pattern": "x"})), "");
    }
}

/// Tool output: the first lines, the rest on request. `key` as in [`input_body`].
pub fn result_body(key: &str, text: &str, is_error: bool, lang: Option<&str>) -> AnyElement {
    if text.trim().is_empty() {
        return div().into_any_element();
    }
    let lang = lang.filter(|_| !is_error);
    long_block(&format!("{key}-result"), text, 30, lang, |b| b.text_color(if is_error { theme::danger() } else { theme::tool_text() }))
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
