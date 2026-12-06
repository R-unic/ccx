//! Where Claude Code's settings files live.

use std::path::{Path, PathBuf};

/// Narrowest last: a rule in `Local` is the narrowest, `User` the broadest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    User,
    Project,
    Local,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::User, Scope::Project, Scope::Local];

    pub fn name(self) -> &'static str {
        match self {
            Scope::User => "user",
            Scope::Project => "project",
            Scope::Local => "local",
        }
    }

    /// The settings file of this scope. `home` is the folder holding `.claude`, `folder` the project root.
    pub fn settings_path(self, home: &Path, folder: &Path) -> PathBuf {
        match self {
            Scope::User => home.join(".claude").join("settings.json"),
            Scope::Project => folder.join(".claude").join("settings.json"),
            Scope::Local => folder.join(".claude").join("settings.local.json"),
        }
    }
}

/// `%USERPROFILE%` (or `$HOME`).
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// Where backups of edited settings files go: `%APPDATA%\ccx\backups`.
pub fn backup_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("backups"))
}
