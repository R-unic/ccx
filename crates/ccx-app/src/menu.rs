//! Pure logic for the composer's `/` command menu and `@` file mentions: trigger detection, fuzzy ranking, applying a
//! choice, and a bounded, gitignore-aware project file index (built on a background thread by the caller).

use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Slash,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub kind: Kind,
    /// Byte offset of the `/` or `@`.
    pub start: usize,
    pub query: String,
}

/// Claude Code's built-in slash commands, offered until the CLI reports its own list (it only does once a process runs).
pub const BUILTIN_COMMANDS: &[&str] = &[
    "clear", "compact", "config", "context", "cost", "doctor", "help", "init", "memory", "model", "permissions", "review", "security-review", "status", "usage",
];

/// The token before the cursor decides: `@word` anywhere, or `/word` only at the very start of the message.
pub fn detect(text: &str, cursor: usize) -> Option<Trigger> {
    let cursor = cursor.min(text.len());
    if !text.is_char_boundary(cursor) {
        return None;
    }
    let head = &text[..cursor];
    let start = head.rfind(char::is_whitespace).map(|i| i + head[i..].chars().next().map_or(1, char::len_utf8)).unwrap_or(0);
    let token = &head[start..];
    let query = token.get(1..)?.to_owned();
    match token.chars().next()? {
        '@' => Some(Trigger { kind: Kind::File, start, query: query.trim_start_matches('"').to_owned() }),
        '/' if start == 0 => Some(Trigger { kind: Kind::Slash, start, query }),
        _ => None,
    }
}

/// Case-insensitive subsequence match. Higher is better: prefix, word-start and consecutive hits, shorter candidates.
pub fn fuzzy(query: &str, cand: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let q: Vec<char> = query.to_lowercase().chars().collect();
    let c: Vec<char> = cand.to_lowercase().chars().collect();
    let (mut qi, mut score, mut last) = (0usize, 0i32, None::<usize>);
    for (ci, ch) in c.iter().enumerate() {
        if qi < q.len() && *ch == q[qi] {
            score += 10;
            if last == Some(ci.wrapping_sub(1)) {
                score += 15;
            }
            if ci == 0 || matches!(c[ci - 1], '/' | '\\' | '-' | '_' | '.' | ' ' | ':') {
                score += 12;
            }
            last = Some(ci);
            qi += 1;
        }
    }
    (qi == q.len()).then(|| score - (c.len() as i32) / 4 + if c.starts_with(&q) { 40 } else { 0 })
}

/// Every candidate matching `query`, best first (ties keep input order).
pub fn rank<'a>(query: &str, cands: impl IntoIterator<Item = &'a String>) -> Vec<&'a String> {
    let mut v: Vec<(i32, usize, &String)> = cands.into_iter().enumerate().filter_map(|(i, c)| fuzzy(query, c).map(|s| (s, i, c))).collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    v.into_iter().map(|x| x.2).collect()
}

/// Text and cursor after choosing `choice` for `t`. Slash gives `/cmd `, a file gives `@path ` (quoted when it has spaces).
pub fn apply(text: &str, t: &Trigger, cursor: usize, choice: &str) -> (String, usize) {
    let ins = match t.kind {
        Kind::Slash => format!("/{choice} "),
        Kind::File if choice.contains(' ') => format!("@\"{choice}\" "),
        Kind::File => format!("@{choice} "),
    };
    let cursor = cursor.min(text.len());
    let out = format!("{}{}{}", &text[..t.start], ins, &text[cursor..]);
    (out, t.start + ins.len())
}

const SKIP_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "out", "__pycache__", "venv"];
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: usize = 8;

/// Simple `.gitignore` handling: plain names and `*.ext` patterns from the root file. Anything cleverer is left to `git`.
struct Ignore {
    names: Vec<String>,
    suffixes: Vec<String>,
}

