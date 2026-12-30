//! Markdown block model -> GPUI elements. Only rows that are on screen are ever rendered (the list is virtualized).

use crate::file_links;
use crate::select;
use crate::theme;
use crate::ui;
use ccx_md::{Align, Block, CodeBlock, Inline};
use gpui::prelude::FluentBuilder;
use gpui::*;
#[allow(unused_imports)]
use crate::ui::px;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The code block whose Copy button was clicked last, and when: drives the short "Copied" state.
static COPIED: Mutex<Option<(usize, Instant)>> = Mutex::new(None);

/// Code blocks (by row id) switched to their Preview; markdown and html fences start on Source.
static PREVIEWING: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Parsed previews by (is html, source), so a repaint does not parse again.
type PreviewCache = Mutex<Option<std::collections::HashMap<(bool, String), PreviewBlocks>>>;
type PreviewBlocks = std::sync::Arc<Vec<Block>>;
static PREVIEWS: PreviewCache = Mutex::new(None);

/// `Some(is_html)` for fences that have a preview.
fn preview_kind(lang: Option<&str>) -> Option<bool> {
    match lang?.trim().to_ascii_lowercase().as_str() {
        "markdown" | "md" => Some(false),
        "html" | "htm" => Some(true),
        _ => None,
    }
}

fn preview_blocks(html: bool, src: &str) -> PreviewBlocks {
    let key = (html, src.to_string());
    if let Some(hit) = PREVIEWS.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&key).cloned())) {
        return hit;
    }
    let md = if html { ccx_md::html_to_markdown(src) } else { src.to_string() };
    let blocks = std::sync::Arc::new(ccx_md::parse_blocks(&md));
    if let Ok(mut g) = PREVIEWS.lock() {
        let m = g.get_or_insert_with(Default::default);
        if m.len() >= 32 {
            m.clear();
        }
        m.insert(key, blocks.clone());
    }
    blocks
}

/// A list item's marker column, in rems so it grows with the interface font like the text beside it.
const MARKER_W: Rems = Rems(1.375);
const MARKER_H: Rems = Rems(1.25);

/// Shell code blocks get a Run button while the terminal is enabled (Settings > Code).
static RUN_BUTTONS: AtomicBool = AtomicBool::new(false);

pub fn set_run_buttons(on: bool) {
    RUN_BUTTONS.store(on, Ordering::Relaxed);
}

/// Where a click on Run goes: (fence language, code, window, app). Set once by the chat view.
#[derive(Clone)]
pub struct RunHandler(pub Rc<dyn Fn(&str, &str, &mut Window, &mut App)>);

impl Global for RunHandler {}

/// Where a click on a drawn diagram goes: (its PNG, logical width, height, window, app), to open it full size. Set once by the chat view.
#[derive(Clone)]
pub struct DiagramHandler(pub Rc<dyn Fn(std::sync::Arc<Image>, u32, u32, &mut Window, &mut App)>);

impl Global for DiagramHandler {}

/// One block as one list row's content. `id` must be unique per row (copy-button element id); it is also the list
/// row, which keys the block's selectable text pieces (numbered in document order).
pub fn render_one(b: &Block, id: usize) -> AnyElement {
    let mut piece = 0;
    render_block(b, id, &mut Pieces { row: id, n: &mut piece })
}

/// `render_one` for a side panel: headings are one size down, so they don't fill a narrow column.
pub fn render_narrow(b: &Block, id: usize) -> AnyElement {
    match b {
        Block::Heading { level, text } => heading(level.saturating_add(1), text, &mut Pieces { row: id, n: &mut 0 }),
        _ => render_one(b, id),
    }
}

/// Hands out selection keys in document order within one list row.
struct Pieces<'a> {
    row: usize,
    n: &'a mut u32,
}

impl Pieces<'_> {
    fn next(&mut self) -> select::Key {
        *self.n += 1;
        (self.row, *self.n)
    }
}

