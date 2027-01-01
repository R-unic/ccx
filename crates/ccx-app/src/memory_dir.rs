//! Where Claude's memory really is for a session pinned to an account. `cswap run --share-history` links the profile's
//! `projects` folder into `~/.claude`, and the CLI's safety check takes a write through that link for a write elsewhere:
//! it asks, in every permission mode, and no allow rule or classifier may answer. The session then stands still until
//! someone clicks. So ccx names the folder the link leads to (`autoMemoryDirectory`), which the CLI writes to unasked,
//! as in an unpinned session. Findings: `docs/findings/memory-prompt-2026-12-29.md`.
//!
//! The CLI names the folder after the main checkout. A wrong name would hide the memory Claude has, so anything unsure
//! means nothing is set and the CLI behaves as before.

use std::path::{Path, PathBuf};

/// Past this the CLI cuts the name and adds a hash.
const LONGEST_NAME: usize = 200;

/// The memory folder of a pinned session started in `cwd`, under `claude_home` (`~/.claude`). `None` when the user has
/// set the folder themselves, a settings file cannot be read, or the CLI has not yet used a project folder of the name
/// worked out here.
pub fn shared(claude_home: &Path, cwd: &Path) -> Option<PathBuf> {
    let settings = crate::lean::settings_dirs(claude_home, cwd).into_iter().flat_map(|d| [d.join("settings.json"), d.join("settings.local.json")]);
    for file in settings {
        match std::fs::read_to_string(&file) {
            Ok(t) => {
                let v: serde_json::Value = serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()?;
                if v.get("autoMemoryDirectory").is_some() {
                    return None;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    let name = folder_name(&root_of(cwd)?)?;
    let project = claude_home.join("projects").join(name);
    project.is_dir().then(|| project.join("memory"))
}

/// The CLI's directory name for a folder: each UTF-16 unit that is not an ASCII letter or digit becomes `-`.
fn folder_name(root: &Path) -> Option<String> {
    let name: String = root.to_str()?.encode_utf16().map(|u| char::from_u32(u32::from(u)).filter(char::is_ascii_alphanumeric).unwrap_or('-')).collect();
    (name.len() <= LONGEST_NAME).then_some(name)
}

/// The folder whose name the memory goes under: the main checkout for a repository, its subfolders and its worktrees, a
/// submodule's own folder, and `cwd` itself outside git. `None` for any other layout of `.git`.
pub(crate) fn root_of(cwd: &Path) -> Option<PathBuf> {
    let Some(at) = cwd.ancestors().find(|a| a.join(".git").exists()) else { return Some(cwd.to_path_buf()) };
    let dot_git = at.join(".git");
    if dot_git.is_dir() {
        return Some(at.to_path_buf());
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    let holder = gitdir.parent()?;
    if named(holder, "worktrees") {
        // A linked worktree: `<main>/.git/worktrees/<name>`. git writes the whole path, with forward slashes.
        let main_git = holder.parent().filter(|g| named(g, ".git") && g.is_absolute())?;
        return Some(main_git.parent()?.components().collect());
    }
    gitdir.components().any(|c| c.as_os_str() == "modules").then(|| at.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// A `~/.claude` in which the CLI has used a project folder for `root`.
    fn home_knowing(d: &Path, root: &Path) -> (PathBuf, PathBuf) {
        let home = d.join("home");
        let project = home.join("projects").join(folder_name(root).unwrap());
        std::fs::create_dir_all(&project).unwrap();
        (home, project.join("memory"))
    }

    // The names the real CLI gave these layouts (`tools/spike_memory_prompt.py <dir> layouts`, CLI 2.1.358).
    #[test]
    fn names_folders_as_the_cli_does() {
        assert_eq!(folder_name(Path::new("D:\\x\\My_repo.v2 (é)")).unwrap(), "D--x-My-repo-v2----");
        assert_eq!(folder_name(Path::new("C:/a b/c")).unwrap(), "C--a-b-c");
        // Two UTF-16 units, two dashes.
        assert_eq!(folder_name(Path::new("C:\\\u{1f600}")).unwrap(), "C----");
        assert_eq!(folder_name(&PathBuf::from("C:\\").join("n".repeat(300))), None);
    }

    #[test]
    fn a_repository_its_subfolders_and_worktrees_share_the_main_checkouts_memory() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(repo.join(".git").join("worktrees").join("w1")).unwrap();
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        let (home, memory) = home_knowing(d.path(), &repo);
        let gitdir = format!("gitdir: {}\n", repo.join(".git").join("worktrees").join("w1").to_string_lossy().replace('\\', "/"));
        let inside = repo.join(".claude").join("worktrees").join("w1");
        let beside = d.path().join("beside");
        for wt in [&inside, &beside] {
            write(&wt.join(".git"), &gitdir);
        }
        for cwd in [repo.clone(), repo.join("sub"), inside, beside] {
            assert_eq!(shared(&home, &cwd), Some(memory.clone()), "{}", cwd.display());
        }
    }

    #[test]
    fn a_submodule_and_a_plain_folder_have_their_own() {
        let d = tempfile::tempdir().unwrap();
        let module = d.path().join("repo").join("vendored");
        write(&module.join(".git"), "gitdir: ../.git/modules/vendored\n");
        let plain = d.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        for root in [module, plain] {
            let (home, memory) = home_knowing(d.path(), &root);
            assert_eq!(shared(&home, &root), Some(memory), "{}", root.display());
        }
    }

    #[test]
    fn sets_nothing_when_unsure() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        // The CLI has no project folder of this name yet.
        assert_eq!(shared(&d.path().join("home"), &repo), None);
        // A `.git` file of a layout the CLI was not asked about.
        let odd = d.path().join("odd");
        write(&odd.join(".git"), "gitdir: D:/elsewhere/repo.git/worktrees/odd\n");
        assert_eq!(root_of(&odd), None);
        let (home, _) = home_knowing(d.path(), &repo);
        assert!(shared(&home, &repo).is_some());
        // The user's own folder, and a settings file that does not parse.
        for text in [r#"{"autoMemoryDirectory":"D:/mine"}"#, "{ not json"] {
            write(&home.join("settings.json"), text);
            assert_eq!(shared(&home, &repo), None, "{text}");
        }
    }
}
