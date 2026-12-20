//! Attachments for the next message. Images go to the CLI as base64 image blocks (verified against the real CLI by
//! `real_image_block_is_understood`); any other file is referenced by absolute path in the text so Claude reads it with
//! its own Read tool (no bytes through our pipe, and the normal permission rules still apply).

use std::path::{Path, PathBuf};

/// The API rejects images over 5 MB; stop earlier than a failed turn would.
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;

/// Largest image current models read at full detail: 2576 px on the long edge and 3.75 megapixels (Opus 4.7+ and
/// Sonnet 5+; older models were 1568 px). The API scales anything bigger down itself, so shrinking to exactly these
/// limits loses nothing and only saves upload bytes. A tighter cap would throw away detail (small text in screenshots)
/// that current models would otherwise read (see `docs/design/token-saving.md`, attachment hygiene).
pub const MAX_EDGE: u32 = 2576;
pub const MAX_PIXELS: u64 = 3_750_000;

/// Target size for `w`×`h` within [`MAX_EDGE`] and [`MAX_PIXELS`], keeping the aspect ratio; `None` when it fits.
fn fit_size(w: u32, h: u32) -> Option<(u32, u32)> {
    let edge = MAX_EDGE as f64 / w.max(h) as f64;
    let area = (MAX_PIXELS as f64 / (w as f64 * h as f64)).sqrt();
    let s = edge.min(area);
    (s < 1.0).then(|| (((w as f64 * s).floor() as u32).max(1), ((h as f64 * s).floor() as u32).max(1)))
}

/// Scale an image down to the model's full-detail limits ([`MAX_EDGE`], [`MAX_PIXELS`]). Returns `None` when it already
/// fits or cannot be decoded (the caller then sends the original bytes). PNG stays PNG, and so does any image with
/// transparency (JPEG has no alpha: transparent areas would turn black and hide dark content); the rest becomes JPEG 85.
pub fn downscale(mime: &'static str, bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    use image::{codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageFormat};
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = fit_size(img.width(), img.height())?;
    let small = img.resize_exact(w, h, FilterType::Lanczos3);
    let mut out = std::io::Cursor::new(Vec::new());
    if mime == "image/png" || small.color().has_alpha() {
        small.write_to(&mut out, ImageFormat::Png).ok()?;
        Some(("image/png", out.into_inner()))
    } else {
        let rgb = DynamicImage::ImageRgb8(small.to_rgb8());
        rgb.write_with_encoder(JpegEncoder::new_with_quality(&mut out, 85)).ok()?;
        Some(("image/jpeg", out.into_inner()))
    }
}

