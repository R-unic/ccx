//! ccx updating itself from its GitHub releases (the `release` workflow publishes them, see `docs/releases.md`).
//!
//! Runs inside the background updater (`updates.rs`, same schedule and Settings > About switch as `claude` and
//! `cswap`), and only for an *installed* copy (`tools\install.ps1`: an exe with a `src\` folder beside it). A checkout
//! build never updates itself.
//!
//! Flow: ask the GitHub API for the latest release, compare it with the running version, download
//! `ccx-windows-x64.zip` and its `.sha256`, verify, unpack, then swap the files in. Windows will not overwrite a
//! running exe but does allow renaming it, so the old exe is renamed aside (`ccx.exe.old-<pid>`, deleted on the next
//! start by `hot::init`) and the new one copied in. The new version runs after the next restart.
//!
//! The installed `src\` is replaced too, otherwise "hot reload ccx" would rebuild the old source over the new exe. Claude
//! edits that source on request, so it is only replaced when nothing was edited since the install: `installed.json`
//! (written by `install.ps1` and by this module) records when, and any source file newer than that blocks the update
//! with a message instead of discarding the edits. The build cache (`src\target`) is carried over.
//!
//! No HTTP or zip crates: `curl.exe`, `tar.exe` and `certutil.exe` ship with Windows 10 and later.

use crate::updates::{run, Outcome};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const REPO: &str = "R-unic/ccx";
/// The release asset: `ccx.exe` and `src\` at the top level (what `install.ps1 -Zip` writes).
pub const ASSET: &str = "ccx-windows-x64.zip";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Source files this much newer than the install stamp count as edited (copy and stamp are not simultaneous).
const SLACK: Duration = Duration::from_secs(10);

pub fn running_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// `1.2.3`, `v1.2.3`, `1.2.3-rc.1+x` -> `[1, 2, 3]` (pre-release and build parts are ignored).
pub fn semver(s: &str) -> Option<[u64; 3]> {
    let core = s.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.');
    let v = [it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?];
    it.next().is_none().then_some(v)
}

/// Is `latest` a higher version than `current`? Unparseable versions are never newer.
pub fn newer(current: &str, latest: &str) -> bool {
    matches!((semver(current), semver(latest)), (Some(c), Some(l)) if l > c)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub zip_url: String,
    pub sha_url: String,
}

/// The `releases/latest` API response, read, and the version in its tag.
pub fn latest(body: &str) -> Result<(Value, String), String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("unreadable release data ({e})"))?;
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return Err("latest release is a draft or pre-release".into());
    }
    let tag = v["tag_name"].as_str().ok_or("release has no tag")?;
    semver(tag).ok_or_else(|| format!("release tag {tag:?} is not a version"))?;
    let version = tag.trim_start_matches('v').to_owned();
    Ok((v, version))
}

/// The file `name` of a release.
pub fn asset<'a>(release: &'a Value, name: &str) -> Option<&'a Value> {
    release["assets"].as_array()?.iter().find(|a| a["name"].as_str() == Some(name))
}

/// The `releases/latest` API response -> the version and the two asset URLs.
pub fn parse_release(body: &str) -> Result<Release, String> {
    let (v, version) = latest(body)?;
    let url = |name: &str| asset(&v, name).and_then(|a| a["browser_download_url"].as_str()).map(str::to_owned).ok_or_else(|| format!("release {version} has no {name}"));
    let (zip_url, sha_url) = (url(ASSET)?, url(&format!("{ASSET}.sha256"))?);
    Ok(Release { version, zip_url, sha_url })
}

