//! The user's theme: `%APPDATA%\ccx\theme.json`, applied live. Claude can write it ("make my theme pink") and so can
//! the Appearance page.
//!
//! ```json
//! { "accent": "#ec6fa8", "dark": { "bg": "#1a1418" }, "light": { "bg": "pink" } }
//! ```
//!
//! `"allow_low_contrast": true` switches the readability pass off, so every colour is used exactly as written (also
//! settable per mode). Locked `ok`/`warn`/`danger` still stay readable.
//!
//! Per-element keys (see `theme::ROLES`), each following its parent token until set: text (`chat_text`, `user_text`,
//! `heading`, `code_text`, `thinking_text`, `placeholder`, `sidebar_text`, `sidebar_dim`, `composer_text`,
//! `tool_text`), fills (`chat_bg`, `composer_bg`, `card_bg`, `tool_bg`, `hover_bg`, `selected_bg`) and lines
//! (`composer_border`, `card_border`, `tool_border`, `code_border`, `sidebar_border`, `divider`, `scrollbar`),
//! e.g. `{ "chat_text": "pink", "composer_border": "#ec6fa8" }`.
//!
//! Top-level colours apply to both modes; `dark` / `light` sections to one. Colours are `#rrggbb`, `#rgb` or a plain
//! name. Giving only `accent` (and/or `bg`) is enough: the rest of the palette is derived from it. The result is
//! always pushed through the same contrast floors the built-in themes meet (text 4.5:1, accent 3:1, ...), by moving
//! lightness, so no file can make text unreadable. `ok`, `warn` and `danger` cannot be changed: a restyle must never
//! make a permission card look harmless.

use crate::theme::{self, Theme, DARK, LIGHT};
use serde_json::{Map, Value};
use std::path::PathBuf;
use std::sync::Mutex;

/// Colours a file may set.
const FIELDS: [&str; 18] = [
    "bg", "panel", "sidebar", "surface", "border", "text", "dim", "accent", "accent_2", "on_accent", "accent_bg", "user_bg", "code_bg", "inline_code_fg", "inline_code_bg", "link", "selection", "shadow"
];
/// `true` stops the contrast pass from touching the file's colours (top level, or inside `dark` / `light`).
const LOW_CONTRAST: &str = "allow_low_contrast";
/// Named in the file but never applied.
const LOCKED: [&str; 3] = ["ok", "warn", "danger"];

const NAMES: [(&str, u32); 19] = [
    ("pink", 0xf7a8c9),
    ("hot pink", 0xff2d95),
    ("hotpink", 0xff2d95),
    ("coral", 0xf47c6c),
    ("rose", 0xf06680),
    ("indigo", 0x7c86f0),
    ("lime", 0x9ccc4a),
    ("slate", 0x8c9bb0),
    ("red", 0xe0605e),
    ("orange", 0xe0956a),
    ("yellow", 0xd9b44a),
    ("green", 0x5fb878),
    ("teal", 0x3fb5a8),
    ("cyan", 0x45b4d8),
    ("blue", 0x5b9be0),
    ("purple", 0x9b7be0),
    ("magenta", 0xd05fc8),
    ("white", 0xf2f2f2),
    ("black", 0x101010),
];

/// Accent presets for Settings > Appearance, in display order.
pub const PRESETS: [(&str, u32); 16] = [
    ("Orange", 0xe0956a),
    ("Coral", 0xf47c6c),
    ("Red", 0xe0605e),
    ("Rose", 0xf06680),
    ("Hot pink", 0xff2d95),
    ("Pink", 0xf7a8c9),
    ("Magenta", 0xd05fc8),
    ("Purple", 0x9b7be0),
    ("Indigo", 0x7c86f0),
    ("Blue", 0x5b9be0),
    ("Cyan", 0x45b4d8),
    ("Teal", 0x3fb5a8),
    ("Green", 0x5fb878),
    ("Lime", 0x9ccc4a),
    ("Yellow", 0xd9b44a),
    ("Slate", 0x8c9bb0),
];

