//! Saved Codex threads through `codex app-server` (`thread/list`, `thread/read`), not by reading `~/.codex`. Each call
//! starts a short-lived hidden process, asks once and ends it, so it blocks: call it from a worker thread.

use ccx_proc::{spawn_hidden, SpawnSpec};
use ccx_proto::codex::{out, parse_thread_list, thread_entries, ThreadEntry, ThreadSummary, Translator};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);

fn other(msg: impl Into<String>) -> std::io::Error {
    std::io::Error::other(msg.into())
}

/// Handshake, then one request (built from its id); the request's result. The process is always ended.
fn call(program: &Path, request: impl FnOnce(u64) -> String) -> std::io::Result<Value> {
    call_spec(&SpawnSpec::new(program).arg("app-server"), request)
}

/// [`call`] for a process the caller has set up (arguments, working folder, environment).
pub(crate) fn call_spec(spec: &SpawnSpec, request: impl FnOnce(u64) -> String) -> std::io::Result<Value> {
    let mut child = spawn_hidden(spec)?;
    let result = (|| {
        let mut stdin = child.stdin.take().ok_or_else(|| other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| other("no stdout"))?;
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = Instant::now() + TIMEOUT;
        let mut tr = Translator::new();
        let mut wait_for = |id: u64| -> std::io::Result<Value> {
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let line = rx.recv_timeout(left).map_err(|_| other("codex did not answer in time"))?;
                let Ok(Some(inbound)) = tr.feed(&line) else { continue };
                if let Some(r) = inbound.response.filter(|r| r.id == id) {
                    return r.result.map_err(|m| other(format!("codex: {m}")));
                }
            }
        };
        writeln!(stdin, "{}", out::initialize(1, "ccx", env!("CARGO_PKG_VERSION")))?;
        stdin.flush()?;
        wait_for(1)?;
        writeln!(stdin, "{}\n{}", out::initialized(), request(2))?;
        stdin.flush()?;
        wait_for(2)
    })();
    child.kill_tree();
    let _ = child.wait();
    result
}

/// The most recent threads (newest first), those started in `cwd` when it is given.
pub fn list_threads(program: &Path, cwd: Option<&Path>, limit: u32) -> std::io::Result<Vec<ThreadSummary>> {
    Ok(list_threads_page(program, cwd, limit, None, None)?.0)
}

/// One page of threads and the cursor of the next (`None` at the end). `cursor` continues a previous page; `search`
/// keeps the threads whose title contains it (the server filters, so a search needs no local index).
pub fn list_threads_page(program: &Path, cwd: Option<&Path>, limit: u32, cursor: Option<&str>, search: Option<&str>) -> std::io::Result<(Vec<ThreadSummary>, Option<String>)> {
    let cwd = cwd.map(|c| c.to_string_lossy().into_owned());
    let result = call(program, |id| out::thread_list_page(id, cwd.as_deref(), limit, cursor, search))?;
    Ok(parse_thread_list(&result))
}

/// The models this Codex login can use, the account's default flagged.
pub fn list_models(program: &Path) -> std::io::Result<Vec<ccx_proto::codex::CodexModel>> {
    Ok(ccx_proto::codex::parse_model_list(&call(program, out::model_list)?))
}

/// A saved thread's items in order.
pub fn read_thread(program: &Path, thread: &str) -> std::io::Result<Vec<ThreadEntry>> {
    Ok(thread_entries(&call(program, |id| out::thread_read(id, thread))?))
}
