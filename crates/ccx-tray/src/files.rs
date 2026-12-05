//! File helpers from the Windows shell: send to the Recycle Bin (undoable delete) and show a file in Explorer.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;

use windows_sys::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE, SHFILEOPSTRUCTW};

/// Move files or folders to the Recycle Bin without any shell dialog. Paths that do not exist are skipped.
pub fn recycle(paths: &[&Path]) -> io::Result<()> {
    // pFrom is a list of NUL-terminated paths ending with an extra NUL; paths must be absolute.
    let mut from: Vec<u16> = Vec::new();
    for p in paths.iter().filter(|p| p.exists()) {
        let abs = std::path::absolute(p)?;
        from.extend(abs.as_os_str().encode_wide());
        from.push(0);
    }
    if from.is_empty() {
        return Ok(());
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW { wFunc: FO_DELETE, pFrom: from.as_ptr(), fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16, ..Default::default() };
    // SAFETY: `op` is fully initialised and `from` outlives the call.
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 {
        return Err(io::Error::other(format!("SHFileOperationW failed (0x{r:x})")));
    }
    if op.fAnyOperationsAborted != 0 {
        return Err(io::Error::other("the delete was cancelled"));
    }
    Ok(())
}

/// Open Explorer with `path` selected.
pub fn reveal(path: &Path) -> io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut arg = std::ffi::OsString::from("/select,\"");
    arg.push(path.as_os_str());
    arg.push("\"");
    // explorer.exe exits with 1 even on success, so only a failure to start counts.
    std::process::Command::new("explorer.exe").raw_arg(arg).creation_flags(CREATE_NO_WINDOW).spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ignored by default: every run leaves two entries in the real Recycle Bin.
    #[test]
    #[ignore]
    fn recycle_removes_files_and_folders_and_skips_missing_ones() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("s.jsonl");
        let sub = d.path().join("s");
        std::fs::write(&f, "x").unwrap();
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "y").unwrap();
        recycle(&[&f, &sub, &d.path().join("missing")]).unwrap();
        assert!(!f.exists() && !sub.exists());
        recycle(&[]).unwrap();
    }
}
