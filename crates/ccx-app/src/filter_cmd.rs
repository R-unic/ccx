//! Built-in output filter (docs/design/token-saving.md, section 2): `ccx.exe` doubles as the PreToolUse hook and the
//! filter runner, so nothing else needs installing.
//!
//! * `ccx hook pre-tool`: Claude Code runs it before each Bash call (inline `--settings`, see [`hook_command`]). For a
//!   simple command with a filter (`ccx_filter::classify`), or a chain (`&&`, `||`, `;`) with such parts, it answers
//!   with an `updatedInput` that runs each such part as `'<ccx.exe>' filter -- <part>` (`ccx_filter::chain`). The CLI checks permissions against the rewritten command (verified), so the
//!   hook only wraps what would be allowed anyway and answers `allow` for it: plainly read-only git, or a command an
//!   allow rule of the user's settings matches and no deny / ask rule could (`ccx_filter::perm`). Anything else is
//!   left alone, so permissions behave exactly as without ccx.
//! * `ccx filter -- <argv>`: runs the command (no shell; the shell already expanded the words), merges stdout and
//!   stderr, filters with `ccx-filter`, keeps the exit code, writes the raw output to `%APPDATA%\ccx\tee` when the
//!   filter dropped anything and says where, and appends a line to the token ledger. `CCX_RAW=1` passes everything
//!   through untouched.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Run a subcommand given as the first argument and return its exit code, or `None` to start the app.
pub fn dispatch() -> Option<i32> {
    let mut a = std::env::args().skip(1);
    match a.next()?.as_str() {
        "filter" => {
            let mut rest: Vec<String> = a.collect();
            if rest.first().is_some_and(|x| x == "--") {
                rest.remove(0);
            }
            Some(run_filter(rest))
        }
        "commit-mine" => Some(crate::commit_mine::run(a.collect())),
        "quality-report" => {
            let dir = a.next().map(PathBuf::from).or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".claude").join("projects")));
            let Some(dir) = dir else { return Some(2) };
            let t = std::time::Instant::now();
            let ev = ccx_history::quality::scan_dir(&dir);
            print!("{}", ccx_history::quality::report(&ev));
            println!("\nscanned {} in {:.1}s", dir.display(), t.elapsed().as_secs_f32());
            Some(0)
        }
        "speed-report" => {
            let dir = a.next().map(PathBuf::from).or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".claude").join("projects")));
            let Some(dir) = dir else { return Some(2) };
            let t = std::time::Instant::now();
            let sp = ccx_history::speed::scan_dir(&dir);
            print!("{}", ccx_history::speed::report(&sp));
            let turns = crate::turn_log::path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
            print!("\n{}", ccx_history::speed::live_report(&turns));
            println!("\nscanned {} in {:.1}s", dir.display(), t.elapsed().as_secs_f32());
            Some(0)
        }
        "hook" => match a.next().as_deref() {
            Some("pre-tool") => Some(run_hook()),
            Some("new-session") => Some(crate::new_session::run_hook()),
            Some("read-dedup") => Some(crate::read_dedup::run_hook()),
            Some("guard") => Some(crate::guard::run_hook()),
            Some("guard-bash") => Some(crate::guard_bash::run_hook()),
            Some("build-lock") => Some(crate::build_lock::run_hook()),
            _ => {
                eprintln!("ccx hook: expected `pre-tool`, `read-dedup`, `guard`, `guard-bash`, `build-lock` or `new-session`");
                Some(2)
            }
        },
        _ => None,
    }
}

/// The hook command for `--settings`, or `None` when the filter is off, `ccx.exe` cannot be named, or the global `rtk`
/// hook is on and the user chose to leave Bash to it (two rewriting hooks would race).
pub fn hook_command(s: &crate::settings::Settings) -> Option<String> {
    if !s.output_filter || (rtk_hook_present() && !s.filter_over_rtk) {
        return None;
    }
    let exe = crate::hot::exe_path()?;
    Some(format!("{} hook pre-tool", sh_quote(&exe)?))
}

