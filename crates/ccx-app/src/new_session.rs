//! M7: start a new session from a Remote Control session, without spending tokens in the parent.
//!
//! A `UserPromptSubmit` hook (`ccx hook new-session`, added to the inline `--settings` only while the setting is on)
//! runs locally before a prompt reaches the model. A prompt that starts with the reserved prefix (default `ccx new `)
//! is handed to the running ccx over a loopback socket; ccx opens a fresh session in the same folder (parent's
//! permission mode, Remote Control on, parked) and the hook blocks the prompt with the new session's URL as the reason.
//! A blocked prompt never reaches the model, so the parent spends nothing. Anything else about the exchange fails
//! open: no listener, a bad reply or a timeout and the prompt goes through untouched.
//!
//! The socket listens on 127.0.0.1 only, and its port and a random token live in `%APPDATA%\ccx\newsession.json`
//! (the user's own profile folder), so only this user's processes can start a session.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use serde_json::{json, Value};

pub const DEFAULT_PREFIX: &str = "ccx new ";
/// Env var that carries the configured prefix to the hook (the hook command line stays free of quoting problems).
pub const PREFIX_ENV: &str = "CCX_NEW_PREFIX";
/// How long the hook waits for the new session's URL; the CLI's own limit for the hook is longer (see `session.rs`).
const URL_WAIT: Duration = Duration::from_secs(40);
const FILE: &str = "newsession.json";

/// The text after the reserved prefix, or `None` when the prompt is not for us. The prefix matches case-insensitively
/// at the start (leading blanks ignored) and must end at a word boundary, so `ccx newton` is not a match.
pub fn strip_prefix<'a>(prompt: &'a str, prefix: &str) -> Option<&'a str> {
    let p = prompt.trim_start();
    let pre = prefix.trim();
    if pre.is_empty() || p.len() < pre.len() || !p.is_char_boundary(pre.len()) || !p[..pre.len()].eq_ignore_ascii_case(pre) {
        return None;
    }
    let rest = &p[pre.len()..];
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// What the hook sends and the UI thread receives.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The prompt without the prefix: the new session's first message (may be empty).
    pub prompt: String,
    pub cwd: String,
    /// The parent session's id.
    pub session_id: String,
    pub permission_mode: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Started; `url` is the Remote Control URL when it arrived in time.
    Started { url: Option<String> },
    /// Refused with a reason shown to the user (cap reached ...).
    Refused(String),
    /// Not ours (setting off, parent unknown): let the prompt through to the model unchanged.
    Passthrough,
}

impl Reply {
    fn to_json(&self) -> Value {
        match self {
            Reply::Started { url } => json!({ "status": "started", "url": url }),
            Reply::Refused(m) => json!({ "status": "refused", "message": m }),
            Reply::Passthrough => json!({ "status": "passthrough" }),
        }
    }
    fn from_json(v: &Value) -> Option<Reply> {
        match v["status"].as_str()? {
            "started" => Some(Reply::Started { url: v["url"].as_str().map(str::to_owned) }),
            "refused" => Some(Reply::Refused(v["message"].as_str().unwrap_or("refused").to_owned())),
            "passthrough" => Some(Reply::Passthrough),
            _ => None,
        }
    }
    /// The hook's stdout: a `block` decision, or nothing (pass the prompt on).
    pub fn hook_output(&self) -> Option<String> {
        let reason = match self {
            Reply::Started { url: Some(u) } => format!("Started a new session: {u}"),
            Reply::Started { url: None } => "Started a new session on this PC. Its Remote Control link was not ready yet: look for it in your session list.".to_owned(),
            Reply::Refused(m) => m.clone(),
            Reply::Passthrough => return None,
        };
        Some(json!({ "decision": "block", "reason": reason }).to_string())
    }
}

/// One request on its way to the UI thread, with the channel for the answer.
pub struct Incoming {
    pub req: Request,
    pub reply: Sender<Reply>,
}

fn endpoint_path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

