//! M15 step 6: messages between sessions of any agent, as two MCP tools (`send_message`, `list_sessions`).
//!
//! `ccx.exe mcp peers` is the stdio MCP server the agent starts (Claude through its inline `--mcp-config`, Codex through
//! `-c mcp_servers...`). Like `term_mcp.rs` it holds no state: each `tools/call` goes over loopback TCP to the running
//! ccx, which answers from the broker (`ccx_session::broker`, wired in `chat/peers_broker.rs`). The secret is
//! `<app token>.<session uid>`, so a call is always attributed to the session whose process made it, and a connection
//! without the app token is dropped unanswered. Both tools go through the agent's normal permission card.

use crate::term_mcp::{random_token, respond_as, session_of, MAX_REQUEST};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// The server's name in the MCP config; the CLI shows the tools as `mcp__ccx-peers__send_message` and `..._list_sessions`.
pub const SERVER: &str = "ccx-peers";
pub use crate::term_mcp::{PORT_ENV, SECRET_ENV};

/// A call may wait this long for the UI thread to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// What a tool call asks of the broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Send { to: String, text: String, notify_when_idle: bool },
    List,
}

/// The tool arguments, checked. Errors are written for the model.
pub fn parse_call(tool: &str, args: &Value) -> Result<Call, String> {
    match tool {
        "list_sessions" => Ok(Call::List),
        "send_message" => {
            let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let to = text("to").ok_or("Send `to`: the id or name of a session from list_sessions.")?;
            let notify_when_idle = args.get("notify_when_idle").and_then(Value::as_bool).unwrap_or(false);
            let body = text("text").unwrap_or_default();
            if body.is_empty() && !notify_when_idle {
                return Err("Send a non-empty `text`, or only `notify_when_idle: true` to be told when that session goes idle.".into());
            }
            Ok(Call::Send { to, text: body, notify_when_idle })
        }
        other => Err(format!("Unknown tool {other}.")),
    }
}

/// The two tool definitions. Their size is paid on every request while the tools are offered.
pub fn tools() -> Value {
    json!([
        {
            "name": "list_sessions",
            "description": "List the other sessions open in ccx: id, name, agent, folder and whether each is idle or busy.",
            "inputSchema": { "type": "object", "properties": {} },
            // Codex then lists without asking; a message still needs an approval.
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "send_message",
            "description": "Send a message to another open session (any agent). It arrives as a message from you, not from the user. Returns delivered, queued behind a running turn, held for the user, or subscribed.",
            "inputSchema": { "type": "object", "properties": {
                "to": { "type": "string", "description": "Session id or name from list_sessions" },
                "text": { "type": "string", "description": "The message; leave it out with notify_when_idle to only wait for that session" },
                "notify_when_idle": { "type": "boolean", "description": "Also tell me when that session next goes idle" }
            }, "required": ["to"] }
        }
    ])
}

/// `ccx mcp peers`: the stdio server. Exits when the agent closes stdin.
pub fn run_stdio() -> i32 {
    let port = std::env::var(PORT_ENV).ok().and_then(|p| p.parse::<u16>().ok());
    let secret = std::env::var(SECRET_ENV).unwrap_or_default();
    let tools = tools();
    let call = |tool: &str, args: &Value| match port {
        Some(p) => ask(p, &secret, tool, args),
        None => Err("ccx did not tell this server where to connect.".to_owned()),
    };
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if let Some(reply) = respond_as(SERVER, &tools, &line, &call) {
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}

/// The server side of a tool call: send it to ccx and wait for the answer.
pub(crate) fn ask(port: u16, secret: &str, tool: &str, args: &Value) -> Result<String, String> {
    let down = || "The ccx window did not answer (is it still open, and is messaging between sessions on in Settings?).".to_owned();
    let mut conn = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(2)).map_err(|_| down())?;
    conn.set_read_timeout(Some(ANSWER_WITHIN + Duration::from_secs(5))).map_err(|_| down())?;
    writeln!(conn, "{}", json!({ "secret": secret, "tool": tool, "args": args })).map_err(|_| down())?;
    let mut line = String::new();
    BufReader::new(conn).read_line(&mut line).map_err(|_| down())?;
    let v: Value = serde_json::from_str(&line).map_err(|_| down())?;
    let text = v["text"].as_str().unwrap_or_default().to_owned();
    if v["ok"].as_bool() == Some(true) {
        Ok(text)
    } else {
        Err(text)
    }
}

/// One tool call on its way to the UI thread.
pub struct Incoming {
    /// The session whose process made the call.
    pub uid: u64,
    pub call: Call,
    pub reply: Sender<Result<String, String>>,
}

/// The listener: the port to give the servers, the app token, and the calls waiting for the UI.
pub struct Server {
    pub port: u16,
    token: String,
    pub rx: Receiver<Incoming>,
}

impl Server {
    /// What session `uid`'s `ccx mcp peers` presents.
    pub fn secret_for(&self, uid: u64) -> String {
        format!("{}.{uid}", self.token)
    }

    /// The `mcpServers` entry for session `uid` (merged with other servers by the caller). `exe` is the native path of `ccx.exe`.
    pub fn entry(&self, exe: &str, uid: u64) -> Value {
        entry(exe, self.port, &self.secret_for(uid))
    }
}

pub fn entry(exe: &str, port: u16, secret: &str) -> Value {
    json!({ "type": "stdio", "command": exe, "args": ["mcp", "peers"], "env": { PORT_ENV: port.to_string(), SECRET_ENV: secret } })
}

