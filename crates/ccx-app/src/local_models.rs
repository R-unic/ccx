//! Models installed in a local Ollama (`GET /api/tags`), for the model picker's "Local" group.
//!
//! Asked only when the picker opens or a first-run screen is shown, never in the background. No credentials are
//! involved: Ollama's API is local and unauthenticated. A plain `std` HTTP/1.0 request is enough; ccx has no HTTP client.
//! Each model's `POST /api/show` (once per download, by digest) says whether Claude Code can run on it at all.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Where Ollama listens unless `OLLAMA_HOST` says otherwise.
pub const DEFAULT_ADDR: &str = "127.0.0.1:11434";
/// A session's model id for a local model: `ollama:` plus Ollama's own name (`research:latest`).
pub const PREFIX: &str = "ollama:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModel {
    /// Ollama's name, as `ollama run` takes it.
    pub name: String,
    /// "9B", when Ollama says.
    pub params: Option<String>,
    pub bytes: u64,
    /// Ollama's digest of the download, which keys the `/api/show` answer.
    pub digest: String,
    /// Why Claude Code cannot run on this model, when `/api/show` says so; `None` also when it could not be asked.
    pub unfit: Option<&'static str>,
}

/// The model has no `tools` capability: Ollama refuses every Claude Code request ("does not support tools").
pub const NO_TOOLS: &str = "cannot call tools, which Claude Code needs";
/// The chat template raises "System message must be at the beginning" on Claude Code's several system blocks
/// (docs/findings/m15-spikes-2026-12-18.md; the same for Codex, docs/findings/m15-chatgpt-2026-12-21.md).
pub const SYSTEM_FIRST: &str = "its chat template refuses Claude Code's system messages";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// Ollama answered; these are the models it has (may be empty).
    Installed(Vec<LocalModel>),
    /// Nothing is listening: not installed, or installed and not running.
    NotRunning,
}

impl LocalModel {
    pub fn id(&self) -> String {
        format!("{PREFIX}{}", self.name)
    }

    /// "9B · 5.2 GB", or whichever part is known, then why it cannot be used.
    pub fn detail(&self) -> String {
        let size = (self.bytes > 0).then(|| format!("{:.1} GB", self.bytes as f64 / 1e9));
        let unfit = self.unfit.map(|u| format!("Won't work: {u}"));
        [self.params.clone(), size, unfit].into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

/// The Ollama name inside a session model id, if it is a local one.
pub fn local_name(id: &str) -> Option<&str> {
    id.strip_prefix(PREFIX).filter(|n| !n.is_empty())
}

/// `host:port` of the server: `OLLAMA_HOST` (with or without a scheme) else the default.
pub fn addr() -> String {
    addr_from(std::env::var("OLLAMA_HOST").ok().as_deref())
}

fn addr_from(host: Option<&str>) -> String {
    let h = host.map(str::trim).unwrap_or("").trim_start_matches("http://").trim_end_matches('/');
    if h.is_empty() {
        DEFAULT_ADDR.to_owned()
    } else if h.contains(':') {
        h.to_owned()
    } else {
        format!("{h}:11434")
    }
}

/// The base URL Claude Code is pointed at (`ANTHROPIC_BASE_URL`).
pub fn base_url() -> String {
    format!("http://{}", addr().replace("0.0.0.0", "127.0.0.1"))
}

/// Environment that points one `claude` process at Ollama (route A, docs/findings/m15-spikes-2026-12-18.md). The
/// config folder is ccx's own and empty, so the stored Claude accounts are never read, used or overwritten; the
/// token is the fixed word `ollama`, which the local server ignores.
pub fn spawn_env() -> Vec<(String, String)> {
    let mut env = vec![("ANTHROPIC_BASE_URL".to_owned(), base_url()), ("ANTHROPIC_AUTH_TOKEN".to_owned(), "ollama".to_owned())];
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let dir = std::path::PathBuf::from(appdata).join("ccx").join("ollama-config");
        if std::fs::create_dir_all(&dir).is_ok() {
            env.push(("CLAUDE_CONFIG_DIR".to_owned(), dir.to_string_lossy().into_owned()));
        }
    }
    env
}

/// Is the `ollama` program on this computer?
pub fn installed() -> bool {
    ccx_proc::resolve_program("ollama").is_some()
}

/// Start `ollama serve` hidden and leave it running on its own (it outlives ccx, like the tray app does). Only for
/// a server on this computer. Returns whether a process was started.
pub fn start_server() -> bool {
    let a = addr();
    if !(a.starts_with("127.0.0.1") || a.starts_with("localhost") || a.starts_with("0.0.0.0")) {
        return false;
    }
    let Some(exe) = ccx_proc::resolve_program("ollama") else { return false };
    let mut c = ccx_proc::SpawnSpec::new(exe).arg("serve").command();
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c.spawn().is_ok()
}

/// Ask Ollama what is installed, and whether Claude Code can run on each model. Blocks for about a second per model
/// the first time it is seen (answers are kept by digest); a closed port answers at once.
pub fn probe() -> Probe {
    let a = addr();
    let Some(body) = get(&a, "/api/tags") else { return Probe::NotRunning };
    let mut list = parse_tags(&body);
    for m in &mut list {
        m.unfit = fit(&a, m);
    }
    Probe::Installed(list)
}

/// `/api/show`'s verdict for one model, asked once per digest. An unanswered request is not kept, so it is asked again.
fn fit(addr: &str, m: &LocalModel) -> Option<&'static str> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<String, Option<&'static str>>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    let key = format!("{}@{}", m.name, m.digest);
    if let Some(v) = seen.lock().ok().and_then(|s| s.get(&key).copied()) {
        return v;
    }
    let body = serde_json::json!({ "model": m.name }).to_string();
    let show = request(addr, "POST", "/api/show", Some(&body))?;
    let v = unfit_reason(&show);
    if let Ok(mut s) = seen.lock() {
        s.insert(key, v);
    }
    v
}

