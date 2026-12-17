//! A stand-in for `cswap` (list/status/switch/remove/login/auto/run). Touches no real account; every call is recorded.
//!
//! Environment:
//! * `MOCK_CSWAP_STATE`     JSON file holding the fake accounts (copied from `fixtures/cswap/list.json` on first use).
//!                          `switch` and `remove` rewrite it, so a later `list` shows the change.
//! * `MOCK_CSWAP_LOG`       every argv is appended here as one JSON array per line (tests assert on it).
//! * `MOCK_CSWAP_FAIL`      comma list of subcommands that exit 1 (`switch`, `list`, ...).
//! * `MOCK_CSWAP_AUTO_EVENTS` JSONL replayed by `auto --json` (default: fixtures/cswap/auto_once_dry_run.jsonl).
//! * `MOCK_CSWAP_AUTO_SWITCH_TO=N` `auto` (not `--dry-run`) then switches to N and emits a `switched` event. The real
//!                          event name is unverified; this is the mock's guess and the app must not depend on it.
//! * `MOCK_CSWAP_DELAY_MS`  pause between auto events (default 0).
//! Anything else exits 64, so a test notices if the app runs a command it should not.

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cswap")
}

fn load_state() -> Value {
    let path = std::env::var("MOCK_CSWAP_STATE").ok().map(PathBuf::from);
    if let Some(p) = &path {
        if let Ok(s) = std::fs::read_to_string(p) {
            if let Ok(v) = serde_json::from_str(&s) {
                return v;
            }
        }
    }
    let v: Value = serde_json::from_str(&std::fs::read_to_string(fixtures().join("list.json")).expect("fixture list.json")).expect("valid fixture");
    if let Some(p) = &path {
        let _ = std::fs::write(p, serde_json::to_string_pretty(&v).unwrap());
    }
    v
}

fn save_state(v: &Value) {
    if let Ok(p) = std::env::var("MOCK_CSWAP_STATE") {
        let _ = std::fs::write(p, serde_json::to_string_pretty(v).unwrap());
    }
}

fn set_active(v: &mut Value, n: u64) -> bool {
    let Some(accs) = v["accounts"].as_array_mut() else { return false };
    if !accs.iter().any(|a| a["number"] == n) {
        return false;
    }
    for a in accs.iter_mut() {
        a["active"] = json!(a["number"] == n);
    }
    v["activeAccountNumber"] = json!(n);
    true
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(p) = std::env::var("MOCK_CSWAP_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{}", json!(args));
        }
    }
    let cmd = args.first().map(String::as_str).unwrap_or("");
    if std::env::var("MOCK_CSWAP_FAIL").unwrap_or_default().split(',').any(|c| c.trim() == cmd) {
        eprintln!("mock-cswap: forced failure of `{cmd}`");
        std::process::exit(1);
    }
    let json_flag = args.iter().any(|a| a == "--json");
    match cmd {
        "list" if json_flag => println!("{}", serde_json::to_string_pretty(&load_state()).unwrap()),
        "status" if json_flag => {
            let s = load_state();
            let active = s["accounts"].as_array().and_then(|a| a.iter().find(|x| x["active"] == true)).cloned().unwrap_or(Value::Null);
            println!("{}", json!({"schemaVersion": 1, "active": active, "totalManagedAccounts": s["accounts"].as_array().map(Vec::len).unwrap_or(0)}));
        }
        "switch" => {
            let Some(n) = args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                eprintln!("mock-cswap: switch needs an account number");
                std::process::exit(64);
            };
            let mut s = load_state();
            if !set_active(&mut s, n) {
                eprintln!("mock-cswap: no account {n}");
                std::process::exit(1);
            }
            save_state(&s);
            println!("Switched to account {n}");
        }
        "remove" => {
            let Some(n) = args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
                eprintln!("mock-cswap: remove needs an account number");
                std::process::exit(64);
            };
            let mut s = load_state();
            let Some(accs) = s["accounts"].as_array_mut() else { std::process::exit(1) };
            let Some(i) = accs.iter().position(|a| a["number"] == n) else {
                eprintln!("mock-cswap: no account {n}");
                std::process::exit(1);
            };
            // Like the real one: asks `[y/N]` on stdin and exits 0 when the answer is not `y`.
            print!("Are you sure you want to permanently remove Account-{n}? [y/N] ");
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if answer.trim().to_lowercase() != "y" {
                println!("Cancelled");
                return;
            }
            accs.remove(i);
            if s["activeAccountNumber"] == n {
                s["activeAccountNumber"] = Value::Null;
            }
            save_state(&s);
            println!("Removed Account-{n}");
        }
        // Signing in again as a stored account makes its login good; a bare `login` adds nothing here.
        "login" => {
            let mut s = load_state();
            if let Some(n) = args.get(1).and_then(|s| s.parse::<u64>().ok()) {
                let Some(a) = s["accounts"].as_array_mut().and_then(|a| a.iter_mut().find(|a| a["number"] == n)) else {
                    eprintln!("mock-cswap: no account {n}");
                    std::process::exit(1);
                };
                a["usageStatus"] = json!("ok");
                save_state(&s);
            }
            println!("Signed in");
        }
        "auto" if json_flag => auto(&args),
        "run" => run(&args),
        _ => {
            eprintln!("mock-cswap: unsupported command {args:?}");
            std::process::exit(64);
        }
    }
}

