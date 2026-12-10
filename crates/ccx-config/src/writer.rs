//! The safe JSON writer: parse with key order kept, change only the subtree asked for, keep unknown keys, back the file up,
//! write atomically, and refuse when the file no longer parses.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The file exists but is not valid JSON, or its top level is not an object. It is never rewritten.
    Unparseable(String),
    /// The edit itself was refused (bad rule syntax and so on).
    Rejected(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Unparseable(m) => write!(f, "the file does not parse ({m}); it was left alone"),
            Error::Rejected(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// Read a settings file. `Ok(None)` = does not exist (an empty file counts as an empty object).
pub fn read(path: &Path) -> Result<Option<Map<String, Value>>, Error> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if text.trim().is_empty() {
        return Ok(Some(Map::new()));
    }
    match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
        Ok(Value::Object(m)) => Ok(Some(m)),
        Ok(_) => Err(Error::Unparseable("top level is not an object".into())),
        Err(e) => Err(Error::Unparseable(e.to_string())),
    }
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// Apply `edit` to the file's top-level object and write the result. Returns whether the file changed (an edit that
/// leaves the value as it was writes nothing and makes no backup). `backups` = folder for the timestamped copy.
pub fn edit<T>(path: &Path, backups: Option<&Path>, edit: impl FnOnce(&mut Map<String, Value>) -> Result<T, Error>) -> Result<(T, bool), Error> {
    let existing = read(path)?;
    let mut map = existing.clone().unwrap_or_default();
    let out = edit(&mut map)?;
    if existing.as_ref() == Some(&map) || (existing.is_none() && map.is_empty()) {
        return Ok((out, false));
    }
    if existing.is_some() {
        if let Some(dir) = backups {
            backup(path, dir)?;
        }
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| Error::Rejected(e.to_string()))?;
    text.push('\n');
    atomic_write(path, text.as_bytes())?;
    Ok((out, true))
}

/// Copy `path` to `<dir>/<parent>-<file>.<unix ms>.bak` (the parent's name keeps `.claude/settings.json` of two
/// projects apart).
pub fn backup(path: &Path, dir: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let parent = path.parent().and_then(|p| p.parent()).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // An earlier copy from the same millisecond is never overwritten.
    let ms = now_ms();
    let to = (0..).map(|n| dir.join(if n == 0 { format!("{parent}-{file}.{ms}.bak") } else { format!("{parent}-{file}.{ms}-{n}.bak") })).find(|p| !p.exists());
    let to = to.expect("an unused name");
    std::fs::copy(path, &to)?;
    Ok(to)
}

/// Replace `path` with `bytes` so a reader sees the old file or the new one, never a part.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    // One temporary file per write: writers at the same time (threads, hooks, a second window) must not share it.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}-{}.ccx-tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, bytes)
        .and_then(|()| {
            // Windows refuses to replace a file another handle has open; such handles are brief.
            let mut tries = 0;
            loop {
                match std::fs::rename(&tmp, path) {
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied && tries < 20 => {
                        tries += 1;
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    done => return done,
                }
            }
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_unknown_keys_and_order_and_backs_up() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("p").join(".claude").join("settings.json");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, r#"{"zeta":1,"model":"x","permissions":{"allow":["Read"],"defaultMode":"plan"},"alpha":{"k":[1,2]}}"#).unwrap();
        let bk = d.path().join("bk");
        let (_, changed) = edit(&p, Some(&bk), |m| {
            m["permissions"]["allow"].as_array_mut().unwrap().push(json!("Bash(git status)"));
            Ok(())
        })
        .unwrap();
        assert!(changed);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["permissions"]["defaultMode"], "plan");
        assert_eq!(v["permissions"]["allow"], json!(["Read", "Bash(git status)"]));
        assert_eq!(v["alpha"], json!({"k":[1,2]}));
        let keys: Vec<_> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["zeta", "model", "permissions", "alpha"]);
        assert_eq!(std::fs::read_dir(&bk).unwrap().count(), 1);
    }

    #[test]
    fn unchanged_edit_writes_and_backs_up_nothing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, "{\"a\":1}").unwrap();
        let bk = d.path().join("bk");
        let (_, changed) = edit(&p, Some(&bk), |_| Ok(())).unwrap();
        assert!(!changed);
        assert!(!bk.exists());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn refuses_to_touch_an_unparseable_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, "{ // comment\n}").unwrap();
        let r = edit(&p, None, |m| {
            m.insert("x".into(), json!(1));
            Ok(())
        });
        assert!(matches!(r, Err(Error::Unparseable(_))));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ // comment\n}");
    }

    #[test]
    fn creates_a_missing_file_without_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".claude").join("settings.local.json");
        let (_, changed) = edit(&p, Some(&d.path().join("bk")), |m| {
            m.insert("a".into(), json!(1));
            Ok(())
        })
        .unwrap();
        assert!(changed && p.exists() && !d.path().join("bk").exists());
    }

    #[test]
    fn rejected_edit_leaves_the_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.json");
        std::fs::write(&p, "{\"a\":1}").unwrap();
        let r: Result<((), bool), _> = edit(&p, None, |_| Err(Error::Rejected("no".into())));
        assert!(r.is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":1}");
    }
}
