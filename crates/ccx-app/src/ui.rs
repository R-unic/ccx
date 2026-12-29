//! Small shared components on top of the theme tokens: buttons, chips, keycaps, live status dots, spinners, bars and
//! the entrance animations. Everything here is stateless; callers add ids, handlers and children.
//!
//! Motion rule: repeating animations (spinner, pulse, activity bar) are only built while something is live, so an idle
//! window requests no frames and idle CPU stays ~0 %. One-shot entrances run once per element id.

use crate::theme;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::hash::{Hash, Hasher};
use std::time::Duration;

pub const MONO: &str = "Cascadia Mono";
/// UI text face: Windows 11's optically-sized variable face (real Light..Bold weights); older Windows falls back to the
/// system UI font automatically.
pub const SANS: &str = "Segoe UI Variable Text";

/// UI zoom (1.0 = 100 %), stored as f32 bits. Everything sized with [`px`] or rems follows it.
static ZOOM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);
/// Redraw rate for looping animations (frames per second).
static FPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(60);

pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(std::sync::atomic::Ordering::Relaxed))
}

/// Look settings (UI font px, code font px, density 0..=2, corner radius percent, animations), all live.
static UI_FONT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(14);
static CODE_FONT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(14);
static DENSITY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
static RADIUS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
static ANIMATIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_look(ui_font: u32, code_font: u32, density: u32, radius: u32, animations: bool) {
    use std::sync::atomic::Ordering::Relaxed;
    UI_FONT.store(ui_font, Relaxed);
    CODE_FONT.store(code_font, Relaxed);
    DENSITY.store(density, Relaxed);
    RADIUS.store(radius, Relaxed);
    ANIMATIONS.store(animations, Relaxed);
}

/// Code block text size, scaled by the zoom.
pub fn code_size() -> Pixels {
    px(CODE_FONT.load(std::sync::atomic::Ordering::Relaxed) as f32)
}

/// Transcript spacing: logical pixels scaled by the density (compact 0.5, normal 1, roomy 2) and the zoom.
pub fn dpx(v: f32) -> Pixels {
    let k = match DENSITY.load(std::sync::atomic::Ordering::Relaxed) {
        0 => 0.5,
        2 => 2.0,
        _ => 1.0,
    };
    px(v * k)
}

/// Corner radius for a Tailwind-style step (`base` px at 100 %), scaled by the corner-radius setting and the zoom.
pub fn radius(base: f32) -> Pixels {
    px(base * RADIUS.load(std::sync::atomic::Ordering::Relaxed) as f32 / 100.0)
}

pub fn set_zoom(z: f32) {
    ZOOM.store(z.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// Logical pixels scaled by the UI zoom. Shadows `gpui::px` in the view modules; use `gpui::px` for real window
/// coordinates (window bounds, mouse positions).
#[inline]
pub fn px(v: f32) -> Pixels {
    gpui::px(v * zoom())
}

/// Rem size for the current zoom (GPUI's default is 16 px).
pub fn rem_size() -> Pixels {
    gpui::px(16.0 * zoom() * UI_FONT.load(std::sync::atomic::Ordering::Relaxed) as f32 / 14.0)
}

pub fn set_fps(fps: u32) {
    FPS.store(fps.max(1), std::sync::atomic::Ordering::Relaxed);
}

/// Time between frames while a looping animation is live.
pub fn frame_interval() -> Duration {
    Duration::from_micros(1_000_000 / FPS.load(std::sync::atomic::Ordering::Relaxed).max(1) as u64)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Gradient fill, the one main action in a place.
    Primary,
    /// Quiet bordered button.
    Secondary,
    /// No border until hovered.
    Ghost,
    /// Destructive.
    Danger,
}

pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, kind: Kind) -> Stateful<Div> {
    let d = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap_1p5()
        .px_3()
        .py(px(5.))
        .rounded(radius(8.))
        // Every kind has the border, drawn or not, so buttons of different kinds in one row are equally tall.
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .text_sm();
    let label: SharedString = label.into();
    let d = match kind {
        Kind::Primary => d.child(spaced_glyph(&label, 14., theme::on_accent())),
        Kind::Secondary => d.child(spaced_glyph(&label, 14., theme::text())),
        Kind::Ghost => d.child(spaced_glyph(&label, 14., theme::dim())),
        Kind::Danger => d.child(spaced_glyph(&label, 14., theme::danger())),
    };
    match kind {
        Kind::Primary => d
            .bg(theme::gradient(110.))
            .text_color(theme::on_accent())
            .font_weight(FontWeight::SEMIBOLD)
            .shadow(theme::glow(0.35))
            .hover(|s| s.opacity(0.95).shadow(theme::glow(1.0)))
            .active(|s| s.opacity(0.8).shadow(theme::glow(0.2))),
        Kind::Secondary => d
            .bg(theme::panel())
            .border_color(theme::border())
            .text_color(theme::text())
            .hover(|s| s.bg(theme::hover_bg()).border_color(theme::accent().opacity(0.6)).shadow(theme::elevation(1)))
            .active(|s| s.opacity(0.75)),
        Kind::Ghost => d.text_color(theme::dim()).hover(|s| s.bg(theme::hover_bg()).text_color(theme::text())).active(|s| s.opacity(0.75)),
        Kind::Danger => d
            .border_color(theme::danger().opacity(0.6))
            .text_color(theme::danger())
            .hover(|s| s.bg(theme::danger().opacity(0.14)).border_color(theme::danger()))
            .active(|s| s.opacity(0.75)),
    }
}

/// Square icon button (one glyph).
pub fn icon_button(id: impl Into<ElementId>, glyph: &'static str, on: bool) -> Stateful<Div> {
    icon_button_plain(id, glyph, on).hover(|s| s.bg(theme::hover_bg()).text_color(theme::text()))
}

/// Eases a button's hover look in (`hot`) or out (`fading`) instead of snapping; `look(el, d)` draws it at strength `d` (0..1).
/// `ids` are the element ids for the out and in runs (the animation restarts when `hot` flips).
pub fn hover_fx<E: IntoElement + 'static>(el: E, ids: [&'static str; 2], hot: bool, fading: bool, look: impl Fn(E, f32) -> E + 'static) -> AnyElement {
    if !ANIMATIONS.load(std::sync::atomic::Ordering::Relaxed) {
        return if hot { look(el, 1.).into_any_element() } else { el.into_any_element() };
    }
    if !(hot || fading) {
        return el.into_any_element();
    }
    el.with_animation(ids[hot as usize], Animation::new(Duration::from_millis(150)).with_easing(ease_out_quint()), move |el, t| look(el, if hot { t } else { 1. - t }))
        .into_any_element()
}