/// Why Claude Code cannot run on a model, from its `/api/show` answer: no tool calling, or a chat template that
/// accepts only one system message, placed first.
pub fn unfit_reason(show: &str) -> Option<&'static str> {
    let v: serde_json::Value = serde_json::from_str(show).ok()?;
    if let Some(caps) = v["capabilities"].as_array() {
        if !caps.iter().any(|c| c == "tools") {
            return Some(NO_TOOLS);
        }
    }
    let t = v["template"].as_str().unwrap_or("").to_lowercase();
    t.contains("system message must be at the beginning").then_some(SYSTEM_FIRST)
}

fn get(addr: &str, path: &str) -> Option<String> {
    request(addr, "GET", path, None)
}

fn request(addr: &str, method: &str, path: &str, body: Option<&str>) -> Option<String> {
    use std::net::ToSocketAddrs;
    let sock: SocketAddr = addr.to_socket_addrs().ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&sock, Duration::from_millis(400)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    s.set_write_timeout(Some(Duration::from_millis(500))).ok()?;
    let body = body.unwrap_or("");
    let len = if method == "GET" { String::new() } else { format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()) };
    write!(s, "{method} {path} HTTP/1.0\r\nHost: {addr}\r\nAccept: application/json\r\n{len}Connection: close\r\n\r\n{body}").ok()?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).ok()?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.").then_some(())?;
    head.split_whitespace().nth(1).filter(|c| *c == "200")?;
    Some(body.to_owned())
}

/// Chat-capable models, name order. Embedding-only models cannot hold a session and are left out.
pub fn parse_tags(body: &str) -> Vec<LocalModel> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else { return vec![] };
    let mut out: Vec<LocalModel> = v
        .get("models")
        .and_then(|m| m.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let name = m.get("name").or_else(|| m.get("model"))?.as_str()?.trim().to_owned();
            let family = m.pointer("/details/family").and_then(|f| f.as_str()).unwrap_or("");
            let embedding = name.contains("embed") || family.contains("bert");
            (!name.is_empty() && !embedding).then(|| LocalModel {
                name,
                params: m.pointer("/details/parameter_size").and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(str::to_owned),
                bytes: m.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                digest: m.get("digest").and_then(|d| d.as_str()).unwrap_or("").to_owned(),
                unfit: None,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_ids_hosts_and_a_closed_port() {
        let body = r#"{"models":[
            {"name":"research:latest","size":5200000000,"details":{"family":"qwen35","parameter_size":"9B"}},
            {"name":"nomic-embed-text:latest","size":274000000,"details":{"family":"nomic-bert"}},
            {"name":"a/b:7b","details":{}}]}"#;
        let m = parse_tags(body);
        assert_eq!(m.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["a/b:7b", "research:latest"]);
        assert_eq!(m[1].detail(), "9B · 5.2 GB");
        assert_eq!(m[0].detail(), "");
        assert_eq!(m[1].id(), "ollama:research:latest");
        // junk
        assert!(parse_tags("not json").is_empty());
        assert!(parse_tags("{}").is_empty());
        // ids and hosts
        assert_eq!(local_name("ollama:x:1b"), Some("x:1b"));
        assert_eq!(local_name("ollama:"), None);
        assert_eq!(local_name("claude-opus-5-5"), None);
        assert_eq!(addr_from(None), DEFAULT_ADDR);
        assert_eq!(addr_from(Some("http://box:9/")), "box:9");
        assert_eq!(addr_from(Some("box")), "box:11434");
        // closed port
        assert!(get("127.0.0.1:1", "/api/tags").is_none());
    }

    #[test]
    fn a_model_without_tools_or_with_a_first_only_system_template_is_unfit() {
        let show = |caps: &str, template: &str| format!(r#"{{"capabilities":{caps},"template":{}}}"#, serde_json::json!(template));
        // The Qwen-3.5 template in research:latest raises on a second system message.
        let qwen = "{%- if message.role == \"system\" %}{%- if not loop.first %}{{- raise_exception('System message must be at the beginning.') }}";
        assert_eq!(unfit_reason(&show(r#"["tools","thinking","completion"]"#, qwen)), Some(SYSTEM_FIRST));
        assert_eq!(unfit_reason(&show(r#"["completion","vision"]"#, "{{ .Prompt }}")), Some(NO_TOOLS));
        assert_eq!(unfit_reason(&show(r#"["tools","completion"]"#, "{{ .System }}{{ .Prompt }}")), None);
        // An older Ollama without capabilities, or junk: nothing is claimed.
        assert_eq!(unfit_reason(r#"{"template":"{{ .Prompt }}"}"#), None);
        assert_eq!(unfit_reason("not json"), None);
        let m = LocalModel { name: "q:9b".into(), params: Some("9B".into()), bytes: 5_200_000_000, digest: "d".into(), unfit: Some(SYSTEM_FIRST) };
        assert_eq!(m.detail(), "9B · 5.2 GB · Won't work: its chat template refuses Claude Code's system messages");
    }
}
