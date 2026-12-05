use crate::{canonical, Environment};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum StateError {
    Io(io::Error),
    Parse(serde_json::Error),
}

impl From<io::Error> for StateError {
    fn from(e: io::Error) -> Self {
        StateError::Io(e)
    }
}

/// ccx's own state, in `%APPDATA%\ccx\state.json`: pinned environments, the last environment, and session names.
/// Holds no credentials and nothing from the CLI's files except session ids.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub version: u32,
    pub pinned: Vec<PathBuf>,
    pub last_env: Option<PathBuf>,
    /// Session id -> display name set in ccx. The CLI's own history is never edited, so renames live here.
    pub names: BTreeMap<String, String>,
    /// Session ids hidden from the sidebar's recent list (still found by search, and shown under "Archived").
    pub archived: BTreeSet<String>,
    /// Environment folder (canonical) -> extra variables for every `claude` process started there. They go on top of
    /// the global `env` in settings.json.
    pub env_vars: BTreeMap<PathBuf, BTreeMap<String, String>>,
}

impl State {
    /// `%APPDATA%\ccx\state.json`.
    pub fn default_path() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("state.json"))
    }

    /// A missing file is an empty state; a corrupt one is an error (the caller keeps the file and starts empty).
    pub fn load(path: &Path) -> Result<State, StateError> {
        match std::fs::read(path) {
            Ok(b) => Ok(serde_json::from_slice(&b).map_err(StateError::Parse)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Write atomically (temp file + rename) so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<(), StateError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let mut s = self.clone();
        s.version = 1;
        std::fs::write(&tmp, serde_json::to_vec_pretty(&s).map_err(StateError::Parse)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_pinned(&self, env: &Environment) -> bool {
        self.pinned.contains(&env.id)
    }

    pub fn toggle_pin(&mut self, env: &Environment) {
        match self.pinned.iter().position(|p| p == &env.id) {
            Some(i) => {
                self.pinned.remove(i);
            }
            None => self.pinned.push(canonical(&env.id)),
        }
    }

    /// Empty or whitespace-only names remove the entry.
    pub fn rename(&mut self, session_id: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.names.remove(session_id);
        } else {
            self.names.insert(session_id.to_owned(), name.to_owned());
        }
    }

    pub fn is_archived(&self, session_id: &str) -> bool {
        self.archived.contains(session_id)
    }

    pub fn set_archived(&mut self, session_id: &str, on: bool) {
        if on {
            self.archived.insert(session_id.to_owned());
        } else {
            self.archived.remove(session_id);
        }
    }

    /// Drop everything ccx keeps about a session (after its history file was deleted).
    pub fn forget(&mut self, session_id: &str) {
        self.names.remove(session_id);
        self.archived.remove(session_id);
    }

    /// The folder's own variables, sorted by name (empty when it has none).
    pub fn env_vars(&self, env: &Environment) -> Vec<(String, String)> {
        self.env_vars.get(&env.id).map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default()
    }

    /// Replace the folder's variables; an empty list removes the entry.
    pub fn set_env_vars(&mut self, env: &Environment, vars: impl IntoIterator<Item = (String, String)>) {
        let m: BTreeMap<String, String> = vars.into_iter().collect();
        if m.is_empty() {
            self.env_vars.remove(&env.id);
        } else {
            self.env_vars.insert(canonical(&env.id), m);
        }
    }

    /// Our name wins over the CLI's.
    pub fn display_title<'a>(&'a self, session_id: &str, cli_title: &'a str) -> &'a str {
        self.names.get(session_id).map(String::as_str).unwrap_or(cli_title)
    }
}