/// An icon button with no hover style of its own (see `icon_button`, `hover_fx`).
pub fn icon_button_plain(id: impl Into<ElementId>, glyph: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(radius(8.))
        .cursor_pointer()
        .text_color(if on { theme::accent() } else { theme::dim() })
        .when(on, |d| d.bg(theme::selected_bg()))
        .active(|s| s.opacity(0.7))
        .child(glyph_el(glyph, 16., None))
}

/// The SVG icon (assets.rs) standing in for a unicode glyph, if there is one.
pub fn icon_path(g: &str) -> Option<&'static str> {
    Some(match g {
        "◧" => "icons/file-text.svg",
        "◩" => "icons/image.svg",
        "▤" => "icons/file.svg",
        "✎" => "icons/pencil.svg",
        "❯" => "icons/terminal.svg",
        "⌕" => "icons/search.svg",
        "◎" => "icons/globe.svg",
        "✦" => "icons/sparkles.svg",
        "☰" => "icons/menu.svg",
        "◆" => "icons/diamond.svg",
        "◐" => "icons/circle-half.svg",
        "◔" => "icons/circle-quarter.svg",
        "◉" => "icons/circle-dot.svg",
        "○" => "icons/circle.svg",
        "●" => "icons/dot.svg",
        "↻" => "icons/refresh.svg",
        "▴" => "icons/chevron-up.svg",
        "▾" => "icons/chevron-down.svg",
        "▸" => "icons/chevron-right.svg",
        "✓" => "icons/check.svg",
        "↗" => "icons/external.svg",
        "✕" => "icons/x.svg",
        "◫" => "icons/panel-right.svg",
        "⇤" => "icons/panel-left-close.svg",
        "⚙" => "icons/sliders.svg",
        "◈" => "icons/cpu.svg",
        "⚡" => "icons/zap.svg",
        "⎇" => "icons/git.svg",
        "↑" => "icons/arrow-up.svg",
        "↓" => "icons/arrow-down.svg",
        "←" => "icons/arrow-left.svg",
        "→" => "icons/arrow-right.svg",
        "➤" => "icons/send.svg",
        "⚠" => "icons/alert.svg",
        "ℹ" => "icons/info.svg",
        "💡" => "icons/lightbulb.svg",
        "↶" => "icons/undo.svg",
        "↺" => "icons/rewind.svg",
        "⧉" => "icons/copy.svg",
        "⇣" => "icons/archive.svg",
        "↥" => "icons/archive-restore.svg",
        "⌂" => "icons/folder.svg",
        "⌫" => "icons/trash.svg",
        "☾" => "icons/moon.svg",
        "☼" => "icons/sun.svg",
        "★" => "icons/star-fill.svg",
        "☆" => "icons/star.svg",
        "↵" => "icons/enter.svg",
        "▲" => "icons/triangle-fill.svg",
        "¶" => "icons/prompts.svg",
        "+" => "icons/plus.svg",
        "−" => "icons/minus.svg",
        "×" => "icons/x.svg",
        ">_" => "icons/terminal.svg",
        "⇄" => "icons/swap.svg",
        "✉" => "icons/mail.svg",
        "⚇" => "icons/agents.svg",
        "?" => "icons/help.svg",
        _ => return None,
    })
}

/// An SVG icon for `g` at `size` px, tinted `color` (an SVG ignores the inherited text colour, so pass it; `None` = dim).
/// Glyphs without an icon (and the empty string) fall back to plain text.
pub fn glyph_el(g: &str, size: f32, color: Option<Hsla>) -> AnyElement {
    match icon_path(g) {
        Some(p) => svg().path(p).size(px(size)).flex_none().text_color(color.unwrap_or_else(theme::dim)).into_any_element(),
        None => div().child(g.to_owned()).into_any_element(),
    }
}