static ACCENT: Mutex<Option<u32>> = Mutex::new(None);
static LOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the file has the top-level `allow_low_contrast: true` (for the Appearance toggle).
pub fn low_contrast() -> bool {
    LOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// `%APPDATA%\ccx\theme.json`.
pub fn path() -> Option<PathBuf> {
    crate::settings::Settings::path().and_then(|p| p.parent().map(|d| d.join("theme.json")))
}

/// The top-level accent in the file, if any (for the Appearance page's selected swatch).
pub fn accent() -> Option<u32> {
    ACCENT.lock().ok().and_then(|g| *g)
}

pub fn parse_color(s: &str) -> Option<u32> {
    let s = s.trim().to_ascii_lowercase();
    if let Some((_, v)) = NAMES.iter().find(|(n, _)| *n == s) {
        return Some(*v);
    }
    let h = s.strip_prefix('#').unwrap_or(&s);
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match h.len() {
        6 => u32::from_str_radix(h, 16).ok(),
        3 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 15, (v >> 4) & 15, v & 15);
            Some((r * 17) << 16 | (g * 17) << 8 | b * 17)
        }
        _ => None,
    }
}

// ---- colour maths ---------------------------------------------------------------------------------------------------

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

fn to_hsl(v: u32) -> (f64, f64, f64) {
    let (r, g, b) = (f64::from(v >> 16 & 255) / 255.0, f64::from(v >> 8 & 255) / 255.0, f64::from(v & 255) / 255.0);
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let l = (mx + mn) / 2.0;
    if mx == mn {
        return (0.0, 0.0, l);
    }
    let d = mx - mn;
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let h = if mx == r { (g - b) / d + if g < b { 6.0 } else { 0.0 } } else if mx == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
    (h * 60.0, s, l)
}

fn from_hsl(h: f64, s: f64, l: f64) -> u32 {
    let (h, s, l) = (h.rem_euclid(360.0) / 360.0, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0));
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let f = |mut t: f64| {
        t = t.rem_euclid(1.0);
        let v = if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t } else if t < 0.5 { q } else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 } else { p };
        (v * 255.0).round() as u32
    };
    f(h + 1.0 / 3.0) << 16 | f(h) << 8 | f(h - 1.0 / 3.0)
}

fn mix(a: u32, b: u32, t: f64) -> u32 {
    let ch = |s: u32| (f64::from(a >> s & 255) * (1.0 - t) + f64::from(b >> s & 255) * t).round() as u32;
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

/// Move `fg`'s lightness away from the surfaces until it reaches `floor` against every one of them (or runs out of
/// range). Returns whether it had to change.
fn fix_raw(fg: &mut u32, surfaces: &[u32], floor: f64) -> bool {
    let worst = |c: u32| surfaces.iter().map(|s| ratio(c, *s)).fold(f64::MAX, f64::min);
    if worst(*fg) >= floor {
        return false;
    }
    let (h, s, l0) = to_hsl(*fg);
    // Try lightening and darkening; keep the first that reaches the floor, else whichever got closest.
    let walk = |up: bool| {
        let mut l = l0;
        let mut c = *fg;
        for _ in 0..60 {
            l += if up { 0.02 } else { -0.02 };
            c = from_hsl(h, s, l);
            if worst(c) >= floor || !(0.0..=1.0).contains(&l) {
                break;
            }
        }
        c
    };
    let (up, down) = (walk(true), walk(false));
    let start = *fg;
    *fg = if worst(up) >= floor && (worst(down) < floor || (l0 - to_hsl(up).2).abs() <= (l0 - to_hsl(down).2).abs()) {
        up
    } else if worst(down) >= floor {
        down
    } else if worst(up) >= worst(down) {
        up
    } else {
        down
    };
    *fg != start
}

// ---- resolving ------------------------------------------------------------------------------------------------------

fn field_mut<'a>(t: &'a mut Theme, name: &str) -> Option<&'a mut u32> {
    Some(match name {
        "bg" => &mut t.bg,
        "panel" => &mut t.panel,
        "sidebar" => &mut t.sidebar,
        "surface" => &mut t.surface,
        "border" => &mut t.border,
        "text" => &mut t.text,
        "dim" => &mut t.dim,
        "accent" => &mut t.accent,
        "accent_2" => &mut t.accent_2,
        "on_accent" => &mut t.on_accent,
        "accent_bg" => &mut t.accent_bg,
        "user_bg" => &mut t.user_bg,
        "code_bg" => &mut t.code_bg,
        "inline_code_fg" => &mut t.inline_code_fg,
        "inline_code_bg" => &mut t.inline_code_bg,
        "link" => &mut t.link,
        _ => return None,
    })
}

