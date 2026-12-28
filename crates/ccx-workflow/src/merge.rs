//! Merging learned rules (W6, no tokens): a retro may replace several `CLAUDE.md` lines that say the same thing with
//! one. Only ccx's own lines, those under `## Learned from retros`, can be merged, never what the owner wrote elsewhere;
//! this module checks a proposed merge against the file, applies it and undoes it.

use std::path::Path;

use ccx_config::writer::atomic_write;

use crate::inbox::{lines_at, newline_of, SECTION};

/// Fewest learned lines before a retro is told it may merge them.
pub const MIN_LINES: usize = 3;

/// A line's words without its list marker.
pub(crate) fn bare(line: &str) -> &str {
    let l = line.trim();
    l.strip_prefix("- ").unwrap_or(l).trim()
}

/// The lines of `md` that a merge may replace: the top-level bullets of the learned section that stand on one line.
pub fn learned(md: &str) -> Vec<&str> {
    let lines: Vec<&str> = md.lines().map(str::trim_end).collect();
    let Some(at) = lines.iter().position(|l| l.trim_start_matches('\u{feff}') == SECTION) else { return Vec::new() };
    let end = lines[at + 1..].iter().position(|l| l.starts_with("## ") || l.starts_with("# ")).map_or(lines.len(), |i| at + 1 + i);
    (at + 1..end)
        // An indented line below belongs to the bullet, which would be left without it.
        .filter(|&i| lines[i].starts_with("- ") && !lines.get(i + 1).is_some_and(|n| n.starts_with([' ', '\t']) && !n.trim().is_empty()))
        .map(|i| lines[i])
        .collect()
}

/// A proposed merge held against `md`: the lines it names as they stand in the file, in file order, and the new line with
/// its list marker. `None` unless it names two or more learned lines, is one line and is shorter than what it replaces.
pub fn vet(md: &str, text: &str, replaces: &[String]) -> Option<(String, Vec<String>)> {
    let have = learned(md);
    let mut at = Vec::new();
    for r in replaces {
        at.push(have.iter().position(|l| bare(l) == bare(r))?);
    }
    at.sort_unstable();
    at.dedup();
    let text = bare(text);
    if at.len() < 2 || text.is_empty() || text.contains('\n') {
        return None;
    }
    let old: Vec<String> = at.iter().map(|&i| have[i].to_owned()).collect();
    let text = format!("- {text}");
    (text.chars().count() < old.iter().map(|l| l.chars().count()).sum()).then_some((text, old))
}

