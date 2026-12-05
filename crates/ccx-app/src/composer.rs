//! Multi-line prompt editor: wrapping, selection, clipboard, word motion, IME (via `EntityInputHandler`).
//! Enter sends, Shift+Enter inserts a newline. No undo/redo yet (M3+).

use crate::editor as ed;
use crate::theme;
use crate::ui;
use gpui::*;
#[allow(unused_imports)]
use crate::ui::px;
use std::ops::Range;
use std::time::Instant;

actions!(
    composer,
    [
        Send,
        Newline,
        Backspace,
        Delete,
        DeleteWordLeft,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Complete,
    ]
);

pub fn bind_keys(cx: &mut App) {
    macro_rules! k {
        ($keys:literal, $action:expr) => {
            KeyBinding::new($keys, $action, Some("Composer"))
        };
    }
    cx.bind_keys([
        k!("enter", Send),
        k!("shift-enter", Newline),
        k!("ctrl-enter", Newline),
        k!("backspace", Backspace),
        k!("delete", Delete),
        k!("ctrl-backspace", DeleteWordLeft),
        k!("left", Left),
        k!("right", Right),
        k!("up", Up),
        k!("down", Down),
        k!("shift-left", SelectLeft),
        k!("shift-right", SelectRight),
        k!("shift-up", SelectUp),
        k!("shift-down", SelectDown),
        k!("ctrl-left", WordLeft),
        k!("ctrl-right", WordRight),
        k!("ctrl-shift-left", SelectWordLeft),
        k!("ctrl-shift-right", SelectWordRight),
        k!("home", Home),
        k!("end", End),
        k!("shift-home", SelectHome),
        k!("shift-end", SelectEnd),
        k!("ctrl-a", SelectAll),
        k!("ctrl-c", Copy),
        k!("ctrl-x", Cut),
        k!("ctrl-v", Paste),
        k!("shift-insert", Paste),
        k!("ctrl-z", Undo),
        k!("ctrl-y", Redo),
        k!("ctrl-shift-z", Redo),
        k!("tab", Complete),
    ]);
}

