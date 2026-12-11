//! File content before and after each edit, kept for `ccx commit-mine` (docs/design/sessions.md#commit-only-my-changes).
//! The edit hooks of the conflict guard call it: PreToolUse copies the file aside, PostToolUse stores both versions in
//! `guard\blobs\`, named by content hash, and the ledger line names them. No git call is made.
//!
//! The version "after" is worked out from the tool's own input where possible, not read back from disk, so another
//! session's write between the two hooks (a permission prompt can sit there for minutes) is not taken as this one's.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::Value;

/// Files larger than this are not kept: their edits cannot be split, and the ledger folder is on the system drive.
const MAX_FILE: usize = 2 << 20;
/// The blob folder is trimmed to this, oldest first.
const KEEP_BYTES: u64 = 100 << 20;
const KEEP: Duration = Duration::from_secs(7 * 24 * 3600);
/// How often the folder is swept, and how old an unreferenced blob must be to go (its ledger line may not be written
/// yet).
const SWEEP_EVERY: Duration = Duration::from_secs(3600);

const BOM: &[u8] = b"\xef\xbb\xbf";

fn blobs(dir: &Path) -> PathBuf {
    dir.join("blobs")
}

fn pre_file(dir: &Path, payload: &Value, path: &Path) -> PathBuf {
    let id = match payload["tool_use_id"].as_str().filter(|s| !s.is_empty()) {
        Some(id) => id.to_owned(),
        None => format!("{} {}", payload["session_id"].as_str().unwrap_or(""), crate::guard::key(&path.to_string_lossy())),
    };
    dir.join("pre").join(crate::guard::fingerprint(&id))
}

/// A file's content, an empty one if it does not exist, `None` if it is too large or cannot be read.
fn content(path: &Path) -> Option<Vec<u8>> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() as usize > MAX_FILE => None,
        Ok(_) => std::fs::read(path).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Vec::new()),
        Err(_) => None,
    }
}

/// PreToolUse: copy the file aside as it is before the edit.
pub fn before_edit(dir: &Path, payload: &Value, path: &Path) {
    let to = pre_file(dir, payload, path);
    match content(path) {
        Some(c) => {
            let _ = std::fs::create_dir_all(dir.join("pre"));
            let _ = std::fs::write(to, c);
        }
        None => {
            let _ = std::fs::remove_file(to);
        }
    }
}

/// PostToolUse: store the edit's before and after, and return their names. `None` when either is unknown.
pub fn after_edit(dir: &Path, payload: &Value, path: &Path) -> Option<(String, String)> {
    let pre = pre_file(dir, payload, path);
    let copied = std::fs::read(&pre).ok();
    let _ = std::fs::remove_file(&pre);
    let disk = content(path)?;
    let response = &payload["tool_response"];
    // The CLI's own copy of the file as the edit found it is exact; ours may be older than that.
    let before = match response["originalFile"].as_str() {
        Some(s) => like(&disk, s),
        None if response["type"].as_str() == Some("create") => Vec::new(),
        None => copied?,
    };
    if before.len() > MAX_FILE {
        return None;
    }
    let after = after(payload, &before, disk);
    Some((put(dir, &before)?, put(dir, &after)?))
}

/// `text` (as the CLI holds files: LF, no BOM) in the line endings and BOM of `disk`.
fn like(disk: &[u8], text: &str) -> Vec<u8> {
    let crlf = disk.windows(2).any(|w| w == b"\r\n");
    let mut s = if crlf { text.replace("\r\n", "\n").replace('\n', "\r\n") } else { text.to_owned() }.into_bytes();
    if disk.starts_with(BOM) && !s.starts_with(BOM) {
        s.splice(0..0, BOM.iter().copied());
    }
    s
}

fn lf(b: &[u8]) -> Option<String> {
    Some(std::str::from_utf8(b.strip_prefix(BOM).unwrap_or(b)).ok()?.replace("\r\n", "\n"))
}