/// Downscale if needed, then enforce the API's byte cap. `Err` carries the reason for the notice.
fn fit(mime: &'static str, bytes: Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let (mime, bytes) = downscale(mime, &bytes).unwrap_or((mime, bytes));
    if bytes.len() as u64 <= MAX_IMAGE_BYTES {
        return Ok((mime.to_owned(), bytes));
    }
    // Too many bytes (a big lossless screenshot): keep every pixel but re-encode as JPEG 92 rather than refuse it.
    // Not for images with transparency (see `downscale`).
    match image::load_from_memory(&bytes) {
        Ok(img) if !img.color().has_alpha() => {
            let mut out = std::io::Cursor::new(Vec::new());
            let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
            match image::DynamicImage::ImageRgb8(img.to_rgb8()).write_with_encoder(enc) {
                Ok(()) if out.get_ref().len() as u64 <= MAX_IMAGE_BYTES => Ok(("image/jpeg".to_owned(), out.into_inner())),
                _ => Err("image is over 5 MB".into()),
            }
        }
        _ => Err("image is over 5 MB".into()),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Image(&'static str),
    File,
}

pub fn classify(path: &Path) -> Kind {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    match ext.as_str() {
        "png" => Kind::Image("image/png"),
        "jpg" | "jpeg" => Kind::Image("image/jpeg"),
        "gif" => Kind::Image("image/gif"),
        "webp" => Kind::Image("image/webp"),
        _ => Kind::File,
    }
}

pub fn display_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// One queued attachment: a file on disk, or an image pasted from the clipboard (kept in memory; never written to disk).
#[derive(Debug, Clone, PartialEq)]
pub enum Attachment {
    Path(PathBuf),
    Pasted { mime: &'static str, bytes: Vec<u8>, n: usize, thumb: Thumb },
}

/// A pasted image decoded once for drawing in the composer chip (building a `gpui::Image` hashes the bytes, so it must
/// not happen every frame). Ignored by equality: the bytes already decide it.
#[derive(Clone, Default)]
pub struct Thumb(pub Option<(std::sync::Arc<gpui::Image>, u32, u32)>);

impl std::fmt::Debug for Thumb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Thumb")
    }
}

impl PartialEq for Thumb {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Attachment {
    /// A pasted image with its preview decoded (`None` preview when the format cannot be drawn).
    pub fn pasted(mime: &'static str, bytes: Vec<u8>, n: usize, thumb: Option<(std::sync::Arc<gpui::Image>, u32, u32)>) -> Self {
        Attachment::Pasted { mime, bytes, n, thumb: Thumb(thumb) }
    }

    pub fn name(&self) -> String {
        match self {
            Attachment::Path(p) => display_name(p),
            Attachment::Pasted { mime, n, .. } => format!("pasted-image-{n}.{}", mime.trim_start_matches("image/")),
        }
    }

    pub fn is_image(&self) -> bool {
        match self {
            Attachment::Path(p) => matches!(classify(p), Kind::Image(_)),
            Attachment::Pasted { .. } => true,
        }
    }
}

/// What goes on the wire for one send: image blocks, and the text with file references appended.
#[derive(Debug, Default, PartialEq)]
pub struct Prepared {
    pub images: Vec<(String, String)>,
    /// The same images as sent (mime, bytes), for showing them in the transcript.
    pub previews: Vec<(String, Vec<u8>)>,
    /// One per preview: the file's full path, or the pasted image's name.
    pub preview_labels: Vec<String>,
    pub text: String,
    /// Attachments that could not be used, with the reason (shown as a notice).
    pub skipped: Vec<String>,
}

pub fn prepare(text: &str, items: &[Attachment]) -> Prepared {
    let mut p = Prepared { text: text.to_owned(), ..Default::default() };
    let mut files: Vec<String> = Vec::new();
    for item in items {
        let name = item.name();
        match item {
            Attachment::Pasted { mime, bytes, .. } => match fit(mime, bytes.clone()) {
                Ok((mt, b)) => {
                    p.images.push((mt.clone(), ccx_proto::base64_encode(&b)));
                    p.previews.push((mt, b));
                    p.preview_labels.push(name);
                }
                Err(e) => p.skipped.push(format!("{name}: {e}")),
            },
            Attachment::Path(path) => match classify(path) {
                Kind::Image(mt) => match std::fs::read(path).map_err(|e| e.to_string()).and_then(|b| fit(mt, b)) {
                    Ok((mt, b)) => {
                        p.images.push((mt.clone(), ccx_proto::base64_encode(&b)));
                        p.previews.push((mt, b));
                        p.preview_labels.push(path.display().to_string());
                    }
                    Err(e) => p.skipped.push(format!("{name}: {e}")),
                },
                Kind::File => {
                    if path.is_file() {
                        files.push(path.display().to_string());
                    } else {
                        p.skipped.push(format!("{name}: not a file"));
                    }
                }
            },
        }
    }
    if !files.is_empty() {
        p.text.push_str("\n\nAttached files (read them as needed):\n");
        for f in files {
            p.text.push_str(&format!("- {f}\n"));
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn classifies_by_extension_case_insensitively() {
        assert_eq!(classify(Path::new("a.PNG")), Kind::Image("image/png"));
        assert_eq!(classify(Path::new("a.jpeg")), Kind::Image("image/jpeg"));
        assert_eq!(classify(Path::new("notes.md")), Kind::File);
        assert_eq!(classify(Path::new("noext")), Kind::File);
    }

    #[test]
    fn large_images_are_scaled_to_the_max_edge_and_small_ones_untouched() {
        let png = |w: u32, h: u32| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        assert!(downscale("image/png", &png(800, 600)).is_none());
        // Within both limits (2576 edge, 3.75 MP): sent untouched, full detail.
        assert!(downscale("image/png", &png(2560, 1440)).is_none());
        // Long edge over 2576.
        let (mime, bytes) = downscale("image/png", &png(5152, 1000)).unwrap();
        let back = image::load_from_memory(&bytes).unwrap();
        assert_eq!((mime, back.width(), back.height()), ("image/png", 2576, 500));
        // Edges fit but the area is over 3.75 MP (2400x2400 = 5.76 MP).
        let (_, bytes) = downscale("image/png", &png(2400, 2400)).unwrap();
        let back = image::load_from_memory(&bytes).unwrap();
        assert!(back.width() == back.height() && (back.width() as u64).pow(2) <= MAX_PIXELS && back.width() >= 1930);
        let (mime, _) = downscale("image/webp", &png(3000, 3000)).unwrap();
        assert_eq!(mime, "image/jpeg");
        assert!(downscale("image/png", b"not an image").is_none());
    }

    #[test]
    fn transparent_images_are_not_flattened_to_jpeg() {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(3000, 300).write_to(&mut out, image::ImageFormat::Png).unwrap();
        // Labelled WebP (as a pasted image might be), but it has alpha: must stay lossless with its alpha channel.
        let (mime, bytes) = downscale("image/webp", &out.into_inner()).unwrap();
        assert_eq!(mime, "image/png");
        assert!(image::load_from_memory(&bytes).unwrap().color().has_alpha());
    }

    #[test]
    fn images_become_blocks_and_files_become_paths() {
        let dir = std::env::temp_dir().join(format!("ccx-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (img, doc) = (dir.join("a.png"), dir.join("b.txt"));
        std::fs::write(&img, b"foo").unwrap();
        std::fs::write(&doc, b"hi").unwrap();
        let p = prepare("look", &[Attachment::Path(img), Attachment::Path(doc.clone()), Attachment::Path(dir.join("missing.png")), Attachment::pasted("image/png", b"bar".to_vec(), 1, None)]);
        assert_eq!(p.images, vec![("image/png".to_owned(), "Zm9v".to_owned()), ("image/png".to_owned(), "YmFy".to_owned())]);
        assert_eq!(Attachment::pasted("image/jpeg", vec![], 2, None).name(), "pasted-image-2.jpeg");
        assert!(p.text.starts_with("look\n\nAttached files"));
        assert!(p.text.contains(&format!("- {}", doc.display())));
        assert_eq!(p.skipped.len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }
}
