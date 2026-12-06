//! Images that tools hand back to Claude (Read on a PNG, screenshots from MCP tools): thumbnails under the tool row,
//! as the official app shows them, and a full-size lightbox on click.
//!
//! The parser keeps the decoded bytes on the tool result (`ccx_proto::ResultImage`, shared, capped per result). Here
//! they become `gpui::Image`s once per tool call and are cached: building one hashes the bytes, so it must not happen
//! every frame. Thumbnails get a fixed size from the image header, so a row's height never changes while it decodes.

use super::*;
use ccx_proto::ResultImage;
use std::cell::RefCell;

/// One tool-result image, ready to draw.
pub(super) struct Shown {
    pub image: Arc<Image>,
    pub w: u32,
    pub h: u32,
}

/// Image open in the lightbox.
pub(super) struct Lightbox {
    pub image: Arc<Image>,
    pub w: u32,
    pub h: u32,
}

/// Tool id -> its images. Bounded: dropped wholesale past [`CACHE_CAP`] tool calls (rebuilt on demand).
#[derive(Default)]
pub(super) struct ImageCache(RefCell<HashMap<String, Rc<Vec<Shown>>>>);

const CACHE_CAP: usize = 48;
/// Thumbnail box limits (logical px before zoom).
const THUMB_H: f32 = 220.;
const THUMB_W: f32 = 420.;

impl ImageCache {
    pub(super) fn get(&self, tool_id: &str, images: &[ResultImage]) -> Rc<Vec<Shown>> {
        if let Some(v) = self.0.borrow().get(tool_id) {
            return v.clone();
        }
        let v = Rc::new(images.iter().filter_map(shown).collect::<Vec<_>>());
        let mut m = self.0.borrow_mut();
        if m.len() >= CACHE_CAP {
            m.clear();
        }
        m.insert(tool_id.to_owned(), v.clone());
        v
    }
}

/// Header-only size read (no full decode) plus the gpui image. `None` for formats gpui cannot draw or broken data.
fn shown(r: &ResultImage) -> Option<Shown> {
    let format = ImageFormat::from_mime_type(&r.media_type)?;
    let (w, h) = ::image::ImageReader::new(std::io::Cursor::new(&r.data[..])).with_guessed_format().ok()?.into_dimensions().ok()?;
    (w > 0 && h > 0).then(|| Shown { image: Arc::new(Image::from_bytes(format, r.data.to_vec())), w, h })
}

/// An image the user attached, ready to draw in their message.
pub(super) fn attached(mime: &str, bytes: Vec<u8>) -> Option<Shown> {
    shown(&ResultImage { media_type: mime.to_owned(), data: bytes.into() })
}

/// Thumbnail size for a `w`×`h` image: never upscaled, fits [`THUMB_W`]×[`THUMB_H`], aspect kept.
pub(super) fn thumb_size(w: u32, h: u32) -> (f32, f32) {
    let s = (THUMB_H / h as f32).min(THUMB_W / w as f32).min(1.0);
    ((w as f32 * s).max(1.0), (h as f32 * s).max(1.0))
}

/// Smaller box for images the user sent, which sit under their message.
const USER_THUMB_H: f32 = 90.;
const USER_THUMB_W: f32 = 160.;

/// Thumbnail size for an image the user sent: never upscaled, fits [`USER_THUMB_W`]×[`USER_THUMB_H`], aspect kept.
pub(super) fn user_thumb_size(w: u32, h: u32) -> (f32, f32) {
    let s = (USER_THUMB_H / h as f32).min(USER_THUMB_W / w as f32).min(1.0);
    ((w as f32 * s).max(1.0), (h as f32 * s).max(1.0))
}

impl ChatView {
    /// Thumbnails for the images of `tools`, in order; `None` when there are none. `key` keeps element ids unique.
    pub(super) fn image_strip<'a>(&self, key: usize, tools: impl IntoIterator<Item = &'a ToolItem>, indent: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        let all: Vec<Rc<Vec<Shown>>> = tools.into_iter().filter(|t| !t.images.is_empty()).map(|t| self.images.get(&t.id, &t.images)).collect();
        let mut strip = div().flex().flex_wrap().gap_2().pl(px(indent)).pt_1().pb_1();
        let mut n = 0usize;
        for set in &all {
            for s in set.iter() {
                let (tw, th) = thumb_size(s.w, s.h);
                let (image, w, h) = (s.image.clone(), s.w, s.h);
                strip = strip.child(
                    div()
                        .id(ElementId::Name(format!("thumb-{key}-{n}").into()))
                        .relative()
                        .w(px(tw))
                        .h(px(th))
                        .flex_none()
                        .rounded(ui::radius(8.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::code_bg())
                        .cursor_pointer()
                        .hover(|st| st.border_color(theme::accent()))
                        .active(|st| st.opacity(0.85))
                        .tooltip(ui::tip("Open full size"))
                        .child(img(s.image.clone()).size_full().object_fit(ObjectFit::Contain))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.lightbox = Some(Lightbox { image: image.clone(), w, h });
                            cx.notify();
                        })),
                );
                n += 1;
            }
        }
        (n > 0).then(|| strip.into_any_element())
    }

    /// Full-size view of one image over a dimmed window. A click anywhere or Esc closes it.
    pub(super) fn lightbox_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let lb = self.lightbox.as_ref()?;
        let scrim = if theme::mode() == theme::Mode::Dark { hsla(0., 0., 0., 0.78) } else { hsla(0., 0., 0., 0.6) };
        Some(
            div()
                .id("lightbox-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .p_10()
                .bg(scrim)
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.lightbox = None;
                    cx.notify();
                }))
                .child(ui::enter(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .max_w(px(lb.w as f32))
                        .max_h(px(lb.h as f32))
                        .child(img(lb.image.clone()).size_full().object_fit(ObjectFit::Contain)),
                    "lightbox-in",
                    200,
                    6.,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .bg(hsla(0., 0., 0., 0.55))
                        .text_xs()
                        .text_color(hsla(0., 0., 1., 0.85))
                        .child(format!("{} × {}", lb.w, lb.h))
                        .child(div().opacity(0.6).child("·  click or Esc to close")),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::thumb_size;
    use core::prelude::v1::test;

    #[test]
    fn thumbnails_fit_the_box_and_never_grow() {
        assert_eq!(thumb_size(100, 50), (100., 50.));
        assert_eq!(thumb_size(2000, 1000), (420., 210.));
        assert_eq!(thumb_size(500, 2200), (50., 220.));
    }
}