pub fn default_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("ccx"))
}

fn random_token() -> String {
    let h = |salt: u64| {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u32(std::process::id());
        h.finish()
    };
    format!("{:016x}{:016x}", h(1), h(2))
}

/// Listen on loopback, publish the port and token in `dir`, and forward valid requests. `wake` runs after each one
/// is queued. Each connection waits (on its own thread) for the UI's answer, at most `URL_WAIT` plus a margin.
pub fn serve(dir: &Path, wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Receiver<Incoming>> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let port = listener.local_addr()?.port();
    let token = random_token();
    std::fs::create_dir_all(dir)?;
    std::fs::write(endpoint_path(dir), json!({ "port": port, "token": token, "pid": std::process::id() }).to_string())?;
    let (tx, rx) = mpsc::channel::<Incoming>();
    let wake = std::sync::Arc::new(wake);
    std::thread::Builder::new()
        .name("ccx-new-session".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                let (tx, wake, token) = (tx.clone(), wake.clone(), token.clone());
                let _ = std::thread::Builder::new().name("ccx-new-session-conn".into()).spawn(move || handle(conn, &token, tx, &*wake));
            }
        })?;
    Ok(rx)
}

fn handle(mut conn: TcpStream, token: &str, tx: Sender<Incoming>, wake: &(dyn Fn() + Send + Sync)) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    // Bounded: a request is a few KB at most, and a stranger must not make us buffer without limit.
    if BufReader::new((&conn).take(1 << 20)).read_line(&mut line).is_err() {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(&line) else { return };
    if v["token"].as_str() != Some(token) {
        return;
    }
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let req = Request { prompt: s("prompt"), cwd: s("cwd"), session_id: s("session_id"), permission_mode: s("permission_mode") };
    let (rtx, rrx) = mpsc::channel();
    if tx.send(Incoming { req, reply: rtx }).is_err() {
        return;
    }
    wake();
    let reply = rrx.recv_timeout(URL_WAIT).unwrap_or(Reply::Started { url: None });
    let _ = writeln!(conn, "{}", reply.to_json());
}

/// The hook side: send `req` to the running ccx. `None` = nobody answered (fail open).
pub fn ask(dir: &Path, req: &Request) -> Option<Reply> {
    let ep: Value = serde_json::from_str(&std::fs::read_to_string(endpoint_path(dir)).ok()?).ok()?;
    let port = u16::try_from(ep["port"].as_u64()?).ok()?;
    let mut conn = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(1)).ok()?;
    conn.set_read_timeout(Some(URL_WAIT + Duration::from_secs(10))).ok()?;
    let msg = json!({ "token": ep["token"], "prompt": req.prompt, "cwd": req.cwd, "session_id": req.session_id, "permission_mode": req.permission_mode });
    writeln!(conn, "{msg}").ok()?;
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).ok()?;
    Reply::from_json(&serde_json::from_str(&line).ok()?)
}

/// What the hook prints for `input` (the `UserPromptSubmit` JSON from stdin): `None` = print nothing and exit 0.
pub fn hook_decision(input: &str, prefix: &str, dir: &Path) -> Option<String> {
    let v: Value = serde_json::from_str(input).ok()?;
    let rest = strip_prefix(v["prompt"].as_str()?, prefix)?;
    let req = Request {
        prompt: rest.to_owned(),
        cwd: v["cwd"].as_str().unwrap_or_default().to_owned(),
        session_id: v["session_id"].as_str().unwrap_or_default().to_owned(),
        permission_mode: v["permission_mode"].as_str().unwrap_or_default().to_owned(),
    };
    ask(dir, &req)?.hook_output()
}

/// `ccx hook new-session`: stdin is the hook input. Always exits 0 (a failing hook would show an error to the user).
pub fn run_hook() -> i32 {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let prefix = std::env::var(PREFIX_ENV).ok().filter(|p| !p.trim().is_empty()).unwrap_or_else(|| DEFAULT_PREFIX.to_owned());
    if let Some(out) = default_dir().and_then(|d| hook_decision(&input, &prefix, &d)) {
        println!("{out}");
    }
    0
}

