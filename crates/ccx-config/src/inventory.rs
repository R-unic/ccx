//! Read-only inventory of what exists on disk (X6a): CLAUDE.md files with their imports, skills, hooks from the
//! settings files, and the project's `.mcp.json`.
//!
//! No secret value is ever returned: MCP `env` and header values are dropped (names only), and the command line of a
//! server is reduced to the program's file name plus the number of arguments.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::scope::Scope;
use crate::writer;

/// Rough token cost of a text: bytes / 4, the same estimate the rest of ccx uses.
pub fn est_tokens(bytes: u64) -> u64 {
    bytes.div_ceil(4)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdFile {
    pub path: PathBuf,
    /// Which scope's instructions this is: user, project, or local (`CLAUDE.local.md`).
    pub scope: Scope,
    pub bytes: u64,
    /// `@path` imports found in the file (resolved relative to it) and which of them do not exist.
    pub imports: Vec<PathBuf>,
    pub broken_imports: Vec<String>,
    /// Estimated tokens of this file plus everything it imports (each file once).
    pub tokens: u64,
}

const MAX_IMPORT_DEPTH: usize = 5;
/// Past this size a CLAUDE.md is flagged: it is paid for on every request.
pub const LARGE_BYTES: u64 = 12_000;

/// `@some/path.md` tokens outside code fences and inline code.
fn import_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut in_code = false;
        let mut prev = ' ';
        let mut word = String::new();
        let mut take = false;
        for c in line.chars().chain(std::iter::once(' ')) {
            if c == '`' {
                in_code = !in_code;
            }
            if take {
                if c.is_whitespace() || c == '`' {
                    let w = word.trim_end_matches(['.', ',', ';', ')']);
                    if w.contains(['/', '.', '~']) && !w.contains('@') {
                        out.push(w.to_owned());
                    }
                    word.clear();
                    take = false;
                } else {
                    word.push(c);
                }
            } else if c == '@' && !in_code && prev.is_whitespace() {
                take = true;
            }
            prev = c;
        }
    }
    out
}

fn resolve_import(from: &Path, tok: &str, home: &Path) -> PathBuf {
    let tok = tok.trim_end_matches(['.', ',', ';', ')']);
    if let Some(rest) = tok.strip_prefix("~/") {
        return home.join(rest);
    }
    let p = Path::new(tok);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        from.parent().unwrap_or(Path::new(".")).join(p)
    }
}

fn md_file(path: &Path, scope: Scope, home: &Path) -> Option<MdFile> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let mut seen = vec![path.to_path_buf()];
    let mut tokens = 0;
    let (imports, broken) = walk(path, home, 0, &mut seen, &mut tokens);
    Some(MdFile { path: path.to_path_buf(), scope, bytes: meta.len(), imports, broken_imports: broken, tokens })
}

/// Reads `path`, adds its tokens, then follows its imports. Returns this file's direct imports and the broken ones.
fn walk(path: &Path, home: &Path, depth: usize, seen: &mut Vec<PathBuf>, tokens: &mut u64) -> (Vec<PathBuf>, Vec<String>) {
    let Ok(text) = std::fs::read_to_string(path) else { return (vec![], vec![]) };
    *tokens += est_tokens(text.len() as u64);
    let (mut imports, mut broken) = (Vec::new(), Vec::new());
    for tok in import_tokens(&text) {
        let target = resolve_import(path, &tok, home);
        if !target.is_file() {
            broken.push(tok);
            continue;
        }
        imports.push(target.clone());
        if depth < MAX_IMPORT_DEPTH && !seen.contains(&target) {
            seen.push(target.clone());
            walk(&target, home, depth + 1, seen, tokens);
        }
    }
    (imports, broken)
}

/// The CLAUDE.md files that apply to `folder`: user, project (root and `.claude/`), and `CLAUDE.local.md`.
pub fn claude_md(home: &Path, folder: &Path) -> Vec<MdFile> {
    [
        (home.join(".claude").join("CLAUDE.md"), Scope::User),
        (folder.join("CLAUDE.md"), Scope::Project),
        (folder.join(".claude").join("CLAUDE.md"), Scope::Project),
        (folder.join("CLAUDE.local.md"), Scope::Local),
    ]
    .into_iter()
    .filter_map(|(p, s)| md_file(&p, s, home))
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    pub scope: Scope,
    /// Front matter problems, empty when fine.
    pub problems: Vec<String>,
    /// The cost of listing it every turn: name + description.
    pub tokens: u64,
}

/// `key: value` pairs of a `---` front matter block (single-line values; surrounding quotes removed).
pub fn front_matter(text: &str) -> Vec<(String, String)> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim) != Some("---") {
        return vec![];
    }
    let mut out = Vec::new();
    for l in lines {
        if l.trim() == "---" {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            if !k.starts_with([' ', '\t']) && !k.trim().is_empty() {
                out.push((k.trim().to_owned(), v.trim().trim_matches(['"', '\'']).to_owned()));
            }
        }
    }
    out
}

