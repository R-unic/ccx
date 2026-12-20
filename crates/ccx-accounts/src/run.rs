//! Running `cswap` as a hidden child and capturing its output.

use crate::model::{parse_list, parse_status, Account, AccountList};
use ccx_proc::{spawn_hidden, SpawnSpec};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// An account to switch to. `Number` is what the UI uses; emails never reach a command line from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Number(u32),
}

#[derive(Debug, Clone)]
pub struct Cswap {
    pub program: PathBuf,
    pub env: Vec<(OsString, OsString)>,
    pub timeout: Duration,
}

impl Cswap {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), env: vec![], timeout: Duration::from_secs(60) }
    }

    /// `cswap` through PATH / `~/.local/bin`.
    pub fn discover() -> Option<Self> {
        ccx_proc::resolve_program("cswap").map(Self::new)
    }

    pub fn spec(&self, args: &[&str]) -> SpawnSpec {
        let mut s = SpawnSpec::new(&self.program).args(args.iter().map(OsString::from));
        s.env = self.env.clone();
        s
    }

    /// Run to completion (stdin closed). Killed with its tree after `timeout`.
    pub fn run(&self, args: &[&str]) -> io::Result<Output> {
        self.run_with_input(args, b"")
    }

    /// Run to completion with `input` written to stdin, which is then closed. Killed with its tree after `timeout`.
    pub fn run_with_input(&self, args: &[&str], input: &[u8]) -> io::Result<Output> {
        let started = Instant::now();
        ccx_log::debug!("cswap {} start", args.join(" "));
        let mut child = spawn_hidden(&self.spec(args))?;
        if let Some(mut stdin) = child.stdin.take() {
            if !input.is_empty() {
                use std::io::Write;
                // A child that exits without reading closes the pipe; its exit code tells the story.
                let _ = stdin.write_all(input);
            }
        }
        let (mut so, mut se) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let t_out = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = so.read_to_end(&mut b);
            b
        });
        let t_err = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = se.read_to_end(&mut b);
            b
        });
        let code = loop {
            if let Some(st) = child.try_wait()? {
                break st.code();
            }
            if started.elapsed() > self.timeout {
                ccx_log::warn!("cswap {} timed out after {:?}; killing", args.join(" "), self.timeout);
                child.kill_tree();
                let _ = t_out.join();
                let _ = t_err.join();
                return Err(io::Error::new(io::ErrorKind::TimedOut, format!("cswap {} timed out", args.first().copied().unwrap_or(""))));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let out = Output { code, stdout: String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned(), stderr: String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned() };
        ccx_log::debug!("cswap {} done code={code:?} in {:?} stdout={}B stderr={}", args.join(" "), started.elapsed(), out.stdout.len(), ccx_log::clip(out.stderr.trim(), 200));
        Ok(out)
    }

    /// `cswap list --json`. Read-only.
    pub fn list(&self) -> Result<AccountList, String> {
        let o = self.run(&["list", "--json"]).map_err(|e| format!("cswap list: {e}"))?;
        if o.code != Some(0) {
            return Err(format!("cswap list exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 200)));
        }
        parse_list(&o.stdout)
    }

    /// `cswap status --json`. Read-only.
    pub fn status(&self) -> Result<Option<Account>, String> {
        let o = self.run(&["status", "--json"]).map_err(|e| format!("cswap status: {e}"))?;
        if o.code != Some(0) {
            return Err(format!("cswap status exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 200)));
        }
        parse_status(&o.stdout)
    }

    /// `cswap login`: signs in to another account (browser flow) and adds it; the active account stays. With
    /// `number` (`cswap login <n>`) it signs in again as that stored account, whose login expired. Waits up to
    /// ten minutes for the user to finish signing in. Setting `cancel` kills the login (and its tree) and returns
    /// `Err("cancelled")`. The first `https://` URL it prints is opened in the default browser, because the child has
    /// no window of its own to do that from.
    pub fn login(&self, number: Option<u32>, cancel: &AtomicBool, codes: &std::sync::mpsc::Receiver<String>) -> Result<(), String> {
        ccx_log::info!("cswap login {number:?}");
        let number = number.map(|n| n.to_string());
        let args: Vec<&str> = std::iter::once("login").chain(number.as_deref()).collect();
        sign_in(self.spec(&args), "cswap login", cancel, codes)
    }

    /// `cswap switch <n>`: **changes the real active account.** Success is the exit code; the caller re-lists to see
    /// the result (the output of `switch` is not a verified format, so it is only logged).
    pub fn switch(&self, target: Target) -> Result<(), String> {
        let Target::Number(n) = target;
        ccx_log::info!("cswap switch -> account {n}");
        let o = self.run(&["switch", &n.to_string()]).map_err(|e| format!("cswap switch: {e}"))?;
        if o.code == Some(0) {
            ccx_log::info!("cswap switch -> account {n} ok");
            Ok(())
        } else {
            ccx_log::warn!("cswap switch -> account {n} failed code={:?}", o.code);
            Err(format!("cswap switch exited {:?}: {}", o.code, ccx_log::clip(o.stderr.trim(), 300)))
        }
    }

    /// `cswap remove <n>`: **permanently removes a stored account** from cswap (its saved login is deleted; the
    /// Anthropic account itself is untouched). cswap asks `[y/N]` on stdin, so the caller must have asked the user
    /// first; the `y` is answered here. cswap exits 0 even when it cancels, so success is checked by re-listing.
    pub fn remove(&self, target: Target) -> Result<(), String> {
        let Target::Number(n) = target;
        ccx_log::info!("cswap remove account {n}");
        let o = self.run_with_input(&["remove", &n.to_string()], b"y\n").map_err(|e| format!("cswap remove: {e}"))?;
        let why = || {
            let msg = if o.stderr.trim().is_empty() { o.stdout.trim() } else { o.stderr.trim() };
            ccx_log::clip(msg, 300).to_string()
        };
        if o.code != Some(0) {
            ccx_log::warn!("cswap remove account {n} failed code={:?}", o.code);
            return Err(format!("cswap remove exited {:?}: {}", o.code, why()));
        }
        if self.list()?.get(n).is_some() {
            ccx_log::warn!("cswap remove account {n}: still listed afterwards");
            return Err(format!("cswap did not remove account #{n}: {}", why()));
        }
        ccx_log::info!("cswap remove account {n} ok");
        Ok(())
    }
}

/// Run a sign-in command (`cswap login`, `claude auth login`, `codex login`) hidden and wait for it, up to ten minutes.
/// The first `https://` URL it prints is opened in the default browser, because the child has no window of its own.
/// Setting `cancel` kills it and returns `Err("cancelled")`. `what` names the command in logs and errors.
/// Anything sent on `codes` is written to the child's stdin as one line: the authentication code the sign-in page
/// shows when the browser cannot hand it back itself ("Paste code here if prompted").
pub fn sign_in(spec: SpawnSpec, what: &str, cancel: &AtomicBool, codes: &std::sync::mpsc::Receiver<String>) -> Result<(), String> {
    sign_in_hinted(spec, what, cancel, codes, None)
}

/// What a running sign-in has printed that the user may need: the page to open and, for a device sign-in, the one-time
/// code to type there. Neither is a credential; the CLI shows both itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignInHint {
    pub url: Option<String>,
    pub device_code: Option<String>,
}

/// Where [`sign_in_hinted`] reports: the shared hint, a callback run when it changes, and whether to open the page in
/// the browser (a device sign-in is meant to be opened on any device, so the UI offers the link instead).
pub type HintSink = (Arc<Mutex<SignInHint>>, Arc<dyn Fn() + Send + Sync>, bool);

/// [`sign_in`] that also records the URL and device code it sees into `hint` and calls its callback on a change.
pub fn sign_in_hinted(spec: SpawnSpec, what: &str, cancel: &AtomicBool, codes: &std::sync::mpsc::Receiver<String>, hint: Option<HintSink>) -> Result<(), String> {
        let mut child = spawn_hidden(&spec).map_err(|e| format!("{what}: {e}"))?;
        let mut stdin = child.stdin.take();
        let what: Arc<str> = Arc::from(what);
        let opened = Arc::new(AtomicBool::new(false));
        let tail = Arc::new(Mutex::new(String::new()));
        let mut readers = Vec::new();
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)].into_iter().flatten() {
            let (opened, tail, what, hint) = (opened.clone(), tail.clone(), what.to_owned(), hint.clone());
            readers.push(std::thread::spawn(move || {
                for line in pipe_lines(pipe) {
                    let line = strip_ansi(&line);
                    ccx_log::debug!("{what}: {}", ccx_log::clip(&line, 200));
                    if let Some(url) = find_url(&line) {
                        if !opened.swap(true, Ordering::SeqCst) {
                            if hint.as_ref().is_none_or(|h| h.2) {
                                ccx_log::info!("{what}: opening sign-in page in the browser");
                                open_in_browser(&url);
                            }
                            if let Some((h, changed, _)) = &hint {
                                h.lock().unwrap().url = Some(url);
                                changed();
                            }
                        }
                    } else if let (Some(code), Some((h, changed, _))) = (find_device_code(&line), &hint) {
                        h.lock().unwrap().device_code = Some(code);
                        changed();
                    }
                    let mut t = tail.lock().unwrap();
                    t.push_str(&line);
                    t.push('\n');
                }
            }));
        }
        let started = Instant::now();
        let code = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.code(),
                Ok(None) => {}
                Err(e) => return Err(format!("{what}: {e}")),
            }
            while let Ok(code) = codes.try_recv() {
                use std::io::Write;
                ccx_log::info!("{what}: sending the pasted code ({} chars)", code.trim().len());
                if let Some(w) = stdin.as_mut() {
                    if w.write_all(format!("{}\r\n", code.trim()).as_bytes()).and_then(|_| w.flush()).is_err() {
                        stdin = None;
                    }
                }
            }
            if cancel.load(Ordering::SeqCst) {
                ccx_log::info!("{what} cancelled");
                child.kill_tree();
                return Err("cancelled".into());
            }
            if started.elapsed() > Duration::from_secs(600) {
                child.kill_tree();
                return Err(format!("{what} timed out"));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        for r in readers {
            let _ = r.join();
        }
        if code == Some(0) {
            Ok(())
        } else {
            let t = tail.lock().unwrap();
            Err(format!("{what} exited {code:?}: {}", ccx_log::clip(t.trim(), 300)))
        }
}

/// Every line of a child's pipe. One that is not UTF-8 (a path in a traceback, in the console's code page) must not
/// end the reading: the child would block on a pipe nobody empties.
pub(crate) fn pipe_lines(pipe: impl Read) -> impl Iterator<Item = String> {
    BufReader::new(pipe).split(b'\n').map_while(Result::ok).map(|b| String::from_utf8_lossy(&b).trim_end_matches('\r').to_owned())
}

/// A line without its terminal colour escape sequences.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            out.push(c);
        } else if it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// A one-time device code standing alone on a line, like `ABCD-EFGH`: two or three dash-separated groups of four to
