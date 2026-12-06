//! "Draft with Claude" for a commit message (X2b): one small `claude -p` run with no tools and no saved session,
//! fed only the diff of the selected files. The result is shown in the confirmation box for the user to edit; nothing
//! is committed by this. Costs a few thousand tokens at most (the diff is capped), on a small model.

use ccx_proc::SpawnSpec;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

/// The prompt sent on stdin.
pub fn prompt(diff: &str) -> String {
    format!(
        "Write a git commit message for the change below. Reply with the message only: a subject line of at most 72 characters in the imperative mood, then if needed a blank line and a short body. No quotes, no code fences, no preamble.\n\n<diff>\n{diff}\n</diff>\n"
    )
}

/// Turn the model's reply into a message: fences and a `Commit message:` lead-in removed, surrounding quotes stripped.
/// `None` when nothing usable is left.
pub fn clean(reply: &str) -> Option<String> {
    let lines: Vec<&str> = reply.lines().filter(|l| !l.trim_start().starts_with("```")).collect();
    let mut text = lines.join("\n").trim().to_owned();
    let lower = text.to_lowercase();
    for lead in ["commit message:", "message:"] {
        if lower.starts_with(lead) {
            text = text[lead.len()..].trim().to_owned();
            break;
        }
    }
    let q = |c: char| c == '"' || c == '\'' || c == '`';
    let (first, rest) = text.split_once('\n').unwrap_or((text.as_str(), ""));
    let text = if rest.is_empty() { first.trim().trim_matches(q).trim().to_owned() } else { format!("{}\n{rest}", first.trim().trim_matches(q).trim()) };
    (!text.is_empty()).then_some(text)
}

/// Run `claude` (blocking; call off the UI thread). `cwd` should be a neutral folder so the project's own context is
/// not loaded for a one-line message.
pub fn run(claude: &Path, cwd: &Path, model: &str, diff: &str, timeout: Duration) -> Result<String, String> {
    let _ = std::fs::create_dir_all(cwd);
    let spec = SpawnSpec::new(claude).args(["-p", "--tools", "", "--no-session-persistence", "--model", model, "--max-budget-usd", "0.10"]).cwd(cwd);
    let mut child = ccx_proc::spawn_hidden(&spec).map_err(|e| format!("could not start claude: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let p = prompt(diff);
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(p.as_bytes());
    });
    let mut out = child.stdout.take().ok_or("no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let mut err = child.stderr.take().ok_or("no stderr")?;
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > timeout => {
                child.kill_tree();
                return Err(format!("drafting took longer than {} s and was stopped", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let _ = writer.join();
    let stdout = reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    clean(&stdout).ok_or_else(|| {
        let tail = stderr.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("no reply");
        format!("no message drafted: {tail}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_strips_fences_quotes_and_lead_in() {
        assert_eq!(clean("```\nFix the bug\n```\n").as_deref(), Some("Fix the bug"));
        assert_eq!(clean("Commit message: \"Add push\"\n\nBody line").as_deref(), Some("Add push\n\nBody line"));
        assert_eq!(clean("  \n ").as_deref(), None);
        assert_eq!(clean("```\n```").as_deref(), None);
    }

    #[test]
    fn prompt_wraps_the_diff() {
        let p = prompt("+x");
        assert!(p.contains("<diff>\n+x\n</diff>") && p.contains("72 characters"));
    }
}
