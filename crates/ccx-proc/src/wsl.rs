//! Running a command inside a WSL distribution (pure helpers; nothing here starts a process by itself).
//!
//! A folder under `\\wsl$\<distro>\...` or `\\wsl.localhost\<distro>\...` is a WSL folder. A session started there runs
//! `claude` inside that distro through `wsl.exe`, with the folder translated to its Linux path. stdin and stdout of
//! `wsl.exe` are the child's, so the stream-json protocol is unchanged.
//!
//! **Not verified on a real distro** (WSL was not installed where this was written): the argument shape follows
//! `wsl.exe --help` as documented by Microsoft and is covered by unit tests only.

use std::ffi::OsString;
use std::path::Path;

use crate::SpawnSpec;

/// A path inside a distro, as seen from Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslPath {
    pub distro: String,
    /// Absolute Linux path, `/` separated (`/home/me/proj`).
    pub linux: String,
}

/// `\\wsl$\Ubuntu\home\me` and `\\wsl.localhost\Ubuntu\home\me` (also with the `\\?\UNC\` prefix or forward slashes).
pub fn parse_unc(p: &Path) -> Option<WslPath> {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = s.strip_prefix("\\\\?\\UNC\\").map(|r| format!("\\\\{r}")).unwrap_or(s);
    let rest = s.strip_prefix("\\\\")?;
    let mut parts = rest.split('\\').filter(|c| !c.is_empty());
    let host = parts.next()?.to_ascii_lowercase();
    if host != "wsl$" && host != "wsl.localhost" {
        return None;
    }
    let distro = parts.next()?.to_owned();
    let tail: Vec<&str> = parts.collect();
    Some(WslPath { distro, linux: format!("/{}", tail.join("/")) })
}

/// The distro a folder belongs to, if it is a WSL folder.
pub fn distro_of(p: &Path) -> Option<String> {
    parse_unc(p).map(|w| w.distro)
}

/// A Windows path as the given distro sees it: its own UNC paths become Linux paths, `C:\x` becomes `/mnt/c/x`.
pub fn to_linux(distro: &str, p: &Path) -> Option<String> {
    if let Some(w) = parse_unc(p) {
        return (w.distro.eq_ignore_ascii_case(distro)).then_some(w.linux);
    }
    let s = p.to_string_lossy().replace('\\', "/");
    let mut chars = s.chars();
    let (drive, colon) = (chars.next()?, chars.next()?);
    if !drive.is_ascii_alphabetic() || colon != ':' {
        return None;
    }
    let rest = s[2..].trim_start_matches('/');
    Some(if rest.is_empty() { format!("/mnt/{}", drive.to_ascii_lowercase()) } else { format!("/mnt/{}/{rest}", drive.to_ascii_lowercase()) })
}

/// The UNC folder of a Linux path in a distro (the inverse of `parse_unc`).
pub fn to_unc(distro: &str, linux: &str) -> String {
    format!("\\\\wsl.localhost\\{distro}{}", linux.replace('/', "\\"))
}

/// Run `spec` inside `distro`: `wsl.exe -d <distro> --cd <folder> --exec bash -lc 'exec "$@"' ccx env K=V... <program> <args>`.
/// `bash -l` gives the login `PATH` (where `claude` usually is, e.g. `~/.local/bin`); `env` carries the variables. The
/// program is looked up by `program_name` on the distro's `PATH`, since a Windows path means nothing there.
pub fn wrap(spec: &SpawnSpec, distro: &str, program_name: &str) -> SpawnSpec {
    let mut args: Vec<OsString> = vec!["-d".into(), distro.into()];
    if let Some(cwd) = spec.cwd.as_deref().and_then(|c| to_linux(distro, c)) {
        args.extend(["--cd".into(), cwd.into()]);
    }
    args.extend(["--exec".into(), "bash".into(), "-lc".into(), "exec \"$@\"".into(), "ccx".into(), "env".into()]);
    for (k, v) in &spec.env {
        let mut kv = k.clone();
        kv.push("=");
        kv.push(v);
        args.push(kv);
    }
    for k in &spec.env_remove {
        args.extend(["-u".into(), k.clone()]);
    }
    args.push(program_name.into());
    args.extend(spec.args.iter().cloned());
    SpawnSpec { program: "wsl.exe".into(), args, cwd: None, env: vec![], env_remove: vec![] }
}