/// Listen on loopback. `wake` runs after each call is queued.
pub fn serve(wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Server> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let port = listener.local_addr()?.port();
    let token = random_token();
    let (tx, rx) = mpsc::channel::<Incoming>();
    let wake = std::sync::Arc::new(wake);
    let t = token.clone();
    std::thread::Builder::new().name("ccx-peers-mcp".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            let (tx, wake, token) = (tx.clone(), wake.clone(), t.clone());
            let _ = std::thread::Builder::new().name("ccx-peers-mcp-conn".into()).spawn(move || handle(conn, &token, tx, &*wake));
        }
    })?;
    Ok(Server { port, token, rx })
}

fn handle(mut conn: TcpStream, token: &str, tx: Sender<Incoming>, wake: &(dyn Fn() + Send + Sync)) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new((&conn).take(MAX_REQUEST)).read_line(&mut line).is_err() {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(&line) else { return };
    let Some(uid) = v["secret"].as_str().and_then(|s| session_of(s, token)) else { return };
    let answer = |conn: &mut TcpStream, r: Result<String, String>| {
        let (ok, text) = match r {
            Ok(t) => (true, t),
            Err(e) => (false, e),
        };
        let _ = writeln!(conn, "{}", json!({ "ok": ok, "text": text }));
    };
    let call = match parse_call(v["tool"].as_str().unwrap_or_default(), &v["args"]) {
        Ok(c) => c,
        Err(e) => return answer(&mut conn, Err(e)),
    };
    let (rtx, rrx) = mpsc::channel();
    if tx.send(Incoming { uid, call, reply: rtx }).is_err() {
        return;
    }
    wake();
    let r = rrx.recv_timeout(ANSWER_WITHIN).unwrap_or_else(|e| match e {
        mpsc::RecvTimeoutError::Timeout => Err("ccx did not answer in time.".into()),
        mpsc::RecvTimeoutError::Disconnected => Err("The session was closed before it answered.".into()),
    });
    answer(&mut conn, r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_checked() {
        assert_eq!(parse_call("list_sessions", &json!({})), Ok(Call::List));
        assert_eq!(
            parse_call("send_message", &json!({ "to": " b ", "text": "hi", "notify_when_idle": true })),
            Ok(Call::Send { to: "b".into(), text: "hi".into(), notify_when_idle: true })
        );
        assert_eq!(parse_call("send_message", &json!({ "to": "b", "text": "hi" })), Ok(Call::Send { to: "b".into(), text: "hi".into(), notify_when_idle: false }));
        assert!(parse_call("send_message", &json!({ "to": "b", "text": "  " })).is_err());
        assert_eq!(parse_call("send_message", &json!({ "to": "b", "notify_when_idle": true })), Ok(Call::Send { to: "b".into(), text: String::new(), notify_when_idle: true }), "a subscription alone");
        assert!(parse_call("send_message", &json!({ "text": "hi" })).is_err());
        assert!(parse_call("rm_rf", &json!({})).is_err());
    }

    #[test]
    fn every_tool_and_property_has_a_description() {
        for t in tools().as_array().unwrap() {
            assert!(t["description"].as_str().is_some_and(|d| !d.trim().is_empty()), "tool {} lacks a description", t["name"]);
            for (k, p) in t["inputSchema"]["properties"].as_object().into_iter().flatten() {
                assert!(p["description"].as_str().is_some_and(|d| !d.trim().is_empty()), "{}.{k} lacks a description", t["name"]);
            }
        }
    }

    #[test]
    fn handshake_lists_both_tools() {
        let echo = |t: &str, a: &Value| Ok::<String, String>(format!("{t} {a}"));
        let list: Value = serde_json::from_str(&respond_as(SERVER, &tools(), r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &echo).unwrap()).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["list_sessions", "send_message"]);
        let init: Value = serde_json::from_str(&respond_as(SERVER, &tools(), r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#, &echo).unwrap()).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], SERVER);
    }

    #[test]
    fn entry_runs_the_peers_mode_with_port_and_secret_in_its_environment() {
        let e = entry(r"C:\x y\ccx.exe", 4242, "tok.3");
        assert_eq!((e["command"].as_str(), e["args"][0].as_str(), e["args"][1].as_str(), e["env"][PORT_ENV].as_str(), e["env"][SECRET_ENV].as_str()), (Some(r"C:\x y\ccx.exe"), Some("mcp"), Some("peers"), Some("4242"), Some("tok.3")));
    }

    /// The real socket: the call arrives with the caller's uid; a wrong secret is dropped without reaching the UI.
    #[test]
    fn calls_reach_the_ui_side_over_the_socket_and_strangers_do_not() {
        let server = serve(|| {}).unwrap();
        let (port, good) = (server.port, server.secret_for(4));
        let client = std::thread::spawn(move || (ask(port, &good, "list_sessions", &json!({})), ask(port, "wrong.4", "list_sessions", &json!({}))));
        let inc = server.rx.recv_timeout(Duration::from_secs(5)).expect("the call arrives");
        assert_eq!((inc.uid, inc.call.clone()), (4, Call::List));
        inc.reply.send(Ok("none".into())).unwrap();
        let (a, b) = client.join().unwrap();
        assert_eq!(a, Ok("none".to_owned()));
        assert!(b.is_err());
        assert!(server.rx.try_recv().is_err());
    }
}