fn skills_in(dir: &Path, scope: Scope) -> Vec<Skill> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut out: Vec<Skill> = rd
        .flatten()
        .filter_map(|e| {
            let d = e.path();
            let text = std::fs::read_to_string(d.join("SKILL.md")).ok()?;
            let fm = front_matter(&text);
            let get = |k: &str| fm.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default();
            let (name, description) = (get("name"), get("description"));
            let folder = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut problems = Vec::new();
            if fm.is_empty() {
                problems.push("No front matter (`---` block with `name` and `description`).".to_owned());
            }
            if name.is_empty() {
                problems.push("Missing `name`.".to_owned());
            } else if name != folder {
                problems.push(format!("`name` is \"{name}\" but the folder is \"{folder}\"."));
            }
            if description.is_empty() {
                problems.push("Missing `description`, so Claude cannot tell when to use it.".to_owned());
            }
            let shown = if name.is_empty() { folder } else { name };
            let tokens = est_tokens((shown.len() + description.len()) as u64);
            Some(Skill { name: shown, description, dir: d, scope, problems, tokens })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Skills in `~/.claude/skills` and the project's `.claude/skills` (plugin skills come from the session's init data).
pub fn skills(home: &Path, folder: &Path) -> Vec<Skill> {
    let mut v = skills_in(&home.join(".claude").join("skills"), Scope::User);
    v.extend(skills_in(&folder.join(".claude").join("skills"), Scope::Project));
    v
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    pub scope: Scope,
    pub event: String,
    pub matcher: String,
    pub kind: String,
    /// The command as written (hooks run it, so it is shown in full; it is not a place for secrets).
    pub command: String,
}

/// Hooks from the three settings files, grouped by event in file order.
pub fn hooks(home: &Path, folder: &Path) -> Vec<Hook> {
    let mut out = Vec::new();
    for scope in Scope::ALL {
        let Ok(Some(map)) = writer::read(&scope.settings_path(home, folder)) else { continue };
        let Some(events) = map.get("hooks").and_then(Value::as_object) else { continue };
        for (event, groups) in events {
            for g in groups.as_array().into_iter().flatten() {
                let matcher = g.get("matcher").and_then(Value::as_str).unwrap_or("").to_owned();
                for h in g.get("hooks").and_then(Value::as_array).into_iter().flatten() {
                    let s = |k: &str| h.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                    let kind = if s("type").is_empty() { "command".to_owned() } else { s("type") };
                    let command = if kind == "command" { s("command") } else { s("prompt") };
                    out.push(Hook { scope, event: event.clone(), matcher: matcher.clone(), kind, command });
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    /// `stdio`, `http`, `sse`, ...
    pub transport: String,
    /// Program file name or URL host only; arguments are counted, not shown.
    pub target: String,
    pub arg_count: usize,
    /// Names of `env` variables and headers, never their values.
    pub secret_names: Vec<String>,
}

fn url_host(u: &str) -> String {
    let s = u.split_once("://").map_or(u, |x| x.1);
    s.split(['/', '?', '#']).next().unwrap_or("").rsplit_once('@').map_or_else(|| s.split(['/', '?', '#']).next().unwrap_or("").to_owned(), |x| x.1.to_owned())
}

/// Servers in the project's `.mcp.json`. User-scope servers live in `~/.claude.json`, which is never opened: ask
/// `claude mcp list` for those.
pub fn project_mcp(folder: &Path) -> Vec<McpServer> {
    let Ok(Some(map)) = writer::read(&folder.join(".mcp.json")) else { return vec![] };
    let Some(servers) = map.get("mcpServers").and_then(Value::as_object) else { return vec![] };
    servers
        .iter()
        .map(|(name, v)| {
            let url = v.get("url").and_then(Value::as_str);
            let command = v.get("command").and_then(Value::as_str);
            let transport = v.get("type").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| if url.is_some() { "http".into() } else { "stdio".into() });
            let target = match (command, url) {
                (Some(c), _) => Path::new(c).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| c.to_owned()),
                (None, Some(u)) => url_host(u),
                _ => String::new(),
            };
            let mut secret_names: Vec<String> = ["env", "headers"].iter().filter_map(|k| v.get(*k).and_then(Value::as_object)).flat_map(|o| o.keys().cloned()).collect();
            secret_names.sort();
            McpServer { name: name.clone(), transport, target, arg_count: v.get("args").and_then(Value::as_array).map_or(0, Vec::len), secret_names }
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct Inventory {
    pub claude_md: Vec<MdFile>,
    pub skills: Vec<Skill>,
    pub hooks: Vec<Hook>,
    pub mcp: Vec<McpServer>,
}

impl Inventory {
    pub fn load(home: &Path, folder: &Path) -> Inventory {
        Inventory { claude_md: claude_md(home, folder), skills: skills(home, folder), hooks: hooks(home, folder), mcp: project_mcp(folder) }
    }

    /// Estimated tokens of instructions loaded every turn: CLAUDE.md files (with imports) and skill listings.
    pub fn always_loaded_tokens(&self) -> u64 {
        self.claude_md.iter().map(|m| m.tokens).sum::<u64>() + self.skills.iter().map(|s| s.tokens).sum::<u64>()
    }
}

/// Instructions that appear in more than one CLAUDE.md (same trimmed line of 20+ characters), as (line, files).
pub fn duplicate_instructions(files: &[MdFile]) -> Vec<(String, Vec<PathBuf>)> {
    let mut seen: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f.path) else { continue };
        let mut mine: Vec<&str> = text.lines().map(str::trim).filter(|l| l.len() >= 20 && !l.starts_with('#') && !l.starts_with("```")).collect();
        mine.sort_unstable();
        mine.dedup();
        for l in mine {
            match seen.iter_mut().find(|(s, _)| s == l) {
                Some((_, v)) => v.push(f.path.clone()),
                None => seen.push((l.to_owned(), vec![f.path.clone()])),
            }
        }
    }
    seen.retain(|(_, v)| v.len() > 1);
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn claude_md_imports_and_cost() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("h"), d.path().join("p"));
        write(&proj.join("CLAUDE.md"), "# T\nSee @docs/a.md and @missing.md, not `@code.md`.\n```\n@fenced.md\n```\nmail me@x.com\n");
        write(&proj.join("docs").join("a.md"), "twelve bytes\n@../CLAUDE.md\n");
        write(&home.join(".claude").join("CLAUDE.md"), "user");
        let files = claude_md(&home, &proj);
        assert_eq!(files.len(), 2);
        let p = files.iter().find(|f| f.scope == Scope::Project).unwrap();
        assert_eq!(p.imports.len(), 1); // docs/a.md; `@code.md`, the fenced one and the e-mail are not imports
        assert_eq!(p.broken_imports, ["missing.md"]);
        assert!(p.tokens > est_tokens(p.bytes)); // includes a.md, and the cycle back is read once
    }

    #[test]
    fn skills_front_matter() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("h"), d.path().join("p"));
        write(&home.join(".claude/skills/good/SKILL.md"), "---\nname: good\ndescription: \"Does a thing\"\n---\nbody");
        write(&proj.join(".claude/skills/bad/SKILL.md"), "no front matter");
        write(&proj.join(".claude/skills/odd/SKILL.md"), "---\nname: other\n---\n");
        let s = skills(&home, &proj);
        assert_eq!(s.len(), 3);
        assert!(s.iter().find(|s| s.name == "good").unwrap().problems.is_empty());
        assert_eq!(s.iter().find(|s| s.name == "bad").unwrap().problems.len(), 3);
        let odd = s.iter().find(|s| s.name == "other").unwrap();
        assert!(odd.problems.iter().any(|p| p.contains("folder")) && odd.problems.iter().any(|p| p.contains("description")));
    }

    #[test]
    fn hooks_by_event() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("h"), d.path().join("p"));
        write(&proj.join(".claude/settings.json"), r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"rtk hook"}]}],"Stop":[{"hooks":[{"command":"echo done"}]}]}}"#);
        let h = hooks(&home, &proj);
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].event.as_str(), h[0].matcher.as_str(), h[0].command.as_str()), ("PreToolUse", "Bash", "rtk hook"));
        assert_eq!(h[1].kind, "command");
    }

    #[test]
    fn mcp_never_exposes_secret_values_or_args() {
        let d = tempfile::tempdir().unwrap();
        write(
            &d.path().join(".mcp.json"),
            r#"{"mcpServers":{"a":{"command":"C:\\tools\\node.exe","args":["srv.js","--token","SECRET-ARG"],"env":{"API_KEY":"SECRET-ENV"}},"b":{"type":"http","url":"https://user:pw@api.example.com/mcp?k=SECRET-Q","headers":{"Authorization":"Bearer SECRET-H"}}}}"#,
        );
        let s = project_mcp(d.path());
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].target.as_str(), s[0].arg_count, s[0].secret_names.as_slice()), ("node.exe", 3, &["API_KEY".to_owned()][..]));
        assert_eq!((s[1].transport.as_str(), s[1].target.as_str()), ("http", "api.example.com"));
        let dump = format!("{s:?}");
        assert!(!dump.contains("SECRET") && !dump.contains("pw@"));
    }

    #[test]
    fn duplicates_across_files() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("h"), d.path().join("p"));
        write(&home.join(".claude/CLAUDE.md"), "Always run the tests before committing.\nshort\n");
        write(&proj.join("CLAUDE.md"), "Always run the tests before committing.\nshort\nOther unique instruction here.\n");
        let dup = duplicate_instructions(&claude_md(&home, &proj));
        assert_eq!(dup.len(), 1);
        assert_eq!(dup[0].1.len(), 2);
    }
}