/// What the edit made of `before`: the file on disk when that agrees with the tool's input, else the input applied to
/// `before` (someone else wrote in between), else the file on disk (the input does not apply as written).
fn after(payload: &Value, before: &[u8], disk: Vec<u8>) -> Vec<u8> {
    let (Some(b), Some(d)) = (lf(before), lf(&disk)) else { return disk };
    let wanted = applied(payload["tool_name"].as_str().unwrap_or(""), &payload["tool_input"], &b);
    if wanted.contains(&d) {
        return disk;
    }
    match wanted.first() {
        Some(w) => like(if before.is_empty() { &disk } else { before }, w),
        None => disk,
    }
}

/// The likely results of the tool's input on `before` (LF), the most literal first. The CLI may drop the newline of a
/// deleted line and trailing spaces of new text, so those are candidates too.
fn applied(tool: &str, input: &Value, before: &str) -> Vec<String> {
    let text = |v: &Value| v.as_str().map(|s| s.replace("\r\n", "\n"));
    let replace = |b: &str, e: &Value, trim: bool| -> Option<String> {
        let (mut old, mut new) = (text(&e["old_string"])?, text(&e["new_string"])?);
        if trim {
            let kept = new.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n");
            new = kept;
        }
        if old.is_empty() {
            return b.is_empty().then_some(new);
        }
        if new.is_empty() && !old.ends_with('\n') && b.contains(&format!("{old}\n")) {
            old.push('\n');
        }
        if !b.contains(&old) {
            return None;
        }
        Some(if e["replace_all"].as_bool() == Some(true) { b.replace(&old, &new) } else { b.replacen(&old, &new, 1) })
    };
    let run = |trim: bool| -> Option<String> {
        match tool {
            "Write" => text(&input["content"]),
            "Edit" => replace(before, input, trim),
            "MultiEdit" => input["edits"].as_array()?.iter().try_fold(before.to_owned(), |b, e| replace(&b, e, trim)),
            _ => None,
        }
    };
    [run(false), run(true)].into_iter().flatten().collect()
}

/// FNV-1a, 128 bit.
fn hash(b: &[u8]) -> String {
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for x in b {
        h ^= *x as u128;
        h = h.wrapping_mul(0x0000000001000000000000000000013b);
    }
    format!("{h:032x}")
}

/// The blob name the file's content on disk has now, to compare with the "after" an edit stored. `None` if the file is
/// missing, too large or unreadable.
pub fn disk_name(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    content(path).map(|c| hash(&c))
}

/// Store `b`. An existing blob is written again so that it counts as new.
fn put(dir: &Path, b: &[u8]) -> Option<String> {
    let name = hash(b);
    let d = blobs(dir);
    std::fs::create_dir_all(&d).ok()?;
    let tmp = d.join(format!("{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, b).ok()?;
    if std::fs::rename(&tmp, d.join(&name)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        if !d.join(&name).exists() {
            return None;
        }
    }
    Some(name)
}

/// A stored version, `None` if it was swept.
pub fn path_of(dir: &Path, name: &str) -> Option<PathBuf> {
    let p = blobs(dir).join(name);
    p.is_file().then_some(p)
}

/// Is a sweep due? Marks one as done if so.
pub fn sweep_due(dir: &Path) -> bool {
    let mark = blobs(dir).join(".swept");
    let recent = std::fs::metadata(&mark).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e < SWEEP_EVERY));
    !recent && std::fs::write(mark, "").is_ok()
}

/// Delete blobs the ledger no longer names, week-old ones, abandoned copies, and the oldest past the size limit.
pub fn sweep(dir: &Path, referenced: &HashSet<&str>, now: SystemTime) {
    sweep_to(dir, referenced, now, KEEP_BYTES)
}

