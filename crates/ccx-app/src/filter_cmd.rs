//! Built-in output filter (docs/design/token-saving.md, section 2): `ccx.exe` doubles as the PreToolUse hook and the
//! filter runner, so nothing else needs installing.
//!
//! * Before each Bash call, as part of `ccx hook shell` (`hooks.rs`; `ccx hook pre-tool --codex` for ChatGPT). For a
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
        "check" => Some(crate::check_cmd::run(a.collect())),
        "mcp" => Some(if a.next().as_deref() == Some("peers") { crate::peers_mcp::run_stdio() } else { crate::term_mcp::run_stdio() }),
        "tags" => Some(crate::tags_cmd::run(a.collect())),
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
            Some("shell") => Some(crate::hooks::run_shell(a)),
            Some("rule-check") => Some(crate::hooks::run_shell(["rules"])),
            Some("pre-tool") if a.next().as_deref() == Some("--codex") => Some(run_codex_hook()),
            // One process each, in sessions that an older ccx started and this one took over.
            Some("pre-tool") => Some(crate::hooks::run_shell(["filter"])),
            Some("bulk-output") => Some(crate::hooks::run_shell(["bulk"])),
            Some("guard-bash") => Some(crate::hooks::run_shell(["edits"])),
            Some("build-lock") => Some(crate::hooks::run_shell(["lock"])),
            Some("new-session") => Some(crate::new_session::run_hook()),
            Some("read-dedup") => Some(crate::read_dedup::run_hook()),
            Some("guard") => Some(crate::guard::run_hook(a.next().as_deref() == Some("--codex"))),
            Some("test-note") => Some(crate::test_note::run_hook()),
            _ => {
                eprintln!("ccx hook: expected `shell`, `guard`, `rule-check`, `read-dedup`, `test-note`, `new-session` or `pre-tool --codex`");
                Some(2)
            }
        },
        _ => None,
    }
}

/// Whether ccx's filter is at work: it is on, and the global `rtk` hook is not there or was overruled (two hooks that
/// rewrite a command would race).
pub fn filters(s: &crate::settings::Settings) -> bool {
    s.output_filter && (s.filter_over_rtk || !rtk_hook_present())
}

/// The hook groups for a Codex process (`ccx_session::codex_hooks`): the output filter on its `Bash` tool, in the
/// PowerShell form. The global `rtk` hook is Claude's, so it does not matter here. Empty when the filter is off.
pub fn codex_hook_groups(s: &crate::settings::Settings) -> Vec<(String, serde_json::Value)> {
    if !s.output_filter && !s.conflict_guard {
        return Vec::new();
    }
    let Some(exe) = crate::hot::exe_path().map(|p| p.to_string_lossy().replace('\\', "/")).filter(|p| !p.contains(['"', '$', '`'])) else { return Vec::new() };
    let mut out = Vec::new();
    // Codex runs a hook command in PowerShell, where a leading quoted string alone is a parse error (live 2026-12-18).
    if s.output_filter {
        let command = format!("& \"{exe}\" hook pre-tool --codex");
        out.push(("PreToolUse".into(), serde_json::json!({ "matcher": "Bash", "hooks": [{ "type": "command", "command": command, "async": false, "timeout": 10 }] })));
    }
    if s.conflict_guard {
        out.extend(crate::guard::codex_hook_groups(&format!("& \"{exe}\" hook guard --codex")));
    }
    out
}

/// The filter state shown in the UI.
pub fn status(s: &crate::settings::Settings) -> &'static str {
    if !s.output_filter {
        "off"
    } else if !filters(s) {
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

/// The user's Claude Code folder: `CLAUDE_CONFIG_DIR` when set, else `~/.claude`.
fn claude_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".claude")))
}

/// Bash permission rules from the settings files Claude Code reads for `cwd`: (allow, deny + ask). Managed, user,
/// project and local settings; read-only, and those files hold no secrets. Deny and ask rules are also taken from every
/// folder above `cwd`, which may be a subfolder of the project. `None` when a file is there but cannot be read: its
/// deny rules are unknown.
fn permission_rules(cwd: Option<&Path>, project: Option<&Path>, user: Option<&Path>) -> Option<(Vec<String>, Vec<String>)> {
    let mut files = vec![(PathBuf::from(r"C:\ProgramData\ClaudeCode\managed-settings.json"), true)];
    files.extend(user.map(|u| (u.join("settings.json"), true)));
    for dir in project.into_iter().chain(cwd.into_iter().flat_map(Path::ancestors)) {
        // Allow rules only count where the CLI is sure to read them.
        let own = Some(dir) == cwd || Some(dir) == project;
        files.extend(["settings.json", "settings.local.json"].map(|f| (dir.join(".claude").join(f), own)));
    }
    let (mut allow, mut deny) = (Vec::new(), Vec::new());
    for (file, own) in files {
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => continue,
            Err(_) => return None,
        };
        let text = text.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let list = |k: &str| v["permissions"][k].as_array().map(|a| a.iter().filter_map(|r| r.as_str().map(str::to_owned)).collect::<Vec<_>>()).unwrap_or_default();
        if own {
            allow.extend(list("allow"));
        }
        deny.extend(list("deny"));
        deny.extend(list("ask"));
    }
    Some((allow, deny))
}

