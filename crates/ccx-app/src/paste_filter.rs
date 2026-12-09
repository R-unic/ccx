//! Clean text pasted into the composer: strip terminal escape codes and carriage-return progress redraws, and mask
//! well-known secret shapes (API keys, tokens, private keys, `NAME_SECRET=value` lines). Pure and deterministic, no I/O.
//! Applied at paste time (`Composer::paste`) so the user sees exactly what will be sent; typed text is never touched.

use std::sync::atomic::{AtomicU8, Ordering};

/// Which cleanups to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Strip ANSI escape sequences and keep only the last redraw of a `\r` progress line.
    pub clean: bool,
    /// Replace secrets with `[masked: kind]`.
    pub secrets: bool,
}

impl Options {
    #[cfg(test)]
    pub const OFF: Options = Options { clean: false, secrets: false };
}

/// The settings in effect, shared with every composer (bit 0 clean, bit 1 secrets). On until the settings are applied.
static CURRENT: AtomicU8 = AtomicU8::new(0b11);

pub fn set_current(o: Options) {
    CURRENT.store(u8::from(o.clean) | u8::from(o.secrets) << 1, Ordering::Relaxed);
}

pub fn current() -> Options {
    let v = CURRENT.load(Ordering::Relaxed);
    Options { clean: v & 1 != 0, secrets: v & 2 != 0 }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub text: String,
    /// Escape codes or `\r` redraws were removed.
    pub stripped: bool,
    /// Number of secrets replaced.
    pub masked: usize,
}

impl Cleaned {
    /// One-line notice for the user, or `None` when the paste came through unchanged.
    pub fn notice(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.masked > 0 {
            parts.push(format!("Masked {} secret{} in the paste", self.masked, if self.masked == 1 { "" } else { "s" }));
        }
        if self.stripped {
            parts.push("Removed terminal escape codes from the paste".to_owned());
        }
        if parts.is_empty() {
            return None;
        }
        Some(format!("{}. Ctrl+Z undoes it, Ctrl+Shift+V pastes the original.", parts.join(". ")))
    }
}

pub fn clean(text: &str, o: Options) -> Cleaned {
    let mut out = Cleaned { text: text.to_owned(), ..Cleaned::default() };
    if o.clean {
        let (t, changed) = strip_terminal_noise(&out.text);
        out.text = t;
        out.stripped = changed;
    }
    if o.secrets {
        let (t, n) = mask_secrets(&out.text);
        out.text = t;
        out.masked = n;
    }
    out
}

// ---- terminal noise ------------------------------------------------------------------------------------------------

/// Remove ANSI escape sequences, and within each line keep only what follows the last lone `\r` (a progress bar that
/// redraws itself). `\r\n` is a normal line end and is left for the composer's newline normaliser.
fn strip_terminal_noise(t: &str) -> (String, bool) {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut changed = false;
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        if b[i] == 0x1b {
            out.push_str(&t[copied..i]);
            i = skip_escape(b, i);
            copied = i;
            changed = true;
        } else {
            i += 1;
        }
    }
    out.push_str(&t[copied..]);

    if !out.contains('\r') {
        return (out, changed);
    }
    let unified = out.replace("\r\n", "\n");
    let mut res = String::with_capacity(unified.len());
    for (n, line) in unified.split('\n').enumerate() {
        if n > 0 {
            res.push('\n');
        }
        match line.rfind('\r') {
            // `a\rb\r` ends in a bare CR: the redraw was cleared, keep the last non-empty draw.
            Some(_) => {
                let last = line.split('\r').rev().find(|s| !s.is_empty()).unwrap_or("");
                res.push_str(last);
                changed = true;
            }
            None => res.push_str(line),
        }
    }
    (res, changed)
}

/// Index just past the escape sequence starting at `b[i] == ESC`.
fn skip_escape(b: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    match b.get(j) {
        // CSI: ESC [ params (0x30-0x3F) intermediates (0x20-0x2F) final (0x40-0x7E)
        Some(b'[') => {
            j += 1;
            while j < b.len() && (0x20..=0x3f).contains(&b[j]) {
                j += 1;
            }
            if j < b.len() && (0x40..=0x7e).contains(&b[j]) {
                j += 1;
            }
            j
        }
        // OSC: ESC ] ... BEL or ESC \
        Some(b']') => {
            j += 1;
            while j < b.len() {
                if b[j] == 0x07 {
                    return j + 1;
                }
                if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
                    return j + 2;
                }
                j += 1;
            }
            j
        }
        // Two-byte escape (ESC c, ESC 7, ...). Never swallow a multi-byte character's lead byte.
        Some(c) if *c < 0x80 => j + 1,
        _ => j,
    }
}

// ---- secrets -------------------------------------------------------------------------------------------------------

fn is_alnum(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}
fn is_tok(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-'
}
fn is_upper_digit(c: u8) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}
fn is_b64url(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'='
}

