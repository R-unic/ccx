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
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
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
        assert_eq!(key_bytes("a", Some("a"), Mods { alt: true, ..NONE }, false).unwrap(), b"\x1ba");
        assert_eq!(key_bytes("tab", None, Mods { shift: true, ..NONE }, false).unwrap(), b"\x1b[Z");
        assert_eq!(key_bytes("enter", None, NONE, false).unwrap(), b"\r");
        assert_eq!(key_bytes("shift", None, NONE, false), None);
    }

    #[test]
    fn paste_strips_escapes_and_brackets() {
        assert_eq!(paste_bytes("a\r\nb", false), b"a\rb");
        assert_eq!(paste_bytes("x\x1b[201~y", true), b"\x1b[200~x[201~y\x1b[201~");
    }
}
