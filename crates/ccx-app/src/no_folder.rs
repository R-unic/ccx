//! "No folder" sessions: chat with Claude without a project, in an empty folder ccx owns (`%APPDATA%\ccx\chat`).
//!
//! The CLI needs a working directory, so these sessions all run there; its history keeps them together like any other
//! folder's, and everywhere ccx would show the path it shows [`LABEL`] instead.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The name shown in place of the folder's.
pub const LABEL: &str = "No folder";

/// Appended to the system prompt, so no turn is spent looking around an empty folder.
pub const PROMPT: &str = "# No project folder
The user chose to chat without a project. The working directory is an empty scratch folder that ccx owns: do not explore it or look for a codebase. Just answer; use tools only when the request needs them, and ask for a path when it is about the user's own files.
";

/// The folder itself, canonical, and created on first use. Tests use one under the temp folder.
pub fn dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let base = if cfg!(test) { std::env::temp_dir().join("ccx-test") } else { PathBuf::from(std::env::var_os("APPDATA")?).join("ccx") };
        let dir = base.join("chat");
        std::fs::create_dir_all(&dir).ok()?;
        Some(ccx_history::canonical(&dir))
    })
    .as_deref()
}

/// Whether `p` (canonical, as every session's folder is) is the no-folder one.
pub fn is(p: &Path) -> bool {
    dir() == Some(p)
}

/// The folder's short name as the UI shows it. A session's separate copy (`<repo>/.claude/worktrees/<name>`, or a
/// folder inside it) is named `<repo>/<name>`, so it reads as part of its repo instead of as a stray generated name.
pub fn label(p: &Path) -> String {
    if is(p) {
        return LABEL.to_owned();
    }
    if let Some(l) = worktree_label(p) {
        return l;
    }
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

/// `<repo>/<name>` for a path in `<repo>/.claude/worktrees/<name>`. Reads only the path (this runs on every render).
fn worktree_label(p: &Path) -> Option<String> {
    let parts: Vec<_> = p.components().map(|c| c.as_os_str().to_string_lossy()).collect();
    let i = copy_index(&parts)?;
    Some(format!("{}/{}", parts[i], parts[i + 3]))
}

/// Index of the repo's name in the parts of a path `<repo>/.claude/worktrees/<name>[/...]`.
fn copy_index(parts: &[std::borrow::Cow<str>]) -> Option<usize> {
    parts.windows(4).position(|w| w[1] == ".claude" && w[2] == "worktrees" && !w[0].is_empty() && !w[3].is_empty())
}

/// The repo folder of a session's separate copy (`<repo>/.claude/worktrees/<name>`, or a folder inside it).
pub fn copy_of(p: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = p.components().collect();
    let names: Vec<_> = parts.iter().map(|c| c.as_os_str().to_string_lossy()).collect();
    let i = copy_index(&names)?;
    Some(parts[..=i].iter().collect())
}

/// Moves each separate copy right after its repo, when the repo is in the list too; everything else keeps its order.
/// A copy whose repo is not listed stays where it was.
pub fn nest_copies(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let has_repo = |p: &PathBuf| copy_of(p).is_some_and(|r| folders.contains(&r));
    let (copies, rest): (Vec<_>, Vec<_>) = folders.iter().cloned().partition(has_repo);
    let mut out = Vec::with_capacity(folders.len());
    for p in rest {
        out.push(p.clone());
        out.extend(copies.iter().filter(|c| copy_of(c).as_ref() == Some(&p)).cloned());
    }
    // A copy of a copy has no repo among `rest`: keep it rather than lose it.
    let missing: Vec<_> = copies.into_iter().filter(|c| !out.contains(c)).collect();
    out.extend(missing);
    out
}

/// The second line under the name: the full path, or what "No folder" means.
pub fn detail(p: &Path) -> String {
    if is(p) {
        "Just chat, no project files".to_owned()
    } else {
        p.display().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_folder_is_labelled_no_folder() {
        let chat = dir().unwrap();
        assert!(is(chat));
        assert_eq!(label(chat), LABEL);
        assert_ne!(detail(chat), chat.display().to_string());
        let other = chat.parent().unwrap();
        assert!(!is(other));
        assert_eq!(label(other), "ccx-test");
        assert_eq!(detail(other), other.display().to_string());
    }

    #[test]
    fn a_separate_copy_is_named_after_its_repo() {
        let wt = Path::new("C:\\dev\\ccx\\.claude\\worktrees\\amber-heron");
        assert_eq!(label(wt), "ccx/amber-heron");
        assert_eq!(label(&wt.join("crates").join("x")), "ccx/amber-heron");
        // The repo's own folder and a lookalike without the worktrees folder keep their plain names.
        assert_eq!(label(Path::new("C:\\dev\\ccx")), "ccx");
        assert_eq!(label(Path::new("C:\\dev\\ccx\\.claude\\worktrees")), "worktrees");
        assert_eq!(label(Path::new("C:\\dev\\ccx\\.claude")), ".claude");
    }

    #[test]
    fn a_copy_is_listed_right_after_its_repo() {
        let p = |s: &str| PathBuf::from(s);
        let (a, b, c) = (p("C:\\dev\\a"), p("C:\\dev\\b"), p("C:\\dev\\a\\.claude\\worktrees\\x"));
        assert_eq!(copy_of(&c), Some(a.clone()));
        assert_eq!(copy_of(&c.join("src")), Some(a.clone()));
        assert_eq!(copy_of(&a), None);
        assert_eq!(nest_copies(vec![a.clone(), b.clone(), c.clone()]), vec![a.clone(), c.clone(), b.clone()]);
        assert_eq!(nest_copies(vec![c.clone(), b.clone(), a.clone()]), vec![b.clone(), a.clone(), c.clone()]);
        // No repo in the list: the copy stays put.
        assert_eq!(nest_copies(vec![c.clone(), b.clone()]), vec![c, b]);
    }
}
