//! The rest of X6b: new skills from a template, CLAUDE.md saving with a backup, and the argument lists for
//! `claude mcp add` / `claude mcp remove` (the supported way to change MCP servers; ccx never edits `~/.claude.json`).

use std::path::{Path, PathBuf};

use crate::scope::Scope;
use crate::writer::{self, Error};

/// Skill names: lowercase letters, digits and hyphens, at most 64.
pub fn valid_skill_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') && !n.starts_with('-') && !n.ends_with('-')
}

/// Create `<skills_dir>/<name>/SKILL.md` from the template. Never overwrites. Returns the file.
pub fn create_skill(skills_dir: &Path, name: &str, description: &str) -> Result<PathBuf, Error> {
    if !valid_skill_name(name) {
        return Err(Error::Rejected("A skill name is lowercase letters, digits and hyphens (for example `release-notes`).".into()));
    }
    let description = description.trim();
    if description.is_empty() || description.contains('\n') {
        return Err(Error::Rejected("Give a one-line description: it is what lets Claude decide when to use the skill.".into()));
    }
    let dir = skills_dir.join(name);
    let file = dir.join("SKILL.md");
    if file.exists() {
        return Err(Error::Rejected(format!("{} already exists.", file.display())));
    }
    let description = description.replace('"', "'");
    let text = format!("---\nname: {name}\ndescription: \"{description}\"\n---\n\n# {name}\n\nSay what to do, step by step, when this skill applies.\n");
    writer::atomic_write(&file, text.as_bytes())?;
    Ok(file)
}

/// Save a CLAUDE.md after copying the old one to the backup folder. Returns whether it changed.
pub fn save_text(path: &Path, text: &str, backups: Option<&Path>) -> Result<bool, Error> {
    let old = std::fs::read_to_string(path).ok();
    if old.as_deref() == Some(text) {
        return Ok(false);
    }
    if let (Some(dir), true) = (backups, old.is_some()) {
        writer::backup(path, dir)?;
    }
    writer::atomic_write(path, text.as_bytes())?;
    Ok(true)
}

/// Split a command line on spaces, keeping `"quoted parts"` together.
pub fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None::<char>, false);
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                any = true;
            }
            (None, c) if c.is_whitespace() => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn scope_flag(s: Scope) -> &'static str {
    s.name()
}

/// Arguments for `claude mcp add`: a URL becomes an HTTP server, anything else a stdio command with its arguments.
/// No environment variables or headers: those hold secrets and are added in a terminal.
pub fn mcp_add_args(name: &str, target: &str, scope: Scope) -> Result<Vec<String>, String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("A server name uses letters, digits, `-` and `_`.".into());
    }
    let parts = split_args(target);
    let Some(first) = parts.first() else { return Err("Give a command (with arguments) or an https:// URL.".into()) };
    let mut a: Vec<String> = vec!["mcp".into(), "add".into(), "--scope".into(), scope_flag(scope).into()];
    if first.starts_with("http://") || first.starts_with("https://") {
        if parts.len() > 1 {
            return Err("A URL takes no further arguments.".into());
        }
        a.extend(["--transport".into(), "http".into(), name.into(), first.clone()]);
    } else {
        a.extend([name.into(), "--".into()]);
        a.extend(parts);
    }
    Ok(a)
}

pub fn mcp_remove_args(name: &str, scope: Scope) -> Vec<String> {
    vec!["mcp".into(), "remove".into(), "--scope".into(), scope_flag(scope).into(), name.into()]
}

/// `claude mcp list` prints `name: target - status` per server and the target can carry tokens: keep only name and status.
pub fn redact_mcp_list(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|l| {
            let (name, rest) = l.split_once(": ")?;
            if name.contains(' ') {
                return None;
            }
            let status = rest.rsplit_once(" - ").map_or("", |(_, s)| s.trim());
            Some((name.to_owned(), status.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_from_template() {
        let d = tempfile::tempdir().unwrap();
        let f = create_skill(d.path(), "release-notes", "Write release notes from the git log").unwrap();
        let fm = crate::inventory::front_matter(&std::fs::read_to_string(&f).unwrap());
        assert_eq!(fm[0], ("name".into(), "release-notes".into()));
        assert!(create_skill(d.path(), "release-notes", "x").is_err()); // never overwrites
        for bad in ["Bad", "a b", "", "-x", "../x"] {
            assert!(create_skill(d.path(), bad, "d").is_err(), "{bad}");
        }
        assert!(create_skill(d.path(), "ok", "  ").is_err());
    }

    #[test]
    fn md_save_backs_up_once() {
        let d = tempfile::tempdir().unwrap();
        let (f, bk) = (d.path().join("CLAUDE.md"), d.path().join("bk"));
        assert!(save_text(&f, "one", Some(&bk)).unwrap());
        assert!(!bk.exists()); // nothing to back up on creation
        assert!(!save_text(&f, "one", Some(&bk)).unwrap());
        assert!(save_text(&f, "two", Some(&bk)).unwrap());
        assert_eq!(std::fs::read_dir(&bk).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "two");
    }

    #[test]
    fn mcp_args() {
        assert_eq!(mcp_add_args("fs", "npx -y srv \"a b\"", Scope::Local).unwrap(), ["mcp", "add", "--scope", "local", "fs", "--", "npx", "-y", "srv", "a b"]);
        assert_eq!(mcp_add_args("web", "https://x.dev/mcp", Scope::Project).unwrap(), ["mcp", "add", "--scope", "project", "--transport", "http", "web", "https://x.dev/mcp"]);
        assert!(mcp_add_args("bad name", "x", Scope::Local).is_err());
        assert!(mcp_add_args("a", "", Scope::Local).is_err());
        assert!(mcp_add_args("a", "https://x extra", Scope::Local).is_err());
        assert_eq!(mcp_remove_args("fs", Scope::User), ["mcp", "remove", "--scope", "user", "fs"]);
    }

    #[test]
    fn mcp_list_hides_targets() {
        let out = "Checking MCP server health...\n\nfs: npx -y srv --token SECRET - ✓ Connected\nweb: https://x.dev/mcp?k=SECRET (HTTP) - ✗ Failed to connect\n";
        let r = redact_mcp_list(out);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0], ("fs".into(), "✓ Connected".into()));
        assert!(!format!("{r:?}").contains("SECRET"));
    }
}
