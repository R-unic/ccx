//! HTML -> markdown for the preview of embedded HTML: a small tag walker for the common document tags, with no scripts,
//! styles, images or network, so the result is shown by the ordinary markdown view.

/// Tags whose whole content is dropped.
const SKIP: [&str; 7] = ["script", "style", "head", "svg", "noscript", "template", "iframe"];
/// Tags that start and end a paragraph.
const BLOCKS: [&str; 15] = ["p", "div", "section", "article", "header", "footer", "main", "nav", "aside", "figure", "figcaption", "details", "summary", "center", "form"];

struct Out {
    s: String,
    pre: bool,
    links: Vec<Option<String>>,
    /// Open lists: (ordered, next number).
    lists: Vec<(bool, u32)>,
    row: usize,
    cells: usize,
}

impl Out {
    fn newline(&mut self) {
        if !self.s.is_empty() && !self.s.ends_with('\n') {
            self.s.push('\n');
        }
    }

    fn blank(&mut self) {
        self.newline();
        if !self.s.is_empty() && !self.s.ends_with("\n\n") {
            self.s.push('\n');
        }
    }

    fn text(&mut self, t: &str) {
        if self.pre {
            self.s.push_str(t);
            return;
        }
        for c in t.chars() {
            if c.is_whitespace() {
                if !(self.s.is_empty() || self.s.ends_with(['\n', ' '])) {
                    self.s.push(' ');
                }
            } else {
                self.s.push(c);
            }
        }
    }
}

/// Markdown text for `src`. Unknown tags are dropped and their content kept.
pub fn html_to_markdown(src: &str) -> String {
    let lower = src.to_ascii_lowercase();
    let mut o = Out { s: String::new(), pre: false, links: Vec::new(), lists: Vec::new(), row: 0, cells: 0 };
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            i += rest.find("-->").map_or(rest.len(), |e| e + 3);
            continue;
        }
        let is_tag = rest.starts_with('<') && rest[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let end = if is_tag { rest.find('>') } else { None };
        let Some(end) = end else {
            // Text up to the next `<` (or the lone `<` itself).
            let stop = rest[1..].find('<').map_or(rest.len(), |p| p + 1);
            o.text(&decode(&rest[..stop]));
            i += stop;
            continue;
        };
        let tag = &rest[1..end];
        i += end + 1;
        let closing = tag.starts_with('/');
        let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase();
        if !closing && SKIP.contains(&name.as_str()) && !tag.ends_with('/') {
            let close = format!("</{name}");
            i = lower[i..].find(&close).map_or(src.len(), |p| lower[i + p..].find('>').map_or(src.len(), |g| i + p + g + 1));
            continue;
        }
        element(&mut o, &name, closing, tag);
    }
    let mut out = String::new();
    let (mut blanks, mut fenced) = (0, false);
    for line in o.s.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        // Runs of blank lines collapse to one, except inside a code fence.
        if line.trim().is_empty() && !fenced {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

fn element(o: &mut Out, name: &str, closing: bool, tag: &str) {
    let open = !closing;
    match name {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            o.blank();
            if open {
                let n = name[1..].parse::<usize>().unwrap_or(1);
                o.s.push_str(&"#".repeat(n));
                o.s.push(' ');
            }
        }
        n if BLOCKS.contains(&n) => o.blank(),
        "br" => o.s.push_str("  \n"),
        "hr" => {
            o.blank();
            o.s.push_str("---");
            o.blank();
        }
        "strong" | "b" => o.s.push_str("**"),
        "em" | "i" => o.s.push('*'),
        "del" | "s" | "strike" => o.s.push_str("~~"),
        "code" if !o.pre => o.s.push('`'),
        "pre" => {
            if open {
                o.blank();
                o.s.push_str("```\n");
                o.pre = true;
            } else {
                o.pre = false;
                o.newline();
                o.s.push_str("```");
                o.blank();
            }
        }
        "a" => {
            if open {
                let href = attr(tag, "href");
                if href.is_some() {
                    o.s.push('[');
                }
                o.links.push(href);
            } else if let Some(Some(h)) = o.links.pop() {
                o.s.push_str(&format!("]({h})"));
            }
        }
        "ul" | "ol" => {
            if open {
                if o.lists.is_empty() { o.blank() } else { o.newline() }
                let start = attr(tag, "start").and_then(|s| s.trim().parse().ok()).unwrap_or(1);
                o.lists.push((name == "ol", start));
            } else {
                o.lists.pop();
                if o.lists.is_empty() { o.blank() } else { o.newline() }
            }
        }
        "li" if open => {
            o.newline();
            let depth = o.lists.len().saturating_sub(1);
            o.s.push_str(&"   ".repeat(depth));
            match o.lists.last_mut() {
                Some((true, n)) => {
                    o.s.push_str(&format!("{n}. "));
                    *n += 1;
                }
                _ => o.s.push_str("- "),
            }
        }
        "blockquote" => {
            o.blank();
            if open {
                o.s.push_str("> ");
            }
        }
        "img" if open => {
            let alt = attr(tag, "alt").filter(|a| !a.trim().is_empty());
            o.s.push_str(&match alt {
                Some(a) => format!("[image: {}]", a.trim()),
                None => "[image]".into(),
            });
        }
        "table" => {
            o.blank();
            o.row = 0;
        }
        "tr" => {
            if open {
                o.newline();
                o.cells = 0;
            } else {
                o.s.push_str("|\n");
                if o.row == 0 {
                    o.s.push('|');
                    o.s.push_str(&"---|".repeat(o.cells.max(1)));
                    o.s.push('\n');
                }
                o.row += 1;
            }
        }
        "th" | "td" => {
            if open {
                o.s.push_str("| ");
                o.cells += 1;
            } else {
                o.s.push(' ');
            }
        }
        _ => {}
    }
}

