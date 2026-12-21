//! M8.3: Claude's own access to the side terminal, as two MCP tools (`terminal_read`, `terminal_write`).
//!
//! `ccx.exe mcp` is the stdio MCP server the CLI starts (inline `--mcp-config`, only while the `terminal_tools`
//! setting is on). It holds no state: each `tools/call` is forwarded over loopback TCP to the running ccx, which
//! answers from the session's own shell (`chat/terminal_mcp.rs`). The port and a secret reach the child through its
//! environment, never a file: the secret is `<app token>.<session uid>`, so a session's server can only reach that
//! session's terminal, and a connection without the app token is dropped unanswered. Both tools go through the CLI's
//! normal permission card; ccx adds no allow rule.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// The server's name in the MCP config; the CLI shows the tools as `mcp__ccx-terminal__terminal_read` and `..._write`.
pub const SERVER: &str = "ccx-terminal";
pub const PORT_ENV: &str = "CCX_MCP_PORT";
pub const SECRET_ENV: &str = "CCX_MCP_SECRET";

/// The name the CLI gives `terminal_write`. Its permission card never offers a saved "always allow" rule: for an MCP
/// tool that rule covers any input, which here would be any command, for good. Each use is a decision.
pub fn is_write_tool(name: &str) -> bool {
    name.strip_prefix("mcp__").and_then(|r| r.strip_prefix(SERVER)).is_some_and(|r| r == "__terminal_write")
}

pub const DEFAULT_LINES: usize = 40;
pub const MAX_LINES: usize = 500;
pub const DEFAULT_TIMEOUT: u64 = 30;
pub const MAX_TIMEOUT: u64 = 300;
/// A request line (the command or keys plus the framing) never needs more than this.
pub(crate) const MAX_REQUEST: u64 = 1 << 20;

/// What a tool call asks of the terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Read { lines: usize },
    /// Run a command in the shell and wait for it to end (or the timeout).
    Command { command: String, timeout: Duration },
    /// Type these bytes as they are (Ctrl+C is 0x03, Enter is `\r`, both added by the flags) and wait until the output
    /// goes quiet (or the timeout).
    Keys { keys: String, timeout: Duration },
}

impl Call {
    /// How long the caller may have to wait for the answer.
    pub fn wait(&self) -> Duration {
        match self {
            Call::Read { .. } => Duration::ZERO,
            Call::Command { timeout, .. } | Call::Keys { timeout, .. } => *timeout,
        }
    }
}

/// The tool arguments, checked. Errors are written for the model: they say what to send instead.
pub fn parse_call(tool: &str, args: &Value) -> Result<Call, String> {
    let int = |k: &str| args.get(k).and_then(Value::as_u64);
    match tool {
        "terminal_read" => Ok(Call::Read { lines: int("lines").map_or(DEFAULT_LINES, |n| (n as usize).clamp(1, MAX_LINES)) }),
        "terminal_write" => {
            let timeout = Duration::from_secs(int("timeout_secs").unwrap_or(DEFAULT_TIMEOUT).clamp(1, MAX_TIMEOUT));
            let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
            let flag = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
            let (command, typed) = (text("command"), text("keys").filter(|k| !k.is_empty()));
            let (enter, interrupt) = (flag("enter"), flag("interrupt"));
            let keys_given = typed.is_some() || enter || interrupt;
            match command {
                Some(_) if keys_given => Err("Send either `command`, or `keys` / `enter` / `interrupt`, not both.".into()),
                Some(c) if !c.trim().is_empty() => Ok(Call::Command { command: c, timeout }),
                None if keys_given => {
                    // Typed as written: a backslash is a backslash. Ctrl+C first, then the text, then Enter.
                    let keys = format!("{}{}{}", if interrupt { "\u{3}" } else { "" }, typed.unwrap_or_default(), if enter { "\r" } else { "" });
                    Ok(Call::Keys { keys, timeout })
                }
                _ => Err("Send a non-empty `command` (run it and wait for it to end), or `keys` / `enter` / `interrupt` (type into a prompt or a running program).".into()),
            }
        }
        other => Err(format!("Unknown tool {other}.")),
    }
}

