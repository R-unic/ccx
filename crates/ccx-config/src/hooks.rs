//! Hook editing (X6b): add and remove entries of the settings-file `hooks` subtree, and a dry run against a sample
//! payload. Hooks run arbitrary commands, so callers show the full command and ask before calling [`add`] or [`dry_run`].

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::writer::{self, Error};

/// Events the CLI documents for settings-file hooks.
pub const EVENTS: [&str; 9] = ["PreToolUse", "PostToolUse", "UserPromptSubmit", "Notification", "Stop", "SubagentStop", "PreCompact", "SessionStart", "SessionEnd"];

/// Events whose `matcher` selects a tool name.
fn takes_matcher(event: &str) -> bool {
    matches!(event, "PreToolUse" | "PostToolUse")
}

/// Check a hook before writing it. The matcher is a tool name, `A|B`, or a regex-ish name; `*` or empty = all.
pub fn validate(event: &str, matcher: &str, command: &str) -> Result<(), String> {
    if !EVENTS.contains(&event) {
        return Err(format!("\"{event}\" is not a hook event. Use one of: {}.", EVENTS.join(", ")));
    }
    if command.trim().is_empty() {
        return Err("The command is empty.".into());
    }
    if command.contains('\n') {
        return Err("Put the hook in a script file: a command with line breaks is hard to read back.".into());
    }
    if !matcher.is_empty() && !takes_matcher(event) {
        return Err(format!("{event} hooks have no matcher; leave it empty."));
    }
    Ok(())
}

fn events_obj<'a>(m: &'a mut serde_json::Map<String, Value>) -> Result<&'a mut serde_json::Map<String, Value>, Error> {
    m.entry("hooks").or_insert_with(|| json!({})).as_object_mut().ok_or_else(|| Error::Rejected("`hooks` in this file is not an object; fix it by hand.".into()))
}

/// Add a command hook. Adding the same one twice changes nothing. Returns whether the file changed.
pub fn add(file: &Path, backups: Option<&Path>, event: &str, matcher: &str, command: &str) -> Result<bool, Error> {
    validate(event, matcher, command).map_err(Error::Rejected)?;
    let (matcher, command) = (matcher.trim(), command.trim());
    writer::edit(file, backups, |m| {
        let groups = events_obj(m)?.entry(event).or_insert_with(|| json!([])).as_array_mut().ok_or_else(|| Error::Rejected(format!("`hooks.{event}` is not a list; fix it by hand.")))?;
        let same = |g: &Value| g.get("matcher").and_then(Value::as_str).unwrap_or("") == matcher;
        let hook = json!({"type": "command", "command": command});
        match groups.iter_mut().find(|g| same(g)) {
            Some(g) => {
                let list = g.get_mut("hooks").and_then(Value::as_array_mut).ok_or_else(|| Error::Rejected("a hook group has no `hooks` list; fix it by hand.".into()))?;
                if !list.iter().any(|h| h.get("command").and_then(Value::as_str) == Some(command)) {
                    list.push(hook);
                }
            }
            None => {
                let mut g = serde_json::Map::new();
                if !matcher.is_empty() {
                    g.insert("matcher".into(), json!(matcher));
                }
                g.insert("hooks".into(), json!([hook]));
                groups.push(Value::Object(g));
            }
        }
        Ok(())
    })
    .map(|(_, c)| c)
}

/// Remove the hook with this exact command (under this event and matcher), pruning groups and events left empty.
pub fn remove(file: &Path, backups: Option<&Path>, event: &str, matcher: &str, command: &str) -> Result<bool, Error> {
    writer::edit(file, backups, |m| {
        let Some(events) = m.get_mut("hooks").and_then(Value::as_object_mut) else { return Ok(()) };
        if let Some(groups) = events.get_mut(event).and_then(Value::as_array_mut) {
            for g in groups.iter_mut().filter(|g| g.get("matcher").and_then(Value::as_str).unwrap_or("") == matcher) {
                if let Some(list) = g.get_mut("hooks").and_then(Value::as_array_mut) {
                    list.retain(|h| h.get("command").and_then(Value::as_str) != Some(command));
                }
            }
            groups.retain(|g| g.get("hooks").and_then(Value::as_array).is_none_or(|l| !l.is_empty()));
            if groups.is_empty() {
                events.shift_remove(event);
            }
        }
        if events.is_empty() {
            m.shift_remove("hooks");
        }
        Ok(())
    })
    .map(|(_, c)| c)
}