/// `label` as text; a leading icon glyph and the spaces after it become an SVG icon before the rest (`"✎ Edit"`).
pub fn spaced_glyph(label: &str, size: f32, color: Hsla) -> AnyElement {
    let mut chars = label.chars();
    let first = chars.next().map(|c| c.to_string()).unwrap_or_default();
    let rest = chars.as_str();
    match icon_path(&first) {
        Some(_) if rest.starts_with(' ') => {
            div().flex().items_center().gap_1().child(glyph(&first, size, color)).child(rest.trim_start().to_owned()).into_any_element()
        }
        _ => div().child(label.to_owned()).into_any_element(),
    }
}

/// `glyph_el` with a colour.
pub fn glyph(g: &str, size: f32, color: Hsla) -> AnyElement {
    glyph_el(g, size, Some(color))
}

/// A keycap, e.g. `kbd("Ctrl+B")`.
pub fn kbd(label: &'static str) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .rounded(radius(5.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel())
        .text_color(theme::dim())
        .text_xs()
        .font_family(MONO)
        .child(label)
}

/// [`kbd`] for the inside of a primary button: a tint of the button's own text colour, so it does not cut a dark hole
/// in the gradient.
pub fn kbd_on_accent(label: &'static str) -> Div {
    let c = theme::on_accent();
    kbd(label).border_color(c.opacity(0.25)).bg(c.opacity(0.1)).text_color(c.opacity(0.85))
}

/// Shortcuts and what they do, one per row: keycaps in a column of their own, so the descriptions line up.
pub fn shortcut_list(rows: &[(&[&'static str], &'static str)]) -> Div {
    div().w(px(340.)).max_w_full().flex().flex_col().gap_1p5().text_xs().children(rows.iter().map(|(keys, what)| {
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_1().min_w_0().text_color(theme::text()).child(*what))
            .child(div().flex_none().flex().gap_1().children(keys.iter().map(|k| kbd(k))))
    }))
}

/// One line of text that ends in "…" when it does not fit. Use it as the child of any box that must stay on one line,
/// instead of gpui's `truncate()`: that keeps the first measurement, taken before the width is known, so the text is
/// just cut off at the box edge. This cuts at paint time, from the final width. The font and colour come from the
/// surrounding element; newlines show as spaces. When it is cut, hovering it shows the whole text in a tooltip.
pub fn ellipsis(text: impl Into<SharedString>) -> Ellipsis {
    let text: SharedString = text.into();
    Ellipsis(if text.contains(['\n', '\r']) { text.replace(['\n', '\r'], " ").into() } else { text })
}

pub struct Ellipsis(SharedString);

fn shape(text: SharedString, window: &mut Window) -> ShapedLine {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let run = style.to_run(text.len());
    window.text_system().shape_line(text, size, &[run], None)
}

/// The start of `text` that, followed by "…", fits in `width`.
fn cut_to(text: &str, line: &ShapedLine, mark: Pixels, width: Pixels) -> SharedString {
    let end = line.index_for_x((width - mark).max(Pixels::ZERO)).unwrap_or(text.len());
    format!("{}…", text[..end].trim_end()).into()
}

impl IntoElement for Ellipsis {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Ellipsis {
    type RequestLayoutState = ();
    /// The line to draw and, when it was cut, the invisible hover area that carries the full text.
    type PrepaintState = (Option<ShapedLine>, Option<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, ()) {
        let style = window.text_style();
        let height = style.line_height.to_pixels(style.font_size, window.rem_size()).round();
        let full = shape(self.0.clone(), window).width.ceil();
        let id = window.request_measured_layout(Style::default(), move |known, available, _, _| {
            // Like gpui's own one-line text, the minimum is the full width: the box around it is what lets it shrink.
            // (Reporting zero here collapsed content-sized values to nothing.)
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(x) => full.min(x),
                AvailableSpace::MinContent | AvailableSpace::MaxContent => full,
            });
            size(width, height)
        });
        (id, ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Self::PrepaintState {
        let line = shape(self.0.clone(), window);
        // A pixel of slack: layout snaps boxes to whole pixels.
        if line.width <= bounds.size.width + gpui::px(1.) {
            return (Some(line), None);
        }
        let mark = shape("…".into(), window).width;
        let cut = shape(cut_to(&self.0, &line, mark, bounds.size.width), window);
        // The id keeps each cut line's hover state apart: many sit under the same parent.
        let mut hasher = std::hash::DefaultHasher::new();
        (&self.0, f32::from(bounds.origin.x).to_bits(), f32::from(bounds.origin.y).to_bits()).hash(&mut hasher);
        let mut hover = div().id(("full-text", hasher.finish())).w(bounds.size.width).h(bounds.size.height).tooltip(tip_owned(self.0.clone())).into_any_element();
        hover.prepaint_as_root(bounds.origin, bounds.size.map(AvailableSpace::Definite), window, cx);
        (Some(cut), Some(hover))
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), (line, hover): &mut Self::PrepaintState, window: &mut Window, cx: &mut App) {
        if let Some(hover) = hover {
            hover.paint(window, cx);
        }
        if let Some(line) = line {
            // A failed glyph raster is not worth more than a missing label for one frame.
            let _ = line.paint(bounds.origin, bounds.size.height, window, cx);
        }
    }
}

/// Keeps `el` at the top of a row whose other items are centred (gpui has no `self_start`).
pub fn at_top<E: Styled>(mut el: E) -> E {
    el.style().align_self = Some(AlignItems::Start);
    el
}

