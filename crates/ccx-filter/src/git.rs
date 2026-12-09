//! Filters for `git status`, `git log`, `git diff` / `git show`.

/// Git's line-ending notice, printed by `add`, `diff` and others on Windows: `warning: in the working copy of 'f', LF
/// will be replaced by CRLF the next time Git touches it`. It names no problem.
fn is_eol_notice(l: &str) -> bool {
    l.starts_with("warning: in the working copy of '") && (l.ends_with("the next time Git touches it") || l.contains(" will be replaced by "))
}

/// `git add`: the line-ending notices go; everything else (errors, `fatal:`, ignored-path advice) stays.
pub fn add(lines: Vec<String>) -> Vec<String> {
    lines.into_iter().filter(|l| !is_eol_notice(l)).collect()
}

/// `git status`: the `(use "git add <file>..." ...)` hints and line-ending notices go; every file and section header
/// stays. The short format (`-s`, `--porcelain`) folds runs of files with one status in one folder into a line.
pub fn status(lines: Vec<String>) -> Vec<String> {
    let lines: Vec<String> = lines
        .into_iter()
        .filter(|l| {
            let t = l.trim_start();
            !(t.starts_with("(use \"git ") || t.starts_with("(commit or discard the untracked or modified content in submodules)") || is_eol_notice(l))
        })
        .collect();
    match long_to_short(&lines) {
        Some(short) => fold_short(short),
        None => fold_short(lines),
    }
}

/// The long format as `git status -sb` would print it (`## master...origin/master [ahead 2]`, ` M a.rs`, `?? b.rs`),
/// which says the same in about a third of the characters. `None` (the lines stay as they are) for anything it does not
/// know: detached HEAD, unmerged paths, submodule notes, a localized git.
fn long_to_short(lines: &[String]) -> Option<Vec<String>> {
    let mut branch = lines.first()?.strip_prefix("On branch ")?.to_owned();
    let mut track = String::new();
    let mut entries: Vec<String> = Vec::new();
    let mut section = "";
    let mut clean = false;
    for l in &lines[1..] {
        let t = l.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(r) = t.strip_prefix("Your branch is up to date with '") {
            branch = format!("{branch}...{}", r.strip_suffix("'.")?);
        } else if let Some(r) = t.strip_prefix("Your branch is ahead of '") {
            let (up, n) = r.split_once("' by ")?;
            let n: u32 = n.split(' ').next()?.parse().ok()?;
            branch = format!("{branch}...{up}");
            track = format!(" [ahead {n}]");
        } else if let Some(r) = t.strip_prefix("Your branch is behind '") {
            let (up, n) = r.split_once("' by ")?;
            let n: u32 = n.split(' ').next()?.parse().ok()?;
            branch = format!("{branch}...{up}");
            track = format!(" [behind {n}]");
        } else if let Some(r) = t.strip_prefix("Your branch and '") {
            let (up, rest) = r.split_once("' have diverged")?;
            let nums: Vec<u32> = rest.split(' ').filter_map(|w| w.parse().ok()).collect();
            let [a, b] = nums[..] else { return None };
            branch = format!("{branch}...{up}");
            track = format!(" [ahead {a}, behind {b}]");
        } else if t.starts_with("(use \"git ") {
            continue;
        } else if t == "Changes to be committed:" {
            section = "staged";
        } else if t == "Changes not staged for commit:" {
            section = "unstaged";
        } else if t == "Untracked files:" {
            section = "untracked";
        } else if t == "nothing to commit, working tree clean" {
            clean = true;
        } else if t.starts_with("no changes added to commit") || t.starts_with("nothing added to commit") {
            continue;
        } else if l.starts_with('\t') || l.starts_with("        ") {
            let code = |kind: &str| -> Option<char> {
                Some(match kind {
                    "modified" => 'M',
                    "new file" => 'A',
                    "deleted" => 'D',
                    "renamed" => 'R',
                    "copied" => 'C',
                    "typechange" => 'T',
                    _ => return None,
                })
            };
            let (xy, path) = if section == "untracked" {
                ("??".to_owned(), t.to_owned())
            } else {
                let (kind, path) = t.split_once(':')?;
                let c = code(kind)?;
                (if section == "staged" { format!("{c} ") } else { format!(" {c}") }, path.trim().to_owned())
            };
            if section.is_empty() {
                return None;
            }
            entries.push(format!("{xy} {path}"));
        } else {
            return None;
        }
    }
    if entries.is_empty() && !clean {
        return None;
    }
    let mut out = vec![format!("## {branch}{track}")];
    out.extend(entries);
    Some(out)
}

/// A short-format entry `XY path` with a plain, unquoted path that is a file (no `->`, no trailing `/`).
fn short_entry(l: &str) -> Option<(&str, &str, &str)> {
    let b = l.as_bytes();
    if b.len() < 4 || b[2] != b' ' || !b[..2].iter().all(|c| b" MADRCUT?!".contains(c)) || b[3] == b'"' {
        return None;
    }
    let path = &l[3..];
    if path.ends_with('/') || path.contains(" -> ") || path.contains(", ") {
        return None;
    }
    let (dir, name) = path.rsplit_once('/')?;
    Some((&l[..2], dir, name))
}