/// The hash in a `.sha256` file (`<hex>  <name>`), lower-cased.
pub fn expected_hash(file: &str) -> Option<String> {
    let h = file.split_whitespace().next()?.to_ascii_lowercase();
    (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
}

/// `certutil -hashfile` output: the hash is the first line that is 64 hex digits (older versions print it spaced).
pub fn hash_from_certutil(out: &str) -> Option<String> {
    out.lines().map(|l| l.split_whitespace().collect::<String>().to_ascii_lowercase()).find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
}

pub fn system_tool(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("System32").join(name)
}

/// The folder holding the running exe, when it is an install (a `src\` beside it).
pub fn install_dir() -> Option<PathBuf> {
    crate::hot::installed_root()?;
    crate::hot::exe_path()?.parent().map(Path::to_path_buf)
}

/// Check for a newer release and install it. `Updated` means the files are in place and a restart uses them.
pub fn check() -> Outcome {
    match check_inner() {
        Ok(o) => o,
        Err(e) => Outcome::Failed(e),
    }
}

fn check_inner() -> Result<Outcome, String> {
    let install = install_dir().ok_or("not an installed copy")?;
    let running = running_version();
    // A previous check may already have put a newer version in place that is waiting for a restart.
    let have = match stamp_version(&install) {
        Some(s) if newer(running, &s) => s,
        _ => running.to_owned(),
    };
    let body = fetch_text(&format!("https://api.github.com/repos/{REPO}/releases/latest"))?;
    let rel = parse_release(&body)?;
    if !newer(&have, &rel.version) {
        return Ok(Outcome::UpToDate(have));
    }
    if let Some(why) = local_changes(&install) {
        return Err(format!("{} is available, but {why}", rel.version));
    }
    ccx_log::info!("selfupdate: {} -> {}", have, rel.version);
    let stage = install.join("update-staging");
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| format!("cannot create {}: {e}", stage.display()))?;
    let result = stage_and_apply(&rel, &install, &stage);
    let _ = std::fs::remove_dir_all(&stage);
    result?;
    write_stamp(&install, &rel.version);
    Ok(Outcome::Updated { from: running.to_owned(), to: rel.version })
}

fn stage_and_apply(rel: &Release, install: &Path, stage: &Path) -> Result<(), String> {
    let zip = stage.join(ASSET);
    download(&rel.zip_url, &zip)?;
    let want = expected_hash(&fetch_text(&rel.sha_url)?).ok_or("the .sha256 file is not a hash")?;
    let got = file_hash(&zip)?;
    if got != want {
        return Err("download does not match its checksum".into());
    }
    let out = stage.join("x");
    unpack(&zip, &out)?;
    let exe = crate::hot::exe_path().ok_or("cannot find the running exe")?;
    apply(&out, install, &exe)
}

/// Unpacks `zip` into the new folder `out`.
pub fn unpack(zip: &Path, out: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let (code, text) = run(&system_tool("tar.exe"), &["-xf", path_str(zip)?, "-C", path_str(out)?], Duration::from_secs(120))?;
    if code != Some(0) {
        return Err(format!("unpacking failed: {}", text.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("tar error")));
    }
    Ok(())
}

fn path_str(p: &Path) -> Result<&str, String> {
    p.to_str().ok_or_else(|| format!("path is not text: {}", p.display()))
}

pub fn fetch_text(url: &str) -> Result<String, String> {
    let (code, out) = curl(&["-fsSL", "--max-time", "60", "-H", "Accept: application/vnd.github+json", url])?;
    if code != Some(0) {
        return Err(format!("could not reach {} ({})", url.split('/').nth(2).unwrap_or("the server"), curl_error(code, &out)));
    }
    Ok(out)
}

pub fn download(url: &str, to: &Path) -> Result<(), String> {
    let (code, out) = curl(&["-fsSL", "--max-time", "600", "-o", path_str(to)?, url])?;
    if code != Some(0) {
        return Err(format!("download failed ({})", curl_error(code, &out)));
    }
    Ok(())
}

fn curl(args: &[&str]) -> Result<(Option<i32>, String), String> {
    let mut all = vec!["-A", "ccx-updater"];
    all.extend_from_slice(args);
    run(&system_tool("curl.exe"), &all, DOWNLOAD_TIMEOUT)
}

/// curl's last stderr line, or its exit code (22 = the server answered 4xx, e.g. no release published yet).
fn curl_error(code: Option<i32>, out: &str) -> String {
    match code {
        Some(22) => "HTTP error, there may be no release yet".into(),
        _ => out.lines().rfind(|l| !l.trim().is_empty()).map_or_else(|| format!("curl exit {}", code.map_or("none".into(), |c| c.to_string())), |l| l.trim().chars().take(120).collect()),
    }
}

