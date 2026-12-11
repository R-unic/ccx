//! Files attached to the next message: picking, pasting, and the chips above the composer.

use super::*;

impl ChatView {
    /// Queue files for the next message (duplicates ignored).
    pub(super) fn add_attachments(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        for p in paths {
            let a = Attachment::Path(p);
            if !self.attachments.contains(&a) {
                self.attachments.push(a);
            }
        }
        cx.notify();
    }

    pub(super) fn pick_files(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |this, cx| this.add_attachments(paths, cx));
            }
        })
        .detach();
    }

    pub(super) fn attachment_chips(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.attachments.is_empty() {
            return None;
        }
        let chips = self.attachments.iter().enumerate().map(|(i, p)| {
            let (glyph, color) = if p.is_image() { ("◩", theme::link()) } else { ("▤", theme::accent()) };
            // A pasted image shows its picture (aspect kept, fits 64x48); everything else keeps the glyph tile.
            let lead = match p {
                Attachment::Pasted { thumb: Thumb(Some((image, w, h))), .. } => {
                    let s = (48. / *h as f32).min(64. / *w as f32).min(1.0);
                    div()
                        .flex_none()
                        .w(px((*w as f32 * s).max(1.)))
                        .h(px((*h as f32 * s).max(1.)))
                        .rounded(ui::radius(4.))
                        .overflow_hidden()
                        .bg(theme::code_bg())
                        .child(img(image.clone()).size_full().object_fit(ObjectFit::Contain))
                        .into_any_element()
                }
                _ => ui::glyph_tile(glyph, color, 18.).into_any_element(),
            };
            ui::enter(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .pl_1()
                    .pr(px(2.))
                    .py(px(2.))
                    .rounded(ui::radius(8.))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .text_xs()
                    .child(lead)
                    .child(div().max_w(px(220.)).truncate().child(ui::ellipsis(p.name())))
                    .child(
                        div()
                            .id(("rm-attach", i))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(18.))
                            .rounded(ui::radius(6.))
                            .cursor_pointer()
                            .text_color(theme::dim())
                            .hover(|s| s.bg(theme::danger().opacity(0.15)).text_color(theme::danger()))
                            .child("×")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.attachments.len() {
                                    this.attachments.remove(i);
                                }
                                cx.notify();
                            })),
                    ),
                ("attach-in", i),
                220,
                4.,
            )
        });
        Some(div().w_full().flex().flex_wrap().gap_1p5().children(chips))
    }
}