/// The filter state shown in the UI.
pub fn status(s: &crate::settings::Settings) -> &'static str {
    if !s.output_filter {
        "off"
    } else if rtk_hook_present() && !s.filter_over_rtk {
        "left to rtk"
    } else {
        "on"
    }
}

/// Is a PreToolUse hook that runs `rtk` configured in `~/.claude/settings.json`? Read-only; that file holds no
/// secrets. Cached: it is asked for on every spawn and every panel frame.
pub fn rtk_hook_present() -> bool {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, bool)>> = std::sync::Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, v)) = *g {
        if at.elapsed() < std::time::Duration::from_secs(30) {
            return v;
        }
    }
    let v = std::env::var_os("USERPROFILE")
        .map(|h| PathBuf::from(h).join(".claude").join("settings.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .is_some_and(|v| settings_have_rtk_hook(&v));
    *g = Some((std::time::Instant::now(), v));
    v
}

fn settings_have_rtk_hook(v: &serde_json::Value) -> bool {
    v["hooks"]["PreToolUse"].as_array().is_some_and(|groups| {
        groups.iter().any(|g| {
            let bash = g["matcher"].as_str().is_none_or(|m| m.is_empty() || m == "*" || m.split('|').any(|x| x.trim() == "Bash"));
            bash && g["hooks"].as_array().is_some_and(|hs| hs.iter().any(|h| h["command"].as_str().is_some_and(|c| c.split_whitespace().next().is_some_and(|w| w.trim_matches(['"', '\'']).rsplit(['/', '\\']).next().is_some_and(|b| b.eq_ignore_ascii_case("rtk") || b.eq_ignore_ascii_case("rtk.exe"))))))
        })
    })
}

/// `'C:/path/ccx.exe'` for Git Bash (forward slashes, single quotes). `None` if the path has a single quote.
pub(crate) fn sh_quote(p: &Path) -> Option<String> {
    let s = p.to_string_lossy().replace('\\', "/");
    (!s.contains('\'')).then(|| format!("'{s}'"))
}

/// Bash permission rules from the settings files Claude Code reads for `cwd`: (allow, deny + ask). Managed, user,
/// project and local settings; read-only, and those files hold no secrets.
fn permission_rules(cwd: Option<&Path>) -> (Vec<String>, Vec<String>) {
    let mut files = vec![PathBuf::from(r"C:\ProgramData\ClaudeCode\managed-settings.json")];
    if let Some(h) = std::env::var_os("USERPROFILE") {
        files.push(PathBuf::from(h).join(".claude").join("settings.json"));
    }
    if let Some(c) = cwd {
        files.push(c.join(".claude").join("settings.json"));
        files.push(c.join(".claude").join("settings.local.json"));
    }
    let (mut allow, mut deny) = (Vec::new(), Vec::new());
    for f in files {
        let Some(v) = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else { continue };
        let list = |k: &str| v["permissions"][k].as_array().map(|a| a.iter().filter_map(|r| r.as_str().map(str::to_owned)).collect::<Vec<_>>()).unwrap_or_default();
        allow.extend(list("allow"));
        deny.extend(list("deny"));
        deny.extend(list("ask"));
    }
    (allow, deny)
}

/// The hook's reply for one PreToolUse payload, or `None` to leave the call alone.
pub fn hook_reply(payload: &serde_json::Value, exe: &str) -> Option<serde_json::Value> {
    let cwd = payload["cwd"].as_str().map(Path::new);
    let (allow, deny) = permission_rules(cwd);
    hook_reply_with(payload, exe, &allow, &deny)
}

fn hook_reply_with(payload: &serde_json::Value, exe: &str, allow: &[String], deny_or_ask: &[String]) -> Option<serde_json::Value> {
    if payload["tool_name"].as_str() != Some("Bash") {
        return None;
    }
    let input = &payload["tool_input"];
    if input["run_in_background"].as_bool() == Some(true) {
        return None;
    }
    let cmd = input["command"].as_str()?;
    let rewritten = ccx_filter::chain::rewrite(cmd, exe, allow, deny_or_ask, payload["cwd"].as_str())?;
    let mut updated = input.clone();
    updated["command"] = rewritten.into();
    Some(serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow", "permissionDecisionReason": "ccx output filter (already allowed: read-only git or your allow rule)", "updatedInput": updated } }))
}

/// Any failure leaves the command as it was: exit 0 with no output.
fn run_hook() -> i32 {
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return 0 };
    let Some(exe) = std::env::current_exe().ok().and_then(|p| sh_quote(&p)) else { return 0 };
    if let Some(r) = hook_reply(&v, &exe) {
        let mut out = std::io::stdout();
        let _ = out.write_all(r.to_string().as_bytes());
        let _ = out.flush();
    }
    0
}

fn run_filter(argv: Vec<String>) -> i32 {
    let Some(prog) = argv.first() else {
        eprintln!("ccx filter: usage: ccx filter -- <command> [args...]");
        return 2;
    };
    let path = ccx_proc::resolve_program(prog).unwrap_or_else(|| PathBuf::from(prog));
    let mut cmd = Command::new(&path);
    cmd.args(&argv[1..]).stdin(Stdio::inherit());
    if std::env::var_os("CCX_RAW").is_some() {
        return match cmd.status() {
            Ok(s) => s.code().unwrap_or(1),
            Err(e) => not_found(prog, &e),
        };
    }
    let mut child = match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return not_found(prog, &e),
    };
    // Both streams into one buffer, line by line in arrival order (what a terminal would interleave).
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let pump = |r: Box<dyn Read + Send>, tx: std::sync::mpsc::Sender<Vec<u8>>| {
        std::thread::spawn(move || {
            let mut r = BufReader::new(r);
            loop {
                let mut buf = Vec::new();
                match r.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if tx.send(buf).is_err() {
                            break;
                        }
                    }
                }
            }
        })
    };
    let t1 = pump(Box::new(child.stdout.take().expect("piped")), tx.clone());
    let t2 = pump(Box::new(child.stderr.take().expect("piped")), tx);
    let mut raw = Vec::new();
    for chunk in rx {
        raw.extend_from_slice(&chunk);
    }
    let _ = (t1.join(), t2.join());
    let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
    let text = String::from_utf8_lossy(&raw);
    let id = ccx_filter::classify(&argv).unwrap_or(ccx_filter::FilterId::Generic);
    // A filter bug must never cost the model its output.
    let f = std::panic::catch_unwind(|| ccx_filter::filter(id, &text, code)).unwrap_or_else(|_| ccx_filter::Filtered { text: text.clone().into_owned(), lossy: false });
    let mut out = f.text;
    if f.lossy {
        if let Some(p) = tee(&raw) {
            out.push_str(&format!("[full output: {}]\n", p.to_string_lossy().replace('\\', "/")));
        }
    }
    let mut so = std::io::stdout();
    let _ = so.write_all(out.as_bytes());
    let _ = so.flush();
    if let Some(p) = ccx_usage::default_path() {
        let run = ccx_usage::FilterRun { ts: ccx_usage::now(), filter: id.name().into(), raw_bytes: raw.len() as u64, filtered_bytes: out.len() as u64, exit: code };
        let _ = ccx_usage::append(&p, &ccx_usage::Entry::Filter(run));
    }
    code
}

