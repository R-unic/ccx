//! Undo history and saved themes for `theme.json` (X0). Every change to the file, whoever makes it (Claude, the
//! Appearance page, a text editor), first snapshots the previous contents to `%APPDATA%\ccx\theme-history\` (newest 50
//! kept), so "Claude changed your theme" is always one click from undone. Saved themes are plain copies of the file in
//! `%APPDATA%\ccx\themes\<name>.json`. An empty snapshot means "there was no theme file".

use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const KEEP: usize = 50;

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Store { dir: dir.into() }
    }

    fn history(&self) -> PathBuf {
        self.dir.join("theme-history")
    }

    fn themes(&self) -> PathBuf {
        self.dir.join("themes")
    }

    /// Snapshot `prev` (the file's contents before a change; `""` = no file). Prunes to [`KEEP`].
    pub fn snapshot(&self, prev: &str) {
        let h = self.history();
        if std::fs::create_dir_all(&h).is_err() {
            return;
        }
        let n = self.snapshots().last().and_then(|p| seq(p)).map_or(1, |n| n + 1);
        let _ = std::fs::write(h.join(format!("{n:08}.json")), prev);
        let all = self.snapshots();
        for old in all.iter().take(all.len().saturating_sub(KEEP)) {
            let _ = std::fs::remove_file(old);
        }
    }

    fn snapshots(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(self.history()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| seq(p).is_some()).collect();
        v.sort();
        v
    }

    pub fn can_undo(&self) -> bool {
        !self.snapshots().is_empty()
    }

    /// Pop the newest snapshot and return its contents (`""` = "remove the theme file").
    pub fn pop(&self) -> Option<String> {
        let p = self.snapshots().pop()?;
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        std::fs::remove_file(&p).ok()?;
        Some(text)
    }

    /// Names are file stems: letters, digits, space, `-` and `_` only, so a name can never leave the folder.
    pub fn clean_name(name: &str) -> Option<String> {
        let n: String = name.trim().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).collect();
        let n = n.trim().to_owned();
        (!n.is_empty() && n.len() <= 40).then_some(n)
    }

    pub fn save_theme(&self, name: &str, text: &str) -> Result<String, String> {
        let n = Self::clean_name(name).ok_or("theme names use letters, digits, spaces, - and _ (up to 40)")?;
        std::fs::create_dir_all(self.themes()).map_err(|e| e.to_string())?;
        std::fs::write(self.themes().join(format!("{n}.json")), text).map_err(|e| e.to_string())?;
        Ok(n)
    }

    pub fn list(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.themes()).into_iter().flatten().flatten().filter_map(|e| {
            let p = e.path();
            (p.extension()? == "json").then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned())).flatten()
        }).collect();
        v.sort_by_key(|s| s.to_lowercase());
        v
    }

    pub fn load(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.themes().join(format!("{}.json", Self::clean_name(name)?))).ok()
    }

    pub fn delete(&self, name: &str) {
        if let Some(n) = Self::clean_name(name) {
            let _ = std::fs::remove_file(self.themes().join(format!("{n}.json")));
        }
    }
}

fn seq(p: &Path) -> Option<u64> {
    p.file_stem()?.to_str()?.parse().ok()
}

// ---- the app's store, and the "what did the file hold last" tracker ---------------------------------------------------

fn store() -> Option<Store> {
    crate::theme_file::path().and_then(|p| p.parent().map(Store::new))
}

/// `None` = not read yet; `Some(text)` = the file's last known contents (`""` = absent).
static LAST: Mutex<Option<String>> = Mutex::new(None);

fn read_file() -> String {
    crate::theme_file::path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
}

/// Call after every read of `theme.json` (startup, the watcher, our own writes). If the contents changed since last
/// time, the old contents are snapshotted. Returns true when it changed.
pub fn note_change() -> bool {
    let now = read_file();
    let Ok(mut last) = LAST.lock() else { return false };
    match last.replace(now.clone()) {
        Some(prev) if prev != now => {
            if let Some(s) = store() {
                s.snapshot(&prev);
            }
            true
        }
        _ => false,
    }
}

pub fn can_undo() -> bool {
    store().is_some_and(|s| s.can_undo())
}