pub fn file_hash(p: &Path) -> Result<String, String> {
    let (code, out) = run(&system_tool("certutil.exe"), &["-hashfile", path_str(p)?, "SHA256"], Duration::from_secs(120))?;
    hash_from_certutil(&out).filter(|_| code == Some(0)).ok_or_else(|| "could not compute the checksum".to_owned())
}

// ---- the install stamp ------------------------------------------------------------------------------------------

fn stamp_path(install: &Path) -> PathBuf {
    install.join("installed.json")
}

fn read_stamp(install: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(stamp_path(install)).ok()?).ok()
}

fn stamp_version(install: &Path) -> Option<String> {
    read_stamp(install)?["version"].as_str().map(str::to_owned)
}

pub fn write_stamp(install: &Path, version: &str) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let body = serde_json::to_vec_pretty(&json!({ "version": version, "installed_at": now })).unwrap_or_default();
    let p = stamp_path(install);
    let tmp = p.with_extension("json.tmp");
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}

/// Why the installed source must not be replaced, or `None` when it is as the installer left it.
fn local_changes(install: &Path) -> Option<String> {
    let Some(at) = read_stamp(install).and_then(|s| s["installed_at"].as_u64()) else {
        return Some("this install has no stamp yet; run tools\\install.ps1 once from a checkout (or reinstall from the release zip)".into());
    };
    let stamp = UNIX_EPOCH + Duration::from_secs(at);
    (crate::hot::source_stamp(&install.join("src")) > stamp + SLACK).then(|| "the installed source was edited (hot reload), so it was left alone; update it by hand or reinstall".into())
}

// ---- applying ---------------------------------------------------------------------------------------------------