/// `run <n> [--require-session] [--share-history] -- <claude args>`: starts `mock-claude` (next to this exe, or
/// `MOCK_CSWAP_CLAUDE`) with the arguments after `--` and the same stdio, and exits with its code. Like the real one,
/// notices go to stderr, and `--require-session` refuses the active account (it would be plain `claude`).
fn run(args: &[String]) {
    let Some(n) = args.get(1).and_then(|s| s.parse::<u64>().ok()) else {
        eprintln!("mock-cswap: run needs an account number");
        std::process::exit(64);
    };
    let s = load_state();
    if !s["accounts"].as_array().is_some_and(|a| a.iter().any(|x| x["number"] == n)) {
        eprintln!("mock-cswap: no account {n}");
        std::process::exit(1);
    }
    if args.iter().any(|a| a == "--require-session") && s["activeAccountNumber"] == n {
        eprintln!("Account-{n} is the active default login; refusing to launch without a session profile (--require-session).");
        std::process::exit(1);
    }
    let rest: Vec<&String> = args.iter().skip_while(|a| *a != "--").skip(1).collect();
    let claude = std::env::var_os("MOCK_CSWAP_CLAUDE").map(PathBuf::from).unwrap_or_else(|| {
        let me = std::env::current_exe().expect("own path");
        me.with_file_name(if cfg!(windows) { "mock-claude.exe" } else { "mock-claude" })
    });
    eprintln!("Launching Account-{n} [session mode]");
    let code = std::process::Command::new(&claude).args(rest).status().map(|st| st.code().unwrap_or(1)).unwrap_or_else(|e| {
        eprintln!("mock-cswap: could not start {}: {e}", claude.display());
        1
    });
    std::process::exit(code);
}

fn auto(args: &[String]) {
    let delay = std::env::var("MOCK_CSWAP_DELAY_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(0u64);
    let events = std::env::var("MOCK_CSWAP_AUTO_EVENTS").map(PathBuf::from).unwrap_or_else(|_| fixtures().join("auto_once_dry_run.jsonl"));
    let mut out = std::io::stdout();
    for line in std::fs::read_to_string(events).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()) {
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
        std::thread::sleep(std::time::Duration::from_millis(delay));
    }
    let dry = args.iter().any(|a| a == "--dry-run");
    if let (Some(n), false) = (std::env::var("MOCK_CSWAP_AUTO_SWITCH_TO").ok().and_then(|s| s.parse::<u64>().ok()), dry) {
        let mut s = load_state();
        if set_active(&mut s, n) {
            save_state(&s);
            let _ = writeln!(out, "{}", json!({"schemaVersion": 1, "event": "switched", "ts": "2026-12-05T08:00:00Z", "to": n}));
            let _ = out.flush();
        }
    }
    if args.iter().any(|a| a == "--once") {
        std::process::exit(if dry { 2 } else { 0 });
    }
    // Loop mode: stay alive until killed.
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
