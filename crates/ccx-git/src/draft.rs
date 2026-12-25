//! "Draft with Claude" or "Draft with ChatGPT" for a commit message (X2b): one short run of the session's own agent with
//! no tools and no saved session, fed only the diff of the selected files. The result is shown in the confirmation box
//! for the user to edit; nothing is committed by this. Costs a few thousand tokens at most (the diff is capped).

use ccx_proc::SpawnSpec;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The CLI that writes the message.
#[derive(Debug, Clone)]
pub enum Drafter {
    /// `claude -p` with every tool off and a budget cap.
    Claude { program: PathBuf, model: String },
    /// `codex exec`: read-only, not saved, without the user's `config.toml` (its MCP servers would start for one line of
    /// text). `home` is the login's `CODEX_HOME`, `None` for Codex's own.
    Codex { program: PathBuf, home: Option<PathBuf>, model: Option<String>, effort: Option<String> },
}

impl Drafter {
    fn cli(&self) -> &'static str {
        match self {
            Drafter::Claude { .. } => "claude",
            Drafter::Codex { .. } => "codex",
        }
    }

    fn spec(&self) -> SpawnSpec {
        match self {
            Drafter::Claude { program, model } => SpawnSpec::new(program).args(["-p", "--tools", "", "--strict-mcp-config", "--no-session-persistence", "--model", model, "--max-budget-usd", "0.10"]),
            Drafter::Codex { program, home, model, effort } => {
                let mut s = SpawnSpec::new(program).arg("exec");
                if let Some(m) = model {
                    s = s.args(["-m", m.as_str()]);
                }
                if let Some(e) = effort {
                    s = s.arg("-c").arg(format!("model_reasoning_effort=\"{e}\""));
                }
                s = s.args(["--ephemeral", "--ignore-user-config", "--skip-git-repo-check", "-s", "read-only", "-"]);
                match home {
                    Some(h) => s.env("CODEX_HOME", h),
                    None => s,
                }
            }
        }
    }
}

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

/// Run the agent (blocking; call off the UI thread); both print the message alone on stdout. `cwd` should be a neutral
/// folder so the project's own context is not loaded for a one-line message.
pub fn run(by: &Drafter, cwd: &Path, diff: &str, timeout: Duration) -> Result<String, String> {
    let _ = std::fs::create_dir_all(cwd);
    let mut child = ccx_proc::spawn_hidden(&by.spec().cwd(cwd)).map_err(|e| format!("could not start {}: {e}", by.cli()))?;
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
    fn codex_drafts_read_only_unsaved_and_without_the_users_config() {
        let line = |d: Drafter| {
            let c = d.spec().command();
            let env: Vec<String> = c.get_envs().filter(|(k, _)| *k == "CODEX_HOME").filter_map(|(_, v)| Some(v?.to_string_lossy().into_owned())).collect();
            (c.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "), env)
        };
        let codex = |home: Option<&str>, model: Option<&str>, effort: Option<&str>| Drafter::Codex { program: "codex".into(), home: home.map(Into::into), model: model.map(Into::into), effort: effort.map(Into::into) };
        let (args, env) = line(codex(Some("D:/two"), Some("gpt-mock"), Some("low")));
        assert_eq!(args, "exec -m gpt-mock -c model_reasoning_effort=\"low\" --ephemeral --ignore-user-config --skip-git-repo-check -s read-only -");
        assert_eq!(env, ["D:/two"]);
        let (args, env) = line(codex(None, None, None));
        assert_eq!(args, "exec --ephemeral --ignore-user-config --skip-git-repo-check -s read-only -");
        assert!(env.is_empty());
        assert!(line(Drafter::Claude { program: "claude".into(), model: "haiku".into() }).0.starts_with("-p --tools  --strict-mcp-config --no-session-persistence --model haiku"));
    }

    #[test]
    fn prompt_wraps_the_diff() {
        let p = prompt("+x");
        assert!(p.contains("<diff>\n+x\n</diff>") && p.contains("72 characters"));
    }
}
