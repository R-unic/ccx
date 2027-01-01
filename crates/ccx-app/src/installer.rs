//! Installs the `claude` CLI and `cswap` when the user asks, with each one's official installer, hidden.
//!
//! The commands are the ones their docs give (read 2026-12-31): `irm https://claude.ai/install.ps1 | iex`
//! (code.claude.com/docs/en/setup), `irm https://astral.sh/uv/install.ps1 | iex` (docs.astral.sh/uv, only when `uv` is
//! missing) and `uv tool install claude-swap` (the claude-swap README; uv fetches a Python when none fits). All of them
//! install for the current user into `%USERPROFILE%\.local\bin`, without admin rights. [`add_local_bin`] puts that
//! folder on ccx's own PATH, so that `claude`, and `cswap` looking for `claude`, are found without a restart.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A download that takes longer is killed (and reported as failed).
const TIMEOUT: Duration = Duration::from_secs(15 * 60);

pub const CLAUDE_SCRIPT: &str = "irm https://claude.ai/install.ps1 | iex";
pub const UV_SCRIPT: &str = "irm https://astral.sh/uv/install.ps1 | iex";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Claude,
    Cswap,
}

impl Target {
    pub fn label(self) -> &'static str {
        match self {
            Target::Claude => "Claude Code",
            Target::Cswap => "cswap",
        }
    }

    fn program(self) -> &'static str {
        match self {
            Target::Claude => "claude",
            Target::Cswap => "cswap",
        }
    }
}

/// Installs `target` and checks that its program is there afterwards. Blocks for as long as the download takes.
pub fn install(target: Target) -> Result<(), String> {
    match target {
        Target::Claude => powershell(CLAUDE_SCRIPT)?,
        Target::Cswap => {
            if ccx_proc::resolve_program("uv").is_none() {
                // Its installer goes by `$HOME`, which is not always the profile folder ccx looks in (a mapped home drive).
                powershell(&format!("$env:UV_INSTALL_DIR = \"$env:USERPROFILE\\.local\\bin\"; {UV_SCRIPT}"))?;
                add_local_bin();
            }
            let uv = ccx_proc::resolve_program("uv").ok_or("uv was installed but cannot be found")?;
            step(&uv, &["tool", "install", "claude-swap"])?;
        }
    }
    add_local_bin();
    ccx_proc::resolve_program(target.program()).map(drop).ok_or_else(|| format!("the installer finished but {} cannot be found", target.program()))
}

fn powershell(script: &str) -> Result<(), String> {
    // Windows PowerShell's progress bar slows its downloads down many times over.
    let script = format!("$ProgressPreference='SilentlyContinue'; {script}");
    step(Path::new("powershell.exe"), &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
}

fn step(program: &Path, args: &[&str]) -> Result<(), String> {
    ccx_log::info!("install: {} {}", program.display(), args.join(" "));
    let (code, out) = crate::updates::run(program, args, TIMEOUT)?;
    ccx_log::info!("install: exit {code:?}: {}", ccx_log::clip(out.trim(), 2000));
    if code == Some(0) {
        Ok(())
    } else {
        Err(why(&out, code))
    }
}

/// The line of a failed run that says what went wrong: the last one that is not PowerShell's error decoration
/// (`At line:1 char:1`, `+ CategoryInfo …`).
fn why(out: &str, code: Option<i32>) -> String {
    let line = out.lines().map(str::trim).rfind(|l| !l.is_empty() && !l.starts_with('+') && !l.starts_with("At "));
    match line {
        Some(l) => l.chars().take(200).collect(),
        None => format!("exit code {}", code.map_or("none".into(), |c| c.to_string())),
    }
}

/// Appends `%USERPROFILE%\.local\bin` to this process's PATH when it exists and is not on it. Children inherit it.
pub fn add_local_bin() {
    let Some(home) = std::env::var_os("USERPROFILE") else { return };
    let bin = PathBuf::from(home).join(".local").join("bin");
    if !bin.is_dir() {
        return;
    }
    if let Some(path) = with_dir(&std::env::var_os("PATH").unwrap_or_default(), &bin) {
        std::env::set_var("PATH", path);
    }
}

/// `path` with `dir` at its end, or `None` when it is already listed.
fn with_dir(path: &OsStr, dir: &Path) -> Option<OsString> {
    let plain = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    if std::env::split_paths(path).any(|p| plain(&p) == plain(dir)) {
        return None;
    }
    let mut out = path.to_owned();
    if !out.is_empty() {
        out.push(";");
    }
    out.push(dir);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_bin_is_added_once() {
        let dir = Path::new(r"C:\Users\u\.local\bin");
        assert_eq!(with_dir(OsStr::new(r"C:\Windows"), dir), Some(OsString::from(r"C:\Windows;C:\Users\u\.local\bin")));
        assert_eq!(with_dir(OsStr::new(""), dir), Some(OsString::from(r"C:\Users\u\.local\bin")));
        assert_eq!(with_dir(OsStr::new(r"C:\Windows;c:\users\U\.local\bin\"), dir), None);
    }

    #[test]
    fn a_failure_says_why() {
        let out = "irm : The remote name could not be resolved\r\nAt line:1 char:44\r\n+ irm https://x | iex\r\n    + CategoryInfo          : InvalidOperation\r\n";
        assert_eq!(why(out, Some(1)), "irm : The remote name could not be resolved");
        assert_eq!(why("\n", Some(2)), "exit code 2");
        assert_eq!(why("", None), "exit code none");
    }
}