/// A prefixed token: `(prefix, kind, minimum length of what follows, allowed byte)`. Longer prefixes come first.
const PREFIXED: &[(&str, &str, usize, fn(u8) -> bool)] = &[
    ("sk-ant-", "Anthropic key", 20, is_tok),
    ("sk-", "API key", 32, is_tok),
    ("github_pat_", "GitHub token", 22, is_tok),
    ("ghp_", "GitHub token", 36, is_alnum),
    ("gho_", "GitHub token", 36, is_alnum),
    ("ghu_", "GitHub token", 36, is_alnum),
    ("ghs_", "GitHub token", 36, is_alnum),
    ("ghr_", "GitHub token", 36, is_alnum),
    ("xoxb-", "Slack token", 10, is_tok),
    ("xoxp-", "Slack token", 10, is_tok),
    ("xoxa-", "Slack token", 10, is_tok),
    ("xoxr-", "Slack token", 10, is_tok),
    ("xoxs-", "Slack token", 10, is_tok),
    ("AKIA", "AWS key id", 16, is_upper_digit),
    ("ASIA", "AWS key id", 16, is_upper_digit),
    ("AIza", "Google API key", 35, is_tok),
];

const PEM_BEGIN: &str = "-----BEGIN ";
const PEM_END: &str = "-----END ";

fn mask(kind: &str) -> String {
    format!("[masked: {kind}]")
}

/// Mask secrets in `t`; returns the new text and how many were replaced.
fn mask_secrets(t: &str) -> (String, usize) {
    let (t, n1) = mask_pem(t);
    let (t, n2) = mask_tokens(&t);
    let (t, n3) = mask_assignments(&t);
    (t, n1 + n2 + n3)
}

fn mask_pem(t: &str) -> (String, usize) {
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    let mut n = 0;
    while let Some(s) = rest.find(PEM_BEGIN) {
        let after = &rest[s + PEM_BEGIN.len()..];
        let Some(hdr_end) = after.find("-----") else { break };
        if !after[..hdr_end].contains("PRIVATE KEY") {
            out.push_str(&rest[..s + PEM_BEGIN.len()]);
            rest = after;
            continue;
        }
        // Mask through the matching END line, or to the end of the paste when it was cut short.
        let body = &after[hdr_end + 5..];
        let end = match body.find(PEM_END) {
            Some(e) => {
                let tail = &body[e + PEM_END.len()..];
                let close = tail.find("-----").map(|c| c + 5).unwrap_or(tail.len());
                e + PEM_END.len() + close
            }
            None => body.len(),
        };
        out.push_str(&rest[..s]);
        out.push_str(&mask("private key"));
        n += 1;
        rest = &body[end..];
    }
    out.push_str(rest);
    (out, n)
}

fn mask_tokens(t: &str) -> (String, usize) {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut n = 0;
    let (mut i, mut copied) = (0, 0);
    'scan: while i < b.len() {
        // A token starts at a boundary: not in the middle of a word.
        if i > 0 && is_tok(b[i - 1]) {
            i += 1;
            continue;
        }
        if b[i..].starts_with(b"eyJ") {
            if let Some(end) = jwt_end(b, i) {
                out.push_str(&t[copied..i]);
                out.push_str(&mask("JWT"));
                n += 1;
                i = end;
                copied = end;
                continue 'scan;
            }
        }
        for (prefix, kind, min, ok) in PREFIXED {
            if b[i..].starts_with(prefix.as_bytes()) {
                let start = i + prefix.len();
                let mut end = start;
                while end < b.len() && ok(b[end]) {
                    end += 1;
                }
                if end - start >= *min {
                    out.push_str(&t[copied..i]);
                    out.push_str(&mask(kind));
                    n += 1;
                    i = end;
                    copied = end;
                    continue 'scan;
                }
            }
        }
        i += 1;
    }
    out.push_str(&t[copied..]);
    (out, n)
}

/// End of a `header.payload.signature` JWT starting at `i`, if it is one.
fn jwt_end(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    for part in 0..3 {
        let s = j;
        while j < b.len() && is_b64url(b[j]) {
            j += 1;
        }
        if j - s < 8 {
            return None;
        }
        if part < 2 {
            if b.get(j) != Some(&b'.') {
                return None;
            }
            j += 1;
        }
    }
    Some(j)
}

const NAME_MARKERS: &[&str] = &["SECRET", "TOKEN", "PASSWORD", "PASSWD", "API_KEY", "APIKEY", "PRIVATE_KEY", "ACCESS_KEY"];

/// `export NAME=value` / `NAME=value` lines whose upper-case name says it is a secret.
fn mask_assignments(t: &str) -> (String, usize) {
    let mut out = String::with_capacity(t.len());
    let mut n = 0;
    for line in t.split_inclusive('\n') {
        match mask_assignment(line) {
            Some(masked) => {
                out.push_str(&masked);
                n += 1;
            }
            None => out.push_str(line),
        }
    }
    (out, n)
}

