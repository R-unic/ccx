//! Parsers for the transcript's "pretty" fences (`stats`, `chips`), callout quotes (`> [!NOTE]`) and source-pill links.
//! Pure text in, plain data out, so the UI only draws and every rule is tested here.

use crate::block::{Block, Inline};

/// One tile of a `stats` card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stat {
    pub label: String,
    pub value: String,
    pub unit: String,
    /// Marked `best`: drawn in the success colour.
    pub best: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatCard {
    pub title: String,
    pub source: String,
    pub stats: Vec<Stat>,
}

/// ```stats fence. Optional `# Title` and `source: text` lines, then one `Label | Value | unit | best` line per tile
/// (unit and `best` optional, so `Label | Value | best` works too).
pub fn parse_stats(src: &str) -> Option<StatCard> {
    let mut card = StatCard::default();
    for line in src.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(t) = line.strip_prefix('#') {
            card.title = t.trim_start_matches('#').trim().to_string();
        } else if let Some(s) = line.strip_prefix("source:") {
            card.source = s.trim().to_string();
        } else {
            let mut parts: Vec<&str> = line.split('|').map(str::trim).collect();
            if parts.len() < 2 {
                continue;
            }
            let best = parts.last().is_some_and(|p| p.eq_ignore_ascii_case("best")) && parts.len() > 2;
            if best {
                parts.pop();
            }
            card.stats.push(Stat { label: parts[0].into(), value: parts[1].into(), unit: parts.get(2).copied().unwrap_or("").into(), best });
        }
    }
    (!card.stats.is_empty()).then_some(card)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Info,
    Warn,
    Err,
    Plain,
}

impl Tone {
    pub fn parse(s: &str) -> Option<Tone> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "ok" | "done" | "success" | "pass" => Tone::Ok,
            "info" | "note" | "date" => Tone::Info,
            "warn" | "warning" | "wait" => Tone::Warn,
            "err" | "error" | "fail" | "failed" => Tone::Err,
            "plain" | "dim" => Tone::Plain,
            _ => return None,
        })
    }
}

/// ```chips fence: one `tone: text` per line (a line with no known tone is a plain chip).
pub fn parse_chips(src: &str) -> Vec<(Tone, String)> {
    src.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| match l.split_once(':').and_then(|(t, rest)| Tone::parse(t).map(|t| (t, rest.trim()))) {
            Some((t, rest)) => (t, rest.to_string()),
            None => (Tone::Plain, l.to_string()),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub fn title(self) -> &'static str {
        match self {
            CalloutKind::Note => "Note",
            CalloutKind::Tip => "Tip",
            CalloutKind::Important => "Important",
            CalloutKind::Warning => "Warning",
            CalloutKind::Caution => "Caution",
        }
    }
}

/// A quote whose first line is `[!NOTE]` (also TIP, IMPORTANT, WARNING, CAUTION) is a callout: the kind and the quote's
/// body without that marker line.
pub fn callout(quote: &[Block]) -> Option<(CalloutKind, Vec<Block>)> {
    let Some(Block::Paragraph(first)) = quote.first() else { return None };
    let rest = first.text.strip_prefix("[!")?;
    let end = rest.find(']')?;
    let kind = match rest[..end].to_ascii_uppercase().as_str() {
        "NOTE" => CalloutKind::Note,
        "TIP" => CalloutKind::Tip,
        "IMPORTANT" => CalloutKind::Important,
        "WARNING" => CalloutKind::Warning,
        "CAUTION" => CalloutKind::Caution,
        _ => return None,
    };
    let cut = 2 + end + 1;
    let after = &first.text[cut..];
    let skip = cut + (after.len() - after.trim_start().len());
    let mut body = quote[1..].to_vec();
    let inline = drop_prefix(first, skip);
    if !inline.is_empty() {
        body.insert(0, Block::Paragraph(inline));
    }
    Some((kind, body))
}

fn drop_prefix(i: &Inline, n: usize) -> Inline {
    Inline {
        text: i.text[n..].to_string(),
        runs: i.runs.iter().filter(|(r, _)| r.end > n).map(|(r, s)| (r.start.max(n) - n..r.end - n, s.clone())).collect(),
    }
}

/// Link text that is just a site name (`reuters.com`, `www.bbc.co.uk`), drawn as a source pill.
pub fn is_source_pill(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty()
        && t.len() <= 40
        && t.contains('.')
        && !t.starts_with('.')
        && !t.ends_with('.')
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && t.rsplit('.').next().is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_blocks;

    #[test]
    fn stats_parse_title_source_units_and_best() {
        let c = parse_stats("# A vs B\nA speed | 64 | tokens/second\nB time | 11.7 min | best\nsource: DataCamp\nnoise").unwrap();
        assert_eq!(c.title, "A vs B");
        assert_eq!(c.source, "DataCamp");
        assert_eq!(c.stats.len(), 2);
        assert_eq!(c.stats[0], Stat { label: "A speed".into(), value: "64".into(), unit: "tokens/second".into(), best: false });
        assert!(c.stats[1].best && c.stats[1].unit.is_empty());
        assert!(parse_stats("nothing here").is_none());
    }

    #[test]
    fn chips_take_a_tone_prefix_or_stay_plain() {
        let c = parse_chips("ok: Research completed\ninfo: December 18, 2026 cutoff\nno tone: here\nfree");
        assert_eq!(c[0], (Tone::Ok, "Research completed".into()));
        assert_eq!(c[1].0, Tone::Info);
        assert_eq!(c[2], (Tone::Plain, "no tone: here".into()));
        assert_eq!(c[3], (Tone::Plain, "free".into()));
    }

    #[test]
    fn callout_strips_the_marker_and_keeps_the_body() {
        let b = parse_blocks("> [!WARNING]\n> Careful **now**\n>\n> second");
        let Block::Quote(q) = &b[0] else { panic!("{b:?}") };
        let (k, body) = callout(q).unwrap();
        assert_eq!(k, CalloutKind::Warning);
        let Block::Paragraph(p) = &body[0] else { panic!() };
        assert_eq!(p.text, "Careful now");
        assert!(p.runs.iter().any(|(r, s)| s.bold && &p.text[r.clone()] == "now"));
        assert_eq!(body.len(), 2);
        let plain = parse_blocks("> just a quote");
        let Block::Quote(q) = &plain[0] else { panic!() };
        assert!(callout(q).is_none());
    }

    #[test]
    fn source_pills_are_bare_domains_only() {
        assert!(is_source_pill("reuters.com"));
        assert!(is_source_pill("www.bbc.co.uk"));
        assert!(!is_source_pill("read the docs"));
        assert!(!is_source_pill("v1.2"));
        assert!(!is_source_pill("example."));
    }
}
