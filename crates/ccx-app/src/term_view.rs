//! The terminal panel (M8.1): draws a `ccx_term::Terminal` and turns keys, paste and the wheel into input for it.
//!
//! It is its own view, so terminal output repaints only the panel, not the whole chat window. The terminal wakes it
//! at most once per frame and not at all while nothing is printed.

use crate::theme;
use crate::ui::{self, px, Kind};
use ccx_term::keys::{key_bytes, paste_bytes, Mods};
use ccx_term::{mouse_bytes, MouseBtn, MouseKind, Options_, Palette, Rgb, Screen, SelKind, Shell, Terminal};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// What the panel asks its owner to do.
pub enum TermEvent {
    Close,
    /// Start a new shell in the same folder.
    Restart,
    /// The user chose "Send output now" for the running command.
    SendNow,
    /// The user chose "Don't send" for the running command.
    DontSend,
}

/// The command being run from a code block, shown in the strip under the terminal.
pub struct RunStrip {
    pub command: String,
}

pub struct TerminalView {
    pub term: Arc<Terminal>,
    cwd: PathBuf,
    focus: FocusHandle,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    metrics: Rc<Cell<(Pixels, Pixels)>>,
    strip: Option<RunStrip>,
    mouse: MouseState,
}

/// What the pointer is doing in the grid.
#[derive(Default)]
struct MouseState {
    /// A selection is being dragged out.
    selecting: bool,
    /// The button the program was told is held, so its release is reported.
    held: Option<MouseBtn>,
    /// Last cell reported while dragging, so a move inside one cell sends nothing.
    last_cell: Option<(usize, usize)>,
}

impl EventEmitter<TermEvent> for TerminalView {}

/// Keys the app binds globally that a shell wants for itself. Bound to nothing inside the terminal's key context so
/// they reach it as typed keys; Ctrl+` and the window-level shortcuts still work.
pub const KEYS_FOR_SHELL: [&str; 9] = ["escape", "ctrl-b", "shift-tab", "ctrl-l", "ctrl-n", "ctrl-j", "ctrl-k", "ctrl-c", "ctrl-w"];

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(KEYS_FOR_SHELL.map(|k| KeyBinding::new(k, NoAction, Some("Terminal"))));
}

fn to_rgb(c: Hsla) -> Rgb {
    let r: Rgba = c.into();
    Rgb((r.r * 255.0).round() as u8, (r.g * 255.0).round() as u8, (r.b * 255.0).round() as u8)
}

fn from_rgb(c: Rgb) -> Hsla {
    rgb(((c.0 as u32) << 16) | ((c.1 as u32) << 8) | c.2 as u32).into()
}

