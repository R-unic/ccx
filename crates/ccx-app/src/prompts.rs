//! X1 prompt library: one markdown file per prompt in `%APPDATA%\ccx\prompts\`, with a small front matter
//! (`name`, `description`, `tags`, `scope`, `heavy`). Pure logic: parsing, `{{variables}}`, `---` step separators and
//! ranking. Expansion is client-side; the CLI only ever sees the resulting text.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Prompt {
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    /// `None` = global; `Some(path)` = only offered in that environment folder (`scope: env:<path>`).
    pub env: Option<String>,
    /// Read by the X8 pre-flight usage warning.
    pub heavy: bool,
    pub body: String,
}

/// Longest prompt file read (a runaway file must not stall the menu).
const MAX_BYTES: u64 = 64 * 1024;

pub fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("prompts"))
}

/// Parse one file. The front matter is optional; without a `name` the file stem is used. `None` for an empty body.
pub fn parse(stem: &str, text: &str) -> Option<Prompt> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut p = Prompt { name: stem.to_owned(), ..Default::default() };
    let normalized = text.replace("\r\n", "\n");
    if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            let after = &rest[end + 4..];
            if after.is_empty() || after.starts_with('\n') {
                for line in rest[..end].lines() {
                    let Some((k, v)) = line.split_once(':') else { continue };
                    let v = v.trim().trim_matches('"');
                    match k.trim() {
                        "name" if !v.is_empty() => p.name = v.to_owned(),
                        "description" => p.description = v.to_owned(),
                        "tags" => p.tags = v.trim_matches(['[', ']']).split(',').map(|t| t.trim().trim_matches('"').to_owned()).filter(|t| !t.is_empty()).collect(),
                        "scope" => p.env = v.strip_prefix("env:").map(|e| e.trim().to_owned()).filter(|e| !e.is_empty()),
                        "heavy" => p.heavy = v.eq_ignore_ascii_case("true"),
                        _ => {}
                    }
                }
                p.body = after.trim_start_matches('\n').trim().to_owned();
                return finish(p);
            }
        }
    }
    p.body = text.trim().to_owned();
    finish(p)
}

fn finish(mut p: Prompt) -> Option<Prompt> {
    // A name is typed after `/`, so it cannot hold whitespace.
    p.name = p.name.split_whitespace().collect::<Vec<_>>().join("-");
    (!p.body.is_empty() && !p.name.is_empty()).then_some(p)
}

/// Every prompt in `dir`, sorted by name. Unreadable, oversized or empty files are skipped.
pub fn load(dir: &Path) -> Vec<Prompt> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut v: Vec<Prompt> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("md")) && e.metadata().is_ok_and(|m| m.len() <= MAX_BYTES))
        .filter_map(|e| {
            let stem = e.path().file_stem()?.to_string_lossy().into_owned();
            parse(&stem, &std::fs::read_to_string(e.path()).ok()?)
        })
        .collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    v
}

/// Prompts offered in the environment `cwd` (global ones plus those scoped to it).
pub fn for_env<'a>(all: &'a [Prompt], cwd: &Path) -> Vec<&'a Prompt> {
    let norm = |s: &str| s.trim_end_matches(['/', '\\']).replace('\\', "/").to_lowercase();
    let here = norm(&cwd.to_string_lossy());
    all.iter().filter(|p| p.env.as_ref().is_none_or(|e| norm(e) == here)).collect()
}

/// Names (without braces) of every `{{variable}}` in `body`, first occurrence order, no duplicates.
pub fn variables(body: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut rest = body;
    while let Some(i) = rest.find("{{") {
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else { break };
        let name = after[..j].trim();
        if !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') && !out.iter().any(|o| o == name) {
            out.push(name.to_owned());
        }
        rest = &after[j + 2..];
    }
    out
}