/// Upper-case section label.
pub fn label(text: &str) -> Div {
    div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme::dim()).child(text.to_uppercase())
}

/// A small fixed-size box with a tinted background holding one glyph (tool and suggestion icons).
pub fn glyph_tile(glyph: &'static str, color: Hsla, size: f32) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(size * 0.3))
        .bg(color.opacity(0.1))
        .text_color(color)
        .text_size(px(size * 0.52))
        .child(self::glyph(glyph, size * 0.55, color))
}

static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Position (0..1) in a looping animation of `ms`. Marks the frame as animated so the ticker keeps redrawing.
/// Looping animations use this instead of `with_animation`, which would redraw the whole window at the display rate.
fn phase(ms: u64) -> f32 {
    LIVE.store(true, std::sync::atomic::Ordering::Relaxed);
    let t = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64;
    (t % ms) as f32 / ms as f32
}

static BLINK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The composer calls this just before it notifies for a caret blink.
pub fn mark_blink() {
    BLINK.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// True once if a blink notify happened since the last call.
pub fn take_blink_only() -> bool {
    BLINK.swap(false, std::sync::atomic::Ordering::Relaxed)
}

static ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Recorded by `render`: whether the window is focused and visible. The slow animation ticker idles while it is not.
pub fn set_window_active(active: bool) {
    ACTIVE.store(active, std::sync::atomic::Ordering::Relaxed);
}

pub fn window_active() -> bool {
    ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// True if the last frame drew a looping animation (clears the flag; the next render sets it again if still live).
pub fn take_live() -> bool {
    LIVE.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// A status dot; when `live`, a ring pulses out of it (only build live dots for live states).
pub fn dot(_id: impl Into<ElementId>, color: Hsla, live: bool) -> AnyElement {
    let base = div().size(px(8.)).flex_none().rounded_full().bg(color);
    if !live {
        return base.into_any_element();
    }
    // Two rings half a beat apart, fading as they grow, read as a smoother sonar pulse than one.
    let ring = |p: f32| {
        let d = ease_out_quint()(p);
        let s = 8. + 12. * d;
        div().absolute().size(px(s)).top(px(-(s - 8.) / 2.)).left(px(-(s - 8.) / 2.)).rounded_full().border_1().border_color(color).opacity((1. - d) * 0.9)
    };
    let p = phase(1800);
    div().relative().size(px(8.)).flex_none().child(ring(p)).child(ring((p + 0.5) % 1.)).child(base).into_any_element()
}

const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Braille spinner (live only).
pub fn spinner(_id: impl Into<ElementId>, color: Hsla) -> impl IntoElement {
    let d = phase(900);
    div().flex_none().w(px(12.)).text_center().text_color(color).font_family(MONO).child(SPIN[((d * SPIN.len() as f32) as usize).min(SPIN.len() - 1)])
}

/// Text that gently breathes while something is in progress (live only).
pub fn breathing<E: IntoElement + Styled + 'static>(el: E, _id: impl Into<ElementId>) -> E {
    el.opacity(pulsating_between(0.45, 1.0)(phase(1600)))
}

/// A placeholder block for content that is still loading; the caller sizes it. It breathes, and `i` shifts the beat so a
/// group ripples in order. With animations off it is a still block and asks for no frames.
pub fn skeleton(i: usize) -> Div {
    let d = if ANIMATIONS.load(std::sync::atomic::Ordering::Relaxed) { 0.5 - 0.5 * ((phase(1600) - i as f32 * 0.07) * std::f32::consts::TAU).cos() } else { 0.5 };
    div().flex_none().rounded(radius(4.)).bg(theme::dim().opacity(0.1 + 0.16 * d))
}

/// Stacked placeholder text lines, one per width (a share of the parent's width).
pub fn skeleton_lines(widths: &[f32]) -> Div {
    div().w_full().flex().flex_col().gap_2().children(widths.iter().enumerate().map(|(i, w)| skeleton(i).h(px(10.)).w(relative(*w))))
}

/// A spinner and what is being waited for.
pub fn loading(text: impl Into<SharedString>) -> Div {
    div().flex().items_center().gap_2().text_color(theme::dim()).child(spinner("loading", theme::accent())).child(div().min_w_0().child(text.into()))
}

/// One-shot entrance: fade in while rising `rise` px. Layout size never changes, so list measurements stay valid.
pub fn enter<E: IntoElement + Styled + 'static>(el: E, id: impl Into<ElementId>, ms: u64, rise: f32) -> AnimationElement<E> {
    let ms = if ANIMATIONS.load(std::sync::atomic::Ordering::Relaxed) { ms } else { 1 };
    el.with_animation(id, Animation::new(Duration::from_millis(ms)).with_easing(ease_out_quint()), move |el, d| el.opacity(d).relative().top(px((1. - d) * rise)))
}

/// Entrance that starts after `delay` (0..1 of `ms`), for staggering a group.
pub fn enter_staggered<E: IntoElement + Styled + 'static>(el: E, id: impl Into<ElementId>, ms: u64, delay: f32, rise: f32) -> AnimationElement<E> {
    let ease = ease_out_quint();
    let ms = if ANIMATIONS.load(std::sync::atomic::Ordering::Relaxed) { ms } else { 1 };
    el.with_animation(id, Animation::new(Duration::from_millis(ms)), move |el, t| {
        let d = ease(((t - delay) / (1. - delay)).clamp(0., 1.));
        el.opacity(d).relative().top(px((1. - d) * rise))
    })
}