/// Restore the previous theme file. The caller reloads the theme afterwards.
pub fn undo() -> Result<(), String> {
    let s = store().ok_or("no data folder")?;
    let text = s.pop().ok_or("nothing to undo")?;
    let p = crate::theme_file::path().ok_or("no data folder")?;
    if text.is_empty() {
        let _ = std::fs::remove_file(&p);
    } else {
        std::fs::write(&p, &text).map_err(|e| e.to_string())?;
    }
    if let Ok(mut l) = LAST.lock() {
        *l = Some(text);
    }
    Ok(())
}

pub fn list() -> Vec<String> {
    store().map(|s| s.list()).unwrap_or_default()
}

/// Save the current `theme.json` under `name`.
pub fn save_current(name: &str) -> Result<String, String> {
    let text = read_file();
    if text.trim().is_empty() {
        return Err("there is no custom theme to save yet".into());
    }
    store().ok_or("no data folder")?.save_theme(name, &text)
}

/// Make a saved theme the current one (the previous file is snapshotted, so this is undoable).
pub fn apply(name: &str) -> Result<(), String> {
    let text = store().and_then(|s| s.load(name)).ok_or("that theme is gone")?;
    // Reject a saved file that no longer parses before it replaces a working theme.
    crate::theme_file::resolve_text(&text)?;
    let p = crate::theme_file::path().ok_or("no data folder")?;
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::write(&p, text).map_err(|e| e.to_string())?;
    note_change();
    Ok(())
}

/// Import theme JSON (a file's contents or clipboard text) into the bank under `name`, or the next free "Imported N" when
/// `name` is empty or unusable. Rejects text that is not a valid theme; the current theme is not touched.
pub fn import_text(name: &str, text: &str) -> Result<String, String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    crate::theme_file::resolve_text(text)?;
    let s = store().ok_or("no data folder")?;
    let name = match Store::clean_name(name) {
        Some(n) => n,
        None => {
            let taken = s.list();
            (1..).map(|n| format!("Imported {n}")).find(|n| !taken.contains(n)).unwrap_or_default()
        }
    };
    s.save_theme(&name, text)
}

/// Import a theme `.json` file into the bank, named after the file.
pub fn import_file(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    import_text(&path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), &text)
}

/// The text of a saved theme, for copying out.
pub fn export(name: &str) -> Option<String> {
    store().and_then(|s| s.load(name))
}

/// The saved theme whose contents equal the current `theme.json`, if any.
pub fn active() -> Option<String> {
    let now = read_file();
    let now = now.trim();
    if now.is_empty() {
        return None;
    }
    let s = store()?;
    s.list().into_iter().find(|n| s.load(n).is_some_and(|t| t.trim() == now))
}

pub fn delete(name: &str) {
    if let Some(s) = store() {
        s.delete(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_pop_newest_first_and_prune() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::new(d.path());
        assert!(!s.can_undo() && s.pop().is_none());
        for i in 0..(KEEP + 5) {
            s.snapshot(&format!("v{i}"));
        }
        assert_eq!(s.snapshots().len(), KEEP);
        assert_eq!(s.pop().as_deref(), Some(&*format!("v{}", KEEP + 4)));
        assert_eq!(s.pop().as_deref(), Some(&*format!("v{}", KEEP + 3)));
        // The empty snapshot ("no file") round-trips.
        s.snapshot("");
        assert_eq!(s.pop().as_deref(), Some(""));
    }

    #[test]
    fn import_rejects_text_that_is_not_a_theme() {
        assert!(import_text("x", "not json").is_err());
        assert!(import_text("x", "[1,2]").is_err());
    }

    #[test]
    fn saved_themes_cannot_escape_their_folder() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::new(d.path());
        assert!(s.save_theme("../evil", "{}").is_ok_and(|n| n == "evil"));
        assert!(s.save_theme("..", "{}").is_err() && s.save_theme("  ", "{}").is_err());
        s.save_theme("Pink Night", r##"{"accent":"#ec6fa8"}"##).unwrap();
        assert_eq!(s.list(), vec!["evil".to_string(), "Pink Night".to_string()]);
        assert!(s.load("Pink Night").unwrap().contains("ec6fa8"));
        s.delete("evil");
        assert_eq!(s.list().len(), 1);
        assert!(!d.path().join("evil.json").exists());
    }
}