/// Build one mode's theme from the built-in `base` and the file's colours. Anything not given is derived; returns the
/// notes about contrast adjustments.
pub fn resolve(base: Theme, light: bool, set: &[(String, u32)]) -> (Theme, Vec<String>) {
    let mut t = base;
    let given = |n: &str| set.iter().any(|(k, _)| k == n);
    let get = |n: &str| set.iter().find(|(k, _)| k == n).map(|(_, v)| *v);
    let mut notes = Vec::new();

    // A new background re-bases every surface, keeping each one's step from the old background.
    if let Some(bg) = get("bg") {
        let (h, s, l) = to_hsl(bg);
        let l0 = to_hsl(base.bg).2;
        let shift = |old: u32| from_hsl(h, s, l + (to_hsl(old).2 - l0));
        t.bg = bg;
        (t.panel, t.sidebar, t.surface, t.border, t.code_bg, t.inline_code_bg) = (shift(base.panel), shift(base.sidebar), shift(base.surface), shift(base.border), shift(base.code_bg), shift(base.inline_code_bg));
    }
    // A new accent re-derives everything that is a blend of it.
    if let Some(a) = get("accent") {
        let (h, s, l) = to_hsl(a);
        t.accent = a;
        t.accent_2 = from_hsl(h - 14.0, s, l - 0.02);
        t.inline_code_fg = mix(a, t.text, 0.3);
        t.selection = a << 8 | if light { 0x30 } else { 0x40 };
    }
    if given("bg") || given("accent") {
        t.accent_bg = mix(t.panel, t.accent, 0.12);
    }
    for (k, v) in set {
        if let Some(f) = field_mut(&mut t, k) {
            *f = *v;
        } else if k == "selection" {
            t.selection = *v << 8 | 0x40;
        } else if k == "shadow" {
            t.shadow = *v << 8 | if light { 0x12 } else { 0x52 };
        }
    }
    if !given("user_bg") {
        t.user_bg = t.accent_bg;
    }
    for (i, (name, _)) in theme::ROLES.iter().enumerate() {
        if let Some(v) = get(name) {
            t.roles[i] = Some(v);
        }
    }
    if given("accent") && !given("on_accent") {
        t.on_accent = 0x1d130e; // settled by the contrast pass below
    }

    // Contrast floors. `allow_low_contrast` lets the file's colours through exactly as written.
    let lenient = given("allow_low_contrast");
    let fix = |fg: &mut u32, surfaces: &[u32], floor: f64| !lenient && fix_raw(fg, surfaces, floor);
    let surfaces = [t.bg, t.panel, t.sidebar, t.surface, t.user_bg];
    let mut adjusted: Vec<&str> = Vec::new();
    macro_rules! floor {
        ($name:literal, $field:ident, $against:expr, $min:expr) => {
            if fix(&mut t.$field, $against, $min) {
                adjusted.push($name);
            }
        };
    }
    // Text and the accent must also read on the tinted accent_bg, so it is part of their set (one pass, one direction).
    let with_accent_bg = [t.bg, t.panel, t.sidebar, t.surface, t.user_bg, t.accent_bg];
    floor!("text", text, &with_accent_bg, 4.5);
    floor!("dim", dim, &surfaces, 4.5);
    floor!("link", link, &surfaces, 4.5);
    floor!("accent", accent, &with_accent_bg, 3.0);
    // Per-element text must read on every surface and on any fill the file recoloured; code and tool text on theirs.
    let mut fills: Vec<u32> = with_accent_bg.to_vec();
    for (i, (name, _)) in theme::ROLES.iter().enumerate().skip(theme::TEXT_ROLES) {
        if i < 16 && name.ends_with("_bg") && t.roles[i].is_some() {
            fills.push(theme::role_value(&t, i));
        }
    }
    for (i, (name, _)) in theme::ROLES.iter().enumerate().take(theme::TEXT_ROLES) {
        let mut v = theme::role_value(&t, i);
        let against: Vec<u32> = match *name {
            "code_text" => vec![t.code_bg],
            "tool_text" => vec![theme::role_value(&t, 13)],
            _ => fills.clone(),
        };
        // Code and tool text sit on fills no other floor covers, so they are checked even when left at their default.
        let always = matches!(*name, "code_text" | "tool_text");
        if (always || t.roles[i].is_some()) && fix(&mut v, &against, 4.5) {
            t.roles[i] = Some(v);
            adjusted.push(name);
        }
    }
    let code = [t.code_bg];
    for (i, s) in t.syntax.iter_mut().enumerate() {
        fix(s, &code, if i == 4 { 3.0 } else { 4.5 });
    }
    let inline = [t.inline_code_bg];
    floor!("inline code", inline_code_fg, &inline, 4.5);
    for (name, fg) in [("ok", &mut t.ok), ("warn", &mut t.warn), ("danger", &mut t.danger)] {
        // Locked hues, but still readable on a recoloured background.
        if fix_raw(fg, &surfaces, 3.0) {
            adjusted.push(name);
        }
    }
    if !(lenient && given("on_accent")) && (ratio(t.on_accent, t.accent) < 4.5 || ratio(t.on_accent, t.accent_2) < 4.5) {
        let score = |fg: u32, t: &Theme| ratio(fg, t.accent).min(ratio(fg, t.accent_2));
        let best = |t: &Theme| [0x1d130e, 0x000000, 0xffffff].into_iter().max_by(|a, b| score(*a, t).total_cmp(&score(*b, t))).unwrap_or(0xffffff);
        t.on_accent = best(&t);
        if score(t.on_accent, &t) < 4.5 {
            t.accent_2 = t.accent; // a flat accent always has a readable label
            t.on_accent = best(&t);
        }
    }
    adjusted.dedup();
    if !adjusted.is_empty() {
        notes.push(format!("{}: lightness adjusted to keep text readable ({})", if light { "light" } else { "dark" }, adjusted.join(", ")));
    }
    (t, notes)
}

