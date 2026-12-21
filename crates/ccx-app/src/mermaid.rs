//! Mermaid fences -> pictures: the diagram source is laid out to SVG in pure Rust, coloured from the ccx theme, and rasterized on a worker thread so opening a session never waits on it.

use crate::theme;
use gpui::{App, Image, ImageFormat, RenderImage};
use mermaid_rs_renderer::{RenderOptions, Theme as MermaidTheme};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

/// What the picture for a diagram source is right now.
#[derive(Clone)]
pub enum Picture {
    /// Still being drawn on the worker thread; the window refreshes when it lands.
    Pending,
    /// Not valid Mermaid (empty, or still streaming in): shown as code instead.
    Failed,
    Ready(Diagram),
}

/// A drawn diagram: pixels for the transcript, and a PNG of the same pixels for the full-size view and Copy.
#[derive(Clone)]
pub struct Diagram {
    pub render: Arc<RenderImage>,
    pub png: Arc<Image>,
    /// Size in logical px (the pixels are `SHARPEN` times as many).
    pub w: u32,
    pub h: u32,
}

type Key = (u64, String);

static CACHE: Mutex<Option<HashMap<Key, Picture>>> = Mutex::new(None);
const CACHE_MAX: usize = 64;
/// Rasterize at this multiple of the SVG's size so the picture stays sharp when it is scaled to fit.
const SHARPEN: f32 = 2.0;
/// Skip the sharpening past this many pixels (4 bytes each) so a huge diagram doesn't eat memory.
const MAX_PIXELS: f32 = 12_000_000.0;

/// Rasterizes an SVG image with GPUI's own renderer (its type is private, so it is held behind this closure).
type Rasterize = Box<dyn Fn(Image) -> Option<Arc<RenderImage>> + Send + Sync>;

struct Worker {
    jobs: Sender<(Key, Theme)>,
}

static WORKER: OnceLock<Worker> = OnceLock::new();
type Theme = theme::Theme;

/// Start the worker thread and the foreground task that refreshes windows when a picture lands. Call once at start-up.
pub fn init(cx: &mut App) {
    let (wake, woken) = async_channel::unbounded::<()>();
    let (jobs, queue) = channel::<(Key, Theme)>();
    let renderer = cx.svg_renderer();
    let rasterize: Rasterize = Box::new(move |img| img.to_image_data(renderer.clone()).ok());
    if WORKER.set(Worker { jobs }).is_err() {
        return;
    }
    std::thread::Builder::new()
        .name("mermaid".into())
        .stack_size(16 << 20)
        .spawn(move || {
            while let Ok((key, th)) = queue.recv() {
                let pic = draw(&key.1, &th, &rasterize).map(Picture::Ready).unwrap_or(Picture::Failed);
                store(key, pic);
                let _ = wake.try_send(());
            }
        })
        .ok();
    cx.spawn(async move |cx| {
        while woken.recv().await.is_ok() {
            // Several pictures often land together: one refresh covers them.
            while woken.try_recv().is_ok() {}
            if cx.update(|cx| cx.refresh_windows()).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// True for fence languages that hold a Mermaid diagram.
pub fn is_mermaid(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| l.trim().eq_ignore_ascii_case("mermaid"))
}

fn store(key: Key, pic: Picture) {
    if let Ok(mut g) = CACHE.lock() {
        let m = g.get_or_insert_with(HashMap::new);
        if m.len() >= CACHE_MAX && !m.contains_key(&key) {
            m.retain(|_, p| matches!(p, Picture::Pending));
        }
        m.insert(key, pic);
    }
}

/// The picture for `src` in the current ccx theme. A miss queues the drawing and answers `Pending`.
pub fn picture(src: &str) -> Picture {
    if src.trim().is_empty() {
        return Picture::Failed;
    }
    let th = theme::current();
    let key = (signature(&th), src.to_string());
    if let Some(hit) = CACHE.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&key).cloned())) {
        return hit;
    }
    let Some(w) = WORKER.get() else { return Picture::Failed };
    store(key.clone(), Picture::Pending);
    if w.jobs.send((key.clone(), th)).is_err() {
        store(key, Picture::Failed);
        return Picture::Failed;
    }
    Picture::Pending
}

