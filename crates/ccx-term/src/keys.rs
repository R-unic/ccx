//! Key presses to the bytes a terminal program expects.

/// Modifiers of a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Bytes for `key` (GPUI key name such as `enter`, `up`, `a`) with `key_char` the text it types, if any.
/// `app_cursor` is the terminal's application-cursor mode. `None` when the key means nothing to a terminal.
pub fn key_bytes(key: &str, key_char: Option<&str>, m: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let csi = |c: char| -> Vec<u8> {
        let modifier = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
        if modifier > 1 {
            format!("\x1b[1;{modifier}{c}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            format!("\x1b[{c}").into_bytes()
        }
    };
    // F1 to F4 are `SS3` keys on their own and take the `CSI` form with modifiers.
    let ss3 = |c: char| -> Vec<u8> {
        let modifier = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
        if modifier > 1 {
            format!("\x1b[1;{modifier}{c}").into_bytes()
        } else {
            format!("\x1bO{c}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        let modifier = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
        if modifier > 1 {
            format!("\x1b[{n};{modifier}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let named: Option<Vec<u8>> = match key {
        "enter" => Some(b"\r".to_vec()),
        "tab" if m.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(b"\x1b".to_vec()),
        "backspace" if m.ctrl => Some(vec![0x08]),
        "backspace" => Some(vec![0x7f]),
        "space" if m.ctrl => Some(vec![0]),
        // Some platforms give no `key_char` for space, so it must not depend on one.
        "space" => Some(if m.alt { b"\x1b ".to_vec() } else { b" ".to_vec() }),
        "up" => Some(csi('A')),
        "down" => Some(csi('B')),
        "right" => Some(csi('C')),
        "left" => Some(csi('D')),
        "home" => Some(csi('H')),
        "end" => Some(csi('F')),
        "insert" => Some(tilde(2)),
        "delete" => Some(tilde(3)),
        "pageup" => Some(tilde(5)),
        "pagedown" => Some(tilde(6)),
        "f1" => Some(ss3('P')),
        "f2" => Some(ss3('Q')),
        "f3" => Some(ss3('R')),
        "f4" => Some(ss3('S')),
        "f5" => Some(tilde(15)),
        "f6" => Some(tilde(17)),
        "f7" => Some(tilde(18)),
        "f8" => Some(tilde(19)),
        "f9" => Some(tilde(20)),
        "f10" => Some(tilde(21)),
        "f11" => Some(tilde(23)),
        "f12" => Some(tilde(24)),
        _ => None,
    };
    let mut out = match named {
        Some(n) => {
            return Some(if m.alt && key.len() > 1 && !n.starts_with(b"\x1b[1;") && n.first() != Some(&0x1b) {
                [b"\x1b".as_slice(), &n].concat()
            } else {
                n
            })
        }
        None => Vec::new(),
    };
    if m.ctrl {
        // ctrl+letter and the few punctuation controls.
        let c = key.chars().next().filter(|_| key.chars().count() == 1)?;
        let b = match c.to_ascii_lowercase() {
            c @ 'a'..='z' => c as u8 - b'a' + 1,
            '[' => 0x1b,
            '\\' => 0x1c,
            ']' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '-' => 0x1f,
            '@' | '2' => 0,
            _ => return None,
        };
        if m.alt {
            out.push(0x1b);
        }
        out.push(b);
        return Some(out);
    }
    let text = key_char.filter(|t| !t.is_empty())?;
    if m.alt {
        out.push(0x1b);
    }
    out.extend_from_slice(text.as_bytes());
    Some(out)
}

/// Mouse buttons a program can be told about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseBtn {
    Left,
    Middle,
    Right,
    /// Moving with no button down.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseKind {
    Press,
    Release,
    /// Movement (with or without a button).
    Move,
    WheelUp,
    WheelDown,
}

/// The report for a mouse event at 0-based cell (`col`, `row`), or `None` when the old encoding cannot hold the
/// position. `sgr` is the program's SGR mouse mode; without it the classic X10 form is used.
pub fn mouse_bytes(btn: MouseBtn, kind: MouseKind, col: usize, row: usize, m: Mods, sgr: bool) -> Option<Vec<u8>> {
    let mut b: u32 = match kind {
        MouseKind::WheelUp => 64,
        MouseKind::WheelDown => 65,
        _ => match btn {
            MouseBtn::Left => 0,
            MouseBtn::Middle => 1,
            MouseBtn::Right => 2,
            MouseBtn::None => 3,
        },
    };
    if kind == MouseKind::Move {
        b += 32;
    }
    if m.shift {
        b += 4;
    }
    if m.alt {
        b += 8;
    }
    if m.ctrl {
        b += 16;
    }
    let (x, y) = (col + 1, row + 1);
    if sgr {
        let end = if kind == MouseKind::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{b};{x};{y}{end}").into_bytes());
    }
    // Classic encoding: a release has no button, and every number is one byte offset by 32.
    if kind == MouseKind::Release {
        b = (b & !3) | 3;
    }
    if x > 223 || y > 223 {
        return None;
    }
    Some(vec![0x1b, b'[', b'M', (32 + b) as u8, (32 + x) as u8, (32 + y) as u8])
}

/// Text pasted into the terminal, wrapped when the program asked for bracketed paste.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    // A pasted escape could end the bracket early and run the rest as typed.
    let clean = text.replace('\x1b', "");
    if bracketed {
        format!("\x1b[200~{clean}\x1b[201~").into_bytes()
    } else {
        clean.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NONE: Mods = Mods { ctrl: false, alt: false, shift: false };

    #[test]
    fn arrows_follow_application_mode() {
        assert_eq!(key_bytes("up", None, NONE, false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes("up", None, NONE, true).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes("left", None, Mods { ctrl: true, ..NONE }, false).unwrap(), b"\x1b[1;5D");
    }

    #[test]
    fn controls_and_text() {
        assert_eq!(key_bytes("c", Some("c"), Mods { ctrl: true, ..NONE }, false).unwrap(), vec![3]);
        assert_eq!(key_bytes("a", Some("a"), NONE, false).unwrap(), b"a");
        assert_eq!(key_bytes("space", None, NONE, false).unwrap(), b" ");
        assert_eq!(key_bytes("space", Some(" "), NONE, false).unwrap(), b" ");
        assert_eq!(key_bytes("space", None, Mods { alt: true, ..NONE }, false).unwrap(), b"\x1b ");
        assert_eq!(key_bytes("a", Some("a"), Mods { alt: true, ..NONE }, false).unwrap(), b"\x1ba");
        assert_eq!(key_bytes("tab", None, Mods { shift: true, ..NONE }, false).unwrap(), b"\x1b[Z");
        assert_eq!(key_bytes("enter", None, NONE, false).unwrap(), b"\r");
        assert_eq!(key_bytes("shift", None, NONE, false), None);
    }

    #[test]
    fn mouse_reports() {
        let sgr = |b, k, c, r, m| String::from_utf8(mouse_bytes(b, k, c, r, m, true).unwrap()).unwrap();
        assert_eq!(sgr(MouseBtn::Left, MouseKind::Press, 0, 0, NONE), "\x1b[<0;1;1M");
        assert_eq!(sgr(MouseBtn::Left, MouseKind::Release, 4, 2, NONE), "\x1b[<0;5;3m");
        assert_eq!(sgr(MouseBtn::Right, MouseKind::Press, 9, 9, Mods { ctrl: true, ..NONE }), "\x1b[<18;10;10M");
        assert_eq!(sgr(MouseBtn::Left, MouseKind::Move, 1, 1, NONE), "\x1b[<32;2;2M");
        assert_eq!(sgr(MouseBtn::None, MouseKind::WheelDown, 1, 1, NONE), "\x1b[<65;2;2M");
        assert_eq!(mouse_bytes(MouseBtn::Left, MouseKind::Press, 0, 0, NONE, false).unwrap(), b"\x1b[M !!");
        assert_eq!(mouse_bytes(MouseBtn::Left, MouseKind::Release, 0, 0, NONE, false).unwrap(), b"\x1b[M#!!");
        assert_eq!(mouse_bytes(MouseBtn::Left, MouseKind::Press, 300, 0, NONE, false), None);
        // 223 is the last column one byte can hold.
        assert_eq!(mouse_bytes(MouseBtn::Left, MouseKind::Press, 222, 0, NONE, false).unwrap(), [0x1b, b'[', b'M', 32, 255, 33]);
        assert_eq!(mouse_bytes(MouseBtn::Left, MouseKind::Press, 223, 0, NONE, false), None);
        assert_eq!(mouse_bytes(MouseBtn::Left, MouseKind::Press, 0, 223, NONE, false), None);
    }

    #[test]
    fn every_key_takes_any_modifiers_without_panicking() {
        let named = ["enter", "tab", "escape", "backspace", "space", "up", "down", "left", "right", "home", "end", "insert", "delete", "pageup", "pagedown", "f1", "f4", "f5", "f12", "shift", "", "é", "ab"];
        for key in named {
            for bits in 0..8 {
                let m = Mods { ctrl: bits & 1 != 0, alt: bits & 2 != 0, shift: bits & 4 != 0 };
                for ch in [None, Some(""), Some("é")] {
                    for app in [false, true] {
                        assert!(key_bytes(key, ch, m, app).is_none_or(|b| !b.is_empty()), "{key} {m:?}");
                    }
                }
            }
        }
        assert_eq!(key_bytes("f1", None, Mods { ctrl: true, ..NONE }, false).unwrap(), b"\x1b[1;5P");
        assert_eq!(key_bytes("f4", None, NONE, false).unwrap(), b"\x1bOS");
    }

    #[test]
    fn paste_strips_escapes_and_brackets() {
        assert_eq!(paste_bytes("a\r\nb", false), b"a\rb");
        assert_eq!(paste_bytes("x\x1b[201~y", true), b"\x1b[200~x[201~y\x1b[201~");
    }
}
