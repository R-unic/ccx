//! Build lock (docs/design/sessions.md#build-lock): one build or test at a time per checkout, across sessions.
//!
//! `ccx hook build-lock` runs only for build tools (each hook entry carries an `if` rule such as `Bash(*cargo *)`, so
//! no process starts for other commands; the leading `*` matches the command rewritten by `rtk` or ccx's own output
//! filter, which is what the Post hooks see):
//!
//! * **PreToolUse:** while another session holds the checkout's lock, wait (polling twice a second, at most
//!   [`MAX_WAIT`]). Then take it and let the command run. A wait of a second or more is reported to Claude in one line,
//!   so a slow call is not mistaken for a slow build. A build still waiting after [`ADVISE_AFTER`] is instead refused,
//!   once per blocking build, so Claude can do something else: `cargo` and `dotnet` are given a command that builds into
//!   separate output and so skips the lock, other tools are told to do work that needs no build first.
//! * **PostToolUse, PostToolUseFailure, PermissionDenied:** release it. An interrupted call gets none of these, so the
//!   app also releases a session's locks when its turn ends ([`release_session`]).
//!
//! The lock lives in `%APPDATA%\ccx\guard\locks\<checkout>.json` as a list of holders. A holder whose release never
//! came (a crash, a missed event) expires when its call's own timeout has passed, plus a minute. One session's own
//! parallel builds never wait for each other. A command run in the background waits but does not hold the lock: the
//! CLI reports it finished as soon as it starts. Any failure lets the command run as without ccx.
//!
//! One call can run several of these hooks at once (every `if` rule, for a command the CLI cannot parse), so only the
//! hook that enters the call in the lock reports its wait, and all of them refuse it together.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::guard::{self, Store};

pub const MARKER: &str = "[ccx lock]";
/// Longest wait before running anyway. The hook's own timeout in `--settings` is longer ([`HOOK_TIMEOUT_SECS`]).
pub const MAX_WAIT: Duration = Duration::from_secs(600);
pub const HOOK_TIMEOUT_SECS: u64 = 660;
const POLL: Duration = Duration::from_millis(500);
/// A build blocked this long is handed back to Claude with what to do instead. A multiple of [`POLL`].
const ADVISE_AFTER: Duration = Duration::from_secs(30);
/// The separate output dir it is offered, inside one the project already ignores (cargo's target dir, `bin` for
/// .NET), and kept between sessions, so only its first build is cold.
const SIDE_TARGET: &str = "ccx-side";
/// A wait shorter than this is not worth a line of context.
const REPORT_AFTER: Duration = Duration::from_secs(1);
/// The CLI's default and maximum Bash timeouts, in ms.
const BASH_DEFAULT_MS: u64 = 120_000;
const BASH_MAX_MS: u64 = 600_000;
const EXPIRY_MARGIN: u64 = 60;
/// A critical-section file older than this was left by a crashed hook.
const STALE_SECTION: Duration = Duration::from_secs(10);

/// The `if` rules of the hook entries (an `if` holds a single rule), without the tool: [`rules`] adds it. Post hooks
/// see the command after a PreToolUse hook rewrote it (`rtk cargo test`, `'<ccx.exe>' filter -- cargo test`; verified
/// on CLI 2.1.339), so each rule starts with `*`, which also matches nothing (`cargo test`) and, in PowerShell, a call
/// operator or a full path (`& "C:\...\cargo.exe" test`). `*npm *` covers `pnpm`, `*gradlew *` covers `./gradlew`;
/// `go` needs two rules, as `*go *` would match every `cargo` call.
pub const RULES: [&str; 12] = ["*cargo *", "*dotnet *", "go *", "* go *", "*npm *", "*yarn *", "*gradlew *", "*gradle *", "*mvn *", "*mvnw *", "*make *", "*msbuild *"];

/// The shell tools whose builds take the lock. Both share one lock per checkout.
pub const TOOLS: [&str; 2] = ["Bash", "PowerShell"];

/// [`RULES`] for one shell tool, such as `PowerShell(*cargo *)`.
pub fn rules(tool: &str) -> impl Iterator<Item = String> + '_ {
    RULES.iter().map(move |r| format!("{tool}({r})"))
}

/// Drop the wrappers a rewriting hook puts in front of a command: `rtk`, `rtk proxy`, `'<ccx.exe>' filter --`.
pub(crate) fn unwrap(w: &mut Vec<String>) {
    loop {
        let base = w.first().map(|f| f.rsplit(['/', '\\']).next().unwrap_or(f).to_ascii_lowercase());
        match base.as_deref() {
            Some("rtk" | "rtk.exe") => {
                w.remove(0);
                if w.first().is_some_and(|x| x == "proxy") {
                    w.remove(0);
                }
            }
            Some("ccx" | "ccx.exe") if w.get(1).is_some_and(|x| x == "filter") => {
                w.drain(..2);
                if w.first().is_some_and(|x| x == "--") {
                    w.remove(0);
                }
            }
            _ => return,
        }
    }
}

/// Does this simple command build or test (and so touch shared build output)? Version and help queries do not.
pub fn is_build(words: &[String]) -> bool {
    if words.is_empty() {
        return false;
    }
    let prog = program(words);
    let mut args = words[1..].iter().filter(|a| !a.starts_with('+'));
    let sub = args.clone().find(|a| !a.starts_with('-')).map(String::as_str);
    let first_arg = args.next().map(String::as_str);
    if matches!(first_arg, Some("--version" | "-V" | "-v" | "--help" | "-h" | "--info" | "--list-sdks")) {
        return false;
    }
    match prog.as_str() {
        "cargo" => matches!(sub, Some("build" | "b" | "test" | "t" | "check" | "c" | "clippy" | "run" | "r" | "bench" | "nextest" | "doc" | "install" | "fix" | "clean")),
        "dotnet" => matches!(sub, Some("build" | "test" | "run" | "publish" | "pack" | "restore" | "clean" | "msbuild")),
        "go" => matches!(sub, Some("build" | "test" | "run" | "vet" | "install" | "generate")),
        "npm" | "pnpm" => matches!(sub, Some("test" | "t" | "run" | "run-script" | "install" | "i" | "ci" | "build" | "exec" | "rebuild")),
        "yarn" => sub.is_none() || matches!(sub, Some("test" | "run" | "install" | "build" | "exec")),
        "gradlew" | "gradle" | "mvn" | "mvnw" | "make" | "msbuild" => true,
        _ => false,
    }
}

/// One build or test in a command.
struct Build {
    /// Its checkout, after any `cd`.
    dir: PathBuf,
    words: Vec<String>,
    /// The output dir the command names for itself: cargo's `CARGO_TARGET_DIR=` or `--target-dir`, .NET's
    /// `--artifacts-path`.
    target: Option<PathBuf>,
}

/// The program a command runs, without folder or extension, in lower case.
fn program(words: &[String]) -> String {
    let Some(first) = words.first() else { return String::new() };
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first).to_ascii_lowercase();
    base.trim_end_matches(".exe").trim_end_matches(".bat").trim_end_matches(".cmd").to_owned()
}

/// The value of `flag` among the program's own arguments (those before `--`).
fn flag_value<'a>(words: &'a [String], flag: &str) -> Option<&'a str> {
    let mut it = words.iter().take_while(|a| *a != "--");
    while let Some(a) = it.next() {
        if a == flag {
            return it.next().map(String::as_str);
        }
        if let Some(v) = a.strip_prefix(flag).and_then(|v| v.strip_prefix('=')) {
            return Some(v);
        }
    }
    None
}

