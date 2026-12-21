//! Mermaid fences -> pictures: the diagram source is laid out to SVG in pure Rust and rasterized by GPUI, cached by source.

use gpui::{Image, ImageFormat};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Rendered diagrams by source text; `None` marks source that does not parse (shown as code instead).
static CACHE: Mutex<Option<HashMap<String, Option<Arc<Image>>>>> = Mutex::new(None);
const CACHE_MAX: usize = 64;

/// True for fence languages that hold a Mermaid diagram.
pub fn is_mermaid(lang: Option<&str>) -> bool {
    lang.is_some_and(|l| l.trim().eq_ignore_ascii_case("mermaid"))
}

/// The picture for `src`, or `None` when it is empty or not valid Mermaid (e.g. still streaming in).
pub fn picture(src: &str) -> Option<Arc<Image>> {
    if src.trim().is_empty() {
        return None;
    }
    if let Some(hit) = CACHE.lock().ok().and_then(|g| g.as_ref().and_then(|m| m.get(src).cloned())) {
        return hit;
    }
    let img = render_svg(src).map(|svg| Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes())));
    if let Ok(mut g) = CACHE.lock() {
        let m = g.get_or_insert_with(HashMap::new);
        if m.len() >= CACHE_MAX {
            m.clear();
        }
        m.insert(src.to_string(), img.clone());
    }
    img
}

/// SVG text for the diagram, or `None` on a parse error or a renderer panic (bad input must never take the window down).
pub fn render_svg(src: &str) -> Option<String> {
    let src = src.to_string();
    std::panic::catch_unwind(move || mermaid_rs_renderer::render_strict(&src, mermaid_rs_renderer::RenderOptions::modern()).ok()).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_the_fence() {
        assert!(is_mermaid(Some("mermaid")));
        assert!(is_mermaid(Some("Mermaid ")));
        assert!(!is_mermaid(Some("rust")));
        assert!(!is_mermaid(None));
    }

    #[test]
    fn flowchart_renders_to_svg() {
        let svg = render_svg("flowchart TD\n  A[Start] --> B{Ok?}\n  B -->|yes| C[Done]\n  B -->|no| A\n").expect("svg");
        assert!(svg.contains("<svg"), "{svg}");
    }

    #[test]
    fn junk_and_empty_fall_back_to_code() {
        assert!(picture("").is_none());
        assert!(render_svg("this is not a diagram at all").is_none());
    }
}