/// Fade `el` in over `ms` once `delay_ms` has passed, or with `out` away again. Opacity only, so an absolutely placed
/// element stays where it is. With animations off it is simply there, or gone.
pub fn fade<E: IntoElement + Styled + 'static>(el: E, id: impl Into<ElementId>, delay_ms: u64, ms: u64, out: bool) -> AnyElement {
    if !ANIMATIONS.load(std::sync::atomic::Ordering::Relaxed) {
        return if out { el.opacity(0.).into_any_element() } else { el.into_any_element() };
    }
    let total = delay_ms + ms;
    let wait = delay_ms as f32 / total as f32;
    el.with_animation(id, Animation::new(Duration::from_millis(total)), move |el, t| {
        let d = ((t - wait) / (1. - wait)).clamp(0., 1.);
        el.opacity(if out { 1. - d } else { d })
    })
    .into_any_element()
}

/// The colour of a usage figure (0..=100): red from 90 %, yellow from 75 %, `calm` below. Every meter, chip and card uses
/// it, so one figure never shows in two colours.
pub fn level_color(pct: f64, calm: Hsla) -> Hsla {
    if pct >= 90.0 {
        theme::danger()
    } else if pct >= 75.0 {
        theme::warn()
    } else {
        calm
    }
}

/// Thin progress bar filled with the brand gradient (or a warning/danger colour when nearly full, at the steps of
/// [`level_color`]).
pub fn bar(frac: f32, height: f32) -> Div {
    let f = frac.clamp(0.0, 1.0);
    let fill = if f >= 0.9 {
        theme::gradient_of(90., theme::warn(), theme::danger())
    } else if f >= 0.75 {
        theme::gradient_of(90., theme::accent(), theme::warn())
    } else {
        theme::gradient(90.)
    };
    div().w_full().h(px(height)).rounded_full().bg(theme::border()).overflow_hidden().child(div().h_full().w(relative(f)).rounded_full().bg(fill))
}

/// Activity glow (live only): the brand gradient line breathes in and out in place while a turn runs.
/// Nothing travels across the screen, so it stays out of the way.
pub fn activity_bar(_id: impl Into<ElementId>) -> impl IntoElement {
    let t = phase(2400);
    // Smooth 0..1..0 cosine wave.
    let d = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
    div()
        .w_full()
        .h(px(2.))
        .relative()
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(theme::gradient(90.))
                .opacity(0.25 + 0.65 * d)
                .shadow(vec![BoxShadow { color: theme::accent().opacity(0.45 * d), offset: point(px(0.), px(0.)), blur_radius: px(6.), spread_radius: px(0.) }]),
        )
}

/// The ccx mark (assets/brand/ccx.svg): a gradient and an outlined rounded square, offset.
pub fn brand_mark(size: f32) -> Div {
    let sq = size * 0.71;
    let r = size * 0.22;
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(div().absolute().top_0().left_0().size(px(sq)).rounded(px(r)).bg(theme::gradient(135.)))
        .child(div().absolute().bottom_0().right_0().size(px(sq)).rounded(px(r)).border(px((size * 0.055).max(1.5))).border_color(theme::text()))
}

/// On/off switch (a pill with a sliding knob). Attach `on_click` to flip it; the caller owns the state.
pub fn toggle(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .w(px(34.))
        .h(px(20.))
        .p(px(2.))
        .rounded_full()
        .cursor_pointer()
        .border_1()
        .justify_start()
        .when(on, |d| d.bg(theme::accent()).border_color(theme::accent()))
        .when(!on, |d| d.bg(theme::panel()).border_color(theme::dim().opacity(0.6)))
        .hover(|s| s.opacity(0.85))
        .active(|s| s.opacity(0.7))
        .child(toggle_knob(on))
}