/// What bash prints for a missing program, with its exit code.
fn not_found(prog: &str, e: &std::io::Error) -> i32 {
    if e.kind() == std::io::ErrorKind::NotFound {
        eprintln!("{prog}: command not found");
        127
    } else {
        eprintln!("{prog}: {e}");
        126
    }
}

/// Raw output files kept; older ones are deleted.
const TEE_KEEP: usize = 100;

/// Save the raw output to `%APPDATA%\ccx\tee\<time>-<pid>.txt` and prune old files.
fn tee(raw: &[u8]) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("APPDATA")?).join("ccx").join("tee");
    std::fs::create_dir_all(&dir).ok()?;
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let p = dir.join(format!("{ms}-{}.txt", std::process::id()));
    std::fs::write(&p, raw).ok()?;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "txt")).collect();
        if files.len() > TEE_KEEP {
            // Names start with the time in ms, so a name sort is oldest first (same digit count until 2286).
            files.sort();
            for old in &files[..files.len() - TEE_KEEP] {
                let _ = std::fs::remove_file(old);
            }
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_wraps_only_what_is_allowed_anyway() {
        let exe = "'C:/x y/ccx.exe'";
        let allow = vec!["Bash(cargo build:*)".to_owned()];
        let hook_reply = |p: &serde_json::Value, exe: &str| hook_reply_with(p, exe, &allow, &[]);
        let p = |cmd: &str| json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": cmd, "description": "d", "timeout": 5000 } });
        let r = hook_reply(&p("git status"), exe).unwrap();
        let u = &r["hookSpecificOutput"]["updatedInput"];
        assert_eq!(u["command"], "'C:/x y/ccx.exe' filter -- git status");
        // Other fields are kept, and permissions are not touched.
        assert_eq!((u["description"].as_str(), u["timeout"].as_u64()), (Some("d"), Some(5000)));
        assert_eq!(r["hookSpecificOutput"]["permissionDecision"], "allow");
        // Cargo only with an allow rule; never past a deny / ask rule.
        assert!(hook_reply(&p("cargo build"), exe).is_some());
        assert!(hook_reply(&p("cargo test"), exe).is_none());
        assert!(hook_reply_with(&p("git status"), exe, &[], &["Bash(git status:*)".to_owned()]).is_none());
        assert_eq!(r["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert!(hook_reply(&p("git status | head"), exe).is_none());
        // Chains: each filterable part is wrapped in place; a `cd` needs the session's folder.
        let mut ch = p("cd sub && cargo build && git status");
        ch["cwd"] = r"C:\x y".into();
        assert_eq!(hook_reply(&ch, exe).unwrap()["hookSpecificOutput"]["updatedInput"]["command"], "cd sub && 'C:/x y/ccx.exe' filter -- cargo build && 'C:/x y/ccx.exe' filter -- git status");
        assert!(hook_reply(&p("cd sub && git status"), exe).is_none());
        assert!(hook_reply(&p("git status && git push"), exe).is_none());
        assert!(hook_reply(&p("npm test"), exe).is_none());
        let mut bg = p("cargo build");
        bg["tool_input"]["run_in_background"] = true.into();
        assert!(hook_reply(&bg, exe).is_none());
        let mut ps = p("git status");
        ps["tool_name"] = "PowerShell".into();
        assert!(hook_reply(&ps, exe).is_none());
    }

    #[test]
    fn detects_the_global_rtk_hook() {
        let with = |m: &str, c: &str| json!({ "hooks": { "PreToolUse": [{ "matcher": m, "hooks": [{ "type": "command", "command": c }] }] } });
        assert!(settings_have_rtk_hook(&with("Bash", "rtk hook claude")));
        assert!(settings_have_rtk_hook(&with("Bash|Read", "\"C:/Windows/rtk.exe\" hook claude")));
        assert!(!settings_have_rtk_hook(&with("PowerShell", "rtk hook claude")));
        assert!(!settings_have_rtk_hook(&with("Bash", "python rtk_powershell.py")));
        assert!(!settings_have_rtk_hook(&json!({})));
    }

    #[test]
    fn quoting_for_git_bash() {
        assert_eq!(sh_quote(Path::new(r"C:\Users\A B\ccx.exe")).as_deref(), Some("'C:/Users/A B/ccx.exe'"));
        assert_eq!(sh_quote(Path::new(r"C:\it's\ccx.exe")), None);
    }
}