pub enum ComposerEvent {
    Submit(String),
    /// The clipboard held an image and no text: `(mime type, bytes)`.
    PasteImage(&'static str, Vec<u8>),
    /// Text or cursor changed (drives the `/` and `@` menus).
    Changed,
    /// A key pressed while `menu_open` that the menu wants instead of the editor.
    Menu(MenuKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKey {
    Up,
    Down,
    Accept,
}

const MAX_VISIBLE_LINES: f32 = 8.0;
/// Right gutter kept free of text so the scrollbar never covers it.
const GUTTER: f32 = ui::SCROLLBAR_W + 2.;

/// Shaped text from the last paint, used for hit-testing and cursor motion.
struct Layout {
    lines: Vec<WrappedLine>,
    starts: Vec<usize>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
}

impl Layout {
    fn pos_for_index(&self, ix: usize) -> Point<Pixels> {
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

    fn index_for_pos(&self, p: Point<Pixels>, total_len: usize) -> usize {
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

    fn content_height(&self) -> Pixels {
        self.lines.iter().fold(px(0.), |a, l| a + l.size(self.line_height).height)
    }
}

pub struct Composer {
    focus_handle: FocusHandle,
    content: String,
    sel: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    goal_x: Option<Pixels>,
    layout: Option<Layout>,
    selecting: bool,
    scroll_y: Pixels,
    placeholder: SharedString,
    history: ed::History,
    pub enabled: bool,
    /// While a menu is showing, Up/Down/Enter/Tab go to it (as `ComposerEvent::Menu`).
    pub menu_open: bool,
    blink_since: Instant,
    blink_key: (usize, usize, Range<usize>),
    blink_task: Option<Task<()>>,
    painted_focused: bool,
    /// (cursor, length, selection) at the last paint: the view follows the cursor only when this changes, so the
    /// wheel and the scrollbar can move away from the cursor.
    follow_key: (usize, usize, Range<usize>),
}

const BLINK_MS: u128 = 530;

impl EventEmitter<ComposerEvent> for Composer {}

impl Focusable for Composer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Composer {
    pub fn new(cx: &mut Context<Self>, placeholder: &str) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            sel: 0..0,
            reversed: false,
            marked: None,
            goal_x: None,
            layout: None,
            selecting: false,
            scroll_y: px(0.),
            placeholder: placeholder.to_owned().into(),
            history: ed::History::default(),
            enabled: true,
            menu_open: false,
            blink_since: Instant::now(),
            blink_key: (0, 0, 0..0),
            blink_task: None,
            painted_focused: false,
            follow_key: (usize::MAX, 0, 0..0),
        }
    }

    /// While focused, wake once per blink phase so the caret toggles. Costs nothing when unfocused (the task ends itself).
    fn ensure_blink(&mut self, cx: &mut Context<Self>) {
        if self.blink_task.is_some() {
            return;
        }
        self.blink_task = Some(cx.spawn(async move |this, cx| loop {
            let wait = match this.read_with(cx, |c, _| BLINK_MS - c.blink_since.elapsed().as_millis() % BLINK_MS) {
                Ok(ms) => ms as u64 + 1,
                Err(_) => break,
            };
            cx.background_executor().timer(std::time::Duration::from_millis(wait)).await;
            let alive = this
                .update(cx, |c, cx| {
                    if !c.painted_focused {
                        c.blink_task = None;
                        return false;
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !alive {
                break;
            }
        }));
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replace the whole content (cursor at the end). Used to hand text back when it could not be sent.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.clear(cx);
        self.content = text.to_owned();
        self.sel = self.content.len()..self.content.len();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.content.clear();
        self.sel = 0..0;
        self.marked = None;
        self.scroll_y = px(0.);
        self.history.clear();
        cx.notify();
    }

    pub fn cursor_index(&self) -> usize {
        self.cursor()
    }

    /// Replace everything with `text` and put the cursor at `cursor` (one undo step).
    pub fn apply_edit(&mut self, text: &str, cursor: usize, cx: &mut Context<Self>) {
        let end = self.content.len();
        self.replace(0..end, text, cx);
        let c = cursor.min(self.content.len());
        self.sel = c..c;
        cx.emit(ComposerEvent::Changed);
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.sel.start } else { self.sel.end }
    }

    fn move_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.history.break_run();
        self.sel = ix..ix;
        self.reversed = false;
        self.goal_x = None;
        cx.emit(ComposerEvent::Changed);
        cx.notify();
    }

    fn select_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.reversed {
            self.sel.start = ix;
        } else {
            self.sel.end = ix;
        }
        if self.sel.end < self.sel.start {
            self.reversed = !self.reversed;
            self.sel = self.sel.end..self.sel.start;
        }
        cx.notify();
    }

    fn snap(&self) -> ed::Snap {
        ed::Snap { text: self.content.clone(), sel: self.sel.clone() }
    }

    fn restore(&mut self, s: ed::Snap, cx: &mut Context<Self>) {
        self.content = s.text;
        self.sel = s.sel;
        self.reversed = false;
        self.marked = None;
        self.goal_x = None;
        cx.emit(ComposerEvent::Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        let cur = self.snap();
        if let Some(s) = self.history.undo(cur) {
            self.restore(s, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        let cur = self.snap();
        if let Some(s) = self.history.redo(cur) {
            self.restore(s, cx);
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let before = self.snap();
        self.history.record(before, ed::is_typing(range.is_empty(), text));
        self.content.replace_range(range.clone(), text);
        let at = range.start + text.len();
        self.sel = at..at;
        self.reversed = false;
        self.marked = None;
        self.goal_x = None;
        cx.emit(ComposerEvent::Changed);
        cx.notify();
    }

    fn insert(&mut self, text: &str, cx: &mut Context<Self>) {
        let r = self.sel.clone();
        self.replace(r, &ed::normalize_newlines(text), cx);
    }

    // ---- actions -------------------------------------------------------------------------------------------------

    fn complete(&mut self, _: &Complete, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open {
            cx.emit(ComposerEvent::Menu(MenuKey::Accept));
        }
    }

    fn send(&mut self, _: &Send, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open {
            cx.emit(ComposerEvent::Menu(MenuKey::Accept));
            return;
        }
        if !self.enabled || self.content.trim().is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.content);
        self.history.clear();
        self.sel = 0..0;
        self.marked = None;
        self.scroll_y = px(0.);
        cx.emit(ComposerEvent::Submit(text));
        cx.notify();
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        self.insert("\n", cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if self.sel.is_empty() {
            let p = ed::prev_boundary(&self.content, self.cursor());
            self.sel = p..self.cursor();
        }
        let r = self.sel.clone();
        self.replace(r, "", cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if self.sel.is_empty() {
            let n = ed::next_boundary(&self.content, self.cursor());
            self.sel = self.cursor()..n;
        }
        let r = self.sel.clone();
        self.replace(r, "", cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        if self.sel.is_empty() {
            let p = ed::word_left(&self.content, self.cursor());
            self.sel = p..self.cursor();
        }
        let r = self.sel.clone();
        self.replace(r, "", cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let t = if self.sel.is_empty() { ed::prev_boundary(&self.content, self.cursor()) } else { self.sel.start };
        self.move_to(t, cx);
    }
    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let t = if self.sel.is_empty() { ed::next_boundary(&self.content, self.cursor()) } else { self.sel.end };
        self.move_to(t, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(ed::prev_boundary(&self.content, self.cursor()), cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(ed::next_boundary(&self.content, self.cursor()), cx);
    }
    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(ed::word_left(&self.content, self.cursor()), cx);
    }
    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(ed::word_right(&self.content, self.cursor()), cx);
    }
    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(ed::word_left(&self.content, self.cursor()), cx);
    }
    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(ed::word_right(&self.content, self.cursor()), cx);
    }
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(ed::line_start(&self.content, self.cursor()), cx);
    }
    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(ed::line_end(&self.content, self.cursor()), cx);
    }
    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(ed::line_start(&self.content, self.cursor()), cx);
    }
    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(ed::line_end(&self.content, self.cursor()), cx);
    }
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.sel = 0..self.content.len();
        self.reversed = false;
        cx.notify();
    }

    /// Move one visual row up/down, keeping the horizontal position.
    fn vertical(&mut self, dir: i32, select: bool, cx: &mut Context<Self>) {
        let Some(l) = self.layout.as_ref() else { return };
        let cur = l.pos_for_index(self.cursor());
        let x = self.goal_x.unwrap_or(cur.x);
        let y = cur.y + l.line_height * (dir as f32) + l.line_height * 0.5;
        let target = if y < px(0.) { 0 } else { l.index_for_pos(point(x, y), self.content.len()) };
        if select {
            self.select_to(target, cx);
        } else {
            self.move_to(target, cx);
        }
        self.goal_x = Some(x);
    }
    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open {
            cx.emit(ComposerEvent::Menu(MenuKey::Up));
            return;
        }
        self.vertical(-1, false, cx);
    }
    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open {
            cx.emit(ComposerEvent::Menu(MenuKey::Down));
            return;
        }
        self.vertical(1, false, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, true, cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        if let Some(t) = item.text() {
            self.insert(&t, cx);
            return;
        }
        // Screenshots and "copy image" put only an image on the clipboard. Only formats the API accepts are taken.
        let image = item.into_entries().find_map(|e| match e {
            ClipboardEntry::Image(i) if matches!(i.format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp) => Some((i.format.mime_type(), i.bytes)),
            _ => None,
        });
        if let Some((mime, bytes)) = image {
            cx.emit(ComposerEvent::PasteImage(mime, bytes));
        }
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.sel.clone()].to_owned()));
        } else {
            // Nothing selected here: let the window copy the transcript selection instead.
            cx.propagate();
        }
    }
    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if !self.sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.sel.clone()].to_owned()));
            let r = self.sel.clone();
            self.replace(r, "", cx);
        }
    }

    fn mouse_index(&self, p: Point<Pixels>) -> usize {
        let Some(l) = self.layout.as_ref() else { return 0 };
        l.index_for_pos(p - l.bounds.origin + point(px(0.), self.scroll_y), self.content.len())
    }

    fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle);
        self.selecting = true;
        let ix = self.mouse_index(e.position);
        if e.modifiers.shift {
            self.select_to(ix, cx);
        } else {
            self.move_to(ix, cx);
        }
    }
    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }
    fn on_mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            let ix = self.mouse_index(e.position);
            self.select_to(ix, cx);
        }
    }
    fn on_scroll(&mut self, e: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = self.layout.as_ref() else { return };
        let max = (l.content_height() - l.bounds.size.height).max(px(0.));
        let dy = match e.delta {
            ScrollDelta::Pixels(p) => p.y,
            ScrollDelta::Lines(p) => p.y * l.line_height,
        };
        self.scroll_y = (self.scroll_y - dy).clamp(px(0.), max);
        cx.notify();
    }
}