/// Every build or test the command runs, in order. `tool` is the shell tool that runs it (`Bash` or `PowerShell`).
fn builds(tool: &str, cmd: &str, cwd: &Path) -> Vec<Build> {
    const VAR: &str = "CARGO_TARGET_DIR=";
    let mut dir = cwd.to_path_buf();
    let mut exported: Option<String> = None;
    let mut out = Vec::new();
    for mut w in crate::shell::simple_commands(tool, cmd) {
        if w.first().is_some_and(|x| x == "export") {
            exported = w.iter().find_map(|a| a.strip_prefix(VAR)).map(str::to_owned).or(exported);
            continue;
        }
        let mut env = exported.clone();
        while w.first().is_some_and(|x| x.contains('=') && !x.starts_with('-')) {
            let a = w.remove(0);
            env = a.strip_prefix(VAR).map(str::to_owned).or(env);
        }
        unwrap(&mut w);
        if w.first().is_some_and(|x| x == "cd") {
            if let Some(d) = w.get(1) {
                dir = guard::absolute(&dir, d);
            }
            continue;
        }
        if is_build(&w) {
            let own = match program(&w).as_str() {
                "cargo" => flag_value(&w, "--target-dir").map(str::to_owned).or(env),
                "dotnet" => flag_value(&w, "--artifacts-path").map(str::to_owned),
                _ => None,
            };
            let target = own.filter(|t| !t.is_empty()).map(|t| guard::absolute(&dir, &t));
            out.push(Build { dir: guard::repo_root(&dir).unwrap_or_else(|| dir.clone()), words: w, target });
        }
    }
    out
}

/// The checkout a command run by `tool` builds in (after any `cd`), or `None` if it runs no build.
pub fn build_dir(tool: &str, cmd: &str, cwd: &Path) -> Option<PathBuf> {
    builds(tool, cmd, cwd).into_iter().next().map(|b| b.dir)
}

/// Where cargo builds of `checkout` go when the command names no target dir: `env` (`CARGO_TARGET_DIR` as the session
/// has it), else `target-dir` from the nearest `.cargo/config.toml`, else `target`.
fn shared_target(checkout: &Path, env: Option<&str>) -> PathBuf {
    if let Some(e) = env.filter(|e| !e.is_empty()) {
        return guard::absolute(checkout, e);
    }
    for a in checkout.ancestors() {
        let text = ["config.toml", "config"].iter().find_map(|f| std::fs::read_to_string(a.join(".cargo").join(f)).ok());
        let set = text.as_deref().and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("target-dir")?.trim_start().strip_prefix('=')));
        if let Some(v) = set.and_then(|v| v.trim().split(['"', '\'']).nth(1)) {
            return guard::absolute(a, v);
        }
    }
    checkout.join("target")
}

fn session_target(checkout: &Path) -> PathBuf {
    // Not in tests: CI sets the variable, which would override the temp checkouts' own config.
    let env = std::env::var("CARGO_TARGET_DIR").ok().filter(|_| !cfg!(test));
    shared_target(checkout, env.as_deref())
}

/// What the lock guards: the checkout, or the separate output dir every build in the command writes to.
fn lock_dir(builds: &[Build]) -> Option<PathBuf> {
    let first = builds.first()?;
    let k = |p: &Path| guard::key(&p.to_string_lossy());
    // Where the tool writes anyway: naming it is no separation.
    let shared = || if program(&first.words) == "dotnet" { first.dir.join("artifacts") } else { session_target(&first.dir) };
    match &first.target {
        Some(t) if builds.iter().all(|b| b.target.as_deref().map(k) == Some(k(t))) && k(t) != k(&shared()) => Some(t.clone()),
        _ => Some(first.dir.clone()),
    }
}

/// What can be offered instead of waiting.
#[derive(Debug, PartialEq)]
enum Offer {
    /// A command that builds into separate output.
    Side(String),
    /// The tool could, but the separate output has never been built: its first build is a full one, which costs more
    /// than the wait, so nothing is offered.
    Cold,
    /// The tool has no separate output.
    None,
}