impl Ignore {
    fn load(root: &Path) -> Ignore {
        let mut i = Ignore { names: vec![], suffixes: vec![] };
        for l in std::fs::read_to_string(root.join(".gitignore")).unwrap_or_default().lines() {
            let l = l.trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with('!') {
                continue;
            }
            let l = l.trim_start_matches('/').trim_end_matches('/');
            if let Some(ext) = l.strip_prefix('*') {
                if !ext.contains(['*', '/', '?']) {
                    i.suffixes.push(ext.to_owned());
                }
            } else if !l.contains(['*', '/', '?', '[']) {
                i.names.push(l.to_owned());
            }
        }
        i
    }

    fn hides(&self, name: &str, is_dir: bool) -> bool {
        (name.starts_with('.') && name != ".github")
            || (is_dir && SKIP_DIRS.contains(&name))
            || self.names.iter().any(|n| n == name)
            || self.suffixes.iter().any(|s| name.ends_with(s.as_str()))
    }
}

/// Relative, `/`-separated file paths under `root`: hidden and ignored entries skipped, bounded in count and depth.
pub fn index_files(root: &Path) -> Vec<String> {
    let ignore = Ignore::load(root);
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries.into_iter().rev() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ignore.hides(&name, ft.is_dir()) || ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((e.path(), depth + 1));
                }
            } else if let Ok(rel) = e.path().strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= MAX_FILES {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_slash_only_at_message_start_and_at_anywhere() {
        let t = detect("/rev", 4).unwrap();
        assert_eq!((t.kind, t.start, t.query.as_str()), (Kind::Slash, 0, "rev"));
        assert!(detect("hello /rev", 10).is_none());
        let t = detect("look at @src/ma", 15).unwrap();
        assert_eq!((t.kind, t.start, t.query.as_str()), (Kind::File, 8, "src/ma"));
        assert!(detect("mail me@x.com", 13).is_none());
        assert!(detect("@a b", 4).is_none(), "whitespace ends the token");
        assert_eq!(detect("é @x", 5).unwrap().query, "x");
        assert!(detect("plain", 5).is_none());
    }

    #[test]
    fn ranks_prefix_and_word_starts_first() {
        let c: Vec<String> = ["review", "security-review", "init", "code-review"].iter().map(|s| s.to_string()).collect();
        let r = rank("rev", &c);
        assert_eq!(r[0], "review");
        assert!(r.contains(&&"code-review".to_string()) && !r.contains(&&"init".to_string()));
        assert_eq!(rank("", &c).len(), c.len(), "an empty query lists everything");
        assert!(fuzzy("zzz", "review").is_none());
        let files: Vec<String> = ["docs/readme.md", "src/main.rs", "src/menu.rs"].iter().map(|s| s.to_string()).collect();
        assert_eq!(rank("main", &files)[0], "src/main.rs");
    }

    #[test]
    fn apply_replaces_the_token_and_places_the_cursor() {
        let t = detect("see @sr and more", 7).unwrap();
        let (s, c) = apply("see @sr and more", &t, 7, "src/main.rs");
        assert_eq!((s.as_str(), c), ("see @src/main.rs  and more", 17));
        let t = detect("/re", 3).unwrap();
        assert_eq!(apply("/re", &t, 3, "review"), ("/review ".to_owned(), 8));
        let t = detect("@a", 2).unwrap();
        assert_eq!(apply("@a", &t, 2, "my dir/a.txt").0, "@\"my dir/a.txt\" ");
    }

    #[test]
    fn index_skips_hidden_ignored_and_build_dirs() {
        let d = std::env::temp_dir().join(format!("ccx-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for f in ["src/main.rs", "src/deep/x.rs", "README.md", ".git/config", "target/debug/a", "node_modules/p/i.js", "secret/k.txt", "a.log", ".github/w.yml"] {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x").unwrap();
        }
        std::fs::write(d.join(".gitignore"), "secret/\n*.log\n# c\n").unwrap();
        let mut got = index_files(&d);
        got.sort();
        assert_eq!(got, vec![".github/w.yml", "README.md", "src/deep/x.rs", "src/main.rs"]);
        std::fs::remove_dir_all(d).ok();
    }
}