/// Parse the file into per-mode colour lists (dark, light) plus warnings about what was ignored.
pub fn parse(text: &str) -> Result<([Vec<(String, u32)>; 2], Vec<String>), String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("theme.json is not valid JSON: {e}"))?;
    let obj = v.as_object().ok_or("theme.json must be a JSON object")?;
    let mut sets: [Vec<(String, u32)>; 2] = [Vec::new(), Vec::new()];
    let mut warn = Vec::new();
    let put = |sets: &mut [Vec<(String, u32)>; 2], modes: &[usize], k: &str, v: &Value, warn: &mut Vec<String>| {
        if k == LOW_CONTRAST {
            match v.as_bool() {
                Some(on) => {
                    for m in modes {
                        sets[*m].retain(|(n, _)| n != k);
                        if on {
                            sets[*m].push((k.to_owned(), 1));
                        }
                    }
                }
                None => warn.push(format!("`{k}` must be true or false")),
            }
            return;
        }
        if LOCKED.contains(&k) {
            warn.push(format!("`{k}` is fixed and was ignored"));
            return;
        }
        if !FIELDS.contains(&k) && !theme::ROLES.iter().any(|(n, _)| *n == k) {
            warn.push(format!("unknown key `{k}` ignored"));
            return;
        }
        match v.as_str().and_then(parse_color) {
            Some(c) => {
                for m in modes {
                    sets[*m].retain(|(n, _)| n != k);
                    sets[*m].push((k.to_owned(), c));
                }
            }
            None => warn.push(format!("`{k}`: not a colour (use #rrggbb)")),
        }
    };
    for (k, val) in obj {
        match (k.as_str(), val) {
            ("dark" | "light", Value::Object(o)) => {
                let m = usize::from(k == "light");
                for (k2, v2) in o {
                    put(&mut sets, &[m], k2, v2, &mut warn);
                }
            }
            ("version", _) => {}
            _ => put(&mut sets, &[0, 1], k, val, &mut warn),
        }
    }
    Ok((sets, warn))
}

