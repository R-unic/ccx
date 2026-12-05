//! Filters for `git status`, `git log`, `git diff` / `git show`.

/// `git status`: the `(use "git add <file>..." ...)` hints go; every file and section header stays.
pub fn status(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with("(use \"git ") || t.starts_with("(commit or discard the untracked or modified content in submodules)"))
        })
        .collect()
}

/// `git diff` / `git show`: drops the `index abc123..def456 100644` lines (blob ids the model never needs). Hunks,
/// file headers and mode changes stay.
pub fn diff(lines: Vec<String>) -> Vec<String> {
    lines.into_iter().filter(|l| !is_index_line(l)).collect()
}

fn is_index_line(l: &str) -> bool {
    let Some(rest) = l.strip_prefix("index ") else { return false };
    let ids = rest.split(' ').next().unwrap_or("");
    let ids = ids.replace(',', "");
    match ids.split_once("..") {
        Some((a, b)) => !a.is_empty() && !b.is_empty() && a.chars().chain(b.chars()).all(|c| c.is_ascii_hexdigit()),
        None => false,
    }
}

/// Hash length of a `commit <hash>` header line (40 for SHA-1, 64 for SHA-256), if it is one.
fn header_hash(l: &str) -> Option<&str> {
    let rest = l.strip_prefix("commit ")?;
    let h = rest.split(' ').next()?;
    (matches!(h.len(), 40 | 64) && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
}

/// Body lines kept per commit; the rest is counted in a `[+N lines omitted]` line.
const BODY_LINES: usize = 3;

/// `git log` in the default format: one line per commit (`hash (refs) subject (date) <author>`) and the first body
/// lines. Other formats (`--oneline`, `--format`) pass through. With patches (`-p`), only the diff filter applies.
pub fn log(lines: Vec<String>) -> (Vec<String>, bool) {
    if !lines.iter().any(|l| header_hash(l).is_some()) {
        return (lines, false);
    }
    if lines.iter().any(|l| l.starts_with("diff --git")) {
        return (diff(lines), false);
    }
    let mut out = Vec::new();
    let mut lossy = false;
    let n = lines.len();
    let mut i = 0;
    while i < n {
        let Some(hash) = header_hash(&lines[i]) else {
            out.push(lines[i].clone());
            i += 1;
            continue;
        };
        let refs = lines[i]["commit ".len() + hash.len()..].trim();
        let short = &hash[..7];
        i += 1;
        let (mut author, mut date) = (String::new(), String::new());
        while i < n && !lines[i].is_empty() && !lines[i].starts_with("    ") && header_hash(&lines[i]).is_none() {
            if let Some(a) = lines[i].strip_prefix("Author:") {
                author = a.trim().split(" <").next().unwrap_or("").to_owned();
            } else if let Some(d) = lines[i].strip_prefix("Date:") {
                date = d.trim().to_owned();
            }
            i += 1;
        }
        let mut body = Vec::new();
        while i < n && (lines[i].is_empty() || lines[i].starts_with("    ")) {
            let t = lines[i].trim();
            if !t.is_empty() {
                body.push(t.to_owned());
            }
            i += 1;
        }
        let mut head = short.to_owned();
        if !refs.is_empty() {
            head.push(' ');
            head.push_str(refs);
        }
        let subject = if body.is_empty() { String::new() } else { body.remove(0) };
        let mut line = format!("{head} {subject}");
        if !date.is_empty() {
            line.push_str(&format!(" ({date})"));
        }
        if !author.is_empty() {
            line.push_str(&format!(" <{author}>"));
        }
        out.push(line);
        for b in body.iter().take(BODY_LINES) {
            out.push(format!("  {b}"));
        }
        if body.len() > BODY_LINES {
            out.push(format!("  [+{} lines omitted]", body.len() - BODY_LINES));
            lossy = true;
        }
    }
    (out, lossy)
}