/// The file links of one inline: markdown links to files, code spans that are a path, and paths in the prose.
fn file_links_in(i: &Inline) -> file_links::Links {
    let mut links = file_links::Links::new();
    let overlaps = |links: &file_links::Links, r: &std::ops::Range<usize>| links.iter().any(|(l, _)| l.start < r.end && r.start < l.end);
    for (r, s) in &i.runs {
        let address = match &s.link {
            Some(url) if !safe_url(url) => file_links::link_destination(url),
            None if s.code => file_links::whole(&i.text[r.clone()]),
            _ => None,
        };
        let Some(address) = address else { continue };
        match links.last_mut() {
            Some((last, a)) if last.end == r.start && *a == address => last.end = r.end,
            _ => links.push((r.clone(), address)),
        }
    }
    // Everything the above did not claim, web links excluded.
    for (r, address) in file_links::find(&i.text).iter() {
        if !overlaps(&links, r) && !i.runs.iter().any(|(run, s)| s.link.is_some() && run.start < r.end && r.start < run.end) {
            links.push((r.clone(), address.clone()));
        }
    }
    links.sort_by_key(|(r, _)| r.start);
    links
}

fn styled(i: &Inline, files: &file_links::Links) -> StyledText {
    let runs = i.runs.iter().map(|(r, s)| {
        let mut h = HighlightStyle::default();
        if s.bold {
            h.font_weight = Some(FontWeight::BOLD);
        }
        if s.italic {
            h.font_style = Some(FontStyle::Italic);
        }
        if s.strike {
            h.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None });
        }
        if s.code {
            h.color = Some(theme::inline_code_fg());
            h.background_color = Some(theme::inline_code_bg());
        }
        if s.link.as_deref().is_some_and(safe_url) {
            h.color = Some(theme::link());
            // A link that is only a site name reads as a source pill.
            if ccx_md::is_source_pill(&i.text[r.clone()]) {
                h.color = Some(theme::dim());
                h.background_color = Some(theme::surface());
            }
        }
        (r.clone(), h)
    });
    StyledText::new(i.text.clone()).with_highlights(combine_highlights(runs.collect::<Vec<_>>(), file_links::colored(files)).collect::<Vec<_>>())
}

/// Only web and mail addresses go to the browser. Another destination is linked when it names a file that exists
/// (`file_links`); anything else (javascript:, custom schemes) is ignored.
fn safe_url(u: &str) -> bool {
    let l = u.trim().to_ascii_lowercase();
    l.starts_with("https://") || l.starts_with("http://") || l.starts_with("mailto:")
}

/// Styled, selectable text; links inside it are clickable.
fn inline_el(i: &Inline, p: &mut Pieces) -> AnyElement {
    let key = p.next();
    let text = SharedString::from(i.text.clone());
    // One link may be several runs (`[**bold** rest](url)`): neighbours with the same address are joined.
    let mut links: Vec<(std::ops::Range<usize>, SharedString)> = Vec::new();
    for (r, s) in &i.runs {
        let Some(url) = s.link.as_ref().filter(|u| safe_url(u)) else { continue };
        match links.last_mut() {
            Some((last, u)) if last.end == r.start && u.as_ref() == &**url => last.end = r.end,
            _ => links.push((r.clone(), url.to_string().into())),
        }
    }
    let files = file_links_in(i);
    let shown = styled(i, &files);
    links.extend(files);
    select::text(key, shown, text).links(links).into_any_element()
}

