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

mod element;
use element::{ComposerElement, Layout};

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
        PasteRaw,
        Undo,
        Redo,
        Complete,
        QueueUp,
        QueueDown,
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
        k!("ctrl-shift-v", PasteRaw),
        k!("ctrl-z", Undo),
        k!("ctrl-y", Redo),
        k!("ctrl-shift-z", Redo),
        k!("tab", Complete),
        k!("alt-up", QueueUp),
        k!("alt-down", QueueDown),
    ]);
}

pub enum ComposerEvent {
    Submit(String),
    /// The clipboard held an image and no text: `(mime type, bytes)`.
    PasteImage(&'static str, Vec<u8>),
    /// A paste was changed by the paste filter (secrets masked, escape codes removed): what to tell the user.
    PasteFiltered(String),
    /// Text or cursor changed (drives the `/` and `@` menus).
    Changed,
    /// A key pressed while `menu_open` that the menu wants instead of the editor.
    Menu(MenuKey),
    /// Up on an empty box (or while walking back): `-1` = older prompt, `1` = newer.
    History(i8),
    /// Alt+Up (`-1`) or Alt+Down (`1`): move the selected queued message (`chat/outbox.rs`).
    QueueMove(i8),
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

pub struct Composer {
    focus_handle: FocusHandle,
    content: String,
    sel: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    goal_x: Option<Pixels>,
    layout: Option<Layout>,
    /// A mouse drag in progress: the click count and what the press selected, so a drag after a double or triple click
    /// grows by whole words or lines.
    selecting: Option<(usize, Range<usize>)>,
    scroll_y: Pixels,
    placeholder: SharedString,
    /// A turn is running: the box shows [`QUEUE_PLACEHOLDER`] instead of its own placeholder.
    queueing: bool,
    history: ed::History,
    pub enabled: bool,
    /// The text came from walking back through sent prompts (Up on an empty box): Up and Down keep walking.
    pub recalling: bool,
    /// While a menu is showing, Up/Down/Enter/Tab go to it (as `ComposerEvent::Menu`).
    pub menu_open: bool,
    /// Enter inserts a line break instead of submitting (for text boxes that save as you type).
    pub enter_newline: bool,
    /// Pasted text goes through the paste filter (`paste_filter.rs`). Only for boxes whose text is sent to Claude: the
    /// owner of the box must show `ComposerEvent::PasteFiltered`, so nothing changes without the user being told.
    pub filter_paste: bool,
    blink_since: Instant,
    blink_key: (usize, usize, Range<usize>),
    blink_task: Option<Task<()>>,
    painted_focused: bool,
    /// (cursor, length, selection) at the last paint: the view follows the cursor only when this changes, so the
    /// wheel and the scrollbar can move away from the cursor.
    follow_key: (usize, usize, Range<usize>),
}

const QUEUE_PLACEHOLDER: &str = "Queue a message";
const BLINK_MS: u128 = 530;
/// The caret blinks for this long after the last key or move, then stays solid (Windows' own 5 s caret timeout). Each blink
/// phase redraws the whole window, so an idle focused composer would otherwise cost CPU forever.
const BLINK_TIMEOUT_MS: u128 = BLINK_MS * 10;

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
            selecting: None,
            scroll_y: px(0.),
            placeholder: placeholder.to_owned().into(),
            queueing: false,
            history: ed::History::default(),
            enabled: true,
            recalling: false,
            menu_open: false,
            enter_newline: false,
            filter_paste: false,
            blink_since: Instant::now(),
            blink_key: (0, 0, 0..0),
            blink_task: None,
            painted_focused: false,
            follow_key: (usize::MAX, 0, 0..0),
        }
    }

    /// While a turn runs, a sent message is queued: say so in the empty box.
    pub fn set_queueing(&mut self, queueing: bool, cx: &mut Context<Self>) {
        if self.queueing != queueing {
            self.queueing = queueing;
            cx.notify();
        }
    }

    /// The dimmed text shown while the box is empty.
    fn shown_placeholder(&self) -> SharedString {
        if self.queueing { QUEUE_PLACEHOLDER.into() } else { self.placeholder.clone() }
    }

    /// Sets the placeholder shown when no turn is running.
    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    /// While focused, wake once per blink phase so the caret toggles. Costs nothing when unfocused (the task ends itself).
    fn ensure_blink(&mut self, cx: &mut Context<Self>) {
        if self.blink_task.is_some() || self.blink_since.elapsed().as_millis() >= BLINK_TIMEOUT_MS {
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
                    // Minimised or unfocused window: nobody sees the caret, so skip the full-window redraw it costs.
                    // The caret is repainted as visible by the activation observer when the window comes back.
                    let settled = c.blink_since.elapsed().as_millis() >= BLINK_TIMEOUT_MS;
                    if crate::ui::window_active() {
                        crate::ui::mark_blink();
                        cx.notify();
                    }
                    if settled {
                        // One last paint draws the solid caret; the next key or move restarts the blink.
                        c.blink_task = None;
                        return false;
                    }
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
        self.recalling = false;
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
        self.recalling = false;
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

    /// Insert dictated text at the cursor, spaced from what precedes it.
    pub fn insert_dictated(&mut self, phrase: &str, cx: &mut Context<Self>) {
        let before = &self.content[..self.sel.start];
        let text = ccx_dictate::join(before, phrase);
        if !text.is_empty() {
            self.insert(&text, cx);
        }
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
        if self.enter_newline {
            self.insert("\n", cx);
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
        if (self.content.is_empty() || self.recalling) && !self.content[..self.sel.start.min(self.content.len())].contains('\n') {
            cx.emit(ComposerEvent::History(-1));
            return;
        }
        self.vertical(-1, false, cx);
    }
    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open {
            cx.emit(ComposerEvent::Menu(MenuKey::Down));
            return;
        }
        if self.recalling && !self.content[self.sel.end.min(self.content.len())..].contains('\n') {
            cx.emit(ComposerEvent::History(1));
            return;
        }
        self.vertical(1, false, cx);
    }
    fn queue_up(&mut self, _: &QueueUp, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::QueueMove(-1));
    }
    fn queue_down(&mut self, _: &QueueDown, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(ComposerEvent::QueueMove(1));
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, true, cx);
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_clipboard(false, cx);
    }

    /// Ctrl+Shift+V: paste the text exactly as copied (no masking or cleanup).
    fn paste_raw(&mut self, _: &PasteRaw, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_clipboard(true, cx);
    }

    fn paste_clipboard(&mut self, raw: bool, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        if let Some(t) = item.text() {
            if self.filter_paste && !raw {
                let cleaned = crate::paste_filter::clean(&t, crate::paste_filter::current());
                if let Some(notice) = cleaned.notice() {
                    cx.emit(ComposerEvent::PasteFiltered(notice));
                }
                self.insert(&cleaned.text, cx);
            } else {
                self.insert(&t, cx);
            }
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
        let ix = self.mouse_index(e.position);
        let clicks = if e.modifiers.shift { 1 } else { e.click_count };
        let hit = ed::click_range(&self.content, ix, clicks);
        self.selecting = Some((clicks, hit.clone()));
        if e.modifiers.shift {
            self.select_to(ix, cx);
        } else {
            self.move_to(hit.start, cx);
            self.sel = hit;
        }
    }
    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = None;
    }
    fn on_mouse_move(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((clicks, anchor)) = self.selecting.clone() else { return };
        let ix = self.mouse_index(e.position);
        if clicks < 2 {
            self.select_to(ix, cx);
        } else if self.content.get(anchor.clone()).is_some() {
            // (The guard covers text replaced while the button is held.)
            let unit = ed::click_range(&self.content, ix, clicks);
            self.reversed = unit.start < anchor.start;
            self.sel = unit.start.min(anchor.start)..unit.end.max(anchor.end);
            cx.notify();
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
            .on_action(cx.listener(Self::queue_up))
            .on_action(cx.listener(Self::queue_down))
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
            .on_action(cx.listener(Self::paste_raw))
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
