//! Saved Codex threads through `codex app-server` (`thread/list`, `thread/read`), not by reading `~/.codex`. Each call
//! starts a short-lived hidden process, asks once and ends it, so it blocks: call it from a worker thread.

use ccx_proc::{spawn_hidden, SpawnSpec};
use ccx_proto::codex::{account_info, out, parse_search, parse_thread_list, rate_limits_result, thread_turns, AccountInfo, SearchHit, ThreadEntry, ThreadSummary, ThreadTurn, Translator};
use ccx_proto::RateLimit;
use serde_json::Value;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);

fn other(msg: impl Into<String>) -> std::io::Error {
    std::io::Error::other(msg.into())
}

/// Why no line came: the deadline passed, or Codex closed its output.
fn no_answer(e: mpsc::RecvTimeoutError) -> std::io::Error {
    match e {
        mpsc::RecvTimeoutError::Timeout => std::io::Error::new(ErrorKind::TimedOut, "codex did not answer in time"),
        mpsc::RecvTimeoutError::Disconnected => std::io::Error::new(ErrorKind::UnexpectedEof, "codex ended before answering"),
    }
}

/// Read what Codex writes to stderr: left unread, a full pipe blocks it and it stops answering.
fn drain(stderr: Option<std::process::ChildStderr>) {
    if let Some(s) = stderr {
        std::thread::spawn(move || {
            for line in BufReader::new(s).split(b'\n').map_while(Result::ok) {
                ccx_log::debug!("codex stderr: {}", ccx_log::clip(&String::from_utf8_lossy(&line), 300));
            }
        });
    }
}

/// Which Codex to ask: its program, and the folder holding its login and threads (`CODEX_HOME`; `None` = `~/.codex`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Codex {
    pub program: PathBuf,
    pub home: Option<PathBuf>,
}

impl Codex {
    /// The program with that home set, no arguments yet.
    pub fn spec(&self) -> SpawnSpec {
        let s = SpawnSpec::new(&self.program);
        match &self.home {
            Some(h) => s.env("CODEX_HOME", h),
            None => s,
        }
    }
}

impl<P: Into<PathBuf>> From<P> for Codex {
    fn from(program: P) -> Self {
        Codex { program: program.into(), home: None }
    }
}

/// A handshaken `codex app-server` kept for later history calls, so only the first one pays the ~0.4-1 s start.
struct Server {
    child: ccx_proc::ChildProcess,
    stdin: std::process::ChildStdin,
    rx: mpsc::Receiver<String>,
    tr: Translator,
    next_id: u64,
}

/// One kept server per home. The lock on the list is only held to find it, so homes never wait for each other.
struct Kept {
    codex: Codex,
    used: Instant,
    server: Arc<Mutex<Option<Server>>>,
}

static SERVERS: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

/// How long the server of an extra home stays after its last call. The default one stays for good.
const KEEP: Duration = Duration::from_secs(300);

fn kept(codex: &Codex) -> Arc<Mutex<Option<Server>>> {
    let mut all = SERVERS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|k| k.codex.home.is_none() || k.codex == *codex || k.used.elapsed() < KEEP || Arc::strong_count(&k.server) > 1);
    if let Some(k) = all.iter_mut().find(|k| k.codex == *codex) {
        k.used = Instant::now();
        return k.server.clone();
    }
    let server = Arc::new(Mutex::new(None));
    all.push(Kept { codex: codex.clone(), used: Instant::now(), server: server.clone() });
    server
}

impl Server {
    fn start(codex: &Codex) -> std::io::Result<Server> {
        let mut child = spawn_hidden(&codex.spec().arg("app-server"))?;
        let stdin = child.stdin.take().ok_or_else(|| other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| other("no stdout"))?;
        drain(child.stderr.take());
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut s = Server { child, stdin, rx, tr: Translator::new(), next_id: 2 };
        writeln!(s.stdin, "{}", out::initialize(1, "ccx", env!("CARGO_PKG_VERSION")))?;
        s.stdin.flush()?;
        s.wait_for(1, Instant::now() + TIMEOUT)?.map_err(refused)?;
        writeln!(s.stdin, "{}", out::initialized())?;
        s.stdin.flush()?;
        Ok(s)
    }

    /// The answer to request `id`: its result, or Codex's own error message. `Err`: no answer came.
    fn wait_for(&mut self, id: u64, deadline: Instant) -> std::io::Result<Result<Value, String>> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.rx.recv_timeout(left).map_err(no_answer)?;
            let Ok(Some(inbound)) = self.tr.feed(&line) else { continue };
            if let Some(r) = inbound.response.filter(|r| r.id == id) {
                return Ok(r.result);
            }
        }
    }

    fn ask(&mut self, request: impl FnOnce(u64) -> String) -> std::io::Result<Result<Value, String>> {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(self.stdin, "{}", request(id))?;
        self.stdin.flush()?;
        self.wait_for(id, Instant::now() + TIMEOUT)
    }
}

/// Codex answered with an error.
fn refused(message: String) -> std::io::Error {
    other(format!("codex: {message}"))
}

/// One request (built from its id) on the kept server, started on first use; the request's result. A server that does
/// not answer is dropped, so the next call starts fresh. It ends with the app (the process dies with its job object).
fn call(codex: &Codex, request: impl FnOnce(u64) -> String) -> std::io::Result<Value> {
    let server = kept(codex);
    let mut slot = server.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_mut().is_some_and(|s| s.child.try_wait().ok().flatten().is_some()) {
        *slot = None;
    }
    if slot.is_none() {
        *slot = Some(Server::start(codex)?);
    }
    let result = slot.as_mut().expect("just started").ask(request);
    if result.is_err() {
        *slot = None;
    }
    result?.map_err(refused)
}

