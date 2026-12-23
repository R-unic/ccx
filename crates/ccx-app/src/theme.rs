//! Design tokens. One `Theme` struct, a dark and a light instance, and a process-wide current mode.
//! Call sites keep using the free functions (`theme::bg()` ...), which read the current theme, so switching is live
//! after a re-render. Original palette: soft, low-glare neutrals and a muted warm orange accent that blends gently into
//! a coral (`accent_2`) on the primary action, the brand mark and progress. Surfaces step in small
//! lightness deltas; borders are quiet; text is softened, not pure white.
//! Contrast floors (checked in tests): body, muted, accent and status text 4.5:1 on every surface.

use ccx_md::Token;
use crate::ui::px;
use gpui::{linear_color_stop, linear_gradient, point, rgb, rgba, Background, BoxShadow, Hsla};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::RwLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Dark,
    Light,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.to_ascii_lowercase().as_str() {
            "dark" => Some(Mode::Dark),
            "light" => Some(Mode::Light),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Dark => "dark",
            Mode::Light => "light",
        }
    }
}

/// Colours as 0xRRGGBB; `selection` is 0xRRGGBBAA.
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: u32,
    pub panel: u32,
    pub sidebar: u32,
    /// Raised surfaces: popovers, menus, modals, hovered cards.
    pub surface: u32,
    pub border: u32,
    pub text: u32,
    pub dim: u32,
    /// Per-element overrides (`ROLES`); `None` follows the role's parent token.
    pub roles: [Option<u32>; ROLE_COUNT],
    pub accent: u32,
    /// Second gradient stop after `accent`.
    pub accent_2: u32,
    /// Text drawn on the accent gradient.
    pub on_accent: u32,
    pub accent_bg: u32,
    /// The card behind your own messages; the accent tint unless a theme file sets it.
    pub user_bg: u32,
    pub code_bg: u32,
    pub inline_code_fg: u32,
    pub inline_code_bg: u32,
    pub link: u32,
    pub ok: u32,
    pub warn: u32,
    pub danger: u32,
    pub selection: u32,
    /// Shadow colour, 0xRRGGBBAA.
    pub shadow: u32,
    /// keyword, function, type, string, comment, number, property, punctuation
    pub syntax: [u32; 8],
}

/// Per-element colours: (key in theme.json, the token it follows until set). The first ten are text, the rest are
/// fills and lines.
pub const ROLES: [(&str, &str); ROLE_COUNT] = [
    ("chat_text", "text"),
    ("user_text", "text"),
    ("heading", "text"),
    ("code_text", "text"),
    ("thinking_text", "dim"),
    ("placeholder", "dim"),
    ("sidebar_text", "text"),
    ("sidebar_dim", "dim"),
    ("composer_text", "text"),
    ("tool_text", "dim"),
    ("chat_bg", "bg"),
    ("composer_bg", "panel"),
    ("card_bg", "panel"),
    ("tool_bg", "code_bg"),
    ("hover_bg", "hover"),
    ("selected_bg", "accent_bg"),
    ("composer_border", "border"),
    ("card_border", "border"),
    ("tool_border", "border"),
    ("code_border", "border"),
    ("sidebar_border", "border"),
    ("divider", "border"),
    ("scrollbar", "dim"),
];
pub const ROLE_COUNT: usize = 23;
/// Roles below this index are text colours (held to the contrast floor).
pub const TEXT_ROLES: usize = 10;

pub const DARK: Theme = Theme {
    bg: 0x1c1b20,
    panel: 0x222127,
    sidebar: 0x19181d,
    surface: 0x28272e,
    border: 0x3b3943,
    text: 0xc6c2cc,
    dim: 0x9f9ba8,
    accent: 0xe0956a,
    accent_2: 0xd98074,
    on_accent: 0x1d130e,
    accent_bg: 0x332722,
    user_bg: 0x332722,
    code_bg: 0x18171b,
    inline_code_fg: 0xe2ad8d,
    inline_code_bg: 0x29282e,
    link: 0x8fb3df,
    ok: 0x86bf99,
    warn: 0xd6b46e,
    danger: 0xdf8c90,
    selection: 0xe0956a40,
    shadow: 0x00000052,
    roles: [None; ROLE_COUNT],
    syntax: [0xb7a1dc, 0x8aaed9, 0xd5b97f, 0xa6c7a4, 0x75717e, 0xdca184, 0x8fc3cd, 0xa29eab],
};

