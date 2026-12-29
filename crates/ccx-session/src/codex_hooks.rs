//! Hooks for a Codex process, passed as `-c hooks.<Event>=[...]` so the user's `config.toml` is never written
//! (docs/findings/codex-hooks-2026-12-18.md). Codex runs such a hook only once it is trusted, with
//! `-c hooks.state={"<key>"={trusted_hash="<hash>"}}`; key and hash come from a no-turn `hooks/list` run of the same
//! overrides, which [`trust_state`] does once per distinct hook set and caches.

use ccx_proc::SpawnSpec;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `value` as an inline TOML value. Strings use JSON's escapes, which TOML basic strings share.
pub fn toml_inline(value: &Value) -> String {
    match value {
        Value::Null => "\"\"".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(_) => value.to_string(),
        Value::Array(a) => format!("[{}]", a.iter().map(toml_inline).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => {
            let key = |k: &str| if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') { k.to_owned() } else { Value::from(k).to_string() };
            format!("{{ {} }}", o.iter().map(|(k, v)| format!("{} = {}", key(k), toml_inline(v))).collect::<Vec<_>>().join(", "))
        }
    }
}

/// One `-c hooks.<Event>=[groups]` pair per event, in first-seen order. A group is `{"matcher": .., "hooks": [..]}`;
/// it must not carry `if`, which Codex rejects by refusing to start. The timeout key is `timeout` (seconds) here, not
/// `timeoutSec` as in the app-server schema: that one also stops the process (verified 2026-12-18).
pub fn overrides(groups: &[(String, Value)]) -> Vec<OsString> {
    let mut events: Vec<(&str, Vec<&Value>)> = Vec::new();
    for (e, g) in groups.iter().filter(|(e, g)| e.chars().all(|c| c.is_ascii_alphanumeric()) && !has_if(g)) {
        match events.iter_mut().find(|(n, _)| n == e) {
            Some((_, v)) => v.push(g),
            None => events.push((e, vec![g])),
        }
    }
    events.into_iter().flat_map(|(e, gs)| ["-c".into(), format!("hooks.{e}=[{}]", gs.iter().map(|g| toml_inline(g)).collect::<Vec<_>>().join(", ")).into()]).collect()
}

fn has_if(group: &Value) -> bool {
    group["hooks"].as_array().is_some_and(|h| h.iter().any(|x| x.get("if").is_some()))
}

/// `hooks.state=...` trusting every session-flag hook in a `hooks/list` result, or `None` when it lists none.
pub fn trust_from_list(result: &Value) -> Option<String> {
    let entries: Vec<String> = result["data"]
        .as_array()?
        .iter()
        .flat_map(|d| d["hooks"].as_array().into_iter().flatten())
        .filter(|h| h["source"] == "sessionFlags")
        .filter_map(|h| Some(format!("{} = {{ trusted_hash = {} }}", Value::from(h["key"].as_str()?), Value::from(h["currentHash"].as_str()?))))
        .collect();
    (!entries.is_empty()).then(|| format!("hooks.state={{ {} }}", entries.join(", ")))
}

/// Each answer and when it was found.
static CACHE: Mutex<Option<HashMap<String, (Option<String>, Instant)>>> = Mutex::new(None);

/// How long a failed lookup is believed: long enough that a broken Codex is not asked again for every session, short
/// enough that one slow start does not leave the hooks off until ccx ends.
const FAILURE_KEPT: Duration = Duration::from_secs(60);

/// What the answer depends on: the program, its hook overrides and the login's folder. Not the working folder, and not
/// the rest of the environment, which differ between sessions that get the same trust.
fn key(spec: &SpawnSpec) -> String {
    let home = spec.env.iter().rev().find(|(k, _)| k == "CODEX_HOME").map(|(_, v)| v);
    format!("{:?} {:?} {home:?}", spec.program, spec.args)
}

fn cached(key: &str) -> Option<Option<String>> {
    let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (v, at) = cache.as_ref()?.get(key)?;
    (v.is_some() || at.elapsed() < FAILURE_KEPT).then(|| v.clone())
}

/// The `hooks.state` override for processes with the hook overrides of `spec`, found with one hidden no-turn
/// `hooks/list` run in `cwd`. Blocks about a process start (about 8 s on a cold Codex); cached, see [`key`]. `None`
/// means the hooks would not run, so the caller should leave them off.
pub fn trust_state(spec: &SpawnSpec, cwd: &std::path::Path) -> Option<String> {
    let key = key(spec);
    if let Some(v) = cached(&key) {
        return v;
    }
    let began = Instant::now();
    let cwd = cwd.to_string_lossy().into_owned();
    let v = crate::codex_history::call_spec(spec, |id| json!({"id": id, "method": "hooks/list", "params": {"cwds": [cwd]}}).to_string()).ok().and_then(|r| trust_from_list(&r));
    ccx_log::info!("codex hook trust looked up in {} ms, found={}", began.elapsed().as_millis(), v.is_some());
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(key, (v.clone(), Instant::now()));
    v
}

/// Whether [`trust_state`] would answer from its cache, without starting a process.
pub fn is_cached(spec: &SpawnSpec) -> bool {
    cached(&key(spec)).is_some()
}

/// Specs whose lookup is running on a worker (see [`trust_in_background`]).
static RUNNING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// True while any [`trust_in_background`] lookup is still running.
pub fn lookups_running() -> bool {
    !RUNNING.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// Fill the cache for `spec` on a worker thread so a caller on the UI thread never waits for the process start, then
/// run `done` (wake the window). Does nothing when cached or already running, and then never calls `done`.
pub fn trust_in_background(spec: SpawnSpec, cwd: std::path::PathBuf, done: impl FnOnce() + Send + 'static) {
    let key = key(&spec);
    {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if running.contains(&key) || is_cached(&spec) {
            return;
        }
        running.push(key.clone());
    }
    let work = move || {
        trust_state(&spec, &cwd);
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).retain(|k| k != &key);
        done();
    };
    if std::thread::Builder::new().name("ccx-codex-trust".into()).spawn(work).is_err() {
        RUNNING.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_become_one_override_per_event() {
        let g = |m: &str, c: &str| json!({ "matcher": m, "hooks": [{ "type": "command", "command": c, "async": false }] });
        let o = overrides(&[("PreToolUse".into(), g("Bash", "\"C:/a b/ccx.exe\" hook pre-tool --codex")), ("PostToolUse".into(), g("Bash", "x")), ("PreToolUse".into(), g("apply_patch", "y"))]);
        let o: Vec<&str> = o.iter().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(o.len(), 4);
        assert_eq!((o[0], o[2]), ("-c", "-c"));
        assert_eq!(o[1], r#"hooks.PreToolUse=[{ matcher = "Bash", hooks = [{ type = "command", command = "\"C:/a b/ccx.exe\" hook pre-tool --codex", async = false }] }, { matcher = "apply_patch", hooks = [{ type = "command", command = "y", async = false }] }]"#);
        assert!(o[3].starts_with("hooks.PostToolUse=["));
    }

    #[test]
    fn a_group_with_if_is_dropped_because_codex_would_refuse_to_start() {
        let g = json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "x", "if": "Bash(cargo *)" }] });
        assert!(overrides(&[("PreToolUse".into(), g)]).is_empty());
        assert!(overrides(&[("Pre Tool".into(), json!({ "hooks": [] }))]).is_empty());
    }

    /// Real `codex`, no turn and no login needed: `cargo test -p ccx-session codex_hooks -- --ignored`.
    #[test]
    #[ignore]
    fn the_real_codex_lists_our_hook_and_we_can_trust_it() {
        let g = json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": "\"C:/a b/ccx.exe\" hook pre-tool --codex", "async": false, "timeout": 10 }] });
        let program = ccx_proc::resolve_program("codex").expect("codex on PATH");
        let spec = SpawnSpec::new(&program).arg("app-server").args(overrides(&[("PreToolUse".into(), g)]));
        let t =trust_state(&spec, std::path::Path::new(".")).expect("hooks/list answered with a session hook");
        assert!(t.starts_with("hooks.state={ \"") && t.contains("trusted_hash"), "{t}");
    }

    #[test]
    fn a_background_lookup_fills_the_cache_and_wakes_the_caller_once() {
        // No such program: the lookup fails, and a failure is cached too.
        let spec = SpawnSpec::new(std::path::Path::new("ccx-no-such-codex-for-test")).arg("app-server");
        assert!(!is_cached(&spec));
        let (tx, rx) = std::sync::mpsc::channel();
        let tx2 = tx.clone();
        trust_in_background(spec.clone(), ".".into(), move || tx.send(()).unwrap());
        trust_in_background(spec.clone(), ".".into(), move || tx2.send(()).unwrap());
        rx.recv_timeout(std::time::Duration::from_secs(30)).expect("the lookup ended");
        assert!(is_cached(&spec));
        assert_eq!(trust_state(&spec, std::path::Path::new(".")), None);
        trust_in_background(spec, ".".into(), || panic!("cached: nothing to wait for"));
    }

    #[test]
    fn one_answer_serves_every_folder_and_environment_but_not_another_login() {
        let spec = SpawnSpec::new(std::path::Path::new("codex")).arg("app-server");
        assert_eq!(key(&spec), key(&spec.clone().cwd("C:\\elsewhere").env("PATH", "x")));
        assert_ne!(key(&spec), key(&spec.clone().env("CODEX_HOME", "C:\\login-2")));
        assert_ne!(key(&spec), key(&spec.clone().arg("-c")));
    }

    #[test]
    fn trust_names_every_session_flag_hook_and_only_those() {
        let list = json!({ "data": [{ "hooks": [
            { "source": "sessionFlags", "key": "C:\\<session-flags>\\config.toml:pre_tool_use:0:0", "currentHash": "sha256:ab" },
            { "source": "user", "key": "k2", "currentHash": "h2" },
        ] }] });
        assert_eq!(trust_from_list(&list).as_deref(), Some(r#"hooks.state={ "C:\\<session-flags>\\config.toml:pre_tool_use:0:0" = { trusted_hash = "sha256:ab" } }"#));
        assert_eq!(trust_from_list(&json!({ "data": [{ "hooks": [] }] })), None);
        assert_eq!(trust_from_list(&json!({})), None);
    }
}
