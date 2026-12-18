//! Instruction-file counterparts: when a folder (or the user's home) has `CLAUDE.md` but no `AGENTS.md`, or the other
//! way round, a session of the agent that lacks its file gets one made from the other's, so both read the same rules.
//!
//! Never overwrites or touches an existing file. Codex does not follow `@path` imports, so its copy has them inlined;
//! Claude's copy is a one-line `@AGENTS.md` import, so the two cannot drift apart.

use std::path::{Path, PathBuf};

use crate::agent::Agent;

const MAX_DEPTH: usize = 3;

/// The file an agent reads in a folder, plus the file names that already count as having one.
fn names(a: Agent) -> &'static [&'static str] {
    match a {
        Agent::Claude => &["CLAUDE.md", ".claude/CLAUDE.md"],
        Agent::Codex => &["AGENTS.md", "AGENTS.override.md"],
    }
}

/// `@path` lines inlined (relative to `from`, `~/` to `home`); each file once per branch, to a small depth.
fn inline_imports(text: &str, from: &Path, home: &Path, depth: usize, seen: &mut Vec<PathBuf>) -> String {
    let mut out = String::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let tok = line.trim().strip_prefix('@').filter(|t| !fenced && !t.is_empty() && !t.contains(char::is_whitespace) && t.contains(['/', '.', '~']));
        let target = tok.map(|t| match t.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => from.parent().unwrap_or(Path::new(".")).join(t),
        });
        match target.filter(|p| depth < MAX_DEPTH && !seen.contains(p)).and_then(|p| std::fs::read_to_string(&p).ok().map(|s| (p, s))) {
            Some((p, body)) => {
                seen.push(p.clone());
                out.push_str(inline_imports(&body, &p, home, depth + 1, seen).trim_end());
                seen.pop();
            }
            None => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

/// Makes `dir`'s file for `target` from the other agent's, if `dir` has the other's and not its own. Returns the path.
fn counterpart_in(dir: &Path, home: &Path, target: Agent) -> Option<PathBuf> {
    if names(target).iter().any(|n| dir.join(n).is_file()) {
        return None;
    }
    let other = if target == Agent::Claude { Agent::Codex } else { Agent::Claude };
    let source = names(other).iter().map(|n| dir.join(n)).find(|p| p.is_file())?;
    let (path, body) = match target {
        Agent::Claude => (dir.join("CLAUDE.md"), "@AGENTS.md\n".to_owned()),
        Agent::Codex => {
            let text = std::fs::read_to_string(&source).ok()?;
            let name = source.strip_prefix(dir).unwrap_or(&source).to_string_lossy().replace('\\', "/");
            let note = format!("<!-- Made by ccx from {name} because this folder had no AGENTS.md. Edit freely; ccx never changes it again. -->\n\n");
            (dir.join("AGENTS.md"), note + &inline_imports(&text, &source, home, 0, &mut vec![source.clone()]))
        }
    };
    std::fs::write(&path, body).ok()?;
    Some(path)
}

/// Run before `target`'s session starts in `cwd`: the project's file, then the user-level one (`~/.codex/AGENTS.md`
/// or `~/.claude/CLAUDE.md`, only when that agent's home folder already exists). Returns what it created.
pub fn ensure_counterparts(home: &Path, cwd: &Path, target: Agent) -> Vec<PathBuf> {
    let mut made: Vec<PathBuf> = counterpart_in(cwd, home, target).into_iter().collect();
    let user = home.join(target.home_dir_name());
    if user.is_dir() {
        let other = home.join(if target == Agent::Claude { Agent::Codex } else { Agent::Claude }.home_dir_name());
        // User-level files sit in the agent's own folder under different names than a project's.
        let (mine, theirs) = match target {
            Agent::Claude => (user.join("CLAUDE.md"), other.join("AGENTS.md")),
            Agent::Codex => (user.join("AGENTS.md"), other.join("CLAUDE.md")),
        };
        if !mine.is_file() && !user.join("AGENTS.override.md").is_file() && theirs.is_file() {
            let body = match target {
                Agent::Claude => format!("@{}\n", theirs.to_string_lossy().replace('\\', "/")),
                Agent::Codex => std::fs::read_to_string(&theirs)
                    .map(|t| format!("<!-- Made by ccx from ~/{}/CLAUDE.md because there was no AGENTS.md. Edit freely; ccx never changes it again. -->\n\n{}", Agent::Claude.home_dir_name(), inline_imports(&t, &theirs, home, 0, &mut vec![theirs.clone()])))
                    .unwrap_or_default(),
            };
            if !body.is_empty() && std::fs::write(&mine, body).is_ok() {
                made.push(mine);
            }
        }
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn codex_gets_agents_md_with_imports_inlined() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("home"), d.path().join("proj"));
        w(&proj.join("CLAUDE.md"), "# Rules\n@docs/a.md\nkeep @this\n```\n@docs/a.md\n```\n");
        w(&proj.join("docs/a.md"), "imported text\n");
        let made = ensure_counterparts(&home, &proj, Agent::Codex);
        assert_eq!(made, vec![proj.join("AGENTS.md")]);
        let t = std::fs::read_to_string(proj.join("AGENTS.md")).unwrap();
        assert!(t.contains("# Rules\nimported text\nkeep @this\n```\n@docs/a.md\n```"), "{t}");
        assert!(t.starts_with("<!-- Made by ccx from CLAUDE.md"));
    }

    #[test]
    fn claude_gets_an_import_of_agents_md() {
        let d = tempfile::tempdir().unwrap();
        let proj = d.path().join("proj");
        w(&proj.join("AGENTS.md"), "rules\n");
        assert_eq!(ensure_counterparts(&d.path().join("home"), &proj, Agent::Claude), vec![proj.join("CLAUDE.md")]);
        assert_eq!(std::fs::read_to_string(proj.join("CLAUDE.md")).unwrap(), "@AGENTS.md\n");
    }

    #[test]
    fn existing_or_missing_sources_change_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("home"), d.path().join("proj"));
        w(&proj.join("CLAUDE.md"), "a");
        w(&proj.join("AGENTS.md"), "mine");
        assert!(ensure_counterparts(&home, &proj, Agent::Codex).is_empty());
        assert_eq!(std::fs::read_to_string(proj.join("AGENTS.md")).unwrap(), "mine");
        let empty = d.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(ensure_counterparts(&home, &empty, Agent::Codex).is_empty());
        assert!(!empty.join("AGENTS.md").exists());
    }

    #[test]
    fn user_level_file_is_made_only_when_the_agent_home_exists() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("home"), d.path().join("proj"));
        std::fs::create_dir_all(&proj).unwrap();
        w(&home.join(".claude/CLAUDE.md"), "global\n@RTK.md\n");
        w(&home.join(".claude/RTK.md"), "rtk text\n");
        assert!(ensure_counterparts(&home, &proj, Agent::Codex).is_empty());
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        assert_eq!(ensure_counterparts(&home, &proj, Agent::Codex), vec![home.join(".codex/AGENTS.md")]);
        let t = std::fs::read_to_string(home.join(".codex/AGENTS.md")).unwrap();
        assert!(t.contains("global\nrtk text\n"), "{t}");
        assert!(ensure_counterparts(&home, &proj, Agent::Codex).is_empty());
    }
}