/// The `UserPromptSubmit` hook, only while the setting is on. It may wait for the new session's Remote Control URL, so it
/// gets more than the default time.
pub fn hook(s: &crate::settings::Settings) -> Option<serde_json::Value> {
    let mut hook = crate::hooks::entry(&["new-session"]).filter(|_| s.rc_new_session)?;
    hook["timeout"] = 60.into();
    Some(hook)
}

/// The UI side's state: the request channel and the sessions we answer once their Remote Control URL arrives.
#[derive(Default)]
pub struct Host {
    pub rx: Option<Receiver<Incoming>>,
    /// (uid of the new session, where to send the answer)
    pub waiting: Vec<(u64, Sender<Reply>)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn prefix_matches_at_a_word_boundary() {
        assert_eq!(strip_prefix("ccx new fix the parser", DEFAULT_PREFIX), Some("fix the parser"));
        assert_eq!(strip_prefix("  CCX NEW  hello ", DEFAULT_PREFIX), Some("hello"));
        assert_eq!(strip_prefix("ccx new", DEFAULT_PREFIX), Some(""));
        assert_eq!(strip_prefix("ccx newton", DEFAULT_PREFIX), None);
        assert_eq!(strip_prefix("please ccx new", DEFAULT_PREFIX), None);
        assert_eq!(strip_prefix("anything", ""), None);
        assert_eq!(strip_prefix("é", "ccx new"), None);
    }

    #[test]
    fn replies_become_hook_output() {
        let out = Reply::Started { url: Some("https://claude.ai/code/x".into()) }.hook_output().unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["decision"], "block");
        assert!(v["reason"].as_str().unwrap().contains("https://claude.ai/code/x"));
        assert!(Reply::Passthrough.hook_output().is_none());
        assert_eq!(Reply::from_json(&Reply::Refused("full".into()).to_json()), Some(Reply::Refused("full".into())));
    }

    /// Hook -> socket -> UI side -> back, and the ways it must fail open.
    #[test]
    fn socket_round_trip_and_fail_open() {
        let dir = tempfile::tempdir().unwrap();
        let input = |p: &str| json!({ "prompt": p, "cwd": "C:/x", "session_id": "s1", "permission_mode": "acceptEdits" }).to_string();
        // No listener yet: the prompt passes through.
        assert_eq!(hook_decision(&input("ccx new hi"), DEFAULT_PREFIX, dir.path()), None);

        let rx = serve(dir.path(), || {}).unwrap();
        let ui = std::thread::spawn(move || {
            let inc = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(inc.req, Request { prompt: "hi there".into(), cwd: "C:/x".into(), session_id: "s1".into(), permission_mode: "acceptEdits".into() });
            inc.reply.send(Reply::Started { url: Some("https://u".into()) }).unwrap();
            rx
        });
        let out = hook_decision(&input("ccx new hi there"), DEFAULT_PREFIX, dir.path()).unwrap();
        assert!(out.contains("block") && out.contains("https://u"));
        let rx = ui.join().unwrap();
        // A prompt without the prefix never touches the socket.
        assert_eq!(hook_decision(&input("hello"), DEFAULT_PREFIX, dir.path()), None);
        assert!(rx.try_recv().is_err());
        // A wrong token is ignored (the hook sees no answer and fails open).
        let ep: Value = serde_json::from_str(&std::fs::read_to_string(endpoint_path(dir.path())).unwrap()).unwrap();
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, ep["port"].as_u64().unwrap() as u16)).unwrap();
        writeln!(c, "{}", json!({ "token": "nope", "prompt": "x" })).unwrap();
        let mut s = String::new();
        BufReader::new(c).read_line(&mut s).unwrap();
        assert!(s.is_empty());
        assert!(rx.try_recv().is_err());
    }
}
