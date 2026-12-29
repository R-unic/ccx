//! Images that tools hand back to Claude (Read on a PNG, screenshots from MCP tools): thumbnails under the tool row,
//! as the official app shows them, and a lightbox on click: fitted to the window, zoomable and pannable.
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
    /// Where it came from: the file's full path, or a name for pasted images. `None` when unknown (MCP screenshots).
    pub label: Option<String>,
}

/// Image open in the lightbox.
pub(super) struct Lightbox {
    image: Arc<Image>,
    w: u32,
    h: u32,
    label: Option<String>,
    /// Shown size over actual size; `None` fits the window (and follows its size).
    scale: Option<f32>,
    /// Offset of the image's centre from the stage's centre (window px).
    pan: (f32, f32),
    drag: Option<Drag>,
}

/// A left press on the image: a pan once it moves, otherwise a click.
struct Drag {
    from: (f32, f32),
    pan: (f32, f32),
    moved: bool,
}

/// The area the image is shown in (window px).
#[derive(Clone, Copy)]
struct Stage {
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
}

/// Deepest zoom, over actual size.
const MAX_SCALE: f32 = 8.;
/// Space around the stage and below it for the caption (logical px before zoom).
const MARGIN: f32 = 32.;
const CAPTION: f32 = 40.;

fn stage(window: &Window) -> Stage {
    let v = window.viewport_size();
    let (vw, vh, m) = (f32::from(v.width), f32::from(v.height), MARGIN * ui::zoom());
    let (w, h) = ((vw - 2. * m).max(1.), (vh - 2. * m - CAPTION * ui::zoom()).max(1.));
    Stage { cx: vw / 2., cy: m + h / 2., w, h }
}

/// Scale that shows the whole `nat`-sized image; never upscales.
fn fit_scale(nat: (f32, f32), stage: Stage) -> f32 {
    (stage.w / nat.0).min(stage.h / nat.1).min(1.)
}

/// Keeps a `shown`-sized image covering the stage, centred on any axis where it is smaller.
fn clamp_pan(pan: (f32, f32), shown: (f32, f32), stage: Stage) -> (f32, f32) {
    let (x, y) = (((shown.0 - stage.w) / 2.).max(0.), ((shown.1 - stage.h) / 2.).max(0.));
    (pan.0.clamp(-x, x), pan.1.clamp(-y, y))
}

impl Lightbox {
    pub(super) fn new(image: Arc<Image>, w: u32, h: u32) -> Self {
        Lightbox { image, w, h, label: None, scale: None, pan: (0., 0.), drag: None }
    }

    pub(super) fn labelled(mut self, label: Option<String>) -> Self {
        self.label = label;
        self
    }

    pub(super) fn image(&self) -> Arc<Image> {
        self.image.clone()
    }

    /// Actual size in window px: one image pixel per logical pixel.
    fn natural(&self) -> (f32, f32) {
        (self.w as f32 * ui::zoom(), self.h as f32 * ui::zoom())
    }

    /// Current scale, shown size and pan, all valid for `stage`.
    fn layout(&self, stage: Stage) -> (f32, (f32, f32), (f32, f32)) {
        let nat = self.natural();
        let fit = fit_scale(nat, stage);
        let s = self.scale.map_or(fit, |s| s.clamp(fit, MAX_SCALE));
        let shown = (nat.0 * s, nat.1 * s);
        (s, shown, clamp_pan(self.pan, shown, stage))
    }

    /// Sets the scale, keeping the image point under `at` (window px) where it is.
    fn zoom_to(&mut self, scale: f32, at: (f32, f32), stage: Stage) {
        let (old, _, pan) = self.layout(stage);
        let fit = fit_scale(self.natural(), stage);
        let new = scale.clamp(fit, MAX_SCALE);
        let k = new / old;
        let (x, y) = (at.0 - stage.cx, at.1 - stage.cy);
        self.scale = (new > fit).then_some(new);
        self.pan = (x - (x - pan.0) * k, y - (y - pan.1) * k);
        self.pan = self.layout(stage).2;
    }

    fn pan_by(&mut self, dx: f32, dy: f32, stage: Stage) {
        let (_, shown, pan) = self.layout(stage);
        self.pan = clamp_pan((pan.0 + dx, pan.1 + dy), shown, stage);
    }

    /// A click on the image switches between fitted and actual size (twice that for images that already fit).
    fn toggle(&mut self, at: (f32, f32), stage: Stage) {
        let target = match self.scale {
            Some(_) => 0.,
            None if fit_scale(self.natural(), stage) < 1. => 1.,
            None => 2.,
        };
        self.zoom_to(target, at, stage);
    }
}