/// Replace each `{{name}}` that `value` knows; others stay as written so the user can fill them in the composer.
pub fn expand(body: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find("}}") {
            Some(j) => {
                match value(after[..j].trim()) {
                    Some(v) => out.push_str(&v),
                    None => out.push_str(&rest[i..i + 2 + j + 2]),
                }
                rest = &after[j + 2..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Split on lines that are exactly `---` (spaces around allowed). Empty steps are dropped; text with no separator is one step.
pub fn steps(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Vec<&str> = vec![];
    let mut fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
        }
        if !fence && line.trim() == "---" {
            out.push(cur.join("\n").trim().to_owned());
            cur.clear();
        } else {
            cur.push(line);
        }
    }
    out.push(cur.join("\n").trim().to_owned());
    out.retain(|s| !s.is_empty());
    out
}

/// Slug usable as a file name (`Fix the tests!` -> `fix-the-tests`).
pub fn slug(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    s.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

/// File text for a prompt (round-trips through [`parse`]).
pub fn to_file(p: &Prompt) -> String {
    let mut s = format!("---\nname: {}\n", p.name);
    if !p.description.is_empty() {
        s += &format!("description: {}\n", p.description.replace('\n', " "));
    }
    if !p.tags.is_empty() {
        s += &format!("tags: [{}]\n", p.tags.join(", "));
    }
    if let Some(e) = &p.env {
        s += &format!("scope: env:{e}\n");
    }
    if p.heavy {
        s += "heavy: true\n";
    }
    s + "---\n" + &p.body + "\n"
}

/// Save under `dir` as `<slug>.md`, never overwriting a different file silently: an existing one is replaced only when it
/// already holds the same prompt name.
pub fn save(dir: &Path, p: &Prompt) -> Result<PathBuf, String> {
    let slug = slug(&p.name);
    if slug.is_empty() {
        return Err("The prompt needs a name.".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{slug}.md"));
    if let Ok(old) = std::fs::read_to_string(&path) {
        if parse(&slug, &old).is_some_and(|o| o.name != p.name) {
            return Err(format!("{} already holds a different prompt.", path.display()));
        }
    }
    let tmp = path.with_extension("md.tmp");
    std::fs::write(&tmp, to_file(p)).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Claude Code custom command text (`.claude/commands/<name>.md`): the body, with a `description` front matter.
pub fn as_claude_command(p: &Prompt) -> String {
    if p.description.is_empty() { format!("{}\n", p.body) } else { format!("---\ndescription: {}\n---\n{}\n", p.description.replace('\n', " "), p.body) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "---\nname: fix tests\ndescription: Run and repair\ntags: [rust, \"ci\"]\nscope: env:C:\\proj\nheavy: true\n---\nRun {{cmd}} on {{branch}}.\n---\nFix {{cmd}} failures.\n";

    #[test]
    fn parses_front_matter_and_body() {
        let p = parse("x", FILE).unwrap();
        assert_eq!((p.name.as_str(), p.description.as_str(), p.heavy), ("fix-tests", "Run and repair", true));
        assert_eq!(p.tags, vec!["rust", "ci"]);
        assert_eq!(p.env.as_deref(), Some("C:\\proj"));
        assert!(p.body.starts_with("Run {{cmd}}") && p.body.contains("\n---\nFix"), "the body keeps its own separators");
        assert_eq!(parse("plain", "just text").unwrap().name, "plain");
        assert!(parse("e", "---\nname: a\n---\n\n").is_none(), "empty body");
        assert_eq!(parse("crlf", "---\r\nname: z\r\n---\r\nbody").unwrap().name, "z");
    }

    #[test]
    fn variables_and_expansion() {
        let b = "Run {{cmd}} on {{ branch }} then {{cmd}}, {{bad name}} {{open";
        assert_eq!(variables(b), vec!["cmd", "branch"]);
        let out = expand(b, |n| (n == "branch").then(|| "main".to_owned()));
        assert_eq!(out, "Run {{cmd}} on main then {{cmd}}, {{bad name}} {{open");
    }

    #[test]
    fn steps_split_on_bare_separators_only() {
        assert_eq!(steps("a\n---\nb\n  ---  \n\n---\nc"), vec!["a", "b", "c"]);
        assert_eq!(steps("one"), vec!["one"]);
        assert_eq!(steps("a\n```\n---\n```\nb"), vec!["a\n```\n---\n```\nb"], "inside a code fence it is content");
        assert!(steps("---\n---").is_empty());
        assert_eq!(steps("a --- b"), vec!["a --- b"]);
    }

    #[test]
    fn scope_filter_save_and_round_trip() {
        let all = vec![Prompt { name: "g".into(), body: "x".into(), ..Default::default() }, Prompt { name: "e".into(), body: "x".into(), env: Some("C:\\Proj\\".into()), ..Default::default() }];
        assert_eq!(for_env(&all, Path::new("c:/proj")).len(), 2);
        assert_eq!(for_env(&all, Path::new("c:/other")).len(), 1);
        let p = parse("x", FILE).unwrap();
        assert_eq!(parse("x", &to_file(&p)).unwrap(), p);
        let d = std::env::temp_dir().join(format!("ccx-prompts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        save(&d, &p).unwrap();
        assert_eq!(load(&d), vec![p.clone()]);
        let other = Prompt { name: "fix_tests".into(), body: "y".into(), ..Default::default() };
        assert_eq!(slug(&other.name), "fix-tests");
        assert!(save(&d, &other).is_err(), "same file, different prompt");
        assert_eq!(slug("!!"), "");
        assert!(as_claude_command(&p).starts_with("---\ndescription: Run and repair\n---\n"));
        std::fs::remove_dir_all(d).ok();
    }
}