/// `?? src/a/x.rs`, `?? src/a/y.rs`, `?? src/a/z.rs` become `?? src/a/: x.rs, y.rs, z.rs`. Only when three or more
/// consecutive lines share status and folder; nothing is lost, and the long format is untouched.
fn fold_short(lines: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let Some((st, dir, _)) = short_entry(&lines[i]) else {
            out.push(lines[i].clone());
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < lines.len() && short_entry(&lines[j]).is_some_and(|(s2, d2, _)| s2 == st && d2 == dir) {
            j += 1;
        }
        if j - i >= 3 {
            let names: Vec<&str> = lines[i..j].iter().filter_map(|l| short_entry(l).map(|e| e.2)).collect();
            out.push(format!("{st} {dir}/: {}", names.join(", ")));
        } else {
            out.extend_from_slice(&lines[i..j]);
        }
        i = j;
    }
    out
}

/// `git diff` / `git show`: drops the `index abc123..def456 100644` lines (blob ids the model never needs) and trims
/// each hunk's context to [`KEEP_CONTEXT`] lines either side of a change. File headers, mode changes and every
/// changed line stay. Lossy only when context lines were dropped.
pub fn diff(lines: Vec<String>) -> (Vec<String>, bool) {
    let lines: Vec<String> = lines.into_iter().filter(|l| !is_index_line(l) && !is_eol_notice(l)).collect();
    trim_context(drop_repeated_paths(lines))
}

/// `--- a/f.rs` and `+++ b/f.rs` right after `diff --git a/f.rs b/f.rs` name the same file a second and third time.
/// They go, and so do the `/dev/null` sides of new and deleted files. Renames (two different paths) keep theirs.
fn drop_repeated_paths(lines: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut path: Option<String> = None;
    for l in lines {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            path = rest.len().checked_sub(1).filter(|n| n % 2 == 0).and_then(|n| {
                let (a, b) = (&rest[..n / 2], &rest[n / 2 + 1..]);
                (rest.as_bytes()[n / 2] == b' ' && a.strip_prefix("a/") == b.strip_prefix("b/") && a.starts_with("a/")).then(|| a[2..].to_owned())
            });
        } else if l.starts_with("@@") {
            path = None;
        } else if let Some(p) = &path {
            // `new file mode` / `deleted file mode` already say which side is `/dev/null`.
            if l.strip_prefix("--- a/") == Some(p) || l.strip_prefix("+++ b/") == Some(p) || l == "--- /dev/null" || l == "+++ /dev/null" {
                continue;
            }
        }
        out.push(l);
    }
    out
}

/// Context lines kept either side of a change. Git's default is 3 and 70 % of the characters in recorded `git diff`
/// output were context lines (docs/findings/measurements.md).
const KEEP_CONTEXT: usize = 1;

/// One line of a hunk body: its marker (`' '`, `'+'` or `'-'`), its text without the marker, and a following
/// `\ No newline at end of file` line, which belongs to it.
struct HunkLine {
    kind: char,
    text: String,
    no_eol: Option<String>,
}

