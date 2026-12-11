//! One headless `claude` in stream-json both ways, and what its events say it used and did.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::time::Instant;

use ccx_proc::{spawn_hidden, ChildProcess, SpawnSpec};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// What a run may do without asking: `cargo`, local `git`, and the read-only commands their output is piped through
/// (a pipeline is refused if any part of it is). Anything else is refused (nobody is there to answer) and counted.
/// Edits inside the sandbox come from `acceptEdits`.
const ALLOWED: &str = "Bash(cargo:*),Bash(git add:*),Bash(git commit:*),Bash(git status:*),Bash(git diff:*),Bash(git log:*),Bash(git show:*),Bash(git rev-list:*),\
Bash(rtk cargo:*),Bash(rtk git add:*),Bash(rtk git commit:*),Bash(rtk git status:*),Bash(rtk git diff:*),Bash(rtk git log:*),Bash(rtk git show:*),Bash(rtk git rev-list:*),\
Bash(grep:*),Bash(rtk grep:*),Bash(head:*),Bash(tail:*),Bash(cut:*),Bash(wc:*),Bash(rtk wc:*),Bash(cat:*),Bash(rtk read:*),Bash(ls:*),Bash(rtk ls:*),Bash(file:*)";

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ToolUse {
    pub name: String,
    pub input: Value,
}

impl ToolUse {
    pub fn command(&self) -> Option<&str> {
        matches!(self.name.as_str(), "Bash" | "PowerShell").then(|| self.input["command"].as_str()).flatten()
    }
}

/// Everything read from one process.
#[derive(Default, Debug)]
pub struct Log {
    pub tokens: Tokens,
    pub cost_usd: f64,
    pub turns: u64,
    /// Calls refused for want of permission: the command, or the tool's name.
    pub refused: Vec<String>,
    /// Context carried by the latest response of the session itself (sub-agents have their own).
    pub context: u64,
    pub max_context: u64,
    pub tools: Vec<ToolUse>,
    pub last_text: String,
    pub model: String,
}

impl Log {
    /// Take one event; the result's text or error when it ends a turn.
    pub fn read(&mut self, e: &Value) -> Option<Result<String, String>> {
        match e["type"].as_str()? {
            "system" if e["subtype"] == "init" => self.model = e["model"].as_str().unwrap_or_default().to_owned(),
            "assistant" => {
                let own = e["parent_tool_use_id"].is_null();
                for b in e["message"]["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("tool_use") => self.tools.push(ToolUse { name: b["name"].as_str().unwrap_or_default().to_owned(), input: b["input"].clone() }),
                        Some("text") if own => self.last_text = b["text"].as_str().unwrap_or_default().to_owned(),
                        _ => {}
                    }
                }
                let u = &e["message"]["usage"];
                let context = ["input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"].iter().filter_map(|k| u[*k].as_u64()).sum();
                if own && context > 0 {
                    self.context = context;
                    self.max_context = self.max_context.max(context);
                }
            }
            "result" => {
                // `modelUsage` and the cost are running totals for the process and include compaction and sub-agents;
                // `usage` covers one turn and does not.
                let mut t = Tokens::default();
                for m in e["modelUsage"].as_object().into_iter().flat_map(|o| o.values()) {
                    t.input += m["inputTokens"].as_u64().unwrap_or(0);
                    t.output += m["outputTokens"].as_u64().unwrap_or(0);
                    t.cache_read += m["cacheReadInputTokens"].as_u64().unwrap_or(0);
                    t.cache_write += m["cacheCreationInputTokens"].as_u64().unwrap_or(0);
                }
                self.tokens = t;
                self.cost_usd = e["total_cost_usd"].as_f64().unwrap_or(self.cost_usd);
                self.turns += e["num_turns"].as_u64().unwrap_or(0);
                for d in e["permission_denials"].as_array().into_iter().flatten() {
                    let what = d["tool_input"]["command"].as_str().or(d["tool_name"].as_str()).unwrap_or("unknown");
                    self.refused.push(what.to_owned());
                }
                let text = e["result"].as_str().unwrap_or_default().to_owned();
                if e["is_error"] == true {
                    let why = if text.is_empty() { e["subtype"].as_str().unwrap_or("error").to_owned() } else { text };
                    return Some(Err(why));
                }
                return Some(Ok(text));
            }
            _ => {}
        }
        None
    }
}

/// How `claude` is started: directly, or as a stored account through `cswap run`, which leaves the active one alone.
pub struct Launch {
    pub claude: PathBuf,
    /// `cswap` and the account number.
    pub pin: Option<(PathBuf, u32)>,
}

impl Launch {
    /// The command up to where `claude`'s own arguments go; the same wrapper arguments as `ccx_session`'s pin.
    pub fn spec(&self) -> SpawnSpec {
        match &self.pin {
            Some((cswap, n)) => SpawnSpec::new(cswap.clone()).args(["run", &n.to_string(), "--require-session", "--share-history", "--"]),
            None => SpawnSpec::new(self.claude.clone()),
        }
    }
}