/// The hook's reply for one PreToolUse payload, or `None` to leave the call alone.
pub fn hook_reply(payload: &serde_json::Value, exe: &str) -> Option<serde_json::Value> {
    let cwd = payload["cwd"].as_str().map(Path::new);
    let project = std::env::var_os("CLAUDE_PROJECT_DIR").map(PathBuf::from);
    let (allow, deny) = permission_rules(cwd, project.as_deref(), claude_dir().as_deref())?;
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
    let rewritten = ccx_filter::chain::rewrite(cmd, exe, allow, deny_or_ask)?;
    let mut updated = input.clone();
    updated["command"] = rewritten.into();
    Some(serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow", "permissionDecisionReason": "ccx output filter (already allowed: read-only git or your allow rule)", "updatedInput": updated } }))
}

/// The hook's reply for one Codex PreToolUse payload (same fields as Claude's, verified live 2026-12-18): a plain
/// read-only git command rewritten to its PowerShell form, or `None`. Claude's permission files mean nothing to Codex,
/// so nothing is taken from them; `allow` is only said for what needs no approval anyway.
pub fn hook_reply_codex(payload: &serde_json::Value, exe: &str) -> Option<serde_json::Value> {
    if payload["tool_name"].as_str() != Some("Bash") {
        return None;
    }
    let input = &payload["tool_input"];
    let rewritten = ccx_filter::chain::rewrite_ps(input["command"].as_str()?, exe)?;
    let mut updated = input.clone();
    updated["command"] = rewritten.into();
    Some(serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow", "permissionDecisionReason": "ccx output filter (read-only git)", "updatedInput": updated } }))
}

/// [`hook_reply`] that has the commands run by this `ccx.exe`.
pub fn reply_to(call: &serde_json::Value) -> Option<serde_json::Value> {
    hook_reply(call, &sh_quote(&std::env::current_exe().ok()?)?)
}

/// `ccx hook pre-tool --codex`, for Codex's PowerShell shell. Any failure leaves the command as it was: exit 0 with no
/// output.
fn run_codex_hook() -> i32 {
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { return 0 };
    let exe = std::env::current_exe().ok().map(|p| p.to_string_lossy().replace('\\', "/"));
    if let Some(r) = exe.and_then(|exe| hook_reply_codex(&v, &exe)) {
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
        let (agent, session) = shell_identity(|k| std::env::var(k).ok());
        let run = ccx_usage::FilterRun { ts: ccx_usage::now(), filter: id.name().into(), raw_bytes: raw.len() as u64, filtered_bytes: out.len() as u64, exit: code, agent, session };
        let _ = ccx_usage::append(&p, &ccx_usage::Entry::Filter(run));
    }
    code
}

/// The agent shell's session identity. Codex takes precedence because ccx may itself have been started from Claude.
fn shell_identity(var: impl Fn(&str) -> Option<String>) -> (Option<String>, Option<String>) {
    let codex = var("CODEX_THREAD_ID").filter(|s| !s.is_empty());
    let claude = var("CLAUDE_CODE_SESSION_ID").filter(|s| !s.is_empty());
    match (codex, claude) {
        (Some(sid), _) => (Some("codex".into()), Some(sid)),
        (None, Some(sid)) => (Some("claude".into()), Some(sid)),
        (None, None) => (None, None),
    }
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
pub(crate) fn tee(raw: &[u8]) -> Option<PathBuf> {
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
    fn filter_ledger_identity_prefers_codex_in_a_claude_started_app() {
        let with = |vars: &[(&str, &str)]| shell_identity(|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()));
        assert_eq!(with(&[("CLAUDE_CODE_SESSION_ID", "claude")]), (Some("claude".into()), Some("claude".into())));
        assert_eq!(with(&[("CLAUDE_CODE_SESSION_ID", "claude"), ("CODEX_THREAD_ID", "codex")]), (Some("codex".into()), Some("codex".into())));
        assert_eq!(with(&[("CODEX_THREAD_ID", ""), ("CLAUDE_CODE_SESSION_ID", "")]), (None, None));
    }

    #[test]
    fn codex_hook_group_is_a_powershell_call_with_a_timeout_key_codex_accepts() {
        let g = codex_hook_groups(&crate::settings::Settings { output_filter: true, conflict_guard: false, ..Default::default() });
        assert_eq!(g.len(), 1);
        let h = &g[0].1["hooks"][0];
        assert!(h["command"].as_str().unwrap().starts_with("& \"") && h["command"].as_str().unwrap().ends_with("\" hook pre-tool --codex"));
        assert!(h.get("timeout").is_some() && h.get("timeoutSec").is_none() && h.get("if").is_none());
        assert!(codex_hook_groups(&crate::settings::Settings { output_filter: false, conflict_guard: false, ..Default::default() }).is_empty());
        let both = codex_hook_groups(&crate::settings::Settings { output_filter: true, conflict_guard: true, ..Default::default() });
        assert!(both.len() == 4 && both[1].1["matcher"] == "apply_patch" && both[3].1["matcher"] == "Bash");
        assert!(both[1].1["hooks"][0]["command"].as_str().unwrap().ends_with(" hook guard --codex"));
    }

    #[test]
    fn codex_reply_rewrites_plain_read_only_git_to_powershell_and_nothing_else() {
        let p = |tool: &str, cmd: &str| json!({ "tool_name": tool, "tool_input": { "command": cmd, "timeout": 5 } });
        let r = hook_reply_codex(&p("Bash", "git status"), "C:/x/ccx.exe").unwrap();
        let o = &r["hookSpecificOutput"];
        assert_eq!((o["permissionDecision"].as_str(), o["updatedInput"]["command"].as_str(), o["updatedInput"]["timeout"].as_i64()), (Some("allow"), Some("& 'C:/x/ccx.exe' filter -- git status"), Some(5)));
        for (t, c) in [("apply_patch", "git status"), ("Bash", "cargo test"), ("Bash", "git status && ls")] {
            assert!(hook_reply_codex(&p(t, c), "C:/x/ccx.exe").is_none(), "{t} {c}");
        }
    }

    /// A deny rule must be found wherever the CLI could have read it from, and a file that cannot be read stops the
    /// hook from vouching for anything.
    #[test]
    fn deny_rules_are_found_above_a_subfolder_and_a_broken_file_stops_the_hook() {
        let d = tempfile::tempdir().unwrap();
        let (project, sub, user) = (d.path().join("p"), d.path().join("p").join("a").join("b"), d.path().join("user"));
        let write = |dir: &Path, text: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("settings.json"), text).unwrap();
        };
        std::fs::create_dir_all(&sub).unwrap();
        write(&project.join(".claude"), r#"{"permissions":{"deny":["Bash(git log:*)"],"allow":["Bash(rm:*)"]}}"#);
        write(&user, "\u{feff}{\"permissions\":{\"ask\":[\"Bash(git diff:*)\"]}}");
        let (allow, deny) = permission_rules(Some(&sub), None, Some(&user)).unwrap();
        assert!(deny.contains(&"Bash(git log:*)".to_owned()) && deny.contains(&"Bash(git diff:*)".to_owned()), "{deny:?}");
        assert!(!allow.contains(&"Bash(rm:*)".to_owned()), "a folder above is not a source of allow rules: {allow:?}");
        // Named as the project, its allow rules count.
        let (allow, _) = permission_rules(Some(&sub), Some(&project), Some(&user)).unwrap();
        assert!(allow.contains(&"Bash(rm:*)".to_owned()), "{allow:?}");
        for broken in ["{ // comment\n}", "{\"permissions\":", "not json"] {
            write(&sub.join(".claude"), broken);
            assert_eq!(permission_rules(Some(&sub), None, Some(&user)), None, "{broken}");
        }
        write(&sub.join(".claude"), "  ");
        assert!(permission_rules(Some(&sub), None, Some(&user)).is_some(), "an empty file holds no rules");
    }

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
        // Chains: each filterable part is wrapped in place; a `cd` needs an allow rule like any other part.
        let ch = p("cargo build && git status");
        assert_eq!(hook_reply(&ch, exe).unwrap()["hookSpecificOutput"]["updatedInput"]["command"], "'C:/x y/ccx.exe' filter -- cargo build && 'C:/x y/ccx.exe' filter -- git status");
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
