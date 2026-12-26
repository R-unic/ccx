//! What a changed file looks like against `HEAD`, as unified diffs for the Git card to show.

use crate::{root_of, run, run_on, Change, Entry};
use std::path::Path;

/// Files of an untracked folder that are diffed; the rest are only counted.
const MAX_FOLDER_FILES: usize = 20;
/// A new file past this size is not read at all.
const MAX_NEW_FILE: u64 = 512 * 1024;
/// The same output whatever the user's config says about colour, external tools and submodules.
const DIFF: [&str; 6] = ["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--submodule=short", "-U3"];

/// The diff of one file.
#[derive(Debug, Clone)]
pub struct FilePatch {
    /// Relative to the repository root.
    pub path: String,
    /// `None` when the file is too large to read.
    pub patch: Option<String>,
}

/// The diffs behind one `status` entry: one file, or the files of an untracked folder.
#[derive(Debug, Clone, Default)]
pub struct Patches {
    pub files: Vec<FilePatch>,
    /// Files of the folder left out.
    pub more: usize,
}

/// What `entry` changes compared with `HEAD`, staged and unstaged together, which is what a commit of it takes. A file
/// git does not know yet (or any file before the first commit) is shown as all new.
pub fn patches(dir: &Path, entry: &Entry) -> Result<Patches, String> {
    let root = root_of(dir);
    let born = run(&root, &["rev-parse", "-q", "--verify", "HEAD"])?.ok;
    if born && !entry.is_untracked() {
        let mut args = DIFF.to_vec();
        args.extend(["-M", "HEAD"]);
        let mut paths = vec![entry.path.clone()];
        // A rename is read against the file it came from.
        paths.extend(entry.orig_path.clone().filter(|_| entry.staged == Change::Renamed || entry.unstaged == Change::Renamed));
        let o = run_on(&root, &args, &paths)?;
        if !o.ok {
            return Err(crate::first_line(&o.stderr, "git diff failed"));
        }
        return Ok(Patches { files: vec![FilePatch { path: entry.path.clone(), patch: Some(o.stdout) }], more: 0 });
    }
    let mut paths = vec![entry.path.clone()];
    if entry.path.ends_with('/') {
        let o = run(&root, &["--literal-pathspecs", "ls-files", "-z", "--others", "--exclude-standard", "--", &entry.path])?;
        paths = o.stdout.split('\0').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    }
    let more = paths.len().saturating_sub(MAX_FOLDER_FILES);
    let files = paths.into_iter().take(MAX_FOLDER_FILES).map(|path| new_file(&root, path)).collect::<Result<_, _>>()?;
    Ok(Patches { files, more })
}

/// `path` compared with nothing.
fn new_file(root: &Path, path: String) -> Result<FilePatch, String> {
    // A repository inside this one is listed as a folder: there is no file to show.
    if path.ends_with('/') {
        return Ok(FilePatch { path, patch: Some(String::new()) });
    }
    if std::fs::metadata(root.join(&path)).is_ok_and(|m| m.len() > MAX_NEW_FILE) {
        return Ok(FilePatch { path, patch: None });
    }
    let mut args = DIFF.to_vec();
    args.extend(["--no-index", "--", "/dev/null", &path]);
    let o = run(root, &args)?;
    // Exit code 1 means "they differ" here, so failure is an error message with no diff.
    if !o.ok && o.stdout.is_empty() && !o.stderr.trim().is_empty() {
        return Err(crate::first_line(&o.stderr, "git diff failed"));
    }
    Ok(FilePatch { path, patch: Some(o.stdout) })
}
