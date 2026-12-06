//! The composer's custom GPUI element: shapes and wraps the text, paints selection, cursor, IME marking and the
//! scrollbar, and keeps the shaped [`Layout`] for hit-testing.

use super::*;

/// Shaped text from the last paint, used for hit-testing and cursor motion.
pub(super) struct Layout {
    pub(super) lines: Vec<WrappedLine>,
    pub(super) starts: Vec<usize>,
    pub(super) bounds: Bounds<Pixels>,
    pub(super) line_height: Pixels,
}

impl Layout {
    pub(super) fn pos_for_index(&self, ix: usize) -> Point<Pixels> {
        let mut y = px(0.);
        for (line, &start) in self.lines.iter().zip(&self.starts) {
            let len = line.len();
            if ix >= start && ix <= start + len {
                let p = if len == 0 { None } else { line.position_for_index(ix - start, self.line_height) };
                return p.unwrap_or_else(|| point(px(0.), px(0.))) + point(px(0.), y);
            }
            y += line.size(self.line_height).height;
        }
        point(px(0.), y)
    }

    pub(super) fn index_for_pos(&self, p: Point<Pixels>, total_len: usize) -> usize {
        let mut y = px(0.);
        for (line, &start) in self.lines.iter().zip(&self.starts) {
            let h = line.size(self.line_height).height;
            if p.y < y + h {
                let local = point(p.x.max(px(0.)), (p.y - y).max(px(0.)));
                let i = match line.closest_index_for_position(local, self.line_height) {
                    Ok(i) | Err(i) => i,
                };
                return start + i.min(line.len());
            }
            y += h;
        }
        total_len
    }

    pub(super) fn content_height(&self) -> Pixels {
        self.lines.iter().fold(px(0.), |a, l| a + l.size(self.line_height).height)
    }
}

pub(super) struct ComposerElement {
    pub(super) input: Entity<Composer>,
}

pub(super) struct Prepaint {
    lines: Vec<WrappedLine>,
    starts: Vec<usize>,
    placeholder: bool,
    /// Scrollbar strip, only when the text is taller than the box.
    scrollbar: Option<(Bounds<Pixels>, Hitbox)>,
}

impl IntoElement for ComposerElement {
    type Element = Self;
    fn into_element(self) -> Self::Element {
        self
    }
}

fn shape(window: &mut Window, text: SharedString, color: Hsla, marked: Option<Range<usize>>, width: Pixels) -> (Vec<WrappedLine>, Vec<usize>) {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let base = TextRun { len: text.len(), font: style.font(), color, background_color: None, underline: None, strikethrough: None };
    let runs: Vec<TextRun> = match marked {
        Some(m) if m.end <= text.len() && !m.is_empty() => [
            TextRun { len: m.start, ..base.clone() },
            TextRun { len: m.end - m.start, underline: Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false }), ..base.clone() },
            TextRun { len: text.len() - m.end, ..base.clone() },
        ]
        .into_iter()
        .filter(|r| r.len > 0)
        .collect(),
        _ => vec![base],
    };
    let lines: Vec<WrappedLine> = window
        .text_system()
        .shape_text(text, font_size, &runs, Some(width), None)
        .map(|l| l.into_iter().collect())
        .unwrap_or_default();
    let mut starts = Vec::with_capacity(lines.len());
    let mut at = 0;
    for l in &lines {
        starts.push(at);
        at += l.len() + 1;
    }
    (lines, starts)
}

