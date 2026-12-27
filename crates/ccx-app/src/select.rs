//! Read-only text selection for the transcript. Every piece of text (a paragraph, code block, table cell, user
//! message, thought) is wrapped in [`Selectable`] with a key `(list row, piece number)`; keys order the pieces in
//! document order, so a drag can run across paragraphs and messages. Double-click selects a word, triple-click the
//! whole piece, Shift+click extends. Ctrl+C copies (see `ChatView`).
//!
//! The list is virtualized, so copy covers the pieces that were painted while the selection was made or shown, which
//! is everything the user could see while dragging.
//!
//! [`line_rects`] is shared with the composer: it paints one rectangle per visual row of a wrapped line, which avoids
//! the wrap-boundary ambiguity of `position_for_index` (the first character of a wrapped row reports the end of the row
//! above).
//!
//! A piece may carry links: they get the hand pointer, a dotted underline while hovered, a click that opens them (a
//! web address in the browser, a file through [`crate::file_links`]) and, for web ones, the preview card of
//! [`crate::link_preview`].

use crate::link_preview;
use crate::theme;
use gpui::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::Range;

/// `(list row, piece number in document order within the row)`.
pub type Key = (usize, u32);
type Point2 = (Key, usize);

#[derive(Default)]
struct Sel {
    anchor: Option<Point2>,
    head: Option<Point2>,
    dragging: bool,
    /// Set by a piece's mouse-down so the root handler (called after it, in the bubble phase) does not clear.
    claimed: bool,
    /// Text of every painted piece that the selection touches, for copy.
    texts: BTreeMap<Key, SharedString>,
}

thread_local! {
    static SEL: RefCell<Sel> = RefCell::new(Sel::default());
    /// The link (piece, index) a left click went down on.
    static PRESSED: Cell<Option<(Key, usize)>> = const { Cell::new(None) };
}

type Links = Vec<(Range<usize>, SharedString)>;

fn link_at(layout: &TextLayout, links: &[(Range<usize>, SharedString)], p: Point<Pixels>) -> Option<usize> {
    let ix = layout.index_for_position(p).ok()?;
    links.iter().position(|(r, _)| r.contains(&ix))
}

fn ordered(s: &Sel) -> Option<(Point2, Point2)> {
    let (a, h) = (s.anchor?, s.head?);
    Some(if a <= h { (a, h) } else { (h, a) })
}

/// Selected byte range of the piece `key` whose text is `len` bytes long.
fn range_for(key: Key, len: usize) -> Option<Range<usize>> {
    SEL.with(|s| {
        let s = s.borrow();
        let (a, b) = ordered(&s)?;
        if a == b || key < a.0 || key > b.0 {
            return None;
        }
        let start = if key == a.0 { a.1.min(len) } else { 0 };
        let end = if key == b.0 { b.1.min(len) } else { len };
        (start < end).then_some(start..end)
    })
}

/// The selected text, pieces joined by newlines. None when nothing is selected.
pub fn selected_text() -> Option<String> {
    SEL.with(|s| {
        let s = s.borrow();
        let (a, b) = ordered(&s)?;
        if a == b {
            return None;
        }
        let mut out: Vec<&str> = Vec::new();
        for (k, t) in s.texts.range(a.0..=b.0) {
            let start = if *k == a.0 { a.1.min(t.len()) } else { 0 };
            let end = if *k == b.0 { b.1.min(t.len()) } else { t.len() };
            if start < end && t.is_char_boundary(start) && t.is_char_boundary(end) {
                out.push(&t[start..end]);
            }
        }
        (!out.is_empty()).then(|| out.join("\n"))
    })
}

pub fn clear() {
    SEL.with(|s| *s.borrow_mut() = Sel::default());
}

/// Root mouse-down (runs after the pieces): a click that no piece claimed clears the selection. True if it changed.
pub fn root_mouse_down() -> bool {
    SEL.with(|s| {
        let mut s = s.borrow_mut();
        if std::mem::take(&mut s.claimed) {
            return false;
        }
        let had = s.anchor.is_some();
        *s = Sel::default();
        had
    })
}