/// Has a build ever finished into this output dir? cargo writes `debug` or `release` under it, .NET its own folders.
fn is_warm(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// The command that builds one part of this into separate output, for the tools that can.
fn side_command(builds: &[Build]) -> Offer {
    let Some(checkout) = builds.first().map(|b| &b.dir) else { return Offer::None };
    let slashed = |p: &Path| p.to_string_lossy().replace('\\', "/");
    builds.iter().find_map(|b| {
        let prog = program(&b.words);
        let sub = b.words[1..].iter().find(|a| !a.starts_with(['-', '+']))?.as_str();
        let sub = match (prog.as_str(), sub) {
            ("cargo", "b") => "build",
            ("cargo", "t") => "test",
            ("cargo", "c") => "check",
            ("cargo", "nextest") => "nextest run",
            ("cargo", "build" | "test" | "check" | "clippy") | ("dotnet", "build" | "test" | "publish" | "pack") => sub,
            _ => return None,
        };
        // A flag, not a `CARGO_TARGET_DIR=` prefix, and single quotes: the same text runs in Bash and PowerShell.
        let (dir, text) = if prog == "cargo" {
            let dir = session_target(checkout).join(SIDE_TARGET);
            let text = format!("`cargo {sub} --target-dir '{}' -p <your crate>`", slashed(&dir));
            (dir, text)
        } else {
            let dir = checkout.join("bin").join(SIDE_TARGET);
            let text = format!("`dotnet {sub} <your project> --artifacts-path '{}'` (.NET 8 SDK or later)", slashed(&dir));
            (dir, text)
        };
        Some(if is_warm(&dir) { Offer::Side(text) } else { Offer::Cold })
    })
    .unwrap_or(Offer::None)
}

/// Byte ranges of the words of each simple command in `cmd`: split at `;`, `|`, `||`, `&&` and newlines outside
/// quotes, with `&` kept where it is the call operator or part of a redirect (`2>&1`). `None` for text whose words
/// cannot be told apart this simply: a backtick, `$(...)`, parentheses, braces, a lone `&` after a command, an open
/// quote. In Bash `\` escapes the next character; in PowerShell it is a plain character.
fn word_spans(tool: &str, cmd: &str) -> Option<Vec<Vec<(usize, usize)>>> {
    let ps = tool == "PowerShell";
    let chars: Vec<(usize, char)> = cmd.char_indices().collect();
    let mut segs: Vec<Vec<(usize, usize)>> = vec![Vec::new()];
    let (mut start, mut quote): (Option<usize>, Option<char>) = (None, None);
    let mut i = 0;
    while i < chars.len() {
        let (pos, c) = chars[i];
        let next = chars.get(i + 1).map(|x| x.1);
        let end_word = |segs: &mut Vec<Vec<(usize, usize)>>, start: &mut Option<usize>| {
            if let Some(s) = start.take() {
                segs.last_mut().unwrap().push((s, pos));
            }
        };
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if q == '"' && (c == '`' || (c == '$' && next == Some('('))) {
                return None;
            } else if q == '"' && c == '\\' && !ps {
                i += 1;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => {
                start.get_or_insert(pos);
                quote = Some(c);
            }
            '`' | '(' | ')' | '{' | '}' => return None,
            '\\' if !ps => {
                start.get_or_insert(pos);
                i += 1;
            }
            ' ' | '\t' | '\r' => end_word(&mut segs, &mut start),
            '\n' | ';' | '|' => {
                end_word(&mut segs, &mut start);
                segs.push(Vec::new());
            }
            '&' if next == Some('&') => {
                end_word(&mut segs, &mut start);
                segs.push(Vec::new());
                i += 1;
            }
            '&' if start.is_some() && (i > 0 && chars[i - 1].1 == '>' || next == Some('>')) => {}
            '&' if start.is_none() && segs.last().is_some_and(Vec::is_empty) && next.is_some_and(char::is_whitespace) => {
                segs.last_mut().unwrap().push((pos, pos + 1));
            }
            '&' => return None,
            _ => {
                start.get_or_insert(pos);
            }
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    if let Some(s) = start {
        segs.last_mut().unwrap().push((s, cmd.len()));
    }
    Some(segs)
}

/// A word without its quotes.
fn unquoted(w: &str) -> &str {
    w.trim_matches(['"', '\''])
}

/// `NAME=value`, which a shell takes as an environment variable for the command after it.
fn is_env_word(w: &str) -> bool {
    w.split_once('=').is_some_and(|(n, _)| n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The command rewritten to build into the separate output dir, and that dir, when it is safe to do so without asking
/// the model. Every build in it must be a `cargo` (build, check, test, clippy, run, bench, doc, `nextest run`) or
/// `dotnet` (build, test, publish, pack, run) call of one tool and checkout that names no output of its own, and the
/// separate output must have been built before. It may sit anywhere in a chain, after `cd`, `rtk`, `rtk proxy`,
/// `ccx filter --`, environment variables, a PowerShell call operator, or behind a quoted path. The flag goes right
/// after the subcommand, so what follows (`-p x`, `-- --nocapture`, `2>&1 | tail`) is untouched, and the same text
/// runs in Bash and PowerShell. The result is read back with the lock's own parser and used only if every build in it
/// then locks the separate dir; anything else is left to [`advice`].
fn redirect(tool: &str, cmd: &str, cwd: &Path, orig: &[Build]) -> Option<(String, PathBuf)> {
    let first = orig.first()?;
    if orig.iter().any(|b| b.target.is_some() || b.dir != first.dir) {
        return None;
    }
    let prog = program(&first.words);
    let (flag, dir, subs): (&str, PathBuf, &[&str]) = match prog.as_str() {
        "cargo" => ("--target-dir", session_target(&first.dir).join(SIDE_TARGET), &["build", "b", "test", "t", "check", "c", "clippy", "run", "r", "bench", "doc", "nextest"]),
        "dotnet" => ("--artifacts-path", first.dir.join("bin").join(SIDE_TARGET), &["build", "test", "publish", "pack", "run"]),
        _ => return None,
    };
    let text = dir.to_string_lossy().replace('\\', "/");
    if !is_warm(&dir) || text.contains(['\'', '`', '$']) {
        return None;
    }
    let mut at: Vec<usize> = Vec::new();
    for seg in word_spans(tool, cmd)? {
        let w: Vec<&str> = seg.iter().map(|&(a, b)| &cmd[a..b]).collect();
        let mut i = 0;
        while let Some(&x) = w.get(i) {
            let base = unquoted(x).rsplit(['/', '\\']).next().unwrap_or(x).to_ascii_lowercase();
            if x == "&" || is_env_word(x) {
                i += 1;
            } else if matches!(base.as_str(), "rtk" | "rtk.exe") {
                i += if w.get(i + 1) == Some(&"proxy") { 2 } else { 1 };
            } else if matches!(base.as_str(), "ccx" | "ccx.exe") && w.get(i + 1) == Some(&"filter") {
                i += if w.get(i + 2) == Some(&"--") { 3 } else { 2 };
            } else {
                break;
            }
        }
        if !w.get(i).is_some_and(|p| program(&[unquoted(p).to_owned()]) == prog) {
            continue;
        }
        let mut j = i + 1;
        while w.get(j).is_some_and(|a| a.starts_with(['+', '-'])) {
            j += 1;
        }
        let Some(sub) = w.get(j).filter(|s| subs.contains(s)) else { continue };
        if *sub == "nextest" {
            j += 1;
            if w.get(j) != Some(&"run") {
                continue;
            }
        }
        at.push(seg[j].1);
    }
    if at.len() != orig.len() {
        return None;
    }
    let mut new = cmd.to_owned();
    for end in at.into_iter().rev() {
        new.insert_str(end, &format!(" {flag} '{text}'"));
    }
    let read = builds(tool, &new, cwd);
    let k = |p: &Path| guard::key(&p.to_string_lossy());
    let same = read.len() == orig.len() && read.iter().zip(orig).all(|(a, b)| a.dir == b.dir && a.words.len() == b.words.len() + 2);
    (same && lock_dir(&read).as_deref().map(k) == Some(k(&dir))).then_some((new, dir))
}

/// What to tell a build blocked on the checkout to do instead of waiting. `None` when it should wait: it waits on a
/// separate output dir, or the only way round is a separate output that was never built.
fn advice(builds: &[Build]) -> Option<String> {
    if lock_dir(builds)? != builds.first()?.dir {
        return None;
    }
    Some(match side_command(builds) {
        Offer::Side(side) => format!("Don't wait it out if your own part is enough: build only that into separate output, which skips the lock: {side}. The output was built before, so this is not a full build. To wait for the shared build instead, send the same command again."),
        Offer::Cold => return None,
        Offer::None => "Don't wait it out: do any work that needs no build first. Send the same command again when you are ready to wait for it.".to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Holder {
    pub sid: String,
    /// The tool call's id, which the release names.
    pub id: String,
    pub cmd: String,
    pub since: u64,
    pub until: u64,
    /// Calls refused for waiting on this one, as `<session> <call>`: one per session.
    pub told: Vec<String>,
}

impl Holder {
    fn to_json(&self) -> Value {
        json!({ "sid": self.sid, "id": self.id, "cmd": self.cmd, "since": self.since, "until": self.until, "told": self.told })
    }
    fn from_json(v: &Value) -> Option<Holder> {
        Some(Holder { sid: v["sid"].as_str()?.to_owned(), id: v["id"].as_str()?.to_owned(), cmd: v["cmd"].as_str().unwrap_or("").to_owned(), since: v["since"].as_u64()?, until: v["until"].as_u64()?, told: v["told"].as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default() })
    }
}

/// One checkout's lock file.
pub struct Lock {
    file: PathBuf,
    section: PathBuf,
}

impl Lock {
    pub fn new(locks_dir: &Path, checkout: &Path) -> Lock {
        let name = guard::fingerprint(&guard::key(&checkout.to_string_lossy()));
        Lock { file: locks_dir.join(format!("{name}.json")), section: locks_dir.join(format!("{name}.lck")) }
    }

    /// Run `f` on the holder list with the section file held, writing back what it returns. `None` if the section
    /// could not be entered within 2 s (then the caller lets the command run).
    fn with<T>(&self, f: impl FnOnce(&mut Vec<Holder>) -> T) -> Option<T> {
        let _ = std::fs::create_dir_all(self.file.parent()?);
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&self.section) {
                Ok(_) => break,
                Err(_) if Instant::now() < end => {
                    let stale = std::fs::metadata(&self.section).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() > STALE_SECTION);
                    if stale {
                        let _ = std::fs::remove_file(&self.section);
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(_) => return None,
            }
        }
        let mut hs: Vec<Holder> = std::fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["holders"].as_array().map(|a| a.iter().filter_map(Holder::from_json).collect()))
            .unwrap_or_default();
        let out = f(&mut hs);
        let _ = std::fs::write(&self.file, json!({ "holders": hs.iter().map(Holder::to_json).collect::<Vec<_>>() }).to_string());
        let _ = std::fs::remove_file(&self.section);
        Some(out)
    }

    /// Take the lock unless another session holds it. Returns the other holders (empty = taken, or not needed), and
    /// whether this call was already entered by another of its hooks.
    pub fn try_take(&self, me: &Holder, hold: bool, now: u64) -> Option<(Vec<Holder>, bool)> {
        self.with(|hs| {
            hs.retain(|h| h.until >= now);
            let others: Vec<Holder> = hs.iter().filter(|h| h.sid != me.sid).cloned().collect();
            let entered = hs.iter().any(|h| h.id == me.id);
            if others.is_empty() && hold && !entered {
                hs.push(me.clone());
            }
            (others, entered)
        })
    }

    /// Hold it regardless (after giving up on waiting), so later sessions still see this build.
    /// `false` if another of this call's hooks had already entered it.
    pub fn force(&self, me: &Holder) -> bool {
        self.with(|hs| {
            let new = !hs.iter().any(|h| h.id == me.id);
            if new {
                hs.push(me.clone());
            }
            new
        })
        .unwrap_or(true)
    }

    /// Should `me` be refused for waiting on holder `id`? Yes unless an earlier call of its session was.
    pub fn tell(&self, me: &Holder, id: &str) -> bool {
        self.with(|hs| {
            let Some(h) = hs.iter_mut().find(|h| h.id == id) else { return false };
            match h.told.iter().find_map(|t| t.strip_prefix(me.sid.as_str())?.strip_prefix(' ')) {
                Some(call) => call == me.id,
                None => {
                    h.told.push(format!("{} {}", me.sid, me.id));
                    true
                }
            }
        })
        .unwrap_or(false)
    }

    pub fn release(&self, sid: &str, id: &str) -> bool {
        self.with(|hs| {
            let n = hs.len();
            hs.retain(|h| !(h.sid == sid && h.id == id));
            hs.len() != n
        })
        .unwrap_or(false)
    }
}

fn locks_dir(store_dir: &Path) -> PathBuf {
    store_dir.join("locks")
}

/// Release every lock `sid` holds. The app calls this when a turn of that session ends: no call of it can still be
/// running then (a background build holds nothing). It covers calls that end with no Post event at all, as an
/// interrupted call and a call another hook refused after this one took the lock do (checked on CLI 2.1.339); without
/// it their lock would stay until it expired, up to 11 minutes. Returns the number of holders released.
pub fn release_session(store_dir: &Path, sid: &str) -> usize {
    release_matching(store_dir, &format!("\"sid\":{}", json!(sid)), |h| h.sid == sid)
}

/// Release the lock call `id` of session `sid` holds, if any. The app calls this when the call's `tool_result`
/// arrives, which every call gets, however it ended: a refused or interrupted call releases at once instead of at the
/// end of the turn. Normally the Post hook has already released it, and this finds nothing.
pub fn release_call(store_dir: &Path, sid: &str, id: &str) -> usize {
    let _ = std::fs::remove_file(skip_file(store_dir, id));
    release_matching(store_dir, &format!("\"id\":{}", json!(id)), |h| h.sid == sid && h.id == id)
}

/// Remove the holders `gone` picks from every lock file that contains `needle` (files without it are not locked or
/// rewritten).
fn release_matching(store_dir: &Path, needle: &str, gone: impl Fn(&Holder) -> bool) -> usize {
    let Ok(rd) = std::fs::read_dir(locks_dir(store_dir)) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        let file = e.path();
        if file.extension().is_none_or(|x| x != "json") || !std::fs::read_to_string(&file).is_ok_and(|t| t.contains(needle)) {
            continue;
        }
        let lock = Lock { section: file.with_extension("lck"), file };
        n += lock
            .with(|hs| {
                let before = hs.len();
                hs.retain(|h| !gone(h));
                before - hs.len()
            })
            .unwrap_or(0);
    }
    n
}

/// Can this shell command take the lock (does it run a build or test)? No file system access, so the app can ask for
/// every call.
pub fn runs_build(tool: &str, cmd: &str) -> bool {
    crate::shell::simple_commands(tool, cmd).into_iter().any(|mut w| {
        while w.first().is_some_and(|x| x.contains('=') && !x.starts_with('-')) {
            w.remove(0);
        }
        unwrap(&mut w);
        is_build(&w)
    })
}

/// [`release_call`] from the app for finished calls, off the UI thread; a release that found a holder is logged as a
/// `lock` row (`call_end`): a call whose Post hook never came.
pub fn release_at_call_end(sid: String, ids: Vec<String>) {
    let Some(dir) = Store::default_dir() else { return };
    std::thread::spawn(move || {
        for id in ids {
            let t = Instant::now();
            if release_call(&dir, &sid, &id) > 0 {
                Store::new(&dir).log(&sid, "lock", "call_end", t, 0);
            }
        }
    });
}

/// [`release_session`] from the app at the end of a turn, off the UI thread, logged as a `lock` row (`turn_end`).
pub fn release_at_turn_end(sid: String) {
    let Some(dir) = Store::default_dir() else { return };
    std::thread::spawn(move || {
        let t = Instant::now();
        if release_session(&dir, &sid) > 0 {
            Store::new(&dir).log(&sid, "lock", "turn_end", t, 0);
        }
    });
}

/// The shell tool of a hook payload.
fn tool(payload: &Value) -> &str {
    payload["tool_name"].as_str().unwrap_or("Bash")
}

/// The holder this call would be, or `None` if it runs no build. The PowerShell tool's timeouts are taken to be the
/// Bash tool's (not checked against the CLI): they only set when a holder whose release never came expires.
fn holder(payload: &Value, now: u64) -> Option<(PathBuf, Holder, bool)> {
    let i = &payload["tool_input"];
    let cmd = i["command"].as_str()?;
    let cwd = PathBuf::from(payload["cwd"].as_str()?);
    let bs = builds(tool(payload), cmd, &cwd);
    let dir = lock_dir(&bs)?;
    let sid = payload["session_id"].as_str().filter(|s| !s.is_empty())?.to_owned();
    let id = payload["tool_use_id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("cmd:{}", guard::fingerprint(cmd)));
    let timeout = i["timeout"].as_u64().unwrap_or(BASH_DEFAULT_MS).min(BASH_MAX_MS);
    let bg = i["run_in_background"].as_bool() == Some(true);
    // Others are told this: the build itself, not the start of a chain that may open with a `cd` or a script.
    let short: String = bs.first()?.words.join(" ").chars().take(80).collect();
    Some((dir, Holder { sid, id, cmd: short, since: now, until: now + timeout / 1000 + EXPIRY_MARGIN, told: Vec::new() }, !bg))
}

fn who(hs: &[Holder], peers: &std::collections::HashMap<String, guard::Peer>) -> String {
    let h = &hs[0];
    let name = match peers.get(&h.sid) {
        Some(guard::Peer { name: Some(n), .. }) => format!("session \"{n}\""),
        _ => format!("session {}", h.sid.chars().take(8).collect::<String>()),
    };
    format!("{name}'s `{}`", h.cmd)
}

/// PreToolUse: wait for the lock and take it. `sleep` is injected so tests do not wait for real.
pub fn acquire(store_dir: &Path, payload: &Value, max_wait: Duration, mut sleep: impl FnMut(Duration), clock: impl Fn() -> u64) -> (&'static str, Option<Value>) {
    let Some((dir, me, hold)) = holder(payload, clock()) else { return ("pass", None) };
    let lock = Lock::new(&locks_dir(store_dir), &dir);
    let start = Instant::now();
    let mut waited = Duration::ZERO;
    let mut first: Option<Vec<Holder>> = None;
    // How long the holder had already run when this call arrived: a build that is old is likely to run long, so it
    // counts toward ADVISE_AFTER instead of making this call wait the full time again.
    let mut ran_before = Duration::ZERO;
    let mut considered = false;
    loop {
        let Some((others, entered)) = lock.try_take(&me, hold, clock()) else { return ("pass", None) };
        if others.is_empty() {
            if entered {
                return ("held", None);
            }
            break;
        }
        if first.is_none() {
            ran_before = Duration::from_secs(clock().saturating_sub(others[0].since));
        }
        if !considered && waited + ran_before >= ADVISE_AFTER {
            considered = true;
            let cmd = payload["tool_input"]["command"].as_str().unwrap_or("");
            let bs = builds(tool(payload), cmd, Path::new(payload["cwd"].as_str().unwrap_or("")));
            // Preferred: run it in the separate output at once, no refused turn. The release hook sees the rewritten
            // command, so the lock that guards the separate dir is the one taken here. A hook that loses the race
            // with another rewriter (rtk, the output filter) leaves the command as written, which then runs
            // alongside the other build; cargo's own lock on its output dir keeps that safe.
            let cwd = Path::new(payload["cwd"].as_str().unwrap_or(""));
            if let Some((new_cmd, side)) = redirect(tool(payload), cmd, cwd, &bs) {
                if hold {
                    Lock::new(&locks_dir(store_dir), &side).force(&me);
                }
                let mut input = payload["tool_input"].clone();
                input["command"] = new_cmd.into();
                let w = who(&others, &Store::new(store_dir).peers());
                let note = format!("{MARKER} {w} had been building in this checkout for {} s, so this ran into the separate output `{}` (built before) instead of waiting. It builds the working tree as it is now.", (waited + ran_before).as_secs(), side.to_string_lossy().replace('\\', "/"));
                return ("redirected", Some(json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "updatedInput": input, "additionalContext": note } })));
            }
            let advice = advice(&bs);
            if let Some(advice) = advice.filter(|_| lock.tell(&me, &others[0].id)) {
                let w = who(&others, &Store::new(store_dir).peers());
                return ("advised", Some(refusal(format!("{MARKER} Not run: {w} has been building in this checkout for {} s. Nothing in this call ran, file edits included. {advice}", (waited + ran_before).as_secs()))));
            }
        }
        first.get_or_insert(others);
        let skipped = std::fs::remove_file(skip_file(store_dir, &me.id)).is_ok();
        if skipped || waited >= max_wait {
            if hold && !lock.force(&me) {
                return ("held", None);
            }
            let w = who(first.as_deref().unwrap_or_default(), &Store::new(store_dir).peers());
            return ("gave_up", Some(context(format!("{MARKER} Waited {} s for {w} in this checkout, then ran anyway alongside it. If this failed on a locked file, run it again.", waited.as_secs()))));
        }
        sleep(POLL);
        waited += POLL;
    }
    let real = start.elapsed().max(waited);
    match first {
        Some(hs) if real >= REPORT_AFTER => {
            let w = who(&hs, &Store::new(store_dir).peers());
            ("waited", Some(context(format!("{MARKER} Waited {} s for {w} to finish in this checkout before running this.", real.as_secs()))))
        }
        _ => (if hold { "held" } else { "pass" }, None),
    }
}

/// The marker that tells a waiting hook to stop waiting for call `id`.
fn skip_file(store_dir: &Path, id: &str) -> PathBuf {
    locks_dir(store_dir).join(format!("skip-{}.flag", guard::fingerprint(id)))
}

/// "Run in background" on a call that may still be waiting in the hook: the CLI cannot detach a call that has not
/// started, so make the hook run it now, alongside the other build. A call not waiting leaves a marker nobody reads,
/// so it is removed again by the caller's next sweep (`release_call`).
pub fn stop_waiting(store_dir: &Path, id: &str) {
    let _ = std::fs::create_dir_all(locks_dir(store_dir));
    let _ = std::fs::write(skip_file(store_dir, id), b"");
}

fn context(text: String) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "additionalContext": text } })
}