/// `t` of the way from `a` to `b`.
fn blend(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb(m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}

/// Terminal colours taken from the active theme: the text and code background, the status colours for red, green
/// and yellow, the link colour for blue and two syntax colours for magenta and cyan. Bright colours move toward the
/// text colour, so they stand out on both dark and light themes.
fn palette() -> Palette {
    let (fg, bg) = (to_rgb(theme::code_text()), to_rgb(theme::code_bg()));
    let pick = |c: Hsla| {
        // Keep every colour readable on the terminal background.
        let c = to_rgb(c);
        let lum = |x: Rgb| 0.2126 * x.0 as f32 + 0.7152 * x.1 as f32 + 0.0722 * x.2 as f32;
        if (lum(c) - lum(bg)).abs() < 60.0 { blend(c, fg, 0.45) } else { c }
    };
    let normal = [
        blend(bg, fg, 0.28),
        pick(theme::danger()),
        pick(theme::ok()),
        pick(theme::warn()),
        pick(theme::link()),
        pick(theme::token(ccx_md::Token::Keyword)),
        pick(theme::token(ccx_md::Token::Type)),
        blend(fg, bg, 0.2),
    ];
    let bright_black = to_rgb(theme::dim());
    let mut ansi = [Rgb(0, 0, 0); 16];
    for i in 0..8 {
        ansi[i] = normal[i];
        ansi[i + 8] = if i == 0 { bright_black } else { blend(normal[i], fg, 0.28) };
    }
    let sel: Rgba = theme::selection().into();
    let sel_bg = blend(bg, Rgb((sel.r * 255.0) as u8, (sel.g * 255.0) as u8, (sel.b * 255.0) as u8), sel.a.max(0.35));
    Palette { fg, bg, ansi, selection_bg: sel_bg, selection_fg: fg }
}

impl TerminalView {
    /// Start a shell in `cwd` and the view that draws it. Fails when the shell cannot start (Git Bash chosen but not
    /// installed).
    pub fn start<T: 'static>(shell: Shell, cwd: PathBuf, env: Vec<(String, String)>, cx: &mut Context<T>) -> std::io::Result<Entity<Self>> {
        let (tx, rx) = async_channel::bounded::<()>(1);
        let term = Terminal::spawn(Options_ { shell, cwd: cwd.clone(), env, cols: 80, rows: 24 }, move || {
            let _ = tx.try_send(());
        })?;
        Ok(cx.new(|cx| {
            cx.spawn(async move |this, cx| {
                while rx.recv().await.is_ok() {
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            })
            .detach();
            Self {
                term: Arc::new(term),
                cwd,
                focus: cx.focus_handle(),
                viewport: Rc::new(Cell::new(Bounds::default())),
                metrics: Rc::new(Cell::new((px(8.), px(18.)))),
                strip: None,
                mouse: MouseState::default(),
            }
        }))
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn set_strip(&mut self, s: Option<RunStrip>, cx: &mut Context<Self>) {
        self.strip = s;
        cx.notify();
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        match self.term.selection_text() {
            Some(t) => {
                cx.write_to_clipboard(ClipboardItem::new_string(t));
                self.term.select_clear();
                cx.notify();
                true
            }
            None => false,
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.term.select_clear();
            self.term.write(paste_bytes(&t, self.term.bracketed_paste()));
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = Mods { ctrl: k.modifiers.control, alt: k.modifiers.alt, shift: k.modifiers.shift };
        let paste = (m.ctrl && k.key == "v") || (m.shift && k.key == "insert");
        if paste {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        // Copy: Ctrl+Shift+C always, and Ctrl+C while text is selected (otherwise it interrupts the program).
        if m.ctrl && k.key == "c" && (m.shift || self.term.selection_text().is_some()) {
            self.copy_selection(cx);
            cx.stop_propagation();
            return;
        }
        if k.modifiers.platform || k.modifiers.function {
            return;
        }
        // Shift with the paging keys moves through the scrollback, except in a full-screen program, which gets them.
        if m.shift && !m.ctrl && !m.alt && !self.term.mouse_mode().alt_screen {
            let page = self.term.size().1 as i32 - 1;
            let handled = match k.key.as_str() {
                "pageup" => Some(self.term.scroll(page)),
                "pagedown" => Some(self.term.scroll(-page)),
                "home" => Some(self.term.scroll_to_top()),
                "end" => Some(self.term.scroll_to_bottom()),
                _ => None,
            };
            if handled.is_some() {
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        if let Some(b) = key_bytes(&k.key, k.key_char.as_deref(), m, self.term.app_cursor()) {
            self.term.select_clear();
            self.term.write(b);
            cx.stop_propagation();
        }
    }

    /// The cell under a window position: (row, column, on the right half of the cell, and how far above (-1) or
    /// below (1) the grid the pointer is).
    fn cell_at(&self, pos: Point<Pixels>) -> (usize, usize, bool, i32) {
        let (cw, lh) = self.metrics.get();
        let b = self.viewport.get();
        let (x, y) = (f32::from(pos.x - b.origin.x), f32::from(pos.y - b.origin.y));
        let (cwf, lhf) = (f32::from(cw).max(1.0), f32::from(lh).max(1.0));
        let (cols, rows) = self.term.size();
        let fx = (x / cwf).max(0.0);
        let col = (fx.floor() as usize).min(cols as usize - 1);
        let right = fx - fx.floor() >= 0.5;
        let h = f32::from(b.size.height);
        let outside = if y < 0.0 { -1 } else if y >= h { 1 } else { 0 };
        let row = ((y / lhf).max(0.0).floor() as usize).min(rows as usize - 1);
        (row, col, right, outside)
    }

    fn btn(b: MouseButton) -> MouseBtn {
        match b {
            MouseButton::Left => MouseBtn::Left,
            MouseButton::Middle => MouseBtn::Middle,
            _ => MouseBtn::Right,
        }
    }

    fn send_mouse(&self, btn: MouseBtn, kind: MouseKind, row: usize, col: usize, m: &Modifiers) {
        let mode = self.term.mouse_mode();
        let mods = Mods { ctrl: m.control, alt: m.alt, shift: m.shift };
        if let Some(b) = mouse_bytes(btn, kind, col, row, mods, mode.sgr) {
            self.term.write(b);
        }
    }

    fn on_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let mode = self.term.mouse_mode();
        let (row, col, right, _) = self.cell_at(ev.position);
        // A program that asked for the mouse gets it; Shift keeps selection available.
        if mode.click && !ev.modifiers.shift {
            let b = Self::btn(ev.button);
            self.mouse.held = Some(b);
            self.mouse.last_cell = Some((row, col));
            self.send_mouse(b, MouseKind::Press, row, col, &ev.modifiers);
            return;
        }
        match ev.button {
            MouseButton::Left => {
                let kind = match ev.click_count {
                    0 | 1 => SelKind::Simple,
                    2 => SelKind::Word,
                    _ => SelKind::Line,
                };
                self.term.select_start(kind, row, col, right);
                self.mouse.selecting = true;
            }
            // Like Windows Terminal: right click copies a selection, or pastes when there is none.
            MouseButton::Right => {
                if !self.copy_selection(cx) {
                    self.paste(cx);
                }
            }
            MouseButton::Middle => self.paste(cx),
            _ => {}
        }
        cx.notify();
    }

    fn on_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (row, col, right, outside) = self.cell_at(ev.position);
        if self.mouse.selecting {
            // Dragging past the top or bottom edge scrolls the view.
            if outside != 0 {
                self.term.scroll(-outside * 2);
            }
            self.term.select_update(if outside < 0 { 0 } else if outside > 0 { self.term.size().1 as usize - 1 } else { row }, col, right);
            window.refresh();
            return;
        }
        let mode = self.term.mouse_mode();
        if !mode.click || ev.modifiers.shift || outside != 0 {
            return;
        }
        let cell = Some((row, col));
        if cell == self.mouse.last_cell {
            return;
        }
        match (self.mouse.held, mode) {
            (Some(b), m) if m.drag => {
                self.mouse.last_cell = cell;
                self.send_mouse(b, MouseKind::Move, row, col, &ev.modifiers);
            }
            (None, m) if m.motion => {
                self.mouse.last_cell = cell;
                self.send_mouse(MouseBtn::None, MouseKind::Move, row, col, &ev.modifiers);
            }
            _ => {}
        }
        let _ = cx;
    }

    fn on_up(&mut self, ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some(b) = self.mouse.held.take() {
            let (row, col, _, _) = self.cell_at(ev.position);
            self.send_mouse(b, MouseKind::Release, row, col, &ev.modifiers);
            self.mouse.last_cell = None;
        }
        if self.mouse.selecting {
            self.mouse.selecting = false;
            cx.notify();
        }
    }

    fn on_wheel(&mut self, ev: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (_, line_h) = self.metrics.get();
        let dy = f32::from(ev.delta.pixel_delta(line_h).y);
        let lines = (dy / f32::from(line_h)).round() as i32;
        if lines == 0 {
            return;
        }
        let mode = self.term.mouse_mode();
        if mode.click && !ev.modifiers.shift {
            // The program reads the wheel itself (vim, htop, tmux with mouse on).
            let (row, col, _, _) = self.cell_at(ev.position);
            let kind = if lines > 0 { MouseKind::WheelUp } else { MouseKind::WheelDown };
            for _ in 0..lines.unsigned_abs().min(6) {
                self.send_mouse(MouseBtn::None, kind, row, col, &ev.modifiers);
            }
        } else if mode.alt_screen {
            // A full-screen program without mouse reporting (less, man) has no scrollback: the wheel acts as the
            // arrow keys, which is what the alternate-scroll mode does in other terminals.
            let key: &[u8] = if lines > 0 { b"\x1b[A" } else { b"\x1b[B" };
            self.term.write(key.repeat(lines.unsigned_abs().min(6) as usize * 3));
        } else {
            self.term.scroll(lines);
            window.refresh();
        }
        cx.notify();
    }

    fn row(&self, spans: &[ccx_term::Span], cw: Pixels, lh: Pixels) -> Div {
        div().flex().flex_none().h(lh).children(spans.iter().map(|s| {
            let d = div().flex_none().h(lh).w(cw * s.cells as f32).overflow_hidden().whitespace_nowrap().text_color(from_rgb(s.fg));
            let d = match s.bg {
                Some(b) => d.bg(from_rgb(b)),
                None => d,
            };
            let d = if s.bold { d.font_weight(FontWeight::BOLD) } else { d };
            let d = if s.italic { d.italic() } else { d };
            let d = if s.underline { d.underline() } else { d };
            let d = if s.strike { d.line_through() } else { d };
            d.child(s.text.clone())
        }))
    }

    /// The cursor: a block in the accent colour while the panel has focus, an outline while it does not.
    fn cursor(&self, screen: &Screen, cw: Pixels, lh: Pixels, focused: bool) -> Option<Div> {
        let (r, c) = screen.cursor?;
        let d = div().absolute().left(cw * c as f32).top(lh * r as f32).w(cw).h(lh).rounded(px(2.));
        Some(if focused { d.bg(theme::accent().opacity(0.6)) } else { d.border_1().border_color(theme::accent().opacity(0.7)) })
    }

    /// A thin thumb on the right edge while scrolled into the history.
    fn scrollbar(&self, screen: &Screen, h: Pixels) -> Option<Div> {
        if screen.history == 0 || screen.scrolled == 0 || screen.alt_screen {
            return None;
        }
        let total = (screen.history + screen.rows.len()) as f32;
        let thumb = (screen.rows.len() as f32 / total * f32::from(h)).max(24.0);
        let travel = f32::from(h) - thumb;
        let from_top = (1.0 - screen.scrolled as f32 / screen.history as f32) * travel;
        Some(div().absolute().right(px(1.)).top(px(from_top)).w(px(4.)).h(px(thumb)).rounded(px(2.)).bg(theme::scrollbar().opacity(0.55)))
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.term.take_dirty();
        let size = ui::code_size();
        let font = Font { family: ui::MONO.into(), features: FontFeatures::default(), fallbacks: None, weight: FontWeight::NORMAL, style: FontStyle::Normal };
        let fid = window.text_system().resolve_font(&font);
        let cw = window.text_system().advance(fid, size, 'M').map(|a| a.width).unwrap_or(size * 0.6);
        let lh = (size * 1.35).round();
        self.metrics.set((cw, lh));
        let focused = self.focus.is_focused(window);
        let pal = palette();
        let screen = self.term.screen(&pal);
        let exited = self.term.exited();
        let reporting = self.term.mouse_mode().click;
        let shell = match self.term.shell() {
            Shell::PowerShell => "PowerShell",
            Shell::GitBash => "Git Bash",
            Shell::Wsl(_) => "WSL",
        };
        let cwd = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.cwd.to_string_lossy().into_owned());
        let viewport = self.viewport.clone();
        let term = self.term.clone();
        let this = cx.entity();
        let sizer = canvas(
            move |bounds, _, _| viewport.set(bounds),
            move |bounds, _, window, _| {
                let cols = (f32::from(bounds.size.width) / f32::from(cw)).floor() as u16;
                let rows = (f32::from(bounds.size.height) / f32::from(lh)).floor() as u16;
                if cols >= 2 && rows >= 1 && term.size() != (cols, rows) {
                    term.resize(cols, rows);
                    window.refresh();
                }
                // Dragging a selection or a button held for the program must keep working when the pointer leaves
                // the grid, so these listen on the window instead of the element.
                let (t1, t2) = (this.clone(), this.clone());
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && ev.pressed_button.is_some() {
                        t1.update(cx, |v, cx| v.on_move(ev, window, cx));
                    } else if phase == DispatchPhase::Bubble && ev.pressed_button.is_none() {
                        t1.update(cx, |v, cx| v.on_move(ev, window, cx));
                    }
                });
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        t2.update(cx, |v, cx| v.on_up(ev, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(38.))
            .pl_3()
            .pr_2()
            .font_family(ui::SANS)
            .border_b_1()
            .border_color(theme::divider())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(ui::radius(6.))
                    .bg(theme::accent_bg())
                    .child(ui::glyph(">_", 12., theme::accent())),
            )
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme::text()).child("Terminal"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py(px(2.))
                    .rounded(ui::radius(6.))
                    .bg(theme::hover_bg())
                    .text_xs()
                    .text_color(theme::dim())
                    .child(ui::ellipsis(format!("{shell} · {cwd}"))),
            )
            .child(ui::icon_button("term-restart", "↻", false).tooltip(ui::tip("New shell")).on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::Restart))))
            .child(ui::icon_button("term-close", "✕", false).tooltip(ui::tip("Hide the terminal  ·  Ctrl+`")).on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::Close))));
        let strip = self.strip.as_ref().map(|s| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme::divider())
                .font_family(ui::SANS)
                .child(div().size(px(7.)).rounded_full().bg(theme::accent()))
                .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(ui::ellipsis(format!("Running  {}", s.command.lines().next().unwrap_or("")))))
                .child(ui::button("term-send-now", "Send output now", Kind::Secondary).text_xs().on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::SendNow))))
                .child(ui::button("term-dont-send", "Don't send", Kind::Ghost).text_xs().on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::DontSend))))
        });
        let height = self.viewport.get().size.height;
        let latest = (screen.scrolled > 0).then(|| {
            div()
                .id("term-latest")
                .absolute()
                .right(px(12.))
                .bottom(px(8.))
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .py(px(3.))
                .rounded_full()
                .bg(theme::surface())
                .border_1()
                .border_color(theme::border())
                .font_family(ui::SANS)
                .text_xs()
                .text_color(theme::text())
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover_bg()))
                .shadow(theme::elevation(1))
                .child("↓ Latest")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.term.scroll_to_bottom();
                    cx.notify();
                }))
        });
        let body = div()
            .id("term-viewport")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .when(!reporting, |d| d.cursor_text())
            .child(sizer)
            .child(div().flex().flex_col().children(screen.rows.iter().map(|r| self.row(r, cw, lh))))
            .children(self.cursor(&screen, cw, lh, focused && exited.is_none()))
            .children(self.scrollbar(&screen, height))
            .children(latest)
            .when_some(exited, |d, code| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .bg(theme::panel())
                        .font_family(ui::SANS)
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("The shell ended (exit code {code})."))
                        .child(ui::button("term-restart-2", "New shell", Kind::Secondary).text_xs().on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::Restart)))),
                )
            })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, w, cx| this.on_down(ev, w, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, w, cx| this.on_down(ev, w, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, ev: &MouseDownEvent, w, cx| this.on_down(ev, w, cx)))
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, w, cx| this.on_wheel(ev, w, cx)));
        // The grid sits on the code background in a rounded card, with the same border as code blocks in the chat.
        let card = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .m_2()
            .rounded(ui::radius(8.))
            .overflow_hidden()
            .bg(theme::code_bg())
            .border_1()
            .border_color(if focused { theme::accent().opacity(0.45) } else { theme::code_border() })
            .px_2()
            .py_1()
            .child(body);
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .font_family(ui::MONO)
            .text_size(size)
            .child(header)
            .child(card)
            .children(strip)
    }
}