fn mask_assignment(line: &str) -> Option<String> {
    let body = line.trim_end_matches(['\n', '\r']);
    let eol = &line[body.len()..];
    let eq = body.find('=')?;
    let name = body[..eq].trim();
    let name = name.strip_prefix("export ").unwrap_or(name).trim();
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') {
        return None;
    }
    if !NAME_MARKERS.iter().any(|m| name.contains(m)) {
        return None;
    }
    let raw = body[eq + 1..].trim();
    let quoted = raw.len() >= 2 && matches!(raw.as_bytes()[0], b'"' | b'\'') && raw.as_bytes()[0] == raw.as_bytes()[raw.len() - 1];
    let value = if quoted { &raw[1..raw.len() - 1] } else { raw };
    let plain = value == "true" || value == "false" || value.bytes().all(|c| c.is_ascii_digit());
    if value.len() < 8 || value.starts_with("[masked") || plain || (!quoted && value.contains(char::is_whitespace)) {
        return None;
    }
    Some(format!("{}={}{}", &body[..eq], mask("secret"), eol))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Options = Options { clean: true, secrets: true };

    #[test]
    fn strips_colours_and_osc_but_keeps_text() {
        let c = clean("\x1b[31mred\x1b[0m \x1b]0;title\x07done \x1b[2K\x1b[1;32mok\x1b[m héllo", ON);
        assert_eq!(c.text, "red done ok héllo");
        assert!(c.stripped);
    }

    #[test]
    fn keeps_last_draw_of_a_progress_line() {
        let c = clean("a\n10%\r50%\r100%\nb\r\nc\n", ON);
        assert_eq!(c.text, "a\n100%\nb\nc\n");
        assert!(c.stripped);
    }

    #[test]
    fn plain_text_is_untouched_and_has_no_notice() {
        let t = "fn main() {\n    println!(\"hi\");\n}\n";
        let c = clean(t, ON);
        assert_eq!(c.text, t);
        assert_eq!(c.notice(), None);
    }

    #[test]
    fn masks_known_token_shapes() {
        let ant = format!("key sk-ant-api03-{} end", "A1b2C3d4E5f6G7h8I9j0");
        let c = clean(&ant, ON);
        assert_eq!(c.text, "key [masked: Anthropic key] end");
        assert_eq!(c.masked, 1);

        let gh = format!("token={}", format_args!("ghp_{}", "a".repeat(36)));
        assert_eq!(clean(&gh, ON).text, "token=[masked: GitHub token]");

        assert_eq!(clean("id AKIAIOSFODNN7EXAMPLE x", ON).text, "id [masked: AWS key id] x");
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(clean(&format!("Bearer {jwt}"), ON).text, "Bearer [masked: JWT]");
    }

    #[test]
    fn does_not_mask_inside_words_or_short_values() {
        assert_eq!(clean("task-list sk-short ghp_abc risk-assessment-of-things", ON).masked, 0);
        assert_eq!(clean("preAKIAIOSFODNN7EXAMPLE", ON).masked, 0);
    }

    #[test]
    fn masks_private_key_blocks() {
        let t = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----\nafter\n";
        let c = clean(t, ON);
        assert_eq!(c.text, "before\n[masked: private key]\nafter\n");
        assert_eq!(c.masked, 1);
        // A public key or certificate is not secret.
        let cert = "-----BEGIN CERTIFICATE-----\nMIIC\n-----END CERTIFICATE-----\n";
        assert_eq!(clean(cert, ON).text, cert);
        // A truncated key is still masked to the end.
        assert_eq!(clean("-----BEGIN PRIVATE KEY-----\nMIIE", ON).text, "[masked: private key]");
    }

    #[test]
    fn masks_secret_named_assignments_only() {
        let t = "export API_TOKEN=abcdef123456\nDB_PASSWORD=\"hunter2hunter2\"\nTOKEN_LIMIT=100000\nNAME=plainvalue123\nDEBUG_TOKEN=short\napi_token=lowercase_is_code\n";
        let c = clean(t, ON);
        assert_eq!(
            c.text,
            "export API_TOKEN=[masked: secret]\nDB_PASSWORD=[masked: secret]\nTOKEN_LIMIT=100000\nNAME=plainvalue123\nDEBUG_TOKEN=short\napi_token=lowercase_is_code\n"
        );
        assert_eq!(c.masked, 2);
    }

    #[test]
    fn options_gate_each_pass() {
        let t = "\x1b[1mx\x1b[0m sk-ant-api03-A1b2C3d4E5f6G7h8I9j0";
        let only_clean = clean(t, Options { clean: true, secrets: false });
        assert!(only_clean.text.starts_with("x sk-ant"));
        assert_eq!(only_clean.masked, 0);
        let only_mask = clean(t, Options { clean: false, secrets: true });
        assert!(only_mask.text.starts_with("\x1b[1mx"));
        assert_eq!(only_mask.masked, 1);
        assert_eq!(clean(t, Options::OFF).text, t);
    }

    #[test]
    fn notice_names_what_changed() {
        let c = clean(&format!("\x1b[1mx\x1b[0m ghp_{}", "a".repeat(36)), ON);
        let n = c.notice().unwrap();
        assert!(n.starts_with("Masked 1 secret in the paste. Removed terminal escape codes"));
        assert!(n.contains("Ctrl+Shift+V"));
    }
}