/// A cheap identity for the colours a diagram uses, so a theme or mode change redraws.
fn signature(t: &Theme) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut mix = |v: u32| {
        h ^= v as u64;
        h = h.wrapping_mul(0x100000001b3);
    };
    for v in [t.bg, t.panel, t.surface, t.border, t.text, t.dim, t.accent, t.accent_2, t.accent_bg, t.code_bg, t.link, t.ok, t.warn, t.danger] {
        mix(v);
    }
    h
}

fn draw(src: &str, th: &Theme, rasterize: &Rasterize) -> Option<Diagram> {
    let (svg, ratio) = sharpen(render_svg(src, th)?);
    // GPUI's SVG path hands back RGBA bytes in a buffer it reads as BGRA, which swaps red and blue: read them as the RGBA they are.
    let raster = rasterize(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))?;
    let size = raster.size(0);
    let (pw, ph) = (size.width.0 as u32, size.height.0 as u32);
    let rgba = ::image::RgbaImage::from_raw(pw, ph, raster.as_bytes(0)?.to_vec())?;
    let mut png = Vec::new();
    rgba.write_to(&mut std::io::Cursor::new(&mut png), ::image::ImageFormat::Png).ok()?;
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let frame = ::image::Frame::new(::image::RgbaImage::from_raw(pw, ph, bgra)?);
    let (w, h) = (((pw as f32 / ratio).round() as u32).max(1), ((ph as f32 / ratio).round() as u32).max(1));
    Some(Diagram { render: Arc::new(RenderImage::new(vec![frame])), png: Arc::new(Image::from_bytes(ImageFormat::Png, png)), w, h })
}

fn hex(v: u32) -> String {
    format!("#{:06x}", v & 0xffffff)
}

/// `a` mixed toward `b` by `t` (0..=1), per channel.
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xff) as f32, ((b >> s) & 0xff) as f32);
        ((x + (y - x) * t).round() as u32) & 0xff
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Mermaid's colour slots filled from the ccx theme: nodes are raised surfaces edged in the accent, lines and labels follow the text colours.
pub fn mermaid_theme(t: &Theme) -> MermaidTheme {
    let mut m = MermaidTheme::modern();
    let node = mix(t.code_bg, t.text, 0.08);
    let edge = mix(t.dim, t.text, 0.25);
    m.font_family = format!("\"{}\", \"Segoe UI\", \"DejaVu Sans\", \"Liberation Sans\", sans-serif", crate::ui::SANS);
    // Opaque, so the copied PNG and the full-size view read the same on any backdrop.
    m.background = hex(t.code_bg);
    m.primary_color = hex(node);
    m.primary_text_color = hex(t.text);
    m.primary_border_color = hex(mix(t.accent, t.code_bg, 0.15));
    m.line_color = hex(edge);
    m.secondary_color = hex(mix(t.code_bg, t.accent, 0.18));
    m.tertiary_color = hex(t.panel);
    m.edge_label_background = hex(t.code_bg);
    m.cluster_background = hex(mix(t.code_bg, t.text, 0.04));
    m.cluster_border = hex(t.border);
    m.text_color = hex(t.text);
    m.sequence_actor_fill = hex(node);
    m.sequence_actor_border = hex(mix(t.accent, t.code_bg, 0.15));
    m.sequence_actor_line = hex(t.dim);
    m.sequence_note_fill = hex(mix(t.code_bg, t.warn, 0.22));
    m.sequence_note_border = hex(t.warn);
    m.sequence_activation_fill = hex(t.panel);
    m.sequence_activation_border = hex(t.dim);
    m.pie_title_text_color = hex(t.text);
    m.pie_section_text_color = hex(t.text);
    m.pie_legend_text_color = hex(t.text);
    m.pie_stroke_color = hex(t.code_bg);
    m.pie_outer_stroke_color = hex(t.border);
    m.pie_stroke_width = 1.5;
    m.pie_outer_stroke_width = 1.0;
    m.pie_opacity = 0.9;
    let hues = [t.accent, t.accent_2, t.ok, t.warn, t.danger, t.link];
    for (i, slot) in m.pie_colors.iter_mut().enumerate() {
        // Past the six theme hues, repeat them lightened/darkened so neighbouring slices still differ.
        let base = hues[i % hues.len()];
        *slot = hex(if i < hues.len() { base } else { mix(base, t.code_bg, 0.45) });
    }
    for (i, slot) in m.git_colors.iter_mut().enumerate() {
        *slot = hex(hues[i % hues.len()]);
    }
    for slot in m.git_branch_label_colors.iter_mut() {
        *slot = hex(t.code_bg);
    }
    m.git_commit_label_color = hex(t.text);
    m.git_commit_label_background = hex(t.panel);
    m.git_tag_label_color = hex(t.text);
    m.git_tag_label_background = hex(t.panel);
    m.git_tag_label_border = hex(t.border);
    m
}