fn refusal(text: String) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": text } })
}

/// After the call (done, failed or refused): release.
pub fn release(store_dir: &Path, payload: &Value) -> &'static str {
    let Some((dir, me, _)) = holder(payload, 0) else { return "pass" };
    if Lock::new(&locks_dir(store_dir), &dir).release(&me.sid, &me.id) {
        "released"
    } else {
        "pass"
    }
}

/// `ccx hook build-lock`: always exits 0; any failure prints nothing.
pub fn run_hook() -> i32 {
    let t = Instant::now();
    let mut s = String::new();
    if std::io::stdin().read_to_string(&mut s).is_err() || std::env::var_os("CCX_NO_BUILD_LOCK").is_some() {
        return 0;
    }
    let Ok(v) = serde_json::from_str::<Value>(&s) else { return 0 };
    let Some(dir) = Store::default_dir() else { return 0 };
    let (outcome, out) = std::panic::catch_unwind(|| match v["hook_event_name"].as_str() {
        Some("PreToolUse") => acquire(&dir, &v, MAX_WAIT, std::thread::sleep, guard::now),
        Some("PostToolUse" | "PostToolUseFailure" | "PermissionDenied") => (release(&dir, &v), None),
        _ => ("pass", None),
    })
    .unwrap_or(("panic", None));
    let chars = out.as_ref().and_then(|o| o["hookSpecificOutput"]["additionalContext"].as_str().or(o["hookSpecificOutput"]["permissionDecisionReason"].as_str()).map(str::len)).unwrap_or(0);
    if let Some(o) = &out {
        let mut so = std::io::stdout();
        let _ = so.write_all(o.to_string().as_bytes());
        let _ = so.flush();
    }
    Store::new(&dir).log_tool(v["session_id"].as_str().unwrap_or(""), "lock", outcome, t, chars, v["tool_name"].as_str());
    0
}