/// What the old lines name in backticks that the new line does not: a sign the merge lost something, for the reviewer.
pub fn dropped_names(old: &[String], new: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in old {
        for name in l.split('`').skip(1).step_by(2) {
            if !name.is_empty() && !new.contains(name) && !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    atomic_write(path, text.as_bytes()).map_err(|e| format!("could not write {}: {e}", path.display()))
}

/// Put `new` where the first of the `old` lines stands and take the others out. Nothing is written unless all are there.
pub(crate) fn apply(path: &Path, old: &[String], new: &str) -> Result<(), String> {
    let content = read(path)?;
    let nl = newline_of(&content);
    let mut lines: Vec<String> = content.split_inclusive('\n').map(str::to_owned).collect();
    // ccx's own copy is under the heading; the same words elsewhere are not touched.
    let from = lines.iter().position(|l| l.trim_start_matches('\u{feff}').trim_end() == SECTION).unwrap_or(0);
    let mut at = Vec::new();
    for o in old {
        let i = (from..lines.len()).find(|&i| !at.contains(&i) && lines[i].trim_end() == o);
        at.push(i.ok_or("a line it would replace is no longer in CLAUDE.md as it was; Reject it.")?);
    }
    at.sort_unstable();
    let Some(&first) = at.first() else { return Err("it names no lines".into()) };
    let ending = if lines[first].ends_with('\n') { nl } else { "" };
    lines[first] = format!("{}{ending}", new.trim().replace("\r\n", "\n").replace('\n', nl));
    for &i in at[1..].iter().rev() {
        lines.remove(i);
    }
    write(path, &lines.concat())
}

/// Put the `old` lines back where `new` stands.
pub(crate) fn undo(path: &Path, new: &str, old: &[String]) -> Result<(), String> {
    let content = read(path)?;
    let nl = newline_of(&content);
    let body = new.trim().replace("\r\n", "\n").replace('\n', nl);
    let at = lines_at(&content, &body).ok_or("the merged line is no longer in CLAUDE.md as it was added.")?;
    let mut out = content.clone();
    out.replace_range(at..at + body.len(), &old.join(nl));
    write(path, &out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# P\r\n\r\n- Mine, not ccx's: `a.rs` is big.\r\n\r\n## Learned from retros\r\n\r\n- `a.rs` is big: search first.\r\n- Keep builds on D.\r\n- `b.rs` is big too: search before reading.\r\n- A rule with more below\r\n  that belongs to it.\r\n\r\n## Other\r\n\r\n- `c.rs` is big.\r\n";

    fn owned(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn only_one_line_bullets_of_the_learned_section_can_be_merged() {
        assert_eq!(learned(MD), ["- `a.rs` is big: search first.", "- Keep builds on D.", "- `b.rs` is big too: search before reading."]);
        assert!(learned("# P\n- x\n").is_empty());
    }

    #[test]
    fn a_merge_names_two_learned_lines_and_is_shorter() {
        let (a, b) = ("`b.rs` is big too: search before reading.", "- `a.rs` is big: search first.");
        let (text, old) = vet(MD, "`a.rs` and `b.rs` are big: search first.", &owned(&[a, b])).unwrap();
        assert_eq!(text, "- `a.rs` and `b.rs` are big: search first.");
        assert_eq!(old, ["- `a.rs` is big: search first.", "- `b.rs` is big too: search before reading."], "file order");
        assert!(vet(MD, "x", &owned(&[a])).is_none(), "one line is not a merge");
        assert!(vet(MD, "x", &owned(&[b, b])).is_none(), "the same line twice");
        assert!(vet(MD, "x", &owned(&[b, "`c.rs` is big."])).is_none(), "not under the heading");
        assert!(vet(MD, "x\ny", &owned(&[a, b])).is_none(), "one line");
        assert!(vet(MD, &"long ".repeat(40), &owned(&[a, b])).is_none(), "longer than what it replaces");
    }

    #[test]
    fn apply_and_undo_keep_the_rest_and_the_line_endings() {
        let d = tempfile::tempdir().unwrap();
        let md = d.path().join("CLAUDE.md");
        std::fs::write(&md, MD).unwrap();
        let old = owned(&["- `a.rs` is big: search first.", "- `b.rs` is big too: search before reading."]);
        apply(&md, &old, "- `a.rs`, `b.rs`: search first.").unwrap();
        let now = std::fs::read_to_string(&md).unwrap();
        assert!(now.contains("## Learned from retros\r\n\r\n- `a.rs`, `b.rs`: search first.\r\n- Keep builds on D.\r\n- A rule"), "{now:?}");
        assert!(now.contains("- Mine, not ccx's: `a.rs` is big.") && !now.contains("search before reading"));
        assert!(apply(&md, &old, "- again").is_err(), "the lines are gone");
        undo(&md, "- `a.rs`, `b.rs`: search first.", &old).unwrap();
        let back = std::fs::read_to_string(&md).unwrap();
        assert!(back.contains("- `a.rs` is big: search first.\r\n- `b.rs` is big too: search before reading.\r\n- Keep builds on D."), "{back:?}");
        assert_eq!(back.len(), MD.len());
    }

    #[test]
    fn names_the_new_line_lost_are_listed() {
        let old = owned(&["- `a.rs` and `b.rs` are big.", "- `a.rs` again, use `grep -n`."]);
        assert_eq!(dropped_names(&old, "- `a.rs` is big."), ["b.rs", "grep -n"]);
    }
}