/// The two tool definitions. Their size is paid on every request while the setting is on.
fn tools() -> Value {
    json!([
        {
            "name": "terminal_read",
            "description": "Read the recent output of the user's side terminal, whether a command started by terminal_write is still running, and the last exit code.",
            "inputSchema": { "type": "object", "properties": { "lines": { "type": "integer", "description": "How many recent lines (default 40, at most 500)" } } }
        },
        {
            "name": "terminal_write",
            "description": "Run a command in the user's visible side terminal, or type into it. `command` runs it and returns its exit code and output. For a prompt or a running program use `keys` (typed literally: a backslash is not an escape), `enter` (press Enter) and `interrupt` (Ctrl+C).",
            "inputSchema": { "type": "object", "properties": {
                "command": { "type": "string", "description": "A command to run in the terminal's shell" },
                "keys": { "type": "string", "description": "Text to type, literally" },
                "enter": { "type": "boolean", "description": "Press Enter after the keys" },
                "interrupt": { "type": "boolean", "description": "Press Ctrl+C first" },
                "timeout_secs": { "type": "integer", "description": "How long to wait (default 30, at most 300). A command still running then keeps running." }
            } }
        }
    ])
}

/// The answer to one MCP request line, or `None` for a notification. `call` performs a tool.
pub fn respond(line: &str, call: &dyn Fn(&str, &Value) -> Result<String, String>) -> Option<String> {
    respond_as(SERVER, &tools(), line, call)
}

/// [`respond`] for any server name and tool list (the peers server in `peers_mcp.rs` shares the framing).
pub fn respond_as(server: &str, tools: &Value, line: &str, call: &dyn Fn(&str, &Value) -> Result<String, String>) -> Option<String> {
    let req: Value = serde_json::from_str(line).ok()?;
    let id = req.get("id").cloned()?;
    let result = match req["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let version = req["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18");
            json!({ "protocolVersion": version, "capabilities": { "tools": {} }, "serverInfo": { "name": server, "version": env!("CARGO_PKG_VERSION") } })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools }),
        "tools/call" => {
            let name = req["params"]["name"].as_str().unwrap_or_default();
            let (text, is_error) = match call(name, &req["params"]["arguments"]) {
                Ok(t) => (t, false),
                Err(e) => (e, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
        }
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } }).to_string()),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string())
}

/// `ccx mcp`: the stdio server. Exits when the CLI closes stdin.
pub fn run_stdio() -> i32 {
    let port = std::env::var(PORT_ENV).ok().and_then(|p| p.parse::<u16>().ok());
    let secret = std::env::var(SECRET_ENV).unwrap_or_default();
    let call = |tool: &str, args: &Value| match port {
        Some(p) => ask(p, &secret, tool, args),
        None => Err("ccx did not tell this server where to connect.".to_owned()),
    };
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if let Some(reply) = respond(&line, &call) {
            if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}

/// The server side of a tool call: send it to ccx and wait for the answer.
pub(crate) fn ask(port: u16, secret: &str, tool: &str, args: &Value) -> Result<String, String> {
    let down = || "The ccx window did not answer (is it still open, and is the terminal switched on for agents in Settings > Code?).".to_owned();
    let mut conn = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(2)).map_err(|_| down())?;
    // The command's own timeout plus room for the permission-free steps around it.
    let wait = parse_call(tool, args).map_or(Duration::ZERO, |c| c.wait()) + Duration::from_secs(15);
    conn.set_read_timeout(Some(wait)).map_err(|_| down())?;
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
    /// The session whose terminal it is for.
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
    /// What session `uid`'s `ccx mcp` presents.
    pub fn secret_for(&self, uid: u64) -> String {
        format!("{}.{uid}", self.token)
    }

    /// The inline `--mcp-config` for session `uid`. `exe` is the native path of `ccx.exe`.
    pub fn config(&self, exe: &str, uid: u64) -> String {
        config_json(exe, self.port, &self.secret_for(uid))
    }
}

pub fn config_json(exe: &str, port: u16, secret: &str) -> String {
    json!({ "mcpServers": { SERVER: { "type": "stdio", "command": exe, "args": ["mcp"], "env": { PORT_ENV: port.to_string(), SECRET_ENV: secret } } } }).to_string()
}

