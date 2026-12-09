//! The terminal panel (M8.1): draws a `ccx_term::Terminal` and turns keys, paste and the wheel into input for it.
//!
//! It is its own view, so terminal output repaints only the panel, not the whole chat window. The terminal wakes it
//! at most once per frame and not at all while nothing is printed.

use crate::theme;
use crate::ui::{self, px, Kind};
use ccx_term::keys::{key_bytes, paste_bytes, Mods};
use ccx_term::{Options_, Palette, Rgb, Screen, Shell, Terminal};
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
}

impl EventEmitter<TermEvent> for TerminalView {}

/// Keys the app binds globally that a shell wants for itself. Bound to nothing inside the terminal's key context so
/// they reach it as typed keys; Ctrl+` and the window-level shortcuts still work.
pub const KEYS_FOR_SHELL: [&str; 8] = ["escape", "ctrl-b", "shift-tab", "ctrl-l", "ctrl-n", "ctrl-j", "ctrl-k", "ctrl-c"];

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

/// The 16 ANSI colours, soft enough for the app's warm dark and light themes.
fn palette() -> Palette {
    let h = |v: u32| Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    let dark = theme::mode() == theme::Mode::Dark;
    let ansi = if dark {
        [0x45475a, 0xe0707c, 0x8fc78a, 0xe0c27a, 0x7ba7e0, 0xc39be0, 0x6ec7c9, 0xcdd1dc, 0x6c7086, 0xf08a96, 0xa6dca0, 0xf0d691, 0x93bdf5, 0xd5b3f2, 0x88dadc, 0xf4f6fb]
    } else {
        [0x3b3d4a, 0xb4343f, 0x2f7448, 0x8a6414, 0x2f62a3, 0x7a4aa0, 0x1f7a80, 0xa9adb8, 0x5c5f6e, 0xcc4450, 0x3d8a58, 0x9c7420, 0x3f72b8, 0x8c5cb4, 0x2c8e94, 0x7d808c]
    };
    Palette { fg: to_rgb(theme::code_text()), bg: to_rgb(theme::code_bg()), ansi: ansi.map(h) }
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

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = Mods { ctrl: k.modifiers.control, alt: k.modifiers.alt, shift: k.modifiers.shift };
        let paste = (m.ctrl && k.key == "v") || (m.shift && k.key == "insert");
        if paste {
            if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                self.term.write(paste_bytes(&t, self.term.bracketed_paste()));
            }
            cx.stop_propagation();
            return;
        }
        if k.modifiers.platform || k.modifiers.function {
            return;
        }
        if let Some(b) = key_bytes(&k.key, k.key_char.as_deref(), m, self.term.app_cursor()) {
            self.term.write(b);
            cx.stop_propagation();
        }
    }

    fn on_wheel(&mut self, ev: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (_, line_h) = self.metrics.get();
        let dy = f32::from(ev.delta.pixel_delta(line_h).y);
        let lines = (dy / f32::from(line_h)).round() as i32;
        if lines == 0 {
            return;
        }
        // A full-screen program (less, vim) has no scrollback: the wheel acts as the arrow keys.
        let alt = self.term.screen(&palette()).alt_screen;
        if alt {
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

    fn cursor(&self, screen: &Screen, cw: Pixels, lh: Pixels, focused: bool) -> Option<Div> {
        let (r, c) = screen.cursor?;
        let d = div().absolute().left(cw * c as f32).top(lh * r as f32).w(cw).h(lh);
        Some(if focused {
            d.bg(theme::code_text().opacity(0.55))
        } else {
            d.border_1().border_color(theme::code_text().opacity(0.6))
        })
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
        let screen = self.term.screen(&palette());
        let exited = self.term.exited();
        let shell = match self.term.shell() {
            Shell::PowerShell => "PowerShell",
            Shell::GitBash => "Git Bash",
            Shell::Wsl(_) => "WSL",
        };
        let cwd = self.cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.cwd.to_string_lossy().into_owned());
        let viewport = self.viewport.clone();
        let term = self.term.clone();
        let bounds_for_resize = self.viewport.clone();
        let sizer = canvas(
            move |bounds, _, _| viewport.set(bounds),
            move |bounds, _, window, _| {
                let cols = (f32::from(bounds.size.width) / f32::from(cw)).floor() as u16;
                let rows = (f32::from(bounds.size.height) / f32::from(lh)).floor() as u16;
                if cols >= 2 && rows >= 1 && term.size() != (cols, rows) {
                    term.resize(cols, rows);
                    window.refresh();
                }
                let _ = &bounds_for_resize;
            },
        )
        .absolute()
        .size_full();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_3()
            .font_family(ui::SANS)
            .border_b_1()
            .border_color(theme::divider())
            .child(ui::glyph(">_", 13., theme::dim()))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Terminal"))
            .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(ui::ellipsis(format!("{shell} · {cwd}"))))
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
                .child(div().flex_1().min_w_0().text_xs().text_color(theme::dim()).child(ui::ellipsis(format!("Running  {}", s.command.lines().next().unwrap_or("")))))
                .child(ui::button("term-send-now", "Send output now", Kind::Secondary).text_xs().on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::SendNow))))
                .child(ui::button("term-dont-send", "Don't send", Kind::Ghost).text_xs().on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::DontSend))))
        });
        let body = div()
            .id("term-viewport")
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden()
            .child(sizer)
            .child(div().flex().flex_col().children(screen.rows.iter().map(|r| self.row(r, cw, lh))))
            .children(self.cursor(&screen, cw, lh, focused && exited.is_none()))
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
                        .text_xs()
                        .text_color(theme::dim())
                        .child(format!("The shell ended (exit code {code})."))
                        .child(ui::button("term-restart-2", "New shell", Kind::Secondary).text_xs().on_click(cx.listener(|_, _, _, cx| cx.emit(TermEvent::Restart)))),
                )
            })
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, w, cx| this.on_wheel(ev, w, cx)));
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, w, _| w.focus(&this.focus)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .font_family(ui::MONO)
            .text_size(size)
            .child(header)
            .child(div().flex_1().min_h_0().flex().flex_col().bg(theme::code_bg()).px_2().pt_1().child(body))
            .children(strip)
    }
}