/// Start the kept server ahead of the first history call (blocks: call from a worker thread).
pub fn warm(codex: &Codex) {
    let _ = call(codex, |id| out::thread_list_page(id, &[], 1, None, None));
}

/// [`call`] for a process the caller has set up (arguments, working folder, environment).
pub(crate) fn call_spec(spec: &SpawnSpec, request: impl FnOnce(u64) -> String) -> std::io::Result<Value> {
    let mut child = spawn_hidden(spec)?;
    let result = (|| {
        let mut stdin = child.stdin.take().ok_or_else(|| other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| other("no stdout"))?;
        drain(child.stderr.take());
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
                let line = rx.recv_timeout(left).map_err(no_answer)?;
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
pub fn list_threads(codex: &Codex, cwd: Option<&Path>, limit: u32) -> std::io::Result<Vec<ThreadSummary>> {
    Ok(list_threads_page(codex, cwd.as_slice(), limit, None, None)?.0)
}

/// One page of the threads started in any of `cwds` (none: anywhere) and the cursor of the next (`None` at the end). `cursor` continues a previous page; `search`
/// keeps the threads whose title contains it (the server filters, so a search needs no local index).
pub fn list_threads_page(codex: &Codex, cwds: &[&Path], limit: u32, cursor: Option<&str>, search: Option<&str>) -> std::io::Result<(Vec<ThreadSummary>, Option<String>)> {
    let cwds: Vec<_> = cwds.iter().map(|c| c.to_string_lossy()).collect();
    let cwds: Vec<&str> = cwds.iter().map(|c| c.as_ref()).collect();
    let result = twice_if_unanswered(|| call(codex, |id| out::thread_list_page(id, &cwds, limit, cursor, search)))?;
    Ok(parse_thread_list(&result))
}

/// A listing changes nothing, so one that got no answer (a cold or busy machine) is asked once more, on a fresh server.
fn twice_if_unanswered<T>(mut ask: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    ask().or_else(|e| {
        if !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::UnexpectedEof) {
            return Err(e);
        }
        ccx_log::info!("codex thread list got no answer, asking again: {e}");
        ask()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unanswered_listing_is_asked_again() {
        let tries = |first: ErrorKind| {
            let mut n = 0;
            let r = twice_if_unanswered(|| {
                n += 1;
                if n == 1 {
                    Err(std::io::Error::from(first))
                } else {
                    Ok(())
                }
            });
            (n, r.is_ok())
        };
        assert_eq!(tries(ErrorKind::TimedOut), (2, true));
        assert_eq!(tries(ErrorKind::UnexpectedEof), (2, true));
        assert_eq!(tries(ErrorKind::Other), (1, false), "what Codex refused it would refuse again");
    }
}

/// The models this Codex login can use, the account's default flagged.
pub fn list_models(codex: &Codex) -> std::io::Result<Vec<ccx_proto::codex::CodexModel>> {
    Ok(ccx_proto::codex::parse_model_list(&call(codex, out::model_list)?))
}

/// A saved thread's items in order.
pub fn read_thread(codex: &Codex, thread: &str) -> std::io::Result<Vec<ThreadEntry>> {
    Ok(read_turns(codex, thread)?.into_iter().flat_map(|t| t.entries).collect())
}

/// A saved thread, turn by turn.
pub fn read_turns(codex: &Codex, thread: &str) -> std::io::Result<Vec<ThreadTurn>> {
    Ok(thread_turns(&call(codex, |id| out::thread_read(id, thread))?))
}

/// Threads of any folder whose messages contain `term`, each with the text around the match. Codex searches its own
/// history, so there is no index here.
pub fn search_text(codex: &Codex, term: &str, limit: u32) -> std::io::Result<Vec<SearchHit>> {
    Ok(parse_search(&call(codex, |id| out::thread_search(id, term, limit))?))
}

/// Who this home is signed in as, and its plan windows (`None` without a login, or for an API key, which has none).
pub fn account(codex: &Codex) -> std::io::Result<(AccountInfo, Option<RateLimit>)> {
    let who = account_info(&call(codex, out::account_read)?);
    // Codex refuses the windows without a login ("authentication required"): not an error here.
    let limits = if who.signed_in { call(codex, out::rate_limits).ok().and_then(|r| rate_limits_result(&r)) } else { None };
    Ok((who, limits))
}

/// Stop the kept server of `codex`, so the next call starts one that reads the home afresh (after a sign-in or a
/// sign-out by the CLI, which the running server would not see).
pub fn forget(codex: &Codex) {
    SERVERS.lock().unwrap_or_else(|e| e.into_inner()).retain(|k| k.codex != *codex);
}

/// How long to wait for a session that was just closed to let go of its thread.
const RELEASE: Duration = Duration::from_secs(5);

/// Move a thread to Codex's archive, out of its list (`codex unarchive <id>` brings it back). A session closed a moment
/// ago still holds its thread until its process is gone, and Codex refuses meanwhile: that is waited out.
pub fn archive(codex: &Codex, thread: &str) -> std::io::Result<()> {
    let end = Instant::now() + RELEASE;
    loop {
        match call(codex, |id| out::thread_archive(id, thread)) {
            Err(e) if e.to_string().contains("active writer") && Instant::now() < end => std::thread::sleep(Duration::from_millis(100)),
            r => return r.map(|_| ()),
        }
    }
}
