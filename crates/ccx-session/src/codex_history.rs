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

/// A handshaken `codex app-server` kept for later history calls, so only the first one pays the ~0.4-1 s start.
struct Server {
    program: std::path::PathBuf,
    child: ccx_proc::ChildProcess,
    stdin: std::process::ChildStdin,
    rx: mpsc::Receiver<String>,
    tr: Translator,
    next_id: u64,
}

static SERVER: std::sync::Mutex<Option<Server>> = std::sync::Mutex::new(None);

impl Server {
    fn start(program: &Path) -> std::io::Result<Server> {
        let mut child = spawn_hidden(&SpawnSpec::new(program).arg("app-server"))?;
        let stdin = child.stdin.take().ok_or_else(|| other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| other("no stdout"))?;
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut s = Server { program: program.to_path_buf(), child, stdin, rx, tr: Translator::new(), next_id: 2 };
        writeln!(s.stdin, "{}", out::initialize(1, "ccx", env!("CARGO_PKG_VERSION")))?;
        s.stdin.flush()?;
        s.wait_for(1, Instant::now() + TIMEOUT)?;
        writeln!(s.stdin, "{}", out::initialized())?;
        s.stdin.flush()?;
        Ok(s)
    }

    fn wait_for(&mut self, id: u64, deadline: Instant) -> std::io::Result<Value> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.rx.recv_timeout(left).map_err(|_| other("codex did not answer in time"))?;
            let Ok(Some(inbound)) = self.tr.feed(&line) else { continue };
            if let Some(r) = inbound.response.filter(|r| r.id == id) {
                return r.result.map_err(|m| other(format!("codex: {m}")));
            }
        }
    }

    fn ask(&mut self, request: impl FnOnce(u64) -> String) -> std::io::Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(self.stdin, "{}", request(id))?;
        self.stdin.flush()?;
        self.wait_for(id, Instant::now() + TIMEOUT)
    }
}

/// One request (built from its id) on the kept server, started on first use; the request's result. A failed call
/// drops the server, so the next one starts fresh. It ends with the app (the process dies with its job object).
fn call(program: &Path, request: impl FnOnce(u64) -> String) -> std::io::Result<Value> {
    let mut slot = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_mut().is_some_and(|s| s.program != program || s.child.try_wait().ok().flatten().is_some()) {
        *slot = None;
    }
    if slot.is_none() {
        *slot = Some(Server::start(program)?);
    }
    let result = slot.as_mut().expect("just started").ask(request);
    if result.is_err() {
        *slot = None;
    }
    result
}

/// Start the kept server ahead of the first history call (blocks: call from a worker thread).
pub fn warm(program: &Path) {
    let _ = call(program, |id| out::thread_list_page(id, None, 1, None, None));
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