impl Element for ComposerElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let (content, placeholder) = {
            let c = self.input.read(cx);
            (SharedString::from(c.content.clone()), c.placeholder.clone())
        };
        let lh = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let id = window.request_measured_layout(style, move |known, avail, window, _| {
            let w = known.width.unwrap_or(match avail.width {
                AvailableSpace::Definite(w) => w,
                _ => px(600.),
            });
            let text = if content.is_empty() { placeholder.clone() } else { content.clone() };
            let (lines, _) = shape(window, text, hsla(0., 0., 1., 1.), None, (w - px(GUTTER)).max(px(20.)));
            let h = lines.iter().fold(px(0.), |a, l| a + l.size(lh).height).max(lh).min(lh * MAX_VISIBLE_LINES);
            size(w, h)
        });
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Prepaint {
        let c = self.input.read(cx);
        let (text, color, placeholder) = if c.content.is_empty() {
            (c.placeholder.clone(), theme::placeholder(), true)
        } else {
            (SharedString::from(c.content.clone()), theme::composer_text(), false)
        };
        let (lines, starts) = shape(window, text, color, c.marked.clone(), (bounds.size.width - px(GUTTER)).max(px(20.)));
        let lh = window.line_height();
        let total = lines.iter().fold(px(0.), |a, l| a + l.size(lh).height);
        let scrollbar = (!placeholder && total > bounds.size.height + px(0.5)).then(|| {
            let strip = Bounds::new(point(bounds.right() - px(ui::SCROLLBAR_W), bounds.top()), size(px(ui::SCROLLBAR_W), bounds.size.height));
            (strip, window.insert_hitbox(strip, HitboxBehavior::BlockMouseExceptScroll))
        });
        Prepaint { lines, starts, placeholder, scrollbar }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), pre: &mut Prepaint, window: &mut Window, cx: &mut App) {
        let focus = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        let lh = window.line_height();
        let layout = Layout { lines: std::mem::take(&mut pre.lines), starts: std::mem::take(&mut pre.starts), bounds, line_height: lh };

        // keep the cursor in view
        let (content_len, sel, cursor, mut scroll, follow) = {
            let c = self.input.read(cx);
            (c.content.len(), c.sel.clone(), c.cursor(), c.scroll_y, c.follow_key != (c.cursor(), c.content.len(), c.sel.clone()))
        };
        let total = layout.content_height();
        let max_scroll = (total - bounds.size.height).max(px(0.));
        if !pre.placeholder && follow {
            let cy = layout.pos_for_index(cursor).y;
            if cy < scroll {
                scroll = cy;
            } else if cy + lh > scroll + bounds.size.height {
                scroll = cy + lh - bounds.size.height;
            }
        }
        scroll = scroll.clamp(px(0.), max_scroll);

        // Blink: solid while typing or moving, then 530 ms on / 530 ms off. Time-based, so a paint at any moment agrees.
        let focused = focus.is_focused(window);
        let blink_on = self.input.update(cx, |c, _| {
            let key = (cursor, content_len, sel.clone());
            if !c.painted_focused || c.blink_key != key {
                c.blink_key = key;
                c.blink_since = Instant::now();
            }
            let t = c.blink_since.elapsed().as_millis();
            t >= BLINK_TIMEOUT_MS || (t / BLINK_MS) % 2 == 0
        });

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let origin = bounds.origin - point(px(0.), scroll);
            if !pre.placeholder && !sel.is_empty() {
                // One rectangle per visual row, walking logical lines and their wrap boundaries. (A per-character walk
                // with `pos_for_index` put the first character of each wrapped row on the row above, so select-all
                // left gaps, and it was too slow to run past 20K characters.)
                let text_w = (bounds.size.width - px(GUTTER)).max(px(20.));
                let mut y = px(0.);
                for (line, &start) in layout.lines.iter().zip(&layout.starts) {
                    let h = line.size(lh).height;
                    let end = start + line.len();
                    if start > sel.end {
                        break;
                    }
                    let visible = y + h >= scroll && y <= scroll + bounds.size.height;
                    if visible && sel.start <= end && sel.end >= start {
                        let (s, e) = (sel.start.max(start) - start, sel.end.min(end) - start);
                        for r in crate::select::line_rects(line, lh, s, e, sel.end > end, text_w) {
                            window.paint_quad(fill(Bounds::new(origin + point(r.origin.x, y + r.origin.y), r.size), theme::selection()));
                        }
                    }
                    y += h;
                }
            }
            let mut y = px(0.);
            for line in &layout.lines {
                let _ = line.paint(origin + point(px(0.), y), lh, TextAlign::Left, None, window, cx);
                y += line.size(lh).height;
            }
            if focused {
                let p = if pre.placeholder { point(px(0.), px(0.)) } else { layout.pos_for_index(cursor) };
                if blink_on {
                    window.paint_quad(fill(Bounds::new(origin + p, size(px(1.5), lh)), theme::accent()));
                }
            }
        });

        if let Some((strip, hitbox)) = pre.scrollbar.take() {
            let input = self.input.clone();
            let set = std::rc::Rc::new(move |y: Pixels, _: &mut Window, cx: &mut App| {
                input.update(cx, |c, cx| {
                    c.scroll_y = y;
                    cx.notify();
                })
            });
            let key = ui::scroll_key("composer") ^ self.input.entity_id().as_u64();
            // A faint track so it is clear the box scrolls (the thumb alone was easy to miss).
            window.paint_quad(fill(Bounds::new(point(strip.right() - px(6.), strip.top()), size(px(4.), strip.size.height)), theme::border().opacity(0.5)).corner_radii(px(2.)));
            ui::paint_scrollbar(key, strip, &hitbox, scroll, max_scroll, set, std::rc::Rc::new(|_| {}), window, cx);
        }

        self.input.update(cx, |c, cx| {
            c.layout = if pre.placeholder { None } else { Some(layout) };
            c.follow_key = (cursor, content_len, sel.clone());
            c.scroll_y = scroll;
            c.painted_focused = focused;
            if focused {
                c.ensure_blink(cx);
            }
        });
    }
}