fn render_block(b: &Block, id: usize, p: &mut Pieces) -> AnyElement {
    match b {
        Block::Heading { level, text } => heading(*level, text, p),
        Block::Paragraph(i) => div().w_full().child(inline_el(i, p)).into_any_element(),
        Block::Code(c) => code_block(c, id, p),
        Block::List { start, items } => div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .children(items.iter().enumerate().map(|(n, item)| {
                let marker: AnyElement = match start {
                    Some(s) => div().w(MARKER_W).flex_none().text_color(theme::dim()).child(format!("{}.", s + n as u64)).into_any_element(),
                    None => div().w(MARKER_W).h(MARKER_H).flex_none().flex().items_center().pl_1().child(div().size(px(5.)).rounded_full().bg(theme::dim())).into_any_element(),
                };
                div()
                    .flex()
                    .gap_2()
                    .child(marker)
                    .child(div().flex_1().min_w_0().flex().flex_col().gap_1().children(item.iter().enumerate().map(|(i, b)| render_block(b, id * 64 + n * 8 + i + 1, p))))
            }))
            .into_any_element(),
        Block::Quote(bs) if ccx_md::callout(bs).is_some() => {
            let (kind, body) = ccx_md::callout(bs).unwrap();
            let (glyph, color) = match kind {
                ccx_md::CalloutKind::Note => ("ⓘ", theme::link()),
                ccx_md::CalloutKind::Tip => ("✦", theme::ok()),
                ccx_md::CalloutKind::Important => ("◆", theme::accent()),
                ccx_md::CalloutKind::Warning => ("⚠", theme::warn()),
                ccx_md::CalloutKind::Caution => ("⛔", theme::danger()),
            };
            div()
                .w_full()
                .my_1()
                .px_3()
                .py_2()
                .rounded(ui::radius(8.))
                .border_1()
                .border_l_4()
                .border_color(color)
                .bg(color.opacity(0.08))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::BOLD).text_color(color).child(format!("{glyph} {}", kind.title())))
                .children(body.iter().enumerate().map(|(i, b)| render_block(b, id * 64 + i + 1, p)))
                .into_any_element()
        }
        Block::Quote(bs) => div()
            .w_full()
            .pl_3()
            .border_l_2()
            .border_color(theme::border())
            .text_color(theme::dim())
            .flex()
            .flex_col()
            .gap_1()
            .children(bs.iter().enumerate().map(|(i, b)| render_block(b, id * 64 + i + 1, p)))
            .into_any_element(),
        Block::Rule => div().w_full().h(px(1.)).my_3().bg(theme::divider()).into_any_element(),
        Block::Table { head, rows, aligns } => {
            let mut cell = |i: &Inline, header: bool, col: usize| {
                let t = inline_el(i, p);
                let d = div().flex_1().min_w_0().px_2().py_1().border_r_1().border_b_1().border_color(theme::border());
                // The text element is moved, not its lines (`text_align`): selection and link clicks do not see that.
                let d = match aligns.get(col) {
                    Some(Align::Center) => d.flex().justify_center().child(div().min_w_0().child(t)),
                    Some(Align::Right) => d.flex().justify_end().child(div().min_w_0().child(t)),
                    _ => d.child(t),
                };
                if header { d.font_weight(FontWeight::BOLD).bg(theme::panel()) } else { d }
            };
            div()
                .w_full()
                .flex()
                .flex_col()
                .rounded(ui::radius(8.))
                .overflow_hidden()
                .border_1()
                .border_color(theme::border())
                .child(div().flex().children(head.iter().enumerate().map(|(n, c)| cell(c, true, n)).collect::<Vec<_>>()))
                .children(rows.iter().map(|r| div().flex().children(r.iter().enumerate().map(|(n, c)| cell(c, false, n)).collect::<Vec<_>>())).collect::<Vec<_>>())
                .into_any_element()
        }
    }
}

fn heading(level: u8, text: &Inline, p: &mut Pieces) -> AnyElement {
    let d = div().w_full().pt_3().pb_0p5().font_weight(FontWeight::BOLD).text_color(theme::heading()).child(inline_el(text, p));
    match level {
        1 => d.text_2xl(),
        2 => d.text_xl(),
        3 => d.text_base(),
        _ => d.text_sm(),
    }
    .into_any_element()
}

fn tone_color(t: ccx_md::Tone) -> Hsla {
    match t {
        ccx_md::Tone::Ok => theme::ok(),
        ccx_md::Tone::Info => theme::link(),
        ccx_md::Tone::Warn => theme::warn(),
        ccx_md::Tone::Err => theme::danger(),
        ccx_md::Tone::Plain => theme::dim(),
    }
}