pub fn end_drag() {
    SEL.with(|s| s.borrow_mut().dragging = false);
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte range of the word around `ix` (a single character when it is not a word character).
pub fn word_at(t: &str, ix: usize) -> (usize, usize) {
    let ix = ix.min(t.len());
    let Some(c) = t[ix..].chars().next() else { return (ix, ix) };
    if !is_word(c) {
        return (ix, ix + c.len_utf8());
    }
    let start = t[..ix].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(ix, |(i, _)| i);
    let end = t[ix..].char_indices().find(|(_, c)| !is_word(*c)).map_or(t.len(), |(i, _)| ix + i);
    (start, end)
}

/// Selection rectangles (relative to the line's origin) for bytes `s..e` of one logical line. `to_edge` extends the
/// last row to `width` (the newline after the line is selected too).
pub fn line_rects(l: &WrappedLineLayout, lh: Pixels, s: usize, e: usize, to_edge: bool, width: Pixels) -> Vec<Bounds<Pixels>> {
    let mut ends: Vec<usize> = l
        .wrap_boundaries
        .iter()
        .filter_map(|b| l.unwrapped_layout.runs.get(b.run_ix)?.glyphs.get(b.glyph_ix).map(|g| g.index))
        .collect();
    ends.push(l.len());
    let mut out = Vec::new();
    let mut row_start = 0;
    for (row, &row_end) in ends.iter().enumerate() {
        let last = row + 1 == ends.len();
        let (a, b) = (s.max(row_start), e.min(row_end));
        let continues = e > row_end || (last && to_edge);
        if a < b || (a == b && continues && s <= row_end && e >= row_start) {
            let x = |i: usize| l.unwrapped_layout.x_for_index(i) - l.unwrapped_layout.x_for_index(row_start);
            let x0 = x(a);
            let x1 = if continues { width.max(x0 + px(4.)) } else { x(b).max(x0 + px(2.)) };
            out.push(Bounds::new(point(x0, lh * row as f32), size(x1 - x0, lh)));
        }
        row_start = row_end;
        if row_start >= e && !continues {
            break;
        }
    }
    out
}

/// Text that can be selected. Wraps the element that draws `text` (a `StyledText`, or an `InteractiveText` around one)
/// together with that `StyledText`'s layout handle.
pub struct Selectable {
    key: Key,
    text: SharedString,
    layout: TextLayout,
    child: AnyElement,
    links: Links,
}

/// Plain selectable styled text.
pub fn text(key: Key, styled: StyledText, text: SharedString) -> Selectable {
    let layout = styled.layout().clone();
    Selectable { key, text, layout, child: styled.into_any_element(), links: Vec::new() }
}

/// Selectable text whose `child` draws `styled_layout` (e.g. an `InteractiveText` for tooltips).
pub fn with_child(key: Key, styled_layout: TextLayout, text: SharedString, child: AnyElement) -> Selectable {
    Selectable { key, text, layout: styled_layout, child, links: Vec::new() }
}

impl Selectable {
    /// Byte ranges of the text that are links, with their addresses.
    pub fn links(mut self, links: Vec<(Range<usize>, SharedString)>) -> Self {
        self.links = links;
        self
    }

    /// One rectangle per visual row of bytes `r`.
    fn rects(&self, r: &Range<usize>, bounds: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
        let lh = self.layout.line_height();
        let mut out = Vec::new();
        let mut st = 0;
        for line in self.text.split('\n') {
            let end = st + line.len();
            if end + 1 > r.start && st < r.end {
                if let (Some(l), Some(o)) = (self.layout.line_layout_for_index(st), self.layout.position_for_index(st)) {
                    let s = r.start.max(st) - st;
                    let e = r.end.min(end) - st;
                    out.extend(line_rects(&l, lh, s, e, r.end > end, bounds.right() - o.x).into_iter().map(|rect| Bounds::new(o + rect.origin, rect.size)));
                }
            }
            if st >= r.end {
                break;
            }
            st = end + 1;
        }
        out
    }

    /// Cursor, underline, click and preview card for the links.
    fn paint_links(&self, bounds: Bounds<Pixels>, hitbox: &Hitbox, window: &mut Window, cx: &mut App) {
        let mouse = window.mouse_position();
        let over = if hitbox.is_hovered(window) { link_at(&self.layout, &self.links, mouse) } else { None };
        if link_preview::hover(self.key, over.map(|i| (i, &self.links[i].1)), mouse, cx) {
            cx.defer(|cx| cx.refresh_windows());
        }
        if let Some(i) = over {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            // gpui has no dotted underline, so the dots are painted here, just under the baseline.
            let font = window.text_style().font_size.to_pixels(window.rem_size());
            let drop = self.layout.line_height() / 2. + font * 0.55;
            for rect in self.rects(&self.links[i].0, bounds) {
                let mut x = rect.left();
                while x < rect.right() {
                    let dot = size(px(1.5).min(rect.right() - x), px(1.5));
                    window.paint_quad(fill(Bounds::new(point(x, rect.top() + drop), dot), theme::link()));
                    x += px(3.5);
                }
            }
        }

        let (key, links, layout, hb) = (self.key, self.links.clone(), self.layout.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let now = if hb.is_hovered(window) && !e.dragging() { link_at(&layout, &links, e.position) } else { None };
            let gone = link_preview::hover(key, now.map(|i| (i, &links[i].1)), e.position, cx);
            // `over` is what the last frame drew: repaint when the underline moves.
            if gone || now != over {
                window.refresh();
            }
        });
        let (links, layout, hb) = (self.links.clone(), self.layout.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble || !hb.is_hovered(window) {
                return;
            }
            if link_preview::dismiss() {
                window.refresh();
            }
            if e.button == MouseButton::Left {
                PRESSED.set(link_at(&layout, &links, e.position).map(|i| (key, i)));
            }
        });
        let (links, layout, hb) = (self.links.clone(), self.layout.clone(), hitbox.clone());
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hb.is_hovered(window) {
                return;
            }
            if let Some(i) = link_at(&layout, &links, e.position) {
                if PRESSED.get() == Some((key, i)) {
                    PRESSED.set(None);
                    // Ctrl+click on a file shows it in Explorer instead.
                    if !crate::file_links::open(&links[i].1, e.modifiers.control, cx) {
                        cx.open_url(&links[i].1);
                    }
                }
            }
        });
        window.on_mouse_event(|_: &MouseExitEvent, phase, window, _| {
            if phase == DispatchPhase::Bubble && link_preview::dismiss() {
                window.refresh();
            }
        });
    }
}

