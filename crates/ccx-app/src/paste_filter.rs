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
        // OSC: ESC ] ... BEL or ESC \. One cut short ends with its line, not with the paste.
        Some(b']') => {
            j += 1;
            while j < b.len() && !matches!(b[j], b'\r' | b'\n') {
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
        // Short escapes (ESC c, ESC 7, ESC ( B): intermediates, then one final byte. A line break or a multi-byte
        // character's lead byte is not part of one.
        _ => {
            while j < b.len() && (0x20..=0x2f).contains(&b[j]) {
                j += 1;
            }
            j + usize::from(b.get(j).is_some_and(|c| (0x30..=0x7e).contains(c)))
        }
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
        // A header names its kind on its own line.
        let line = &after[..after.find('\n').unwrap_or(after.len())];
        let hdr_end = line.find("-----").filter(|&e| line[..e].contains("PRIVATE KEY"));
        // Mask through the matching END line; a key cut short, as far as the lines still look like one.
        let found = hdr_end.and_then(|h| {
            let body = &after[h + 5..];
            let end = match body.find(PEM_END) {
                Some(e) => {
                    let tail = &body[e + PEM_END.len()..];
                    Some(e + PEM_END.len() + tail.find("-----").map_or(tail.len(), |c| c + 5))
                }
                None => cut_key_end(body),
            };
            end.map(|e| &body[e..])
        });
        let Some(left) = found else {
            out.push_str(&rest[..s + PEM_BEGIN.len()]);
            rest = after;
            continue;
        };
        out.push_str(&rest[..s]);
        out.push_str(&mask("private key"));
        n += 1;
        rest = left;
    }
    out.push_str(rest);
    (out, n)
}

/// Where a private key without its END line stops: after the last following line that is base64 (also with literal
/// `\n` escapes, quotes or a diff mark around it) or an encryption header. `None` when no key material follows.
fn cut_key_end(body: &str) -> Option<usize> {
    let (mut at, mut end, mut material) = (0, 0, 0);
    for line in body.split_inclusive('\n') {
        let text = line.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '+'));
        let data = text.replace("\\n", "").replace("\\r", "");
        let base64 = data.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='));
        if !base64 && !text.starts_with("Proc-Type:") && !text.starts_with("DEK-Info:") {
            break;
        }
        at += line.len();
        if base64 && !data.is_empty() {
            material += data.len();
            end = at - (line.len() - line.trim_end_matches(['\n', '\r']).len());
        }
    }
    (material >= 4).then_some(end)
}

fn mask_tokens(t: &str) -> (String, usize) {
    let b = t.as_bytes();
    let mut out = String::with_capacity(t.len());
    let mut n = 0;
    let (mut i, mut copied) = (0, 0);
    'scan: while i < b.len() {
        // A token starts at a boundary: not in the middle of a word. `\n` written out is a boundary.
        let escaped = i >= 2 && b[i - 2] == b'\\' && matches!(b[i - 1], b'n' | b'r' | b't');
        if i > 0 && is_tok(b[i - 1]) && !escaped {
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

/// `NAME=value` lines, however the shell spells them, whose upper-case name says it is a secret.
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

/// Words that may stand before the name.
const ASSIGNERS: &[&str] = &["export ", "set ", "setx ", "ENV ", "ARG ", "declare -x ", "const "];

/// A value that says where the secret comes from instead of being it.
fn is_reference(value: &str, quote: Option<u8>) -> bool {
    let env_name = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_');
    if let Some(v) = value.strip_prefix('$') {
        return quote != Some(b'\'') && (v.starts_with(['{', '(']) || v.to_ascii_lowercase().starts_with("env:") || env_name(v));
    }
    if value.len() > 2 && value.starts_with('%') && value.ends_with('%') {
        return true;
    }
    // Code, such as `os.getenv("X")` or `process.env.X`.
    let callee = &value[..value.find(['(', '[']).unwrap_or(0)];
    let named = callee.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':'));
    quote.is_none() && (value.starts_with("process.env.") || (named && (callee.contains('.') || callee.contains("::") || callee.to_ascii_lowercase().ends_with("env"))))
}

