//! Hover detail for `/command` and `@file` mentions in a sent message: what the command is, or what the file is.

use std::ops::Range;
use std::path::{Path, PathBuf};

/// Byte ranges of the `/command` and `@file` tokens in `text` (a token starts the text or follows whitespace).
pub(super) fn mention_ranges(text: &str) -> Vec<Range<usize>> {
    let ok = |tok: &str| {
        let mut it = tok.chars();
        match (it.next(), it.next()) {
            (Some('/'), Some(c)) => c.is_alphabetic(),
            (Some('@'), Some(_)) => true,
            _ => false,
        }
    };
    let mut out = Vec::new();
    let mut start = None;
    for (i, ch) in text.char_indices() {
        match (ch.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                if ok(&text[s..i]) {
                    out.push(s..i);
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        if ok(&text[s..]) {
            out.push(s..text.len());
        }
    }
    out
}

/// "12.3 KB" style size.
fn size_label(n: u64) -> String {
    match n {
        0..=1023 => format!("{n} B"),
        1024..=1_048_575 => format!("{:.1} KB", n as f64 / 1024.0),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

/// Detail for an `@file` token: where it resolves, and whether it is a file (with size) or a folder.
pub(super) fn file_detail(token: &str, cwd: &Path) -> String {
    let rel = token.trim_start_matches('@').trim_end_matches([',', '.', ';', ':', ')', '?', '!']);
    let rel = if rel.is_empty() { token.trim_start_matches('@') } else { rel };
    let p = Path::new(rel);
    let full: PathBuf = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
    let shown = full.display().to_string();
    match std::fs::metadata(&full) {
        Ok(m) if m.is_dir() => format!("Folder\n{shown}"),
        Ok(m) => format!("File · {}\n{shown}", size_label(m.len())),
        Err(_) => format!("Not found in this folder\n{shown}"),
    }
}

/// First `max` characters of `s` on one line, with an ellipsis when cut.
fn clip(s: &str, max: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        format!("{}…", one.chars().take(max).collect::<String>().trim_end())
    }
}

/// Detail for a `/command` token: a saved prompt (its text), a skill (its description), or a known command.
/// `known` is the command list the CLI reported (empty before a process runs).
pub(super) fn command_detail(token: &str, cwd: &Path, known: &[String]) -> Option<String> {
    let name = token.trim_start_matches('/').trim_end_matches([',', '.', ';', ':', ')', '?', '!']);
    if name.is_empty() {
        return None;
    }
    if let Some(dir) = crate::prompts::dir() {
        let all = crate::prompts::load(&dir);
        if let Some(p) = crate::prompts::for_env(&all, cwd).into_iter().find(|p| p.name == name) {
            let head = if p.description.trim().is_empty() { clip(&p.body, 200) } else { clip(&p.description, 200) };
            return Some(format!("Saved prompt /{name}\n{head}"));
        }
    }
    let home = ccx_config::scope::home_dir().unwrap_or_default();
    if let Some(s) = ccx_config::inventory::skills(&home, cwd).into_iter().find(|s| s.name == name) {
        let d = clip(&s.description, 240);
        return Some(if d.is_empty() { format!("Skill /{name}") } else { format!("Skill /{name}\n{d}") });
    }
    let is_cmd = known.iter().any(|c| c == name) || crate::menu::BUILTIN_COMMANDS.contains(&name);
    is_cmd.then(|| format!("Command /{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_mentions_after_whitespace_only() {
        let t = "run /review on @src/a.rs, not a/b or @ or /1";
        let got: Vec<&str> = mention_ranges(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(got, ["/review", "@src/a.rs,"]);
    }

    #[test]
    fn file_detail_reports_size_folder_and_missing() {
        let dir = std::env::temp_dir().join(format!("ccx-mention-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), vec![b'x'; 2048]).unwrap();
        assert!(file_detail("@a.txt,", &dir).starts_with("File · 2.0 KB"));
        assert!(file_detail("@sub", &dir).starts_with("Folder"));
        assert!(file_detail("@nope.rs", &dir).starts_with("Not found"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_command_has_detail_and_unknown_does_not() {
        let cwd = std::env::temp_dir();
        let first = crate::menu::BUILTIN_COMMANDS[0];
        assert!(command_detail(&format!("/{first}"), &cwd, &[]).is_some());
        assert!(command_detail("/zzz-not-a-command-zzz", &cwd, &[]).is_none());
    }
}
