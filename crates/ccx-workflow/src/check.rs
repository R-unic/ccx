//! Running a step's check command: hidden (`CREATE_NO_WINDOW`), in a kill-on-close Job Object, with a timeout.
//! Blocking; call it off the UI thread.
//!
//! The command runs through `cmd.exe /d /s /c` so checks can use pipes, `&&` and `.cmd` shims the way they would be
//! typed in a terminal. stdout and stderr are merged and only the tail is kept, since the tail is what a fix needs and
//! what fits in a turn.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Lines of output kept for the fix prompt and the run record.
pub const TAIL_LINES: usize = 200;
/// Characters kept (a cap on very long lines).
pub const TAIL_CHARS: usize = 12_000;
/// Bytes held in memory while the command runs; older output is dropped as new output arrives.
const BUFFER_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct CheckResult {
    /// `None` when the command could not start or was killed on timeout.
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub duration: Duration,
    /// Last [`TAIL_LINES`] lines of merged stdout+stderr (or the reason it could not start).
    pub output_tail: String,
}

impl CheckResult {
    pub fn passed(&self) -> bool {
        self.exit_code == Some(0) && !self.timed_out
    }

    /// "exit 101", "timed out after 600 s", "could not start".
    pub fn status_text(&self) -> String {
        match (self.timed_out, self.exit_code) {
            (true, _) => format!("timed out after {} s", self.duration.as_secs()),
            (false, Some(c)) => format!("exit {c}"),
            (false, None) => "could not start".into(),
        }
    }
}

/// Run `command` in `cwd`, wait at most `timeout`. Anything the command left running is killed with it.
pub fn run_check(command: &str, cwd: &Path, timeout: Duration) -> CheckResult {
    let started = Instant::now();
    let failed = |e: String| CheckResult { exit_code: None, timed_out: false, duration: started.elapsed(), output_tail: e };
    let job = match ccx_proc::JobObject::new_kill_on_close() {
        Ok(j) => j,
        Err(e) => return failed(format!("could not create a job object: {e}")),
    };
    // cmd.exe cannot start in a verbatim (`\\?\`) folder and silently falls back to the Windows directory.
    let plain = cwd.to_string_lossy();
    let cwd: &Path = plain.strip_prefix(r"\\?\").map(Path::new).unwrap_or(cwd);
    let mut cmd = Command::new("cmd.exe");
    // `/s` + one quoted argument: cmd strips the outer quotes and runs the rest verbatim.
    cmd.raw_arg("/d /s /c")
        .raw_arg(format!("\"{command}\""))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(ccx_proc::SPAWN_FLAGS);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return failed(format!("could not start `{command}` in {}: {e}", cwd.display())),
    };
    if let Err(e) = job.assign(&child) {
        let _ = child.kill();
        return failed(format!("could not assign the check to a job object: {e}"));
    }

    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as _)]
        .into_iter()
        .flatten()
        .map(|mut r| {
            let buf = buf.clone();
            std::thread::spawn(move || {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = r.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut b = buf.lock().unwrap_or_else(|p| p.into_inner());
                    b.extend_from_slice(&chunk[..n]);
                    if b.len() > BUFFER_BYTES {
                        let cut = b.len() - BUFFER_BYTES;
                        b.drain(..cut);
                    }
                }
            })
        })
        .collect();

    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if started.elapsed() >= timeout => {
                timed_out = true;
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => break None,
        }
    };
    // Kills a timed-out tree, and anything a finished check left behind (which would also hold the pipes open).
    job.terminate();
    let _ = child.wait();
    for r in readers {
        let _ = r.join();
    }
    let bytes = buf.lock().unwrap_or_else(|p| p.into_inner()).clone();
    CheckResult { exit_code, timed_out, duration: started.elapsed(), output_tail: tail(&String::from_utf8_lossy(&bytes)) }
}

/// The last [`TAIL_LINES`] lines, capped at [`TAIL_CHARS`], with a marker when something was cut.
pub fn tail(s: &str) -> String {
    let s = s.trim_end();
    let lines: Vec<&str> = s.lines().collect();
    let skip = lines.len().saturating_sub(TAIL_LINES);
    let mut out = lines[skip..].join("\n");
    let mut cut = skip > 0;
    if out.chars().count() > TAIL_CHARS {
        let drop = out.chars().count() - TAIL_CHARS;
        out = out.chars().skip(drop).collect();
        cut = true;
    }
    if cut {
        out.insert_str(0, "… (earlier output cut)\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here() -> std::path::PathBuf {
        std::env::current_dir().unwrap()
    }

    #[test]
    fn passing_and_failing_commands() {
        let ok = run_check("echo hello && echo oops 1>&2", &here(), Duration::from_secs(20));
        assert!(ok.passed(), "{ok:?}");
        assert!(ok.output_tail.contains("hello") && ok.output_tail.contains("oops"), "{ok:?}");
        let bad = run_check("echo failing & exit 3", &here(), Duration::from_secs(20));
        assert_eq!(bad.exit_code, Some(3));
        assert_eq!(bad.status_text(), "exit 3");
        assert!(!bad.passed());
    }

    #[test]
    fn timeout_kills_the_tree() {
        let t0 = Instant::now();
        let r = run_check("ping -n 30 127.0.0.1 > nul", &here(), Duration::from_millis(300));
        assert!(r.timed_out && !r.passed());
        assert!(t0.elapsed() < Duration::from_secs(10), "returned after {:?}", t0.elapsed());
    }

    #[test]
    fn missing_folder_does_not_start() {
        let r = run_check("echo x", Path::new(r"C:\definitely\not\here"), Duration::from_secs(5));
        assert_eq!(r.exit_code, None);
        assert_eq!(r.status_text(), "could not start");
    }

    #[test]
    fn tail_keeps_the_end() {
        let s: String = (0..300).map(|i| format!("line {i}\n")).collect();
        let t = tail(&s);
        assert!(t.starts_with("… (earlier output cut)"));
        assert!(t.ends_with("line 299") && !t.contains("line 99\n"));
        assert_eq!(tail("a\nb\n"), "a\nb");
    }
}