/// A sample payload for a dry run, shaped like what the CLI sends on stdin.
pub fn sample_payload(event: &str, matcher: &str, cwd: &str) -> Value {
    let tool = if matcher.is_empty() || matcher == "*" { "Bash" } else { matcher.split('|').next().unwrap_or("Bash") };
    let mut v = json!({"session_id": "dry-run", "transcript_path": "", "cwd": cwd, "hook_event_name": event});
    let o = v.as_object_mut().unwrap();
    match event {
        "PreToolUse" | "PostToolUse" => {
            o.insert("tool_name".into(), json!(tool));
            o.insert("tool_input".into(), json!({"command": "echo hello"}));
            if event == "PostToolUse" {
                o.insert("tool_response".into(), json!({"output": "hello"}));
            }
        }
        "UserPromptSubmit" => {
            o.insert("prompt".into(), json!("sample prompt"));
        }
        "Notification" => {
            o.insert("message".into(), json!("sample notification"));
        }
        _ => {}
    }
    v
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRun {
    /// `None` = killed after the timeout.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

fn shell() -> Command {
    if cfg!(windows) {
        // Hooks run through a POSIX shell on Windows too (Git Bash); fall back to cmd. Git's own bash comes first: the
        // `bash` on PATH can be the WSL launcher, which starts but exits 1 without a distro (and runs Linux with one).
        // A candidate counts only if `--version` succeeds, not merely if it starts.
        let git = ["ProgramFiles", "ProgramW6432"].iter().filter_map(|v| std::env::var_os(v)).map(|p| std::path::PathBuf::from(p).join("Git").join("bin").join("bash.exe"));
        for bash in git.filter(|p| p.is_file()).chain(std::iter::once("bash".into())) {
            if Command::new(&bash).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) {
                let mut c = Command::new(&bash);
                c.arg("-c");
                return c;
            }
        }
        let mut c = Command::new("cmd");
        c.arg("/C");
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c");
        c
    }
}

/// Run `command` with `payload` on stdin in `cwd`, killing it and everything it started after `timeout`. Nothing it
/// started outlives the call. The caller has asked the user first.
pub fn dry_run(command: &str, payload: &Value, cwd: &Path, timeout: Duration) -> std::io::Result<DryRun> {
    let mut c = shell();
    c.arg(command).current_dir(cwd).env("CLAUDE_PROJECT_DIR", cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, ccx_proc::CREATE_NO_WINDOW);
    let mut child = c.spawn()?;
    // Killing only the shell leaves what it started running, holding the pipes open until it ends by itself.
    let job = ccx_proc::JobObject::new_kill_on_close().and_then(|j| j.assign(&child).map(|()| j));
    let job = match job {
        Ok(j) => j,
        Err(e) => {
            let _ = child.kill();
            return Err(e);
        }
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(payload.to_string().as_bytes());
    }
    let (out, err) = (child.stdout.take(), child.stderr.take());
    fn read<R: std::io::Read + Send + 'static>(r: Option<R>) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut s);
            }
            String::from_utf8_lossy(&s).into_owned()
        })
    }
    let (ho, he) = (read(out), read(err));
    let start = Instant::now();
    let mut exited = None;
    loop {
        if exited.is_none() {
            exited = child.try_wait()?;
        }
        // The shell may be gone while a child of it still writes: that counts against the same timeout.
        if (exited.is_some() && ho.is_finished() && he.is_finished()) || start.elapsed() > timeout {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    job.terminate();
    let _ = child.wait();
    let code = exited.and_then(|s| s.code());
    Ok(DryRun { code, stdout: ho.join().unwrap_or_default(), stderr: he.join().unwrap_or_default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_group_dedupe_remove_and_prune() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("s.json");
        std::fs::write(&f, r#"{"model":"x","hooks":{"Stop":[{"hooks":[{"type":"command","command":"keep"}]}]}}"#).unwrap();
        assert!(add(&f, None, "PreToolUse", "Bash", "rtk hook").unwrap());
        assert!(!add(&f, None, "PreToolUse", "Bash", "rtk hook").unwrap());
        assert!(add(&f, None, "PreToolUse", "Bash", "second").unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"].as_array().unwrap().len(), 2);
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(v["model"], "x");
        assert!(remove(&f, None, "PreToolUse", "Bash", "rtk hook").unwrap());
        assert!(remove(&f, None, "PreToolUse", "Bash", "second").unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert!(v["hooks"].get("PreToolUse").is_none());
        assert!(remove(&f, None, "Stop", "", "keep").unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert!(v.get("hooks").is_none() && v["model"] == "x");
    }

    #[test]
    fn validation() {
        assert!(validate("Nope", "", "x").is_err());
        assert!(validate("Stop", "", " ").is_err());
        assert!(validate("Stop", "Bash", "x").is_err());
        assert!(validate("PreToolUse", "Bash|Edit", "x").is_ok());
        assert!(validate("Stop", "", "a\nb").is_err());
        assert!(add(Path::new("unused"), None, "Nope", "", "x").is_err());
    }

    #[test]
    fn dry_run_feeds_payload_and_reports_exit() {
        let d = tempfile::tempdir().unwrap();
        let p = sample_payload("PreToolUse", "Bash", "/p");
        let cmd = "cat; exit 3";
        let r = dry_run(cmd, &p, d.path(), Duration::from_secs(10)).unwrap();
        // cmd or bash, the payload reaches stdin and the exit code is reported
        assert!(r.stdout.contains("PreToolUse"), "{r:?}");
        assert_eq!(r.code, Some(3), "{r:?}");
    }

    #[test]
    fn a_dry_run_past_its_timeout_ends_what_the_command_started() {
        let d = tempfile::tempdir().unwrap();
        // Each child leaves a file if it is still alive when the call returns late: no clock to be wrong under load.
        let r = dry_run("sh -c 'sleep 8; echo x > left'; echo late", &json!({}), d.path(), Duration::from_millis(300)).unwrap();
        assert_eq!((r.code, r.stdout.as_str()), (None, ""));
        // The shell exits at once and its child holds the pipes: the same timeout ends that.
        let r = dry_run("(sleep 8; echo x > behind) & echo hi", &json!({}), d.path(), Duration::from_secs(2)).unwrap();
        assert_eq!((r.code, r.stdout.as_str()), (Some(0), "hi\n"));
        assert!(!d.path().join("left").exists() && !d.path().join("behind").exists(), "waited for a child");
    }
}
