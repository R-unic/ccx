//! A smaller start for every session. The CLI lists each skill with its description before the first message, and every
//! request in the session carries that list. For the skills below the name alone is enough, so ccx asks the CLI for
//! name-only entries (`skillOverrides` in `--settings`); the skill stays usable by Claude and as `/name`.
//!
//! A skill is on the list only if haiku picked it as often without its description as with it, or if its tools do not
//! exist in a ccx session (the desktop app's browser and computer use). Others lost their trigger rules without the
//! description (`learn`, `run`, `plugin-authoring`: 3 of 3 to 0 of 3), so unknown and new skills are left alone.
//! Figures and method: `docs/findings/measurements.md`, "Starting context".

use serde_json::Value;
use std::path::{Path, PathBuf};

/// (skill, description bytes its name-only entry leaves out, measured on CLI 2.1.339).
const SHORT: &[(&str, u64)] = &[
    ("anthropic-skills:built-in-browser", 817),
    ("anthropic-skills:chrome-browser", 751),
    ("anthropic-skills:computer-use", 934),
    ("anthropic-skills:docx", 934),
    ("anthropic-skills:google-workspace", 954),
    ("anthropic-skills:pptx", 960),
    ("anthropic-skills:xlsx", 948),
    ("claude-approvals", 442),
    ("fewer-permission-prompts", 163),
    ("keybindings-help", 228),
    ("schedule", 451),
    ("simplify", 176),
];

/// The skills to list by name only in a session started in `cwd`. Left out: any the user's own settings say something
/// about (`--settings` would override them), and any name the user has a skill or command of their own for. A settings
/// file that cannot be read as JSON means nothing is shortened.
pub fn short_skills(config_dir: &Path, cwd: &Path) -> Vec<(String, u64)> {
    let dirs = settings_dirs(config_dir, cwd);
    let mut taken = Vec::new();
    for file in dirs.iter().flat_map(|d| [d.join("settings.json"), d.join("settings.local.json")]) {
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Vec::new(),
        };
        let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { return Vec::new() };
        // The user's own cap on description length: they have already decided how long the list is.
        if v.get("skillListingMaxDescChars").is_some() {
            return Vec::new();
        }
        if let Some(o) = v.get("skillOverrides").and_then(Value::as_object) {
            taken.extend(o.keys().cloned());
        }
    }
    SHORT
        .iter()
        .filter(|(name, _)| !taken.iter().any(|t| t == name))
        .filter(|(name, _)| name.contains(':') || !dirs.iter().any(|d| d.join("skills").join(name).exists() || d.join("commands").join(format!("{name}.md")).exists()))
        .map(|(name, bytes)| ((*name).to_owned(), *bytes))
        .collect()
}

/// The folders whose settings, skills and commands a session in `cwd` may read. Project ones may sit above the
/// session's folder (a session started in a subfolder).
pub fn settings_dirs(config_dir: &Path, cwd: &Path) -> Vec<PathBuf> {
    std::iter::once(config_dir.to_path_buf()).chain(cwd.ancestors().map(|a| a.join(".claude"))).collect()
}

/// The CLI's own config folder for a session with these variables (`CLAUDE_CONFIG_DIR`, else `~/.claude`).
pub fn config_dir(env: &[(String, String)]) -> Option<PathBuf> {
    let set = env.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR")).map(|(_, v)| PathBuf::from(v));
    set.or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from)).or_else(|| Some(PathBuf::from(std::env::var_os("USERPROFILE")?).join(".claude")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[(String, u64)]) -> Vec<&str> {
        v.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn shortens_the_measured_list_when_the_user_has_said_nothing() {
        let d = tempfile::tempdir().unwrap();
        let got = short_skills(&d.path().join("home"), &d.path().join("proj"));
        assert_eq!(got.len(), SHORT.len());
        // Skills that stop triggering without a description are not on it.
        for keep in ["claude-api", "dataviz", "update-config", "run", "plugin-authoring", "anthropic-skills:learn"] {
            assert!(!names(&got).contains(&keep), "{keep} must keep its description");
        }
    }

    #[test]
    fn leaves_alone_what_the_user_configured_or_wrote() {
        let d = tempfile::tempdir().unwrap();
        let (home, proj) = (d.path().join("home"), d.path().join("proj"));
        write(&home.join("settings.json"), r#"{"skillOverrides":{"anthropic-skills:xlsx":"off"}}"#);
        write(&proj.join(".claude").join("settings.local.json"), r#"{"skillOverrides":{"schedule":"on"}}"#);
        write(&home.join("skills").join("simplify").join("SKILL.md"), "mine");
        write(&proj.join(".claude").join("commands").join("keybindings-help.md"), "mine");
        let got = short_skills(&home, &proj.join("sub"));
        for skip in ["anthropic-skills:xlsx", "schedule", "simplify", "keybindings-help"] {
            assert!(!names(&got).contains(&skip), "{skip}");
        }
        assert!(names(&got).contains(&"anthropic-skills:docx"));
    }

    #[test]
    fn shortens_nothing_when_a_settings_file_is_broken_or_caps_the_list() {
        for text in ["{ not json", r#"{"skillListingMaxDescChars":200}"#] {
            let d = tempfile::tempdir().unwrap();
            write(&d.path().join("home").join("settings.json"), text);
            assert!(short_skills(&d.path().join("home"), &d.path().join("proj")).is_empty(), "{text}");
        }
    }

    #[test]
    fn the_session_folder_variable_wins() {
        let env = vec![("CLAUDE_CONFIG_DIR".to_owned(), "C:/cfg".to_owned())];
        assert_eq!(config_dir(&env), Some(PathBuf::from("C:/cfg")));
    }
}