/// Resolve a whole file to `[dark, light]` themes (`None` for a mode the file does not touch) and notes.
pub fn resolve_text(text: &str) -> Result<(Option<[Theme; 2]>, Option<u32>, Vec<String>), String> {
    let (sets, mut notes) = parse(text)?;
    if sets[0].is_empty() && sets[1].is_empty() {
        return Ok((None, None, notes));
    }
    let (d, n1) = resolve(DARK, false, &sets[0]);
    let (l, n2) = resolve(LIGHT, true, &sets[1]);
    notes.extend(n1);
    notes.extend(n2);
    let accent = sets[0].iter().find(|(k, _)| k == "accent").map(|(_, v)| *v);
    Ok((Some([d, l]), accent, notes))
}

/// Read the file and apply it. A missing file means the built-in themes. A broken file leaves the current theme alone.
pub fn reload() -> Result<Vec<String>, String> {
    let Some(p) = path() else { return Ok(vec![]) };
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            theme::set_custom(None);
            set_accent(None);
            LOW.store(false, std::sync::atomic::Ordering::Relaxed);
            return Ok(vec![]);
        }
        Err(e) => return Err(format!("could not read theme.json: {e}")),
    };
    let (custom, accent, notes) = resolve_text(&text)?;
    theme::set_custom(custom);
    set_accent(accent);
    LOW.store(serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok().and_then(|v| v.get(LOW_CONTRAST).and_then(Value::as_bool)).unwrap_or(false), std::sync::atomic::Ordering::Relaxed);
    Ok(notes)
}

fn set_accent(a: Option<u32>) {
    if let Ok(mut g) = ACCENT.lock() {
        *g = a;
    }
}

/// The file as an object to change: empty when there is none. One that does not parse is never rewritten, or the
/// user's colours would be lost to a stray comma.
fn read_object(p: &std::path::Path) -> Result<Map<String, Value>, String> {
    let text = match std::fs::read_to_string(p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(format!("could not read theme.json: {e}")),
    };
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str(text).map_err(|e| format!("theme.json is not valid JSON ({e}); not changed."))
}

/// Settings > Appearance: set (or with `None` clear) the top-level accent in the file, keeping everything else.
pub fn write_accent(accent: Option<u32>) -> Result<(), String> {
    let p = path().ok_or("no data folder")?;
    let mut obj = read_object(&p)?;
    obj.remove("accent");
    obj.remove("accent_2");
    if let Some(a) = accent {
        obj.insert("accent".into(), Value::from(format!("#{a:06x}")));
    }
    if obj.is_empty() {
        return reset();
    }
    write_atomic(&p, &serde_json::to_vec_pretty(&Value::Object(obj)).unwrap_or_default())
}

/// Settings > Appearance: turn `allow_low_contrast` on or off at the top level, keeping everything else.
pub fn write_low_contrast(on: bool) -> Result<(), String> {
    let p = path().ok_or("no data folder")?;
    let mut obj = read_object(&p)?;
    obj.remove(LOW_CONTRAST);
    if on {
        obj.insert(LOW_CONTRAST.into(), Value::Bool(true));
    }
    if obj.is_empty() {
        return reset();
    }
    write_atomic(&p, &serde_json::to_vec_pretty(&Value::Object(obj)).unwrap_or_default())
}

/// Delete the file: back to the built-in themes.
pub fn reset() -> Result<(), String> {
    let p = path().ok_or("no data folder")?;
    match std::fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not remove theme.json: {e}")),
    }
}