fn xy(p: Point<Pixels>) -> (f32, f32) {
    (f32::from(p.x), f32::from(p.y))
}

/// Transcript row of a user message -> the images attached to it.
pub(super) type UserImages = HashMap<usize, Rc<Vec<Shown>>>;

/// Tool id -> its images. Bounded: dropped wholesale past [`CACHE_CAP`] tool calls (rebuilt on demand).
#[derive(Default)]
pub(super) struct ImageCache(RefCell<HashMap<String, Rc<Vec<Shown>>>>);

const CACHE_CAP: usize = 48;
/// Thumbnail box limits (logical px before zoom).
const THUMB_H: f32 = 220.;
const THUMB_W: f32 = 420.;

impl ImageCache {
    pub(super) fn get(&self, tool_id: &str, images: &[ResultImage], label: Option<String>) -> Rc<Vec<Shown>> {
        if let Some(v) = self.0.borrow().get(tool_id) {
            return v.clone();
        }
        let v = Rc::new(images.iter().filter_map(|r| shown(r, label.clone())).collect::<Vec<_>>());
        let mut m = self.0.borrow_mut();
        if m.len() >= CACHE_CAP {
            m.clear();
        }
        m.insert(tool_id.to_owned(), v.clone());
        v
    }
}

/// Header-only size read (no full decode) plus the gpui image. `None` for formats gpui cannot draw or broken data.
fn shown(r: &ResultImage, label: Option<String>) -> Option<Shown> {
    let format = ImageFormat::from_mime_type(&r.media_type)?;
    let (w, h) = ::image::ImageReader::new(std::io::Cursor::new(&r.data[..])).with_guessed_format().ok()?.into_dimensions().ok()?;
    (w > 0 && h > 0).then(|| Shown { image: Arc::new(Image::from_bytes(format, r.data.to_vec())), w, h, label })
}

/// An image the user attached, ready to draw in their message. `label` is its path or pasted name.
pub(super) fn attached(mime: &str, bytes: Vec<u8>, label: Option<String>) -> Option<Shown> {
    shown(&ResultImage { media_type: mime.to_owned(), data: bytes.into() }, label)
}