impl EntityInputHandler for Composer {
    fn text_for_range(&mut self, r: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let r8 = ed::offset_from_utf16(&self.content, r.start)..ed::offset_from_utf16(&self.content, r.end);
        actual.replace(ed::offset_to_utf16(&self.content, r8.start)..ed::offset_to_utf16(&self.content, r8.end));
        Some(self.content[r8].to_owned())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: ed::offset_to_utf16(&self.content, self.sel.start)..ed::offset_to_utf16(&self.content, self.sel.end),
            reversed: self.reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| ed::offset_to_utf16(&self.content, r.start)..ed::offset_to_utf16(&self.content, r.end))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(&mut self, r: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let range = r
            .map(|r| ed::offset_from_utf16(&self.content, r.start)..ed::offset_from_utf16(&self.content, r.end))
            .or(self.marked.clone())
            .unwrap_or(self.sel.clone());
        self.replace(range, &ed::normalize_newlines(text), cx);
    }

    fn replace_and_mark_text_in_range(&mut self, r: Option<Range<usize>>, text: &str, new_sel: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        let range = r
            .map(|r| ed::offset_from_utf16(&self.content, r.start)..ed::offset_from_utf16(&self.content, r.end))
            .or(self.marked.clone())
            .unwrap_or(self.sel.clone());
        let before = self.snap();
        self.history.record(before, true);
        self.content.replace_range(range.clone(), text);
        self.marked = (!text.is_empty()).then(|| range.start..range.start + text.len());
        self.sel = match new_sel {
            Some(s) => {
                let a = ed::offset_from_utf16(text, s.start) + range.start;
                let b = ed::offset_from_utf16(text, s.end) + range.start;
                a..b
            }
            None => range.start + text.len()..range.start + text.len(),
        };
        self.reversed = false;
        cx.emit(ComposerEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(&mut self, r: Range<usize>, element: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let l = self.layout.as_ref()?;
        let a = ed::offset_from_utf16(&self.content, r.start);
        let b = ed::offset_from_utf16(&self.content, r.end);
        let pa = l.pos_for_index(a) - point(px(0.), self.scroll_y);
        let pb = l.pos_for_index(b) - point(px(0.), self.scroll_y);
        Some(Bounds::from_corners(element.origin + pa, element.origin + point(pb.x.max(pa.x + px(1.)), pb.y + l.line_height)))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let ix = self.mouse_index(p);
        Some(ed::offset_to_utf16(&self.content, ix))
    }
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Composer")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::complete))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .w_full()
            .child(ComposerElement { input: cx.entity() })
    }
}

struct ComposerElement {
    input: Entity<Composer>,
}

struct Prepaint {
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
            (c.placeholder.clone(), theme::dim(), true)
        } else {
            (SharedString::from(c.content.clone()), theme::text(), false)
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
            (c.blink_since.elapsed().as_millis() / BLINK_MS) % 2 == 0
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