fn write_atomic(p: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, p)).map_err(|e| format!("could not write theme.json: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marked_file_is_read_and_a_broken_one_is_never_rewritten() {
        let marked = "\u{feff}{\"accent\":\"#ff0080\",\"allow_low_contrast\":true}";
        assert!(resolve_text(marked).unwrap().1.is_some());
        assert_eq!(crate::settings::Settings::from_bytes("\u{feff}{\"width\":1111}".as_bytes()).width, crate::settings::Settings::from_bytes(b"{\"width\":1111}").width);
        assert_ne!(crate::settings::Settings::from_bytes("\u{feff}{\"width\":1111}".as_bytes()), crate::settings::Settings::default());
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("theme.json");
        assert!(read_object(&p).unwrap().is_empty());
        std::fs::write(&p, marked).unwrap();
        assert_eq!(read_object(&p).unwrap().len(), 2);
        std::fs::write(&p, "{\"accent\":\"#ff0080\",}").unwrap();
        assert!(read_object(&p).unwrap_err().contains("not changed"));
    }

    fn check(t: &Theme, name: &str) {
        for (sn, s) in [("bg", t.bg), ("panel", t.panel), ("sidebar", t.sidebar), ("surface", t.surface), ("user_bg", t.user_bg)] {
            for (fn_, fg, floor) in [("text", t.text, 4.5), ("dim", t.dim, 4.5), ("accent", t.accent, 3.0), ("link", t.link, 4.5), ("ok", t.ok, 3.0), ("warn", t.warn, 3.0), ("danger", t.danger, 3.0)] {
                assert!(ratio(fg, s) >= floor, "{name}: {fn_} on {sn} is {:.2}", ratio(fg, s));
            }
        }
        for i in 0..theme::TEXT_ROLES {
            if theme::ROLES[i].0 == "code_text" {
                assert!(ratio(theme::role_value(t, i), t.code_bg) >= 4.5, "{name}: code_text");
            } else if theme::ROLES[i].0 != "tool_text" {
                assert!(ratio(theme::role_value(t, i), t.bg) >= 4.5, "{name}: {}", theme::ROLES[i].0);
            }
        }
        assert!(ratio(t.on_accent, t.accent) >= 4.5, "{name}: on_accent/accent {:.2}", ratio(t.on_accent, t.accent));
        assert!(ratio(t.on_accent, t.accent_2) >= 4.5, "{name}: on_accent/accent_2 {:.2}", ratio(t.on_accent, t.accent_2));
        assert!(ratio(t.inline_code_fg, t.inline_code_bg) >= 4.5, "{name}: inline code");
    }

    #[test]
    fn colours_parse() {
        assert_eq!(parse_color("#ff0080"), Some(0xff0080));
        assert_eq!(parse_color("f08"), Some(0xff0088));
        assert_eq!(parse_color("Pink"), Some(0xf7a8c9));
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("zzz"), None);
    }

    #[test]
    fn any_accent_and_background_meet_the_floors() {
        let mut n = 0u32;
        for a in (0..=0xffffffu32).step_by(0x0f2d1b) {
            for bg in [0x000000, 0x1c1b20, 0x808080, 0xf7f6f3, 0xffffff, 0xff00ff] {
                let set = vec![("accent".to_owned(), a), ("bg".to_owned(), bg)];
                for (base, light) in [(DARK, false), (LIGHT, true)] {
                    let (t, _) = resolve(base, light, &set);
                    check(&t, &format!("accent {a:06x} bg {bg:06x} light={light}"));
                    n += 1;
                }
            }
        }
        assert!(n > 100);
    }

    #[test]
    fn pink_accent_only_changes_the_accent_family() {
        let (c, accent, notes) = resolve_text(r##"{"accent":"#ec6fa8"}"##).unwrap();
        let [d, _] = c.unwrap();
        assert_eq!(accent, Some(0xec6fa8));
        assert_eq!(d.accent, 0xec6fa8);
        assert_eq!(d.bg, DARK.bg);
        assert_ne!(d.accent_2, DARK.accent_2);
        assert!(!notes.iter().any(|n| n.starts_with("dark")), "{notes:?}");
        check(&d, "pink");
    }

    #[test]
    fn presets_are_readable_and_shown_as_picked_in_dark_mode() {
        for (name, rgb) in PRESETS {
            let [d, l] = resolve_text(&format!(r##"{{"accent":"#{rgb:06x}"}}"##)).unwrap().0.unwrap();
            assert_eq!(d.accent, rgb, "{name}");
            check(&d, name);
            check(&l, name);
            assert_eq!(parse_color(name), Some(rgb), "{name}");
        }
    }

    #[test]
    fn your_message_card_follows_the_accent_unless_set() {
        for (base, light) in [(theme::DARK, false), (theme::LIGHT, true)] {
            assert_eq!(base.user_bg, base.accent_bg);
            let (t, _) = resolve(base, light, &[("accent".into(), 0xd9488b)]);
            assert_eq!(t.user_bg, t.accent_bg);
            let own = if light { 0xe8eef8 } else { 0x20242e };
            let (t, _) = resolve(base, light, &[("user_bg".into(), own)]);
            assert_eq!((t.user_bg, t.accent_bg), (own, base.accent_bg));
        }
    }

    #[test]
    fn chat_text_can_be_set_alone() {
        let (c, _, _) = resolve_text(r##"{"chat_text":"pink"}"##).unwrap();
        let [d, l] = c.unwrap();
        assert_eq!(theme::role_value(&d, 0), 0xf7a8c9);
        assert_eq!(d.text, DARK.text);
        assert_eq!(theme::role_value(&d, 1), DARK.text);
        check(&d, "chat pink dark");
        check(&l, "chat pink light");
    }

    #[test]
    fn element_colours_follow_parents_and_stay_readable() {
        let (c, _, _) = resolve_text(r##"{"composer_border":"#ec6fa8","chat_bg":"#101010","sidebar_text":"#202020","hover_bg":"blue"}"##).unwrap();
        let [d, _] = c.unwrap();
        let i = |n: &str| theme::ROLES.iter().position(|(k, _)| *k == n).unwrap();
        assert_eq!(theme::role_value(&d, i("composer_border")), 0xec6fa8);
        assert_eq!(theme::role_value(&d, i("chat_bg")), 0x101010);
        assert_eq!(theme::role_value(&d, i("card_border")), d.border);
        // Near-black sidebar text on a dark theme is pulled back to readable.
        assert!(ratio(theme::role_value(&d, i("sidebar_text")), d.sidebar) >= 4.5);
        assert!(parse(r##"{"light":{"scrollbar":"red"}}"##).unwrap().1.is_empty());
    }

    #[test]
    fn low_contrast_keeps_exact_colours() {
        let src = r##"{"bg":"#808080","text":"#818181","chat_text":"#7f7f7f"}"##;
        let strict = resolve_text(src).unwrap().0.unwrap()[0];
        assert_ne!(strict.text, 0x818181);
        let lax = resolve_text(&src.replace('{', r#"{"allow_low_contrast":true,"#)).unwrap().0.unwrap()[0];
        assert_eq!((lax.text, theme::role_value(&lax, 0)), (0x818181, 0x7f7f7f));
        // Per mode, and a non-boolean is reported.
        let [d, l] = resolve_text(r##"{"light":{"allow_low_contrast":true,"text":"#fafafa"}}"##).unwrap().0.unwrap();
        assert_ne!(d.text, 0xfafafa);
        assert_eq!(l.text, 0xfafafa);
        assert_eq!(parse(r#"{"allow_low_contrast":"yes"}"#).unwrap().1.len(), 1);
    }

    #[test]
    fn danger_is_locked_and_bad_input_is_reported() {
        let (_, w) = parse(r##"{"danger":"#00ff00","accent":"nope","wat":"#fff","light":{"text":"#000"}}"##).unwrap();
        assert_eq!(w.len(), 3, "{w:?}");
        let (sets, _) = parse(r##"{"danger":"#00ff00"}"##).unwrap();
        assert!(sets[0].is_empty());
        assert!(parse("{ nope").is_err());
        assert!(resolve_text("{}").unwrap().0.is_none());
    }

    #[test]
    fn unreadable_text_is_pulled_back() {
        // Grey text on a grey background gets lightness-adjusted and says so.
        let set = vec![("bg".to_owned(), 0x808080), ("text".to_owned(), 0x818181)];
        let (t, notes) = resolve(DARK, false, &set);
        check(&t, "grey");
        assert!(!notes.is_empty());
    }
}
