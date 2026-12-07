//! Where the live turn breakdown (V0.3) is kept: one line per turn in `%APPDATA%\ccx\turns.jsonl`, read by
//! `ccx speed-report`. Nothing is sent anywhere. A line is about 200 bytes, so the file is left to grow.

use ccx_session::TurnTimes;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn path() -> Option<PathBuf> {
    crate::settings::Settings::path().map(|p| p.with_file_name("turns.jsonl"))
}

pub fn record(turn: &TurnTimes) {
    let Some(p) = path() else { return };
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    if let Err(e) = append(&p, &turn.to_json(at)) {
        ccx_log::warn!("could not record the turn timing: {e}");
    }
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // One write per line, so two ccx windows cannot interleave half lines.
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(format!("{line}\n").as_bytes())
}