/// The images attached to the user message at row `ix` of a saved session, drawn like those of one just sent.
pub(super) fn attach_saved(user_images: &mut UserImages, ix: usize, images: &[ResultImage]) {
    let thumbs: Vec<_> = images.iter().filter_map(|r| attached(&r.media_type, r.data.to_vec(), None)).collect();
    if !thumbs.is_empty() {
        user_images.insert(ix, Rc::new(thumbs));
    }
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

/// Puts `image` on the clipboard. GPUI writes only the registered "PNG"/"JFIF" formats on Windows, which many apps
/// cannot paste; arboard adds the standard bitmap too.
#[cfg(all(windows, not(test)))]
fn write_bitmap(image: &Image) -> Result<(), String> {
    let rgba = ::image::load_from_memory(image.bytes()).map_err(|e| e.to_string())?.into_rgba8();
    let (width, height) = (rgba.width() as usize, rgba.height() as usize);
    let data = arboard::ImageData { width, height, bytes: rgba.into_raw().into() };
    arboard::Clipboard::new().and_then(|mut c| c.set_image(data)).map_err(|e| e.to_string())
}

impl ChatView {
    /// Copies an image to the clipboard and says so in a toast.
    pub(super) fn copy_image(&mut self, image: Arc<Image>, cx: &mut Context<Self>) {
        // Decoding a large screenshot takes a while, so it happens on a worker.
        #[cfg(all(windows, not(test)))]
        {
            let write = cx.background_executor().spawn(async move { write_bitmap(&image) });
            cx.spawn(async move |this, cx| {
                let done = write.await;
                let _ = this.update(cx, |this, cx| this.copied_image(done, cx));
            })
            .detach();
        }
        // Tests use GPUI's in-memory clipboard, never the real one.
        #[cfg(not(all(windows, not(test))))]
        {
            cx.write_to_clipboard(ClipboardItem::new_image(&image));
            self.copied_image(Ok(()), cx);
        }
    }

    fn copied_image(&mut self, done: Result<(), String>, cx: &mut Context<Self>) {
        self.toast(match done {
            Ok(()) => Notice::Info("Image copied to the clipboard".into()),
            Err(e) => Notice::Error(format!("Could not copy the image: {e}")),
        });
        cx.notify();
    }

    /// A clickable thumbnail `size` big: a click opens it full size, its corner button or a right click copies it.
    pub(super) fn thumbnail(&self, id: String, s: &Shown, size: (f32, f32), cx: &mut Context<Self>) -> Stateful<Div> {
        let (image, w, h, label) = (s.image.clone(), s.w, s.h, s.label.clone());
        let tip = match &label {
            Some(l) => format!("{l}\nClick to open full size"),
            None => "Open full size".to_owned(),
        };
        let (copy, right_copy) = (image.clone(), image.clone());
        let group = SharedString::from(id.clone());
        div()
            .id(ElementId::Name(id.into()))
            .group(group.clone())
            .relative()
            .w(px(size.0))
            .h(px(size.1))
            .flex_none()
            .rounded(ui::radius(8.))
            .overflow_hidden()
            .border_1()
            .border_color(theme::border())
            .bg(theme::code_bg())
            .cursor_pointer()
            .hover(|st| st.border_color(theme::accent()))
            .active(|st| st.opacity(0.85))
            .tooltip(ui::tip_owned(tip))
            .child(img(s.image.clone()).size_full().object_fit(ObjectFit::Contain))
            .child(
                div().absolute().top_1().right_1().invisible().group_hover(group, |st| st.visible()).child(
                    ui::icon_button("copy-image", "⧉", false)
                        .size(px(22.))
                        .bg(theme::surface())
                        .tooltip(ui::tip("Copy image"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.copy_image(copy.clone(), cx);
                        })),
                ),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.copy_image(right_copy.clone(), cx);
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.lightbox = Some(Lightbox::new(image.clone(), w, h).labelled(label.clone()));
                cx.notify();
            }))
    }

    /// Thumbnails for the images of `tools`, in order; `None` when there are none. `key` keeps element ids unique.
    pub(super) fn image_strip<'a>(&self, key: usize, tools: impl IntoIterator<Item = &'a ToolItem>, indent: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        // A Read of an image names its file in the call's input; other sources (MCP screenshots) have none.
        let path = |t: &ToolItem| t.input.as_ref().and_then(|v| v.get("file_path")).and_then(|p| p.as_str()).map(str::to_owned);
        let all: Vec<Rc<Vec<Shown>>> = tools.into_iter().filter(|t| !t.images.is_empty()).map(|t| self.images.get(&t.id, &t.images, path(t))).collect();
        let mut strip = div().flex().flex_wrap().gap_2().pl(px(indent)).pt_1().pb_1();
        let mut n = 0usize;
        for set in &all {
            for s in set.iter() {
                strip = strip.child(self.thumbnail(format!("thumb-{key}-{n}"), s, thumb_size(s.w, s.h), cx));
                n += 1;
            }
        }
        (n > 0).then(|| strip.into_any_element())
    }

    /// One image over a dimmed window, fitted to it. Ctrl+scroll zooms, scroll or drag pans, a click on the image
    /// toggles actual size; a click outside it or Esc closes. Ctrl+C, a right click on it or the caption's button copies.
    pub(super) fn lightbox_view(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let lb = self.lightbox.as_ref()?;
        let st = stage(window);
        let (scale, (w, h), pan) = lb.layout(st);
        let scrim = if theme::mode() == theme::Mode::Dark { hsla(0., 0., 0., 0.78) } else { hsla(0., 0., 0., 0.6) };
        let picture = div()
            .id("lightbox-image")
            .absolute()
            .left(gpui::px((st.w - w) / 2. + pan.0))
            .top(gpui::px((st.h - h) / 2. + pan.1))
            .w(gpui::px(w))
            .h(gpui::px(h))
            .cursor_pointer()
            .child(img(lb.image.clone()).size_full().object_fit(ObjectFit::Contain))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(image) = this.lightbox.as_ref().map(|lb| lb.image.clone()) {
                    this.copy_image(image, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let st = stage(window);
                if let Some(lb) = this.lightbox.as_mut() {
                    lb.drag = Some(Drag { from: xy(e.position), pan: lb.layout(st).2, moved: false });
                }
            }));
        Some(
            div()
                .id("lightbox-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(scrim)
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.lightbox = None;
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                    let st = stage(window);
                    let Some(lb) = this.lightbox.as_mut() else { return };
                    if e.pressed_button != Some(MouseButton::Left) {
                        lb.drag = None;
                        return;
                    }
                    let Some(d) = lb.drag.as_mut() else { return };
                    let (x, y) = xy(e.position);
                    let (dx, dy) = (x - d.from.0, y - d.from.1);
                    d.moved |= dx.abs() + dy.abs() > 4.;
                    if d.moved {
                        let pan = (d.pan.0 + dx, d.pan.1 + dy);
                        let shown = lb.layout(st).1;
                        lb.pan = clamp_pan(pan, shown, st);
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, window, cx| {
                    let st = stage(window);
                    let Some(lb) = this.lightbox.as_mut() else { return };
                    if lb.drag.take().is_some_and(|d| !d.moved) {
                        lb.toggle(xy(e.position), st);
                        cx.notify();
                    }
                }))
                .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, window, cx| {
                    cx.stop_propagation();
                    let st = stage(window);
                    let Some(lb) = this.lightbox.as_mut() else { return };
                    let (mut dx, mut dy) = xy(e.delta.pixel_delta(gpui::px(40.)));
                    if e.modifiers.control {
                        let scale = lb.layout(st).0;
                        lb.zoom_to(scale * (dy / 360.).exp2(), xy(e.position), st);
                    } else {
                        if e.modifiers.shift && dx == 0. {
                            (dx, dy) = (dy, 0.);
                        }
                        lb.pan_by(dx, dy, st);
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .absolute()
                        .left(gpui::px(st.cx - st.w / 2.))
                        .top(gpui::px(st.cy - st.h / 2.))
                        .w(gpui::px(st.w))
                        .h(gpui::px(st.h))
                        .child(ui::enter(div().size_full().relative().overflow_hidden().child(picture), "lightbox-in", 200, 6.)),
                )
                .child(
                    div().absolute().left_0().right_0().bottom(px(MARGIN / 2.)).flex().justify_center().child(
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
                            .children(lb.label.clone().map(|l| div().max_w(gpui::px(st.w * 0.6)).truncate().child(l)))
                            .child(format!("{} × {}  ·  {:.0}%", lb.w, lb.h, scale * 100.))
                            .child(div().opacity(0.6).child("·  Ctrl+scroll to zoom  ·  scroll or drag to move  ·  Esc to close"))
                            // The wrapper keeps the press from reaching the scrim, which would close the lightbox.
                            .child(div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(
                                div()
                                    .id("lightbox-copy")
                                    .px_2()
                                    .rounded_full()
                                    .cursor_pointer()
                                    .bg(hsla(0., 0., 1., 0.14))
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.28)))
                                    .active(|s| s.opacity(0.7))
                                    .tooltip(ui::tip("Copy image (Ctrl+C)"))
                                    .child("Copy")
                                    .on_click(cx.listener({
                                        let image = lb.image.clone();
                                        move |this, _, _, cx| this.copy_image(image.clone(), cx)
                                    })),
                            )),
                    ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{fit_scale, thumb_size, Lightbox, Stage, MAX_SCALE};
    use core::prelude::v1::test;
    use gpui::{Image, ImageFormat};
    use std::sync::Arc;

    const STAGE: Stage = Stage { cx: 500., cy: 400., w: 800., h: 600. };

    fn lightbox(w: u32, h: u32) -> Lightbox {
        Lightbox::new(Arc::new(Image::from_bytes(ImageFormat::Png, Vec::new())), w, h)
    }

    #[test]
    fn large_images_start_fitted_and_small_ones_at_actual_size() {
        assert_eq!(lightbox(1600, 4800).layout(STAGE).1, (200., 600.));
        assert_eq!(fit_scale((100., 100.), STAGE), 1.);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_cursor_and_pan_stays_on_the_image() {
        let mut lb = lightbox(1600, 4800);
        // Click the top of the fitted image: actual size, scrolled to the top.
        lb.toggle((500., 100.), STAGE);
        assert_eq!(lb.layout(STAGE), (1., (1600., 4800.), (0., 2100.)));
        lb.pan_by(0., -10_000., STAGE);
        assert_eq!(lb.layout(STAGE).2, (0., -2100.));
        lb.zoom_to(100., (500., 400.), STAGE);
        assert_eq!(lb.layout(STAGE).0, MAX_SCALE);
        lb.zoom_to(0., (500., 400.), STAGE);
        assert_eq!((lb.scale, lb.layout(STAGE).2), (None, (0., 0.)));
    }

    #[test]
    fn thumbnails_fit_the_box_and_never_grow() {
        assert_eq!(thumb_size(100, 50), (100., 50.));
        assert_eq!(thumb_size(2000, 1000), (420., 210.));
        assert_eq!(thumb_size(500, 2200), (50., 220.));
    }
}
