//! Milestone-1 feasibility prototype: 2,000-message virtualized markdown list
//! + a streaming message appended at ~60 Hz, using GPUI on Windows.
//! Run: ccx-proto.exe [seconds=20]   (prints FPS + render stats to stderr)
use gpui::*;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Clone)]
enum Block {
    Para { text: SharedString, hl: Vec<(Range<usize>, HighlightStyle)> },
    Code { text: SharedString },
    Heading { text: SharedString },
}

fn parse(md: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let (mut buf, mut hl) = (String::new(), Vec::<(Range<usize>, HighlightStyle)>::new());
    let (mut in_code, mut in_head, mut bold, mut code_span) = (false, false, None::<usize>, false);
    for ev in Parser::new(md) {
        match ev {
            Event::Start(Tag::CodeBlock(_)) => { in_code = true; buf.clear(); }
            Event::End(TagEnd::CodeBlock) => { out.push(Block::Code { text: std::mem::take(&mut buf).into() }); in_code = false; }
            Event::Start(Tag::Heading { .. }) => in_head = true,
            Event::End(TagEnd::Heading(_)) => { out.push(Block::Heading { text: std::mem::take(&mut buf).into() }); in_head = false; }
            Event::Start(Tag::Strong) => bold = Some(buf.len()),
            Event::End(TagEnd::Strong) => {
                if let Some(s) = bold.take() {
                    hl.push((s..buf.len(), HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() }));
                }
            }
            Event::Start(Tag::Item) => buf.push_str("• "),
            Event::Code(c) => {
                let s = buf.len(); buf.push_str(&c);
                hl.push((s..buf.len(), HighlightStyle { color: Some(rgb(0xe8a87c).into()), background_color: Some(rgb(0x2a2a2a).into()), ..Default::default() }));
            }
            Event::Text(t) => buf.push_str(&t),
            Event::SoftBreak | Event::HardBreak => buf.push(' '),
            Event::End(TagEnd::Paragraph) | Event::End(TagEnd::Item) if !in_code && !in_head => {
                if !buf.is_empty() { out.push(Block::Para { text: std::mem::take(&mut buf).into(), hl: std::mem::take(&mut hl) }); }
            }
            _ => { let _ = code_span; code_span = false; }
        }
    }
    if !buf.is_empty() { out.push(Block::Para { text: buf.into(), hl }); }
    out
}

fn sample_md(i: usize) -> String {
    format!(
        "## Reply {i}\n\nHere is **bold** text and `inline_code()` for message {i}. Lorem ipsum dolor sit amet, \
consectetur adipiscing elit, sed do eiusmod tempor incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam.\n\n\
- first item with `code`\n- second item with **emphasis**\n- third item\n\n\
```rust\nfn main() {{\n    let v: Vec<u32> = (0..{i}).collect();\n    println!(\"{{}}\", v.len());\n}}\n```\n\n\
Closing paragraph that wraps across a few lines so heights vary between messages, number {i}.\n"
    )
}

struct Msg { user: bool, md_len: usize, blocks: Vec<Block> }

struct Root {
    msgs: Vec<Msg>,
    state: ListState,
    stream_buf: Arc<Mutex<String>>,
    streaming_md: String,
    frames: Arc<AtomicU64>,
}

impl Root {
    fn render_block(b: &Block) -> AnyElement {
        match b {
            Block::Heading { text } => div().text_lg().font_weight(FontWeight::BOLD).child(text.clone()).into_any_element(),
            Block::Para { text, hl } => div().child(StyledText::new(text.clone()).with_highlights(hl.clone())).into_any_element(),
            Block::Code { text } => div().w_full().p_2().rounded_md().bg(rgb(0x111111)).font_family("Consolas").text_sm().child(text.clone()).into_any_element(),
        }
    }
}

impl Render for Root {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frames.fetch_add(1, Ordering::Relaxed);
        div().size_full().bg(rgb(0x1c1b1a)).text_color(rgb(0xe6e1d8)).text_sm()
            .child(list(self.state.clone(), cx.processor(|this: &mut Root, ix: usize, _w: &mut Window, _cx: &mut Context<Root>| {
                let m = &this.msgs[ix];
                div().w_full().px_6().py_2().flex().justify_center().child(
                    div().w(px(760.)).flex().flex_col().gap_2().p_3().rounded_lg()
                        .bg(if m.user { rgb(0x2b2926) } else { rgb(0x1c1b1a) })
                        .children(m.blocks.iter().map(Root::render_block)),
                ).into_any_element()
            })).size_full())
    }
}

fn main() {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    let t_start = Instant::now();
    Application::new().run(move |cx: &mut App| {
        let frames = Arc::new(AtomicU64::new(0));
        let stream_buf = Arc::new(Mutex::new(String::new()));
        let (f2, sb2) = (frames.clone(), stream_buf.clone());
        let win = cx.open_window(WindowOptions::default(), move |_w, cx| {
            let t0 = Instant::now();
            let msgs: Vec<Msg> = (0..2000).map(|i| { let md = sample_md(i); Msg { user: i % 2 == 0, md_len: md.len(), blocks: parse(&md) } }).collect();
            eprintln!("built+parsed 2000 msgs in {:?}", t0.elapsed());
            let n = msgs.len();
            cx.new(|_| Root { msgs, state: ListState::new(n, ListAlignment::Bottom, px(800.)), stream_buf: sb2, streaming_md: String::new(), frames: f2 })
        }).unwrap();
        eprintln!("window ready {:?} after process start", t_start.elapsed());

        // producer thread: ~400 tokens/s into a shared buffer (batched into UI once per frame)
        let sb = stream_buf.clone();
        std::thread::spawn(move || {
            let words = ["The ", "quick ", "**brown** ", "fox ", "`jumps()` ", "over ", "the ", "lazy ", "dog.\n\n"];
            let mut i = 0usize;
            loop { sb.lock().unwrap().push_str(words[i % words.len()]); i += 1; std::thread::sleep(Duration::from_millis(2)); }
        });

        let view = win.update(cx, |_, _, cx| cx.entity()).unwrap();
        // per-frame batched drain (16 ms)
        cx.spawn(async move |cx| {
            let start = Instant::now();
            let mut last = Instant::now(); let mut last_frames = 0u64;
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let _ = view.update(cx, |r, cx| {
                    let chunk = std::mem::take(&mut *r.stream_buf.lock().unwrap());
                    if !chunk.is_empty() {
                        r.streaming_md.push_str(&chunk);
                        let blocks = parse(&r.streaming_md);
                        let tail = r.msgs.len();
                        if r.msgs.last().map(|m| m.md_len == usize::MAX).unwrap_or(false) {
                            *r.msgs.last_mut().unwrap() = Msg { user: false, md_len: usize::MAX, blocks };
                            r.state.splice(tail - 1..tail, 1);
                        } else {
                            r.msgs.push(Msg { user: false, md_len: usize::MAX, blocks });
                            r.state.splice(tail..tail, 1);
                        }
                        cx.notify();
                    }
                });
                if last.elapsed() >= Duration::from_secs(2) {
                    let f = view.read_with(cx, |r, _| r.frames.load(Ordering::Relaxed)).unwrap_or(0);
                    eprintln!("[{:>4.1}s] render()/s = {:.1}", start.elapsed().as_secs_f32(), (f - last_frames) as f32 / last.elapsed().as_secs_f32());
                    last_frames = f; last = Instant::now();
                }
                if start.elapsed() > Duration::from_secs(secs) { cx.update(|cx| cx.quit()).ok(); break; }
            }
        }).detach();
        let _ = frames; cx.activate(true);
    });
}