/// The value of attribute `name` in the text of one tag, quoted or bare.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = lower[from..].find(name) {
        let at = from + p;
        from = at + name.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let after = tag[from..].trim_start();
        if !before_ok || !after.starts_with('=') {
            continue;
        }
        let v = after[1..].trim_start();
        let val = match v.chars().next()? {
            q @ ('"' | '\'') => v[1..].split(q).next()?.to_string(),
            _ => v.split(|c: char| c.is_whitespace() || c == '>').next()?.to_string(),
        };
        return Some(decode(&val));
    }
    None
}

fn decode(t: &str) -> String {
    if !t.contains('&') {
        return t.to_string();
    }
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let ent = rest.find(';').filter(|&e| e <= 10).map(|e| (&rest[1..e], e));
        let ch = ent.and_then(|(n, _)| match n {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => n.strip_prefix('#').and_then(|d| match d.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => d.parse().ok(),
            }).and_then(char::from_u32),
        });
        match (ch, ent) {
            (Some(c), Some((_, e))) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_paragraphs_and_inline() {
        let m = html_to_markdown("<h1>Title</h1><p>Some <b>bold</b>, <em>it</em> and <code>x</code>.</p>");
        assert_eq!(m, "# Title\n\nSome **bold**, *it* and `x`.");
    }

    #[test]
    fn links_lists_and_entities() {
        let m = html_to_markdown("<ul><li>a &amp; b</li><li><a href=\"https://x.io\">site</a></li></ul><ol start=3><li>c</li></ol>");
        assert_eq!(m, "- a & b\n- [site](https://x.io)\n\n3. c");
    }

    #[test]
    fn scripts_styles_and_comments_are_dropped() {
        let m = html_to_markdown("<html><head><title>t</title><style>p{}</style></head><body><!-- hi --><script>alert(1)</script><p>ok</p></body></html>");
        assert_eq!(m, "ok");
    }

    #[test]
    fn pre_keeps_whitespace_and_table_gets_a_header_rule() {
        let m = html_to_markdown("<pre>a\n  b</pre><table><tr><th>H</th><th>I</th></tr><tr><td>1</td><td>2</td></tr></table>");
        assert_eq!(m, "```\na\n  b\n```\n\n| H | I |\n|---|---|\n| 1 | 2 |");
    }

    #[test]
    fn stray_angle_brackets_stay_text() {
        assert_eq!(html_to_markdown("1 < 2 and 3 > 2"), "1 < 2 and 3 > 2");
    }
}