/// The small switch drawn inside a chip or a row that is itself the click target. Same colours as [`toggle`].
pub fn switch(on: bool) -> Div {
    div()
        .w(px(28.))
        .h(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .p(px(2.))
        .rounded_full()
        .border_1()
        .when(on, |d| d.justify_end().bg(theme::accent()).border_color(theme::accent()))
        .when(!on, |d| d.border_color(theme::dim().opacity(0.6)))
        .child(div().size(px(10.)).rounded_full().bg(if on { theme::on_accent() } else { theme::dim() }))
}

/// A number with a minus and a plus beside it. `can` says whether each direction still has room; clicks go to
/// `on_step(up)`.
pub fn stepper<F>(id: &'static str, value: impl Into<SharedString>, can: (bool, bool), on_step: F) -> Div
where
    F: Fn(bool) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
{
    let side = |up: bool, enabled: bool| {
        let h = on_step(up);
        icon_button((id, up as usize), if up { "+" } else { "−" }, false).size(px(24.)).rounded(radius(6.)).when(!enabled, |d| d.opacity(0.4)).on_click(move |e, w, cx| h(e, w, cx))
    };
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(radius(8.))
        .bg(theme::bg())
        .border_1()
        .border_color(theme::border())
        .child(side(false, can.0))
        .child(div().min_w(px(56.)).px_1().flex().justify_center().text_xs().child(value.into()))
        .child(side(true, can.1))
}

/// The knob of a [`toggle`]: slides to its side with a soft ease, one short run per flip. Position
/// is an offset, so layout never changes. Off or with animations disabled it just sits at its side.
fn toggle_knob(on: bool) -> AnyElement {
    const TRAVEL: f32 = 14.;
    let knob = div().relative().size(px(14.)).rounded_full().bg(if on { theme::on_accent() } else { theme::dim() });
    if !ANIMATIONS.load(std::sync::atomic::Ordering::Relaxed) {
        return knob.left(px(if on { TRAVEL } else { 0. })).into_any_element();
    }
    knob.with_animation(if on { "knob-on" } else { "knob-off" }, Animation::new(Duration::from_millis(200)).with_easing(ease_out_quint()), move |el, d| {
        el.left(px(TRAVEL * if on { d } else { 1. - d }))
    })
    .into_any_element()
}

/// The square of a checkbox, ticked or not. The caller owns the state and the click.
pub fn check_box(on: bool) -> Div {
    div()
        .flex_none()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius(4.))
        .border_1()
        .when(on, |d| d.bg(theme::accent()).border_color(theme::accent()).child(glyph("✓", 11., theme::on_accent())))
        .when(!on, |d| d.border_color(theme::dim().opacity(0.6)))
}

/// A checkbox with its label; the whole row is the target. Attach `on_click` to flip it.
pub fn checkbox(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_1p5()
        .py_1()
        .rounded(radius(6.))
        .cursor_pointer()
        .text_sm()
        .hover(|s| s.bg(theme::hover_bg()))
        .active(|s| s.opacity(0.7))
        .child(check_box(on))
        .child(label.into())
}

/// The box around a one-line text input on a settings or dialog card.
pub fn field() -> Div {
    div().w_full().px_2().py_1().rounded(radius(8.)).bg(theme::bg()).border_1().border_color(theme::border())
}

/// Segmented control: `options` are (id, label, selected); `stretch` fills the width. Clicks go to `on_select(index)`.
pub fn segmented<F>(options: Vec<(&'static str, &'static str, bool)>, stretch: bool, on_select: F) -> Div
where
    F: Fn(usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>,
{
    div().flex().gap(px(2.)).p(px(2.)).rounded(radius(8.)).bg(theme::bg()).border_1().border_color(theme::border()).children(options.into_iter().enumerate().map(|(i, (id, l, on))| {
        let h = on_select(i);
        div()
            .id(id)
            .when(stretch, |d| d.flex_1().flex().justify_center())
            .px_3()
            .py(px(3.))
            .rounded(radius(6.))
            .cursor_pointer()
            .text_xs()
            .when(on, |d| d.bg(theme::surface()).text_color(theme::text()).font_weight(FontWeight::SEMIBOLD).shadow(theme::elevation(1)))
            .when(!on, |d| d.text_color(theme::dim()).hover(|s| s.text_color(theme::text())))
            .active(|s| s.opacity(0.7))
            .child(spaced_glyph(l, 14., if on { theme::text() } else { theme::dim() }))
            .on_click(move |e, w, cx| h(e, w, cx))
    }))
}

// ---- scrollbars ---------------------------------------------------------------------------------------------------

/// Width of the strip a scrollbar takes at the right edge of a scroll area.
pub const SCROLLBAR_W: f32 = 10.;

/// Something a scrollbar can drive. Offsets are positive downwards, `0..=max`.
pub trait ScrollSource: Clone + 'static {
    /// (current offset, maximum offset) from the last layout.
    fn metrics(&self) -> (Pixels, Pixels);
    fn set(&self, y: Pixels);
    /// Drag started (`true`) or ended. Lists freeze their measured height while dragging.
    fn drag(&self, _on: bool) {}
}

impl ScrollSource for ListState {
    fn metrics(&self) -> (Pixels, Pixels) {
        (-self.scroll_px_offset_for_scrollbar().y, self.max_offset_for_scrollbar().height)
    }
    fn set(&self, y: Pixels) {
        self.set_offset_from_scrollbar(point(px(0.), -y));
    }
    fn drag(&self, on: bool) {
        if on {
            self.scrollbar_drag_started()
        } else {
            self.scrollbar_drag_ended()
        }
    }
}

impl ScrollSource for ScrollHandle {
    fn metrics(&self) -> (Pixels, Pixels) {
        (-self.offset().y, self.max_offset().height)
    }
    fn set(&self, y: Pixels) {
        self.set_offset(point(self.offset().x, -y));
    }
}

thread_local! {
    /// The scrollbar being dragged (key, grab point inside the thumb). One mouse, so one drag at a time.
    static DRAG: std::cell::Cell<Option<(u64, Pixels)>> = const { std::cell::Cell::new(None) };
}

pub fn scroll_key(id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

/// Thumb (top, height) inside a track of height `track` for offset `off` of `max`; `None` when nothing scrolls.
pub fn thumb_geometry(track: Pixels, off: Pixels, max: Pixels) -> Option<(Pixels, Pixels)> {
    if max <= px(0.5) || track <= px(0.) {
        return None;
    }
    let h = (track * (track / (track + max))).max(px(24.)).min(track);
    let room = track - h;
    let top = if room > px(0.) { room * (off / max).clamp(0., 1.) } else { px(0.) };
    Some((top, h))
}

/// Offset for a thumb whose top is at `thumb_top` (inverse of [`thumb_geometry`]).
pub fn offset_for_thumb(track: Pixels, thumb_h: Pixels, thumb_top: Pixels, max: Pixels) -> Pixels {
    let room = track - thumb_h;
    if room <= px(0.) {
        return px(0.);
    }
    max * (thumb_top / room).clamp(0., 1.)
}

/// Overlay scrollbar for a scroll area: put it last inside a `relative()` parent that also holds the scrolling element.
/// Click the track to jump there, drag the thumb; the wheel still scrolls the content underneath.
pub fn scrollbar(id: &'static str, source: impl ScrollSource) -> impl IntoElement {
    let key = scroll_key(id);
    let s2 = source.clone();
    div().absolute().top_0().bottom_0().right_0().w(px(SCROLLBAR_W)).child(
        canvas(
            move |bounds, window, _| {
                let (_, max) = source.metrics();
                // No hitbox when nothing scrolls, so the strip never eats clicks meant for the content.
                (max > px(0.5)).then(|| window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll))
            },
            move |bounds, hitbox, window, cx| {
                let Some(hitbox) = hitbox else { return };
                let (off, max) = s2.metrics();
                let s = s2.clone();
                paint_scrollbar(key, bounds, &hitbox, off, max, std::rc::Rc::new(move |y, _: &mut Window, _: &mut App| s.set(y)), { let s = s2.clone(); std::rc::Rc::new(move |on| s.drag(on)) }, window, cx);
            },
        )
        .size_full(),
    )
}

/// Overlay scrollbar along the bottom of a sideways scroll area: put it last inside a `relative()` parent that also
/// holds the scrolling element. Draws nothing while the content fits.
pub fn hscrollbar(key: u64, handle: ScrollHandle) -> impl IntoElement {
    const H: f32 = 8.;
    let h2 = handle.clone();
    div().absolute().left_0().right_0().bottom_0().h(px(H)).child(
        canvas(
            move |bounds, window, _| (handle.max_offset().width > px(0.5)).then(|| window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll)),
            move |track, hitbox, window, _| {
                let Some(hitbox) = hitbox else { return };
                let (off, max) = (-h2.offset().x, h2.max_offset().width);
                let Some((left, w)) = thumb_geometry(track.size.width, off, max) else { return };
                let dragging = DRAG.get().is_some_and(|(k, _)| k == key);
                let hovered = hitbox.is_hovered(window);
                window.set_cursor_style(CursorStyle::Arrow, &hitbox);
                let h = if hovered || dragging { px(7.) } else { px(4.) };
                let alpha = if dragging { 0.75 } else if hovered { 0.55 } else { 0.3 };
                let thumb = Bounds::new(point(track.left() + left, track.bottom() - h), size(w, h));
                window.paint_quad(fill(thumb, theme::scrollbar().opacity(alpha)).corner_radii(h / 2.));

                let set = {
                    let s = h2.clone();
                    move |thumb_left: Pixels| s.set_offset(point(-offset_for_thumb(track.size.width, w, thumb_left, max), s.offset().y))
                };
                let (down, hb) = (set.clone(), hitbox.clone());
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hb.is_hovered(window) {
                        return;
                    }
                    let x = e.position.x - track.left();
                    let grab = if x >= left && x <= left + w {
                        x - left
                    } else {
                        down(x - w / 2.);
                        w / 2.
                    };
                    DRAG.set(Some((key, grab)));
                    cx.stop_propagation();
                    window.refresh();
                });
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| match DRAG.get() {
                    Some((k, grab)) if k == key => {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        if e.pressed_button != Some(MouseButton::Left) {
                            DRAG.set(None);
                        } else {
                            set(e.position.x - track.left() - grab);
                            cx.stop_propagation();
                        }
                        window.refresh();
                    }
                    _ if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) != hovered => window.refresh(),
                    _ => {}
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left && DRAG.get().is_some_and(|(k, _)| k == key) {
                        DRAG.set(None);
                        window.refresh();
                    }
                });
            },
        )
        .size_full(),
    )
}