fn mask_assignment(line: &str) -> Option<String> {
    let body = line.trim_end_matches(['\n', '\r']);
    let eq = body.find('=')?;
    let mut name = body[..eq].trim();
    while let Some(rest) = ASSIGNERS.iter().find_map(|a| name.strip_prefix(a)) {
        name = rest.trim_start();
    }
    // cmd's `set "NAME=value"`.
    let wrapped = name.starts_with('"');
    name = name.trim_start_matches('"');
    if name.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("$env:")) {
        name = &name[5..];
    }
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_') {
        return None;
    }
    if !NAME_MARKERS.iter().any(|m| name.contains(m)) {
        return None;
    }
    let after = &body[eq + 1..];
    let start = body.len() - after.trim_start().len();
    let raw = &body[start..];
    let quote = raw.bytes().next().filter(|c| matches!(c, b'"' | b'\''));
    let closing = quote.and_then(|q| {
        let b = raw.as_bytes();
        (1..b.len()).find(|&i| b[i] == q && b[i - 1] != b'\\')
    });
    let (value, len) = match closing {
        Some(end) => (&raw[1..end], end + 1),
        None => {
            let word = &raw[..raw.find(char::is_whitespace).unwrap_or(raw.len())];
            let word = word.trim_end_matches([';', ',']);
            let word = if wrapped { word.trim_end_matches('"') } else { word };
            (word, word.len())
        }
    };
    // `NAME = some words` is prose; `NAME=value cmd` is a shell setting a variable.
    let tail = raw[len..].trim_start();
    let spaced = start > eq + 1 || body[..eq].ends_with(' ');
    if spaced && !(tail.is_empty() || tail.starts_with(['#', ';', ',', ')']) || tail.starts_with("//")) {
        return None;
    }
    let plain = value == "true" || value == "false" || value.bytes().all(|c| c.is_ascii_digit());
    let path = ["_FILE", "_PATH", "_DIR"].iter().any(|s| name.ends_with(s)) && value.contains(['/', '\\']);
    if value.len() < 8 || value.starts_with("[masked") || plain || path || is_reference(value, quote) {
        return None;
    }
    Some(format!("{}{}{}{}", &body[..start], mask("secret"), &raw[len..], &line[body.len()..]))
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
    fn a_broken_escape_never_eats_the_lines_after_it() {
        assert_eq!(clean("a \x1b]0;cut off\nreal line\nmore", ON).text, "a \nreal line\nmore");
        assert_eq!(clean("a\x1b\nb\x1b", ON).text, "a\nb");
        assert_eq!(clean("x\x1b(By\x1b)0z", ON).text, "xyz");
        assert_eq!(clean("a\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\b", ON).text, "alinkb");
    }

    #[test]
    fn mentioning_a_key_header_in_code_masks_nothing() {
        for t in [
            "if s.starts_with(\"-----BEGIN PRIVATE KEY-----\") {\n    load(s);\n}\n",
            "The file starts with -----BEGIN RSA PRIVATE KEY----- and then base64.\nSee the docs.\n",
            "grep -- '-----BEGIN OPENSSH PRIVATE KEY-----' *\nnothing found: 0 matches\n",
            "-----BEGIN \nsomething\nPRIVATE KEY stuff -----\n",
        ] {
            assert_eq!(clean(t, ON).text, t);
        }
        // Cut-short keys are still masked, and what follows them is kept.
        for key in ["-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,AB12\n\nMIIEowIBAAKCAQEA\nq83vEjRW+/==", "-----BEGIN PRIVATE KEY-----\\nMIIEvQIBADANBgkq\\nhkiG9w0B"] {
            let c = clean(&format!("{key}\nthen: it failed\n"), ON);
            assert_eq!((c.text.as_str(), c.masked), ("[masked: private key]\nthen: it failed\n", 1), "{key}");
        }
    }

    #[test]
    fn reading_a_secret_from_somewhere_is_not_a_secret() {
        for line in [
            "SECRET_KEY = os.environ[\"SECRET_KEY\"]",
            "API_TOKEN=os.getenv(\"API_TOKEN\")",
            "API_TOKEN = process.env.API_TOKEN",
            "const API_KEY = env::var(\"API_KEY\")?;",
            "API_TOKEN=$GITHUB_TOKEN_VALUE",
            "API_TOKEN=\"${GITHUB_TOKEN}\"",
            "API_TOKEN=$(cat token.txt)",
            "set API_TOKEN=%OTHER_TOKEN%",
            "$env:API_TOKEN = $env:OTHER_TOKEN",
            "DB_PASSWORD_FILE=/run/secrets/db_password",
            "API_TOKEN = the one from your dashboard",
        ] {
            assert_eq!(clean(line, ON).text, line);
        }
    }

    #[test]
    fn secrets_survive_no_spelling_of_the_assignment() {
        for (line, want) in [
            ("API_TOKEN=abcdef123456 # prod", "API_TOKEN=[masked: secret] # prod"),
            ("DB_PASSWORD=\"hunter2 hunter2\" // old", "DB_PASSWORD=[masked: secret] // old"),
            ("API_TOKEN=abcdef123456 ./deploy.sh --now", "API_TOKEN=[masked: secret] ./deploy.sh --now"),
            ("export API_TOKEN=abcdef123456;", "export API_TOKEN=[masked: secret];"),
            ("$env:API_TOKEN = \"abcdef123456\"", "$env:API_TOKEN = [masked: secret]"),
            ("$Env:API_TOKEN='abcdef123456'", "$Env:API_TOKEN=[masked: secret]"),
            ("set API_KEY=abcdef123456", "set API_KEY=[masked: secret]"),
            ("set \"API_KEY=abcdef123456\"", "set \"API_KEY=[masked: secret]\""),
            ("ENV API_KEY=abcdef123456", "ENV API_KEY=[masked: secret]"),
            ("DB_PASSWORD='$ecretPa55word'", "DB_PASSWORD=[masked: secret]"),
            ("DB_PASSWORD=Pa55(word)xyz", "DB_PASSWORD=[masked: secret]"),
        ] {
            assert_eq!(clean(line, ON).text, want, "{line}");
        }
        // A token right after an escaped newline, as in a JSON log.
        assert_eq!(clean(&format!("{{\"m\":\"a\\nghp_{}\"}}", "a".repeat(36)), ON).text, "{\"m\":\"a\\n[masked: GitHub token]\"}");
    }

    #[test]
    fn hostile_text_never_panics_and_masking_is_stable() {
        let parts = ["\x1b", "[", "]", "(", "0", ";", "m", "\r", "\n", " ", "\"", "'", "=", "#", "$", "{", "}", "%", "é", "😀", "\\", "-----BEGIN ", "-----END ", "-----", "PRIVATE KEY", "API_TOKEN", "export ", "set ", "$env:", "sk-ant-", "eyJ", ".", "abcdefgh12345678"];
        let mut s = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..20_000 {
            let mut t = String::new();
            let mut next = || {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s
            };
            for _ in 0..next() % 30 {
                t.push_str(parts[(next() % parts.len() as u64) as usize]);
            }
            let once = clean(&t, ON);
            let twice = clean(&once.text, Options { clean: false, secrets: true });
            assert_eq!(once.text, twice.text, "{t:?}");
        }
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