fn sweep_to(dir: &Path, referenced: &HashSet<&str>, now: SystemTime, limit: u64) {
    let list = |d: PathBuf| -> Vec<(PathBuf, Duration, u64)> {
        let Ok(rd) = std::fs::read_dir(d) else { return Vec::new() };
        rd.flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                let age = now.duration_since(m.modified().ok()?).unwrap_or_default();
                Some((e.path(), age, m.len()))
            })
            .collect()
    };
    for (p, age, _) in list(dir.join("pre")) {
        if age > SWEEP_EVERY * 24 {
            let _ = std::fs::remove_file(p);
        }
    }
    let mut kept = Vec::new();
    for (p, age, len) in list(blobs(dir)) {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == ".swept" {
            continue;
        }
        if age > KEEP || (age > SWEEP_EVERY && !referenced.contains(name)) {
            let _ = std::fs::remove_file(p);
        } else {
            kept.push((p, age, len));
        }
    }
    kept.sort_by_key(|k| k.1);
    let mut total = 0;
    for (p, _, len) in kept {
        total += len;
        if total > limit {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(dir: &Path, name: &str) -> String {
        std::fs::read_to_string(path_of(dir, name).unwrap()).unwrap()
    }

    fn payload(tool: &str, input: Value, response: Value) -> Value {
        json!({ "session_id": "A", "tool_use_id": "t1", "tool_name": tool, "tool_input": input, "tool_response": response })
    }

    #[test]
    fn keeps_what_this_edit_did_even_if_someone_else_wrote_in_between() {
        let (d, f) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = f.path().join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        let p = payload("Edit", json!({ "old_string": "two", "new_string": "TWO" }), Value::Null);
        before_edit(d.path(), &p, &file);
        // Another session adds a line while the permission prompt waits, then this edit lands.
        std::fs::write(&file, "theirs\none\nTWO\n").unwrap();
        let (b, a) = after_edit(d.path(), &p, &file).unwrap();
        assert_eq!((read(d.path(), &b).as_str(), read(d.path(), &a).as_str()), ("one\ntwo\n", "one\nTWO\n"));
        // The CLI's copy of the original wins over ours, in the file's line endings.
        std::fs::write(&file, "x\r\nTWO\r\n").unwrap();
        let p = payload("Edit", json!({ "old_string": "two", "new_string": "TWO" }), json!({ "originalFile": "x\ntwo\n" }));
        let (b, a) = after_edit(d.path(), &p, &file).unwrap();
        assert_eq!((read(d.path(), &b).as_str(), read(d.path(), &a).as_str()), ("x\r\ntwo\r\n", "x\r\nTWO\r\n"));
    }

    #[test]
    fn falls_back_to_the_disk_and_gives_up_without_a_before() {
        let (d, f) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = f.path().join("a.txt");
        // A new file: before is empty.
        let p = payload("Write", json!({ "content": "new\n" }), json!({ "type": "create", "originalFile": null }));
        before_edit(d.path(), &p, &file);
        std::fs::write(&file, "new\n").unwrap();
        let (b, a) = after_edit(d.path(), &p, &file).unwrap();
        assert_eq!((read(d.path(), &b).as_str(), read(d.path(), &a).as_str()), ("", "new\n"));
        // An input that does not apply (the CLI matched it some other way): the disk is the after.
        let p = payload("Edit", json!({ "old_string": "\"q\"", "new_string": "r" }), Value::Null);
        before_edit(d.path(), &p, &file);
        std::fs::write(&file, "r\n").unwrap();
        assert_eq!(read(d.path(), &after_edit(d.path(), &p, &file).unwrap().1), "r\n");
        // No copy and no original: nothing is claimed about the content.
        assert!(after_edit(d.path(), &p, &file).is_none());
        // Deleting a line takes its newline with it.
        assert_eq!(applied("Edit", &json!({ "old_string": "b", "new_string": "" }), "a\nb\nc\n")[0], "a\nc\n");
    }

    #[test]
    fn sweeps_old_unreferenced_and_oversize_blobs() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (put(d.path(), b"aaaa").unwrap(), put(d.path(), b"bbbb").unwrap());
        let later = SystemTime::now() + SWEEP_EVERY * 2;
        sweep_to(d.path(), &HashSet::from([a.as_str()]), SystemTime::now(), 100);
        assert!(path_of(d.path(), &b).is_some(), "too new to drop");
        sweep_to(d.path(), &HashSet::from([a.as_str()]), later, 100);
        assert!(path_of(d.path(), &a).is_some() && path_of(d.path(), &b).is_none());
        sweep_to(d.path(), &HashSet::from([a.as_str()]), later, 3);
        assert!(path_of(d.path(), &a).is_none());
        assert!(sweep_due(d.path()) && !sweep_due(d.path()));
    }
}