/// Distro names from the output of `wsl.exe -l -q` (UTF-16LE with a byte order mark; a few builds print UTF-8).
pub fn parse_distro_list(raw: &[u8]) -> Vec<String> {
    let text = if raw.len() >= 2 && (raw[0] == 0xFF && raw[1] == 0xFE || raw.get(1) == Some(&0)) {
        let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    text.trim_start_matches('\u{feff}').lines().map(|l| l.trim().trim_end_matches('\0').to_owned()).filter(|l| !l.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn recognises_both_unc_forms_and_nothing_else() {
        let a = parse_unc(Path::new(r"\\wsl$\Ubuntu\home\me\proj")).unwrap();
        assert_eq!((a.distro.as_str(), a.linux.as_str()), ("Ubuntu", "/home/me/proj"));
        let b = parse_unc(Path::new(r"\\WSL.LOCALHOST\Debian-12\")).unwrap();
        assert_eq!((b.distro.as_str(), b.linux.as_str()), ("Debian-12", "/"));
        let c = parse_unc(Path::new(r"\\?\UNC\wsl$\Ubuntu\tmp")).unwrap();
        assert_eq!(c.linux, "/tmp");
        assert_eq!(parse_unc(Path::new("//wsl.localhost/Ubuntu/a/b")).unwrap().linux, "/a/b");
        assert!(parse_unc(Path::new(r"\\server\share\x")).is_none());
        assert!(parse_unc(Path::new(r"C:\Users\me")).is_none());
        assert!(parse_unc(Path::new(r"\\wsl$")).is_none());
    }

    #[test]
    fn translates_drive_and_own_paths_only() {
        assert_eq!(to_linux("Ubuntu", Path::new(r"C:\Users\me\a b")).as_deref(), Some("/mnt/c/Users/me/a b"));
        assert_eq!(to_linux("Ubuntu", Path::new(r"D:\")).as_deref(), Some("/mnt/d"));
        assert_eq!(to_linux("Ubuntu", Path::new(r"\\wsl$\ubuntu\home\x")).as_deref(), Some("/home/x"));
        assert_eq!(to_linux("Ubuntu", Path::new(r"\\wsl$\Debian\home\x")), None, "another distro's folder is not reachable by path");
        assert_eq!(to_linux("Ubuntu", Path::new("relative/path")), None);
        assert_eq!(to_unc("Ubuntu", "/home/me"), r"\\wsl.localhost\Ubuntu\home\me");
    }

    #[test]
    fn wraps_a_spec_without_leaking_windows_paths() {
        let mut spec = SpawnSpec::new(r"C:\tools\claude.exe").args(["-p", "--model", "haiku"]).cwd(r"\\wsl$\Ubuntu\home\me\my proj").env("A", "1");
        spec.env_remove.push("B".into());
        let w = wrap(&spec, "Ubuntu", "claude");
        assert_eq!(w.program, PathBuf::from("wsl.exe"));
        assert!(w.cwd.is_none() && w.env.is_empty());
        let a: Vec<String> = w.args.iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(
            a,
            ["-d", "Ubuntu", "--cd", "/home/me/my proj", "--exec", "bash", "-lc", "exec \"$@\"", "ccx", "env", "A=1", "-u", "B", "claude", "-p", "--model", "haiku"]
        );
    }

    #[test]
    fn reads_utf16_and_utf8_distro_lists() {
        let mut raw = vec![0xFF, 0xFE];
        for u in "Ubuntu\r\nDebian\r\n".encode_utf16() {
            raw.extend(u.to_le_bytes());
        }
        assert_eq!(parse_distro_list(&raw), ["Ubuntu", "Debian"]);
        assert_eq!(parse_distro_list(b"Ubuntu\nAlpine\n"), ["Ubuntu", "Alpine"]);
        assert!(parse_distro_list(b"").is_empty());
    }
}
