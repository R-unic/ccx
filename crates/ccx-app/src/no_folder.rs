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

/// The folder's short name as the UI shows it.
pub fn label(p: &Path) -> String {
    if is(p) {
        return LABEL.to_owned();
    }
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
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
}