/// six upper-case letters or digits.
fn find_device_code(line: &str) -> Option<String> {
    let t = line.trim();
    let groups: Vec<&str> = t.split('-').collect();
    let ok = (2..=3).contains(&groups.len()) && groups.iter().all(|g| (4..=6).contains(&g.len()) && g.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    ok.then(|| t.to_owned())
}

/// The first `http(s)://` URL in a line, trimmed of trailing punctuation.
fn find_url(line: &str) -> Option<String> {
    let i = line.find("https://").or_else(|| line.find("http://"))?;
    let url: String = line[i..].chars().take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' |'<' | '>')).collect();
    let url = url.trim_end_matches(['.', ',', ')', ']']);
    (url.len() > 10).then(|| url.to_string())
}

/// Open a URL in the default browser. Never a shell: `rundll32` takes the URL as one argument.
fn open_in_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).creation_flags(0x0800_0000).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(url).spawn();
    }
}

#[cfg(test)]
mod login_tests {
    use super::{find_device_code, find_url, pipe_lines, strip_ansi};

    #[test]
    fn device_code_and_colours() {
        assert_eq!(find_device_code(&strip_ansi("  \x1b[94mABCD-EFGH\x1b[0m")), Some("ABCD-EFGH".into()));
        assert_eq!(find_device_code("Enter this one-time code"), None);
        assert_eq!(find_device_code("https://auth.openai.com/codex/device"), None);
        assert_eq!(strip_ansi("\x1b[1mhi\x1b[0m"), "hi");
    }

    #[test]
    fn a_line_that_is_not_utf8_does_not_end_the_reading() {
        let lines: Vec<String> = pipe_lines(&b"one\r\nC:\\Users\\J\xfcrgen\nhttps://claude.ai/x\n"[..]).collect();
        assert_eq!(lines, ["one", "C:\\Users\\J\u{fffd}rgen", "https://claude.ai/x"]);
    }

    #[test]
    fn finds_url() {
        assert_eq!(find_url("Open https://claude.ai/oauth/authorize?x=1&y=2."), Some("https://claude.ai/oauth/authorize?x=1&y=2".into()));
        assert_eq!(find_url("no link here"), None);
    }
}
