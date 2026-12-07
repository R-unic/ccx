//! Unsent composer text and queued messages, kept across session switches and restarts in
//! `%APPDATA%\ccx\drafts.json` (separate from `state.json`, which stays small).
//!
//! Keys: a CLI session id, or `new:<canonical folder>` for text typed before a session exists in that folder (the app
//! appends `#n` when several such sessions are open in one folder).
//! Pasted images are never written here (they stay in memory only); file attachments are kept as paths.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub text: String,
    /// Cursor as a byte offset into `text`.
    pub cursor: usize,
    /// Attached files (absolute paths).
    pub files: Vec<PathBuf>,
    /// Messages waiting to be sent after the current turn, in order.
    pub queued: Vec<QueuedDraft>,
    /// Pasted images that were attached when this was saved and could not be kept.
    pub lost_images: usize,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QueuedDraft {
    pub text: String,
    pub files: Vec<PathBuf>,
    pub lost_images: usize,
}

impl Draft {
    /// Nothing worth keeping.
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.queued.is_empty()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drafts {
    pub version: u32,
    pub drafts: BTreeMap<String, Draft>,
}

/// Key for text typed in `folder` before a session exists there.
pub fn new_session_key(folder: &Path) -> String {
    format!("new:{}", crate::canonical(folder).display())
}

impl Drafts {
    /// `%APPDATA%\ccx\drafts.json`.
    pub fn default_path() -> Option<PathBuf> {
        Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("drafts.json"))
    }

    /// A missing file is empty. A corrupt one is moved aside to `drafts.json.bad` (so it can be recovered by hand)
    /// and loading starts empty: a draft file must never stop the app.
    pub fn load(path: &Path) -> Drafts {
        match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|_| {
                let _ = std::fs::rename(path, path.with_extension("json.bad"));
                Drafts::default()
            }),
            Err(_) => Drafts::default(),
        }
    }

    /// Atomic write (temp file + rename).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let mut d = self.clone();
        d.version = 1;
        std::fs::write(&tmp, serde_json::to_vec_pretty(&d).map_err(io::Error::other)?)?;
        std::fs::rename(&tmp, path)
    }

    pub fn get(&self, key: &str) -> Option<&Draft> {
        self.drafts.get(key)
    }

    /// Store `draft` under `key`; an empty draft removes the entry. Returns whether anything changed.
    pub fn put(&mut self, key: &str, draft: Draft) -> bool {
        if draft.is_empty() {
            return self.drafts.remove(key).is_some();
        }
        if self.drafts.get(key) == Some(&draft) {
            return false;
        }
        self.drafts.insert(key.to_owned(), draft);
        true
    }

    pub fn take(&mut self, key: &str) -> Option<Draft> {
        self.drafts.remove(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_empty_removal() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("drafts.json");
        let mut d = Drafts::default();
        let draft = Draft { text: "half a thought".into(), cursor: 4, files: vec!["C:\\x y\\a.rs".into()], queued: vec![QueuedDraft { text: "then this".into(), ..Default::default() }], lost_images: 0 };
        assert!(d.put("abc", draft.clone()));
        assert!(!d.put("abc", draft.clone()), "same draft is no change");
        d.save(&p).unwrap();
        let back = Drafts::load(&p);
        assert_eq!(back.get("abc"), Some(&draft));
        assert!(d.put("abc", Draft { text: "   ".into(), ..Default::default() }), "an empty draft removes the entry");
        assert!(d.get("abc").is_none());
    }

    #[test]
    fn corrupt_file_starts_empty_and_is_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("drafts.json");
        std::fs::write(&p, b"{ not json").unwrap();
        assert_eq!(Drafts::load(&p), Drafts::default());
        assert!(p.with_extension("json.bad").exists());
        assert_eq!(Drafts::load(&dir.path().join("missing.json")), Drafts::default());
    }

    #[test]
    fn new_session_key_is_canonical() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(new_session_key(dir.path()), new_session_key(&dir.path().join(".")));
    }
}