pub const LIGHT: Theme = Theme {
    bg: 0xf7f6f2,
    // Cards are lighter than the page, like paper on a desk; the sidebar is the one surface that is darker.
    panel: 0xfdfcfa,
    sidebar: 0xf0eee9,
    surface: 0xffffff,
    border: 0xdcd8d0,
    text: 0x3b3941,
    dim: 0x5f5c66,
    accent: 0xa5522a,
    accent_2: 0xa44a49,
    on_accent: 0xffffff,
    accent_bg: 0xf5e7de,
    user_bg: 0xf5e7de,
    code_bg: 0xf3f1ec,
    inline_code_fg: 0x9a4a22,
    inline_code_bg: 0xeae6df,
    link: 0x2f62a3,
    ok: 0x2f7448,
    warn: 0x83611a,
    danger: 0xae3d40,
    selection: 0xa5522a30,
    shadow: 0x1e1a2812,
    roles: [None; ROLE_COUNT],
    syntax: [0x7445a0, 0x2b5aa3, 0x80590a, 0x37723f, 0x7d7a84, 0xa24e28, 0x1f6c7e, 0x5f5c66],
};

static MODE: AtomicU8 = AtomicU8::new(0);

pub fn set_mode(m: Mode) {
    MODE.store(m as u8, Ordering::Relaxed);
}

pub fn mode() -> Mode {
    if MODE.load(Ordering::Relaxed) == 0 { Mode::Dark } else { Mode::Light }
}

/// The user's theme (`theme_file.rs`): [dark, light], resolved from `theme.json`. `None` = the built-in palettes.
static CUSTOM: RwLock<Option<[Theme; 2]>> = RwLock::new(None);

pub fn set_custom(t: Option<[Theme; 2]>) {
    if let Ok(mut g) = CUSTOM.write() {
        *g = t;
    }
}

pub fn current() -> Theme {
    let m = mode();
    if let Some(c) = CUSTOM.read().ok().and_then(|g| *g) {
        return c[m as usize];
    }
    match m {
        Mode::Dark => DARK,
        Mode::Light => LIGHT,
    }
}

fn c(v: u32) -> Hsla {
    rgb(v).into()
}

pub fn bg() -> Hsla { c(current().bg) }
pub fn panel() -> Hsla { c(current().panel) }
pub fn sidebar() -> Hsla { c(current().sidebar) }
pub fn surface() -> Hsla { c(current().surface) }
pub fn border() -> Hsla { c(current().border) }
pub fn text() -> Hsla { c(current().text) }
pub fn dim() -> Hsla { c(current().dim) }
pub fn accent() -> Hsla { c(current().accent) }
pub fn accent_2() -> Hsla { c(current().accent_2) }
pub fn on_accent() -> Hsla { c(current().on_accent) }
pub fn accent_bg() -> Hsla { c(current().accent_bg) }
pub fn user_bg() -> Hsla { c(current().user_bg) }
pub fn code_bg() -> Hsla { c(current().code_bg) }
pub fn inline_code_fg() -> Hsla { c(current().inline_code_fg) }
pub fn inline_code_bg() -> Hsla { c(current().inline_code_bg) }
pub fn link() -> Hsla { c(current().link) }
pub fn ok() -> Hsla { c(current().ok) }
pub fn warn() -> Hsla { c(current().warn) }
pub fn danger() -> Hsla { c(current().danger) }
/// A token by name (the parents named in `ROLES`).
pub fn base(t: &Theme, name: &str) -> u32 {
    match name {
        "text" => t.text,
        "dim" => t.dim,
        "bg" => t.bg,
        "panel" => t.panel,
        "code_bg" => t.code_bg,
        "accent_bg" => t.accent_bg,
        _ => t.border,
        "hover" => hover_of(t),
    }
}