/// `@@ -a[,b] +c[,d] @@[ trailer]` as `(a, b, c, d)`. Combined diffs (`@@@`) do not match.
fn parse_hunk_header(l: &str) -> Option<(usize, usize, usize, usize)> {
    let rest = l.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |r: &str| -> Option<(usize, usize)> {
        match r.split_once(',') {
            Some((s, n)) => Some((s.parse().ok()?, n.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let (a, b) = range(old)?;
    let (c, d) = range(new)?;
    Some((a, b, c, d))
}

fn hunk_header(old: (usize, usize), new: (usize, usize), trailer: &str) -> String {
    // Git writes the line *before* the range for an empty one, and leaves `,1` out.
    let r = |(start, len): (usize, usize)| match len {
        1 => start.to_string(),
        0 => format!("{},0", start.saturating_sub(1)),
        n => format!("{start},{n}"),
    };
    format!("@@ -{} +{} @@{trailer}", r(old), r(new))
}

/// The body of a hunk starting at `start`, read by its counted lengths so a message line or the next `diff --git`
/// is never taken for it; and the index after it. `None` for output that does not add up, or for more than git's
/// default 3 context lines on a side (the caller asked for `-U<n>`).
fn read_hunk(lines: &[String], start: usize, old_len: usize, new_len: usize) -> Option<(Vec<HunkLine>, usize)> {
    let (mut ro, mut rn) = (old_len, new_len);
    let mut body: Vec<HunkLine> = Vec::new();
    let mut j = start;
    while j < lines.len() && (ro > 0 || rn > 0 || lines[j].starts_with('\\')) {
        let l = &lines[j];
        if let Some(m) = l.strip_prefix('\\') {
            let last = body.last_mut().filter(|last| last.no_eol.is_none())?;
            last.no_eol = Some(format!("\\{m}"));
            j += 1;
            continue;
        }
        let (kind, text) = match l.chars().next() {
            Some(k @ (' ' | '+' | '-')) => (k, l[1..].to_owned()),
            // A blank context line, its single space trimmed by `generic::clean`.
            None => (' ', String::new()),
            Some(_) => return None,
        };
        if kind != '+' {
            ro = ro.checked_sub(1)?;
        }
        if kind != '-' {
            rn = rn.checked_sub(1)?;
        }
        body.push(HunkLine { kind, text, no_eol: None });
        j += 1;
    }
    // `generic::clean` drops the blank lines that end the output; a last hunk may have ended with blank context.
    if j == lines.len() && ro == rn && ro > 0 {
        body.extend((0..ro).map(|_| HunkLine { kind: ' ', text: String::new(), no_eol: None }));
        ro = 0;
        rn = 0;
    }
    let lead = body.iter().take_while(|h| h.kind == ' ').count();
    let tail = body.iter().rev().take_while(|h| h.kind == ' ').count();
    (ro == 0 && rn == 0 && lead <= 3 && tail <= 3).then_some((body, j))
}

/// Cut the context of every hunk down to [`KEEP_CONTEXT`] lines either side of a change, splitting a hunk where the
/// context between two changes goes. A hunk that does not read cleanly (see [`read_hunk`]), and combined diffs, stay as they are.
fn trim_context(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut out = Vec::with_capacity(lines.len());
    let mut trimmed = false;
    let mut i = 0;
    while i < lines.len() {
        let Some((os, ol, ns, nl)) = parse_hunk_header(&lines[i]) else {
            out.push(lines[i].clone());
            i += 1;
            continue;
        };
        let trailer = lines[i].split_once(" @@").map_or("", |(_, t)| t);
        // A hunk that does not read cleanly stays as it is: its header goes through now, its body as plain lines.
        let Some((body, j)) = read_hunk(&lines, i + 1, ol, nl) else {
            out.push(lines[i].clone());
            i += 1;
            continue;
        };
        // Keep every change and the context lines next to one.
        let n = body.len();
        let mut keep = vec![false; n];
        for (k, h) in body.iter().enumerate() {
            if h.kind != ' ' {
                keep[k.saturating_sub(KEEP_CONTEXT)..(k + KEEP_CONTEXT + 1).min(n)].fill(true);
            }
        }
        if keep.iter().all(|&k| k) {
            out.extend_from_slice(&lines[i..j]);
            i = j;
            continue;
        }
        trimmed = true;
        // Lines before the first one of a hunk, on each side. An empty range starts after the line it names.
        let (mut old_at, mut new_at) = (if ol == 0 { os + 1 } else { os }, if nl == 0 { ns + 1 } else { ns });
        let mut k = 0;
        let mut first = true;
        while k < n {
            if !keep[k] {
                old_at += usize::from(body[k].kind != '+');
                new_at += usize::from(body[k].kind != '-');
                k += 1;
                continue;
            }
            let start = k;
            while k < n && keep[k] {
                k += 1;
            }
            let run = &body[start..k];
            let old_len = run.iter().filter(|h| h.kind != '+').count();
            let new_len = run.iter().filter(|h| h.kind != '-').count();
            out.push(hunk_header((old_at, old_len), (new_at, new_len), if first { trailer } else { "" }));
            first = false;
            for h in run {
                out.push(format!("{}{}", h.kind, h.text));
                out.extend(h.no_eol.clone());
            }
            old_at += old_len;
            new_at += new_len;
        }
        i = j;
    }
    (out, trimmed)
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

/// `Co-Authored-By:` and `Signed-off-by:` trailers: a name and an address on every commit that says nothing about the change.
fn is_attribution(t: &str) -> bool {
    let l = t.to_ascii_lowercase();
    l.starts_with("co-authored-by:") || l.starts_with("signed-off-by:")
}

/// `Wed Dec 9 00:57:22 2026 -0500` as `2026-12-09`; any other date format as it is.
fn short_date(d: &str) -> String {
    let w: Vec<&str> = d.split_whitespace().collect();
    if let [_, mon, day, time, year, _] = w[..] {
        let m = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].iter().position(|x| *x == mon);
        if let (Some(m), Ok(day), true) = (m, day.parse::<u32>(), time.contains(':') && year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit())) {
            return format!("{year}-{:02}-{day:02}", m + 1);
        }
    }
    d.to_owned()
}

/// `git log` in the default format: one line per commit (`hash (refs) subject (date) <author>`) and the first body
/// lines. Other formats (`--oneline`, `--format`) pass through. With patches (`-p`), only the diff filter applies.
pub fn log(lines: Vec<String>) -> (Vec<String>, bool) {
    if !lines.iter().any(|l| header_hash(l).is_some()) {
        return (lines, false);
    }
    if lines.iter().any(|l| l.starts_with("diff --git")) {
        return diff(lines);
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
            if !t.is_empty() && !is_attribution(t) {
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
            line.push_str(&format!(" ({})", short_date(&date)));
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