/// Paint a scrollbar into `track` and wire its mouse handling (paint phase only). `set` scrolls to an offset.
#[allow(clippy::too_many_arguments)]
pub fn paint_scrollbar(
    key: u64,
    track: Bounds<Pixels>,
    hitbox: &Hitbox,
    off: Pixels,
    max: Pixels,
    set: std::rc::Rc<dyn Fn(Pixels, &mut Window, &mut App)>,
    on_drag: std::rc::Rc<dyn Fn(bool)>,
    window: &mut Window,
    _cx: &mut App,
) {
    let Some((top, h)) = thumb_geometry(track.size.height, off, max) else { return };
    let dragging = DRAG.get().is_some_and(|(k, _)| k == key);
    let hovered = hitbox.is_hovered(window);
    window.set_cursor_style(CursorStyle::Arrow, hitbox);
    if hovered || dragging {
        window.paint_quad(fill(Bounds::new(point(track.right() - px(SCROLLBAR_W), track.top()), size(px(SCROLLBAR_W), track.size.height)), theme::border().opacity(0.35)));
    }
    let w = if hovered || dragging { px(7.) } else { px(4.) };
    let alpha = if dragging { 0.75 } else if hovered { 0.55 } else { 0.3 };
    let thumb = Bounds::new(point(track.right() - w - px(2.), track.top() + top), size(w, h));
    window.paint_quad(fill(thumb, theme::scrollbar().opacity(alpha)).corner_radii(w / 2.));

    let tr = track;
    {
        let (set, on_drag) = (set.clone(), on_drag.clone());
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left || !hb.is_hovered(window) {
                return;
            }
            let y = e.position.y - tr.top();
            let grab = if y >= top && y <= top + h {
                y - top
            } else {
                // Track click: jump so the thumb centres on the pointer.
                set(offset_for_thumb(tr.size.height, h, y - h / 2., max), window, cx);
                h / 2.
            };
            DRAG.set(Some((key, grab)));
            on_drag(true);
            cx.stop_propagation();
            window.refresh();
        });
    }
    {
        let (set, on_drag) = (set.clone(), on_drag.clone());
        let hb = hitbox.clone();
        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
            match DRAG.get() {
                Some((k, grab)) if k == key => {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if e.pressed_button != Some(MouseButton::Left) {
                        DRAG.set(None);
                        on_drag(false);
                    } else {
                        set(offset_for_thumb(tr.size.height, h, e.position.y - tr.top() - grab, max), window, cx);
                        cx.stop_propagation();
                    }
                    window.refresh();
                }
                _ if phase == DispatchPhase::Bubble && hb.is_hovered(window) != hovered => window.refresh(),
                _ => {}
            }
        });
    }
    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
        if phase == DispatchPhase::Capture && e.button == MouseButton::Left && DRAG.get().is_some_and(|(k, _)| k == key) {
            DRAG.set(None);
            on_drag(false);
            window.refresh();
        }
    });
}