/// The hook command for `--settings`, or `None` when the lock is off or `ccx.exe` cannot be named.
pub fn hook_command(s: &crate::settings::Settings) -> Option<String> {
    if !s.build_lock {
        return None;
    }
    Some(format!("{} hook build-lock", crate::filter_cmd::sh_quote(&crate::hot::exe_path()?)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn w(s: &str) -> Vec<String> {
        ccx_filter::split_words(s).unwrap()
    }

    fn call(sid: &str, id: &str, event: &str, cwd: &Path, cmd: &str) -> Value {
        json!({ "session_id": sid, "tool_use_id": id, "hook_event_name": event, "cwd": cwd.to_string_lossy(), "tool_name": "Bash", "tool_input": { "command": cmd, "timeout": 300000 } })
    }

    #[test]
    fn knows_builds_from_queries() {
        for b in ["cargo test -p x", "cargo +nightly build", "cargo -q t", "dotnet build", "./gradlew build", "npm test", "yarn", "make", "go test ./..."] {
            assert!(is_build(&w(b)), "{b}");
        }
        for n in ["cargo --version", "cargo fmt", "dotnet --info", "npm view x", "git status", "go version", "gradlew --help"] {
            assert!(!is_build(&w(n)), "{n}");
        }
        let cwd = Path::new(r"C:\nowhere-repo");
        let bash = |c: &str| build_dir("Bash", c, cwd);
        assert_eq!(bash("cd sub && cargo test 2>&1 | tail"), Some(cwd.join("sub")));
        assert_eq!(bash("cargo fmt && git diff"), None);
        // What PostToolUse sees after rtk or ccx's output filter rewrote the command.
        for wrapped in ["rtk cargo test", "rtk proxy cargo test", "'C:/x y/ccx.exe' filter -- cargo test", "/c/x/rtk.exe cargo build"] {
            assert_eq!(bash(wrapped), Some(cwd.to_path_buf()), "{wrapped}");
        }
        assert_eq!(bash("rtk git status"), None);
        assert_eq!(bash("ccx.exe filter -- cargo fmt"), None);
    }

    #[test]
    fn reads_powershell_builds() {
        let cwd = Path::new(r"C:\nowhere-repo");
        let ps = |c: &str| build_dir("PowerShell", c, cwd);
        for b in [r#"& "C:\Users\x y\.cargo\bin\cargo.exe" test"#, r".\gradlew.bat build", "Cargo test --workspace 2>&1 | Select-String error", "git status; dotnet build"] {
            assert_eq!(ps(b), Some(cwd.to_path_buf()), "{b}");
        }
        for (c, sub) in [(r"Set-Location sub\a; cargo build", r"sub\a"), ("sl sub; cargo build", "sub"), ("Push-Location sub\ncargo test", "sub"), ("cd sub && cargo test", "sub")] {
            assert_eq!(ps(c), Some(cwd.join(sub)), "{c}");
        }
        // Not read as builds: these pass without the lock.
        for n in ["Start-Process cargo -ArgumentList test", "cmd /c \"cargo test\"", "& $cargo test", "Get-ChildItem | ForEach-Object { cargo test }", "cargo fmt"] {
            assert_eq!(ps(n), None, "{n}");
        }
        // The Bash reading of a backslashed program does not find the build.
        assert_eq!(build_dir("Bash", r".\gradlew.bat build", cwd), None);
        // `$env:CARGO_TARGET_DIR` names the output of the builds after it, like `export`.
        let side = builds("PowerShell", "$env:CARGO_TARGET_DIR = 'D:/side'; cargo test -p x", cwd);
        assert_eq!(side[0].target, Some(PathBuf::from("D:/side")));
    }

    fn ps_call(sid: &str, id: &str, event: &str, cwd: &Path, cmd: &str) -> Value {
        let mut v = call(sid, id, event, cwd, cmd);
        v["tool_name"] = "PowerShell".into();
        v
    }

    /// Both shells share one lock per checkout: a PowerShell build waits for a Bash one and the other way round, and
    /// every event that ends a PowerShell call releases it.
    #[test]
    fn powershell_and_bash_builds_wait_for_each_other() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        let clock = || 1_000;
        assert_eq!(acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!(), clock).0, "held");
        let polls = Cell::new(0);
        let (outcome, out) = acquire(
            d,
            &ps_call("B", "b1", "PreToolUse", r, r#"& "C:\x\cargo.exe" build"#),
            MAX_WAIT,
            |_| {
                polls.set(polls.get() + 1);
                if polls.get() == 3 {
                    assert_eq!(release(d, &call("A", "a1", "PostToolUse", r, "rtk cargo test")), "released");
                }
            },
            clock,
        );
        assert_eq!((outcome, polls.get()), ("waited", 3));
        assert!(out.unwrap()["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("session A's `cargo test`"));
        // Now the Bash build waits for the PowerShell one.
        assert_eq!(acquire(d, &call("C", "c1", "PreToolUse", r, "cargo check"), Duration::ZERO, |_| {}, clock).0, "gave_up");
        release(d, &call("C", "c1", "PostToolUse", r, "cargo check"));
        // Each ending event releases a PowerShell build, read with the same parser as when it was taken.
        for (i, event) in ["PostToolUse", "PostToolUseFailure", "PermissionDenied"].iter().enumerate() {
            let id = format!("b{}", i + 2);
            let cmd = r#"Set-Location .; & "C:\x\cargo.exe" build"#;
            release(d, &ps_call("B", "b1", "PostToolUse", r, cmd));
            assert_eq!(acquire(d, &ps_call("B", &id, "PreToolUse", r, cmd), MAX_WAIT, |_| panic!(), clock).0, "held");
            assert_eq!(release(d, &ps_call("B", &id, event, r, cmd)), "released", "{event}");
            assert_eq!(acquire(d, &call("D", &id, "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!("released on {event}"), clock).0, "held");
            release(d, &call("D", &id, "PostToolUse", r, "cargo test"));
        }
    }

    /// An interrupted build gets no Post event: the end of its session's turn lets go of every lock the session holds,
    /// in every checkout, and of nobody else's.
    #[test]
    fn the_end_of_a_turn_releases_what_no_post_event_did() {
        let (s, r1, r2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let d = s.path();
        let clock = || 1_000;
        assert_eq!(acquire(d, &ps_call("A", "a1", "PreToolUse", r1.path(), "cargo build"), MAX_WAIT, |_| {}, clock).0, "held");
        assert_eq!(acquire(d, &call("A", "a2", "PreToolUse", r2.path(), "cargo test"), MAX_WAIT, |_| {}, clock).0, "held");
        assert_eq!(acquire(d, &call("A2", "x1", "PreToolUse", r2.path(), "cargo test"), Duration::ZERO, |_| {}, clock).0, "gave_up");
        assert_eq!(release_session(d, "A"), 2);
        assert_eq!(release_session(d, "A"), 0);
        assert_eq!(acquire(d, &call("B", "b1", "PreToolUse", r1.path(), "cargo test"), MAX_WAIT, |_| panic!("A let go"), clock).0, "held");
        // A2 (whose id starts like A's) still holds r2.
        assert_eq!(acquire(d, &call("C", "c1", "PreToolUse", r2.path(), "cargo test"), Duration::ZERO, |_| {}, clock).0, "gave_up");
    }

    /// A refused or interrupted build is released as soon as its result arrives, by its call id, leaving the session's
    /// other builds and other sessions' holders alone.
    #[test]
    fn a_finished_call_releases_its_own_lock_only() {
        let (s, r1, r2) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let d = s.path();
        let clock = || 1_000;
        acquire(d, &ps_call("A", "a1", "PreToolUse", r1.path(), "cargo build"), MAX_WAIT, |_| {}, clock);
        acquire(d, &call("A", "a2", "PreToolUse", r2.path(), "cargo test"), MAX_WAIT, |_| {}, clock);
        // Another session's call with the same id (ids are per session) is not touched.
        assert_eq!(release_call(d, "B", "a1"), 0);
        assert_eq!(release_call(d, "A", "a1"), 1);
        assert_eq!(release_call(d, "A", "a1"), 0, "already gone, as after a Post hook");
        assert_eq!(acquire(d, &call("B", "b1", "PreToolUse", r1.path(), "cargo test"), MAX_WAIT, |_| panic!("a1 let go"), clock).0, "held");
        assert_eq!(acquire(d, &call("C", "c1", "PreToolUse", r2.path(), "cargo test"), Duration::ZERO, |_| {}, clock).0, "gave_up", "a2 still holds");
    }

    #[test]
    fn tells_which_commands_can_hold_the_lock() {
        for (tool, c) in [("Bash", "CARGO_TARGET_DIR=x rtk cargo test"), ("Bash", "cd a && make"), ("PowerShell", r#"& "C:\x\cargo.exe" build"#), ("PowerShell", "Set-Location a; npm test")] {
            assert!(runs_build(tool, c), "{tool}: {c}");
        }
        for (tool, c) in [("Bash", "cargo fmt"), ("Bash", "git status"), ("PowerShell", "cargo --version"), ("PowerShell", "Start-Process cargo")] {
            assert!(!runs_build(tool, c), "{tool}: {c}");
        }
    }

    /// Mark both separate output dirs as built before, which is what makes them worth offering.
    fn warm(repo: &Path) {
        for dir in [repo.join("target").join(SIDE_TARGET).join("debug"), repo.join("bin").join(SIDE_TARGET).join("Debug")] {
            std::fs::create_dir_all(dir).unwrap();
        }
    }

    /// The offer of separate output is the same text in both shells, and taking it skips the lock in either.
    #[test]
    fn the_advice_runs_in_both_shells() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        warm(r);
        acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test --workspace"), MAX_WAIT, |_| {}, || 1_000);
        let reason = |v: Value| {
            let (outcome, out) = acquire(d, &v, MAX_WAIT, |_| {}, || 1_000);
            assert_eq!(outcome, "advised");
            out.unwrap()["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_owned()
        };
        // A `$(...)` argument cannot be rewritten, so it is refused instead.
        let from_ps = reason(ps_call("B", "b1", "PreToolUse", r, "cargo test $(echo)"));
        let from_bash = reason(call("C", "c1", "PreToolUse", r, "cargo test $(echo)"));
        assert_eq!(from_ps, from_bash);
        let offer = from_ps.split('`').nth(3).unwrap().replace("<your crate>", "x");
        assert!(offer.starts_with("cargo test --target-dir '") && offer.ends_with("/ccx-side' -p x") && !offer.contains("CARGO_TARGET_DIR"), "{offer}");
        assert_eq!(acquire(d, &ps_call("B", "b2", "PreToolUse", r, &offer), Duration::ZERO, |_| {}, || 1_000).0, "held");
        assert_eq!(release(d, &ps_call("B", "b2", "PostToolUse", r, &offer)), "released");
        assert_eq!(acquire(d, &call("C", "c2", "PreToolUse", r, &offer), Duration::ZERO, |_| {}, || 1_000).0, "held");
    }

    /// A build the release hook sees rewritten still releases the lock it took under its plain form.
    #[test]
    fn a_rewritten_build_releases_its_lock() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        assert_eq!(acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| {}, || 1_000).0, "held");
        assert_eq!(release(d, &call("A", "a1", "PostToolUseFailure", r, "rtk cargo test")), "released");
        assert_eq!(acquire(d, &call("B", "b1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!("released"), || 1_001).0, "held");
    }

    /// B waits while A builds, takes the lock once A releases, and is told how long it waited.
    #[test]
    fn a_second_session_waits_for_the_first_build() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        let clock = || 1_000;
        assert_eq!(acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!("A must not wait"), clock), ("held", None));
        // A's own second build in parallel does not wait.
        assert_eq!(acquire(d, &call("A", "a2", "PreToolUse", r, "cargo build"), MAX_WAIT, |_| panic!("no self-wait"), clock).0, "held");
        // B polls until A's builds end (released on the third poll).
        let polls = Cell::new(0);
        let (outcome, out) = acquire(
            d,
            &call("B", "b1", "PreToolUse", r, "cargo test"),
            MAX_WAIT,
            |_| {
                polls.set(polls.get() + 1);
                if polls.get() == 2 {
                    assert_eq!(release(d, &call("A", "a1", "PostToolUse", r, "cargo test")), "released");
                    assert_eq!(release(d, &call("A", "a2", "PostToolUseFailure", r, "cargo build")), "released");
                }
            },
            clock,
        );
        assert_eq!((outcome, polls.get()), ("waited", 2));
        let t = out.unwrap()["hookSpecificOutput"]["additionalContext"].as_str().unwrap().to_owned();
        assert!(t.starts_with(MARKER) && t.contains("`cargo test`") && t.contains("session A"), "{t}");
        // Another hook of B's same call, finding it entered, says nothing.
        let again = Cell::new(false);
        let (outcome, out) = acquire(d, &call("B", "b1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| again.set(true), clock);
        assert_eq!((outcome, out, again.get()), ("held", None, false));
        // Now A waits for B; a refused call releases too.
        assert_eq!(acquire(d, &call("A", "a3", "PreToolUse", r, "cargo test"), Duration::ZERO, |_| {}, clock).0, "gave_up");
        assert_eq!(release(d, &call("B", "b1", "PermissionDenied", r, "cargo test")), "released");
        // Non-builds never touch the lock.
        assert_eq!(acquire(d, &call("C", "c1", "PreToolUse", r, "cargo fmt"), MAX_WAIT, |_| panic!(), clock), ("pass", None));
    }

    #[test]
    fn run_in_background_ends_the_wait_of_that_call_only() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        let clock = || 1_000;
        assert_eq!(acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!(), clock).0, "held");
        // A marker for another call changes nothing: B waits until the sleep hook releases A.
        stop_waiting(d, "other");
        let polls = Cell::new(0);
        let out = acquire(d, &call("B", "b1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| {
            polls.set(polls.get() + 1);
            if polls.get() == 2 {
                stop_waiting(d, "b1");
            }
        }, clock);
        assert_eq!((out.0, polls.get()), ("gave_up", 2));
        assert!(!skip_file(d, "b1").exists(), "the marker is used up");
        assert!(skip_file(d, "other").exists());
    }

    #[test]
    fn a_build_with_its_own_target_dir_does_not_wait_for_the_checkout() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        std::fs::create_dir_all(r.join(".cargo")).unwrap();
        std::fs::write(r.join(".cargo/config.toml"), "[build]
target-dir = \"out\"
").unwrap();
        assert_eq!(shared_target(r, None), r.join("out"));
        assert_eq!(shared_target(r, Some("env-dir")), r.join("env-dir"));
        let run = |sid: &str, id: &str, cmd: &str| acquire(d, &call(sid, id, "PreToolUse", r, cmd), Duration::ZERO, |_| {}, || 1_000).0;
        assert_eq!(run("A", "a1", "cargo test --workspace"), "held");
        for (id, own) in [("b1", "CARGO_TARGET_DIR=side cargo test -p x"), ("b2", "cargo test --target-dir=side2"), ("b3", "export CARGO_TARGET_DIR=side3 && cargo check")] {
            assert_eq!(run("B", id, own), "held", "{own}");
        }
        // Two sessions in the same separate dir still take turns, and a release finds its lock.
        assert_eq!(run("C", "c1", "CARGO_TARGET_DIR=side rtk cargo build"), "gave_up");
        assert_eq!(release(d, &call("B", "b1", "PostToolUse", r, "CARGO_TARGET_DIR=side rtk cargo test -p x")), "released");
        // Naming the shared dir, or building there later in the chain, is no way around the lock.
        for shared in ["cargo test --target-dir out", "CARGO_TARGET_DIR=side4 cargo build && cargo test", "cargo test -- --target-dir side5"] {
            assert_eq!(run("D", shared, shared), "gave_up", "{shared}");
        }
    }

    #[test]
    fn a_long_blocked_build_is_handed_back_once() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        let run = |sid: &str, id: &str, cmd: &str, max: u64| {
            let slept = Cell::new(Duration::ZERO);
            let (outcome, out) = acquire(d, &call(sid, id, "PreToolUse", r, cmd), Duration::from_secs(max), |p| slept.set(slept.get() + p), || 1_000);
            (outcome, out, slept.get())
        };
        run("A", "a1", "cargo test --workspace", 0);
        // Output never built is not offered, however long the wait: its first build costs more than waiting.
        let (outcome, _, slept) = run("B", "b-cold", "cargo test", 90);
        assert_eq!((outcome, slept), ("gave_up", Duration::from_secs(90)));
        release(d, &call("B", "b-cold", "PostToolUse", r, "cargo test"));
        assert_eq!(run("C", "c-cold", "dotnet test", 40).0, "gave_up");
        release(d, &call("C", "c-cold", "PostToolUse", r, "dotnet test"));
        warm(r);
        // A short wait is left alone.
        assert_eq!(run("B", "b0", "cargo test", 29).0, "gave_up");
        release(d, &call("B", "b0", "PostToolUse", r, "cargo test"));
        let (outcome, out, slept) = run("B", "b1", "cargo t --workspace $(echo)", 600);
        assert_eq!((outcome, slept), ("advised", ADVISE_AFTER));
        let out = out.unwrap();
        assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
        let t = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(t.contains("`cargo test --workspace`") && t.contains("`cargo test --target-dir '") && t.contains("ccx-side' -p <your crate>`"), "{t}");
        // The same call's other hooks refuse it too, instead of waiting on.
        assert_eq!(run("B", "b1", "cargo t --workspace $(echo)", 600).0, "advised");
        // Sent again, it waits for the lock.
        assert_eq!(run("B", "b2", "cargo t --workspace $(echo)", 60).0, "gave_up");
        release(d, &call("B", "b2", "PostToolUse", r, "cargo test"));
        // .NET gets its own separate output; a tool without any is told to work on something else meanwhile.
        let reason = |sid: &str, id: &str, cmd: &str| {
            let (outcome, out, _) = run(sid, id, cmd, 600);
            assert_eq!(outcome, "advised", "{cmd}");
            out.unwrap()["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().to_owned()
        };
        let t = reason("C", "c1", "dotnet test -c Release $(echo)");
        assert!(t.contains("`dotnet test <your project> --artifacts-path '") && t.contains("/bin/ccx-side'`"), "{t}");
        for (sid, cmd) in [("D", "npm test"), ("E", "./gradlew build"), ("F", "cargo install x"), ("G", "make")] {
            let t = reason(sid, sid, cmd);
            assert!(t.contains("work that needs no build") && !t.contains("ccx-side"), "{t}");
        }
        // Taking the .NET offer skips the lock; naming the shared artifacts dir does not.
        assert_eq!(run("H", "h1", "dotnet test x --artifacts-path bin/ccx-side", 0).0, "held");
        assert_eq!(run("I", "i1", "dotnet build --artifacts-path=artifacts", 0).0, "gave_up");
    }

    #[test]
    fn a_refusal_quotes_the_build_and_says_nothing_ran() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        warm(r);
        let chain = "cd . && cat > edit.py <<'E'\nprint(1)\nE\nrtk cargo test --workspace";
        acquire(d, &call("A", "a1", "PreToolUse", r, chain), MAX_WAIT, |_| {}, || 1_000);
        let (outcome, out) = acquire(d, &call("B", "b1", "PreToolUse", r, "cargo test -p x $(echo)"), MAX_WAIT, |_| {}, || 1_100);
        assert_eq!(outcome, "advised");
        let out = out.unwrap();
        let t = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
        assert!(t.contains("`cargo test --workspace` has been building") && !t.contains("edit.py"), "{t}");
        assert!(t.contains("Nothing in this call ran, file edits included."), "{t}");
    }

    /// The time the holder had already run counts toward the 30 s, so a build that is old is not waited on again.
    #[test]
    fn an_old_build_is_handed_back_sooner() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        warm(r);
        acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test --workspace"), MAX_WAIT, |_| {}, || 1_000);
        let run = |id: &str, now: u64| {
            let slept = Cell::new(Duration::ZERO);
            let (outcome, out) = acquire(d, &call("B", id, "PreToolUse", r, "cargo test -p x $(echo)"), MAX_WAIT, |p| slept.set(slept.get() + p), move || now);
            (outcome, out, slept.get())
        };
        // 20 s into A's build: 10 s more to wait.
        let (outcome, out, slept) = run("b1", 1_020);
        assert_eq!((outcome, slept), ("advised", Duration::from_secs(10)));
        assert!(out.unwrap()["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("for 30 s"));
        // 100 s in: no wait at all (a different session, so it is told again).
        let slept = Cell::new(Duration::ZERO);
        let (outcome, out) = acquire(d, &call("C", "c1", "PreToolUse", r, "cargo test -p x $(echo)"), MAX_WAIT, |p| slept.set(slept.get() + p), || 1_100);
        assert_eq!((outcome, slept.get()), ("advised", Duration::ZERO));
        assert!(out.unwrap()["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().contains("for 100 s"));
    }

    /// A plain cargo or dotnet build that would be handed back is rewritten into the built separate output instead, so
    /// no turn is lost, and the rewritten command releases the lock that was taken for it.
    #[test]
    fn a_plain_build_is_rewritten_into_the_separate_output() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        let side = r.join("target").join(SIDE_TARGET);
        let text = |p: &Path| p.to_string_lossy().replace('\\', "/");
        acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test --workspace"), MAX_WAIT, |_| {}, || 1_000);
        let rewritten = |tool_call: Value| {
            let (outcome, out) = acquire(d, &tool_call, MAX_WAIT, |_| {}, || 1_100);
            (outcome, out)
        };
        // Never built there: waits (no rewrite).
        assert_eq!(acquire(d, &call("B", "b0", "PreToolUse", r, "cargo test -p x"), Duration::ZERO, |_| {}, || 1_100).0, "gave_up");
        release(d, &call("B", "b0", "PostToolUse", r, "cargo test -p x"));
        warm(r);
        let (outcome, out) = rewritten(call("B", "b1", "PreToolUse", r, "cargo -q test -p x -- --nocapture 2>&1 | tail -5"));
        assert_eq!(outcome, "redirected");
        let out = out.unwrap();
        let h = &out["hookSpecificOutput"];
        assert!(h.get("permissionDecision").is_none(), "the normal permission check runs on the new command");
        assert_eq!(h["updatedInput"]["command"], format!("cargo -q test --target-dir '{}' -p x -- --nocapture 2>&1 | tail -5", text(&side)));
        assert_eq!(h["updatedInput"]["timeout"], 300000, "the rest of the input is kept");
        assert!(h["additionalContext"].as_str().unwrap().contains("for 100 s"));
        // The same call's other hooks rewrite it the same way.
        assert_eq!(rewritten(call("B", "b1", "PreToolUse", r, "cargo -q test -p x -- --nocapture 2>&1 | tail -5")).1.unwrap(), out);
        // Another session's build into the same separate output waits for it; the rewritten command releases it.
        let new_cmd = h["updatedInput"]["command"].as_str().unwrap();
        assert_eq!(acquire(d, &call("C", "c1", "PreToolUse", r, new_cmd), Duration::ZERO, |_| {}, || 1_100).0, "gave_up");
        release(d, &call("C", "c1", "PostToolUse", r, new_cmd));
        assert_eq!(release(d, &call("B", "b1", "PostToolUse", r, new_cmd)), "released");
        // PowerShell gets the same text; dotnet its own flag.
        let ps = rewritten(ps_call("D", "d1", "PreToolUse", r, "cargo build")).1.unwrap();
        assert_eq!(ps["hookSpecificOutput"]["updatedInput"]["command"], format!("cargo build --target-dir '{}'", text(&side)));
        let dn = rewritten(call("E", "e1", "PreToolUse", r, "dotnet test src/x.csproj -c Release")).1.unwrap();
        assert_eq!(dn["hookSpecificOutput"]["updatedInput"]["command"], format!("dotnet test --artifacts-path '{}' src/x.csproj -c Release", text(&r.join("bin").join(SIDE_TARGET))));
        // Where the flag goes in other shapes of command, in either shell.
        let flag = format!(" --target-dir '{}'", text(&side));
        let n = Cell::new(0);
        let new_cmd_of = |tool_name: &str, c: &str| -> Option<String> {
            n.set(n.get() + 1);
            let id = format!("g{}", n.get());
            let mut v = call("G", &id, "PreToolUse", r, c);
            v["tool_name"] = tool_name.into();
            let (outcome, out) = rewritten(v);
            (outcome == "redirected").then(|| out.unwrap()["hookSpecificOutput"]["updatedInput"]["command"].as_str().unwrap().to_owned())
        };
        for (c, want) in [
            ("rtk cargo test -p x", format!("rtk cargo test{flag} -p x")),
            ("rtk proxy cargo build 2>&1 | tail -3", format!("rtk proxy cargo build{flag} 2>&1 | tail -3")),
            ("FOO=1 cargo bench", format!("FOO=1 cargo bench{flag}")),
            ("git status; cargo check", format!("git status; cargo check{flag}")),
            ("cargo fmt && cargo test -p x", format!("cargo fmt && cargo test{flag} -p x")),
            ("cargo test && cargo build --release", format!("cargo test{flag} && cargo build{flag} --release")),
            ("cargo nextest run -p x", format!("cargo nextest run{flag} -p x")),
            ("cargo run -- a b", format!("cargo run{flag} -- a b")),
            ("cargo +nightly t", format!("cargo +nightly t{flag}")),
            ("'/usr/bin/cargo' doc", format!("'/usr/bin/cargo' doc{flag}")),
            ("cargo test\ncargo clippy", format!("cargo test{flag}\ncargo clippy{flag}")),
            ("echo 'a;b' && cargo test", format!("echo 'a;b' && cargo test{flag}")),
        ] {
            for sh in ["Bash", "PowerShell"] {
                assert_eq!(new_cmd_of(sh, c).as_deref(), Some(want.as_str()), "{sh}: {c}");
            }
        }
        assert_eq!(new_cmd_of("PowerShell", r#"& "C:\Users\me\.cargo\bin\cargo.exe" test -p x"#).unwrap(), format!(r#"& "C:\Users\me\.cargo\bin\cargo.exe" test{flag} -p x"#));
        // Left to the refusal (or the wait): not something that can be rewritten with certainty.
        for c in ["make", "cargo install x", "cargo nextest list", "cargo test && npm test", "cargo test --target-dir out", "cargo test $(echo x)", "cargo test & echo", "cargo test `x`", "cargo test \"unclosed", "cargo build && dotnet build"] {
            assert_eq!(new_cmd_of("Bash", c), None, "{c}");
        }
    }

    #[test]
    fn expired_holders_and_background_builds() {
        let (s, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (d, r) = (s.path(), repo.path());
        // A's call has a 300 s timeout: it expires at 1000 + 300 + 60.
        acquire(d, &call("A", "a1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| {}, || 1_000);
        assert_eq!(acquire(d, &call("B", "b1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!("expired"), || 1_361).0, "held");
        release(d, &call("B", "b1", "PostToolUse", r, "cargo test"));
        // A background build waits like any other but holds nothing.
        let mut bg = call("C", "c1", "PreToolUse", r, "cargo build");
        bg["tool_input"]["run_in_background"] = true.into();
        assert_eq!(acquire(d, &bg, MAX_WAIT, |_| panic!(), || 2_000).0, "pass");
        assert_eq!(acquire(d, &call("D", "d1", "PreToolUse", r, "cargo test"), MAX_WAIT, |_| panic!("C holds nothing"), || 2_000).0, "held");
    }
}
