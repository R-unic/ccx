//! Keeps `rtk` up to date from its GitHub releases, since it has no update command of its own. Runs inside the background
//! updater (`updates.rs`, same schedule and Settings > About switch).
//!
//! Left alone: a copy that a package manager keeps ([`KEPT`]). rtk comes in two editions whose program has the same name:
//! `rtk-oss`, and since 1.0 `rtk`, which adds a pipeline engine under another licence. ccx stays with the one that is
//! there; a version from before 1.0 has no engine, so it becomes `rtk-oss`.
//!
//! The download must have the SHA-256 that GitHub names for it, and must start and give the version it should be. Then it
//! takes the place of the old one: moved in if the folder takes new files, else written over the old program, which
//! Windows allows only while it does not run.

use crate::selfupdate::{asset, download, fetch_text, file_hash, latest, newer, unpack, with_suffix};
use crate::updates::{run, version, Outcome};
use std::io::{self, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LATEST: &str = "https://api.github.com/repos/rtk-ai/rtk/releases/latest";

/// Folders whose programs a package manager keeps.
const KEPT: [&str; 7] = [".cargo", "scoop", "chocolatey", "WinGet", "mise", ".rokit", "node_modules"];

/// How long to wait for a moment in which rtk does not run. It runs for as long as a build that it was put around.
const PATIENCE: Duration = Duration::from_secs(5 * 60);

/// Windows' "the file is being used by another process".
const IN_USE: i32 = 32;

/// The rtk on PATH, if ccx is the one to update it.
pub fn program() -> Option<PathBuf> {
    ccx_proc::resolve_program("rtk").filter(|p| !kept_by_a_manager(p))
}

fn kept_by_a_manager(p: &Path) -> bool {
    p.components().any(|c| KEPT.iter().any(|k| c.as_os_str().eq_ignore_ascii_case(k)))
}

/// Puts the latest release in place of `program` if that is older.
pub fn check(program: &Path) -> Outcome {
    let Some(have) = version(program) else { return Outcome::Failed("it does not say its version".into()) };
    match update(program, &have) {
        Ok(Some(to)) => Outcome::Updated { from: have, to },
        Ok(None) => Outcome::UpToDate(have),
        Err(e) => Outcome::Failed(e),
    }
}

/// The version now in place of `have`, or `None` when there is no newer one.
fn update(program: &Path, have: &str) -> Result<Option<String>, String> {
    sweep(program);
    let (release, to) = latest(&fetch_text(LATEST)?)?;
    if !newer(have, &to) {
        return Ok(None);
    }
    let (_, help) = run(program, &["--help"], Duration::from_secs(30))?;
    let edition = edition(&help).ok_or("it is another program of that name")?;
    let (url, want) = pick(&release, edition).ok_or_else(|| format!("release {to} has no Windows download with a checksum"))?;
    let stage = std::env::temp_dir().join(format!("ccx-rtk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| format!("cannot create {}: {e}", stage.display()))?;
    let result = fetch(&url, &want, &to, &stage).and_then(|new| replace(&new, program, PATIENCE));
    let _ = std::fs::remove_dir_all(&stage);
    result.map(|()| Some(to))
}

/// The name of the installed edition's Windows download, from the commands that `rtk --help` lists. `None` for Rust Type
/// Kit, which is an `rtk` too.
fn edition(help: &str) -> Option<&'static str> {
    let has = |command: &str| help.lines().any(|l| l.split_whitespace().next() == Some(command));
    match (has("gain"), has("pipeline")) {
        (false, _) => None,
        (true, true) => Some("rtk-x86_64-pc-windows-msvc.zip"),
        (true, false) => Some("rtk-oss-x86_64-pc-windows-msvc.zip"),
    }
}

/// Where a release's download is, and its SHA-256.
fn pick(release: &serde_json::Value, name: &str) -> Option<(String, String)> {
    let a = asset(release, name)?;
    let hash = a["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
    Some((a["browser_download_url"].as_str()?.to_owned(), hash))
}

/// Downloads and unpacks it under `stage`, and checks that it is what it should be.
fn fetch(url: &str, want: &str, to: &str, stage: &Path) -> Result<PathBuf, String> {
    let (zip, out) = (stage.join("rtk.zip"), stage.join("x"));
    download(url, &zip)?;
    if file_hash(&zip)? != want {
        return Err("download does not match its checksum".into());
    }
    unpack(&zip, &out)?;
    let exe = out.join("rtk.exe");
    match version(&exe) {
        Some(v) if v == to => Ok(exe),
        v => Err(format!("the download is not rtk {to} ({})", v.as_deref().unwrap_or("it does not start"))),
    }
}

/// Puts `new` in place of `exe`.
fn replace(new: &Path, exe: &Path, patience: Duration) -> Result<(), String> {
    let (fresh, aside) = (with_suffix(exe, ".new"), with_suffix(exe, &format!(".old-{}", std::process::id())));
    match std::fs::copy(new, &fresh) {
        // `C:\Windows`, for one, takes no new files without administrator rights.
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return overwrite(new, exe, patience),
        Err(e) => {
            let _ = std::fs::remove_file(&fresh);
            return Err(format!("cannot write {}: {e}", fresh.display()));
        }
        Ok(_) => {}
    }
    // A program that runs can be moved, but not replaced.
    let moved = std::fs::rename(exe, &aside).and_then(|()| {
        std::fs::rename(&fresh, exe).inspect_err(|_| {
            let _ = std::fs::rename(&aside, exe);
        })
    });
    if let Err(e) = moved {
        let _ = std::fs::remove_file(&fresh);
        return Err(format!("cannot replace {}: {e}", exe.display()));
    }
    let _ = std::fs::remove_file(&aside); // fails while it runs: gone at a later check
    Ok(())
}

/// Writes `new` over `exe` as soon as that does not run. Nobody can start it half written.
fn overwrite(new: &Path, exe: &Path, patience: Duration) -> Result<(), String> {
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let (new, old, end) = (read(new)?, read(exe)?, Instant::now() + patience);
    let mut file = loop {
        match std::fs::OpenOptions::new().write(true).share_mode(0).open(exe) {
            Ok(f) => break f,
            Err(e) if e.raw_os_error() == Some(IN_USE) && Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
            Err(e) if e.raw_os_error() == Some(IN_USE) => return Err("it was in use all the time, ccx tries again at the next check".into()),
            Err(e) => return Err(format!("cannot write {}: {e}", exe.display())),
        }
    };
    let mut put = |bytes: &[u8]| -> io::Result<()> {
        file.rewind()?;
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_all()
    };
    put(&new).map_err(|e| match put(&old) {
        Ok(()) => format!("cannot write {}: {e}", exe.display()),
        Err(_) => format!("{} is damaged, install rtk again: {e}", exe.display()),
    })
}

/// Deletes the programs that were still running when they were replaced.
fn sweep(exe: &Path) {
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name()) else { return };
    let old = format!("{}.old-", name.to_string_lossy());
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&old)) {
        let _ = std::fs::remove_file(e.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Duration = Duration::ZERO;

    /// A folder with an installed program and the new one.
    fn installed() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let (exe, new) = (d.path().join("rtk.exe"), d.path().join("new.bin"));
        std::fs::write(&exe, "the old program, which is longer").unwrap();
        std::fs::write(&new, "the new program").unwrap();
        (d, exe, new)
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn the_installed_edition_is_kept() {
        assert_eq!(edition("Commands:\n  gain           Show savings\n  pipeline       Inspect, validate\n"), Some("rtk-x86_64-pc-windows-msvc.zip"));
        // Before 1.0 there was only what is rtk-oss now.
        assert_eq!(edition("Commands:\n  gain           Show savings\n  pipe           Read a pipeline's output\n"), Some("rtk-oss-x86_64-pc-windows-msvc.zip"));
        assert_eq!(edition("Rust Type Kit\n\nCommands:\n  find   Find types\n"), None);
    }

    #[test]
    fn a_download_needs_its_checksum() {
        let release = |asset: &str| latest(&format!(r#"{{"tag_name":"v1.4.0","draft":false,"prerelease":false,"assets":[{{"name":"a.zip","browser_download_url":"https://x/a.zip"{asset}}}]}}"#)).unwrap();
        let (r, v) = release(r#","digest":"sha256:AB12""#);
        assert_eq!((pick(&r, "a.zip"), v.as_str()), (Some(("https://x/a.zip".into(), "ab12".into())), "1.4.0"));
        assert_eq!(pick(&r, "b.zip"), None);
        assert_eq!(pick(&release("").0, "a.zip"), None);
    }

    #[test]
    fn a_package_managers_copy_is_left_to_it() {
        for p in [r"C:\Users\a\.cargo\bin\rtk.exe", r"C:\Users\a\scoop\shims\rtk.exe", r"C:\Users\a\AppData\Local\Microsoft\winget\Links\rtk.exe"] {
            assert!(kept_by_a_manager(Path::new(p)), "{p}");
        }
        for p in [r"C:\Windows\rtk.exe", r"C:\Users\a\.local\bin\rtk.exe"] {
            assert!(!kept_by_a_manager(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn the_new_program_takes_the_place_of_the_old_one() {
        let (d, exe, new) = installed();
        replace(&new, &exe, NOW).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "the new program");
        assert_eq!(names(d.path()), ["new.bin", "rtk.exe"]);
    }

    #[test]
    fn a_program_that_runs_is_moved_out_of_the_way() {
        let (d, exe, new) = installed();
        std::fs::copy(crate::selfupdate::system_tool("ping.exe"), &exe).unwrap();
        let mut running = ccx_proc::spawn_hidden(&ccx_proc::SpawnSpec::new(&exe).args(["-n", "60", "127.0.0.1"])).unwrap();
        assert!(overwrite(&new, &exe, NOW).unwrap_err().contains("in use"), "Windows does not let it be written over");
        replace(&new, &exe, NOW).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "the new program");
        assert_eq!(names(d.path()).len(), 3, "the old one is still there: {:?}", names(d.path()));
        running.kill_tree();
        let _ = running.wait();
        // Windows may hold the file of an ended program for a moment.
        let end = Instant::now() + Duration::from_secs(20);
        while names(d.path()).len() > 2 && Instant::now() < end {
            sweep(&exe);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(names(d.path()), ["new.bin", "rtk.exe"]);
    }

    /// As in `C:\Windows`, whose programs a user may be allowed to change, but not to add to.
    #[test]
    fn a_folder_that_takes_no_new_files_gets_the_program_written_over() {
        let (d, exe, new) = installed();
        let (code, out) = run(&crate::selfupdate::system_tool("icacls.exe"), &[d.path().to_str().unwrap(), "/deny", "*S-1-1-0:(WD)"], Duration::from_secs(30)).unwrap();
        assert_eq!(code, Some(0), "{out}");
        assert!(std::fs::write(d.path().join("other"), "x").is_err(), "the folder still takes new files");
        replace(&new, &exe, NOW).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "the new program");
        assert_eq!(names(d.path()), ["new.bin", "rtk.exe"]);
    }

    #[test]
    fn writing_over_it_waits_until_it_is_free_and_leaves_nothing_of_the_old_one() {
        let (d, exe, new) = installed();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&exe).unwrap();
        assert!(overwrite(&new, &exe, NOW).unwrap_err().contains("in use"));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "the old program, which is longer");
        let writer = {
            let (new, exe) = (new.clone(), exe.clone());
            std::thread::spawn(move || overwrite(&new, &exe, Duration::from_secs(60)))
        };
        std::thread::sleep(Duration::from_millis(150));
        drop(held);
        writer.join().unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "the new program");
        assert_eq!(names(d.path()), ["new.bin", "rtk.exe"]);
    }

    /// Downloads the real release into a copy of the installed rtk, which is taken to be an old one.
    #[test]
    #[ignore = "downloads from GitHub"]
    fn a_real_release_is_put_in_place() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("rtk.exe");
        std::fs::copy(ccx_proc::resolve_program("rtk").expect("rtk is installed"), &exe).unwrap();
        let to = update(&exe, "0.42.4").unwrap().expect("a newer release");
        assert_eq!(version(&exe), Some(to.clone()));
        assert_eq!(names(d.path()), ["rtk.exe"]);
        assert_eq!(check(&exe), Outcome::UpToDate(to));
    }
}