/// Tooltip body.
pub struct Tip(SharedString);

/// Widest a tooltip gets before its text wraps, and the most text it shows (more would not fit on screen).
const TIP_WIDTH: f32 = 480.;
const TIP_CHARS: usize = 2000;

impl Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let text: SharedString = match self.0.char_indices().nth(TIP_CHARS) {
            Some((i, _)) => format!("{}…", &self.0[..i]).into(),
            None => self.0.clone(),
        };
        // Tooltips are laid out with no width to wrap against, so long text needs an explicit one.
        let long = text.split('\n').any(|l| {
            let size = window.rem_size() * 0.75;
            let run = window.text_style().to_run(l.len());
            window.text_system().shape_line(l.to_owned().into(), size, &[run], None).width > gpui::px(TIP_WIDTH - 20.)
        });
        div()
            .debug_selector(|| "tip".into())
            .when(long, |d| d.w(px(TIP_WIDTH)))
            .px_2()
            .py_1()
            .rounded(radius(6.))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .shadow(theme::elevation(2))
            .font_family(SANS)
            .text_xs()
            .text_color(theme::text())
            .child(text)
    }
}

/// Builder for `.tooltip(...)` on any stateful element.
pub fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| Tip(text.into())).into()
}

/// [`tip`] for text built at runtime.
pub fn tip_owned(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in gpui's own `test` macro.
    use super::{ellipsis, offset_for_thumb, thumb_geometry};
    use gpui::{div, point, px, Context, IntoElement, Modifiers, ParentElement, Render, Styled, TestAppContext, Window};

    struct Narrow(&'static str);

    impl Render for Narrow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(div().w(px(60.)).child(ellipsis(self.0)))
        }
    }

    #[gpui::test]
    fn only_cut_text_shows_a_tooltip(cx: &mut TestAppContext) {
        for (text, cut) in [("a command far too long to fit in sixty pixels of width", true), ("ok", false)] {
            let (_, cx) = cx.add_window_view(|_, _| Narrow(text));
            cx.simulate_mouse_move(point(px(10.), px(5.)), None, Modifiers::default());
            cx.executor().advance_clock(std::time::Duration::from_secs(2));
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("tip").is_some(), cut, "{text}");
        }
    }

    #[test]
    fn scrollbar_thumb_geometry() {
        assert_eq!(thumb_geometry(px(400.), px(0.), px(0.)), None, "nothing to scroll, no thumb");
        // Content twice the viewport: half-height thumb, at the top, then at the bottom.
        assert_eq!(thumb_geometry(px(400.), px(0.), px(400.)), Some((px(0.), px(200.))));
        assert_eq!(thumb_geometry(px(400.), px(400.), px(400.)), Some((px(200.), px(200.))));
        // Huge content: the thumb keeps a grabbable minimum.
        let (_, h) = thumb_geometry(px(400.), px(0.), px(1_000_000.)).unwrap();
        assert_eq!(h, px(24.));
        // Dragging the thumb maps back to the offset it shows.
        for off in [0., 123., 400.] {
            let (top, h) = thumb_geometry(px(400.), px(off), px(400.)).unwrap();
            assert!((offset_for_thumb(px(400.), h, top, px(400.)) - px(off)).abs() < px(0.01));
        }
        assert_eq!(offset_for_thumb(px(400.), px(200.), px(-50.), px(400.)), px(0.), "clamped above");
        assert_eq!(offset_for_thumb(px(400.), px(200.), px(900.), px(400.)), px(400.), "clamped below");
    }
}