impl IntoElement for Selectable {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

fn index_at(layout: &TextLayout, p: Point<Pixels>, len: usize) -> usize {
    match layout.index_for_position(p) {
        Ok(i) | Err(i) => i.min(len),
    }
}

impl Element for Selectable {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Hitbox {
        self.child.prepaint(window, cx);
        if let Some(card) = link_preview::card_for(self.key).filter(|_| !self.links.is_empty()) {
            window.set_tooltip(card);
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), hitbox: &mut Hitbox, window: &mut Window, cx: &mut App) {
        let len = self.text.len();
        self.child.paint(window, cx);
        // Painted over the text (the selection colour is translucent) so run backgrounds, such as inline code, can't hide it.
        if let Some(r) = range_for(self.key, len) {
            SEL.with(|s| s.borrow_mut().texts.insert(self.key, self.text.clone()));
            for rect in self.rects(&r, bounds) {
                window.paint_quad(fill(rect, theme::selection()));
            }
        }
        window.set_cursor_style(CursorStyle::IBeam, hitbox);
        // After the I-beam: the later request wins over a link.
        if !self.links.is_empty() {
            self.paint_links(bounds, hitbox, window, cx);
        }

        let (key, text, hb) = (self.key, self.text.clone(), hitbox.clone());
        let layout = self.layout.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hb.is_hovered(window) {
                return;
            }
            let ix = index_at(&layout, e.position, text.len());
            let (a, h) = match e.click_count {
                2 => word_at(&text, ix),
                n if n >= 3 => (0, text.len()),
                _ => (ix, ix),
            };
            SEL.with(|s| {
                let mut s = s.borrow_mut();
                if e.modifiers.shift && s.anchor.is_some() {
                    s.head = Some((key, ix));
                } else {
                    s.texts.clear();
                    s.anchor = Some((key, a));
                    s.head = Some((key, h));
                }
                s.texts.insert(key, text.clone());
                s.dragging = true;
                s.claimed = true;
            });
            window.refresh();
        });
        let (text, layout) = (self.text.clone(), self.layout.clone());
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble || !e.dragging() {
                return;
            }
            // Paragraph pieces span the column, so dragging past a line's end still lands in them.
            if !bounds.contains(&e.position) {
                return;
            }
            let ix = index_at(&layout, e.position, text.len());
            let moved = SEL.with(|s| {
                let mut s = s.borrow_mut();
                if !s.dragging || s.head == Some((key, ix)) {
                    return false;
                }
                s.head = Some((key, ix));
                s.texts.insert(key, text.clone());
                true
            });
            if moved {
                window.refresh();
            }
        });
        window.on_mouse_event(|e: &MouseUpEvent, phase, _, _| {
            if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                end_drag();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test` macro.
    use super::{clear, range_for, root_mouse_down, selected_text, word_at, SEL};

    #[test]
    fn word_at_expands_over_word_chars_only() {
        let t = "fn foo_bar(x) {}";
        assert_eq!(word_at(t, 4), (3, 10));
        assert_eq!(word_at(t, 10), (10, 11)); // "(" alone
        assert_eq!(word_at(t, 0), (0, 2));
        assert_eq!(word_at(t, t.len()), (t.len(), t.len()));
        assert_eq!(word_at("héllo wörld", 10), (7, 13));
    }

    #[test]
    fn selection_spans_pieces_in_document_order() {
        clear();
        SEL.with(|s| {
            let mut s = s.borrow_mut();
            // Dragged backwards: from row 3 offset 2 up to row 1 offset 4.
            s.anchor = Some(((3, 0), 2));
            s.head = Some(((1, 0), 4));
            s.texts.insert((1, 0), "first piece".into());
            s.texts.insert((2, 0), "middle".into());
            s.texts.insert((2, 1), "also middle".into());
            s.texts.insert((3, 0), "last".into());
            s.texts.insert((4, 0), "outside".into());
        });
        assert_eq!(range_for((1, 0), 11), Some(4..11));
        assert_eq!(range_for((2, 1), 11), Some(0..11));
        assert_eq!(range_for((3, 0), 4), Some(0..2));
        assert_eq!(range_for((4, 0), 7), None);
        assert_eq!(selected_text().as_deref(), Some("t piece\nmiddle\nalso middle\nla"));
        assert!(root_mouse_down(), "an unclaimed click clears");
        assert_eq!(selected_text(), None);
    }
}