pub struct Spec<'a> {
    pub launch: &'a Launch,
    pub cwd: &'a Path,
    pub target: &'a Path,
    pub model: Option<&'a str>,
    pub args: &'a [String],
    pub env: &'a [(String, String)],
}

pub struct Session {
    child: ChildProcess,
    events: Receiver<Value>,
    pub log: Log,
}

/// Variables of the session that started the benchmark, which would change how the child behaves.
fn inherited() -> impl Iterator<Item = std::ffi::OsString> {
    std::env::vars_os().map(|(k, _)| k).filter(|k| {
        let k = k.to_string_lossy().to_ascii_uppercase();
        k == "CLAUDECODE" || k == "AI_AGENT" || k.starts_with("CLAUDE_CODE_") || k.starts_with("CCX_")
    })
}

impl Session {
    pub fn start(s: &Spec) -> Result<Session, String> {
        let mut spec = s
            .launch
            .spec()
            .cwd(s.cwd)
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence"])
            // The CLI asks about a PowerShell pipeline into `Select-String` whatever the rules say (2.1.341), so a run
            // could never filter its test output; with Bash alone it can.
            .args(["--permission-mode", "acceptEdits", "--allowedTools", ALLOWED, "--disallowedTools", "PowerShell"]);
        if let Some(m) = s.model {
            spec = spec.args(["--model", m]);
        }
        spec = spec.args(s.args).env("CARGO_TARGET_DIR", s.target.as_os_str());
        for (k, v) in s.env {
            spec = spec.env(k, v);
        }
        spec.env_remove = inherited().collect();
        let mut child = spawn_hidden(&spec).map_err(|e| format!("starting claude: {e}"))?;
        let out = child.stdout.take().ok_or("no stdout")?;
        let mut err = child.stderr.take().ok_or("no stderr")?;
        std::thread::spawn(move || std::io::copy(&mut err, &mut std::io::sink()));
        let (tx, events) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                if let Ok(v) = serde_json::from_slice(&line) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Session { child, events, log: Log::default() })
    }

    /// Send one message and wait for its result.
    pub fn turn(&mut self, text: &str, deadline: Instant) -> Result<String, String> {
        let line = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}});
        let stdin = self.child.stdin.as_mut().ok_or("stdin closed")?;
        writeln!(stdin, "{line}").and_then(|()| stdin.flush()).map_err(|e| format!("claude stopped reading: {e}"))?;
        loop {
            match self.events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(e) => {
                    if let Some(done) = self.log.read(&e) {
                        return done;
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Err(TIME_LIMIT.into()),
                Err(RecvTimeoutError::Disconnected) => return Err("claude exited without a result".into()),
            }
        }
    }

    pub fn close(mut self) -> Log {
        self.child.kill_tree();
        self.log
    }
}

pub const TIME_LIMIT: &str = "time limit";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_account_goes_through_cswap_run_without_switching() {
        let mut l = Launch { claude: "claude".into(), pin: None };
        assert!(l.spec().args.is_empty());
        l.pin = Some(("cswap".into(), 2));
        let s = l.spec();
        assert_eq!(s.program, PathBuf::from("cswap"));
        assert_eq!(s.args, ["run", "2", "--require-session", "--share-history", "--"]);
    }

    #[test]
    fn usage_is_the_process_total_and_context_ignores_sub_agents() {
        let mut log = Log::default();
        let say = |parent: Value, read: u64| json!({"type":"assistant","parent_tool_use_id":parent,"message":{"usage":{"input_tokens":2,"cache_read_input_tokens":read},"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}});
        assert!(log.read(&say(Value::Null, 100)).is_none());
        assert!(log.read(&say(json!("toolu_1"), 9000)).is_none());
        let result = |n: u64| json!({"type":"result","is_error":false,"result":"ok","num_turns":2,"total_cost_usd":0.5,"permission_denials":[{"tool_name":"Bash","tool_input":{"command":"git push"}}],
            "modelUsage":{"a":{"inputTokens":n,"outputTokens":1,"cacheReadInputTokens":3,"cacheCreationInputTokens":4},"b":{"inputTokens":1}}});
        assert_eq!(log.read(&result(10)), Some(Ok("ok".into())));
        log.read(&result(20));
        assert_eq!(log.tokens, Tokens { input: 21, output: 1, cache_read: 3, cache_write: 4 });
        assert_eq!((log.context, log.max_context, log.turns, log.refused.len(), log.tools.len()), (102, 102, 4, 2, 2));
        assert_eq!(log.refused[0], "git push");
        assert_eq!(log.tools[0].command(), Some("cargo test"));
        assert_eq!(log.read(&json!({"type":"result","is_error":true,"result":"usage limit"})), Some(Err("usage limit".into())));
    }
}
