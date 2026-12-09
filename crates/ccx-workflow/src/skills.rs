//! Project skills a retro may propose edits to (`<project>\.claude\skills\<name>\SKILL.md`). Only an existing skill of the
//! project can be edited: no new skills, no user-level skills (outside the project), no other files in the skill folder.

use std::path::{Path, PathBuf};

/// Longest SKILL.md text a proposal may carry, and the most of one the retro prompt shows.
pub const MAX_SKILL_CHARS: usize = 12_000;
/// Skills shown to the retro.
pub const MAX_SKILLS: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub path: PathBuf,
    pub text: String,
}

/// A skill folder name that cannot point outside `.claude\skills`.
pub fn skill_name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `<folder>\.claude\skills\<name>\SKILL.md`.
pub fn skill_path(folder: &Path, name: &str) -> PathBuf {
    folder.join(".claude").join("skills").join(name).join("SKILL.md")
}

/// The project's skills, by name, at most [`MAX_SKILLS`] (and each text at most [`MAX_SKILL_CHARS`]; a longer skill is
/// left out, since a proposal could not carry it whole).
pub fn project_skills(folder: &Path) -> Vec<Skill> {
    let Ok(rd) = std::fs::read_dir(folder.join(".claude").join("skills")) else { return Vec::new() };
    let mut v: Vec<Skill> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !skill_name_ok(&name) {
                return None;
            }
            let path = skill_path(folder, &name);
            let text = std::fs::read_to_string(&path).ok()?;
            (text.chars().count() <= MAX_SKILL_CHARS).then_some(Skill { name, path, text })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v.truncate(MAX_SKILLS);
    v
}

/// Whether `text` is a whole SKILL.md for skill `name`: front matter that names the same skill and describes it, a
/// body, and a size a proposal may carry.
pub fn valid_skill_text(name: &str, text: &str) -> Result<(), String> {
    if !skill_name_ok(name) {
        return Err(format!("`{name}` is not a valid skill name"));
    }
    if text.chars().count() > MAX_SKILL_CHARS {
        return Err(format!("a skill edit may be at most {MAX_SKILL_CHARS} characters"));
    }
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return Err("a SKILL.md starts with a `---` front matter block".into());
    }
    let mut front = Vec::new();
    let mut closed = false;
    for l in lines.by_ref() {
        if l.trim() == "---" {
            closed = true;
            break;
        }
        front.push(l);
    }
    if !closed {
        return Err("the front matter is not closed with `---`".into());
    }
    let field = |k: &str| front.iter().find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix(':')).map(|v| v.trim().trim_matches(['"', '\'']).to_owned()));
    match field("name") {
        Some(n) if n == name => {}
        Some(n) => return Err(format!("the front matter names the skill `{n}`, not `{name}`")),
        None => return Err("the front matter has no `name:`".into()),
    }
    if field("description").is_none_or(|d| d.is_empty()) {
        return Err("the front matter has no `description:`".into());
    }
    if lines.all(|l| l.trim().is_empty()) {
        return Err("the skill has no body".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "---\nname: review\ndescription: Review a diff\n---\n\nRead the diff first.\n";

    #[test]
    fn a_whole_skill_passes_and_broken_ones_say_why() {
        assert!(valid_skill_text("review", GOOD).is_ok());
        assert!(valid_skill_text("review", &GOOD.replace('\n', "\r\n")).is_ok(), "CRLF files too");
        assert!(valid_skill_text("review", &GOOD.replace("name: review", "name: other")).unwrap_err().contains("`other`"));
        assert!(valid_skill_text("review", "Read the diff.").unwrap_err().contains("front matter"));
        assert!(valid_skill_text("review", "---\nname: review\ndescription: x\n").unwrap_err().contains("not closed"));
        assert!(valid_skill_text("review", "---\nname: review\n---\nbody").unwrap_err().contains("description"));
        assert!(valid_skill_text("review", "---\nname: review\ndescription: x\n---\n\n").unwrap_err().contains("body"));
        assert!(valid_skill_text("../x", GOOD).is_err());
        assert!(valid_skill_text("review", &format!("{GOOD}{}", "x".repeat(MAX_SKILL_CHARS))).unwrap_err().contains("at most"));
    }

    #[test]
    fn names_cannot_climb_out_of_the_skills_folder() {
        for bad in ["", "..", "a/b", "a\\b", "a b", "C:x"] {
            assert!(!skill_name_ok(bad), "{bad:?}");
        }
        assert!(skill_name_ok("fix-lint_2"));
    }

    #[test]
    fn project_skills_lists_the_projects_own_skill_files() {
        let d = tempfile::tempdir().unwrap();
        for (n, t) in [("b-skill", GOOD), ("a-skill", GOOD)] {
            let p = skill_path(d.path(), n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        std::fs::create_dir_all(d.path().join(".claude/skills/empty")).unwrap();
        let names: Vec<String> = project_skills(d.path()).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["a-skill", "b-skill"]);
        assert!(project_skills(&d.path().join("nowhere")).is_empty());
    }
}