/// A ```stats fence as a card of big-number tiles, two to a row.
fn stat_card(card: &ccx_md::StatCard) -> AnyElement {
    let tile = |s: &ccx_md::Stat| {
        div()
            .w_1_2()
            .min_w_0()
            .pr_3()
            .pb_2()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(div().text_xs().text_color(theme::dim()).child(s.label.clone()))
            .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(if s.best { theme::ok() } else { theme::text() }).child(s.value.clone()))
            .children((!s.unit.is_empty()).then(|| div().text_sm().text_color(theme::dim()).child(s.unit.clone())))
    };
    div()
        .w_full()
        .my_1()
        .p_3()
        .rounded(ui::radius(12.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .flex()
        .flex_col()
        .gap_2()
        .children((!card.title.is_empty()).then(|| div().font_weight(FontWeight::BOLD).text_color(theme::heading()).child(card.title.clone())))
        .child(div().w_full().flex().flex_wrap().children(card.stats.iter().map(tile).collect::<Vec<_>>()))
        .children((!card.source.is_empty()).then(|| div().text_xs().text_color(theme::dim()).child(card.source.clone())))
        .into_any_element()
}

/// A ```chips fence as a row of tinted status pills.
fn chip_row(chips: &[(ccx_md::Tone, String)]) -> AnyElement {
    div()
        .w_full()
        .my_1()
        .flex()
        .flex_wrap()
        .gap_2()
        .children(chips.iter().map(|(t, s)| {
            let c = tone_color(*t);
            div().px_2p5().py(px(2.)).rounded_full().border_1().border_color(c.opacity(0.45)).bg(c.opacity(0.12)).text_xs().text_color(c).child(s.clone())
        }).collect::<Vec<_>>())
        .into_any_element()
}

/// A drawn diagram sits on the code background in a plain rounded frame: no language bar or buttons, it is a picture, not code.
fn diagram_frame(inner: AnyElement) -> AnyElement {
    div()
        .w_full()
        .my_1()
        .p_3()
        .flex()
        .justify_center()
        .rounded(ui::radius(8.))
        .overflow_hidden()
        .bg(theme::code_bg())
        .border_1()
        .border_color(theme::code_border())
        .child(inner)
        .into_any_element()
}

fn code_block(c: &CodeBlock, id: usize, p: &mut Pieces) -> AnyElement {
    match c.lang.as_deref().map(|l| l.trim().to_ascii_lowercase()).as_deref() {
        Some("stats") => {
            if let Some(card) = ccx_md::parse_stats(&c.text) {
                return stat_card(&card);
            }
        }
        Some("chips") => {
            let chips = ccx_md::parse_chips(&c.text);
            if !chips.is_empty() {
                return chip_row(&chips);
            }
        }
        _ => {}
    }
    let text = SharedString::from(c.text.clone());
    let paths = file_links::find(&c.text);
    let body = match c.hl.get() {
        Some(runs) => {
            let hs = runs
                .iter()
                .filter(|r| (r.end as usize) <= c.text.len() && c.text.is_char_boundary(r.start as usize) && c.text.is_char_boundary(r.end as usize))
                .map(|r| (r.start as usize..r.end as usize, HighlightStyle { color: Some(theme::token(r.token)), ..Default::default() }))
                .collect::<Vec<_>>();
            StyledText::new(text.clone()).with_highlights(hs)
        }
        None => StyledText::new(text.clone()),
    };
    if crate::mermaid::is_mermaid(c.lang.as_deref()) {
        match crate::mermaid::picture(&c.text) {
            crate::mermaid::Picture::Ready(d) => {
                let picture = img(d.render.clone()).w(px(d.w as f32)).h(px(d.h as f32)).max_w_full().max_h(px(560.)).object_fit(ObjectFit::Contain);
                let (png, w, h) = (d.png.clone(), d.w, d.h);
                return diagram_frame(
                    div()
                        .id(("diagram", id))
                        .w_full()
                        .flex()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(ui::tip("Open full size"))
                        .child(picture)
                        .on_click(move |_, w_, cx| {
                            if let Some(h_) = cx.try_global::<DiagramHandler>().cloned() {
                                (h_.0)(png.clone(), w, h, w_, cx);
                            }
                        })
                        .into_any_element(),
                );
            }
            crate::mermaid::Picture::Pending => return diagram_frame(div().py_6().text_xs().text_color(theme::dim()).child("Drawing diagram…").into_any_element()),
            crate::mermaid::Picture::Failed => {}
        }
    }
    let kind = preview_kind(c.lang.as_deref());
    let previewing = kind.is_some() && PREVIEWING.lock().is_ok_and(|g| g.contains(&id));
    let preview = kind.filter(|_| previewing).map(|html| preview_blocks(html, &c.text));
    let copy_text = c.text.clone();
    let copied = COPIED.lock().ok().and_then(|g| *g).is_some_and(|(i, t)| i == id && t.elapsed() < Duration::from_millis(1500));
    let lang = c.lang.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| "text".into());
    let run_info = (RUN_BUTTONS.load(Ordering::Relaxed) && ccx_term::Lang::from_fence(&lang).is_some() && !c.text.trim().is_empty()).then(|| lang.to_string());
    div()
        .w_full()
        .my_1()
        .rounded(ui::radius(8.))
        .overflow_hidden()
        .bg(theme::code_bg())
        .text_color(theme::code_text())
        .border_1()
        .border_color(theme::code_border())
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pl_3()
                .pr_1()
                .py_1()
                .bg(theme::panel())
                .border_b_1()
                .border_color(theme::code_border())
                .text_xs()
                .text_color(theme::dim())
                .child(div().font_family(ui::MONO).child(lang))
                .child(
                    div().flex().items_center().gap_1().children(kind.map(|_| {
                        div()
                            .id(("preview", id))
                            .flex()
                            .items_center()
                            .px_2()
                            .py(px(2.))
                            .rounded(ui::radius(6.))
                            .cursor_pointer()
                            .text_color(theme::accent())
                            .hover(|s| s.bg(theme::hover_bg()))
                            .active(|s| s.opacity(0.7))
                            .tooltip(ui::tip("Switch between the source and how it looks rendered"))
                            .child(ui::spaced_glyph(if previewing { "</> Source" } else { "◉ Preview" }, 14., theme::accent()))
                            .on_click(move |_, w, _| {
                                if let Ok(mut g) = PREVIEWING.lock() {
                                    match g.iter().position(|&i| i == id) {
                                        Some(p) => {
                                            g.remove(p);
                                        }
                                        None => g.push(id),
                                    }
                                }
                                w.refresh();
                            })
                    }))
                    .children(run_info.map(|info| {
                        let code = c.text.clone();
                        div()
                            .id(("run", id))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py(px(2.))
                            .rounded(ui::radius(6.))
                            .cursor_pointer()
                            .text_color(theme::accent())
                            .hover(|s| s.bg(theme::hover_bg()))
                            .active(|s| s.opacity(0.7))
                            .tooltip(ui::tip("Run in the terminal and send the agent the output"))
                            .child(ui::spaced_glyph("▶ Run", 14., theme::accent()))
                            .on_click(move |_, w, cx| {
                                if let Some(h) = cx.try_global::<RunHandler>().cloned() {
                                    (h.0)(&info, &code, w, cx);
                                }
                            })
                    }))
                .child(
                    div()
                        .id(("copy", id))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py(px(2.))
                        .rounded(ui::radius(6.))
                        .cursor_pointer()
                        .when(copied, |d| d.text_color(theme::ok()))
                        .hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
                        .active(|s| s.opacity(0.7))
                        .child(ui::spaced_glyph(if copied { "✓ Copied" } else { "⧉ Copy" }, 14., if copied { theme::ok() } else { theme::dim() }))
                        .on_click(move |_, w, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                            if let Ok(mut g) = COPIED.lock() {
                                *g = Some((id, Instant::now()));
                            }
                            w.refresh();
                            cx.spawn(async move |cx| {
                                cx.background_executor().timer(Duration::from_millis(1600)).await;
                                let _ = cx.update(|cx| cx.refresh_windows());
                            })
                            .detach();
                        }),
                ),
                ),
        )
        .child(match () {
            _ if preview.is_some() => {
                let blocks = preview.unwrap_or_default();
                div()
                    .w_full()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .font_family(ui::SANS)
                    .text_color(theme::text())
                    .children(blocks.iter().enumerate().map(|(i, b)| render_block(b, id * 64 + i + 1, p)))
                    .into_any_element()
            }
            _ => div().px_3().py_2().font_family(ui::MONO).text_size(ui::code_size()).child(select::text(p.next(), body, text).links(paths.to_vec())).into_any_element(),
        })
        .into_any_element()
}