pub(crate) fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let h = |salt: u64| {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(salt);
        h.write_u32(std::process::id());
        h.finish()
    };
    format!("{:016x}{:016x}", h(1), h(2))
}

/// Listen on loopback. `wake` runs after each call is queued.
pub fn serve(wake: impl Fn() + Send + Sync + 'static) -> std::io::Result<Server> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let port = listener.local_addr()?.port();
    let token = random_token();
    let (tx, rx) = mpsc::channel::<Incoming>();
    let wake = std::sync::Arc::new(wake);
    let t = token.clone();
    std::thread::Builder::new().name("ccx-term-mcp".into()).spawn(move || {
        for conn in listener.incoming().flatten() {
            let (tx, wake, token) = (tx.clone(), wake.clone(), t.clone());
            let _ = std::thread::Builder::new().name("ccx-term-mcp-conn".into()).spawn(move || handle(conn, &token, tx, &*wake));
        }
    })?;
    Ok(Server { port, token, rx })
}

/// `<token>.<uid>` to the uid, `None` for a wrong token.
pub(crate) fn session_of(secret: &str, token: &str) -> Option<u64> {
    let (t, uid) = secret.rsplit_once('.')?;
    // Same length and every byte compared: the token is not guessable by timing on loopback, but costs nothing to keep so.
    let same = t.len() == token.len() && t.bytes().zip(token.bytes()).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0;
    same.then(|| uid.parse().ok()).flatten()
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
    let wait = call.wait() + Duration::from_secs(10);
    let (rtx, rrx) = mpsc::channel();
    if tx.send(Incoming { uid, call, reply: rtx }).is_err() {
        return;
    }
    wake();
    let r = rrx.recv_timeout(wait).unwrap_or_else(|e| match e {
        mpsc::RecvTimeoutError::Timeout => Err("The terminal did not answer in time.".into()),
        // The shell (or its session) ended while the call waited: its pending call was dropped.
        mpsc::RecvTimeoutError::Disconnected => Err("The terminal was closed before it answered.".into()),
    });
    answer(&mut conn, r);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn echo(tool: &str, args: &Value) -> Result<String, String> {
        if tool == "fail" {
            Err("nope".into())
        } else {
            Ok(format!("{tool} {args}"))
        }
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
    fn handshake_lists_both_tools_and_answers_calls() {
        let init = respond(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#, &echo).unwrap();
        let v: Value = serde_json::from_str(&init).unwrap();
        assert_eq!((v["id"].as_i64(), v["result"]["protocolVersion"].as_str(), v["result"]["serverInfo"]["name"].as_str()), (Some(1), Some("2025-03-26"), Some(SERVER)));
        assert!(respond(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &echo).is_none(), "a notification gets no answer");
        let list: Value = serde_json::from_str(&respond(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &echo).unwrap()).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["terminal_read", "terminal_write"]);
        let ok: Value = serde_json::from_str(&respond(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"terminal_read","arguments":{"lines":5}}}"#, &echo).unwrap()).unwrap();
        assert_eq!((ok["result"]["isError"].as_bool(), ok["result"]["content"][0]["text"].as_str()), (Some(false), Some(r#"terminal_read {"lines":5}"#)));
        let bad: Value = serde_json::from_str(&respond(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"fail","arguments":{}}}"#, &echo).unwrap()).unwrap();
        assert_eq!((bad["result"]["isError"].as_bool(), bad["result"]["content"][0]["text"].as_str()), (Some(true), Some("nope")));
        let unknown: Value = serde_json::from_str(&respond(r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#, &echo).unwrap()).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
        assert!(respond("not json", &echo).is_none());
    }

    #[test]
    fn arguments_are_checked_and_clamped() {
        assert_eq!(parse_call("terminal_read", &json!({})), Ok(Call::Read { lines: DEFAULT_LINES }));
        assert_eq!(parse_call("terminal_read", &json!({ "lines": 99999 })), Ok(Call::Read { lines: MAX_LINES }));
        assert_eq!(parse_call("terminal_write", &json!({ "command": "ls", "timeout_secs": 9999 })), Ok(Call::Command { command: "ls".into(), timeout: Duration::from_secs(MAX_TIMEOUT) }));
        let keys = |a: Value| parse_call("terminal_write", &a);
        let k = |s: &str| Ok(Call::Keys { keys: s.into(), timeout: Duration::from_secs(DEFAULT_TIMEOUT) });
        // Typed as written: a model that writes `y\r` types a backslash and an r, which is why Enter is a flag.
        assert_eq!(keys(json!({ "keys": "y", "enter": true })), k("y\r"));
        assert_eq!(keys(json!({ "keys": "y\\r" })), k("y\\r"));
        assert_eq!(keys(json!({ "keys": "C:\\new" })), k("C:\\new"));
        assert_eq!(keys(json!({ "interrupt": true })), k("\u{3}"));
        assert_eq!(keys(json!({ "interrupt": true, "keys": "q", "enter": true })), k("\u{3}q\r"));
        assert_eq!(keys(json!({ "enter": true })), k("\r"));
        assert!(keys(json!({ "keys": "", "enter": false })).is_err());
        assert!(keys(json!({ "command": "ls", "keys": "y" })).is_err());
        assert!(keys(json!({ "command": "ls", "enter": true })).is_err());
        assert!(parse_call("terminal_write", &json!({})).is_err());
        assert!(parse_call("terminal_write", &json!({ "command": "  " })).is_err());
        assert!(parse_call("rm_rf", &json!({})).is_err());
    }

    #[test]
    fn the_secret_names_the_session_and_a_wrong_token_is_refused() {
        assert_eq!(session_of("abc.7", "abc"), Some(7));
        assert_eq!(session_of("abd.7", "abc"), None);
        assert_eq!(session_of("abc", "abc"), None);
        assert_eq!(session_of("abc.x", "abc"), None);
        assert_eq!(session_of("ab.7", "abc"), None);
    }

    #[test]
    fn only_the_write_tool_loses_the_saved_always_allow_rule() {
        assert!(is_write_tool("mcp__ccx-terminal__terminal_write"));
        assert!(!is_write_tool("mcp__ccx-terminal__terminal_read"));
        assert!(!is_write_tool("mcp__other__terminal_write"));
        assert!(!is_write_tool("terminal_write"));
        // The names the CLI shows are the ones this server's name and tools produce.
        let names: Vec<String> = tools().as_array().unwrap().iter().map(|t| format!("mcp__{SERVER}__{}", t["name"].as_str().unwrap())).collect();
        assert_eq!(names.iter().filter(|n| is_write_tool(n)).count(), 1);
    }

    #[test]
    fn config_names_the_server_and_carries_port_and_secret_in_its_environment() {
        let v: Value = serde_json::from_str(&config_json(r"C:\x y\ccx.exe", 4242, "tok.3")).unwrap();
        let s = &v["mcpServers"][SERVER];
        assert_eq!((s["command"].as_str(), s["args"][0].as_str(), s["env"][PORT_ENV].as_str(), s["env"][SECRET_ENV].as_str()), (Some(r"C:\x y\ccx.exe"), Some("mcp"), Some("4242"), Some("tok.3")));
    }

    /// The real socket: a call with the right secret reaches the UI side with the session's uid and gets its answer; a
    /// wrong secret is dropped without reaching it.
    #[test]
    fn calls_reach_the_ui_side_over_the_socket_and_strangers_do_not() {
        let server = serve(|| {}).unwrap();
        let (port, good, bad) = (server.port, server.secret_for(9), "wrong.9".to_owned());
        let client = std::thread::spawn(move || (ask(port, &good, "terminal_read", &json!({ "lines": 3 })), ask(port, &bad, "terminal_read", &json!({}))));
        let inc = server.rx.recv_timeout(Duration::from_secs(5)).expect("the call arrives");
        assert_eq!((inc.uid, inc.call.clone()), (9, Call::Read { lines: 3 }));
        inc.reply.send(Ok("screen".into())).unwrap();
        let (a, b) = client.join().unwrap();
        assert_eq!(a, Ok("screen".to_owned()));
        assert!(b.is_err(), "no answer for a wrong secret");
        assert!(server.rx.try_recv().is_err(), "and it never reached the UI");
    }
}