/// SVG text for the diagram, or `None` on a parse error or a renderer panic (bad input must never take the window down).
pub fn render_svg(src: &str, t: &Theme) -> Option<String> {
    let src = src.to_string();
    let opts = RenderOptions { theme: mermaid_theme(t), ..RenderOptions::modern() };
    std::panic::catch_unwind(move || mermaid_rs_renderer::render_strict(&src, opts).ok()).ok().flatten()
}

/// Multiply the root element's `width`/`height` by `SHARPEN` (the viewBox keeps the drawing the same), unless that would be huge.
/// Answers the SVG and how many pixels it now has per logical px.
fn sharpen(svg: String) -> (String, f32) {
    let Some(end) = svg.find('>') else { return (svg, 1.0) };
    let head = &svg[..end];
    let (Some(w), Some(h)) = (attr(head, "width"), attr(head, "height")) else { return (svg, 1.0) };
    if w * h * SHARPEN * SHARPEN > MAX_PIXELS {
        return (svg, 1.0);
    }
    let mut out = String::with_capacity(svg.len() + 16);
    let mut head = head.to_string();
    for (name, v) in [("width", w), ("height", h)] {
        head = head.replacen(&format!(" {name}=\"{}\"", num(v)), &format!(" {name}=\"{}\"", num(v * SHARPEN)), 1);
    }
    out.push_str(&head);
    out.push_str(&svg[end..]);
    (out, SHARPEN)
}

fn num(v: f32) -> String {
    if v.fract() == 0.0 { format!("{}", v as i64) } else { format!("{v}") }
}

/// A plain-number attribute (`width="123.5"`) on the root tag; units or percentages answer `None`.
fn attr(head: &str, name: &str) -> Option<f32> {
    let pat = format!(" {name}=\"");
    let rest = &head[head.find(&pat)? + pat.len()..];
    let v = &rest[..rest.find('"')?];
    let n: f32 = v.parse().ok()?;
    (num(n) == v && n > 0.0).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOW: &str = "flowchart TD\n  A[Start] --> B{Ok?}\n  B -->|yes| C[Done]\n  B -->|no| A\n";

    #[test]
    fn detects_the_fence() {
        assert!(is_mermaid(Some("mermaid")));
        assert!(is_mermaid(Some("Mermaid ")));
        assert!(!is_mermaid(Some("rust")));
        assert!(!is_mermaid(None));
    }

    #[test]
    fn flowchart_renders_to_svg() {
        let svg = render_svg(FLOW, &theme::current()).expect("svg");
        assert!(svg.contains("<svg"), "{svg}");
    }

    #[test]
    fn svg_uses_the_ccx_colours() {
        let t = theme::current();
        let svg = render_svg(FLOW, &t).expect("svg").to_lowercase();
        assert!(svg.contains(&hex(t.text)), "theme text colour missing: {}", &svg[..svg.len().min(600)]);
        assert!(!svg.contains("#f8fafc"), "modern default leaked");
    }

    #[test]
    fn sharpen_doubles_the_root_size() {
        let svg = "<svg xmlns=\"x\" width=\"100\" height=\"40.5\" viewBox=\"0 0 100 40.5\"><g/></svg>".to_string();
        let (s, ratio) = sharpen(svg);
        assert_eq!(ratio, SHARPEN);
        assert!(s.contains("width=\"200\" height=\"81\""), "{s}");
        assert!(s.contains("viewBox=\"0 0 100 40.5\""));
    }

    #[test]
    fn junk_and_empty_fall_back_to_code() {
        assert!(matches!(picture(""), Picture::Failed));
        assert!(render_svg("this is not a diagram at all", &theme::current()).is_none());
    }

    #[test]
    fn mixing_colours_blends_channels() {
        assert_eq!(mix(0x000000, 0xffffff, 0.5), 0x808080);
        assert_eq!(mix(0x102030, 0x102030, 0.7), 0x102030);
    }
}