/// The colour of role `i`: the file's value, else its parent token.
/// One hover fill that shows on the page, on cards and in menus alike: the surface nudged towards the text, or in a
/// light theme towards the border, which keeps the palette's warmth where the text would grey it.
fn hover_of(t: &Theme) -> u32 {
    let light = (t.surface >> 8) & 0xff > 0x80;
    let (to, pct) = if light { (t.border, 55) } else { (t.text, 4) };
    let ch = |s: u32| {
        let (a, b) = ((t.surface >> s & 0xff) as i32, (to >> s & 0xff) as i32);
        ((a + (b - a) * pct / 100) as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

pub fn role_value(t: &Theme, i: usize) -> u32 {
    t.roles[i].unwrap_or_else(|| base(t, ROLES[i].1))
}

fn role(i: usize) -> Hsla {
    c(role_value(&current(), i))
}
pub fn chat_text() -> Hsla { role(0) }
pub fn user_text() -> Hsla { role(1) }
pub fn heading() -> Hsla { role(2) }
pub fn code_text() -> Hsla { role(3) }
pub fn thinking_text() -> Hsla { role(4) }
pub fn placeholder() -> Hsla { role(5) }
pub fn sidebar_text() -> Hsla { role(6) }
pub fn sidebar_dim() -> Hsla { role(7) }
pub fn composer_text() -> Hsla { role(8) }
pub fn tool_text() -> Hsla { role(9) }
pub fn chat_bg() -> Hsla { role(10) }
pub fn composer_bg() -> Hsla { role(11) }
pub fn card_bg() -> Hsla { role(12) }
pub fn tool_bg() -> Hsla { role(13) }
pub fn hover_bg() -> Hsla { role(14) }
pub fn selected_bg() -> Hsla { role(15) }
pub fn composer_border() -> Hsla { role(16) }
pub fn card_border() -> Hsla { role(17) }
pub fn tool_border() -> Hsla { role(18) }
pub fn code_border() -> Hsla { role(19) }
pub fn sidebar_border() -> Hsla { role(20) }
pub fn divider() -> Hsla { role(21) }
pub fn scrollbar() -> Hsla { role(22) }

pub fn selection() -> Hsla { rgba(current().selection).into() }
pub fn shadow_color() -> Hsla { rgba(current().shadow).into() }

/// The brand gradient (accent -> accent_2). `angle` in degrees, 0 = towards the top, clockwise.
pub fn gradient(angle: f32) -> Background {
    linear_gradient(angle, linear_color_stop(accent(), 0.0), linear_color_stop(accent_2(), 1.0))
}

/// Any two-colour gradient (for status strips and bars).
pub fn gradient_of(angle: f32, a: Hsla, b: Hsla) -> Background {
    linear_gradient(angle, linear_color_stop(a, 0.0), linear_color_stop(b, 1.0))
}

/// Soft drop shadow for raised surfaces; `level` 1 (cards) to 3 (modals).
/// What a dialog lays over the window behind it.
pub fn scrim() -> Hsla {
    gpui::black().opacity(if mode() == Mode::Dark { 0.5 } else { 0.22 })
}

pub fn elevation(level: u8) -> Vec<BoxShadow> {
    let base = shadow_color();
    let (y, blur, a) = match level {
        0 | 1 => (1., 3., 0.5),
        2 => (4., 12., 0.7),
        _ => (12., 32., 1.0),
    };
    vec![BoxShadow { color: base.opacity(base.a * a), offset: point(px(0.), px(y)), blur_radius: px(blur), spread_radius: px(0.) }]
}


/// A soft accent halo (no offset) for focused or primary things. `strength` 0..1 scales the opacity; it is a static
/// shadow, so it costs nothing while nothing changes.
pub fn glow(strength: f32) -> Vec<BoxShadow> {
    vec![BoxShadow { color: accent().opacity(0.14 * strength.clamp(0., 1.)), offset: point(px(0.), px(0.)), blur_radius: px(10.), spread_radius: px(0.) }]
}

/// A glow under a drop shadow, for the focused composer.
pub fn glow_lifted(strength: f32) -> Vec<BoxShadow> {
    let mut v = elevation(2);
    v.extend(glow(strength));
    v
}

pub fn token(t: Token) -> Hsla {
    let (s, cur) = (current().syntax, current());
    c(match t {
        Token::Keyword => s[0],
        Token::Function => s[1],
        Token::Type => s[2],
        Token::String => s[3],
        Token::Comment => s[4],
        Token::Number | Token::Constant => s[5],
        Token::Property | Token::Operator => s[6],
        Token::Punctuation => s[7],
        Token::Variable => cur.text,
        Token::Tag => cur.danger,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lum(v: u32) -> f64 {
        let ch = |s: u32| {
            let x = f64::from(s & 0xff) / 255.0;
            if x <= 0.03928 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(v >> 16) + 0.7152 * ch(v >> 8) + 0.0722 * ch(v)
    }

    pub fn ratio(a: u32, b: u32) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn contrast_floors_hold_for_both_themes() {
        for (name, t) in [("dark", &DARK), ("light", &LIGHT)] {
            for (surface_name, surface) in [("bg", t.bg), ("panel", t.panel), ("sidebar", t.sidebar), ("surface", t.surface), ("user_bg", t.user_bg)] {
                for (fg_name, fg, floor) in [
                    ("text", t.text, 4.5),
                    ("dim", t.dim, 4.5),
                    ("accent", t.accent, 4.5),
                    ("link", t.link, 4.5),
                    ("ok", t.ok, 4.5),
                    ("warn", t.warn, 4.5),
                    ("danger", t.danger, 4.5),
                ] {
                    let r = ratio(fg, surface);
                    assert!(r >= floor, "{name}: {fg_name} on {surface_name} is {r:.2}, floor {floor}");
                }
            }
            for (i, s) in t.syntax.iter().enumerate() {
                let floor = if i == 4 { 3.0 } else { 4.5 }; // comments may be quieter
                let r = ratio(*s, t.code_bg);
                assert!(r >= floor, "{name}: syntax[{i}] on code_bg is {r:.2}");
            }
            assert!(ratio(t.inline_code_fg, t.inline_code_bg) >= 4.5, "{name}: inline code");
            assert!(ratio(t.accent, t.accent_bg) >= 4.5, "{name}: accent on accent_bg");
            assert!(ratio(t.text, t.accent_bg) >= 4.5, "{name}: text on accent_bg");
            for (stop, v) in [("accent", t.accent), ("accent_2", t.accent_2)] {
                let r = ratio(t.on_accent, v);
                assert!(r >= 4.5, "{name}: on_accent on {stop} is {r:.2}");
            }
        }
    }

    /// Surfaces must step gently: bg -> panel stays a small lightness change, not a jump.
    /// A hover fill equal to the thing under it is no hover at all.
    #[test]
    fn hover_shows_on_every_surface() {
        for t in [&DARK, &LIGHT] {
            for s in [t.bg, t.panel, t.sidebar, t.surface] {
                assert!(ratio(hover_of(t), s) >= 1.02, "{:06x} on {s:06x}", hover_of(t));
            }
            for fg in [t.text, t.dim] {
                assert!(ratio(fg, hover_of(t)) >= 4.5);
            }
        }
    }

    #[test]
    fn surfaces_step_gently() {
        for t in [&DARK, &LIGHT] {
            assert!(ratio(t.bg, t.panel) < 1.25 && ratio(t.bg, t.border) < 1.6);
        }
    }
}