pub fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Put the unpacked release (`new\ccx.exe`, `new\src\`) over the install. Each step is undone if a later one fails.
pub fn apply(new: &Path, install: &Path, exe: &Path) -> Result<(), String> {
    let new_exe = new.join("ccx.exe");
    let new_src = new.join("src");
    if !new_exe.is_file() || !new_src.join("Cargo.toml").is_file() {
        return Err("the release zip has no ccx.exe and src\\".into());
    }
    let tag = std::process::id();
    let aside = with_suffix(exe, &format!(".old-{tag}"));
    std::fs::rename(exe, &aside).map_err(|e| format!("cannot move the running exe aside: {e}"))?;
    let undo_exe = || {
        let _ = std::fs::remove_file(exe);
        let _ = std::fs::rename(&aside, exe);
    };
    if let Err(e) = std::fs::copy(&new_exe, exe) {
        undo_exe();
        return Err(format!("cannot write {}: {e}", exe.display()));
    }
    let src = install.join("src");
    let old_src = install.join(format!("src.old-{tag}"));
    if src.exists() {
        if let Err(e) = std::fs::rename(&src, &old_src) {
            undo_exe();
            return Err(format!("cannot move the old source aside (is something using {}?): {e}", src.display()));
        }
    }
    if let Err(e) = std::fs::rename(&new_src, &src) {
        let _ = std::fs::rename(&old_src, &src);
        undo_exe();
        return Err(format!("cannot move the new source into place: {e}"));
    }
    // Keep the build cache so the next hot reload is incremental, not a full rebuild.
    let cache = old_src.join("target");
    if cache.is_dir() {
        let _ = std::fs::rename(&cache, src.join("target"));
    }
    let _ = std::fs::remove_dir_all(&old_src);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_compare() {
        assert_eq!(semver("0.2.0"), Some([0, 2, 0]));
        assert_eq!(semver("v1.10.3-rc.1+abc"), Some([1, 10, 3]));
        assert_eq!(semver("1.2"), None);
        assert_eq!(semver("1.2.3.4"), None);
        assert_eq!(semver("latest"), None);
        assert!(newer("0.2.0", "0.2.1"));
        assert!(newer("0.9.9", "0.10.0")); // numeric, not text, order
        assert!(newer("0.2.0", "v1.0.0"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.3.0", "0.2.9"));
        assert!(!newer("0.2.0", "garbage"));
    }

    fn body(extra: &str) -> String {
        format!(
            r#"{{"tag_name":"v0.3.0","draft":false,"prerelease":false,{extra}"assets":[
                {{"name":"ccx-windows-x64.zip.sha256","browser_download_url":"https://x/ccx.sha"}},
                {{"name":"ccx-windows-x64.zip","browser_download_url":"https://x/ccx.zip"}}]}}"#
        )
    }

    #[test]
    fn release_json_picks_the_windows_assets() {
        let r = parse_release(&body("")).unwrap();
        assert_eq!(r, Release { version: "0.3.0".into(), zip_url: "https://x/ccx.zip".into(), sha_url: "https://x/ccx.sha".into() });
        assert!(parse_release(&body(r#""draft":true,"#).replace(r#""draft":false,"#, "")).is_err());
        assert!(parse_release(r#"{"tag_name":"v0.3.0","assets":[]}"#).unwrap_err().contains("no ccx-windows-x64.zip"));
        assert!(parse_release(r#"{"tag_name":"nightly","assets":[]}"#).is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn hashes_from_files_and_certutil() {
        let h = "ab".repeat(32);
        assert_eq!(expected_hash(&format!("{}  ccx-windows-x64.zip\n", h.to_uppercase())), Some(h.clone()));
        assert_eq!(expected_hash("short"), None);
        let spaced = h.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(" ");
        assert_eq!(hash_from_certutil(&format!("SHA256 hash of f.zip:\r\n{h}\r\nCertUtil: -hashfile command completed successfully.\r\n")), Some(h.clone()));
        assert_eq!(hash_from_certutil(&format!("SHA256 hash of f.zip:\n{spaced}\nCertUtil: done")), Some(h));
        assert_eq!(hash_from_certutil("CertUtil: -hashfile command FAILED"), None);
    }

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn apply_swaps_exe_and_source_and_keeps_the_build_cache() {
        let d = tempfile::tempdir().unwrap();
        let install = d.path().join("install");
        let exe = install.join("ccx.exe");
        write(&exe, "old exe");
        write(&install.join("src/Cargo.toml"), "old");
        write(&install.join("src/crates/gone.rs"), "deleted upstream");
        write(&install.join("src/target/cache.bin"), "cache");
        let new = d.path().join("new");
        write(&new.join("ccx.exe"), "new exe");
        write(&new.join("src/Cargo.toml"), "new");
        apply(&new, &install, &exe).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new exe");
        assert_eq!(std::fs::read_to_string(install.join("src/Cargo.toml")).unwrap(), "new");
        assert!(!install.join("src/crates/gone.rs").exists());
        assert!(install.join("src/target/cache.bin").is_file());
        let names: Vec<String> = std::fs::read_dir(&install).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().any(|n| n.starts_with("ccx.exe.old-")), "{names:?}"); // swept on the next start
        assert!(!names.iter().any(|n| n.starts_with("src.old-")), "{names:?}");
    }

    #[test]
    fn apply_rejects_an_incomplete_zip_and_touches_nothing() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("ccx.exe");
        write(&exe, "old exe");
        write(&d.path().join("src/Cargo.toml"), "old");
        let new = d.path().join("new");
        write(&new.join("ccx.exe"), "new exe"); // no src\
        assert!(apply(&new, d.path(), &exe).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old exe");
    }

    #[test]
    fn edited_source_blocks_the_update() {
        let d = tempfile::tempdir().unwrap();
        write(&d.path().join("src/Cargo.toml"), "x");
        assert!(local_changes(d.path()).unwrap().contains("no stamp")); // never stamped: do not guess
        write_stamp(d.path(), "0.2.0");
        assert_eq!(stamp_version(d.path()).as_deref(), Some("0.2.0"));
        assert!(local_changes(d.path()).is_none());
        // A stamp from long ago: the source files are newer than it.
        std::fs::write(stamp_path(d.path()), r#"{"version":"0.2.0","installed_at":1000}"#).unwrap();
        assert!(local_changes(d.path()).unwrap().contains("edited"));
    }
}
